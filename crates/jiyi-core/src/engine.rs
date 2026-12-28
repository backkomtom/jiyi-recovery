//! 引擎协议入口：从继承的只读描述符构造来源，并把扫描结果以 JSON 行写往标准输出。
use super::*;
mod budget;
#[cfg(all(test, unix))]
mod input_boundaries;
use budget::Budget;

pub(crate) struct Source {
    pub(crate) file: disk::Disk,
    pub(crate) size: usize,
    pub(crate) base: usize,
    /// Offset of this view in the coordinates of the caller.
    pub(crate) origin: usize,
    pub(crate) budget: Budget,
    /// Blocks that failed to read. Scans see zeros there and must not offer them.
    bad: std::cell::RefCell<std::collections::BTreeSet<usize>>,
    #[cfg(test)]
    pub(crate) faults: std::cell::RefCell<Vec<std::ops::Range<usize>>>,
    #[cfg(test)]
    pub(crate) output: std::cell::RefCell<Vec<serde_json::Value>>,
}

impl Source {
    pub(crate) fn new(file: disk::Disk, base: usize, size: usize) -> Self {
        Self {
            file,
            base,
            size,
            origin: 0,
            budget: Budget::new(size),
            bad: std::cell::RefCell::default(),
            #[cfg(test)]
            faults: std::cell::RefCell::default(),
            #[cfg(test)]
            output: std::cell::RefCell::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture(bytes: &[u8]) -> Self {
        use std::{
            fs,
            io::Write,
            os::unix::fs::OpenOptionsExt,
            sync::atomic::{AtomicUsize, Ordering},
        };
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "jiyi-metadata-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        fs::remove_file(path).unwrap();
        file.write_all(bytes).unwrap();
        Self::new(disk::Disk::Raw(file), 0, bytes.len())
    }

    pub(crate) fn emit(&self, row: serde_json::Value) -> Result<()> {
        self.budget.check()?;
        self.publish(row);
        Ok(())
    }

    fn publish(&self, row: serde_json::Value) {
        #[cfg(test)]
        self.output.borrow_mut().push(row);
        #[cfg(not(test))]
        println!("{row}");
    }

    fn finish_walk(&self, result: Result<()>) -> Result<()> {
        if let Some(limit) = self.budget.limit() {
            // Keep the last published checkpoint. A metadata limit does not
            // describe a new byte offset, especially during free-space carving.
            self.publish(json!({"limit":limit}));
            return Ok(());
        }
        result
    }
    pub(crate) fn quick(&self, action: &str, targets: &HashMap<usize, usize>) -> Result<()> {
        let boot = discover::boot(&self.file, self.base as u64, self.size as u64)?;
        if let Some((sb, _)) =
            discover::probe::btrfs(&self.file, self.base as u64, self.size as u64)
        {
            return btrfs::recover(self, &sb, action, targets);
        }
        let action = if action == "quick-encoded" {
            "quick"
        } else {
            action
        };
        if discover::probe::f2fs(&self.file, self.base as u64, self.size as u64).is_some() {
            return f2fs::recover(self, action, targets);
        }
        if &boot[..4] == b"XFSB" {
            xfs::recover(self, action, targets)
        } else if &boot[32..36] == b"NXSB" {
            apple::apfs(self, action, targets)
        } else if matches!(self.read(1024, 4)?.as_slice(), b"H+\0\x04" | b"HX\0\x05") {
            apple::hfs(self, action, targets)
        } else if &boot[3..11] == b"NTFS    " {
            ntfs::recover(self, &boot, action, targets)
        } else if fat::supported(&boot) {
            fat::recover(self, &boot, action, targets)
        } else {
            if discover::probe::ext_copies(&self.file, self.base as u64, self.size as u64)
                .next()
                .is_none()
            {
                if discover::probe::xfs_at(&self.file, self.base as u64, self.size as u64).is_some()
                {
                    return xfs::recover(self, action, targets);
                }
                if let Some(v) = ntfs::infer(self, &boot) {
                    return ntfs::recover(self, &v, action, targets);
                }
            }
            ext4::recover(self, action, targets)
        }
    }
    pub(crate) fn read(&self, p: usize, n: usize) -> io::Result<Vec<u8>> {
        self.budget.read(n)?;
        self.read_data(p, n)
    }
    pub(crate) fn read_data(&self, p: usize, n: usize) -> io::Result<Vec<u8>> {
        let mut b = Vec::new();
        self.read_into(p, n, &mut b)?;
        Ok(b)
    }
    pub(crate) fn read_into(&self, p: usize, n: usize, b: &mut Vec<u8>) -> io::Result<()> {
        if p > self.size || n > 128 * MIB || n > self.size.saturating_sub(p) {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "读取范围超过来源边界",
            ));
        }
        b.resize(n, 0);
        self.device(p, b)
    }

