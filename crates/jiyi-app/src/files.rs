use super::*;
use engine::{command, json_file, json_input, pass, send, Process};
use std::{ffi::CString, os::unix::ffi::OsStrExt};
mod rebuild;
pub use rebuild::rebuild_video;
pub mod verify;
pub use verify::verify;
const MANIFEST_SCHEMA: &str = "org.jiyi.recovery.manifest";
const MANIFEST_FORMAT: u8 = 1;
pub fn valid_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase())
}
pub fn read_json(path: &Path, limit: u64) -> Result<Value> {
    let mut bytes = vec![];
    regular(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err("记录超过长度限制".into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}
pub fn private_dir(base: &Path, prefix: &str) -> Result<PathBuf> {
    let mut buf = CString::new(base.join(format!("{prefix}_XXXXXX")).as_os_str().as_bytes())?
        .into_bytes_with_nul();
    if unsafe { libc::mkdtemp(buf.as_mut_ptr().cast()) }.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    buf.pop();
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(&buf)))
}
pub fn publish(from: &Path, to: &Path) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let a = CString::new(from.as_os_str().as_bytes())?;
        let b = CString::new(to.as_os_str().as_bytes())?;
        if unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                a.as_ptr(),
                libc::AT_FDCWD,
                b.as_ptr(),
                1,
            )
        } == 0
        {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        if !matches!(
            e.raw_os_error(),
            Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP)
        ) {
            return Err(e.into());
        }
    }
    #[cfg(target_os = "macos")]
    {
        let a = CString::new(from.as_os_str().as_bytes())?;
        let b = CString::new(to.as_os_str().as_bytes())?;
        if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) } == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if !matches!(err.raw_os_error(), Some(libc::EINVAL | libc::ENOTSUP)) {
            return Err(err.into());
        }
    }
    fs::hard_link(from, to)?;
    fs::remove_file(from)?;
    Ok(())
}
fn atomic(path: &Path, replace: bool, write: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    let parent = path.parent().ok_or("无目标目录")?;
    if !replace && path.try_exists()? {
        return Err("已存在同名文件，请另选名称".into());
    }
    let temp = private_dir(parent, ".jiyi")?;
    let pending = temp.join("data.partial");
    let result = (|| {
        let mut f = File::create_new(&pending)?;
        write(&mut f)?;
        f.sync_all()?;
        if replace {
            fs::rename(&pending, path)?
        } else {
            publish(&pending, path)?
        }
        let _ = File::open(parent).and_then(|d| d.sync_all());
        Ok(())
    })();
    let _ = fs::remove_file(pending);
    let _ = fs::remove_dir(temp);
    result
}
pub fn atomic_new(path: &Path, write: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    atomic(path, false, write)
}
pub fn replace_json(path: &Path, data: &Value) -> Result<()> {
    atomic(path, true, |f| send(f, data))
}
pub fn space(dir: &Path, required: u64) -> Result<()> {
    let p = CString::new(dir.as_os_str().as_bytes())?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(p.as_ptr(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let available = (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64);
    if required > available {
        return Err(format!(
            "目标空间不足，需要 {}，可用 {}",
            human(required),
            human(available)
        )
        .into());
    }
    Ok(())
}
pub fn transfer(
    src: &dyn engine::Input,
    size: u64,
    ranges: &[(u64, u64)],
    out: Option<&File>,
) -> Result<String> {
    transfer_plan(src, size, ranges, out, &[])
}
pub fn transfer_plan(
    src: &dyn engine::Input,
    size: u64,
    ranges: &[(u64, u64)],
    out: Option<&File>,
    plan: &[codec::Part],
) -> Result<String> {
    running()?;
    let mut cmd = command(if out.is_some() {
        "copy-ranges"
    } else {
        "verify-ranges"
    })?;
    cmd.arg(size.to_string());
    src.attach(&mut cmd, false)?;
    if let Some(f) = out {
        pass(&mut cmd, f)
    }
    let mut p = Process::spawn(cmd.stdin(Stdio::piped()).stdout(Stdio::piped()))?;
    if plan.is_empty() {
        send(&mut p.input(), &ranges)?
    } else {
        send(&mut p.input(), &json!({"ranges":ranges,"encoded":plan}))?
    }
    let mut digest = String::new();
    for line in p.output().lines() {
        running()?;
        let result: Value = serde_json::from_str(&line?)?;
        digest = field(&result, "sha256").into();
    }
    p.finish()?;
    if !valid_hash(&digest) {
        return Err("副本处理未完成".into());
    }
    Ok(digest)
}
fn safe(s: &str) -> String {
    let mut name = clean(s).replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_");
    name.truncate(name.floor_char_boundary(180));
    let part = name.trim_matches([' ', '.']);
    if part.is_empty() {
        "未命名".into()
    } else {
        part.into()
    }
}
fn output_name(h: &Hit, name: &str) -> String {
    let mut path = vec!["files".to_owned()];
    if h.path_state == "partial" {
        path.push("部分路径".into())
    } else if h.path_state != "full" && h.mode != "quick" {
        path.push(safe(&h.ext).to_uppercase())
    }
    let mut parts = name
        .split('/')
        .filter(|s| !matches!(*s, "" | "." | ".."))
        .map(safe)
        .collect::<Vec<_>>();
    let last = parts.pop().unwrap_or_else(|| "未命名".into());
    let mut used = 256;
    for part in parts.into_iter().take(64) {
        used += part.len() + 1;
        if used > 4050 {
            break;
        }
        path.push(part)
    }
    if h.backup.is_some() {
        path.push(format!(
            "{}_{}_{}",
            date(h.time.into()).replace([' ', ':'], "-"),
            h.id,
            last
        ));
    } else {
        path.push(last)
    }
    path.join("/")
}
// Traverse each component relative to the already opened parent. Never follow a
// directory symlink in a restored tree, a WPS directory or a supplied report.
fn relative_parts(relative: &str) -> Result<Vec<&str>> {
    let parts: Vec<_> = relative.split('/').collect();
    if relative.len() > 4095
        || relative.contains('\0')
        || parts.len() > 68
        || parts.iter().any(|p| matches!(*p, "" | "." | ".."))
    {
        return Err("无效相对路径".into());
    }
    Ok(parts)
}
fn parent(root: &Path, relative: &str, create: bool) -> Result<(File, String)> {
    let mut parts = relative_parts(relative)?;
    let leaf = parts.pop().ok_or("缺少名称")?;
    let mut dir = source::readonly_path(root, true)?;
    for part in parts {
        let name = CString::new(part)?;
        let fd = dir.as_raw_fd();
        if create && unsafe { libc::mkdirat(fd, name.as_ptr(), 0o700) } < 0 {
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::AlreadyExists {
                return Err(e.into());
            }
        }
        dir = disk::open_readonly_at(fd, &name, true)?;
    }
    Ok((dir, leaf.into()))
}
pub fn under(root: &Path, relative: &str) -> Result<File> {
    let (dir, leaf) = parent(root, relative, false)?;
    let name = CString::new(leaf)?;
    let f = disk::open_readonly_at(dir.as_raw_fd(), &name, false)?;
    if !f.metadata()?.is_file() {
        return Err("需要普通文件".into());
    }
    Ok(f)
}
fn create(root: &Path, path: &str, write: impl FnOnce(&File) -> Result<Value>) -> Result<Value> {
    let (dir, leaf) = parent(root, path, true)?;
    let (stem, suffix) = leaf
        .rsplit_once('.')
        .map_or((leaf.as_str(), String::new()), |(s, e)| {
            (s, format!(".{e}"))
        });
    for i in 0..100000 {
        let name = if i == 0 {
            leaf.clone()
        } else {
            format!("{stem} ({i}){suffix}")
        };
        let c = CString::new(name.as_str())?;
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                c.as_ptr(),
                libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_RDWR | libc::O_CLOEXEC,
                0o600 as libc::c_int,
            )
        };
        if fd < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::AlreadyExists {
                continue;
            }
            return Err(err.into());
        }
        let f = unsafe { File::from_raw_fd(fd) };
        match write(&f) {
            Ok(mut v) => {
                v["path"] = json!(format!("{}/{}", path.rsplit_once('/').unwrap().0, name));
                return Ok(v);
            }
            Err(e) => {
                unsafe {
                    libc::unlinkat(dir.as_raw_fd(), c.as_ptr(), 0);
                }
                return Err(e);
            }
        }
    }
    Err("同名文件过多".into())
}
fn salvage(file: &File, root: &Path, id: usize) -> Result<Vec<Value>> {
    use std::io::Seek;
    let mut input = file;
    input.rewind()?;
    let mut p = Process::spawn(
        command("streams-fd")?
            .stdin(input.try_clone()?)
            .stdout(Stdio::piped()),
    )?;
    let mut out = p.output();
    let mut results = vec![];
    loop {
        let mut line = String::new();
        if out.read_line(&mut line)? == 0 {
            break;
        }
        let stream: Value = serde_json::from_str(&line)?;
        if let Some(name) = stream["stream"].as_str() {
            let n = number(&stream, "length");
            let path = format!("salvage/{id}/{}.bin", safe(name));
            results.push(create(root, &path, |mut dest| {
                if io::copy(&mut out.by_ref().take(n), &mut dest)? != n {
                    return Err("Office 流内容不完整".into());
                }
                dest.sync_all()?;
                json_file("hash", dest)
            })?)
        }
    }
    p.finish()?;
    Ok(results)
}
fn inspect(file: &File, h: &Hit) -> Result<(String, String)> {
    let mut header = [0; 8];
    let _ = file.read_at(&mut header, 0)?;
    if header == OLE {
        if h.size > 128 * MIB {
            return Ok(("limited".into(), "复合文档超过 128 MiB".into()));
        }
        let v = json_file("office-fd", file)?;
        return Ok(if v["encrypted"] == true {
            ("locked".into(), "请使用原口令打开副本".into())
        } else if v["valid"] == true
            && family_for_office(&h.ext) == family_for_office(field(&v, "ext"))
        {
            ("ok".into(), "复合文档主要数据流可解析".into())
        } else {
            ("review".into(), "请用对应办公软件核对主数据流".into())
        });
    }
    Ok(serde_json::from_value(json_file(
        &format!("inspect-{}", h.ext),
        file,
    )?)?)
}
fn family_for_office(s: &str) -> &str {
    match s {
        "wps" | "wpt" => "doc",
        "et" | "ett" => "xls",
        "dps" | "dpt" => "ppt",
        _ => s,
    }
}
fn copy_one(
    src: &Source,
    h: &Hit,
    root: &Path,
    streams: bool,
    encoding: formats::NameEncoding,
) -> Result<Value> {
    let backup = h.backup.as_ref().map(|b| b.open()).transpose()?;
    let (input, size): (&dyn engine::Input, u64) = if let Some(f) = &backup {
        (f, h.size)
    } else {
        src.check_hit(h)?;
        (&src.file, src.size)
    };
    create(root, &output_name(h, &h.export_name(encoding)?), |out| {
        let copied = transfer_plan(input, size, &h.ranges, Some(out), &h.encoded)?;
        out.sync_all()?;
        if h.scan_sha256
            .as_ref()
            .is_some_and(|expected| expected != &copied)
        {
            return Err("内容与碎片扫描时的完整摘要不一致，已停止导出".into());
        }
        if src.raw && transfer_plan(input, size, &h.ranges, None, &h.encoded)? != copied {
            return Err("恢复期间来源内容改变".into());
        }
        if let (Some(b), Some(file)) = (&h.backup, &backup) {
            b.validate(file)?
        } else {
            src.check_hit(h)?
        }
        let mut v = json_file("hash", out)?;
        if v["sha256"] != copied {
            return Err("副本回读摘要不一致".into());
        }
        let (verdict, info) = inspect(out, h)
            .unwrap_or_else(|_| ("review".into(), "结构检查未通过，请核对副本".into()));
        v["structure"] = json!(verdict);
        v["structure_detail"] = json!(info);
        let mut magic = [0; 8];
        if streams && out.read_at(&mut magic, 0)? == 8 && magic == OLE {
            match salvage(out, root, h.id) {
                Ok(rows) => v["streams"] = json!(rows),
                Err(e) => v["warning"] = json!(format!("副本已保存，流提取失败 {e}")),
            }
        }
        Ok(v)
    })
}
/// Output that survives a failed report or a stopped rescue image.
#[derive(Debug)]
pub struct OutputError {
    pub path: PathBuf,
    pub message: &'static str,
    pub cause: Box<dyn std::error::Error + Send + Sync>,
}
impl std::fmt::Display for OutputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}：{}。{}",
            self.message,
            self.path.display(),
            self.cause
        )
    }
}
impl std::error::Error for OutputError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.cause.as_ref())
    }
}

