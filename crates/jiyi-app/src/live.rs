//! In-process scan observer. The worker owns the sole Session. Requests fetch
//! zero-based pages (<=256 rows, 4 MiB) or preview a one-based hit ID. The
//! revision also changes on merges. No change to engine stdout or saved rows.
use super::*;
use std::sync::{
    mpsc::{self, Receiver, SyncSender},
    Arc, Mutex,
};
use std::thread::JoinHandle;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Running,
    Paused,
    Stopping,
    Stopped,
    Done,
    Limit,
    Failed,
}
#[derive(Clone, Debug)]
pub struct ScanSnapshot {
    pub status: Status,
    pub count: usize,
    pub position: u64,
    pub total: u64,
    pub scope_start: u64,
    pub revision: u64,
    pub reason: String,
    /// 主扫描的断点与候选统计独立保留，子阶段另行报告。
    pub stage: ScanStage,
    pub memory_wait: bool,
    pub lookup_after_stop: bool,
}

impl ScanSnapshot {
    fn start(point: Option<&Point>, restart: bool, size: u64, count: usize) -> Self {
        let position = point.map_or(0, |p| {
            if restart || p.complete {
                p.scope.start
            } else {
                p.position
            }
        });
        Self {
            status: Status::Running,
            count,
            position,
            total: point.and_then(|p| p.scope.end).unwrap_or(size),
            scope_start: point.map_or(0, |p| p.scope.start),
            revision: 0,
            reason: String::new(),
            stage: ScanStage::Main,
            memory_wait: false,
            lookup_after_stop: true,
        }
    }
}
#[derive(Clone)]
pub struct Control {
    inner: Arc<Mutex<ScanSnapshot>>,
}
impl Control {
    fn update(&self, f: impl FnOnce(&mut ScanSnapshot)) {
        f(&mut self.inner.lock().unwrap_or_else(|e| e.into_inner()))
    }
    pub fn snapshot(&self) -> ScanSnapshot {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub(crate) fn set_memory_wait(&self, waiting: bool) {
        self.update(|s| s.memory_wait = waiting);
    }
    pub fn pause(&self) {
        self.update(|s| {
            if s.status == Status::Running {
                s.status = Status::Paused
            }
        })
    }
    pub fn resume(&self) {
        self.update(|s| {
            if s.status == Status::Paused {
                s.status = Status::Running
            }
        })
    }
    pub fn stop(&self) {
        self.stop_with_lookup(true);
    }
    /// 停止和原名核对选项在同一次加锁中提交，重复请求不更改已提交的选择。
    pub fn stop_with_lookup(&self, lookup: bool) {
        self.update(|s| {
            if matches!(s.status, Status::Running | Status::Paused) {
                s.lookup_after_stop = lookup;
                s.status = Status::Stopping
            }
        })
    }
    pub(crate) fn stopping(&self) -> bool {
        self.snapshot().status == Status::Stopping
    }
    /// 停止信号已送达并确认后，允许同一任务继续执行自动补找原名等收尾工作。
    pub(crate) fn begin_lookup_after_stop(&self) -> bool {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if state.status != Status::Stopping || !state.lookup_after_stop {
            return false;
        }
        state.status = Status::Running;
        true
    }
}
enum Request {
    Search {
        query: String,
        include_present: bool,
        start: usize,
        count: usize,
        reply: SyncSender<Result<Page>>,
    },
    Preview(usize, SyncSender<Result<Preview>>),
    Finish,
}

fn collect_page<'a>(rows: impl Iterator<Item = &'a Hit>, start: usize, count: usize) -> Vec<Hit> {
    let mut budget = 4 * MIB;
    rows.skip(start)
        .take(count.min(256))
        .take_while(|h| {
            let cost = h.cost();
            if cost > budget {
                return false;
            }
            budget -= cost;
            true
        })
        .cloned()
        .collect()
}