    fn device(&self, p: usize, b: &mut [u8]) -> io::Result<()> {
        #[cfg(test)]
        if self
            .faults
            .borrow()
            .iter()
            .any(|f| f.start < p + b.len() && p < f.end)
        {
            return Err(io::Error::from_raw_os_error(libc::EIO));
        }
        self.file.read_exact_at(b, (self.base + p) as u64)
    }

    /// Read past isolated bad sectors. Only the affected 4 KiB blocks are
    /// zeroed and remembered. A vanished or failing device still ends the scan.
    pub(crate) fn salvage_into(&self, p: usize, n: usize, b: &mut Vec<u8>) -> io::Result<()> {
        const BLOCK: usize = fragments::BLOCK;
        let Err(error) = self.read_into(p, n, b) else {
            return Ok(());
        };
        // Everything except a media error is final.
        if error.raw_os_error() != Some(libc::EIO) {
            return Err(error);
        }
        let mut at = p;
        let mut failed = 0;
        while at < p + n {
            let end = (at / BLOCK + 1) * BLOCK;
            let end = end.min(p + n);
            let part = &mut b[at - p..end - p];
            if self.unreadable(at, 1) {
                part.fill(0);
            } else if let Err(error) = self.device(at, part) {
                part.fill(0);
                failed += 1;
                let mut bad = self.bad.borrow_mut();
                bad.insert(at / BLOCK);
                if error.raw_os_error() != Some(libc::EIO)
                    || failed == n.div_ceil(BLOCK) && failed > 64
                    || bad.len() > 65536
                {
                    return Err(error);
                }
            }
            at = end;
        }
        Ok(())
    }

    pub(crate) fn salvage(&self, p: usize, n: usize) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.salvage_into(p, n, &mut bytes)?;
        Ok(bytes)
    }

    pub(crate) fn unreadable(&self, p: usize, n: usize) -> bool {
        let last = (p + n.max(1) - 1) / fragments::BLOCK;
        self.bad
            .borrow()
            .range(p / fragments::BLOCK..=last)
            .next()
            .is_some()
    }

    pub(crate) fn unreadable_blocks(&self) -> usize {
        self.bad.borrow().len()
    }
}

#[cfg(unix)]
fn targets() -> Result<HashMap<usize, usize>> {
    let mut data = io::stdin().lock();
    let mut buf = [0; 16];
    let mut locations = HashMap::new();
    while data.read(&mut buf[..1])? != 0 {
        data.read_exact(&mut buf[1..])?;
        if locations.len() >= MAX_HITS {
            return Err("待核对文件超过本版上限，请分区扫描".into());
        }
        locations.insert(wide(&buf, 0), wide(&buf, 8));
    }
    Ok(locations)
}

