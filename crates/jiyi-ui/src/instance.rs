//! 同一用户的桌面启动请求。Linux 仅在内存文件系统上创建套接字。
use std::fs::{self, DirBuilder, File};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};

fn private_directory(base: &Path) -> io::Result<PathBuf> {
    let uid = unsafe { libc::getuid() };
    let dir = base.join(format!("jiyi-{uid}"));
    if let Err(error) = DirBuilder::new().mode(0o700).create(&dir) {
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error);
        }
    }
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "单实例目录的所有者或权限无效",
        ));
    }
    Ok(dir)
}

// 只清理本进程绑定的目录项。窗口退出后另一实例可能已接管同一路径。
pub struct Binding {
    path: PathBuf,
    inode: u64,
    directory: File,
}
impl Drop for Binding {
    fn drop(&mut self) {
        if self.directory.lock().is_ok()
            && self.path.symlink_metadata().is_ok_and(|m| {
                m.file_type().is_socket()
                    && m.ino() == self.inode
                    && m.uid() == unsafe { libc::getuid() }
            })
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub fn connect(live: bool, request: u8) -> io::Result<Option<(UnixDatagram, Binding)>> {
    #[cfg(target_os = "linux")]
    let dir = jiyi_app::runtime::ram_bases()
        .find_map(|base| private_directory(&base).ok())
        .ok_or_else(|| io::Error::other("无法在内存工作区创建私有单实例目录"))?;
    #[cfg(not(target_os = "linux"))]
    let dir = private_directory(&std::env::temp_dir())?;
    bind_or_send(&dir, [if live { b'M' } else { b'D' }, request])
}

fn bind_or_send(dir: &Path, message: [u8; 2]) -> io::Result<Option<(UnixDatagram, Binding)>> {
    let directory = File::open(dir)?;
    // 将已有通道的验证、发送和失效清理串行化，避免两个启动进程互相删除。
    directory.lock()?;
    let path = dir.join("gui.sock");
    match path.symlink_metadata() {
        Ok(meta) => {
            if !meta.file_type().is_socket() || meta.uid() != unsafe { libc::getuid() } {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "单实例地址被其他文件占用",
                ));
            }
            let client = UnixDatagram::unbound()?;
            client.set_nonblocking(true)?;
            match client.send_to(&message, &path) {
                Ok(_) => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(&path)?,
                Err(e) => return Err(e),
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let socket = UnixDatagram::bind(&path)?;
    let inode = path.symlink_metadata()?.ino();
    let guard = Binding {
        path,
        inode,
        directory,
    };
    socket.set_nonblocking(true)?;
    #[cfg(target_os = "linux")]
    credentials::enable(&socket)?;
    guard.directory.unlock()?;
    Ok(Some((socket, guard)))
}

#[cfg(target_os = "linux")]
mod credentials {
    use super::*;
    use std::os::fd::AsRawFd;

    pub(super) fn enable(socket: &UnixDatagram) -> io::Result<()> {
        let on: libc::c_int = 1;
        let rc = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PASSCRED,
                (&raw const on).cast(),
                size_of_val(&on) as _,
            )
        };
        if rc == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn receive(
        socket: &UnixDatagram,
        buf: &mut [u8],
    ) -> io::Result<(usize, Option<u32>)> {
        let mut iov = libc::iovec {
            iov_base: buf.as_mut_ptr().cast(),
            iov_len: buf.len(),
        };
        // 为一个 ucred 预留对齐的缓冲区。额外的控制消息视为无效。
        let mut control = [0usize; 8];
        unsafe {
            let mut msg: libc::msghdr = std::mem::zeroed();
            msg.msg_iov = &mut iov;
            msg.msg_iovlen = 1;
            msg.msg_control = control.as_mut_ptr().cast();
            msg.msg_controllen = libc::CMSG_SPACE(size_of::<libc::ucred>() as u32) as _;
            let n = libc::recvmsg(socket.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC);
            if n < 0 {
                return Err(io::Error::last_os_error());
            }
            let hdr = libc::CMSG_FIRSTHDR(&msg);
            let uid = if msg.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) == 0
                && !hdr.is_null()
                && (*hdr).cmsg_level == libc::SOL_SOCKET
                && (*hdr).cmsg_type == libc::SCM_CREDENTIALS
                && (*hdr).cmsg_len as usize
                    == libc::CMSG_LEN(size_of::<libc::ucred>() as u32) as usize
            {
                Some(
                    libc::CMSG_DATA(hdr)
                        .cast::<libc::ucred>()
                        .read_unaligned()
                        .uid,
                )
            } else {
                None
            };
            Ok((n as usize, uid))
        }
    }
}

fn validate(message: &[u8], sender: Option<u32>) -> Option<(u8, u8)> {
    if sender != Some(unsafe { libc::getuid() }) {
        return None;
    }
    match message {
        &[mode @ (b'M' | b'D'), req @ (0 | 2..=7)] => Some((mode, req)),
        _ => None,
    }
}

pub(crate) fn receive(socket: &UnixDatagram) -> io::Result<Option<(u8, u8)>> {
    let mut data = [0; 3];
    #[cfg(target_os = "linux")]
    let (size, uid) = credentials::receive(socket, &mut data)?;
    #[cfg(not(target_os = "linux"))]
    let (size, uid) = (socket.recv(&mut data)?, Some(unsafe { libc::getuid() }));
    Ok(validate(&data[..size], uid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_require_valid_sender_mode_size_and_action() {
        let uid = unsafe { libc::getuid() };
        assert_eq!(validate(&[b'D', 3], Some(uid)), Some((b'D', 3)));
        for sender in [Some(uid.wrapping_add(1)), None] {
            assert_eq!(validate(&[b'D', 3], sender), None);
        }
        for bytes in [&[][..], b"M", b"Mxx", &[b'X', 2], &[b'D', 1], &[b'M', 8]] {
            assert_eq!(validate(bytes, Some(uid)), None);
        }
    }
    #[test]
    fn private_socket_delivers_requests_and_preserves_regular_files() -> jiyi_app::Result<()> {
        let base = jiyi_app::private_dir(&std::env::temp_dir(), "ji")?;
        let dir = private_directory(&base)?;
        assert_eq!(dir.symlink_metadata()?.mode() & 0o777, 0o700);
        let path = dir.join("gui.sock");
        fs::write(&path, b"existing")?;
        assert!(bind_or_send(&dir, [b'D', 0]).is_err());
        assert_eq!(fs::read(&path)?, b"existing");
        fs::remove_file(&path)?;
        let (socket, guard) = bind_or_send(&dir, [b'D', 0])?.unwrap();
        assert!(bind_or_send(&dir, [b'M', 4])?.is_none());
        assert_eq!(receive(&socket)?, Some((b'M', 4)));
        let sender = UnixDatagram::unbound()?;
        sender.send_to(&[b'M', 4, 0], &path)?;
        assert_eq!(receive(&socket)?, None);
        drop(guard);
        assert!(!path.exists());
        fs::remove_dir_all(base)?;
        Ok(())
    }
}
