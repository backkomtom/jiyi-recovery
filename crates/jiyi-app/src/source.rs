use super::*;
use std::fs::Metadata;
#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(any(target_os = "linux", test))]
mod sysfs;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub use linux::smart;
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn smart(_path: &Path) -> Result<Value> {
    Err("磁盘健康检查需要 Linux 桌面版 smartmontools".into())
}
#[derive(Clone, Copy, Debug)]
pub struct Volume {
    pub part: usize,
    pub base: u64,
    pub len: u64,
    pub free: bool,
}
pub fn devices() -> Result<Vec<Value>> {
    let rows = lsblk();
    #[cfg(target_os = "linux")]
    let rows = rows.or_else(|_| sysfs::devices());
    Ok(device_rows(&rows?))
}
fn device_rows(rows: &Value) -> Vec<Value> {
    fn walk(rows: &Value, parent: &str, list: &mut Vec<Value>) {
        for item in rows.as_array().into_iter().flatten() {
            let model = field(item, "model").trim();
            let model = if model.is_empty() { parent } else { model };
            if matches!(field(item, "type"), "disk" | "part") {
                let mut row = item.clone();
                let size = field(item, "size")
                    .parse()
                    .unwrap_or_else(|_| number(item, "size"));
                row["size"] = json!(size);
                row["model"] = json!(model);
                row["path"] = json!(format!("/dev/{}", field(item, "name")));
                if size > 0 {
                    list.push(row)
                }
            }
            walk(&item["children"], model, list)
        }
    }
    let mut list = vec![];
    walk(rows, "", &mut list);
    list
}
fn lsblk() -> Result<Value> {
    let path = if Path::new("/usr/bin/lsblk").exists() {
        "/usr/bin/lsblk"
    } else {
        "/bin/lsblk"
    };
    // Older desktop releases may lack one of the optional sector/TRIM fields.
    // Keep the parent/partition hierarchy and mount information in both paths.
    let query = |columns: &str| Command::new(path).args(["-Jb", "-o", columns]).output();
    let mut out = query("NAME,TYPE,SIZE,FSTYPE,MOUNTPOINT,ROTA,MODEL,LOG-SEC,DISC-MAX")?;
    if !out.status.success() {
        out = query("NAME,TYPE,SIZE,FSTYPE,MOUNTPOINT,ROTA,MODEL")?;
    }
    if !out.status.success() {
        return Err("无法读取磁盘列表".into());
    }
    let mut output: Value = serde_json::from_slice(&out.stdout)?;
    if !output["blockdevices"].is_array() {
        return Err("磁盘列表格式无法识别".into());
    }
    Ok(output["blockdevices"].take())
}
pub fn stamp(meta: &Metadata) -> (u64, u64, u64, i64, i64) {
    (
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime() * 1_000_000_000 + meta.mtime_nsec(),
        meta.ctime() * 1_000_000_000 + meta.ctime_nsec(),
    )
}
pub fn regular(path: &Path) -> Result<File> {
    let file = readonly(path)?;
    if !file.metadata()?.is_file() {
        return Err("请选择普通文件".into());
    }
    Ok(file)
}
fn readonly(path: &Path) -> io::Result<File> {
    readonly_path(path, false)
}
pub(crate) fn readonly_path(path: &Path, directory: bool) -> io::Result<File> {
    let mut flags = libc::O_NOFOLLOW | libc::O_NONBLOCK;
    if directory {
        flags |= libc::O_DIRECTORY;
    }
    open_readonly(path, flags)
}
/// 文件选择器允许沿用户指定的目录链接浏览，来源读取仍逐项限制链接。
pub fn browse_directory(path: &Path) -> io::Result<disk::Directory> {
    let file = open_readonly(path, libc::O_DIRECTORY | libc::O_NONBLOCK)?;
    disk::Directory::open(file)
}
fn open_readonly(path: &Path, flags: libc::c_int) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    match options.custom_flags(flags | libc::O_NOATIME).open(path) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {}
        other => return other,
    }
    options.custom_flags(flags).open(path)
}
#[derive(Clone, Copy)]
pub enum Access {
    CommandLine,
    Desktop,
}
struct Medium {
    path: PathBuf,
    meta: Metadata,
    #[cfg(target_os = "linux")]
    size: u64,
    #[cfg(target_os = "linux")]
    media: Option<String>,
    #[cfg(target_os = "linux")]
    sequence: Option<String>,
    writable: bool,
}
impl Medium {
    fn open(path: &Path, allow: bool, access: Access) -> Result<(Self, File, u64)> {
        #[cfg(not(target_os = "linux"))]
        let _ = access;
        running()?;
        let path = path.canonicalize().map_err(|e| {
            if e.kind() == io::ErrorKind::PermissionDenied {
                io::Error::other(
                    "无法进入来源所在的目录。请从当前账户可访问的目录选择镜像或只读副本。",
                )
            } else {
                e
            }
        })?;
        let before = path.metadata()?;
        let raw = before.file_type().is_block_device();
        if raw && !allow {
            return Err(
                "请先核对挂载状态、停止写入并明确同意只读设备访问。命令行加 --allow-device".into(),
            );
        }
        if !raw && !before.is_file() {
            return Err("请选择分区、整盘或普通镜像文件".into());
        }
        running()?;
        let file = match readonly(&path) {
            #[cfg(target_os = "linux")]
            Err(e)
                if e.kind() == io::ErrorKind::PermissionDenied
                    && (raw || !matches!(access, Access::CommandLine)) =>
            {
                linux::authorize(&path, raw, access)?
            }
            r => r?,
        };
        running()?;
        let meta = file.metadata()?;
        if before.dev() != meta.dev()
            || before.ino() != meta.ino()
            || before.rdev() != meta.rdev()
            || unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) } & libc::O_ACCMODE
                != libc::O_RDONLY
        {
            return Err("来源或访问方式改变，请重新选择".into());
        }
        #[cfg(target_os = "linux")]
        let (size, writable, media, sequence) = if raw {
            linux::info(&file)?
        } else {
            (meta.len(), false, None, None)
        };
        #[cfg(not(target_os = "linux"))]
        let (size, writable) = (meta.len(), false);
        if size == 0 || size > i64::MAX as u64 {
            return Err("来源容量无效".into());
        }
        Ok((
            Self {
                path,
                meta,
                writable,
                #[cfg(target_os = "linux")]
                size,
                #[cfg(target_os = "linux")]
                media,
                #[cfg(target_os = "linux")]
                sequence,
            },
            file,
            size,
        ))
    }
    fn check(&mut self, file: &File) -> Result<bool> {
        let m = self.path.metadata()?;
        let raw = self.meta.file_type().is_block_device();
        if m.dev() != self.meta.dev()
            || m.ino() != self.meta.ino()
            || m.rdev() != self.meta.rdev()
            || !raw
                && (stamp(&m) != stamp(&self.meta) || stamp(&file.metadata()?) != stamp(&self.meta))
        {
            return Err("来源或阵列成员已被修改或替换，请重新选择".into());
        }
        #[cfg(target_os = "linux")]
        if raw {
            let (size, rw, media, seq) = linux::info(file)?;
            if size != self.size || media != self.media || seq != self.sequence {
                return Err("设备容量或介质标识改变，请重新选择".into());
            }
            self.writable = rw;
            return Ok(rw && media.is_some());
        }
        Ok(false)
    }
}
pub struct Source {
    pub path: PathBuf,
    pub file: disk::Disk,
    pub size: u64,
    pub raw: bool,
    pub parts: Vec<Volume>,
    pub filesystems: String,
    media: Vec<Medium>,
    pub identity: String,
    pub regions: Vec<String>,
    pub partial: Option<imaging::Map>,
    pub writable: bool,
    pub opened: bool,
    pub was_writable: bool,
    pub drift: bool,
}
impl Source {
    pub fn open(path: &Path, allow: bool, access: Access) -> Result<Self> {
        let (medium, file, size) = Medium::open(path, allow, access)?;
        running()?;
        let partial = if medium
            .path
            .file_name()
            .is_some_and(|n| n == "rescue.img.partial")
        {
            let map = imaging::load(&medium.path.with_file_name("rescue.map.json"))?;
            if map.offset != size || map.size != size {
                return Err("未完成镜像与续作记录长度不符，请从原来源续作".into());
            }
            Some(map)
        } else {
            None
        };
        let (disk, size) = if medium.meta.is_file() && partial.is_none() {
            let m = disk::Member::image(file, &medium.path)?;
            let size = m.size as u64;
            (disk::Disk::Volume(m), size)
        } else {
            (disk::Disk::Raw(file), size)
        };
        Self::new(vec![medium], disk, size, partial)
    }
    /// Explicitly select a logical child. Reuse all original media guards.
    pub fn logical_volumes(&self, pvs: &[(u64, u64)]) -> Result<Vec<lvm::Info>> {
        Ok(lvm::enumerate(&self.file, self.size, pvs)?)
    }
    /// 当前只读视图内可用的 LVM / LUKS / BitLocker 容器（不含普通文件系统）。
    pub fn containers(&self) -> Vec<discover::Found> {
        if self.partial.is_some() || stopped() {
            return Vec::new();
        }
        discover::volumes(&self.file, self.size)
            .map(|list| {
                list.into_iter()
                    .filter_map(|(_, f)| discover::is_container(&f.fs).then_some(f))
                    .collect()
            })
            .unwrap_or_default()
    }
    pub fn logical(self, selection: &lvm::Selection) -> Result<Self> {
        let (_, result) = self.logical_keep(selection);
        result
    }
    /// 切换卷失败时归还原来源，供界面继续查看结果或重新选择卷。
    pub fn logical_keep(self, selection: &lvm::Selection) -> (Option<Self>, Result<Self>) {
        self.mapped_keep(|src| {
            let map = lvm::open(&src.file, src.size, selection)?;
            Ok(disk::Mapping::Lvm(map))
        })
    }
    pub fn unlock_bitlocker(
        self,
        base: u64,
        len: u64,
        slot: u32,
        password: crypt::Secret,
    ) -> Result<Self> {
        let (_, result) = self.unlock_bitlocker_keep(base, len, slot, password);
        result
    }
    pub fn unlock_bitlocker_keep(
        self,
        base: u64,
        len: u64,
        slot: u32,
        password: crypt::Secret,
    ) -> (Option<Self>, Result<Self>) {
        self.mapped_keep(move |src| {
            if len == 0 || len > src.size.saturating_sub(base) {
                return Err("加密卷越界".into());
            }
            let volume = bitlocker::unlock(&src.file, base, len, slot, &password)?;
            Ok(disk::Mapping::Crypt(Box::new(volume)))
        })
    }
    pub fn unlock_luks(
        self,
        base: u64,
        len: u64,
        slot: u32,
        password: crypt::Secret,
    ) -> Result<Self> {
        let (_, result) = self.unlock_luks_keep(base, len, slot, password);
        result
    }
    pub fn unlock_luks_keep(
        self,
        base: u64,
        len: u64,
        slot: u32,
        password: crypt::Secret,
    ) -> (Option<Self>, Result<Self>) {
        self.mapped_keep(move |src| {
            if len == 0 || len > src.size.saturating_sub(base) {
                return Err("加密卷越界".into());
            }
            let volume = luks::unlock(&src.file, base, len, slot, &password)?;
            Ok(disk::Mapping::Crypt(Box::new(volume)))
        })
    }
    fn mapped_keep(
        mut self,
        resolve: impl FnOnce(&Self) -> Result<disk::Mapping>,
    ) -> (Option<Self>, Result<Self>) {
        // 外层任务拿不到已转移的 Source，因此在这里保留回滚所需的父视图。
        fn guarded<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                .unwrap_or_else(|_| Err("卷映射异常，已保留原来源".into()))
        }
        let mapping = guarded(|| {
            if self.partial.is_some() || self.media.is_empty() {
                return Err("卷来源无效".into());
            }
            self.verify()?;
            let mapping = resolve(&self)?;
            if mapping.size() == 0
                || mapping.size() > usize::MAX as u64
                || mapping.size() > i64::MAX as u64
            {
                return Err("卷长度无效".into());
            }
            self.check()?;
            Ok(mapping)
        });
        let mapping = match mapping {
            Ok(mapping) => mapping,
            Err(error) => return (Some(self), Err(error)),
        };
        let size = mapping.size();
        self.file = disk::Disk::Mapped(Box::new(self.file), mapping, self.size);
        self.size = size;
        if let Err(error) = guarded(|| self.probe_view()) {
            let disk::Disk::Mapped(parent, _, size) = self.file else {
                unreachable!("探测期间应保持映射层");
            };
            self.file = *parent;
            self.size = size;
            return (Some(self), Err(error));
        }
        self.opened = self.writable;
        (None, Ok(self))
    }
    pub fn array(paths: &[PathBuf], opts: &disk::Options, access: Access) -> Result<Self> {
        if !(2..=32).contains(&paths.len()) && !(opts.raid == "md" && paths.len() == 1) {
            return Err("阵列需要 2 至 32 个位置".into());
        }
        let mut members = Vec::new();
        let mut media = Vec::new();
        let mut seen = HashSet::new();
        for path in paths {
            running()?;
            if path == Path::new("-") {
                members.push(None);
                continue;
            }
            let (m, file, size) = Medium::open(path, opts.device, access)?;
            if !seen.insert((m.meta.dev(), m.meta.ino())) {
                return Err("请勿重复选择同一成员".into());
            }
            if m.path
                .file_name()
                .is_some_and(|n| n == "rescue.img.partial")
            {
                return Err("阵列需要完整成员镜像".into());
            }
            let member = if m.meta.is_file() {
                disk::Member::image(file, &m.path)?
            } else {
                #[cfg(target_os = "linux")]
                let sector = linux::sector_size(&file)?;
                #[cfg(not(target_os = "linux"))]
                let sector = 512;
                disk::Member::block(file, &m.path, size as usize, sector)?
            };
            media.push(m);
            members.push(Some(member));
        }
        let array = disk::raid::Raid::assemble(members, opts)?;
        if !array.metadata.is_empty() {
            media.sort_by_key(|m| {
                array
                    .members
                    .iter()
                    .position(|v| v.as_ref().is_some_and(|v| v.path() == m.path))
            })
        }
        let size = array.size as u64;
        Self::new(media, disk::Disk::Array(array), size, None)
    }
    fn new(
        media: Vec<Medium>,
        file: disk::Disk,
        size: u64,
        partial: Option<imaging::Map>,
    ) -> Result<Self> {
        let first = media.first().ok_or("未选择有效来源")?;
        let writable = media.iter().any(|m| m.writable);
        let raw = match &file {
            disk::Disk::Array(a) => a.physical(),
            _ => first.meta.file_type().is_block_device(),
        };
        let mut src = Self {
            path: first.path.clone(),
            media,
            file,
            size,
            raw,
            parts: vec![],
            filesystems: String::new(),
            partial,
            identity: String::new(),
            regions: vec![],
            writable,
            opened: writable,
            was_writable: writable,
            drift: false,
        };
        src.probe_view()?;
        Ok(src)
    }
    /// 文件系统探测和抽样都成功后，才同步替换原视图的信息。
    fn probe_view(&mut self) -> Result<()> {
        running()?;
        let detected = if self.partial.is_some() {
            vec![]
        } else {
            discover::volumes(&self.file, self.size)?
        };
        let filesystems = detected
            .iter()
            .map(|(_, v)| v.fs.as_str())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join("、");
        let parts = detected
            .into_iter()
            .filter(|(_, v)| !discover::is_container(&v.fs))
            .map(|(part, v)| Volume {
                part,
                base: v.base,
                len: v.len,
                free: v.fs == "ext4" && part == 0,
            })
            .collect();
        running()?;
        let (identity, regions) = self.fingerprint()?;
        running()?;
        self.parts = parts;
        self.filesystems = filesystems;
        self.identity = identity;
        self.regions = regions;
        Ok(())
    }
    pub fn device_number(&self) -> Option<u64> {
        self.media
            .first()
            .filter(|m| m.meta.file_type().is_block_device())
            .map(|m| m.meta.rdev())
    }
    pub fn modified(&self) -> Option<i64> {
        (!self.raw)
            .then(|| self.media.iter().map(|m| stamp(&m.meta).3).max())
            .flatten()
    }
    pub fn description(&self) -> String {
        match &self.file {
            disk::Disk::Array(a) => {
                let level = if a.options.raid == "linear" {
                    "线性阵列".into()
                } else {
                    format!("RAID {}", a.options.raid)
                };
                let missing = a.members.len() - self.media.len();
                let suffix = if missing > 0 {
                    format!(" · 缺失 {missing} 块")
                } else {
                    String::new()
                };
                format!("{level} · {} 个位置{suffix}", a.members.len())
            }
            disk::Disk::Mapped(_, disk::Mapping::Crypt(c), _) => if c.layout.bitlocker {
                "BitLocker"
            } else {
                "LUKS"
            }
            .into(),
            disk::Disk::Mapped(_, disk::Mapping::Lvm(m), _) => {
                format!("LVM · {}", m.selection.name)
            }
            disk::Disk::Volume(m) => m.format().to_string(),
            disk::Disk::Raw(_) if self.raw => "磁盘或分区".into(),
            disk::Disk::Raw(_) if self.partial.is_some() => "未完成镜像".into(),
            _ => "WPS 历史备份".into(),
        }
    }
    pub fn paths(&self) -> String {
        self.media
            .iter()
            .map(|m| m.path.display().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }
    fn fingerprint(&self) -> Result<(String, Vec<String>)> {
        let mut hash = Sha256::new();
        hash.update(self.size.to_string());
        let mut regions = vec![];
        for pos in [0, self.size / 2, self.size.saturating_sub(65536)] {
            let mut data = vec![0; (self.size - pos).min(65536) as usize];
            self.file.read_exact_at(&mut data, pos)?;
            hash.update(&data);
            regions.push(hex(&data))
        }
        if let Some(map) = &self.partial {
            hash.update(map.seal()?)
        }
        Ok((format!("{:x}", hash.finalize()), regions))
    }
    pub fn check(&mut self) -> Result<()> {
        let single = self.media.len() == 1;
        let mut allow_drift = false;
        for (m, f) in self.media.iter_mut().zip(self.file.files()) {
            allow_drift = m.check(f)? && self.opened && single;
        }
        self.writable = self.media.iter().any(|m| m.writable);
        self.was_writable |= self.writable;
        let (id, regions) = self.fingerprint()?;
        if id != self.identity {
            if !allow_drift {
                return Err("来源抽样变化，请核对原设备或镜像".into());
            }
            self.drift = true;
            self.identity = id;
            self.regions = regions;
        }
        Ok(())
    }
    pub fn verify(&mut self) -> Result<()> {
        self.check()?;
        if let Some(map) = &self.partial {
            if transfer(&self.file, self.size, &[(0, self.size)], None)? != map.sha256 {
                return Err("未完成镜像与记录摘要不符".into());
            }
            self.check()?;
        }
        Ok(())
    }
    pub fn sample(&self, ranges: &[(u64, u64)], plan: &[codec::Part]) -> Result<String> {
        let mut d = Sha256::new();
        for (i, tail) in [(0, false), (ranges.len() - 1, true)] {
            let (pos, n) = ranges[i];
            let len = n.min(4096);
            let mut buf = vec![0; len as usize];
            codec::read_copy(
                &self.file,
                pos,
                plan.get(i).and_then(|part| part.5),
                if tail { n - len } else { 0 },
                &mut buf,
            )?;
            d.update(buf);
            if ranges.len() == 1 && n <= 4096 {
                break;
            }
        }
        Ok(format!("{:x}", d.finalize()))
    }
    pub fn check_hit(&self, h: &Hit) -> Result<()> {
        self.file.check()?;
        for medium in self.media.iter().filter(|m| m.meta.is_file()) {
            if stamp(&medium.path.metadata()?) != stamp(&medium.meta) {
                return Err("来源镜像已被修改或替换，请重新选择".into());
            }
        }
        if let Some(ref sample) = h.sample {
            if &self.sample(&h.ranges, &h.encoded)? != sample {
                return Err("候选首尾抽样已变化，已跳过".into());
            }
        } else if self.raw {
            return Err("会话缺少候选抽样，请重新扫描设备".into());
        }
        Ok(())
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    pub fn refresh_mounts(&mut self) -> Result<bool> {
        let _ = self;
        Ok(false)
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub fn refresh_mounts(&mut self) -> Result<bool> {
        let before = self.writable;
        for m in self
            .media
            .iter_mut()
            .filter(|m| m.meta.file_type().is_block_device())
        {
            m.writable = linux::is_writable(m.meta.rdev())?;
        }
        self.writable = self.media.iter().any(|m| m.writable);
        self.was_writable |= self.writable;
        Ok(before != self.writable)
    }
    pub fn warning(&self) -> &'static str {
        if self.partial.is_some() {
            "未完成镜像，仅深扫已读取区域，排除缺失区间"
        } else if self.writable {
            "来源处于可写挂载状态，系统可能继续写入。建议卸载后制作镜像。"
        } else if self.was_writable || self.drift {
            "来源曾可写挂载或抽样发生变化，请核对文件。"
        } else {
            ""
        }
    }
    pub fn output(&self, path: &Path, image: bool) -> Result<Target> {
        if image && self.partial.is_some() {
            return Err("请从原始来源制作镜像".into());
        }
        let dir = path.canonicalize()?;
        persistent(&dir)?;
        if self.media.is_empty() && self.size == 0 && dir.starts_with(&self.path) {
            return Err("请选择 WPS 备份目录之外的保存位置，以免将副本混入原备份".into());
        }
        let meta = dir.metadata()?;
        if !meta.is_dir() {
            return Err("请选择已有文件夹".into());
        }
        #[cfg(not(target_os = "linux"))]
        let risk = "";
        #[cfg(target_os = "linux")]
        let risk = linux::risk(&self.media, meta.dev(), image)?;
        Ok(Target {
            dir,
            risk,
            dev: meta.dev(),
            ino: meta.ino(),
            image,
        })
    }
}
#[derive(PartialEq, Debug)]
pub struct Target {
    pub dir: PathBuf,
    pub risk: &'static str,
    dev: u64,
    ino: u64,
    image: bool,
}
impl Target {
    pub fn check(&self, src: &Source) -> Result<()> {
        if src.output(&self.dir, self.image)? != *self {
            return Err("保存位置或磁盘映射已改变，请重新选择".into());
        }
        Ok(())
    }
}

impl Source {
    pub fn folder(path: &Path) -> Result<Self> {
        let path = path.canonicalize()?;
        let file = readonly_path(&path, true)?;
        Ok(Self {
            path,
            file: disk::Disk::Raw(file),
            media: vec![],
            raw: false,
            size: 0,
            parts: vec![],
            filesystems: String::new(),
            identity: String::new(),
            regions: vec![],
            partial: None,
            writable: false,
            opened: false,
            was_writable: false,
            drift: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_mapping_returns_the_readable_parent_view() {
        let dir = private_dir(&std::env::temp_dir(), "jiyi-parent").unwrap();
        let path = dir.join("parent.img");
        std::fs::write(&path, vec![0x5a; 131072]).unwrap();
        let src = Source::open(&path, false, Access::CommandLine).unwrap();
        let identity = src.identity.clone();
        let (parent, result) = src.mapped_keep(|_| panic!("模拟容器任务中断"));
        assert!(result.is_err());
        let mut parent = parent.unwrap();
        assert_eq!(parent.size, 131072);
        assert_eq!(parent.identity, identity);
        parent.verify().unwrap();
        let mut data = [0; 16];
        parent.file.read_exact_at(&mut data, 0).unwrap();
        assert_eq!(data, [0x5a; 16]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