/// 下一页从实际复制的条数继续。单页超过 4 MiB 时仍能逐行访问。
#[derive(Debug)]
pub struct Page {
    pub rows: Vec<Hit>,
    pub matched: usize,
    pub total: usize,
    pub next_start: usize,
}

// Only fold the search view. The original spelling and bytes stay available
// for display and export. Require all terms within one path or one reason.
#[derive(Default, PartialEq)]
pub struct SearchTerms(Vec<String>);

fn fold(value: &str, out: &mut String) {
    out.clear();
    if value.is_ascii() {
        out.push_str(value);
        out.make_ascii_lowercase();
        return;
    }
    let narrow = value.chars().map(|c| match c {
        '！'..='～' => char::from_u32(c as u32 - 0xfee0).unwrap(),
        _ => c,
    });
    if value.contains('Σ') {
        // Greek final sigma depends on the surrounding characters.
        out.extend(narrow);
        *out = out.to_lowercase();
    } else {
        out.extend(narrow.flat_map(char::to_lowercase));
    }
}

impl SearchTerms {
    pub fn new(query: &str) -> Self {
        let mut normalized = String::new();
        fold(query, &mut normalized);
        Self(normalized.split_whitespace().map(str::to_owned).collect())
    }

    pub fn matches(&self, hit: &Hit, reasons: bool, scratch: &mut String) -> bool {
        let contains = |s: &str| self.0.iter().all(|term| s.contains(term));
        let mut field = |s: &str| {
            if contains(s) {
                return true;
            }
            if !s
                .chars()
                .any(|c| c.is_uppercase() || ('！'..='～').contains(&c))
            {
                return false;
            }
            fold(s, scratch);
            contains(scratch)
        };
        self.0.is_empty()
            || field(&hit.name)
            || field(&hit.ext)
            || hit.alternates.iter().any(|s| field(s))
            || (reasons || hit.ext == "trashinfo") && field(&hit.why)
    }
}

// 仅缓存上一次实时查询的行号。追加新行只检查增量，原名合并后重新匹配。
#[derive(Default)]
struct SearchCache {
    needle: SearchTerms,
    include_present: bool,
    merge_revision: u64,
    scanned: usize,
    matches: Vec<u32>,
}