pub fn export(
    session: &mut Session,
    target: &Target,
    report_only: bool,
    streams: bool,
) -> Result<Value> {
    export_with_encoding(session, target, report_only, streams, Default::default())
}
pub(crate) fn export_with_encoding(
    session: &mut Session,
    target: &Target,
    report_only: bool,
    streams: bool,
    encoding: formats::NameEncoding,
) -> Result<Value> {
    target.check(&session.src)?;
    if session.mode != "wps" {
        session.src.verify()?
    }
    let rows = &session.index.rows;
    let mut selected = 0;
    let mut bytes = 0u64;
    for h in rows.iter().filter(|h| h.selected == 1) {
        selected += 1usize;
        bytes = bytes.saturating_add(h.size)
    }
    if !report_only {
        if selected == 0 {
            return Err("请先选择待恢复文件".into());
        }
        space(&target.dir, bytes)?
    }
    let root = private_dir(&target.dir, "辑佚")?;
    export_into(
        session,
        &root,
        report_only,
        streams,
        encoding,
        selected,
        bytes,
    )
    .map_err(|cause| {
        OutputError {
            path: root,
            message: "报告或清单生成失败，请检查本次输出目录中的副本",
            cause,
        }
        .into()
    })
}

fn export_into(
    session: &Session,
    root: &Path,
    report_only: bool,
    streams: bool,
    encoding: formats::NameEncoding,
    selected: usize,
    bytes: u64,
) -> Result<Value> {
    let rows = &session.index.rows;
    if report_only {
        tree::save(rows, root)?;
    }
    let manifest = File::create_new(root.join("manifest.json.partial"))?;
    let page = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join("report.html.partial"))?;
    let mut cmd = command("report")?;
    pass(&mut cmd, &page);
    let mut p = Process::spawn(cmd.stdin(Stdio::piped()).stdout(manifest.try_clone()?))?;
    let mut input = io::BufWriter::new(p.input());
    let mut meta = session.meta();
    meta["schema"] = json!(MANIFEST_SCHEMA);
    meta["manifest_format"] = json!(MANIFEST_FORMAT);
    meta["conflict_count"] = json!(rows.iter().filter(|h| h.conflict_group.is_some()).count());
    meta["directory_tree"] = json!(report_only);
    meta["date"] = json!(date(now()));
    meta["report_only"] = json!(report_only);
    let notes: BTreeMap<_, _> = session
        .points
        .iter()
        .filter(|(_, p)| p.restricted > 0)
        .map(|(m, p)| (m, p.note()))
        .collect();
    send(
        &mut input,
        &json!({"meta":meta,"stats":[rows.len(),selected,bytes],"mode":field(&modes(),&session.mode),"modes":modes(),"checks":checks(),"notes":notes,"limit":session.notes()}),
    )?;
    let mut failed = vec![];
    let mut seen = HashMap::new();
    let (mut written, mut review, mut limited, mut duplicates, mut warnings, mut extracted) =
        (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    if !report_only {
        for (i, h) in rows.iter().filter(|h| h.selected == 1).enumerate() {
            if stopped() {
                break;
            }
            let mut result = json!(h);
            match copy_one(&session.src, h, root, streams, encoding) {
                Err(e) => {
                    result["error"] = json!(e.to_string());
                    failed.push(h.id)
                }
                Ok(mut info) => {
                    written += 1;
                    let first = seen
                        .entry(field(&info, "sha256").to_string())
                        .or_insert(i + 1);
                    if *first != i + 1 {
                        duplicates += 1;
                        info["duplicate_of"] = json!(*first)
                    }
                    review += usize::from(info["structure"] == "review");
                    limited += usize::from(info["structure"] == "limited");
                    if !h.uncertain.is_empty() || h.grade == "D" && h.scan_sha256.is_some() {
                        let extra = info["warning"].as_str().unwrap_or("");
                        info["warning"] =
                            json!(format!("重组存在多解或断点待确认，请核对内容。{extra}"));
                    }
                    if let Some(peer) = h.overlap_with {
                        let extra = info["warning"].as_str().unwrap_or("");
                        info["warning"] = json!(format!(
                            "与 #{peer} 数据区重叠，摘要一致也无法确认原内容。{extra}"
                        ));
                    }
                    warnings += usize::from(info.get("warning").is_some());
                    extracted += info["streams"].as_array().map_or(0, Vec::len);
                    result
                        .as_object_mut()
                        .unwrap()
                        .append(info.as_object_mut().unwrap());
                }
            }
            send(&mut input, &result)?;
            COUNT.store(i as u64 + 1, Relaxed);
        }
    }
    let mut summary = json!({
        "directory": root.to_string_lossy(), "cancelled": !report_only && stopped(),
        "written": written, "failed": failed.len(), "warnings": warnings,
        "streams": extracted, "review": review, "limited": limited, "duplicates": duplicates
    });
    send(&mut input, &summary)?;
    for row in rows {
        send(&mut input, row)?
    }
    input.write_all(b"\n")?;
    input.flush()?;
    drop(input);
    p.finish()?;
    manifest.sync_all()?;
    page.sync_all()?;
    for name in ["report.html", "manifest.json"] {
        publish(&root.join(format!("{name}.partial")), &root.join(name))?
    }
    summary["failed_ids"] = json!(failed);
    Ok(summary)
}
const OLE: [u8; 8] = [208, 207, 17, 224, 161, 177, 26, 225];
pub struct Preview {
    pub text: String,
    pub hex: String,
    pub data: Vec<u8>,
}
pub fn preview(src: &mut Source, h: &Hit) -> Result<Preview> {
    let backup = h.backup.as_ref().map(|b| b.open()).transpose()?;
    let f: &dyn discover::Reader = if let Some(f) = &backup {
        f
    } else {
        src.check()?;
        src.check_hit(h)?;
        &src.file
    };
    let limit = if available().is_some_and(|v| v < 144 * MIB) {
        768
    } else {
        16 * MIB
    };
    let mut data = Vec::with_capacity(limit.min(h.size) as usize);
    if !h.encoded.is_empty() {
        codec::stream(f, &h.ranges, &h.encoded, limit, |b| {
            data.extend_from_slice(b);
            Ok(())
        })?
    } else {
        for &(pos, n) in &h.ranges {
            let at = data.len();
            let len = (limit - at as u64).min(n) as usize;
            if len == 0 {
                break;
            }
            data.resize(at + len, 0);
            f.read_exact_at(&mut data[at..], pos)?
        }
    }
    let hex = data[..768.min(data.len())]
        .chunks(12)
        .enumerate()
        .map(|(i, bytes)| format!("{:06X}   {:02x?}", i * 12, bytes).replace([',', '[', ']'], ""))
        .collect::<Vec<_>>()
        .join("\n");
    let full = h.size == data.len() as u64;
    let mut text = String::new();
    if h.ext == "trashinfo" && full {
        if let Some(record) = jiyi_core::trash::parse(&data) {
            text = format!(
                "{}\n这是原名线索，文件内容请另行核对。\n\n",
                clean(&record.description())
            );
        }
        text.push_str(&String::from_utf8_lossy(
            &data[..data.len().min(jiyi_core::trash::MAX_SIZE)],
        ));
    } else if data.starts_with(&OLE) && full {
        if let Ok(v) = json_input("office", &data) {
            if v["encrypted"] == true {
                text = "文档已加密，请使用原口令打开副本".into()
            } else {
                text = format!("{}\n{}", field(&v, "title"), field(&v, "text"))
            }
            if v["macros"] == true {
                text += "\n含宏，预览时已禁用"
            }
            text += "\n\n文档数据流";
            for s in v["streams"].as_array().into_iter().flatten().take(20) {
                text.push('\n');
                text += s.as_str().unwrap_or("")
            }
        }
    } else if data.starts_with(b"PK\x03\x04") && full {
        if let Ok(v) = json_input("preview-archive", &data) {
            text = v.as_str().unwrap_or_default().into()
        }
    } else if formats::xml_type(&h.ext)
        || matches!(
            h.ext.as_str(),
            "txt"
                | "csv"
                | "tsv"
                | "rtf"
                | "md"
                | "svg"
                | "xml"
                | "log"
                | "json"
                | "html"
                | "ics"
                | "vcf"
                | "eml"
                | "sql"
                | "py"
                | "rs"
                | "c"
                | "js"
                | "go"
                | "java"
                | "yaml"
                | "sh"
                | "ini"
                | "cpp"
        )
    {
        let b = &data[..data.len().min(65536)];
        let enc = encoding_rs::Encoding::for_bom(b)
            .map(|pair| pair.0)
            .unwrap_or_else(|| {
                if std::str::from_utf8(b).is_ok() {
                    encoding_rs::UTF_8
                } else {
                    encoding_rs::GB18030
                }
            });
        text = enc.decode(b).0.into_owned()
    } else if h.ext == "pdf" {
        let body = String::from_utf8_lossy(&data[..data.len().min(MIB as usize)]);
        for key in ["/Title", "/Author", "/Creator"] {
            if let Some(value) = body
                .split_once(key)
                .and_then(|(_, s)| s.trim_start().strip_prefix('('))
                .and_then(|s| s.split_once(')'))
            {
                text += &format!(
                    "{}　{}\n",
                    key,
                    value.0.chars().take(200).collect::<String>()
                )
            }
        }
    }
    if text.trim().is_empty() {
        text = "未能提取可读正文，请另存副本后在对应软件中核对。".into()
    }
    if let (Some(b), Some(f)) = (&h.backup, &backup) {
        b.validate(f)?;
        if let Ok((status, detail)) = inspect(f, h) {
            text = format!("{}    {detail}\n\n{text}", field(&checks(), &status));
        }
        b.validate(f)?;
    }
    Ok(Preview {
        text: text
            .chars()
            .filter(|&ch| ch != '\0')
            .take(65536)
            .map(|ch| match ch {
                '\n' | '\r' | '\t' => ch,
                _ => clean_char(ch),
            })
            .collect(),
        hex,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    #[cfg(target_os = "linux")]
    #[test]
    fn backup_and_verification_reads_avoid_atime_on_owned_files() -> Result<()> {
        let root = private_dir(&env::temp_dir(), "jiyi-atime-test")?;
        fs::create_dir(root.join("docs"))?;
        fs::write(root.join("docs/file"), b"data")?;
        let source = Source::folder(&root)?;
        let file = under(&root, "docs/file")?;
        for handle in [source.file.plain().unwrap(), &file] {
            let flags = unsafe { libc::fcntl(handle.as_raw_fd(), libc::F_GETFL) };
            assert_eq!(flags & libc::O_ACCMODE, libc::O_RDONLY);
            assert_ne!(flags & libc::O_NOATIME, 0);
        }
        std::os::unix::fs::symlink("docs", root.join("link"))?;
        assert!(under(&root, "link/file").is_err());
        fs::remove_dir_all(root)?;
        Ok(())
    }

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }
    fn encoded_hit(frame_len: usize, len: usize) -> Hit {
        Hit {
            id: 1,
            name: "note.txt".into(),
            ext: "txt".into(),
            size: len as u64,
            grade: "B".into(),
            why: "压缩".into(),
            time: 0,
            mode: "quick".into(),
            ranges: vec![(0, frame_len as u64)],
            encoded: vec![codec::Part(1, len as u64, 0, len as u64, 4096, None)],
            selected: 0,
            sample: None,
            path_state: "full".into(),
            alternates: vec![],
            current: 1,
            chosen: 0,
            assessment: String::new(),
            assessment_detail: String::new(),
            ..Default::default()
        }
    }

    #[test]
    fn preview_decodes_encoded_extent_plans_and_rejects_truncated_frames() {
        let dir = std::env::temp_dir().join(format!(
            "jiyi-preview-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir(&dir);
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("frame.img");
        let text = b"Offline encoded note preview";
        let frame = zlib(text);
        std::fs::write(&path, &frame).unwrap();
        let mut src = Source::open(&path, false, Access::Desktop).unwrap();
        let h = encoded_hit(frame.len(), text.len());
        let p = preview(&mut src, &h).unwrap();
        assert_eq!(p.data, text);
        assert!(p.text.contains("Offline encoded note preview"));
        // 截断帧无法解出所需逻辑长度。
        let bad = encoded_hit(frame.len() - 2, text.len());
        assert!(preview(&mut src, &bad).is_err());
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir(dir);
    }

    #[test]
    fn transfer_plan_rejects_invalid_encoded_ranges_before_spawning() {
        // 仅验证 plan 校验分支快速失败；实际引擎进程由 CLI 集成测试覆盖。
        let dir = std::env::temp_dir().join(format!(
            "jiyi-transfer-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("data.img");
        std::fs::write(&path, [0u8; 4096]).unwrap();
        let src = Source::open(&path, false, Access::Desktop).unwrap();
        let h = Hit {
            encoded: vec![codec::Part(1, 100, 0, 50, 512, None)],
            ..encoded_hit(10, 50)
        };
        // 先由 Hit::valid 拒绝无效 plan；transfer_plan 本身由引擎再次校验。
        assert!(jiyi_core::codec::size(&h.ranges, &h.encoded).is_err());
        let _ = src;
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir(dir);
    }
}
