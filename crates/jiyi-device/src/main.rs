//! Small, separately installed polkit helper. The caller receives an open file,
//! never a pathname to reopen or any write capability.
#[cfg(target_os = "linux")]
mod image_access;
#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    use std::{
        env,
        fs::{symlink_metadata, OpenOptions},
        io,
        os::unix::{
            fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
            io::AsRawFd,
        },
        path::{Path, PathBuf},
    };
    let denied = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "请确认选中的块设备或本地镜像有效",
        )
    };
    let mut args = env::args_os().skip(1);
    let mode = args.next().ok_or_else(denied)?;
    let path = PathBuf::from(args.next().ok_or_else(denied)?);
    if args.next().is_some() {
        return Err(denied());
    }
    let image = mode == "image";
    if image {
        if !image_access::eligible(&path) {
            return Err(denied());
        }
    } else if mode != "device" || path.parent() != Some(Path::new("/dev")) {
        return Err(denied());
    }
    let before = symlink_metadata(&path)?;
    if !(if image {
        before.is_file() && before.nlink() == 1
    } else {
        before.file_type().is_block_device()
    }) {
        return Err(denied());
    }
    let flags = libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    let file = if image {
        use std::{
            ffi::CString,
            fs::File,
            os::unix::{ffi::OsStrExt, io::FromRawFd},
        };
        let mut parent = File::open("/")?;
        let mut components = path
            .strip_prefix("/")
            .map_err(|_| denied())?
            .iter()
            .peekable();
        while let Some(part) = components.next() {
            let extra = if components.peek().is_some() {
                libc::O_DIRECTORY
            } else {
                libc::O_NOATIME
            };
            let name = CString::new(part.as_bytes())?;
            let open = |extra_flags| unsafe {
                libc::openat(
                    parent.as_raw_fd(),
                    name.as_ptr(),
                    flags | extra_flags | libc::O_RDONLY,
                )
            };
            let mut fd = open(extra);
            if fd < 0
                && extra == libc::O_NOATIME
                && io::Error::last_os_error().kind() == io::ErrorKind::PermissionDenied
            {
                fd = open(0);
            }
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            parent = unsafe { File::from_raw_fd(fd) };
        }
        parent
    } else {
        OpenOptions::new()
            .read(true)
            .custom_flags(flags)
            .open(&path)?
    };
    let after = file.metadata()?;
    if (image && after.nlink() != 1)
        || before.dev() != after.dev()
        || before.rdev() != after.rdev()
        || before.ino() != after.ino()
        || before.file_type() != after.file_type()
    {
        return Err(denied());
    }
    // msghdr borrows the data byte and aligned control buffer for this call only.
    unsafe {
        let mut addr: libc::sockaddr_storage = std::mem::zeroed();
        let mut len = std::mem::size_of_val(&addr) as libc::socklen_t;
        if libc::getpeername(
            1,
            (&mut addr as *mut libc::sockaddr_storage).cast(),
            &mut len,
        ) != 0
            || addr.ss_family as i32 != libc::AF_UNIX
        {
            return Err(denied());
        }
        let mut data = b'R';
        let mut io = libc::iovec {
            iov_base: (&mut data as *mut u8).cast(),
            iov_len: 1,
        };
        let mut space = [0usize; 4];
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_control = space.as_mut_ptr().cast();
        msg.msg_controllen = libc::CMSG_SPACE(4) as _;
        msg.msg_iov = &mut io;
        msg.msg_iovlen = 1;
        let header = libc::CMSG_FIRSTHDR(&msg);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(4) as _;
        std::ptr::write_unaligned(libc::CMSG_DATA(header).cast::<i32>(), file.as_raw_fd());
        if libc::sendmsg(1, &msg, libc::MSG_NOSIGNAL) != 1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
#[cfg(not(target_os = "linux"))]
fn main() {
    std::process::exit(1)
}