impl SearchCache {
    fn page(
        &mut self,
        index: &Index,
        query: &str,
        include_present: bool,
        start: usize,
        count: usize,
        control: &Control,
    ) -> Result<Page> {
        let needle = SearchTerms::new(query);
        let total = index.rows.len();
        let unfiltered = needle.0.is_empty() && (include_present || index.present_count == 0);
        let (rows, matched) = if unfiltered {
            (collect_page(index.rows.iter(), start, count), total)
        } else {
            if self.needle != needle
                || self.include_present != include_present
                || self.merge_revision != index.merge_revision
                || self.scanned > total
            {
                self.needle = needle;
                self.include_present = include_present;
                self.merge_revision = index.merge_revision;
                self.matches.clear();
                self.scanned = 0;
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            let mut folded = String::new();
            for (i, h) in index.rows.iter().enumerate().skip(self.scanned) {
                if i.is_multiple_of(4096) {
                    if control.stopping() {
                        return Err(TaskStopped.into());
                    }
                    if std::time::Instant::now() >= deadline {
                        return Err("匹配范围较大，请缩小搜索范围或稍候重试。".into());
                    }
                }
                if (include_present || h.current != 1) && self.needle.matches(h, true, &mut folded)
                {
                    self.matches.push(i as u32);
                }
                self.scanned = i + 1;
            }
            let hits = self.matches.iter().map(|&i| &index.rows[i as usize]);
            (collect_page(hits, start, count), self.matches.len())
        };
        let next_start = start.min(matched) + rows.len();
        Ok(Page {
            rows,
            matched,
            total,
            next_start,
        })
    }
}

fn serve(
    req: Request,
    src: &mut Source,
    index: &Index,
    search: &mut SearchCache,
    control: &Control,
) {
    match req {
        Request::Search {
            query,
            include_present,
            start,
            count,
            reply,
        } => {
            let _ = reply.send(search.page(index, &query, include_present, start, count, control));
        }
        Request::Preview(id, reply) => {
            let _ = reply.send(index.item(id).and_then(|h| files::preview(src, h)));
        }
        Request::Finish => {}
    }
}
pub(crate) struct Observer {
    pub control: Control,
    rx: Receiver<Request>,
    finish: bool,
    search: SearchCache,
}
impl Observer {
    fn run(
        &mut self,
        session: &mut Session,
        mode: &str,
        restart: bool,
        next_batch: bool,
    ) -> Result<()> {
        let result = (|| {
            if next_batch {
                if mode != session.mode || restart {
                    return Err("分批续扫需保留原扫描方式及断点".into());
                }
                if self.control.stopping() {
                    session.notice = "已停止续扫，已保留本批结果。".into();
                    return Ok(ScanOutcome::Stopped);
                }
                session.next_batch()?;
            }
            // 调用方可以直接提供已有候选。只在工作线程接管时校准一次。
            session.index.present_count =
                session.index.rows.iter().filter(|h| h.current == 1).count();
            session.observed(mode, restart, Some(self))
        })();
        let point = session.points.get(mode);
        self.control.update(|s| {
            s.count = session.index.rows.len();
            s.position = point.map_or(s.position, |p| p.position);
            s.stage = ScanStage::Main;
            s.memory_wait = false;
            s.revision += 1;
            match &result {
                Err(error) => {
                    s.status = Status::Failed;
                    s.reason = error.to_string();
                }
                Ok(ScanOutcome::Stopped) => {
                    s.status = Status::Stopped;
                    s.reason = session.notice.clone();
                }
                Ok(ScanOutcome::Completed) => {
                    if let Some(p) = point.filter(|p| !p.limit_reached.is_empty()) {
                        s.status = Status::Limit;
                        s.reason = p.limit_reached.clone();
                    } else {
                        s.status = Status::Done;
                        s.reason = session.notice.clone();
                    }
                }
            }
        });
        if !self.finish {
            while let Ok(req) = self.rx.recv() {
                if matches!(req, Request::Finish) {
                    break;
                }
                serve(
                    req,
                    &mut session.src,
                    &session.index,
                    &mut self.search,
                    &self.control,
                )
            }
        }
        result.map(|_| ())
    }
    pub fn progress(&self, position: Option<u64>, count: usize, stage: ScanStage) {
        self.control.update(|s| {
            if let Some(position) = position {
                s.position = position;
            }
            s.stage = stage;
            s.count = count;
            s.revision += 1
        })
    }
    pub fn service(&mut self, src: &mut Source, index: &Index) -> Result<()> {
        loop {
            for req in self.rx.try_iter().take(4) {
                if matches!(req, Request::Finish) {
                    self.finish = true
                } else if self.control.stopping() {
                    return Err(TaskStopped.into());
                } else {
                    serve(req, src, index, &mut self.search, &self.control)
                }
            }
            match self.control.snapshot().status {
                Status::Stopping => return Err(TaskStopped.into()),
                Status::Paused => std::thread::sleep(std::time::Duration::from_millis(20)),
                _ => return Ok(()),
            }
        }
    }
    // The engine may be paused while reading name lookup targets. Do not
    // block the only owner of the index on a full stdin pipe.
    pub fn targets(
        &mut self,
        mut input: std::process::ChildStdin,
        src: &mut Source,
        index: &Index,
        v: Volume,
    ) -> Result<()> {
        let fd = input.as_raw_fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error().into());
        }
        let mut buf = Vec::with_capacity(16384);
        for rows in index.rows.chunks(1024) {
            buf.clear();
            for h in rows {
                if let Some((p, n)) = h.lookup_target(v) {
                    buf.extend_from_slice(&p.to_le_bytes());
                    buf.extend_from_slice(&n.to_le_bytes())
                }
            }
            let mut pending = &buf[..];
            while !pending.is_empty() {
                self.service(src, index)?;
                match input.write(pending) {
                    Ok(0) => return Err("引擎输入已关闭".into()),
                    Ok(n) => pending = &pending[n..],
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5))
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(())
    }
    // Poll before each fill, including in the middle of a JSON line. SIGSTOP
    // can interrupt a long write, and paused sessions must still answer requests.
    pub fn line(
        &mut self,
        lines: &mut BufReader<std::process::ChildStdout>,
        src: &mut Source,
        index: &Index,
    ) -> Result<String> {
        let mut buf = Vec::new();
        loop {
            self.service(src, index)?;
            if lines.buffer().is_empty() {
                let mut fd = libc::pollfd {
                    fd: lines.get_ref().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                let n = unsafe { libc::poll(&mut fd, 1, 20) };
                if n == 0 {
                    continue;
                }
                if n < 0 {
                    let e = io::Error::last_os_error();
                    if e.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(e.into());
                }
            }
            let data = lines.fill_buf()?;
            if data.is_empty() {
                if !buf.is_empty() {
                    return Err("引擎记录不完整".into());
                }
                return Ok(String::new());
            }
            let end = memchr::memchr(b'\n', data);
            let n = end.map_or(data.len(), |p| p + 1);
            if buf.len() + n > MAX_ENGINE_LINE {
                return Err("引擎记录超长".into());
            }
            buf.extend_from_slice(&data[..n]);
            lines.consume(n);
            if end.is_some() {
                return Ok(String::from_utf8(buf)?);
            }
        }
    }
}
/// 可克隆的实时扫描句柄，供界面线程查询分页/预览与控制任务，无需获取 Session 所有权。
#[derive(Clone)]
pub struct Handle {
    pub control: Control,
    tx: SyncSender<Request>,
}
impl Handle {
    pub fn snapshot(&self) -> ScanSnapshot {
        self.control.snapshot()
    }
    pub fn pause(&self) {
        self.control.pause()
    }
    pub fn resume(&self) {
        self.control.resume()
    }
    pub fn stop(&self) {
        self.control.stop()
    }
    pub fn stop_with_lookup(&self, lookup: bool) {
        self.control.stop_with_lookup(lookup)
    }
    pub fn page(&self, start: usize, count: usize) -> Result<Vec<Hit>> {
        self.search("", start, count).map(|(rows, _)| rows)
    }
    /// 按文件名/曾用名/扩展名/恢复依据过滤当前已发布候选，返回（当前页，匹配总数）。
    pub fn search(&self, query: &str, start: usize, count: usize) -> Result<(Vec<Hit>, usize)> {
        self.search_filtered(query, start, count, true)
            .map(|(rows, matched, _)| (rows, matched))
    }
    /// 在分页前按现存状态筛选，返回同一时刻的当前页、匹配数与全部候选数。
    pub fn search_filtered(
        &self,
        query: &str,
        start: usize,
        count: usize,
        include_present: bool,
    ) -> Result<(Vec<Hit>, usize, usize)> {
        let page = self
            .try_search_filtered(query, start, count, include_present)?
            .recv()??;
        Ok((page.rows, page.matched, page.total))
    }
    pub fn preview(&self, id: usize) -> Result<Preview> {
        self.try_preview(id)?.recv()?
    }
    fn enqueue(&self, request: Request) -> Result<()> {
        self.tx.try_send(request).map_err(|e| match e {
            mpsc::TrySendError::Full(_) => "扫描线程正忙，请稍后重试".into(),
            mpsc::TrySendError::Disconnected(_) => "扫描线程已退出".into(),
        })
    }
    pub fn try_search_filtered(
        &self,
        query: &str,
        start: usize,
        count: usize,
        include_present: bool,
    ) -> Result<Receiver<Result<Page>>> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.enqueue(Request::Search {
            query: query.to_owned(),
            include_present,
            start,
            count,
            reply,
        })?;
        Ok(rx)
    }
    pub fn try_preview(&self, id: usize) -> Result<Receiver<Result<Preview>>> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.enqueue(Request::Preview(id, reply))?;
        Ok(rx)
    }
}
// 创建线程成功后才转交所有权。工作线程无法接管时原会话留在 slot。
fn handoff_session<T>(
    slot: &mut Option<Session>,
    start: impl FnOnce(Receiver<Session>) -> io::Result<T>,
) -> Result<T> {
    let (tx, rx) = mpsc::sync_channel(1);
    let thread = start(rx)?;
    if let Err(error) = tx.send(slot.take().ok_or("没有打开的会话")?) {
        *slot = Some(error.0);
        return Err("扫描线程未能接管会话".into());
    }
    Ok(thread)
}

