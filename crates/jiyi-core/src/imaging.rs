//! Imaging and exports only use descriptors opened by the unprivileged caller.
//! The source is always read with positional I/O. Publication stays with the
//! caller, after it checks the source identity and the second digest.
use super::*;
use std::os::unix::fs::MetadataExt;

pub(super) fn new_output(source: &disk::Disk, fd: i32, mode: i32) -> Result<File> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if fd < 3 || flags < 0 || flags & (libc::O_ACCMODE | libc::O_APPEND) != mode {
        return Err("需要独立的新文件句柄".into());
    }
    let target = unsafe { File::from_raw_fd(fd) };
    for f in source.files() {
        let from = f.metadata()?;
        let to = target.metadata()?;
        if !to.is_file() || to.len() != 0 || (from.dev(), from.ino()) == (to.dev(), to.ino()) {
            return Err("输出目标必须为独立的新文件".into());
        }
    }
    Ok(target)
}

// Keep discontiguous extents in logical file order. Emit a heartbeat on
// long reads so cancellation also works while verifying a large copy.
fn transfer(
    source: &disk::Disk,
    ranges: &[(u64, u64)],
    output: Option<&File>,
    sparse: bool,
) -> Result<String> {
    let mut sha = Sha256::new();
    let mut buffer = vec![0; MIB];
    let mut pos = 0;
    let mut last = 0;
    for &(start, length) in ranges {
        let mut offset = 0;
        while offset < length {
            let count = (length - offset).min(MIB as u64) as usize;
            let bytes = &mut buffer[..count];
            source.read_exact_at(bytes, start + offset)?;
            sha.update(&*bytes);
            if let Some(file) = output {
                if !sparse || bytes.iter().any(|&byte| byte != 0) {
                    file.write_all_at(bytes, pos)?;
                }
            }
            offset += count as u64;
            pos += count as u64;
            if sparse || pos - last >= MIB as u64 {
                last = pos;
                println!("{}", json!({"position":pos}));
            }
        }
    }
    if sparse {
        if let Some(file) = output {
            file.set_len(pos)?;
        }
    }
    Ok(format!("{:x}", sha.finalize()))
}

pub(super) fn read_only(arg: Option<&String>, view: Option<disk::View>) -> Result<disk::Disk> {
    let fd = arg.ok_or("缺少来源句柄")?.parse::<i32>()?;
    if fd < 3 || unsafe { libc::fcntl(fd, libc::F_GETFL) } & libc::O_ACCMODE != libc::O_RDONLY {
        return Err("需要只读来源".into());
    }
    let source = unsafe { File::from_raw_fd(fd) };
    inherited::disk(source, view)
}

pub(super) fn validate(ranges: &[(u64, u64)], size: u64) -> Result<()> {
    if ranges.is_empty() || ranges.len() > 16_385 {
        return Err("文件范围数量无效".into());
    }
    validate_physical(ranges.to_vec(), size)
}
pub(super) fn validate_physical(mut ordered: Vec<(u64, u64)>, size: u64) -> Result<()> {
    ordered.sort_unstable();
    let mut end = 0;
    for (start, length) in ordered {
        if start < end || length == 0 || length > size.saturating_sub(start) {
            return Err("文件范围重叠或越界".into());
        }
        end = start + length;
    }
    Ok(())
}

// stdin is a bounded list of validated extents. Source and destination are
// already open so the engine never resolves user-supplied names.
fn export(action: &str, args: &[String], size: u64, view: Option<disk::View>) -> Result<()> {
    let source = read_only(args.get(3), view)?;
    let mut data = Vec::new();
    io::stdin().take(1024 * 1024 + 1).read_to_end(&mut data)?;
    if data.len() > MIB {
        return Err("文件范围记录过长".into());
    }
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Request {
        Raw(Vec<(u64, u64)>),
        Encoded {
            ranges: Vec<(u64, u64)>,
            encoded: Vec<codec::Part>,
        },
    }
    let (ranges, plan) = match serde_json::from_slice(&data)? {
        Request::Raw(r) => (r, None),
        Request::Encoded { ranges, encoded } => (ranges, Some(encoded)),
    };
    if let Some(parts) = &plan {
        codec::size(&ranges, parts)?;
        validate_physical(codec::physical(&ranges, parts), size)?;
    } else {
        validate(&ranges, size)?;
    }
    let output = if action == "copy-ranges" {
        let target = args.get(4).ok_or("缺少副本句柄")?.parse::<i32>()?;
        Some(new_output(&source, target, libc::O_RDWR)?)
    } else {
        None
    };
    let digest = if let Some(parts) = plan {
        let mut sha = Sha256::new();
        let mut pos = 0;
        codec::stream(&source, &ranges, &parts, u64::MAX, |b| {
            if let Some(out) = &output {
                out.write_all_at(b, pos)?
            }
            sha.update(b);
            pos += b.len() as u64;
            Ok(())
        })?;
        format!("{:x}", sha.finalize())
    } else {
        transfer(&source, &ranges, output.as_ref(), false)?
    };
    println!("{}", json!({"sha256": digest}));
    Ok(())
}

// A new container around frames that are copied unchanged. Kept apart from
// copy-ranges because the output isn't a plain excerpt of the source.
fn rebuild(args: &[String], size: u64, view: Option<disk::View>) -> Result<()> {
    let source = read_only(args.get(3), view)?;
    let mut data = Vec::new();
    io::stdin().take(MIB as u64 + 1).read_to_end(&mut data)?;
    if data.len() > MIB {
        return Err("重建请求过长".into());
    }
    let request: video::rebuild::Request = serde_json::from_slice(&data)?;
    let fd = args.get(4).ok_or("缺少副本句柄")?.parse::<i32>()?;
    let output = new_output(&source, fd, libc::O_RDWR)?;
    let source = Source::new(source, 0, size as usize);
    let mut pos = 0;
    let summary = video::rebuild::export(&source, &request, |bytes| {
        output.write_all_at(bytes, pos)?;
        pos += bytes.len() as u64;
        Ok(())
    })?;
    println!("{summary}");
    Ok(())
}

pub fn run(action: &str, args: &[String], view: Option<disk::View>) -> Result<()> {
    let size = args.get(2).ok_or("缺少镜像长度")?.parse::<u64>()?;
    if size == 0 || size > i64::MAX as u64 {
        return Err("镜像长度无效".into());
    }
    if action == "rescue-copy" {
        return rescue::copy(args, size, view);
    }
    if action == "rebuild-video" {
        return rebuild(args, size, view);
    }
    if matches!(action, "copy-ranges" | "verify-ranges") {
        return export(action, args, size, view);
    }
    let source = inherited::disk(unsafe { File::from_raw_fd(0) }, view)?;
    let output = if action == "image-copy" {
        let fd = args.get(3).ok_or("缺少镜像句柄")?.parse::<i32>()?;
        Some(new_output(&source, fd, libc::O_WRONLY)?)
    } else {
        None
    };
    let digest = transfer(&source, &[(0, size)], output.as_ref(), true)?;
    println!("{}", json!({"sha256":digest}));
    Ok(())
}
