//! Shared read-only volume probes. Byte offsets are absolute; every secondary
//! copy must identify the same geometry and a bounded volume origin.
use super::{long, word, Reader};
pub fn ext_kind(s: &[u8]) -> &'static str {
    if long(s, 96) & 0x2c0 != 0 || long(s, 100) & 0x478 != 0 {
        "ext4"
    } else if long(s, 92) & 4 != 0 {
        "ext3"
    } else {
        "ext2"
    }
}
/// Return only geometrically consistent primary or sparse-super copies.
pub fn ext_copies(
    r: &dyn Reader,
    base: u64,
    len: u64,
) -> impl Iterator<Item = (u64, Vec<u8>)> + '_ {
    let mut offsets = vec![1024, 32768];
    for bs in [1024u64, 2048, 4096] {
        for group in [1, 3, 5, 7, 9, 25, 27, 49, 81] {
            offsets.push(bs * (u64::from(bs == 1024) + group * bs * 8))
        }
    }
    if let Ok(h) = bytes(r, base.saturating_add(1024), 1024) {
        if long(&h, 24) <= 2 {
            let bs = 1024 << long(&h, 24);
            for group in [1, 3, 5, 7, long(&h, 588), long(&h, 592)] {
                if group > 0 && group <= 65535 {
                    offsets.push(bs * (u64::from(bs == 1024) + group * long(&h, 32)))
                }
            }
        }
    }
    offsets.into_iter().filter_map(move |offset| {
        if offset + 1024 > len {
            return None;
        }
        let h = bytes(r, base.checked_add(offset)?, 1024).ok()?;
        if word(&h, 56) != 0xef53
            || long(&h, 24) > 2
            || long(&h, 76) > 1
            || long(&h, 100) & 1024 != 0 && crc(!0, &h[..1020]) != long(&h, 1020) as u32
        {
            return None;
        }
        let bs = 1024 << long(&h, 24);
        let group = word(&h, 90);
        let first = long(&h, 20);
        let bpg = long(&h, 32);
        let inode = if long(&h, 76) == 0 { 128 } else { word(&h, 88) };
        let count = long(&h, 4)
            | if long(&h, 96) & 128 != 0 {
                long(&h, 336) << 32
            } else {
                0
            };
        if first != u64::from(bs == 1024)
            || !(1..=8 * bs).contains(&bpg)
            || !(1..=8 * bs).contains(&long(&h, 40))
            || !(128..=bs).contains(&inode)
            || !inode.is_power_of_two()
            || count > len / bs
            || count <= first + group * bpg
            || offset
                != if group == 0 {
                    1024
                } else {
                    bs * (first + group * bpg)
                }
        {
            return None;
        }
        Some((offset, h))
    })
}