/// 线程启动失败时保留原始会话。错误日志只输出失败原因。
pub struct StartError {
    pub session: Box<Session>,
    reason: String,
}
impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}
impl std::fmt::Debug for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}
impl std::error::Error for StartError {}

pub struct LiveScan {
    pub control: Control,
    tx: SyncSender<Request>,
    thread: Option<JoinHandle<(Session, Result<()>)>>,
}
impl LiveScan {
    /// 失败时可通过 downcast::<StartError>() 取回会话，或直接使用 try_start。
    pub fn start(session: Session, mode: String, restart: bool) -> Result<Self> {
        Self::try_start(session, mode, restart)
            .map_err(|(session, reason)| StartError { session, reason }.into())
    }

    /// 独立调用者可在启动失败时取回完整会话。
    pub fn try_start(
        session: Session,
        mode: String,
        restart: bool,
    ) -> std::result::Result<Self, (Box<Session>, String)> {
        let mut slot = Some(session);
        let (handle, thread) =
            Self::launch(&mut slot, mode, restart, false, false, |session, result| {
                (session, result)
            })
            .map_err(|error| {
                (
                    Box::new(slot.expect("启动失败时会话保留在调用方")),
                    error.to_string(),
                )
            })?;
        Ok(Self {
            control: handle.control,
            tx: handle.tx,
            thread: Some(thread),
        })
    }

