//! Linux MD 0.90 and 1.0/1.1/1.2 members. inspect returns public geometry
//! in bytes, role, UUID and event counter. view.options.raid="md" replays
//! validated metadata on every inherited fd. md-info reports a single member,
//! or {members, size, missing} for a reconstructed view. No reshape, journal
//! or spare roles. All offsets are relative to the member.
use super::*;
const MAGIC: usize = 0xa92b4efc;
#[derive(Clone, Debug, serde::Serialize)]
pub struct Info {
    pub version: &'static str,
    pub uuid: [u8; 16],
    pub level: String,
    pub role: usize,
    pub disks: usize,
    pub stripe: usize,
    pub data_offset: usize,
    pub length: usize,
    pub layout: usize,
    pub events: u64,
    pub clean: bool,
}
fn checksum(b: &[u8], skip: usize) -> u32 {
    let mut sum = 0u64;
    for (i, v) in b.chunks(4).enumerate() {
        if i * 4 != skip {
            sum += if v.len() == 4 { le(v, 0) } else { u16le(v, 0) } as u64
        }
    }
    (sum as u32).wrapping_add((sum >> 32) as u32)
}
fn parse(b: &[u8], at: usize, version: &'static str, size: usize) -> Option<Info> {
    let old = version == "0.90";
    let mut uuid = [0; 16];
    let mut info = if old {
        if le(b, 4) != 0
            || le(b, 8) != 90
            || checksum(b, 152) != le(b, 152) as u32
            || le(b, 3968 + 16) & 6 != 6
        {
            return None;
        }
        uuid[..4].copy_from_slice(&b[20..24]);
        uuid[4..].copy_from_slice(&b[52..64]);
        Info {
            version,
            uuid,
            level: (le(b, 28) as i32).to_string(),
            role: le(b, 3980),
            disks: le(b, 40),
            stripe: le(b, 260),
            layout: le(b, 256),
            events: wide(b, 156) as u64,
            data_offset: 0,
            length: le(b, 32).checked_mul(1024)?,
            clean: le(b, 132) & 1 != 0,
        }
    } else {
        let max = le(b, 220);
        let dev = le(b, 160);
        if le(b, 4) != 1
            || le(b, 8) & !1 != 0
            || max > 1920
            || dev >= max
            || wide(b, 144) != at / 512
            || checksum(&b[..256 + 2 * max], 216) != le(b, 216) as u32
        {
            return None;
        }
        uuid.copy_from_slice(&b[16..32]);
        let offset = wide(b, 128).checked_mul(512)?;
        let available = wide(b, 136).checked_mul(512)?;
        let length = match (wide(b, 80), le(b, 72) as i32) {
            (0, -1 | 0) => available,
            (n, _) => n.checked_mul(512)?,
        };
        if length > available || available > size.saturating_sub(offset) {
            return None;
        }
        Info {
            version,
            uuid,
            level: (le(b, 72) as i32).to_string(),
            role: u16le(b, 256 + 2 * dev),
            disks: le(b, 92),
            stripe: le(b, 88).checked_mul(512)?,
            layout: le(b, 76),
            events: wide(b, 200) as u64,
            data_offset: offset,
            length,
            clean: wide(b, 208) == usize::MAX,
        }
    };
    if info.level == "-1" {
        info.level = "linear".into()
    }
    if !(2..=32).contains(&info.disks)
        || info.role >= info.disks
        || info.length == 0
        || info.length > size.saturating_sub(info.data_offset)
        || old && info.length > at
        || matches!(info.level.as_str(), "0" | "5" | "6" | "10") && info.stripe == 0
    {
        return None;
    }
    Some(info)
}
pub fn inspect(m: &Member) -> Result<Info> {
    probe(m.size, |b, p| m.read(b, p))
}
fn probe(size: usize, read: impl Fn(&mut [u8], usize) -> io::Result<()>) -> Result<Info> {
    for (version, at) in [
        ("1.2", Some(4096)),
        ("1.1", Some(0)),
        ("1.0", (size & !4095).checked_sub(8192)),
        ("0.90", (size & !65535).checked_sub(65536)),
    ] {
        let Some(at) = at else { continue };
        if size.saturating_sub(at) < 4096 {
            continue;
        }
        let mut b = [0; 4096];
        read(&mut b, at)?;
        if version == "0.90" && be(&b, 0) == MAGIC {
            // 0.90 persisted native-endian words and swapped event halves.
            for word in b.chunks_exact_mut(4) {
                word.reverse()
            }
            b[156..164].rotate_left(4);
        }
        if le(&b, 0) == MAGIC {
            if let Some(info) = parse(&b, at, version, size) {
                return Ok(info);
            }
        }
    }
    Err("未找到可校验的 MD 成员，或存在重排、备用盘和不支持的特性".into())
}
#[cfg(unix)]
pub fn describe(disk: &Disk, base: u64, length: u64) -> Result<serde_json::Value> {
    if let Disk::Array(a) = disk {
        if !a.metadata.is_empty() {
            let missing: Vec<_> = a
                .members
                .iter()
                .enumerate()
                .filter_map(|(i, m)| m.is_none().then_some(i))
                .collect();
            return Ok(serde_json::json!({"members":a.metadata,"size":a.size,"missing":missing}));
        }
    }
    if base.checked_add(length).is_none() {
        return Err("MD 成员范围溢出".into());
    }
    let info = probe(usize::try_from(length)?, |b, p| {
        disk.read_exact_at(b, base + p as u64)
    })?;
    Ok(serde_json::to_value(info)?)
}
pub(super) fn assemble(members: Vec<Option<Member>>, opts: &Options) -> Result<Raid> {
    let mut disks = members
        .into_iter()
        .flatten()
        .map(|m| inspect(&m).map(|v| (v, m)))
        .collect::<Result<Vec<_>>>()?;
    let first = disks.first().ok_or("缺少 MD 成员")?.0.clone();
    let layout = match (first.level.as_str(), first.layout) {
        ("5" | "6", 0) => "left-asymmetric",
        ("5" | "6", 1) => "right-asymmetric",
        ("5" | "6", 2) => "left-symmetric",
        ("5" | "6", 3) => "right-symmetric",
        ("10", 258) | ("linear" | "1", 0) | ("0", 0..=2) => "",
        _ => return Err("暂不支持此 MD 校验或副本布局".into()),
    };
    let mut slots: Vec<Option<Member>> = (0..first.disks).map(|_| None).collect();
    let mut offsets = vec![0; first.disks];
    let mut lengths = vec![0; first.disks];
    let mut metadata = vec![];
    let degraded = disks.len() < first.disks;
    for (v, m) in disks.drain(..) {
        if v.uuid != first.uuid
            || v.disks != first.disks
            || v.level != first.level
            || v.layout != first.layout
            || v.stripe != first.stripe
            || v.events != first.events
            || v.version != first.version
            || slots[v.role].is_some()
            || v.level != "linear" && v.length != first.length
            || degraded && !v.clean && matches!(v.level.as_str(), "5" | "6")
        {
            return Err("MD 角色、代次或成员布局不一致，或降级阵列未同步".into());
        }
        slots[v.role] = Some(m);
        offsets[v.role] = v.data_offset;
        lengths[v.role] = v.length;
        metadata.push(v)
    }
    let mut a = Raid::assemble(
        slots,
        &Options {
            raid: first.level.clone(),
            device: opts.device,
            layout: layout.into(),
            stripe: first.stripe,
            ..Options::default()
        },
    )?;
    let width = match first.level.as_str() {
        "1" => 1,
        "5" => first.disks - 1,
        "6" => first.disks - 2,
        "10" => first.disks / 2,
        _ => first.disks,
    };
    a.size = match first.level.as_str() {
        "linear" => lengths.iter().sum(),
        "1" => first.length,
        _ => (first.length / a.unit * a.unit)
            .checked_mul(width)
            .ok_or("MD 容量溢出")?,
    };
    if a.size == 0 || a.size > i64::MAX as usize {
        return Err("MD 容量异常".into());
    }
    a.offsets = offsets;
    a.lengths = lengths;
    a.metadata = metadata;
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    fn temp_file(name: &str, data: &[u8]) -> (std::path::PathBuf, File) {
        let path = std::env::temp_dir().join(format!(
            "jiyi-mdadm-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            name
        ));
        fs::write(&path, data).unwrap();
        let file = File::open(&path).unwrap();
        (path, file)
    }
    fn member(path: &std::path::Path, data: &[u8]) -> Member {
        let file = File::open(path).unwrap();
        Member::block(file, path, data.len(), 512).unwrap()
    }
    fn sb(version: &str, at: usize, size: usize, dev: usize, disks: usize, role: usize) -> Vec<u8> {
        let max = disks;
        let mut b = [0u8; 4096];
        b[..4].copy_from_slice(&(MAGIC as u32).to_le_bytes());
        b[4..8].copy_from_slice(&1u32.to_le_bytes());
        let uuid = [0x44u8; 16];
        b[16..32].copy_from_slice(&uuid);
        b[72..76].copy_from_slice(&5i32.to_le_bytes());
        b[76..80].copy_from_slice(&2u32.to_le_bytes()); // left-symmetric
        b[80..88].copy_from_slice(&512u64.to_le_bytes()); // length sectors
        b[88..92].copy_from_slice(&128u32.to_le_bytes()); // stripe sectors -> 64KiB
        b[92..96].copy_from_slice(&(disks as u32).to_le_bytes());
        b[128..136].copy_from_slice(&128u64.to_le_bytes()); // data offset sectors
        b[136..144].copy_from_slice(&600u64.to_le_bytes()); // available sectors
        b[144..152].copy_from_slice(&((at / 512) as u64).to_le_bytes());
        b[160..164].copy_from_slice(&(dev as u32).to_le_bytes());
        b[200..208].copy_from_slice(&7u64.to_le_bytes());
        b[208..216].copy_from_slice(&u64::MAX.to_le_bytes());
        b[220..224].copy_from_slice(&(max as u32).to_le_bytes());
        for i in 0..max {
            let r = if i == dev { role as u16 } else { i as u16 };
            b[256 + 2 * i..258 + 2 * i].copy_from_slice(&r.to_le_bytes());
        }
        let sum = checksum(&b[..256 + 2 * max], 216);
        b[216..220].copy_from_slice(&sum.to_le_bytes());
        let _ = size;
        let mut out = vec![0u8; 4096];
        out.copy_from_slice(&b);
        let _ = version;
        out
    }
    fn file_image(sb_bytes: &[u8], at: usize, size: usize) -> Vec<u8> {
        let mut img = vec![0u8; size];
        img[at..at + 4096].copy_from_slice(sb_bytes);
        img
    }

    #[test]
    fn inspects_modern_superblock_versions_and_offsets() {
        let size = 512 * 1024;
        for version in ["1.2", "1.1", "1.0"] {
            let at = match version {
                "1.2" => 4096,
                "1.1" => 0,
                _ => (size & !4095) - 8192,
            };
            let image = file_image(&sb(version, at, size, 0, 4, 1), at, size);
            let (path, _) = temp_file(version, &image);
            let m = member(&path, &image);
            let info = inspect(&m).unwrap();
            assert_eq!(info.version, version);
            assert_eq!(info.level, "5");
            assert_eq!(info.role, 1);
            assert_eq!(info.disks, 4);
            assert_eq!(info.stripe, 65536);
            assert_eq!(info.data_offset, 65536);
            assert_eq!(info.length, 512 * 512);
            assert_eq!(info.layout, 2);
            assert_eq!(info.events, 7);
            assert!(info.clean);
            assert_eq!(info.uuid, [0x44; 16]);
            let _ = fs::remove_file(path);
        }
        // CRC 错误或超界长度被拒绝。
        let mut bad = sb("1.2", 4096, size, 0, 4, 0);
        bad[216] ^= 1;
        let image = file_image(&bad, 4096, size);
        let (path, _) = temp_file("badcrc", &image);
        let m = member(&path, &image);
        assert!(inspect(&m).is_err());
        let _ = fs::remove_file(path);
        let mut bad = sb("1.2", 4096, size, 0, 4, 0);
        bad[136..144].copy_from_slice(&10u64.to_le_bytes());
        let sum = checksum(&bad[..256 + 8], 216);
        bad[216..220].copy_from_slice(&sum.to_le_bytes());
        let image = file_image(&bad, 4096, size);
        let (path, _) = temp_file("small", &image);
        let m = member(&path, &image);
        assert!(inspect(&m).is_err());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn assembles_raid5_and_reads_with_one_missing_member() {
        let size = 512 * 1024;
        let disks = 4usize;
        let unit = 65536usize;
        let rows = 4usize;
        let data_offset = 65536usize;
        let mut imgs: Vec<Vec<u8>> = (0..disks).map(|_| vec![0u8; size]).collect();
        // 每行数据块：逻辑列 0..3 依次映射到 left-symmetric 数据盘。
        let mut expect = Vec::new();
        for row in 0..rows {
            let p = disks - 1 - row % disks;
            let data_disks: Vec<usize> = (0..disks - 1).map(|col| (p + 1 + col) % disks).collect();
            let mut parity = vec![0u8; unit];
            for (col, &disk) in data_disks.iter().enumerate() {
                let chunk: Vec<u8> = (0..unit)
                    .map(|i| ((row * 97 + col * 31 + i * 13) % 251) as u8)
                    .collect();
                for (a, b) in parity.iter_mut().zip(&chunk) {
                    *a ^= *b
                }
                let at = data_offset + row * unit;
                imgs[disk][at..at + unit].copy_from_slice(&chunk);
                expect.extend_from_slice(&chunk);
            }
            let at = data_offset + row * unit;
            imgs[p][at..at + unit].copy_from_slice(&parity);
        }
        let mut paths = Vec::new();
        for (dev, img) in imgs.iter_mut().enumerate() {
            let meta = sb("1.2", 4096, size, dev, disks, dev);
            let raw = file_image(&meta, 4096, size);
            for (dst, src) in img.iter_mut().zip(&raw) {
                if *src != 0 {
                    *dst = *src;
                }
            }
            let (path, _) = temp_file(&format!("r5-{dev}"), img);
            paths.push(path);
        }
        let members: Vec<Option<Member>> = paths
            .iter()
            .map(|p| Some(member(p, &fs::read(p).unwrap())))
            .collect();
        let opts = Options {
            raid: "md".into(),
            ..Options::default()
        };
        for missing in [None, Some(0), Some(1), Some(2), Some(3)] {
            let mut list = Vec::new();
            for (i, p) in paths.iter().enumerate() {
                if Some(i) == missing {
                    list.push(None)
                } else {
                    list.push(Some(member(p, &fs::read(p).unwrap())));
                }
            }
            let raid = Raid::assemble(list, &opts).unwrap();
            assert_eq!(raid.size, expect.len());
            assert_eq!(raid.metadata.len(), disks - usize::from(missing.is_some()));
            let mut got = vec![0u8; expect.len()];
            raid.read(&mut got, 0).unwrap();
            assert_eq!(got, expect, "missing={missing:?}");
            let mut part = vec![0u8; 70000];
            raid.read(&mut part, 60000).unwrap();
            assert_eq!(
                &part[..],
                &expect[60000..130000],
                "partial missing={missing:?}"
            );
        }
        // 非降级但事件代次不一致。
        let bad_path = paths[0].clone();
        let mut badimg = fs::read(&bad_path).unwrap();
        let mut meta = sb("1.2", 4096, size, 4 - 4, disks, 0);
        meta[200..208].copy_from_slice(&8u64.to_le_bytes());
        let sum = checksum(&meta[..256 + 8], 216);
        meta[216..220].copy_from_slice(&sum.to_le_bytes());
        badimg[4096..8192].copy_from_slice(&meta);
        fs::write(&bad_path, &badimg).unwrap();
        let list: Vec<Option<Member>> = paths
            .iter()
            .map(|p| Some(member(p, &fs::read(p).unwrap())))
            .collect();
        assert!(Raid::assemble(list, &opts).is_err());
        let _ = &members;
        for p in paths {
            let _ = fs::remove_file(p);
        }
    }
}
