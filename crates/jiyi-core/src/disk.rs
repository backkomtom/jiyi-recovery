//! Position-based views shared by directory parsing, carving, preview and export.
use super::{discover::Reader, endian::*, io, File, FileExt, Result};
use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};
const MIB: usize = 1 << 20;
#[path = "disk/image.rs"]
mod image;
#[path = "disk/mdadm.rs"]
pub mod mdadm;
#[path = "disk/raid.rs"]
pub mod raid;
#[cfg(unix)]
pub use crate::backups::Directory;
use image::Image;
use raid::Raid;

/// 按已打开的父目录只读访问一个路径分量。Linux 下优先避免读取引起的访问时间写入。
#[cfg(unix)]
pub fn open_readonly_at(
    parent: std::os::fd::RawFd,
    name: &std::ffi::CStr,
    directory: bool,
) -> io::Result<File> {
    use std::os::fd::FromRawFd;
    let mut flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
    if directory {
        flags |= libc::O_DIRECTORY;
    }
    #[cfg(target_os = "linux")]
    {
        flags |= libc::O_NOATIME;
    }
    loop {
        let fd = unsafe { libc::openat(parent, name.as_ptr(), flags) };
        if fd >= 0 {
            return Ok(unsafe { File::from_raw_fd(fd) });
        }
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        #[cfg(target_os = "linux")]
        if flags & libc::O_NOATIME != 0 && error.kind() == io::ErrorKind::PermissionDenied {
            flags &= !libc::O_NOATIME;
            continue;
        }
        return Err(error);
    }
}

pub enum Disk {
    #[cfg(unix)]
    Raw(File),
    Volume(Member),
    Array(Raid),
    Mapped(Box<Disk>, Mapping, u64),
}
pub enum Mapping {
    Lvm(crate::lvm::Map),
    Crypt(Box<crate::crypt::Volume>),
}
impl Mapping {
    pub fn size(&self) -> u64 {
        match self {
            Self::Lvm(m) => m.size,
            Self::Crypt(m) => m.layout.size,
        }
    }
}
#[cfg(unix)]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Layer {
    Lvm(crate::lvm::Selection),
    Crypt {
        layout: crate::crypt::Layout,
        key_fd: i32,
    },
}
#[derive(Default, Clone, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Options {
    pub device: bool,
    pub raid: String,
    pub members: Vec<String>,
    pub stripe: usize,
    pub offset: usize,
    pub layout: String,
}
#[cfg(unix)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct View {
    pub options: Options,
    pub slots: Vec<Option<Slot>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<Layer>,
}
#[cfg(unix)]
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Slot {
    pub fd: i32,
    pub format: String,
    pub size: usize,
    pub native: usize,
}
impl Disk {
    #[cfg(unix)]
    pub fn files(&self) -> Vec<&File> {
        match self {
            Self::Mapped(parent, _, _) => parent.files(),
            Self::Raw(f) => vec![f],
            Self::Volume(m) => vec![&m.file],
            Self::Array(a) => a.members.iter().flatten().map(|m| &m.file).collect(),
        }
    }
    pub fn check(&self) -> Result<()> {
        match self {
            Self::Mapped(parent, _, len) if *len > 0 => parent.check(),
            Self::Mapped(..) => Err("映射来源长度无效".into()),
            Self::Volume(m) => m.check(),
            Self::Array(r) => r.check(),
            #[cfg(unix)]
            Self::Raw(_) => Ok(()),
        }
    }
    #[cfg(unix)]
    pub fn plain(&self) -> Option<&File> {
        match self {
            Self::Raw(f) => Some(f),
            Self::Volume(m) if m.native == 0 && m.image.is_none() => Some(&m.file),
            _ => None,
        }
    }
    pub fn read_exact_at(&self, b: &mut [u8], p: u64) -> io::Result<()> {
        Reader::read_exact_at(self, b, p)
    }
}
impl Reader for Disk {
    fn read_exact_at(&self, b: &mut [u8], p: u64) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Raw(f) => FileExt::read_exact_at(f, b, p),
            Self::Mapped(parent, Mapping::Crypt(vol), _) => vol.read(parent.as_ref(), b, p),
            Self::Mapped(parent, Mapping::Lvm(map), _) => map.read(parent.as_ref(), b, p),
            Self::Volume(m) => m.read(
                b,
                usize::try_from(p).map_err(|_| io::ErrorKind::InvalidInput)?,
            ),
            Self::Array(r) => r.read(
                b,
                usize::try_from(p).map_err(|_| io::ErrorKind::InvalidInput)?,
            ),
        }
    }
}
pub struct Member {
    pub file: File,
    pub(crate) path: PathBuf,
    pub size: usize,
    pub native: usize,
    image: Option<Image>,
    stamp: Option<(u64, SystemTime)>,
}
impl Member {
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn format(&self) -> &'static str {
        self.image.as_ref().map_or("原始镜像", |i| i.format)
    }
    pub fn block(file: File, path: &Path, size: usize, native: usize) -> Result<Self> {
        if size == 0
            || size > i64::MAX as usize
            || !matches!(native, 512 | 1024 | 2048 | 4096 | 8192 | 16384)
            || !size.is_multiple_of(native)
        {
            return Err("设备容量或扇区参数无效".into());
        }
        Ok(Self {
            file,
            path: path.into(),
            size,
            native,
            image: None,
            stamp: None,
        })
    }

    pub fn image(file: File, path: &Path) -> Result<Self> {
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > i64::MAX as u64 {
            return Err("镜像长度无效".into());
        }
        let image = Image::open(&file, path, meta.len() as usize)?;
        let size = image.as_ref().map_or(meta.len() as usize, |i| i.size);
        Ok(Self {
            file,
            path: path.into(),
            size,
            native: 0,
            image,
            stamp: Some((meta.len(), meta.modified()?)),
        })
    }
    pub fn check(&self) -> Result<()> {
        if let Some(stamp) = self.stamp {
            let meta = self.file.metadata()?;
            if (meta.len(), meta.modified()?) != stamp {
                return Err("扫描期间来源镜像已变化，请重新扫描".into());
            }
        }
        Ok(())
    }
    fn read(&self, b: &mut [u8], pos: usize) -> io::Result<()> {
        if pos > self.size || b.len() > self.size - pos {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if let Some(i) = &self.image {
            return i.read(&self.file, b, pos);
        }
        if self.native != 0
            && (!pos.is_multiple_of(self.native) || !b.len().is_multiple_of(self.native))
        {
            let head = pos % self.native;
            let mut tmp = vec![0; (head + b.len()).next_multiple_of(self.native)];
            FileExt::read_exact_at(&self.file, &mut tmp, (pos - head) as u64)?;
            b.copy_from_slice(&tmp[head..head + b.len()]);
            return Ok(());
        }
        FileExt::read_exact_at(&self.file, b, pos as u64)
    }
}