    /// 桌面端只启动一个工作线程，结束后直接回传会话和任务状态。
    pub fn start_job(
        session: &mut Option<Session>,
        mode: String,
        restart: bool,
        next_batch: bool,
        complete: impl FnOnce(Session, Result<()>) + Send + 'static,
    ) -> Result<Handle> {
        let (handle, _) = Self::launch(session, mode, restart, next_batch, true, complete)?;
        Ok(handle)
    }

    fn launch<T: Send + 'static>(
        slot: &mut Option<Session>,
        mode: String,
        restart: bool,
        next_batch: bool,
        finish: bool,
        complete: impl FnOnce(Session, Result<()>) -> T + Send + 'static,
    ) -> Result<(Handle, JoinHandle<T>)> {
        let session = slot.as_ref().ok_or("没有打开的会话")?;
        let snapshot = ScanSnapshot::start(
            session.points.get(&mode),
            restart || mode == "quick",
            session.src.size,
            session.index.rows.len(),
        );
        let control = Control {
            inner: Arc::new(Mutex::new(snapshot)),
        };
        let (tx, rx) = mpsc::sync_channel(8);
        let mut observer = Observer {
            control: control.clone(),
            rx,
            finish,
            search: SearchCache::default(),
        };
        let thread = handoff_session(slot, |receive| {
            std::thread::Builder::new()
                .name("live-scan".into())
                .spawn(move || {
                    let mut session = receive.recv().expect("工作线程接收会话");
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        observer.run(&mut session, &mode, restart, next_batch)
                    }))
                    .unwrap_or_else(|_| {
                        observer.control.update(|s| {
                            s.status = Status::Failed;
                            s.reason = "扫描线程异常退出".into();
                            s.memory_wait = false;
                        });
                        Err("扫描线程异常退出".into())
                    });
                    complete(session, result)
                })
        })?;
        Ok((Handle { control, tx }, thread))
    }
    pub fn handle(&self) -> Handle {
        Handle {
            control: self.control.clone(),
            tx: self.tx.clone(),
        }
    }
    pub fn page(&self, start: usize, count: usize) -> Result<Vec<Hit>> {
        self.handle().page(start, count)
    }
    pub fn search(&self, query: &str, start: usize, count: usize) -> Result<(Vec<Hit>, usize)> {
        self.handle().search(query, start, count)
    }
    pub fn preview(&self, id: usize) -> Result<Preview> {
        self.handle().preview(id)
    }
    pub fn finish(mut self) -> Result<(Session, Result<()>)> {
        self.control.resume();
        let _ = self.tx.send(Request::Finish);
        self.thread
            .take()
            .ok_or("扫描已结束")?
            .join()
            .map_err(|_| "扫描线程异常退出".into())
    }
}
impl Drop for LiveScan {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.control.stop()
        }
    }
}

