//! Read kernel metadata only. Opening a medium still goes through Medium::open.
use super::*;

#[cfg(target_os = "linux")]
pub(super) fn devices() -> Result<Value> {
    enumerate(Path::new("/sys/block"), Path::new("/proc"), |path| {
        // /dev/mapper 下的挂载和交换分区通常通过链接指向实际块设备。
        let meta = path.metadata().ok()?;
        let dev = meta.rdev();
        meta.file_type()
            .is_block_device()
            .then(|| format!("{}:{}", libc::major(dev), libc::minor(dev)))
    })
}

const UNKNOWN: &str = "挂载状态未知";
type Mounts = HashMap<String, (String, String)>;

// Preserve known mounts even when a later entry or the swap table is unreadable.
fn read_mounts(
    proc_dir: &Path,
    device_id: &impl Fn(&Path) -> Option<String>,
    mounts: &mut Mounts,
) -> Option<()> {
    let info = fs::read(proc_dir.join("self/mountinfo")).ok()?;
    for line in String::from_utf8_lossy(&info).lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let mut fields = left.split_ascii_whitespace();
        let mut fs_fields = right.split_ascii_whitespace();
        let (Some(id), Some(point), Some(fs_type), Some(source)) = (
            fields.nth(2),
            fields.nth(1),
            fs_fields.next(),
            fs_fields.next(),
        ) else {
            continue;
        };
        // Filesystems such as btrfs can report an anonymous device number.
        let key = if id.starts_with("0:") && source.starts_with("/dev/") {
            device_id(Path::new(source)).unwrap_or_else(|| id.to_owned())
        } else {
            id.to_owned()
        };
        if point == "/" || !mounts.contains_key(&key) {
            let point = point.replace(r"\040", " ").replace(r"\134", "\\");
            mounts.insert(key, (clean(&point), clean(fs_type)));
        }
    }
    let swaps = fs::read_to_string(proc_dir.join("swaps")).ok()?;
    let mut lines = swaps.lines();
    if !mounts.values().any(|(point, _)| point == "/") || !lines.next()?.starts_with("Filename") {
        return None;
    }
    for line in lines {
        let mut fields = line.split_ascii_whitespace();
        if let (Some(path), Some("partition")) = (fields.next(), fields.next()) {
            let Some(id) = device_id(Path::new(path)) else {
                continue;
            };
            mounts.insert(id, ("[SWAP]".into(), "swap".into()));
        }
    }
    Some(())
}

fn entries(path: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = fs::read_dir(path)?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .collect::<Vec<_>>();
    paths.sort();
    Ok(paths)
}

fn attribute(path: &Path, name: &str) -> Option<String> {
    Some(fs::read_to_string(path.join(name)).ok()?.trim().to_owned())
}

