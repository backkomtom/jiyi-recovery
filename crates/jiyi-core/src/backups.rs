//! Enumerate a user-chosen WPS folder through a read-only directory descriptor.
//! Never follow links, cross a filesystem, or open devices as documents.
use super::*;
use std::ffi::CStr;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, IntoRawFd};
use std::os::unix::fs::MetadataExt;

/// 基于已打开的目录描述符读取文件名，沿用调用方选定的打开标志。
pub struct Directory(*mut libc::DIR);
impl Directory {
    pub fn open(file: File) -> io::Result<Self> {
        let ptr = unsafe { libc::fdopendir(file.as_raw_fd()) };
        if ptr.is_null() {
            return Err(io::Error::last_os_error());
        }
        // fdopendir transfers ownership to the directory stream on success.
        let _ = file.into_raw_fd();
        Ok(Self(ptr))
    }

    /// 返回的名字借用当前条目，必须在读取下一个条目前使用。
    pub fn next_name(&mut self) -> io::Result<Option<&CStr>> {
        loop {
            #[cfg(target_os = "linux")]
            unsafe {
                *libc::__errno_location() = 0;
            }
            #[cfg(target_os = "macos")]
            unsafe {
                *libc::__error() = 0;
            }
            let entry = unsafe { libc::readdir(self.0) };
            if entry.is_null() {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(0) {
                    return Err(error);
                }
                return Ok(None);
            }
            let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
            if !matches!(name.to_bytes(), b"." | b"..") {
                return Ok(Some(name));
            }
        }
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        unsafe {
            libc::closedir(self.0);
        }
    }
}

fn identity(meta: &std::fs::Metadata) -> (u64, u64, u64, i64, i64) {
    let ns = |sec: i64, nano: i64| sec.saturating_mul(1_000_000_000).saturating_add(nano);
    (
        meta.dev(),
        meta.ino(),
        meta.len(),
        ns(meta.mtime(), meta.mtime_nsec()),
        ns(meta.ctime(), meta.ctime_nsec()),
    )
}

fn hint(file: &File, size: usize) -> io::Result<&'static str> {
    let mut bytes = vec![0; size.min(8192)];
    file.read_exact_at(&mut bytes, 0)?;
    if bytes.starts_with(b"PK\x03\x04") {
        if size > bytes.len() {
            let mut tail = [0; 8192];
            file.read_exact_at(&mut tail, (size - 8192) as u64)?;
            bytes.extend_from_slice(&tail);
        }
        if find(&bytes, b"uof.xml").is_some() && find(&bytes, b"content.xml").is_some() {
            return Ok("uof");
        }
        for (token, ext) in [
            ("word/", "docx"),
            ("xl/", "xlsx"),
            ("ppt/", "pptx"),
            ("OFD.xml", "ofd"),
        ] {
            if find(&bytes, token.as_bytes()).is_some() {
                return Ok(ext);
            }
        }
    } else if bytes.starts_with(office::MAGIC) {
        let shift = u16le(&bytes, 30);
        if matches!(shift, 9 | 12) && size >= 52 {
            let offset = (le(&bytes, 48) + 1) << shift;
            if offset < size {
                let mut directory = vec![0; 4096.min(size - offset)];
                file.read_exact_at(&mut directory, offset as u64)?;
                bytes.extend_from_slice(&directory);
            }
        }
        bytes.make_ascii_lowercase();
        for (token, ext) in [
            ("wpsdocument", "wps"),
            ("etdocument", "et"),
            ("dpsdocument", "dps"),
            ("worddocument", "doc"),
            ("workbook", "xls"),
            ("powerpoint document", "ppt"),
        ] {
            let wide: Vec<u8> = token.encode_utf16().flat_map(u16::to_le_bytes).collect();
            if find(&bytes, &wide).is_some() {
                return Ok(ext);
            }
        }
        return Ok("ole");
    } else if bytes.starts_with(b"%PDF-") {
        return Ok("pdf");
    } else if bytes.starts_with(b"{\\rtf") {
        return Ok("rtf");
    }
    Ok("")
}

