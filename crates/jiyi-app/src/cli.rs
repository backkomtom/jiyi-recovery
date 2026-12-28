use super::*;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;

const HELP: &str = concat!(
    "辑佚数据恢复 ",
    env!("CARGO_PKG_VERSION"),
    "
用法  jiyi-recover [--live] [--agree] 命令
  --help | --version                             帮助或版本
  --agree                                        仅同意本次操作
  accept-license [--agree]                       阅读协议，加 --agree 在本机记录同意
  formats | partitions 来源 [--range 0:8GiB]
  self-test | devices | gap-map 记录 | verify 清单
  image 来源 -o 目录 [--rescue | --resume-map 记录]
  scan 来源 [--mode quick|free|deep] [--resume 已保存会话] [-s 新会话]
           [--types doc,xls,ppt --range 0:8GiB --align 512] [--volume 分区起点字节]
           [--next-batch | --fragments | --review-regions | --find-names]
  list 来源 -s 会话 [--assess] [--type doc xls | --folder 目录]
  preview 来源 -s 会话 ID
  recover 来源 -s 会话 -o 目录 (--ids 1 2 | --type ppt doc | --folder 目录 | --all) [--streams]
          [--name-encoding auto|utf-8|gb18030|hex]
  rebuild-video 来源 -s 会话                         列出可尝试重建的片段
  rebuild-video 来源 -s 会话 编号 -o 目录 [--fps 25/1] [--reference 起点:长度]
          重建 MP4，自动尝试保留 AAC 原声，参考 moov 的起点和长度使用字节
  report 来源 -s 会话 -o 目录
  wps 备份目录 [-o 输出目录 --ids 1 2]
  md-info 单个成员，或 md-info 首成员 --raid md [--member 其他成员]
  bitlocker-info 来源，解锁加 --bitlocker-slot 编号（标准输入提供密码或 48 位恢复密码）
  luks-info 来源，解锁加 --luks-slot 编号（标准输入提供原始口令，读至 EOF）
  lvm-list 来源 [--container 起点:长度]，访问逻辑卷加 --lv VG/LV
  阵列使用首成员作为来源，添加 --raid 0|1|5|6|10|linear|md --member 路径（缺盘用 -）
       [--stripe 65536] [--offset 0] [--layout left-symmetric]
deep 先查可读目录，再按文件特征扫描。formats 列出特征类型。
仅按目录查找的类型（如 txt、csv、py）可用于 deep，需有可读目录。
扫描会话使用 .jiyi v1 格式。示例  jiyi-recover scan disk.img -s case.jiyi
设备读取需 --allow-device。同盘写入可能永久覆盖待恢复内容，确认风险后加 --allow-same-disk。"
);