fn enumerate(
    block: &Path,
    proc_dir: &Path,
    device_id: impl Fn(&Path) -> Option<String>,
) -> Result<Value> {
    let mut mounts = Mounts::new();
    let complete = read_mounts(proc_dir, &device_id, &mut mounts).is_some();
    let row = |path: &Path, kind: &str| -> Option<Value> {
        let name = path.file_name()?.to_str()?;
        if !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        {
            return None;
        }
        let id = device_id(&Path::new("/dev").join(name))?;
        if attribute(path, "dev")? != id {
            return None;
        }
        // The kernel reports size in 512-byte units, even for 4Kn media.
        let size = attribute(path, "size")?
            .parse::<u64>()
            .ok()?
            .checked_mul(512)?;
        if size == 0 || size > i64::MAX as u64 {
            return None;
        }
        let (point, fs_type) = if let Some((point, fs_type)) = mounts.get(&id) {
            (point.as_str(), fs_type.as_str())
        } else {
            let status = match fs::read_dir(path.join("holders")).map(|mut dir| dir.next()) {
                Ok(Some(Ok(_))) => "上层设备使用中",
                Ok(None) if complete => "",
                _ => UNKNOWN,
            };
            (status, "")
        };
        Some(json!({"name":name, "type":kind, "size":size, "fstype":fs_type, "mountpoint":point}))
    };

    let mut disks = vec![];
    for path in entries(block)? {
        let Ok(real) = path.canonicalize() else {
            continue;
        };
        if real.starts_with("/sys/devices/virtual/block")
            || attribute(&path, "device/type").as_deref() == Some("5")
        {
            continue;
        }
        let Some(mut disk) = row(&path, "disk") else {
            continue;
        };
        let queue = |name| attribute(&path, name)?.parse::<u64>().ok();
        disk["model"] = json!(clean(&attribute(&path, "device/model").unwrap_or_default()));
        disk["log-sec"] = json!(queue("queue/logical_block_size"));
        disk["disc-max"] = json!(queue("queue/discard_max_bytes"));
        disk["rota"] = json!(queue("queue/rotational").map(|v| v != 0));
        let mut children = vec![];
        let parts = entries(&path).unwrap_or_else(|_| {
            if field(&disk, "mountpoint").is_empty() {
                disk["mountpoint"] = json!(UNKNOWN);
            }
            Vec::new()
        });
        for part in parts {
            if !part
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|name| name.starts_with(field(&disk, "name")))
            {
                continue;
            }
            match part.join("partition").try_exists() {
                Ok(true) => (),
                Ok(false) => continue,
                Err(_) => {
                    if field(&disk, "mountpoint").is_empty() {
                        disk["mountpoint"] = json!(UNKNOWN);
                    }
                    continue;
                }
            }
            if let Some(mut child) = row(&part, "part") {
                for key in ["log-sec", "disc-max", "rota"] {
                    child[key] = disk[key].clone();
                }
                children.push(child);
            } else if field(&disk, "mountpoint").is_empty() {
                disk["mountpoint"] = json!(UNKNOWN);
            }
        }
        disk["children"] = Value::Array(children);
        disks.push(disk);
    }
    Ok(Value::Array(disks))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(path: &Path, id: &str, sectors: u64) -> Result<()> {
        fs::create_dir_all(path.join("holders"))?;
        fs::write(path.join("dev"), id)?;
        fs::write(path.join("size"), sectors.to_string())?;
        Ok(())
    }

    fn device_id(path: &Path) -> Option<String> {
        let part = path.to_str()?.strip_prefix("/dev/sda")?;
        Some(format!("8:{}", if part.is_empty() { "0" } else { part }))
    }

    #[test]
    fn kernel_metadata_keeps_disk_hierarchy_and_active_consumers() -> Result<()> {
        let dir = private_dir(&env::temp_dir(), "jiyi-sysfs")?;
        let disk = dir.join("block/sda");
        block(&disk, "8:0", 65_536)?;
        for n in 1..=4 {
            let part = disk.join(format!("sda{n}"));
            block(&part, &format!("8:{n}"), 2048)?;
            fs::write(part.join("partition"), n.to_string())?;
        }
        fs::create_dir(disk.join("sda4/holders/dm-0"))?;
        fs::create_dir(disk.join("device"))?;
        fs::write(disk.join("device/model"), "Disk\u{202e}one\n")?;
        fs::create_dir(disk.join("queue"))?;
        fs::write(disk.join("queue/logical_block_size"), "4096\n")?;
        fs::create_dir(dir.join("self"))?;
        fs::write(
            dir.join("self/mountinfo"),
            concat!(
                "3 1 8:1 / /other rw - ext4 /dev/sda1 rw\n",
                "2 1 8:1 / / rw - ext4 /dev/sda1 rw\n",
                "4 2 0:31 / /mnt/data\\040disk ro - btrfs /dev/sda2 ro\n"
            ),
        )?;
        fs::write(
            dir.join("swaps"),
            "Filename Type Size Used Priority\n/dev/sda3 partition 1024 0 0\n",
        )?;
        let rows = device_rows(&enumerate(&dir.join("block"), &dir, device_id)?);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0]["size"], 65_536 * 512);
        assert_eq!(rows[0]["mountpoint"], "");
        assert_eq!(rows[0]["children"][0]["mountpoint"], "/");
        assert_eq!(rows[1]["path"], "/dev/sda1");
        assert_eq!(rows[1]["model"], "Disk_one");
        assert_eq!(rows[1]["log-sec"], 4096);
        assert_eq!(rows[1]["size"], 2048 * 512);
        assert_eq!(rows[2]["mountpoint"], "/mnt/data disk");
        assert_eq!(rows[2]["fstype"], "btrfs");
        assert_eq!(rows[3]["mountpoint"], "[SWAP]");
        assert_eq!(rows[4]["mountpoint"], "上层设备使用中");
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn a_missing_swap_entry_keeps_mapped_swaps_and_other_disks() -> Result<()> {
        let dir = private_dir(&env::temp_dir(), "jiyi-mounts")?;
        fs::create_dir(dir.join("self"))?;
        fs::write(
            dir.join("self/mountinfo"),
            "broken\n1 0 0:1 / / rw - tmpfs tmpfs rw\n",
        )?;
        fs::write(
            dir.join("swaps"),
            concat!(
                "Filename Type Size Used Priority\n",
                "/dev/disconnected partition 1 0 0\n/dev/mapper/swap partition 1 0 1\n"
            ),
        )?;
        let mut mounts = Mounts::new();
        let mapped =
            |path: &Path| (path == Path::new("/dev/mapper/swap")).then(|| "253:0".to_string());
        assert!(read_mounts(&dir, &mapped, &mut mounts).is_some());
        assert_eq!(mounts["253:0"].0, "[SWAP]");
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn missing_or_invalid_metadata_is_not_treated_as_an_idle_disk() -> Result<()> {
        let dir = private_dir(&env::temp_dir(), "jiyi-sysfs")?;
        let root = dir.join("block");
        let scan = || enumerate(&root, &dir, device_id);
        assert!(scan().is_err());
        fs::create_dir(&root)?;
        assert_eq!(scan()?, json!([]));
        let disk = root.join("sda");
        block(&disk, "8:7", 8192)?;
        assert_eq!(scan()?, json!([]));
        block(&disk, "8:0", u64::MAX)?;
        assert_eq!(scan()?, json!([]));
        block(&disk, "8:0", 8192)?;
        assert_eq!(scan()?[0]["mountpoint"], UNKNOWN);
        fs::create_dir(dir.join("self"))?;
        fs::write(
            dir.join("self/mountinfo"),
            "1 0 0:1 / / rw - tmpfs tmpfs rw\n",
        )?;
        assert_eq!(scan()?[0]["mountpoint"], UNKNOWN);
        fs::write(dir.join("swaps"), "Filename Type Size Used Priority\n")?;
        assert_eq!(scan()?[0]["mountpoint"], "");
        block(&disk.join("sda1"), "8:2", 2048)?;
        fs::write(disk.join("sda1/partition"), "1")?;
        assert_eq!(scan()?[0]["mountpoint"], UNKNOWN);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
