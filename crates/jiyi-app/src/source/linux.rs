use super::*;
use std::{
    ffi::{c_void, CString},
    os::{fd::OwnedFd, unix::net::UnixStream},
};
fn node(dev: u64) -> Result<PathBuf> {
    Ok(PathBuf::from(format!(
        "/sys/dev/block/{}:{}",
        libc::major(dev),
        libc::minor(dev)
    ))
    .canonicalize()?)
}
#[derive(Default)]
struct Mapping {
    devices: HashSet<u64>,
    disks: HashSet<PathBuf>,
    backing: HashSet<(u64, u64)>,
}
fn mapping(dev: u64, depth: usize, map: &mut Mapping) -> Result<()> {
    if depth > 12 {
        return Err("映射过深".into());
    }
    if !map.devices.insert(dev) {
        return Ok(());
    }
    let mut n = node(dev)?;
    if n.join("partition").try_exists()? {
        n.pop();
        map.devices.insert(dev_number(&n)?);
    }
    if n.join("loop").try_exists()? {
        use std::os::unix::ffi::OsStrExt;
        let path = fs::read(n.join("loop/backing_file"))?;
        let path = std::ffi::OsStr::from_bytes(path.strip_suffix(b"\n").unwrap_or(&path));
        let meta = fs::metadata(path)?;
        map.backing.insert((meta.dev(), meta.ino()));
        return mapping(meta.dev(), depth + 1, map);
    }
    let mut child = false;
    for entry in fs::read_dir(n.join("slaves"))? {
        child = true;
        mapping(dev_number(&entry?.path())?, depth + 1, map)?
    }
    if !child {
        if n.starts_with("/sys/devices/virtual") {
            return Err("虚拟磁盘映射未知".into());
        }
        map.disks.insert(n);
    }
    Ok(())
}
fn dev_number(n: &Path) -> Result<u64> {
    let s = fs::read_to_string(n.join("dev"))?;
    let (a, b) = s.trim().split_once(':').ok_or("无设备号")?;
    Ok(libc::makedev(a.parse()?, b.parse()?))
}
fn block_risk(
    source: u64,
    dest: u64,
    image: bool,
    same_disk: Option<bool>,
) -> Result<&'static str> {
    if image && (source == dest || same_disk != Some(false)) {
        return Err("无法确认来源与目标物理磁盘相互独立，请将镜像保存到另一块物理磁盘".into());
    }
    Ok(if source == dest {
        "来源与目标位于同一分区"
    } else {
        match same_disk {
            None => "无法确认目标与来源是否位于同一物理磁盘",
            Some(true) => "来源与目标位于同一物理磁盘",
            Some(false) => "",
        }
    })
}
impl Mapping {
    fn shares_disk(&self, other: &Self) -> Option<bool> {
        if self.disks.is_empty() || other.disks.is_empty() {
            return None;
        }
        Some(!self.disks.is_disjoint(&other.disks))
    }
}
pub(super) fn risk(media: &[Medium], dest: u64, image: bool) -> Result<&'static str> {
    if media.is_empty() {
        return Ok("");
    }
    let mut target = Mapping::default();
    let known = mapping(dest, 0, &mut target).is_ok();
    let mut risk = "";
    for m in media {
        if m.meta.file_type().is_block_device() {
            let source = m.meta.rdev();
            let mut origin = Mapping::default();
            let same = if known && mapping(source, 0, &mut origin).is_ok() {
                origin.shares_disk(&target)
            } else {
                None
            };
            let warning = block_risk(source, dest, image, same)?;
            if !warning.is_empty() {
                risk = warning;
            }
        } else if target.backing.contains(&(m.meta.dev(), m.meta.ino())) {
            // The loop device can be identified even when the backing
            // filesystem itself has no corresponding sysfs block node.
            if image {
                return Err("镜像目标位于来源镜像的挂载内，请另选磁盘".into());
            }
            risk = "目标位于来源镜像的挂载内，写入可能改变来源";
        }
    }
    Ok(risk)
}
#[cfg(target_env = "gnu")]
pub(super) fn is_writable(dev: u64) -> Result<bool> {
    mounted(&node(dev)?)
}
fn mounted(path: &Path) -> Result<bool> {
    let text = String::from_utf8_lossy(&fs::read("/proc/self/mountinfo")?).into_owned();
    let mounts: HashSet<_> = text
        .lines()
        .filter_map(|s| {
            let fields: Vec<_> = s.split_whitespace().take(6).collect();
            (fields.len() == 6 && fields[5].split(',').any(|s| s == "rw")).then(|| fields[2])
        })
        .collect();
    let mut pending = vec![path.to_owned()];
    let mut seen = HashSet::new();
    while let Some(n) = pending.pop() {
        if !seen.insert(n.clone()) {
            continue;
        }
        if mounts.contains(fs::read_to_string(n.join("dev"))?.trim()) {
            return Ok(true);
        }
        for e in fs::read_dir(&n)? {
            let p = e?.path();
            if p.join("partition").exists() && p.is_dir() {
                pending.push(p.canonicalize()?)
            }
        }
        for e in fs::read_dir(n.join("holders"))? {
            pending.push(e?.path().canonicalize()?)
        }
    }
    Ok(false)
}
pub fn sector_size(file: &File) -> Result<usize> {
    let mut bytes = 0u32;
    // BLKSSZGET reports the logical sector size required for aligned reads.
    if unsafe { libc::ioctl(file.as_raw_fd(), libc::BLKSSZGET, &mut bytes) } < 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(bytes as usize)
}
pub fn info(file: &File) -> Result<(u64, bool, Option<String>, Option<String>)> {
    let mut size = 0u64;
    // linux/fs.h defines BLKGETSIZE64 with size_t. MIPS uses a distinct ioctl direction field.
    let blk_get_size64 = libc::_IOR::<libc::size_t>(0x12, 114);
    if unsafe { libc::ioctl(file.as_raw_fd(), blk_get_size64, &mut size) } < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut n = node(file.metadata()?.rdev())?;
    let rw = mounted(&n)?;
    if n.join("partition").try_exists()? {
        n.pop();
    }
    let seq = fs::read_to_string(n.join("diskseq")).ok();
    let mut b = [0; 2048];
    file.read_exact_at(&mut b, 0)?;
    let s = &b[1024..];
    let media = if s[56..58] == [0x53, 0xef] && s[104..120] != [0; 16] {
        Some(hex([
            &s[104..120],
            &s[..8],
            &s[20..44],
            &s[264..268],
            &s[336..340],
        ]
        .concat()))
    } else if b[510..512] == [85, 170] {
        Some(hex(&b[..if &b[512..520] == b"EFI PART" {
            1024
        } else {
            512
        }]))
    } else {
        None
    };
    Ok((size, rw, media, seq))
}
fn authorization_error(code: Option<i32>) -> &'static str {
    match code {
        Some(126) => "已取消系统授权。可重新选择来源后再试。",
        Some(127) => {
            "系统未授予权限。请确认已登录本地图形桌面，且 PolicyKit 服务与桌面认证代理正在运行。"
        }
        _ => "授权助手未能打开所选来源，请检查连接、文件类型和访问权限。",
    }
}
#[cfg(target_env = "gnu")]
pub fn smart(path: &Path) -> Result<Value> {
    let name = path.canonicalize()?;
    if name.parent() != Some(Path::new("/dev"))
        || !name.symlink_metadata()?.file_type().is_block_device()
    {
        return Err("请选择磁盘设备".into());
    }
    let tool = "/usr/sbin/smartctl";
    if !Path::new(tool).is_file() {
        return Err(
            "系统未安装 smartctl。请通过系统软件源安装 smartmontools 后再检查磁盘健康。".into(),
        );
    }
    let run = |elevated: bool| -> Result<std::process::Output> {
        running()?;
        let mut cmd = if elevated {
            let mut c = Command::new("/usr/bin/pkexec");
            c.args(["--disable-internal-agent", tool]);
            c
        } else {
            Command::new(tool)
        };
        cmd.args(["-a", "-j"])
            .arg(&name)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        engine::Process::spawn(&mut cmd)?.wait_helper()
    };
    let mut output = run(false)?;
    let denied = |out: &std::process::Output| {
        let detail = format!(
            "{} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
        .to_lowercase();
        detail.contains("permission denied")
            || detail.contains("operation not permitted")
            || detail.contains("权限不足")
            || detail.contains("不允许的操作")
    };
    if denied(&output)
        || output.status.code().is_some_and(|n| n & 2 != 0)
            && readonly(&name).is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
    {
        output = run(true)?;
        if output.stdout.is_empty() && !output.status.success() {
            return Err(authorization_error(output.status.code()).into());
        }
    }
    if denied(&output) {
        return Err("系统仍限制健康指标查询，请核对设备策略和驱动权限。".into());
    }
    if output.stdout.is_empty() || output.status.code().is_none_or(|n| n & 3 != 0) {
        return Err("设备或转接器无法返回 SMART 数据。请选择整盘并检查设备连接与驱动支持。".into());
    }
    running()?;
    engine::json_input("smart", &output.stdout)
}
pub fn authorize(path: &Path, raw: bool, access: Access) -> Result<File> {
    let helper = env::current_exe()?.with_file_name("jiyi-device");
    if !raw && !image_access::eligible(path) {
        return Err(
            "无读取权限。请选择当前用户可读的镜像，或放在个人目录或挂载目录中再打开。".into(),
        );
    }
    if !helper.starts_with("/usr/lib/jiyi-recovery")
        || !helper.is_file()
        || !Path::new("/usr/bin/pkexec").is_file()
    {
        return if raw {
            udisks(path)
        } else {
            Err("此环境缺少镜像授权助手，请在安装版中打开或选择可读副本。".into())
        };
    }
    let (client, peer) = UnixStream::pair()?;
    let mut pkexec = Command::new("/usr/bin/pkexec");
    if !matches!(access, Access::CommandLine) {
        pkexec.arg("--disable-internal-agent");
    }
    running()?;
    pkexec
        .arg(helper)
        .arg(if raw { "device" } else { "image" })
        .arg(path)
        .stdout(OwnedFd::from(peer));
    let process = engine::Process::spawn(&mut pkexec)
        .map_err(|_| "无法启动系统授权，请检查 pkexec 及其执行权限。")?;
    drop(pkexec);
    let status = process.wait_helper()?.status;
    if !status.success() {
        return Err(authorization_error(status.code()).into());
    }
    unsafe {
        let mut byte = 0u8;
        let mut iov = libc::iovec {
            iov_base: (&mut byte as *mut u8).cast(),
            iov_len: 1,
        };
        let mut space = [0usize; 4];
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = space.as_mut_ptr().cast();
        msg.msg_controllen = libc::CMSG_SPACE(4) as _;
        if libc::recvmsg(client.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC) == 1 && byte == b'R'
        {
            let hdr = libc::CMSG_FIRSTHDR(&msg);
            if !hdr.is_null()
                && (*hdr).cmsg_level == libc::SOL_SOCKET
                && (*hdr).cmsg_type == libc::SCM_RIGHTS
                && (*hdr).cmsg_len as usize == libc::CMSG_LEN(4) as usize
            {
                return Ok(File::from_raw_fd(
                    libc::CMSG_DATA(hdr).cast::<i32>().read_unaligned(),
                ));
            }
        }
    }
    Err("只读授权通道未返回设备句柄".into())
}
#[cfg(target_env = "gnu")]
fn udisks(path: &Path) -> Result<File> {
    type Ptr = *mut c_void;
    // 运行时动态加载 GLib/GIO：避免链接期依赖 GTK/GLib 开发包，
    // 使 Linux 版本可以在任意主机上纯 Rust 交叉编译，并在国产系统上复用系统已有的 GLib。
    unsafe fn open(names: &[&[u8]]) -> Option<Ptr> {
        for name in names {
            let h = libc::dlopen(name.as_ptr().cast(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if !h.is_null() {
                return Some(h as Ptr);
            }
        }
        None
    }
    unsafe fn sym<T: Copy>(lib: Ptr, name: &[u8]) -> Option<T> {
        let p = libc::dlsym(lib, name.as_ptr().cast());
        if p.is_null() {
            None
        } else {
            Some(std::mem::transmute_copy(&p))
        }
    }
    let name = path
        .file_name()
        .ok_or("无设备名")?
        .to_string_lossy()
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() {
                (b as char).to_string()
            } else {
                format!("_{b:02x}")
            }
        })
        .collect::<String>();
    let obj = CString::new(format!("/org/freedesktop/UDisks2/block_devices/{name}"))?;
    unsafe {
        let (Some(gio), Some(glib), Some(gobj)) = (
            open(&[b"libgio-2.0.so.0\0", b"libgio-2.0.so\0"]),
            open(&[b"libglib-2.0.so.0\0", b"libglib-2.0.so\0"]),
            open(&[b"libgobject-2.0.so.0\0", b"libgobject-2.0.so\0"]),
        ) else {
            return Err("设备授权未完成。请检查 UDisks2 服务、桌面认证代理或选择可读镜像。".into());
        };
        type GBusGetSync = unsafe extern "C" fn(i32, Ptr, Ptr) -> Ptr;
        type GVariantParse = unsafe extern "C" fn(Ptr, *const i8, Ptr, Ptr, Ptr) -> Ptr;
        type GCall = unsafe extern "C" fn(
            Ptr,
            *const i8,
            *const i8,
            *const i8,
            *const i8,
            Ptr,
            Ptr,
            i32,
            i32,
            Ptr,
            *mut Ptr,
            Ptr,
            Ptr,
        ) -> Ptr;
        type GFdListGet = unsafe extern "C" fn(Ptr, i32, Ptr) -> i32;
        type GUnref = unsafe extern "C" fn(Ptr);
        let (Some(bus_get), Some(parse), Some(call), Some(fd_get), Some(unref), Some(vunref)) = (
            sym::<GBusGetSync>(gio, b"g_bus_get_sync\0"),
            sym::<GVariantParse>(glib, b"g_variant_parse\0"),
            sym::<GCall>(gio, b"g_dbus_connection_call_with_unix_fd_list_sync\0"),
            sym::<GFdListGet>(gio, b"g_unix_fd_list_get\0"),
            sym::<GUnref>(gobj, b"g_object_unref\0"),
            sym::<GUnref>(glib, b"g_variant_unref\0"),
        ) else {
            return Err("设备授权未完成。请检查 UDisks2 服务、桌面认证代理或选择可读镜像。".into());
        };
        let nil = std::ptr::null_mut();
        type GNew = unsafe extern "C" fn() -> Ptr;
        type GCancel = unsafe extern "C" fn(Ptr);
        let (Some(new), Some(cancel)) = (
            sym::<GNew>(gio, c"g_cancellable_new".to_bytes_with_nul()),
            sym::<GCancel>(gio, c"g_cancellable_cancel".to_bytes_with_nul()),
        ) else {
            return Err("系统 GIO 缺少可取消的设备授权支持".into());
        };
        running()?;
        let token = new();
        if token.is_null() {
            return Err("无法创建系统授权请求".into());
        }
        // GCancellable is thread-safe. Keep the GObject alive until both the
        // synchronous D-Bus call and the cancellation watcher have returned.
        let shared = std::sync::atomic::AtomicPtr::new(token);
        let file = std::thread::scope(|scope| {
            let (done, wait) = std::sync::mpsc::channel::<()>();
            let shared = &shared;
            scope.spawn(move || {
                while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                    wait.recv_timeout(std::time::Duration::from_millis(80))
                {
                    if stopped() {
                        cancel(shared.load(Relaxed));
                        break;
                    }
                }
            });
            let bus = bus_get(1, token, nil);
            if !bus.is_null() {
                let params = parse(nil, c"(@a{sv} {},)".as_ptr().cast(), nil, nil, nil);
                let mut fds = nil;
                let reply = call(
                    bus,
                    c"org.freedesktop.UDisks2".as_ptr().cast(),
                    obj.as_ptr().cast(),
                    c"org.freedesktop.UDisks2.Block".as_ptr().cast(),
                    c"OpenForBackup".as_ptr().cast(),
                    params,
                    nil,
                    2, // G_DBUS_CALL_FLAGS_ALLOW_INTERACTIVE_AUTHORIZATION
                    120000,
                    nil,
                    &mut fds,
                    token,
                    nil,
                );
                if !params.is_null() {
                    vunref(params)
                }
                unref(bus);
                if !reply.is_null() {
                    vunref(reply)
                }
                if !fds.is_null() {
                    let fd = fd_get(fds, 0, nil);
                    unref(fds);
                    if fd >= 0 {
                        return Some(File::from_raw_fd(fd));
                    }
                }
            }
            drop(done);
            None
        });
        unref(token);
        running()?;
        if let Some(file) = file {
            return Ok(file);
        }
    }
    Err("设备授权未完成。请检查 UDisks2 服务、桌面认证代理或选择可读镜像。".into())
}
#[cfg(not(target_env = "gnu"))]
fn udisks(_: &Path) -> Result<File> {
    Err("需要 UDisks2".into())
}

#[cfg(test)]
mod risk_tests {
    use super::*;
    #[test]
    fn imaging_requires_proven_separate_disks() {
        let mut a = Mapping::default();
        let mut b = Mapping::default();
        assert!(block_risk(1, 1, true, Some(false)).is_err());
        assert!(block_risk(1, 2, true, a.shares_disk(&b)).is_err());
        a.disks.insert("sda".into());
        assert!(block_risk(1, 2, true, b.shares_disk(&a)).is_err());
        b.disks.insert("sda".into());
        assert!(block_risk(1, 2, true, a.shares_disk(&b)).is_err());
        b.disks.insert("sdb".into());
        assert!(block_risk(1, 3, true, a.shares_disk(&b)).is_err());
        assert!(!block_risk(1, 3, false, a.shares_disk(&b))
            .unwrap()
            .is_empty());
        assert!(!block_risk(1, 3, false, None).unwrap().is_empty());
        b.disks.remove(Path::new("sda"));
        assert_eq!(block_risk(1, 3, true, a.shares_disk(&b)).unwrap(), "");
    }
}