#[derive(Default)]
struct Args {
    pos: Vec<OsString>,
    flags: HashSet<String>,
    opts: HashMap<String, Vec<OsString>>,
}
impl Args {
    fn parse(args: Vec<OsString>) -> Result<Self> {
        let mut a = Self::default();
        let mut iter = args.into_iter().peekable();
        while let Some(mut name) = iter.next() {
            if name == "-s" {
                name = "--session".into()
            }
            if name == "-o" {
                name = "--output".into()
            }
            if !name.as_bytes().starts_with(b"-") || name == "-" {
                a.pos.push(name);
                continue;
            }
            let mut parts = name.as_bytes().splitn(2, |b| *b == b'=');
            let key = std::str::from_utf8(parts.next().unwrap_or_default())
                .map_err(|_| "选项名称必须为 UTF-8")?;
            let inline = parts.next().map(|v| OsStr::from_bytes(v).to_owned());
            if a.flags.contains(key) || key != "--member" && a.opts.contains_key(key) {
                return Err(format!("重复参数 {key}").into());
            }
            match key {
                "--bitlocker-slot" | "--luks-slot" | "--container" | "--lv" | "--member"
                | "--stripe" | "--raid" | "--layout" | "--offset" | "--ids" | "--type"
                | "--fps" | "--reference" | "--folder" | "--session" | "--output" | "--resume"
                | "--resume-map" | "--name-encoding" | "--mode" | "--range" | "--types"
                | "--align" | "--volume" => {
                    let mut values = vec![];
                    if let Some(v) = inline {
                        values.push(v)
                    } else {
                        while iter.peek().is_some_and(|s| {
                            !s.as_bytes().starts_with(b"-") || key == "--member" && s == "-"
                        }) {
                            values.push(iter.next().unwrap());
                            if !matches!(key, "--ids" | "--type") {
                                break;
                            }
                        }
                    }
                    if values.is_empty() || values.iter().any(|s| s.is_empty()) {
                        return Err(format!("缺少参数值 {key}").into());
                    }
                    if !matches!(
                        key,
                        "--session" | "--member" | "--output" | "--resume" | "--resume-map"
                    ) && values.iter().any(|s| s.to_str().is_none())
                    {
                        return Err(format!("{key} 的参数必须为 UTF-8").into());
                    }
                    a.opts.entry(key.into()).or_default().extend(values);
                }
                "--version" | "--live" | "--agree" | "--allow-device" | "--allow-same-disk"
                | "--next-batch" | "--fragments" | "--review-regions" | "--find-names"
                | "--assess" | "--rescue" | "--all" | "--streams"
                    if inline.is_none() =>
                {
                    a.flags.insert(key.into());
                }
                _ => return Err(format!("未知选项 {key}").into()),
            }
        }
        Ok(a)
    }
    fn has(&self, s: &str) -> bool {
        self.flags.contains(s) || self.opts.contains_key(s)
    }
    fn opt(&self, key: &str) -> Option<&str> {
        self.opts.get(key)?.first()?.to_str()
    }
    fn optional_path(&self, key: &str) -> Option<&Path> {
        self.opts.get(key)?.first().map(Path::new)
    }
    fn path(&self, key: &str) -> Result<&Path> {
        self.optional_path(key)
            .ok_or_else(|| format!("缺少 {key}").into())
    }
    fn output(&self, src: &Source, dir: &Path, image: bool) -> Result<Target> {
        let t = src.output(dir, image)?;
        if !t.risk.is_empty() {
            eprintln!(
                "高风险  {}，写入可能永久覆盖数据，请改用另一块物理磁盘。",
                t.risk
            );
            if !self.has("--allow-same-disk") {
                return Err("如确认接受本次覆盖风险，请加 --allow-same-disk".into());
            }
        }
        Ok(t)
    }
    fn select(&self, idx: &mut Index, required: bool) -> Result<()> {
        let folder = self.opt("--folder").map(|s| s.trim_matches('/'));
        let ext = self.opts.get("--type");
        let mut ids = HashSet::new();
        if let Some(list) = self.opts.get("--ids") {
            for s in list {
                let id = s.to_str().ok_or("候选编号无效")?.parse::<usize>()?;
                idx.item(id)?;
                ids.insert(id);
            }
        }
        let criteria = usize::from(!ids.is_empty())
            + usize::from(folder.is_some() || ext.is_some())
            + usize::from(self.has("--all"));
        if criteria > 1 || criteria == 0 && required || folder == Some("") {
            return Err("请指定一组有效的 ID、目录和类型筛选条件或 --all".into());
        }
        let prefix = folder.map(|s| format!("{s}/"));
        // list 缺省打印全部候选，recover 必须明确选择。两者均不改写源会话。
        for h in &mut idx.rows {
            let yes = (ids.is_empty() || ids.contains(&h.id))
                && prefix
                    .as_ref()
                    .is_none_or(|s| h.path_state == "full" && h.name.starts_with(s))
                && ext.is_none_or(|kinds| {
                    kinds
                        .iter()
                        .filter_map(|s| s.to_str())
                        .any(|s| h.ext.eq_ignore_ascii_case(s.trim_start_matches('.')))
                });
            h.selected = u8::from(yes)
        }
        Ok(())
    }
}
extern "C" fn interrupt(_: i32) {
    STOP.store(true, Relaxed)
}
pub fn self_test() -> Value {
    // Published known-answer vectors check both implementations in the worker
    // independently of the host CPU, byte order and the parent process.
    let hash = engine::json_input("hash", b"abc").is_ok_and(|v| {
        v["sha256"] == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            && v["sm3"] == "66c7f0f462eeedd9d1f2d46bdc10e4e24167c4875cf2f7a2297da02b8f4ba8e0"
    });
    let disks = devices().is_ok();
    let free = available();
    json!({
        "version": VERSION, "arch": env::consts::ARCH, "os": env::consts::OS,
        "byte_order": if cfg!(target_endian = "little") { "little" } else { "big" },
        "passed": hash && (disks || !cfg!(target_os="linux")),
        "engine_hash": hash, "device_list": disks, "memory_available": free,
        "index_budget": budget(free,0), "session_format": jiyi_core::SESSION_FORMAT
    })
}
pub fn run(args: Vec<String>, live: bool) -> Result<i32> {
    run_os(args.into_iter().map(OsString::from).collect(), live)
}