// OverlayFS may report the backing device on files and the overlay device
// on directories. Compare mounts on open descriptors, including bind mounts.
#[cfg(target_os = "linux")]
fn mount_id(file: &File) -> Option<u64> {
    let fd = file.as_raw_fd();
    let mut stat = MaybeUninit::<libc::statx>::zeroed();
    let rc = unsafe {
        libc::syscall(
            libc::SYS_statx,
            fd,
            c"".as_ptr(),
            libc::AT_EMPTY_PATH,
            libc::STATX_MNT_ID,
            stat.as_mut_ptr(),
        )
    };
    if rc == 0 {
        let stat = unsafe { stat.assume_init() };
        if stat.stx_mask & libc::STATX_MNT_ID != 0 {
            return Some(stat.stx_mnt_id);
        }
    }
    // Older kernels expose mount IDs via procfs since Linux 3.15.
    std::fs::read_to_string(format!("/proc/self/fdinfo/{fd}"))
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("mnt_id:")?.trim().parse().ok())
}

struct Inventory {
    #[cfg(target_os = "linux")]
    mount: Option<u64>,
    device: u64,
    inspected: usize,
    skipped: usize,
    limited: bool,
    maximum: usize,
}
impl Inventory {
    fn same_mount(&self, _file: &File, device: u64) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(mount) = self.mount {
            return mount_id(_file) == Some(mount);
        }
        device == self.device
    }
    fn visit(&mut self, directory: File, base: &str, depth: usize) -> io::Result<()> {
        let mut dir = Directory::open(directory)?;
        let fd = unsafe { libc::dirfd(dir.0) };
        while let Some(name) = dir.next_name()? {
            if self.inspected >= self.maximum {
                self.limited = true;
                break;
            }
            self.inspected += 1;
            if self.inspected.is_multiple_of(256) {
                println!("{}", json!({"inspected":self.inspected}));
            }
            if self.entry(fd, name, base, depth).is_err() {
                self.skipped += 1;
            }
        }
        Ok(())
    }
    fn entry(&mut self, fd: i32, name: &CStr, base: &str, depth: usize) -> io::Result<()> {
        let part = name.to_str().map_err(io::Error::other)?;
        let path = format!("{base}{part}");
        if path.len() > 4000 {
            self.skipped += 1;
            return Ok(());
        }
        let mut stat = MaybeUninit::<libc::stat>::uninit();
        if unsafe {
            libc::fstatat(
                fd,
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let stat = unsafe { stat.assume_init() };
        #[cfg(target_os = "linux")]
        let device = stat.st_dev;
        #[cfg(not(target_os = "linux"))]
        let device = stat.st_dev as u64;
        let directory = match stat.st_mode & libc::S_IFMT {
            libc::S_IFDIR if depth >= 24 => {
                self.limited = true;
                return Ok(());
            }
            libc::S_IFDIR => true,
            libc::S_IFREG
                if stat.st_size > 0
                    && !["~$", ".~lock.", "._"].iter().any(|p| part.starts_with(p)) =>
            {
                false
            }
            _ => return Ok(()),
        };
        let file = disk::open_readonly_at(fd, name, directory)?;
        let meta = file.metadata()?;
        if meta.dev() != device || meta.ino() != stat.st_ino || !self.same_mount(&file, device) {
            self.skipped += 1;
            return Ok(());
        }
        if meta.is_dir() {
            return self.visit(file, &format!("{path}/"), depth + 1);
        }
        if !meta.is_file() {
            return Ok(());
        }
        let detected = hint(&file, meta.len() as usize)?;
        let stamp = identity(&meta);
        if stamp != identity(&file.metadata()?) {
            self.skipped += 1;
            return Ok(());
        }
        println!(
            "{}",
            json!({"path":path,"detected":detected,"identity":stamp})
        );
        Ok(())
    }
}

pub fn run(args: &[String]) -> Result<()> {
    let fd = args.get(2).ok_or("缺少备份目录句柄")?.parse::<i32>()?;
    if fd < 3 || unsafe { libc::fcntl(fd, libc::F_GETFL) } < 0 {
        return Err("备份目录句柄无效".into());
    }
    let root = unsafe { File::from_raw_fd(fd) };
    let meta = root.metadata()?;
    if !meta.is_dir() {
        return Err("请选择 WPS 备份目录".into());
    }
    let maximum = args.get(3).map_or(Ok(100000), |s| s.parse())?.min(100000);
    let mut inventory = Inventory {
        #[cfg(target_os = "linux")]
        mount: mount_id(&root),
        device: meta.dev(),
        inspected: 0,
        skipped: 0,
        limited: false,
        maximum,
    };
    inventory.visit(root, "", 0)?;
    println!(
        "{}",
        json!({"skipped":inventory.skipped,"limited":inventory.limited})
    );
    Ok(())
}