#[cfg(unix)]
pub(crate) fn run(mut args: Vec<String>) -> Result<()> {
    unsafe {
        libc::setrlimit(
            libc::RLIMIT_CORE,
            &libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            },
        );
    }
    let view = inherited::take_view(&mut args)?;
    let action = args.get(1).ok_or("缺少操作")?.as_str();
    if matches!(action, "smart" | "gap-map" | "related") {
        return insights::run(action);
    }
    if action == "wps-folders" {
        return backups::run(&args);
    }
    if action == "preview-archive" {
        return preview::run();
    }
    if let Some(ext) = action.strip_prefix("inspect-") {
        return assessment::inspect(ext);
    }
    if action == "report" {
        return report::run(&args);
    }
    if action == "session-save" {
        return session::save();
    }
    if action == "session-load" {
        return session::load(&args);
    }
    if action == "assess" {
        return assessment::run(&args, view);
    }
    if action == "hash" {
        let (mut sha, mut sm) = (Sha256::new(), Sm3::new());
        let mut buf = vec![0; MIB];
        let mut data = io::stdin().lock();
        loop {
            let n = data.read(&mut buf)?;
            if n == 0 {
                break;
            }
            sha.update(&buf[..n]);
            sm.update(&buf[..n]);
        }
        println!(
            "{}",
            json!({"sha256":format!("{:x}",sha.finalize()),"sm3":format!("{:x}",sm.finalize())})
        );
        return Ok(());
    }
    if matches!(
        action,
        "image-copy"
            | "image-verify"
            | "copy-ranges"
            | "verify-ranges"
            | "rescue-copy"
            | "rebuild-video"
    ) {
        return imaging::run(action, &args, view);
    }
    if matches!(action, "office" | "streams" | "office-fd" | "streams-fd") {
        let extract = action.starts_with("streams");
        let input = unsafe { File::from_raw_fd(0) };
        let meta = input.metadata()?;
        let info = if meta.is_file() {
            if meta.len() > (128 * MIB) as u64 {
                return Err("复合文档超出结构检查范围".into());
            }
            office::inspect_file(&input, 0, meta.len() as usize, extract, None)
        } else if action.ends_with("-fd") {
            return Err("结构检查需要已打开的普通文件".into());
        } else {
            let mut data = Vec::new();
            input.take((16 * MIB + 1) as u64).read_to_end(&mut data)?;
            if data.len() > 16 * MIB {
                return Err("文档过大，已跳过正文预览".into());
            }
            office::inspect(&data, extract)
        }
        .ok_or("复合文档目录或主数据流损坏")?;
        println!("{}", serde_json::to_string(&info)?);
        return Ok(());
    }
    // The parent passes an already opened, read-only image or block descriptor.
    let size = args.get(2).ok_or("缺少来源长度")?.parse::<usize>()?;
    // luks-unlock SIZE SLOT BASE FD consumes the exact password bytes to EOF.
    // Only volume capacity and discovered children leave the worker.
    if matches!(action, "luks-unlock" | "bitlocker-unlock") {
        let base = args.get(4).ok_or("缺少卷偏移")?.parse::<u64>()?;
        let end = base.checked_add(size as u64).ok_or("卷偏移越界")?;
        let slot = args.get(3).ok_or("缺少密钥槽")?.parse::<u32>()?;
        let source = imaging::read_only(args.get(5), view)?;
        let secret = crypt::credential_stdin()?;
        let map = if action == "luks-unlock" {
            luks::unlock(&source, base, size as u64, slot, &secret)?
        } else {
            bitlocker::unlock(&source, base, size as u64, slot, &secret)?
        };
        drop(secret);
        let len = map.layout.size;
        let disk = disk::Disk::Mapped(Box::new(source), disk::Mapping::Crypt(Box::new(map)), end);
        println!(
            "{}",
            json!({"size":len,"volumes":discover::volumes(&disk,len)?})
        );
        return Ok(());
    }
    // For name lookups stdin carries a compact list of existing scan extents.
    // The separately inherited source descriptor is always opened read-only.
    let lookup = matches!(action, "names" | "link" | "link-free");
    let base: usize = args.get(4).map_or(Ok(0), |v| v.parse())?;
    if base
        .checked_add(size)
        .is_none_or(|end| end > i64::MAX as usize)
    {
        return Err("无效的来源位置".into());
    }
    let file = if lookup {
        imaging::read_only(args.get(5), view)?
    } else {
        inherited::disk(unsafe { File::from_raw_fd(0) }, view)?
    };
    let mut src = Source::new(file, base, size);
    let start = args.get(3).map_or(Ok(0), |v| v.parse())?;
    match action {
        "quick" | "quick-encoded" | "names" | "link" | "link-free" => {
            let locations = if lookup { targets()? } else { HashMap::new() };
            src.finish_walk(src.quick(action, &locations))?;
        }
        "md-info" => println!(
            "{}",
            disk::mdadm::describe(&src.file, base as u64, size as u64)?
        ),
        "bitlocker-info" => println!(
            "{}",
            json!(bitlocker::inspect(&src.file, base as u64, size as u64)?)
        ),
        "luks-info" => println!(
            "{}",
            json!(luks::inspect(&src.file, base as u64, size as u64)?)
        ),
        "lvm-list" => {
            for info in lvm::enumerate(
                &src.file,
                (base + size) as u64,
                &[(base as u64, size as u64)],
            )? {
                println!("{}", json!(info))
            }
        }
        "fragments" => fragments::scan(&mut src, start)?,
        "free" | "deep" => {
            if args
                .iter()
                .any(|s| s.starts_with("window=") && s != "window=reuse")
            {
                return Err("未知扫描窗口模式".into());
            }
            let scope: formats::Scope = args
                .iter()
                .find_map(|s| s.strip_prefix("scope="))
                .map(serde_json::from_str)
                .transpose()?
                .unwrap_or_default();
            let review_end = args
                .get(5)
                .filter(|v| !v.starts_with("scope=") && !v.starts_with("window="))
                .map(|value| value.parse::<usize>())
                .transpose()?;
            if review_end.is_some_and(|end| end <= start || end > size || end - start > MIB) {
                return Err("补扫范围无效".into());
            }
            if action == "free" {
                let result = ext4::free_ranges(&src, start).and_then(|ranges| {
                    carve::scan_windows(&src, start, ranges, review_end, &scope, true)
                });
                src.finish_walk(result)?;
            } else {
                carve::scan_windows(&src, start, [Ok((0, src.size))], review_end, &scope, true)?;
            }
        }
        _ => return Err("不支持的扫描方式".into()),
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn run(_args: Vec<String>) -> Result<()> {
    Err("当前平台的引擎仅支持只读文件访问".into())
}

#[cfg(all(unix, test))]
mod tests {
    use super::*;

    #[test]
    fn metadata_limits_survive_optional_reads_and_do_not_cut_carving_windows() {
        let src = Source::fixture(&[7; 1024]);
        src.budget.restrict(16, 4);
        assert_eq!(src.read(0, 16).unwrap(), [7; 16]);
        assert!(src.read(16, 1).is_err());
        assert_eq!(src.budget.limit(), Some("reads"));
        assert!(src.emit(json!({"position":1024})).is_err());
        assert!(src.finish_walk(Ok(())).is_ok());
        assert_eq!(src.output.take(), [json!({"limit":"reads"})]);
        assert_eq!(src.read_data(0, 1024).unwrap(), [7; 1024]);
        assert!(src.read_data(1, 1024).is_err());

        let src = Source::fixture(&[0; 64]);
        src.budget.directory(32 * MIB).unwrap();
        assert!(src.budget.directory(1).is_err());
        assert_eq!(src.budget.limit(), Some("reads"));
    }

    #[test]
    fn actions_reject_missing_and_out_of_range_parameters_before_io() {
        let args = |s: &str| s.split_whitespace().map(str::to_owned).collect();
        assert_eq!(
            run(args("engine assess")).unwrap_err().to_string(),
            "缺少来源长度"
        );
        for action in ["luks-unlock", "bitlocker-unlock"] {
            let err = run(args(&format!("engine {action} 1 0 {}", u64::MAX))).unwrap_err();
            assert_eq!(err.to_string(), "卷偏移越界");
        }
        for line in [
            "engine report 2147483647",
            "engine wps-folders 2147483647",
            "engine names 1 0 0 2147483647",
        ] {
            assert!(run(args(line)).is_err());
        }
    }

    #[test]
    fn mapping_is_recognized_only_in_its_protocol_slot() {
        let v = r#"view={"options":{},"slots":[]}"#;
        for (prefix, suffix) in [
            ("engine quick 1024 0 0", ""),
            ("engine deep 1024 0 0 512 scope={}", ""),
            ("engine image-copy 1024", " 7"),
            ("engine rescue-copy 1024 4", " 7 8"),
            ("engine assess 1024 4", ""),
            ("engine names 1024 0 0 4", ""),
        ] {
            let mut args = format!("{prefix} {v}{suffix}")
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            assert!(inherited::take_view(&mut args).unwrap().is_some());
            assert_eq!(args.join(" "), format!("{prefix}{suffix}"));
        }
        for line in [
            format!("engine quick {v} 1024 0 0"),
            format!("engine assess 1 3 {v} {v}"),
        ] {
            let mut args = line.split_whitespace().map(str::to_owned).collect();
            assert!(inherited::take_view(&mut args).is_err());
            assert_eq!(args.join(" "), line);
        }
        let mut args = vec![
            "engine".to_owned(),
            "report".to_owned(),
            "view=name".to_owned(),
        ];
        assert!(inherited::take_view(&mut args).unwrap().is_none());
        assert_eq!(args[2], "view=name");
    }
}