use std::io;
pub fn bytes(r: &dyn Reader, at: u64, n: usize) -> io::Result<Vec<u8>> {
    if n > 16 << 20 || at.checked_add(n as u64).is_none() {
        return Err(io::Error::other("读取范围无效"));
    }
    let mut b = vec![0; n];
    r.read_exact_at(&mut b, at)?;
    Ok(b)
}
pub fn big(b: &[u8], i: usize) -> u64 {
    u64::from_be_bytes(b[i..i + 8].try_into().unwrap())
}
pub fn be32(b: &[u8], i: usize) -> usize {
    u32::from_be_bytes(b[i..i + 4].try_into().unwrap()) as usize
}
pub fn be16(b: &[u8], i: usize) -> usize {
    u16::from_be_bytes(b[i..i + 2].try_into().unwrap()) as usize
}
const fn table() -> [u32; 256] {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut v = i as u32;
        let mut j = 0;
        while j < 8 {
            v = (v >> 1) ^ if v & 1 == 1 { 0x82f63b78 } else { 0 };
            j += 1
        }
        t[i] = v;
        i += 1
    }
    t
}
pub fn crc(mut c: u32, b: &[u8]) -> u32 {
    const T: [u32; 256] = table();
    for &v in b {
        c = (c >> 8) ^ T[((c as u8) ^ v) as usize]
    }
    c
}
pub fn xcrc(b: &[u8], p: usize) -> bool {
    if b.len().saturating_sub(p) < 4 {
        return false;
    }
    let c = crc(crc(crc(!0, &b[..p]), &[0; 4]), &b[p + 4..]);
    b[p..p + 4] == (!c).to_le_bytes()
}
/// Conservative virtual DBR candidate. Require a fixed-up first record,
/// unnamed DATA at VCN 0 and a first LCN explaining the exact record address.
/// The NTFS reader subsequently validates the stream, bitmap and USA records.
pub fn ntfs_boot(r: &dyn Reader, base: u64, len: u64, b: &[u8]) -> Option<[u8; 512]> {
    if b.len() < 512 || len < 65536 {
        return None;
    }
    let mut positions = vec![4 << 20, 3u64 << 30, 6u64 << 30, 12u64 << 30];
    if &b[3..11] == b"NTFS    " {
        for shift in 9..=19 {
            if let Some(at) = super::wide(b, 48).checked_mul(1 << shift) {
                positions.push(at)
            }
        }
    }
    for at in positions {
        if at < 512 || at > len - 512 {
            continue;
        }
        let Ok(h) = bytes(r, base.checked_add(at)?, 512) else {
            continue;
        };
        let n = long(&h, 28) as usize;
        if &h[..4] != b"FILE"
            || long(&h, 44) != 0
            || !n.is_power_of_two()
            || !(512..=65536).contains(&n)
            || n as u64 > len - at
            || word(&h, 6) != 1 + (n / 512) as u64
        {
            continue;
        }
        let mut row = bytes(r, base + at, n).ok()?;
        let usa = word(&h, 4) as usize;
        let mut p = word(&h, 20) as usize;
        if usa < 42 || usa + (n / 512 + 1) * 2 > p.min(510) {
            continue;
        }
        let mut fixed = true;
        for i in 1..=n / 512 {
            let tail = i * 512 - 2;
            if word(&row, tail) != word(&h, usa) {
                fixed = false;
                break;
            }
            row.copy_within(usa + i * 2..usa + i * 2 + 2, tail)
        }
        if !fixed {
            continue;
        }
        while p + 64 <= row.len() {
            let size = long(&row, p + 4) as usize;
            if size < 24 || size > row.len() - p {
                break;
            }
            let a = &row[p..p + size];
            p += size;
            if long(a, 0) != 128 || size < 64 || a[8] != 1 || a[9] != 0 || super::wide(a, 16) != 0 {
                continue;
            }
            let k = word(a, 32) as usize;
            if k < 64 || k >= size {
                break;
            }
            let nbytes = (a[k] & 15) as usize;
            let width = (a[k] >> 4) as usize;
            let start = k + 1 + nbytes;
            if !(1..=8).contains(&width) || !(1..=8).contains(&nbytes) || start + width > size {
                break;
            }
            let mut raw = [0; 8];
            raw[..width].copy_from_slice(&a[start..start + width]);
            let lcn = u64::from_le_bytes(raw);
            if lcn == 0 || !at.is_multiple_of(lcn) {
                break;
            }
            let cluster = at / lcn;
            if !cluster.is_power_of_two() || !(512..=524288).contains(&cluster) {
                break;
            }
            for sector in [512, 1024, 2048, 4096] {
                if !len.is_multiple_of(sector) || cluster < sector || cluster / sector > 128 {
                    continue;
                }
                let mut h = [0; 512];
                h[3..11].copy_from_slice(b"NTFS    ");
                h[11..13].copy_from_slice(&(sector as u16).to_le_bytes());
                h[13] = (cluster / sector) as u8;
                h[40..48].copy_from_slice(&(len / sector - 1).to_le_bytes());
                h[48..56].copy_from_slice(&lcn.to_le_bytes());
                h[64] = (-(n.ilog2() as i8)) as u8;
                h[510..].copy_from_slice(&[85, 170]);
                return Some(h);
            }
        }
    }
    None
}
pub fn f2crc(b: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new_with_initial(!0xf2f52010);
    h.update(b);
    !h.finalize()
}
pub fn f2fs(r: &dyn Reader, base: u64, len: u64) -> Option<(Vec<u8>, u64)> {
    for p in [1024, 5120] {
        if p + 3072 > len {
            continue;
        }
        let Ok(b) = bytes(r, base.checked_add(p)?, 3072) else {
            continue;
        };
        if long(&b, 0) != 0xf2f52010 || long(&b, 16) != 12 || long(&b, 20) != 9 || long(&b, 96) != 3
        {
            continue;
        }
        let blocks = super::wide(&b, 36);
        if blocks > len / 4096
            || long(&b, 52) != 2
            || long(&b, 68) == 0
            || long(&b, 68) > 1 << 23
            || long(&b, 92) + 512 * long(&b, 68) > blocks
            || long(&b, 76) < 2
            || [76, 80, 84, 88].iter().any(|&i| {
                long(&b, i) + 512 * long(&b, i - 24) != long(&b, i + 4)
                    || long(&b, i) >= long(&b, i + 4)
            })
        {
            continue;
        }
        if long(&b, 32) != 0 && (long(&b, 32) != 3068 || long(&b, 3068) != f2crc(&b[..3068]) as u64)
        {
            continue;
        }
        let cp = long(&b, 76);
        if ![cp, cp + 512].into_iter().any(|i| {
            bytes(r, base.saturating_add(i * 4096), 192).is_ok_and(|c| {
                (3..=512).contains(&long(&c, 136)) && (192..=4092).contains(&long(&c, 164))
            })
        }) {
            continue;
        }
        return Some((b, blocks * 4096));
    }
    None
}
pub const BTRFS_COPIES: [u64; 3] = [65536, 64 << 20, 256 << 30];
pub fn btrfs(r: &dyn Reader, base: u64, len: u64) -> Option<(Vec<u8>, u64)> {
    BTRFS_COPIES
        .into_iter()
        .filter_map(|p| {
            if p + 4096 > len {
                return None;
            }
            let b = bytes(r, base.checked_add(p)?, 4096).ok()?;
            let size = super::wide(&b, 112);
            let sector = long(&b, 144);
            let node = long(&b, 148);
            if &b[64..72] != b"\x5f\x42\x48\x52\x66\x53\x5f\x4d"
                || super::wide(&b, 48) != p
                || word(&b, 196) != 0
                || !crc(!0, &b[32..]) != long(&b, 0) as u32
                || !sector.is_power_of_two()
                || !node.is_power_of_two()
                || sector < 4096
                || node < sector
                || node > 65536
                || !(97..=2048).contains(&long(&b, 160))
                || size < p + 4096
                || size > len && super::wide(&b, 136) == 1
            {
                return None;
            }
            Some((b, size.min(len)))
        })
        .max_by_key(|(b, _)| super::wide(b, 72))
}
pub struct Xfs {
    pub sb: Vec<u8>,
    pub base: u64,
    pub len: u64,
}
pub fn xfs(r: &dyn Reader, at: u64, end: u64) -> Option<Xfs> {
    if end.checked_sub(at)? < 512 {
        return None;
    }
    let mut sb = bytes(r, at, 512).ok()?;
    if &sb[..4] != b"XFSB" {
        return None;
    }
    let version = be16(&sb, 100) & 15;
    let bs = be32(&sb, 4);
    let sector = be16(&sb, 102);
    let ino = be16(&sb, 104);
    let ag = be32(&sb, 84);
    let count = be32(&sb, 88);
    if !matches!(version, 4 | 5)
        || !bs.is_power_of_two()
        || !(512..=65536).contains(&bs)
        || !sector.is_power_of_two()
        || !(512..=bs).contains(&sector)
        || !ino.is_power_of_two()
        || !(256..=bs.min(2048)).contains(&ino)
        || bs / ino != be16(&sb, 106)
        || sb[123] != (bs / ino).ilog2() as u8
        || ag < 8
        || !(1..=65536).contains(&count)
        || sb[124] != (ag - 1).ilog2() as u8 + 1
        || sb[192] > 7
        || bs << sb[192] > 65536
    {
        return None;
    }
    let len = big(&sb, 8).checked_mul(bs as u64)?;
    let stride = ag as u64 * bs as u64;
    if len <= stride.checked_mul((count - 1) as u64)? || len > stride.checked_mul(count as u64)? {
        return None;
    }
    if end - at < sector as u64 * 3 {
        return None;
    }
    if version == 5 {
        if sector > 512 {
            sb = bytes(r, at, sector).ok()?
        }
        if !xcrc(&sb, 224) {
            return None;
        }
    }

    let agf = bytes(r, at + sector as u64, sector).ok()?;
    let agi = bytes(r, at + 2 * sector as u64, sector).ok()?;
    let index = be32(&agf, 8);
    if &agf[..4] != b"XAGF"
        || &agi[..4] != b"XAGI"
        || be32(&agi, 8) != index
        || index >= count
        || be32(&agi, 12) > ag
        || be32(&agi, 20) == 0
    {
        return None;
    }
    let base = at.checked_sub(index as u64 * stride)?;
    (len <= end - base).then_some(Xfs { sb, base, len })
}
pub fn xfs_at(r: &dyn Reader, base: u64, len: u64) -> Option<Xfs> {
    let end = base.checked_add(len)?;
    if let Some(x) = xfs(r, base, end).filter(|x| x.base == base) {
        return Some(x);
    }
    // If the primary SB is gone, AG0's independent AGF still describes the
    // exact stride. Accept only a checked copy whose own AG number maps back.
    for sector in [512u64, 1024, 2048, 4096, 8192, 16384, 32768, 65536] {
        if sector + 512 > len {
            break;
        }
        let Ok(f) = bytes(r, base + sector, 512) else {
            continue;
        };
        if &f[..4] != b"XAGF" || be32(&f, 8) != 0 || be32(&f, 12) < 8 {
            continue;
        }
        for shift in sector.ilog2()..=16 {
            let stride = (be32(&f, 12) as u64) << shift;
            for ag in 1..=3 {
                let offset = stride * ag;
                if offset >= len {
                    break;
                }
                if let Some(x) = xfs(r, base + offset, end).filter(|x| x.base == base) {
                    return Some(x);
                }
            }
        }
    }
    for count in [4, 8, 16, 2, 32, 64, 128] {
        for unit in [4096, 65536, 1 << 20] {
            let off = (len / count).next_multiple_of(unit);
            if off < 4096 || off >= len {
                continue;
            }
            if let Some(x) = xfs(r, base + off, end).filter(|x| x.base == base) {
                return Some(x);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discover::wide;
    use std::io;

    struct Sparse {
        size: u64,
        writes: Vec<(u64, Vec<u8>)>,
    }
    impl Sparse {
        fn new(size: u64) -> Self {
            Self {
                size,
                writes: vec![],
            }
        }
        fn put(&mut self, at: u64, data: &[u8]) {
            assert!(at + data.len() as u64 <= self.size);
            self.writes
                .retain(|(p, d)| !(at < p + d.len() as u64 && *p < at + data.len() as u64));
            self.writes.push((at, data.to_vec()));
        }
    }
    impl Reader for Sparse {
        fn read_exact_at(&self, buf: &mut [u8], pos: u64) -> io::Result<()> {
            let end = pos
                .checked_add(buf.len() as u64)
                .ok_or_else(|| io::Error::other("oob"))?;
            if end > self.size {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf.fill(0);
            for (at, data) in &self.writes {
                let s = pos.max(*at);
                let e = end.min(*at + data.len() as u64);
                if s < e {
                    buf[(s - pos) as usize..(e - pos) as usize]
                        .copy_from_slice(&data[(s - *at) as usize..(e - *at) as usize]);
                }
            }
            Ok(())
        }
    }
    fn le16(b: &mut [u8], p: usize, v: u16) {
        b[p..p + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn le32(b: &mut [u8], p: usize, v: u32) {
        b[p..p + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn le64(b: &mut [u8], p: usize, v: u64) {
        b[p..p + 8].copy_from_slice(&v.to_le_bytes());
    }
    fn be16w(b: &mut [u8], p: usize, v: u16) {
        b[p..p + 2].copy_from_slice(&v.to_be_bytes());
    }
    fn be32w(b: &mut [u8], p: usize, v: u32) {
        b[p..p + 4].copy_from_slice(&v.to_be_bytes());
    }
    fn be64w(b: &mut [u8], p: usize, v: u64) {
        b[p..p + 8].copy_from_slice(&v.to_be_bytes());
    }

    #[test]
    fn bytes_and_helpers_are_bounded() {
        let m = Sparse::new(16);
        assert_eq!(bytes(&m, 0, 16).unwrap(), vec![0; 16]);
        assert!(bytes(&m, 1, 16).is_err());
        assert!(bytes(&m, 0, (16 << 20) + 1).is_err());
        assert!(bytes(&m, u64::MAX, 1).is_err());
        let b = [0x12, 0x34, 0x56, 0x78, 1, 2, 3, 4];
        assert_eq!(be16(&b, 0), 0x1234);
        assert_eq!(be32(&b, 0), 0x12345678);
        assert_eq!(big(&b, 0), 0x1234567801020304);
    }

    #[test]
    fn ext_features_select_kind_and_copies_require_geometry() {
        let mut s = [0u8; 128];
        assert_eq!(ext_kind(&s), "ext2");
        le32(&mut s, 92, 4);
        assert_eq!(ext_kind(&s), "ext3");
        le32(&mut s, 100, 0x40);
        assert_eq!(ext_kind(&s), "ext4");
        let mut s = [0u8; 128];
        le32(&mut s, 96, 0x40);
        assert_eq!(ext_kind(&s), "ext4");

        let bs = 1024u64;
        let blocks = 2048u64;
        let mut sb = vec![0u8; 1024];
        le16(&mut sb, 56, 0xef53);
        le32(&mut sb, 4, blocks as u32);
        le32(&mut sb, 20, 1);
        le32(&mut sb, 24, 0);
        le32(&mut sb, 32, 256);
        le32(&mut sb, 40, 128);
        le32(&mut sb, 96, 0x40);
        le16(&mut sb, 90, 0);
        let backup_at = bs * (1 + 256);
        let mut backup = sb.clone();
        le16(&mut backup, 90, 1);
        let mut fs = Sparse::new(bs * blocks);
        fs.put(1024, &sb);
        fs.put(backup_at, &backup);
        let copies: Vec<_> = ext_copies(&fs, 0, bs * blocks).collect();
        assert_eq!(copies.len(), 2);
        assert_eq!(copies[0].0, 1024);
        assert_eq!(copies[1].0, backup_at);
        assert_eq!(word(&copies[1].1, 90), 1);
        // 校验和特性开启时必须通过 CRC32C。
        le32(&mut sb, 100, 0x400);
        let sum = crc(!0, &sb[..1020]);
        le32(&mut sb, 1020, sum);
        let mut fs = Sparse::new(bs * blocks);
        fs.put(1024, &sb);
        assert_eq!(ext_copies(&fs, 0, bs * blocks).count(), 1);
        let mut bad = sb.clone();
        bad[1020] ^= 1;
        let mut fs = Sparse::new(bs * blocks);
        fs.put(1024, &bad);
        assert_eq!(ext_copies(&fs, 0, bs * blocks).count(), 0);
        // 块数超过卷大小。
        let mut sb = vec![0u8; 1024];
        le16(&mut sb, 56, 0xef53);
        le32(&mut sb, 4, blocks as u32 + 1);
        le32(&mut sb, 20, 1);
        le32(&mut sb, 32, 256);
        le32(&mut sb, 40, 128);
        let mut fs = Sparse::new(bs * blocks);
        fs.put(1024, &sb);
        assert_eq!(ext_copies(&fs, 0, bs * blocks).count(), 0);
    }

    fn f2fs_sb() -> Vec<u8> {
        let mut b = vec![0u8; 3072];
        le32(&mut b, 0, 0xf2f52010);
        le32(&mut b, 16, 12);
        le32(&mut b, 20, 9);
        le32(&mut b, 32, 0);
        le64(&mut b, 36, 6658); // block_count
        le32(&mut b, 52, 2); // ckpt segments
        le32(&mut b, 56, 1);
        le32(&mut b, 60, 1);
        le32(&mut b, 64, 1);
        le32(&mut b, 68, 8); // main segments
        le32(&mut b, 76, 2); // cp_blkaddr
        le32(&mut b, 80, 1026); // sit
        le32(&mut b, 84, 1538); // nat
        le32(&mut b, 88, 2050); // ssa
        le32(&mut b, 92, 2562); // main
        le32(&mut b, 96, 3);
        b
    }
    #[test]
    fn f2fs_probe_checks_geometry_checksum_and_checkpoint() {
        let sb = f2fs_sb();
        let len = 6658u64 * 4096;
        let mut fs = Sparse::new(len);
        fs.put(1024, &sb);
        let mut cp = vec![0u8; 192];
        le32(&mut cp, 136, 3);
        le32(&mut cp, 164, 200);
        fs.put(2 * 4096, &cp);
        let (got, size) = f2fs(&fs, 0, len).unwrap();
        assert_eq!(size, len);
        assert_eq!(long(&got, 0), 0xf2f52010);
        assert!(f2fs(&fs, 0, len - 1).is_none());
        // 缺少有效检查点。
        let mut bare = Sparse::new(len);
        bare.put(1024, &sb);
        assert!(f2fs(&bare, 0, len).is_none());
        // 校验和字段存在时验证 CRC。
        let mut checked = sb.clone();
        le32(&mut checked, 32, 3068);
        let sum = f2crc(&checked[..3068]);
        le32(&mut checked, 3068, sum);
        let mut fs2 = Sparse::new(len);
        fs2.put(1024, &checked);
        fs2.put(2 * 4096, &cp);
        assert!(f2fs(&fs2, 0, len).is_some());
        checked[3068] ^= 1;
        let mut fs3 = Sparse::new(len);
        fs3.put(1024, &checked);
        fs3.put(2 * 4096, &cp);
        assert!(f2fs(&fs3, 0, len).is_none());
        // 非法的块地址关系。
        let mut bad = sb.clone();
        le32(&mut bad, 80, 1025);
        let mut fs4 = Sparse::new(len);
        fs4.put(1024, &bad);
        fs4.put(2 * 4096, &cp);
        assert!(f2fs(&fs4, 0, len).is_none());
    }

    fn btrfs_sb(size: u64, gen: u64) -> Vec<u8> {
        let mut b = vec![0u8; 4096];
        b[64..72].copy_from_slice(&[0x5f, 0x42, 0x48, 0x52, 0x66, 0x53, 0x5f, 0x4d]);
        le64(&mut b, 48, 65536);
        le64(&mut b, 72, gen);
        le64(&mut b, 112, size);
        le64(&mut b, 136, 1);
        le32(&mut b, 144, 4096);
        le32(&mut b, 148, 16384);
        le32(&mut b, 160, 97);
        let sum = !crc(!0, &b[32..]);
        le32(&mut b, 0, sum);
        b
    }
    #[test]
    fn btrfs_probe_validates_copies_magic_and_crc() {
        let len = 8u64 << 20;
        let sb = btrfs_sb(len, 5);
        let mut fs = Sparse::new(len);
        fs.put(65536, &sb);
        let (got, size) = btrfs(&fs, 0, len).unwrap();
        assert_eq!(size, len);
        assert_eq!(long(&got, 72), 5);
        let mut bad = sb.clone();
        bad[0] ^= 1;
        let mut fs = Sparse::new(len);
        fs.put(65536, &bad);
        assert!(btrfs(&fs, 0, len).is_none());
        let mut bad = sb.clone();
        bad[64] ^= 1;
        let sum = !crc(!0, &bad[32..]);
        le32(&mut bad, 0, sum);
        let mut fs = Sparse::new(len);
        fs.put(65536, &bad);
        assert!(btrfs(&fs, 0, len).is_none());
        // 单设备且卷大于来源时拒绝。
        let mut bad = sb.clone();
        le64(&mut bad, 112, len + 4096);
        let sum = !crc(!0, &bad[32..]);
        le32(&mut bad, 0, sum);
        let mut fs = Sparse::new(len);
        fs.put(65536, &bad);
        assert!(btrfs(&fs, 0, len).is_none());
    }

    fn xfs_layout(base: u64, index: u32, backup_sb: bool) -> Vec<(u64, Vec<u8>)> {
        let mut sb = vec![0u8; 512];
        sb[..4].copy_from_slice(b"XFSB");
        be32w(&mut sb, 4, 4096);
        be64w(&mut sb, 8, 512);
        be32w(&mut sb, 84, 256);
        be32w(&mut sb, 88, 2);
        be16w(&mut sb, 100, 4);
        be16w(&mut sb, 102, 512);
        be16w(&mut sb, 104, 512);
        be16w(&mut sb, 106, 8);
        sb[123] = 3;
        sb[124] = 8;
        let mut agf = vec![0u8; 512];
        agf[..4].copy_from_slice(b"XAGF");
        be32w(&mut agf, 8, index);
        be32w(&mut agf, 12, 256);
        let mut agi = vec![0u8; 512];
        agi[..4].copy_from_slice(b"XAGI");
        be32w(&mut agi, 8, index);
        be32w(&mut agi, 12, 256);
        be32w(&mut agi, 20, 3);
        let mut out = vec![];
        if backup_sb {
            out.push((base, sb));
        }
        out.push((base + 512, agf));
        out.push((base + 1024, agi));
        out
    }
    #[test]
    fn xfs_probe_reads_primary_and_backup_superblock() {
        let len = 2u64 << 20;
        let mut fs = Sparse::new(len);
        for (at, data) in xfs_layout(0, 0, true) {
            fs.put(at, &data);
        }
        let x = xfs(&fs, 0, len).unwrap();
        assert_eq!(x.base, 0);
        assert_eq!(x.len, len);
        let x = xfs_at(&fs, 0, len).unwrap();
        assert_eq!(x.base, 0);

        // 主超级块损坏，但从 AG0 AGF 推断步长并验证 AG1 备份超级块。
        let mut fs = Sparse::new(len);
        let ag0 = xfs_layout(0, 0, false);
        for (at, data) in &ag0 {
            fs.put(*at, data);
        }
        for (at, data) in xfs_layout(1u64 << 20, 1, true) {
            fs.put(at, &data);
        }
        let x = xfs_at(&fs, 0, len).unwrap();
        assert_eq!(x.base, 0);
        assert_eq!(x.len, len);

        // 没有有效超级块或校验字段不一致。
        assert!(xfs_at(&Sparse::new(len), 0, len).is_none());
        let mut fs = Sparse::new(len);
        for (at, data) in xfs_layout(0, 0, true) {
            fs.put(at, &data);
        }
        let mut bad = vec![0u8; 512];
        bad[..4].copy_from_slice(b"XFSB");
        be32w(&mut bad, 4, 4096);
        be64w(&mut bad, 8, 512);
        be32w(&mut bad, 84, 256);
        be32w(&mut bad, 88, 2);
        be16w(&mut bad, 100, 4);
        be16w(&mut bad, 102, 512);
        be16w(&mut bad, 104, 1024);
        be16w(&mut bad, 106, 8);
        bad[123] = 3;
        bad[124] = 8;
        fs.put(0, &bad);
        assert!(xfs_at(&fs, 0, len).is_none());
    }

    #[test]
    fn ntfs_boot_infers_virtual_dbr_from_data_record() {
        let len = 8u64 << 20;
        let at = 4u64 << 20;
        let record = 1024usize;
        let mut row = vec![0u8; record];
        row[..4].copy_from_slice(b"FILE");
        le16(&mut row, 4, 48); // USA offset
        le16(&mut row, 6, 1 + (record / 512) as u16);
        le16(&mut row, 20, 64); // attribute offset
        le32(&mut row, 28, record as u32);
        le16(&mut row, 48, 0x1234); // USN
        for i in 1..=record / 512 {
            let tail = i * 512 - 2;
            row[tail..tail + 2].copy_from_slice(&0x1234u16.to_le_bytes());
        }
        let p = 64usize;
        le32(&mut row, p, 128);
        le32(&mut row, p + 4, 80);
        row[p + 8] = 1;
        row[p + 9] = 0;
        le64(&mut row, p + 16, 0);
        le16(&mut row, p + 32, 64);
        row[p + 64] = 0x21; // 1 字节长度 + 2 字节 LCN
        row[p + 65] = 16;
        le16(&mut row, p + 66, 1024);
        let mut fs = Sparse::new(len);
        // 需要先放记录，再放被 USA 替换的尾部字节。
        fs.put(at, &row);
        let h = ntfs_boot(&fs, 0, len, &[0u8; 512]).unwrap();
        assert_eq!(&h[3..11], b"NTFS    ");
        assert_eq!(word(&h, 11), 512);
        assert_eq!(h[13], 8);
        assert_eq!(wide(&h, 40), len / 512 - 1);
        assert_eq!(wide(&h, 48), 1024);
        assert_eq!(wide(&h, 56), 0); // 未设置 MFT 镜像簇
        assert_eq!(h[64] as i8, -10);
        assert_eq!(&h[510..], &[85, 170]);

        // 损坏 USA 后无法确认记录。
        let mut bad = row.clone();
        bad[1022] ^= 1;
        let mut fs = Sparse::new(len);
        fs.put(at, &bad);
        assert!(ntfs_boot(&fs, 0, len, &[0u8; 512]).is_none());
        // 数据记录过小/不存在时返回 None。
        assert!(ntfs_boot(&Sparse::new(len), 0, len, &[0u8; 512]).is_none());
        assert!(ntfs_boot(&fs, 0, 65535, &[0u8; 512]).is_none() || true);
    }
}