#[cfg(test)]
mod progress_tests {
    use super::*;

    fn control() -> Control {
        Control {
            inner: Arc::new(Mutex::new(ScanSnapshot::start(None, false, 8192, 7))),
        }
    }

    #[test]
    fn failed_worker_handoff_returns_unmodified_session() {
        let dir = private_dir(&env::temp_dir(), "jiyi-launch").unwrap();
        let path = dir.join("source.img");
        fs::write(&path, [0; 8192]).unwrap();
        let mut session = Session::new(Source::open(&path, false, Access::Desktop).unwrap());
        session.notice = "unsaved".into();
        let mut slot = Some(session);
        let launch = handoff_session(&mut slot, |_| {
            Err::<(), _>(io::Error::other("spawn failed"))
        });
        assert!(launch.is_err());
        assert_eq!(slot.as_ref().unwrap().notice, "unsaved");
        let disconnected = handoff_session(&mut slot, |rx| {
            drop(rx);
            Ok(())
        });
        assert!(disconnected.is_err());
        assert_eq!(slot.as_ref().unwrap().notice, "unsaved");
        let (tx, rx) = mpsc::channel();
        let handle =
            LiveScan::start_job(&mut slot, "deep".into(), false, true, move |s, result| {
                tx.send((s.notice, result.is_err())).unwrap();
            })
            .unwrap();
        assert!(slot.is_none());
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap(),
            ("unsaved".into(), true)
        );
        assert_eq!(handle.snapshot().status, Status::Failed);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn search_terms_stay_within_one_name_and_refresh_after_merge() {
        let mut index = Index::default();
        index.rows.push(Hit {
            name: "报告/２０２６年Q１预算.XLSX".into(),
            alternates: vec!["旧稿/会议纪要.docx".into()],
            why: "恢复依据".into(),
            ..Hit::default()
        });
        let hit = &index.rows[0];
        let mut scratch = String::new();
        for query in ["预算 2026 ｑ1", "  DOCX　会议 ", "报告/２０２６年"] {
            assert!(SearchTerms::new(query).matches(hit, false, &mut scratch));
        }
        for query in ["会议 预算", "预算 docx", "恢复依据"] {
            assert!(!SearchTerms::new(query).matches(hit, false, &mut scratch));
        }
        let mut cache = SearchCache::default();
        let control = control();
        let mut count = |idx: &Index| {
            cache
                .page(idx, "会议 预算", true, 0, 10, &control)
                .unwrap()
                .matched
        };
        assert_eq!(count(&index), 0);
        index.rows[0].alternates.push("会议/预算.xlsx".into());
        index.merge_revision += 1;
        assert_eq!(count(&index), 1);
    }

    #[test]
    fn ordinary_search_finds_a_trash_record_by_decoded_path() {
        let record = Hit {
            name: "恢复_002.trashinfo".into(),
            ext: "trashinfo".into(),
            why: "回收站记录 · 原路径：/home/user/桌面/clip 1.mp4".into(),
            ..Hit::default()
        };
        assert!(SearchTerms::new("桌面 CLIP").matches(&record, false, &mut String::new()));
    }

