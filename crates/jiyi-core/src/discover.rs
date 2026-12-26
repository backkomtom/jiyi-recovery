//! Lost-volume search. Check geometry and an independent on-disk structure
//! before offering a virtual, read-only view. No partition table is generated.
use super::{io, File, FileExt};
#[path = "probe.rs"]
pub mod probe;
use serde::{Deserialize, Serialize};
pub trait Reader {
    fn read_exact_at(&self, buf: &mut [u8], pos: u64) -> io::Result<()>;
}
impl Reader for File {
    fn read_exact_at(&self, buf: &mut [u8], pos: u64) -> io::Result<()> {
        FileExt::read_exact_at(self, buf, pos)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Found {
    pub base: u64,
    pub len: u64,
    pub fs: String,
}
fn word(b: &[u8], i: usize) -> u64 {
    u16::from_le_bytes(b[i..i + 2].try_into().unwrap()) as u64
}
fn long(b: &[u8], i: usize) -> u64 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as u64
}
fn wide(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}

enum Check {
    Mft(u64),
    Fat(u64),
    Group(u64, u64),
    Legacy(u64, u8),
    Catalog(u64),
    Container(u64),
}
fn geometry(b: &[u8]) -> Option<(&'static str, u64, Check)> {
    if b[510..512] == [85, 170] {
        let sector = word(b, 11);
        let per = b[13] as u64;
        if matches!(sector, 512 | 1024 | 2048 | 4096) && per.is_power_of_two() {
            if &b[3..11] == b"NTFS    " && matches!(b[64] as i8,-16..=-9|1..=64) {
                let mft = wide(b, 48).checked_mul(sector * per)?;
                return Some(("NTFS", wide(b, 40).checked_mul(sector)?, Check::Mft(mft)));
            }
            if let Some((bits, sectors)) = legacy(b) {
                return Some((
                    if bits == 12 { "FAT12" } else { "FAT16" },
                    sectors * sector,
                    Check::Legacy(word(b, 14) * sector, b[21]),
                ));
            }
            if &b[82..90] == b"FAT32   "
                && (1..=2).contains(&b[16])
                && word(b, 17) == 0
                && word(b, 22) == 0
            {
                let fat = word(b, 14);
                let data = fat + long(b, 36) * b[16] as u64;
                let sectors = long(b, 32);
                let clusters = sectors.checked_sub(data)? / per;
                let root = long(b, 44);
                if fat > 0
                    && (2..clusters + 2).contains(&root)
                    && (clusters + 2) * 4 <= long(b, 36) * sector
                {
                    return Some((
                        "FAT32",
                        sectors * sector,
                        Check::Fat(fat * sector + root * 4),
                    ));
                }
            }
        }
        if &b[3..11] == b"EXFAT   "
            && (9..=12).contains(&b[108])
            && b[109] <= 25 - b[108]
            && b[110] == 1
        {
            let sector = 1u64 << b[108];
            let fat = long(b, 80);
            let count = long(b, 92);
            let root = long(b, 96);
            if fat >= 24
                && fat + long(b, 84) <= long(b, 88)
                && (count + 2) * 4 <= long(b, 84) * sector
                && (2..count + 2).contains(&root)
                && long(b, 88) + (count << b[109]) <= wide(b, 72)
            {
                return Some((
                    "exFAT",
                    wide(b, 72).checked_mul(sector)?,
                    Check::Fat(fat * sector + root * 4),
                ));
            }
        }
    }
    if &b[32..36] == b"NXSB" {
        let unit = long(b, 36);
        if matches!(unit, 4096 | 8192 | 16384 | 32768 | 65536) && long(b, 24) & 0xffff == 1 {
            return Some((
                "APFS",
                wide(b, 40).checked_mul(unit)?,
                Check::Container(unit),
            ));
        }
    }
    let s = &b[1024..];
    if matches!(&s[..4], b"H+\0\x04" | b"HX\0\x05") {
        let big = |i| u32::from_be_bytes(s[i..i + 4].try_into().unwrap()) as u64;
        let unit = big(40);
        if unit.is_power_of_two() && (512..=1 << 20).contains(&unit) && big(292) > 0 {
            return Some(("HFS+", unit * big(44), Check::Catalog(unit * big(288))));
        }
    }
    if word(s, 56) != 0xef53
        || word(s, 90) != 0
        || long(s, 24) > 2
        || long(s, 96) & 0x10010 != 0
        || long(s, 100) & 0x200 != 0
        || long(s, 228) != 0
    {
        return None;
    }
    let bs = 1024u64 << long(s, 24);
    let first = long(s, 20);
    let stride = if long(s, 76) == 0 { 128 } else { word(s, 88) };
    if first > 1
        || !(128..=bs).contains(&stride)
        || !stride.is_power_of_two()
        || !(1..=bs * 8).contains(&long(s, 32))
        || !(1..=bs * 8).contains(&long(s, 40))
    {
        return None;
    }
    let mut blocks = long(s, 4);
    if long(s, 96) & 128 != 0 {
        blocks |= long(s, 336) << 32;
    }
    Some((
        probe::ext_kind(s),
        blocks.checked_mul(bs)?,
        Check::Group((first + 1) * bs, bs),
    ))
}
fn check(file: &dyn Reader, size: u64, base: u64, b: &[u8]) -> io::Result<Option<Found>> {
    let Some((fs, len, verify)) = geometry(b) else {
        return Ok(None);
    };
    let at = match verify {
        Check::Container(unit) => {
            if len < unit * 2 || len > size - base {
                return Ok(None);
            }
            let mut block = vec![0; unit as usize];
            file.read_exact_at(&mut block, base)?;
            let map = wide(&block, 160);
            if map == 0 || map >= len / unit || !apfs_checksum(&block) {
                return Ok(None);
            }
            let mut obj = [0; 32];
            file.read_exact_at(&mut obj, base + map * unit)?;
            return Ok(
                (wide(&obj, 8) == map && word(&obj, 24) == 11).then(|| Found {
                    base,
                    len,
                    fs: fs.into(),
                }),
            );
        }
        Check::Catalog(n)
        | Check::Legacy(n, _)
        | Check::Mft(n)
        | Check::Fat(n)
        | Check::Group(n, _) => n,
    };
    if len < 2048 || len > size - base || at < 512 || at > len - 12 {
        return Ok(None);
    }
    let mut data = [0u8; 12];
    file.read_exact_at(&mut data, base + at)?;
    let valid = match verify {
        Check::Container(_) => unreachable!(),
        Check::Catalog(_) => data[8] == 1 && word(&data, 10) != 0,
        Check::Legacy(_, media) => data[0] == media && data[1..3] == [255, 255],
        Check::Mft(_) => &data[..4] == b"FILE" && word(&data, 4) >= 42 && word(&data, 6) >= 2,
        Check::Fat(_) => long(&data, 0) & 0x0fff_ffff >= 2,
        Check::Group(_, bs) => (1..len / bs).contains(&long(&data, 8)),
    };
    Ok(valid.then(|| Found {
        base,
        len,
        fs: fs.into(),
    }))
}
pub fn select(file: &dyn Reader, size: u64, spec: &str) -> io::Result<Found> {
    let parse = |s: &str| {
        s.parse::<u64>()
            .map_err(|_| io::Error::other("请使用卷起点或起点:长度，单位为字节"))
    };
    let (base, end) = if let Some((a, b)) = spec.split_once(':') {
        let start = parse(a)?;
        let end = start
            .checked_add(parse(b)?)
            .filter(|&end| end <= size)
            .ok_or_else(|| io::Error::other("卷长度越界"))?;
        (start, end)
    } else {
        (parse(spec)?, size)
    };
    let mut result = at(file, end, base)?;
    if is_container(&result.fs) && !spec.contains(':') && base != 0 {
        if let Some((_, _, length)) = partitions(file, size)?
            .into_iter()
            .find(|&(_, p, _)| p == base)
        {
            result.len = result.len.min(length)
        }
    }
    Ok(result)
}
fn at(file: &dyn Reader, size: u64, base: u64) -> io::Result<Found> {
    if !base.is_multiple_of(512) || size.saturating_sub(base) < 2048 {
        return Err(io::Error::other("分区起点越界或未对齐"));
    }
    let mut b = [0; 2048];
    file.read_exact_at(&mut b, base)?;
    if let Some(v) = check(file, size, base, &b)? {
        return Ok(v);
    }
    if let Some(v) = special(file, base, size - base, &b) {
        return Ok(v);
    }
    if let Some((_, v)) = backup(file, base, size - base)? {
        return Ok(v);
    }
    let header = boot(file, base, size - base)?;
    if header[..] != b[..512] {
        b[..512].copy_from_slice(&header);
        if let Some(v) = check(file, size, base, &b)? {
            return Ok(v);
        }
    }
    for (_, p, n) in partitions(file, size)? {
        if p == base {
            if let Some((_, v)) = backup(file, base, n)? {
                return Ok(v);
            }
        }
    }
    Err(io::Error::other("分区结构无法确认，请重新查找分区"))
}
pub fn is_container(fs: &str) -> bool {
    matches!(fs, "LVM2_member" | "LUKS1" | "LUKS2" | "BitLocker")
}
fn special(file: &dyn Reader, base: u64, len: u64, _b: &[u8]) -> Option<Found> {
    if crate::bitlocker::detect(_b) {
        return Some(Found {
            base,
            len,
            fs: "BitLocker".into(),
        });
    }
    if let Some(v) = crate::luks::detect(_b) {
        return Some(Found {
            base,
            len,
            fs: format!("LUKS{v}"),
        });
    }
    if let Some(n) = crate::lvm::detect(_b, base, len) {
        return Some(Found {
            base,
            len: n,
            fs: "LVM2_member".into(),
        });
    }
    // Leave known primary BPBs and Apple volumes on their usual path.
    if geometry(_b).is_some_and(|(_, _, kind)| !matches!(kind, Check::Group(..))) {
        return None;
    }
    if let Some((_, len)) = probe::btrfs(file, base, len) {
        return Some(Found {
            base,
            len,
            fs: "Btrfs".into(),
        });
    }
    if let Some((_, len)) = probe::f2fs(file, base, len) {
        return Some(Found {
            base,
            len,
            fs: "F2FS".into(),
        });
    }
    if let Some((_, h)) = probe::ext_copies(file, base, len).next() {
        let blocks = long(&h, 4)
            | if long(&h, 96) & 128 != 0 {
                long(&h, 336) << 32
            } else {
                0
            };
        return Some(Found {
            base,
            len: blocks * (1024 << long(&h, 24)),
            fs: probe::ext_kind(&h).into(),
        });
    }
    if let Some(x) = probe::xfs_at(file, base, len) {
        return Some(Found {
            base,
            len: x.len,
            fs: "XFS".into(),
        });
    }
    None
}
pub fn search(
    file: &dyn Reader,
    size: u64,
    start: u64,
    end: u64,
    mut step: impl FnMut(u64) -> bool,
) -> io::Result<Vec<Found>> {
    if start >= end || end > size || size > i64::MAX as u64 {
        return Err(io::Error::other("分区查找范围无效"));
    }
    const BLOCK: usize = 4 << 20;
    let mut buf = vec![0; BLOCK + 1536];
    let mut base = start.next_multiple_of(512);
    let mut items = Vec::new();
    let partitions = partitions(file, size)?;
    for &(_, p, n) in &partitions {
        if p >= start && p + n <= end {
            if let Some((_, v)) = backup(file, p, n)? {
                items.push(v)
            }
        }
    }
    while base + 512 <= end {
        if !step(base) {
            return Err(io::Error::other("分区查找已停止"));
        }
        let n = (buf.len() as u64).min(end - base) as usize;
        file.read_exact_at(&mut buf[..n], base)?;
        for i in (0..n.min(BLOCK)).step_by(512) {
            if i + 512 > n {
                break;
            }
            let p = base + i as u64;
            let b = &buf[i..n.min(i + 2048)];
            if items.len() > 1024 {
                return Err(io::Error::other("分区候选过多，请缩小范围"));
            }
            if crate::bitlocker::detect(b) {
                items.push(Found {
                    base: p,
                    len: partitions
                        .iter()
                        .find(|(_, at, _)| *at == p)
                        .map_or(end - p, |v| v.2.min(end - p)),
                    fs: "BitLocker".into(),
                });
                continue;
            }
            if let Some(v) = crate::luks::detect(b) {
                items.push(Found {
                    base: p,
                    len: partitions
                        .iter()
                        .find(|(_, at, _)| *at == p)
                        .map_or(end - p, |v| v.2.min(end - p)),
                    fs: format!("LUKS{v}"),
                });
                continue;
            }
            if &b[..8] == b"LABELONE" && wide(b, 8) < 4 {
                if let Some(base) = p.checked_sub(wide(b, 8) * 512).filter(|&a| a >= start) {
                    if let Ok(h) = probe::bytes(file, base, 2048) {
                        if let Some(len) = crate::lvm::detect(&h, base, end - base) {
                            items.push(Found {
                                base,
                                len,
                                fs: "LVM2_member".into(),
                            })
                        }
                    }
                }
                continue;
            }
            if word(b, 56) == 0xef53 && word(b, 90) > 0 && long(b, 24) <= 2 && long(b, 32) <= 32768
            {
                let bs = 1024 << long(b, 24);
                let inode = if long(b, 76) == 0 { 128 } else { word(b, 88) };
                if long(b, 76) > 1
                    || long(b, 20) != u64::from(bs == 1024)
                    || !(1..=8 * bs).contains(&long(b, 32))
                    || !(1..=8 * bs).contains(&long(b, 40))
                    || !(128..=bs).contains(&inode)
                    || !inode.is_power_of_two()
                {
                    continue;
                }
                let shift = (word(b, 90) * long(b, 32) + long(b, 20)) * bs;
                if let Some(base) = p.checked_sub(shift).filter(|&a| a >= start) {
                    if let Some((_, h)) = probe::ext_copies(file, base, end - base).next() {
                        let blocks = long(&h, 4)
                            | if long(&h, 96) & 128 != 0 {
                                long(&h, 336) << 32
                            } else {
                                0
                            };
                        items.push(Found {
                            base,
                            len: blocks * (1024 << long(&h, 24)),
                            fs: probe::ext_kind(&h).into(),
                        })
                    }
                }
            }
            if &b[64..72] == b"\x5f\x42\x48\x52\x66\x53\x5f\x4d"
                && probe::BTRFS_COPIES.contains(&wide(b, 48))
            {
                if let Some(base) = p.checked_sub(wide(b, 48)).filter(|&a| a >= start) {
                    if let Some((_, len)) = probe::btrfs(file, base, end - base) {
                        items.push(Found {
                            base,
                            len,
                            fs: "Btrfs".into(),
                        })
                    }
                }
                continue;
            }
            if long(b, 0) == 0xf2f52010 {
                for shift in [5120, 1024] {
                    if let Some(base) = p.checked_sub(shift).filter(|&a| a >= start) {
                        if let Some((_, len)) = probe::f2fs(file, base, end - base) {
                            items.push(Found {
                                base,
                                len,
                                fs: "F2FS".into(),
                            });
                            break;
                        }
                    }
                }
                continue;
            }
            if &b[..4] == b"XFSB" {
                if let Some(x) = probe::xfs(file, p, end)
                    .filter(|x| x.base >= start && !items.iter().any(|v| v.base == x.base))
                {
                    items.push(Found {
                        base: x.base,
                        len: x.len,
                        fs: "XFS".into(),
                    })
                }
                continue;
            }
            if b[510..512] == [85, 170] {
                if let Some(back) = backup_origin(b, p) {
                    if back >= start && !items.iter().any(|v| v.base == back) {
                        let mut boot = [0; 2048];
                        boot[..512].copy_from_slice(&b[..512]);
                        if let Some(mut v) = check(file, end, back, &boot)? {
                            if v.fs == "NTFS" {
                                v.len = p - back + word(b, 11);
                            }
                            if back + v.len <= end {
                                items.push(v);
                                continue;
                            }
                        }
                    } else if items.iter().any(|v| v.base == back) {
                        continue;
                    }
                }
            }
            if b.len() < 2048
                || (b[510..512] != [85, 170]
                    && b[1080..1082] != [0x53, 0xef]
                    && !matches!(&b[1024..1026], b"H+" | b"HX")
                    && &b[32..36] != b"NXSB")
            {
                continue;
            }
            if let Some(v) = check(file, end, p, b)? {
                items.push(v)
            }
            if items.len() > 1024 {
                return Err(io::Error::other("分区候选过多，请缩小范围"));
            }
        }
        if items.len() > 1024 {
            return Err(io::Error::other("分区候选过多，请缩小范围"));
        }
        base += BLOCK as u64;
    }
    items.sort_by_key(|v| v.base);
    items.dedup_by_key(|v| v.base);
    Ok(items)
}

// Legacy FAT variants are distinguished by cluster count, not a text label.
pub fn legacy(b: &[u8]) -> Option<(usize, u64)> {
    let sector = word(b, 11);
    let per = b[13] as u64;
    let fat = word(b, 22);
    let copies = b[16] as u64;
    let root = word(b, 17) * 32;
    if b[510..512] != [85, 170]
        || !matches!(sector, 512 | 1024 | 2048 | 4096)
        || !per.is_power_of_two()
        || !(1..=2).contains(&copies)
        || word(b, 14) == 0
        || fat == 0
        || root == 0
        || b[21] < 0xf0
    {
        return None;
    }
    let total = match word(b, 19) {
        0 => long(b, 32),
        v => v,
    };
    let count = total.checked_sub(word(b, 14) + fat * copies + root.div_ceil(sector))? / per;
    let bits = match count {
        1..=4084 => 12,
        4085..=65524 => 16,
        _ => return None,
    };
    ((count + 2) * bits <= sector * fat * 8).then_some((bits as usize, total))
}

pub fn apfs_checksum(b: &[u8]) -> bool {
    const MOD: u64 = 0xffffffff;
    let (mut a, mut c) = (0, 0);
    for w in b[8..].chunks_exact(4) {
        a = (a + long(w, 0)) % MOD;
        c = (c + a) % MOD;
    }
    let lo = MOD - (a + c) % MOD;
    let hi = MOD - (a + lo) % MOD;
    wide(b, 0) == (lo | hi << 32)
}
fn backup_origin(b: &[u8], p: u64) -> Option<u64> {
    let shift = match &b[3..11] {
        b"EXFAT   " if (9..=12).contains(&b[108]) => 12 << b[108],
        b"NTFS    " if wide(b, 40) > 0 => wide(b, 40).checked_mul(word(b, 11))?,
        _ if &b[82..90] == b"FAT32   " && (1..word(b, 14)).contains(&word(b, 50)) => {
            word(b, 50) * word(b, 11)
        }
        _ => return None,
    };
    if shift < 512 {
        return None;
    }
    p.checked_sub(shift)
}
pub fn backup(file: &dyn Reader, base: u64, len: u64) -> io::Result<Option<([u8; 512], Found)>> {
    let mut b = [0; 2048];
    for sector in [512, 1024, 2048, 4096] {
        if len < sector * 2 {
            continue;
        }
        let mut primary = [0; 512];
        file.read_exact_at(&mut primary, base)?;
        for offset in [
            6 * sector,
            12 * sector,
            len - sector,
            word(&primary, 50) * sector,
        ] {
            if offset == 0 || offset + 512 > len {
                continue;
            }
            file.read_exact_at(&mut b[..512], base + offset)?;
            if b[510..512] != [85, 170] || backup_origin(&b, base + offset) != Some(base) {
                continue;
            }
            if let Some(mut v) = check(file, base + len, base, &b)? {
                if v.fs == "NTFS" {
                    if offset + word(&b, 11) != len {
                        continue;
                    }
                    v.len = len;
                }
                return Ok(Some((b[..512].try_into().unwrap(), v)));
            }
        }
    }
    Ok(None)
}

// A partially preserved VFAT header must agree with both reserved FAT
// entries, the fixed root area and one unambiguous cluster count.
fn legacy_bpb(file: &dyn Reader, base: u64, len: u64, b: &[u8]) -> Option<[u8; 512]> {
    let bits = match &b[54..62] {
        b"FAT12   " => 12,
        b"FAT16   " => 16,
        _ => return None,
    };
    let start = word(b, 14);
    let n = word(b, 22);
    if start == 0 || n == 0 || word(b, 17) == 0 || b[16] != 2 || b[21] < 0xf0 {
        return None;
    }
    let mut choice = None;
    for sector in [512, 1024, 2048, 4096] {
        if !len.is_multiple_of(sector)
            || len / sector > u32::MAX as u64
            || start + 2 * n >= len / sector
        {
            continue;
        }
        let first = probe::bytes(file, base + start * sector, 512).ok()?;
        if first[0] != b[21]
            || first[1..3] != [255; 2]
            || probe::bytes(file, base + (start + n) * sector, 512).ok()? != first
        {
            continue;
        }
        for per in [1u8, 2, 4, 8, 16, 32, 64, 128] {
            let mut h: [u8; 512] = b[..512].try_into().ok()?;
            h[11..13].copy_from_slice(&(sector as u16).to_le_bytes());
            h[13] = per;
            h[19..21].fill(0);
            h[32..36].copy_from_slice(&((len / sector) as u32).to_le_bytes());
            h[510..].copy_from_slice(&[85, 170]);
            if legacy(&h) != Some((bits, len / sector)) {
                continue;
            }
            let count =
                (len / sector - start - 2 * n - (word(b, 17) * 32).div_ceil(sector)) / per as u64;
            if ((count + 2) * bits as u64).div_ceil(sector * 8) != n {
                continue;
            }
            if choice.is_some() {
                return None;
            }
            choice = Some(h)
        }
    }
    choice
}
// Two independent FAT copies and a valid FSInfo sector constrain the unknown
// cluster size. Reject ambiguous solutions, including padded FAT geometries.
fn fat32_bpb(file: &dyn Reader, base: u64, len: u64, b: &[u8]) -> Option<[u8; 512]> {
    let mut answer = None;
    for sector in [512u64, 1024, 2048, 4096] {
        if len < sector * 64 || !len.is_multiple_of(sector) || len / sector > u32::MAX as u64 {
            continue;
        }
        let info = probe::bytes(file, base.checked_add(sector)?, 512).ok()?;
        if &info[..4] != b"RRaA" || &info[484..488] != b"rrAa" || info[510..] != [85, 170] {
            continue;
        }
        let total = len / sector;
        let mut reserved = vec![word(b, 14), 32];
        reserved.sort_unstable();
        reserved.dedup();
        for start in reserved.into_iter().filter(|&v| v >= 2 && v < total) {
            let ft = probe::bytes(file, base + start * sector, 512).ok()?;
            if long(&ft, 0) & 0x0fff_fff8 != 0x0fff_fff8
                || long(&ft, 4) & 0x03ff_ffff != 0x03ff_ffff
                || long(&ft, 8) & 0x0fff_ffff < 2
            {
                continue;
            }
            for per in [1u64, 2, 4, 8, 16, 32, 64, 128] {
                let estimate = ((total - start + 2 * per) * 4).div_ceil(sector * per + 8);
                let mut sizes = vec![
                    long(b, 36),
                    estimate,
                    estimate + 1,
                    estimate.next_multiple_of(8),
                ];
                sizes.sort_unstable();
                sizes.dedup();
                for n in sizes {
                    if n == 0 || start + 2 * n >= total {
                        continue;
                    }
                    let clusters = (total - start - 2 * n) / per;
                    if !(65525..0x0fff_fff5).contains(&clusters)
                        || n * sector < (clusters + 2) * 4
                        || n * sector > (clusters + 2) * 4 + sector * 16
                    {
                        continue;
                    }
                    if probe::bytes(file, base + (start + n) * sector, 512).ok()? != ft {
                        continue;
                    }
                    let mut v = [0; 512];
                    v[11..13].copy_from_slice(&(sector as u16).to_le_bytes());
                    v[13] = per as u8;
                    v[14..16].copy_from_slice(&(start as u16).to_le_bytes());
                    v[16] = 2;
                    v[32..36].copy_from_slice(&(total as u32).to_le_bytes());
                    v[36..40].copy_from_slice(&(n as u32).to_le_bytes());
                    v[44] = 2;
                    v[82..90].copy_from_slice(b"FAT32   ");
                    v[510..].copy_from_slice(&[85, 170]);
                    if answer.is_some() {
                        return None;
                    }
                    answer = Some(v);
                }
            }
        }
    }
    answer
}
pub fn boot(file: &dyn Reader, base: u64, len: u64) -> io::Result<[u8; 512]> {
    let mut b = [0; 2048];
    if len < 2048 || base.checked_add(len).is_none() {
        return Err(io::Error::other("卷过小或偏移溢出"));
    }
    file.read_exact_at(&mut b, base)?;
    if geometry(&b).is_none()
        || (matches!(&b[3..11], b"NTFS    " | b"EXFAT   ")
            || &b[82..90] == b"FAT32   "
            || legacy(&b).is_some())
            && check(file, base + len, base, &b)?.is_none()
    {
        if let Some((b, _)) = backup(file, base, len)? {
            return Ok(b);
        }
        if let Some(v) = fat32_bpb(file, base, len, &b).or_else(|| legacy_bpb(file, base, len, &b))
        {
            return Ok(v);
        }
        if let Some(v) = probe::ntfs_boot(file, base, len, &b) {
            return Ok(v);
        }
    }
    Ok(b[..512].try_into().unwrap())
}

type Partition = (usize, u64, u64);
fn gpt(file: &dyn Reader, size: u64, sector: u64, back: bool) -> io::Result<Vec<Partition>> {
    let tail = size / sector - 1;
    let (this, other) = if back { (tail, 1) } else { (1, tail) };
    let mut h = vec![0; sector as usize];
    file.read_exact_at(&mut h, this * sector)?;
    let n = long(&h, 12) as usize;
    let crc = long(&h, 16);
    h[16..20].fill(0);
    if &h[..8] != b"EFI PART"
        || !(92..=h.len()).contains(&n)
        || crc32fast::hash(&h[..n]) as u64 != crc
        || wide(&h, 24) != this
        || wide(&h, 32) != other
    {
        return Ok(vec![]);
    }
    let (lba, first, last) = (wide(&h, 72), wide(&h, 40), wide(&h, 48));
    let (count, stride) = (long(&h, 80), long(&h, 84));
    if !(128..=4096).contains(&stride)
        || !stride.is_multiple_of(8)
        || !(1..=4096).contains(&count)
        || count * stride > 4 << 20
        || first < 2
        || first > last
        || last >= tail
        || lba < 2
        || lba >= tail
    {
        return Ok(vec![]);
    }
    let end = lba + (count * stride).div_ceil(sector);
    if (back && (lba <= last || end > tail)) || (!back && end > first) {
        return Ok(vec![]);
    }
    let mut table = vec![0; (count * stride) as usize];
    file.read_exact_at(&mut table, lba * sector)?;
    if crc32fast::hash(&table) as u64 != long(&h, 88) {
        return Ok(vec![]);
    }
    Ok(table
        .chunks_exact(stride as usize)
        .enumerate()
        .filter_map(|(i, row)| {
            let (a, b) = (wide(row, 32), wide(row, 40));
            (row[..16] != [0; 16] && first <= a && a <= b && b <= last)
                .then(|| (i + 1, a * sector, (b - a + 1) * sector))
        })
        .collect())
}
fn partitions(file: &dyn Reader, size: u64) -> io::Result<Vec<Partition>> {
    if size < 512 {
        return Ok(vec![]);
    }
    for sector in [512, 4096] {
        if size < sector * 4 || !size.is_multiple_of(sector) {
            continue;
        }
        for back in [false, true] {
            if let Ok(entries) = gpt(file, size, sector, back) {
                if !entries.is_empty() {
                    return Ok(entries);
                }
            }
        }
    }
    let mut mbr = [0; 512];
    file.read_exact_at(&mut mbr, 0)?;
    let mut items = vec![];
    if mbr[510..] == [85, 170] {
        for sector in [512, 4096] {
            for (i, row) in mbr[446..510].chunks_exact(16).enumerate() {
                let a = long(row, 8) * sector;
                let n = long(row, 12) * sector;
                if !matches!(row[4], 0 | 5 | 15 | 0x85 | 0xee)
                    && a > 0
                    && n >= 2048
                    && a + n <= size
                {
                    items.push((i + 1, a, n))
                }
            }
        }
    }
    Ok(items)
}

pub fn volumes(file: &dyn Reader, size: u64) -> io::Result<Vec<(usize, Found)>> {
    if size < 2048 {
        return Ok(vec![]);
    }
    let mut result: Vec<(usize, Found)> = vec![];
    for (part, base, len) in std::iter::once((0, 0, size)).chain(partitions(file, size)?) {
        if len < 2048
            || result
                .iter()
                .any(|(_, v)| v.base < base + len && base < v.base + v.len)
        {
            continue;
        }
        let mut b = [0; 2048];
        file.read_exact_at(&mut b, base)?;
        if let Some(v) = special(file, base, len, &b) {
            result.push((part, v));
            continue;
        }
        let boot = boot(file, base, len)?;
        b[..512].copy_from_slice(&boot);
        if let Some((fs, n, _)) = geometry(&b) {
            if n <= len && n >= 2048 {
                result.push((
                    part,
                    Found {
                        base,
                        len,
                        fs: fs.into(),
                    },
                ))
            }
        }
    }
    result.sort_by_key(|(_, v)| v.base);
    Ok(result)
}
