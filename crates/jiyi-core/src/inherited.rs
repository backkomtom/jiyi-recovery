//! Rebuild the desktop's logical disk from the read-only descriptors it passed.
//! No member path is accepted from a session or reopened by the worker.
use super::*;
use disk::{raid::Raid, Disk, Member, View};
use std::os::unix::fs::FileTypeExt;
use std::path::PathBuf;

// Input::attach appends the mapping immediately after the source. Only the
// image/export actions append destination descriptors after it.
pub fn take_view(args: &mut Vec<String>) -> Result<Option<View>> {
    let mut views = args
        .iter()
        .enumerate()
        .skip(2)
        .filter(|(_, s)| s.starts_with("view="));
    let Some((index, arg)) = views.next() else {
        return Ok(None);
    };
    let in_place = match args.get(1).ok_or("缺少操作")?.as_str() {
        "image-copy" | "image-verify" => index == 3,
        "assess" | "copy-ranges" | "verify-ranges" | "rescue-copy" | "rebuild-video" => index == 4,
        "luks-unlock" | "bitlocker-unlock" | "names" | "link" | "link-free" => index == 6,
        "free" | "deep" => (5..=8).contains(&index) && index + 1 == args.len(),
        "quick" | "quick-encoded" | "fragments" | "md-info" | "bitlocker-info" | "luks-info"
        | "lvm-list" => index == 5,
        // Other commands can have arbitrary string arguments, but no disk mapping.
        _ => return Ok(None),
    };
    if !in_place || views.next().is_some() {
        return Err("来源映射参数位置错误或重复".into());
    }
    let view = serde_json::from_str(&arg[5..])?;
    args.remove(index);
    Ok(Some(view))
}

pub fn disk(primary: File, view: Option<View>) -> Result<Disk> {
    let Some(view) = view else {
        return Ok(Disk::Raw(primary));
    };
    if view.slots.len() > 32 || !view.options.members.is_empty() {
        return Err("来源映射无效".into());
    }
    let mut first = Some(primary);
    let mut members = Vec::new();
    for (index, slot) in view.slots.into_iter().enumerate() {
        let Some(slot) = slot else {
            members.push(None);
            continue;
        };
        let file = if let Some(file) = first.take() {
            file
        } else {
            if slot.fd < 3 {
                return Err("来源成员句柄无效".into());
            }
            // Duplicate before taking ownership. A malformed list must never close
            // another descriptor that belongs to the caller's protocol.
            let fd = unsafe { libc::fcntl(slot.fd, libc::F_DUPFD_CLOEXEC, 3) };
            if fd < 0 {
                return Err(io::Error::last_os_error().into());
            }
            unsafe { File::from_raw_fd(fd) }
        };
        use std::os::fd::AsRawFd;
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
        if flags < 0 || flags & libc::O_ACCMODE != libc::O_RDONLY {
            return Err("来源成员必须只读".into());
        }
        let name = PathBuf::from(index.to_string());
        let member = if slot.native == 0 {
            Member::image(file, &name)?
        } else if file.metadata()?.file_type().is_block_device() {
            Member::block(file, &name, slot.size, slot.native)?
        } else {
            return Err("设备类型已变化".into());
        };
        if member.size != slot.size || member.format() != slot.format {
            return Err("成员映射容量改变".into());
        }
        members.push(Some(member));
    }
    if view.layers.len() > 8 {
        return Err("卷嵌套层数过多".into());
    }
    let (mut disk, mut size) = if view.options.raid.is_empty() && members.len() == 1 {
        let m = members.pop().flatten().ok_or("缺少来源")?;
        let size = m.size;
        (Disk::Volume(m), size as u64)
    } else {
        let a = Raid::assemble(members, &view.options)?;
        let size = a.size;
        (Disk::Array(a), size as u64)
    };
    for layer in view.layers {
        let map = match layer {
            disk::Layer::Crypt { layout, key_fd } => {
                if key_fd < 3 {
                    return Err("缺少专用密钥通道".into());
                }
                let fd = unsafe { libc::fcntl(key_fd, libc::F_DUPFD_CLOEXEC, 3) };
                if fd < 0 {
                    return Err("密钥通道不可用".into());
                }
                let f = unsafe { File::from_raw_fd(fd) };
                if !f.metadata()?.file_type().is_socket() {
                    return Err("密钥通道类型无效".into());
                }
                let key = crypt::password(f.take(65))?;
                disk::Mapping::Crypt(Box::new(crypt::Volume::new(layout, key, size)?))
            }
            disk::Layer::Lvm(s) => disk::Mapping::Lvm(lvm::open(&disk, size, &s)?),
        };
        let n = map.size();
        disk = Disk::Mapped(Box::new(disk), map, size);
        size = n;
    }
    Ok(disk)
}