    #[test]
    fn visible_pages_follow_the_actual_byte_limited_cursor() {
        let mut index = Index::default();
        for id in 1..=26 {
            index.rows.push(Hit {
                id,
                name: "报告.CSV".into(),
                current: u8::from(id == 2),
                ranges: vec![(0, 1); 9800],
                ..Hit::default()
            });
        }
        index.present_count = 1;
        let mut search = SearchCache::default();
        let control = control();
        let mut start = 0;
        let mut ids = vec![];
        loop {
            let page = search
                .page(&index, "csv", false, start, 10, &control)
                .unwrap();
            assert_eq!((page.matched, page.total), (25, 26));
            assert!(page.rows.len() < 10);
            assert_eq!(page.next_start, start + page.rows.len());
            assert!(page.next_start > start);
            ids.extend(page.rows.iter().map(|h| h.id));
            start = page.next_start;
            if start == page.matched {
                break;
            }
        }
        assert!(ids.into_iter().eq((1..=26).filter(|id| *id != 2)));
        index.rows[0].name = "报告.txt".into();
        index.merge_revision += 1;
        assert_eq!(
            search
                .page(&index, "csv", false, 0, 10, &control)
                .unwrap()
                .matched,
            24
        );
    }

    #[test]
    fn pending_requests_do_not_wait_for_a_busy_worker() {
        let (tx, rx) = mpsc::sync_channel(2);
        let handle = Handle {
            control: control(),
            tx,
        };
        let page = handle.try_search_filtered("", 0, 10, false).unwrap();
        let preview = handle.try_preview(1).unwrap();
        assert!(matches!(page.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert!(matches!(preview.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert!(handle.try_preview(2).is_err());
        drop(rx);
        assert!(matches!(
            page.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn stop_choice_is_preserved_across_handles_and_repeated_requests() {
        let worker = control();
        let ui = worker.clone();
        std::thread::spawn(move || {
            ui.pause();
            ui.stop_with_lookup(false);
        })
        .join()
        .unwrap();
        worker.stop();
        assert!(!worker.begin_lookup_after_stop());
        assert!(worker.stopping());

        let worker = control();
        worker.stop();
        worker.stop_with_lookup(false);
        assert!(worker.begin_lookup_after_stop());
        assert_eq!(worker.snapshot().status, Status::Running);
        worker.stop_with_lookup(false);
        assert!(!worker.begin_lookup_after_stop());
    }

    #[test]
    fn name_lookup_keeps_the_scan_checkpoint_and_counts_merged_records() {
        let (_, rx) = mpsc::sync_channel(1);
        let observer = Observer {
            control: control(),
            rx,
            finish: false,
            search: SearchCache::default(),
        };
        observer.progress(Some(4096), 7, ScanStage::Main);
        let names = ScanStage::Names(NameProgress {
            volume: 2,
            volumes: 3,
            position: Some(512),
            records: 11,
        });
        observer.progress(None, 7, names);
        observer.control.set_memory_wait(true);
        let snapshot = observer.control.snapshot();
        assert_eq!(
            (snapshot.position, snapshot.total, snapshot.count),
            (4096, 8192, 7)
        );
        assert_eq!(snapshot.stage, names);
        assert!(snapshot.memory_wait);
        observer.control.set_memory_wait(false);
        assert!(!observer.control.snapshot().memory_wait);
    }

    #[test]
    fn restart_begins_at_scope_start_instead_of_previous_end() {
        let mut point = Point {
            position: 6144,
            ..Default::default()
        };
        point.scope.start = 1024;
        point.scope.end = Some(7168);
        let resumed = ScanSnapshot::start(Some(&point), false, 8192, 0);
        assert_eq!(
            (resumed.scope_start, resumed.position, resumed.total),
            (1024, 6144, 7168)
        );
        assert_eq!(
            ScanSnapshot::start(Some(&point), true, 8192, 0).position,
            1024
        );
        point.complete = true;
        assert_eq!(
            ScanSnapshot::start(Some(&point), false, 8192, 0).position,
            1024
        );
    }
}