pub fn run_os(args: Vec<OsString>, live: bool) -> Result<i32> {
    if args.iter().any(|s| s == "--help" || s == "-h") {
        println!("{HELP}");
        return Ok(0);
    }
    let a = Args::parse(args)?;
    if a.has("--version") {
        if !a.pos.is_empty()
            || !a.opts.is_empty()
            || a.flags
                .iter()
                .any(|s| !matches!(s.as_str(), "--live" | "--agree" | "--version"))
        {
            return Err("版本查询请单独使用 --version".into());
        }
        println!("{VERSION}");
        return Ok(0);
    }
    let action = a.pos.first().and_then(|s| s.to_str()).ok_or(HELP)?;
    if action == "formats" {
        println!("{}", json!(formats::catalog()));
        return Ok(0);
    }
    let scope_requested = ["--range", "--types", "--align"].iter().any(|s| a.has(s));
    if scope_requested && action != "scan" && action != "partitions"
        || a.has("--volume") && action != "scan"
        || action == "partitions" && (a.has("--types") || a.has("--align"))
    {
        return Err("该命令不支持这些扫描选项".into());
    }
    if action == "accept-license" {
        println!("{}", plain_terms());
        if !live && a.has("--agree") {
            accept(true)?;
            println!("已在本机记录同意。")
        } else {
            println!("同意本次操作请在命令前加 --agree。若希望在本机保存同意记录，可运行 jiyi-recover accept-license --agree。")
        };
        return Ok(0);
    }
    if !a.has("--agree") && (live || !accepted()) {
        return Err("请先运行 jiyi-recover accept-license 阅读协议。同意后可在命令前加入 --agree，仅本次有效。".into());
    }
    unsafe {
        libc::signal(libc::SIGINT, interrupt as *const () as libc::sighandler_t);
    }
    if action == "self-test" {
        let v = self_test();
        println!("{v}");
        return Ok(if v["passed"] == true { 0 } else { 6 });
    }
    if action == "devices" {
        for d in devices()? {
            println!("{d}")
        }
        return Ok(0);
    }
    if (a.has("--fps") || a.has("--reference")) && action != "rebuild-video" {
        return Err("帧率和参考索引仅用于 rebuild-video".into());
    }
    if a.pos.len()
        != if action == "preview" || action == "rebuild-video" && a.has("--output") {
            3
        } else {
            2
        }
    {
        return Err(HELP.into());
    }
    let path = Path::new(&a.pos[1]);
    match action {
        "verify" => {
            let plan = files::verify::verify_plan(path)?;
            println!(
                "{}",
                json!({"verified":plan.total, "conflicts":plan.conflicts,
                "scope":"仅核对副本与导出时的摘要，原文件内容及归属仍需确认"})
            );
            return Ok(0);
        }
        "gap-map" => {
            println!("{}", imaging::gaps(path)?);
            return Ok(0);
        }
        "md-info" | "bitlocker-info" | "luks-info" | "lvm-list" | "partitions" | "scan"
        | "image" | "list" | "rebuild-video" | "preview" | "report" | "recover" | "wps" => {}
        _ => return Err(HELP.into()),
    }
    let encoding = match a.opt("--name-encoding") {
        Some(_) if action != "recover" => return Err("--name-encoding 仅用于 recover".into()),
        None | Some("auto") => formats::NameEncoding::Auto,
        Some("utf-8" | "utf8") => formats::NameEncoding::Utf8,
        Some("gb18030" | "gbk") => formats::NameEncoding::Gb18030,
        Some("hex") => formats::NameEncoding::Escaped,
        _ => return Err("文件名编码可选 auto、utf-8、gb18030 或 hex".into()),
    };
    for key in ["--session", "--resume"] {
        if let Some(path) = a.optional_path(key) {
            check_session_path(path)?;
        }
    }
    let array_options = ["--member", "--stripe", "--offset", "--layout"]
        .iter()
        .any(|key| a.has(key));
    if array_options && !a.has("--raid") || action == "wps" && a.has("--raid") {
        return Err("请为磁盘来源指定阵列级别".into());
    }
    let mut sess = if let Some(level) = a.opt("--raid") {
        let mut paths = vec![path.to_owned()];
        paths.extend(
            a.opts
                .get("--member")
                .into_iter()
                .flatten()
                .map(PathBuf::from),
        );
        let opts = disk::Options {
            raid: level.into(),
            device: a.has("--allow-device"),
            stripe: a.opt("--stripe").unwrap_or("65536").parse()?,
            offset: a.opt("--offset").unwrap_or("0").parse()?,
            layout: a.opt("--layout").unwrap_or("left-symmetric").into(),
            ..Default::default()
        };
        Session::new(Source::array(&paths, &opts, Access::CommandLine)?)
    } else if action == "wps" {
        wps::inventory(path)?
    } else {
        Session::new(Source::open(
            path,
            a.has("--allow-device"),
            Access::CommandLine,
        )?)
    };
    if action == "md-info" {
        println!(
            "{}",
            disk::mdadm::describe(&sess.src.file, 0, sess.src.size)?
        );
        return Ok(0);
    }
    if a.has("--luks-slot") && a.has("--bitlocker-slot") {
        return Err("每次仅能选择一种解锁方式".into());
    }
    if a.has("--bitlocker-slot")
        || action == "bitlocker-info"
        || a.has("--lv")
        || action == "lvm-list"
        || a.has("--container")
        || a.has("--luks-slot")
        || action == "luks-info"
    {
        let slice = if let Some(spec) = a.opt("--container") {
            let v = discover::select(&sess.src.file, sess.src.size, spec)?;
            (v.base, v.len)
        } else {
            (0, sess.src.size)
        };
        if action == "bitlocker-info" {
            println!(
                "{}",
                json!(bitlocker::inspect(&sess.src.file, slice.0, slice.1)?)
            );
            return Ok(0);
        }
        if action == "luks-info" {
            println!(
                "{}",
                json!(luks::inspect(&sess.src.file, slice.0, slice.1)?)
            );
            return Ok(0);
        }
        let unlocked = a.has("--luks-slot") || a.has("--bitlocker-slot");
        let slice = if let Some(slot) = a.opt("--bitlocker-slot") {
            sess = Session::new(sess.src.unlock_bitlocker(
                slice.0,
                slice.1,
                slot.parse()?,
                crypt::credential_stdin()?,
            )?);
            (0, sess.src.size)
        } else if let Some(slot) = a.opt("--luks-slot") {
            sess = Session::new(sess.src.unlock_luks(
                slice.0,
                slice.1,
                slot.parse()?,
                crypt::credential_stdin()?,
            )?);
            (0, sess.src.size)
        } else {
            slice
        };
        if action == "lvm-list" {
            for item in sess.src.logical_volumes(&[slice])? {
                println!("{}", json!(item))
            }
            return Ok(0);
        }
        if let Some(name) = a.opt("--lv") {
            sess = Session::new(sess.src.logical(&lvm::Selection {
                name: name.into(),
                pvs: vec![slice],
            })?)
        } else if !unlocked {
            return Err("请选择逻辑卷".into());
        }
    }
    if !sess.src.warning().is_empty() {
        eprintln!("{}", sess.src.warning())
    }
    let scope = if scope_requested {
        Some(formats::Scope::parse(
            a.opt("--types").unwrap_or(""),
            a.opt("--range").unwrap_or(":"),
            a.opt("--align").unwrap_or("0"),
            sess.src.size,
        )?)
    } else {
        None
    };
    if action == "partitions" {
        for found in sess.discover(&scope.unwrap_or_default())? {
            println!("{}", json!(found));
        }
        return Ok(0);
    }
    if action == "image" {
        let dir = a.output(&sess.src, a.path("--output")?, true)?;
        let resume = a.optional_path("--resume-map");
        if resume.is_some() && a.has("--rescue") {
            return Err("请选择一种镜像方式".into());
        }
        let rescue = resume.is_some() || a.has("--rescue");
        match imaging::image(&mut sess.src, &dir, rescue, resume) {
            Ok(p) => println!(
                "{}",
                json!({"image":p.to_string_lossy(),"verification":"已完成全量回读并核对 SHA-256。来源如有并发写入，内容可能来自不同时间。"})
            ),
            Err(e) if rescue => {
                eprintln!("{e}");
                return Ok(5);
            }
            Err(e) => return Err(e),
        }
        return Ok(0);
    }
    if action == "scan" {
        let save = a.optional_path("--session");
        let destination = save
            .map(|p| {
                a.output(
                    &sess.src,
                    p.parent()
                        .filter(|s| !s.as_os_str().is_empty())
                        .unwrap_or(Path::new(".")),
                    false,
                )
            })
            .transpose()?;
        if save.is_some_and(|p| p.symlink_metadata().is_ok()) {
            return Err("请选择未使用的新会话文件名".into());
        }
        let special = ["--next-batch", "--fragments", "--review-regions"]
            .into_iter()
            .filter(|s| a.has(s))
            .count();
        if special > 0
            && (special > 1
                || !a.has("--resume")
                || save.is_none()
                || a.has("--mode")
                || scope_requested
                || a.has("--volume")
                || a.has("--find-names"))
        {
            return Err("分批、碎片或补扫请单独使用 --resume 已保存会话 -s 新会话".into());
        }
        if let Some(name) = a.optional_path("--resume") {
            sess.load(name, false)?
        }
        if scope_requested && a.has("--find-names") && a.has("--resume") {
            return Err("补找原名请单独执行".into());
        }
        if let Some(offset) = a.opt("--volume") {
            sess.select_volume(Some(offset))?;
        }
        let default_mode = if scope_requested {
            "deep"
        } else if a.has("--volume") {
            "quick"
        } else {
            &sess.mode
        };
        let mode = a.opt("--mode").unwrap_or(default_mode).to_owned();
        if let Some(scope) = scope {
            sess.configure(&mode, scope)?;
        }
        let mut interrupted = false;
        let result = (|| -> Result<()> {
            if a.has("--fragments") {
                return sess.fragments();
            }
            if a.has("--review-regions") {
                return sess.review();
            }
            if a.has("--next-batch") {
                sess.next_batch()?
            }
            if !a.has("--find-names") || !a.has("--resume") {
                interrupted = sess.observed(&mode, false, None)? == ScanOutcome::Stopped;
            }
            if a.has("--find-names") && !interrupted && !stopped() {
                sess.names(true)?
            }
            Ok(())
        })();
        if !stopped() {
            result?
        }
        if let (Some(t), Some(p)) = (destination, save) {
            sess.save(&t, p)?
        }
        let guide = || {
            if special != 0 && !a.has("--next-batch") || a.has("--find-names") && a.has("--resume")
            {
                return;
            }
            if sess
                .points
                .get(&mode)
                .is_some_and(|p| !p.limit_reached.is_empty())
            {
                return;
            }
            if save.is_some() && sess.fragment_action().is_some() {
                eprintln!("文件不完整或视频打不开？可单独查找碎片与视频，将检查整个来源并保留深扫断点。\njiyi-recover scan 原扫描来源 --resume 已保存会话.jiyi --fragments -s 新会话.jiyi");
            } else {
                eprintln!("如需查找碎片与视频，请先用 --mode deep -s 会话.jiyi 全区深扫，不限类型、范围和对齐，再用 --resume 会话.jiyi --fragments -s 新会话.jiyi。");
            }
        };
        if interrupted || stopped() {
            if sess.notice.is_empty() {
                eprintln!("已停止扫描。");
            } else {
                eprintln!("{}", sess.notes());
            }
            guide();
            return Ok(130);
        }
        for h in &sess.index.rows {
            println!("{}", serde_json::to_string(h)?)
        }
        let notes = sess.notes();
        if !notes.is_empty() {
            eprintln!("{notes}")
        }
        guide();
        if sess
            .points
            .get(&sess.mode)
            .is_some_and(|p| !p.limit_reached.is_empty())
            || a.has("--review-regions")
                && sess.points.values().any(|p| p.regions.len() > p.reviewed)
        {
            return Ok(4);
        }
        return Ok(0);
    }
    if action == "wps" && !sess.notice.is_empty() {
        eprintln!("{}", sess.notice);
    }
    if action != "wps" {
        sess.load(a.path("--session")?, false)?
    }
    if action == "rebuild-video" {
        let Some(dir) = a.optional_path("--output") else {
            let plans = sess
                .points
                .get("deep")
                .map_or(&[][..], |p| p.rebuilds.as_slice());
            if plans.is_empty() {
                eprintln!("没有可重建的片段，请先完成碎片查找");
            }
            for (i, plan) in plans.iter().enumerate() {
                println!(
                    "{}",
                    json!({"id":i+1,"video":plan,"needs_reference":plan.width==0})
                );
            }
            return Ok(0);
        };
        let index = a.pos[2]
            .to_str()
            .and_then(|s| s.parse::<usize>().ok())
            .and_then(|i| i.checked_sub(1))
            .ok_or("请指定从 1 开始的重建编号")?;
        let rate = a
            .opt("--fps")
            .map(|s| -> Result<_> {
                let (n, d) = s.split_once('/').unwrap_or((s, "1"));
                Ok((n.parse()?, d.parse()?))
            })
            .transpose()?;
        let reference = a
            .opt("--reference")
            .map(|s| -> Result<_> {
                let (start, len) = s.split_once(':').ok_or("参考索引使用 起点:长度")?;
                Ok((start.parse()?, len.parse()?))
            })
            .transpose()?;
        let target = a.output(&sess.src, dir, false)?;
        println!(
            "{}",
            files::rebuild_video(&mut sess, &target, index, rate, reference)?
        );
        return Ok(0);
    }
    if action == "preview" {
        let h = sess
            .index
            .item(a.pos[2].to_str().ok_or("候选编号无效")?.parse()?)?;
        let data = preview(&mut sess.src, h)?;
        println!("{}", json!({"text":data.text,"hex":data.hex}));
        return Ok(0);
    }
    if action == "list" || action == "wps" && !a.has("--output") {
        let original: Vec<_> = sess.index.rows.iter().map(|h| h.selected).collect();
        a.select(&mut sess.index, false)?;
        if a.has("--assess") && action == "list" {
            sess.assess()?
        }
        for (h, selected) in sess.index.rows.iter_mut().zip(original) {
            let matched = h.selected == 1;
            h.selected = selected;
            if matched {
                println!("{}", serde_json::to_string(h)?)
            }
        }
        return Ok(0);
    }
    if action != "report" {
        a.select(&mut sess.index, true)?
    }
    let dir = a.output(&sess.src, a.path("--output")?, false)?;
    let result = files::export_with_encoding(
        &mut sess,
        &dir,
        action == "report",
        a.has("--streams"),
        encoding,
    )?;
    println!("{result}");
    Ok(if stopped() {
        130
    } else if result["failed"] != 0 {
        3
    } else {
        0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_raw_path_bytes_in_positional_values_and_inline_options() {
        let source = OsStr::from_bytes(b"disk-\xfd.img");
        let option = OsStr::from_bytes(b"--session=case-\xfc.jiyi");
        let args = Args::parse(vec!["scan".into(), source.into(), option.into()]).unwrap();
        assert_eq!(args.pos[1], source);
        assert_eq!(
            args.path("--session").unwrap().as_os_str().as_bytes(),
            b"case-\xfc.jiyi"
        );
        assert!(Args::parse(vec!["scan".into(), "--mode".into(), source.into()]).is_err());
    }
}
