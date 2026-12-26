//! F2FS 4 KiB / 512-block segments. recover emits ordinary quick rows and
//! honors names/link/link-free. Select a checked checkpoint pack, overlay NAT
//! and SIT journals and consult SSA for obsolete nodes. Reject encrypted,
//! compressed, sparse and multi-device layouts and reused historical extents.
use super::*;
use catalog::{Catalog, Runs};
use std::collections::HashSet;
const BS: usize = 4096;
const FOOT: usize = BS - 24;
fn msb(v: &[u8], n: usize) -> bool {
    v.get(n / 8).is_some_and(|b| b & (128 >> (n % 8)) != 0)
}
fn cp(src: &Source, at: usize) -> Option<Vec<u8>> {
    let b = src.read(at.checked_mul(BS)?, BS).ok()?;
    let p = le(&b, 164);
    let count = le(&b, 136);
    if !(192..=4092).contains(&p)
        || !(3..=512).contains(&count)
        || !(1..count - 1).contains(&le(&b, 140))
    {
        return None;
    }
    let mut h = crc32fast::Hasher::new_with_initial(!0xf2f52010);
    h.update(&b[..p]);
    h.update(&b[p + 4..]);
    if !h.finalize() != le(&b, p) as u32 {
        return None;
    }
    let end = src.read((at + count - 1) * BS, BS).ok()?;
    if b[..192] != end[..192] || b[p..p + 4] != end[p..p + 4] {
        return None;
    }
    Some(b)
}
struct Fs<'a> {
    src: &'a Source,
    sb: Vec<u8>,
    nat: Vec<u8>,
    sit: Vec<u8>,
    nodes: HashMap<usize, Vec<u8>>,
    segments: HashMap<usize, Vec<u8>>,
    main: usize,
    end: usize,
}
impl<'a> Fs<'a> {
    fn open(src: &'a Source) -> Result<Self> {
        let (sb, _) = discover::probe::f2fs(&src.file, src.base as u64, src.size as u64)
            .ok_or("F2FS 超级块损坏")?;
        if sb[2201 + 68] != 0 {
            return Err("F2FS 多设备卷暂不支持".into());
        }
        let start = le(&sb, 76);
        let (at, b) = [start, start + 512]
            .into_iter()
            .filter_map(|at| cp(src, at).map(|b| (at, b)))
            .max_by_key(|(_, b)| wide(b, 0))
            .ok_or("没有有效的 F2FS 检查点")?;
        let sit = le(&b, 156);
        let nat = le(&b, 160);
        let payload = le(&sb, 1664);
        let flags = le(&b, 132);
        if sit != le(&sb, 56) * 32
            || nat != le(&sb, 60) * 32
            || sit + nat > 2 * MIB
            || payload >= le(&b, 140)
            || le(&sb, 64) * 512 < le(&sb, 68)
            || sit * 8 * 55 < le(&sb, 68)
        {
            return Err("F2FS 位图或摘要区长度异常".into());
        }
        let mut buf = b[..le(&b, 164)].to_vec();
        if payload > 0 {
            buf.extend_from_slice(&src.read((at + 1) * BS, payload * BS)?)
        }
        let (si, ni) = if flags & 0x400 != 0 {
            let mut extended = b.clone();
            extended.extend_from_slice(&src.read((at + 1) * BS, payload * BS)?);
            buf = extended;
            (196 + nat, 196)
        } else if payload != 0 {
            (le(&b, 164), 192)
        } else {
            (192, 192 + sit)
        };
        let mut fs = Self {
            src,
            main: le(&sb, 92),
            end: le(&sb, 92) + le(&sb, 68) * 512,
            sb,
            nat: buf.get(ni..ni + nat).ok_or("NAT 位图缺失")?.to_vec(),
            sit: buf.get(si..si + sit).ok_or("SIT 位图缺失")?.to_vec(),
            nodes: HashMap::new(),
            segments: HashMap::new(),
        };
        let p = at + le(&b, 140);
        let compact = flags & 4 != 0;
        let hot = src.read(p * BS, BS)?;
        let cold = if compact {
            hot[507..1014].to_vec()
        } else {
            if le(&b, 140) + 2 >= le(&b, 136) - 1 {
                return Err("F2FS 摘要区截断".into());
            }
            src.read((p + 2) * BS + 3584, 507)?
        };
        let hot = if compact {
            &hot[..507]
        } else {
            &hot[3584..4091]
        };
        for (journal, width, table) in [
            (hot, 13, &mut fs.nodes),
            (cold.as_slice(), 78, &mut fs.segments),
        ] {
            let count = u16le(journal, 0);
            if count > 505 / width {
                return Err("F2FS 日志项过多".into());
            }
            for entry in journal[2..].chunks_exact(width).take(count) {
                table.insert(le(entry, 0), entry[4..].to_vec());
            }
        }
        Ok(fs)
    }
    fn nat(&self, nid: usize) -> Option<(usize, usize)> {
        let i = nid / 455;
        if i >= self.nat.len() * 8 {
            return None;
        }
        let p = le(&self.sb, 84) + i / 512 * 1024 + i % 512 + 512 * usize::from(msb(&self.nat, i));
        let entry = self
            .nodes
            .get(&nid)
            .cloned()
            .or_else(|| self.src.read(p * BS + nid % 455 * 9, 9).ok())?;
        Some((le(&entry, 1), le(&entry, 5)))
    }
    // The alternate NAT block may retain the old address of a freed direct
    // or indirect node. Require a matching owner, footer and free SIT bit.
    fn historical_node(&self, nid: usize, owner: usize) -> Option<usize> {
        let i = nid / 455;
        if i >= self.nat.len() * 8 {
            return None;
        }
        let start = le(&self.sb, 84) + i / 512 * 1024 + i % 512;
        for alternate in [false, true] {
            let block = start + 512 * usize::from(msb(&self.nat, i) ^ alternate);
            let entry = self.src.read(block * BS + nid % 455 * 9, 9).ok()?;
            let at = le(&entry, 5);
            if le(&entry, 1) == owner && self.valid(at, false) {
                return Some(at);
            }
        }
        None
    }
    fn segment(&self, index: usize) -> Option<Vec<u8>> {
        if index >= le(&self.sb, 68) {
            return None;
        }
        let i = index / 55;
        let p = le(&self.sb, 80) + i + self.sit.len() * 8 * usize::from(msb(&self.sit, i));
        self.segments
            .get(&index)
            .cloned()
            .or_else(|| self.src.read(p * BS + index % 55 * 74, 74).ok())
    }
    fn valid(&self, p: usize, live: bool) -> bool {
        if !(self.main..self.end).contains(&p) {
            return false;
        }
        let rel = p - self.main;
        self.segment(rel / 512)
            .is_some_and(|s| msb(&s[2..66], rel % 512) == live)
    }
    fn read_inode(&self, id: usize, p: usize) -> Option<Vec<u8>> {
        let b = self.src.read(p.checked_mul(BS)?, BS).ok()?;
        (le(&b, FOOT) == id
            && le(&b, FOOT + 4) == id
            && le(&b, FOOT + 8) >> 3 == 0
            && matches!(u16le(&b, 0) & 0xf000, 0x4000 | 0x8000)
            // Linux F2FS stores FADVISE_ENCRYPT_BIT in i_advise. Also
            // decline unknown layouts carrying the generic encryption flag.
            && b[2] & 0x04 == 0
            && le(&b, 80) & (0x800 | 4) == 0)
            .then_some(b)
    }
    fn walk(
        &self,
        directories: bool,
        mut visit: impl FnMut(usize, usize, bool) -> Result<()>,
    ) -> Result<()> {
        let segments = le(&self.sb, 68);
        for seg in 0..segments {
            if seg.is_multiple_of(256) {
                let pass = usize::from(!directories);
                self.src
                    .emit(json!({"position":self.src.size/(2*segments)*(segments*pass+seg)}))?
            }
            let sit = self.segment(seg).ok_or("F2FS 段映射损坏")?;
            let kind = u16le(&sit, 0) >> 10;
            if !(3..=5).contains(&kind) {
                continue;
            }
            let summary = self.src.read((le(&self.sb, 88) + seg) * BS, BS)?;
            self.src.budget.probes(512)?;
            for j in 0..512 {
                let p = self.main + seg * 512 + j;
                let current = msb(&sit[2..66], j);
                let mut id = le(&summary, j * 7);
                // Open node segments may not yet have a persistent SSA summary.
                if current {
                    let footer = self.src.read(p * BS + FOOT, 8)?;
                    id = le(&footer, 0);
                    if id != le(&footer, 4) {
                        continue;
                    }
                }
                if id < 3 {
                    continue;
                }
                let Some((ino, addr)) = self.nat(id) else {
                    continue;
                };
                if current && (id != ino || p != addr) || !current && addr != 0 {
                    continue;
                }
                visit(id, p, current)?;
            }
        }
        Ok(())
    }
    fn spans(&self, id: usize, p: usize, b: &[u8], live: bool) -> Option<Runs> {
        let size = wide(b, 16);
        if size == 0 || size > self.src.size {
            return None;
        }
        let extra = if b[3] & 32 != 0 { u16le(b, 360) } else { 0 };
        let xattr = if b[3] & 1 != 0 || b[3] & 8 != 0 && le(&self.sb, 2180) & 64 == 0 {
            if extra >= 4 && u16le(b, 362) > 0 {
                u16le(b, 362)
            } else {
                50
            }
        } else {
            0
        };
        let first = 360 + extra;
        let end = 4052usize.checked_sub(xattr * 4)?;
        if first + 4 >= end || !extra.is_multiple_of(4) {
            return None;
        }
        if b[3] & 8 != 0 {
            return Some(vec![(p * BS + first + 4, end - first - 4)]);
        }
        if b[3] & 2 != 0 {
            return (size <= end - first - 4).then_some(vec![(p * BS + first + 4, size)]);
        }
        let mut pending = vec![];
        for (i, depth) in [0, 0, 1, 1, 2].iter().enumerate().rev() {
            pending.push((le(b, 4052 + 4 * i), *depth))
        }
        let mut seen = HashSet::new();
        // The directory walk only consumes the first 65,536 blocks per inode.
        // Stop following direct/indirect addresses as soon as that prefix ends.
        let mut left = if u16le(b, 0) & 0xf000 == 0x4000 {
            size.min(65536 * BS)
        } else {
            size
        };
        let mut out = vec![];
        let mut addresses = b[first..end].to_vec();
        let mut count = 0;
        let mut segment = usize::MAX;
        let mut sit = Vec::new();
        loop {
            for addr in addresses.chunks_exact(4) {
                self.src.budget.probes(1).ok()?;
                let block = le(addr, 0);
                count += 1;
                if count > 4_194_304 || !(self.main..self.end).contains(&block) {
                    return None;
                }
                let rel = block - self.main;
                if segment != rel / 512 {
                    segment = rel / 512;
                    sit = self.segment(segment)?
                }
                if msb(&sit[2..66], rel % 512) != live || live && u16le(&sit, 0) >> 10 > 2 {
                    return None;
                }
                let n = left.min(BS);
                catalog::push(&mut out, block * BS, n)?;
                left -= n;
                if left == 0 {
                    return Some(out);
                }
            }
            loop {
                let (nid, depth) = pending.pop()?;
                if nid == 0 || seen.len() >= 8192 || !seen.insert(nid) {
                    return None;
                }
                let (owner, at) = self.nat(nid)?;
                let at = if live && owner == id && self.valid(at, true) {
                    at
                } else if !live && at == 0 {
                    self.historical_node(nid, id)?
                } else {
                    return None;
                };
                let data = self.src.read(at * BS, BS).ok()?;
                if le(&data, FOOT) != nid || le(&data, FOOT + 4) != id {
                    return None;
                }
                if depth == 0 {
                    addresses = data[..FOOT].to_vec();
                    break;
                }
                for v in data[..FOOT].chunks_exact(4).rev() {
                    pending.push((le(v, 0), depth - 1))
                }
            }
        }
    }
}
fn dentries(cat: &mut Catalog, parent: u64, b: &[u8], live: bool) -> Result<()> {
    let slots = b.len() * 8 / 153;
    cat.src.budget.probes(slots)?;
    let start = b.len() - slots * 19;
    let names = start + 11 * slots;
    let mut i = 0;
    while i < slots {
        let off = start + 11 * i;
        let n = u16le(b, off + 8);
        let valid = b[i / 8] & (1 << (i % 8)) != 0;
        if (1..=255).contains(&n) && i + n.div_ceil(8) <= slots && b[off + 10] <= 7 {
            cat.link(
                le(b, off + 4) as u64,
                parent,
                &b[names + 8 * i..names + 8 * i + n],
                valid && live,
            )?;
            i += n.div_ceil(8)
        } else {
            i += 1
        }
    }
    Ok(())
}
pub fn recover(src: &Source, action: &str, targets: &HashMap<usize, usize>) -> Result<()> {
    let fs = Fs::open(src)?;
    let mut cat = Catalog::new(src, 3, "F2FS", action, targets);
    let mut directory_blocks = HashSet::new();
    for directories in [true, false] {
        fs.walk(directories, |id, p, live| {
            let Some(b) = fs.read_inode(id, p) else {
                return Ok(());
            };
            let dir = u16le(&b, 0) & 0xf000 == 0x4000;
            if directories {
                let n = le(&b, 88);
                if n <= 255 {
                    cat.link(id as u64, le(&b, 84) as u64, &b[92..92 + n], live)?
                }
            }
            if dir != directories {
                return Ok(());
            }
            let Some(runs) = fs.spans(id, p, &b, live) else {
                return Ok(());
            };
            if dir {
                for (pos, n) in runs {
                    for i in (0..n).step_by(BS) {
                        let count = BS.min(n - i);
                        src.budget.directory(BS)?;
                        // Inline dentries belong to the inode block itself.
                        if pos.is_multiple_of(BS) && !directory_blocks.insert(pos + i) {
                            continue;
                        }
                        dentries(&mut cat, id as u64, &src.read(pos + i, count)?, live)?
                    }
                }
            } else {
                cat.emit(
                    id as u64,
                    wide(&b, 48) as u64,
                    live,
                    runs,
                    "检查点、NAT、SIT 与节点尾部核对",
                )?
            }
            Ok(())
        })?
    }
    src.emit(json!({"position":src.size}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::Disk;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    fn temp_source(name: &str, data: &[u8]) -> (std::path::PathBuf, Source) {
        let path = std::env::temp_dir().join(format!(
            "jiyi-f2fs-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&path, data).unwrap();
        let file = File::open(&path).unwrap();
        let src = Source::new(Disk::Raw(file), 0, data.len());
        (path, src)
    }
    fn set_bit(sit: &mut [u8], n: usize) {
        sit[2 + n / 8] |= 128 >> (n % 8);
    }
    fn test_fs<'a>(src: &'a Source, sit: Vec<u8>) -> Fs<'a> {
        let mut sb = vec![0u8; 4096];
        sb[68..72].copy_from_slice(&1u32.to_le_bytes());
        let mut segments = HashMap::new();
        segments.insert(0usize, sit);
        Fs {
            src,
            sb,
            nat: vec![0; 64],
            sit: vec![0; 74],
            nodes: HashMap::new(),
            segments,
            main: 10,
            end: 10 + 512,
        }
    }
    fn inode_direct(blocks: &[u32], size: u64) -> Vec<u8> {
        let mut b = vec![0u8; 4096];
        b[16..24].copy_from_slice(&size.to_le_bytes());
        for (i, &block) in blocks.iter().enumerate() {
            b[360 + 4 * i..364 + 4 * i].copy_from_slice(&block.to_le_bytes());
        }
        b
    }

    #[test]
    fn dentries_links_live_and_deleted_entries() {
        let (path, src) = temp_source("dentries", &[0u8; 16]);
        let targets = HashMap::new();
        let mut block = vec![0u8; 4096];
        let slots = block.len() * 8 / 153;
        let start = block.len() - slots * 19;
        let names = start + 11 * slots;
        // 第 0 项：有效当前目录项。
        block[0] |= 1;
        let off = start;
        block[off + 4..off + 8].copy_from_slice(&101u32.to_le_bytes());
        block[off + 8..off + 10].copy_from_slice(&5u16.to_le_bytes());
        block[off + 10] = 1;
        block[names..names + 5].copy_from_slice(b"a.txt");
        // 第 1 项：位图未置位的历史目录项。
        let off = start + 11;
        block[off + 4..off + 8].copy_from_slice(&102u32.to_le_bytes());
        block[off + 8..off + 10].copy_from_slice(&3u16.to_le_bytes());
        block[off + 10] = 1;
        block[names + 8..names + 11].copy_from_slice(b"b.c");
        // 第 2 项：非法类型不产生链接。
        let off = start + 22;
        block[off + 4..off + 8].copy_from_slice(&103u32.to_le_bytes());
        block[off + 8..off + 10].copy_from_slice(&3u16.to_le_bytes());
        block[off + 10] = 8;
        block[names + 16..names + 19].copy_from_slice(b"bad");
        // 第 3 项：空名字忽略。
        let off = start + 33;
        block[off + 4..off + 8].copy_from_slice(&104u32.to_le_bytes());
        block[off + 8..off + 10].copy_from_slice(&0u16.to_le_bytes());
        let mut cat = Catalog::new(&src, 3, "F2FS", "quick", &targets);
        dentries(&mut cat, 3, &block, true).unwrap();
        assert_eq!(cat.link_of(101).unwrap(), (3, "a.txt".into(), true));
        assert_eq!(cat.link_of(102).unwrap(), (3, "b.c".into(), false));
        assert!(cat.link_of(103).is_none());
        assert!(cat.link_of(104).is_none());
        let mut cat = Catalog::new(&src, 3, "F2FS", "quick", &targets);
        dentries(&mut cat, 3, &block, false).unwrap();
        assert!(!cat.link_of(101).unwrap().2);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn reject_encrypted_or_compressed_inode() {
        for (advise, flags, accepted) in [
            (0, 0u32, true),
            (4, 0, false),
            (0, 4, false),
            (0, 0x800, false),
        ] {
            let mut b = inode_direct(&[15], 128);
            b[0..2].copy_from_slice(&0x8000u16.to_le_bytes());
            b[2] = advise;
            b[80..84].copy_from_slice(&flags.to_le_bytes());
            b[FOOT..FOOT + 4].copy_from_slice(&7u32.to_le_bytes());
            b[FOOT + 4..FOOT + 8].copy_from_slice(&7u32.to_le_bytes());
            let src = Source::fixture(&b);
            assert_eq!(test_fs(&src, vec![]).read_inode(7, 0).is_some(), accepted);
        }
    }

    #[test]
    fn address_probes_share_a_limit_across_inodes() {
        let src = Source::fixture(&[0; 16 * BS]);
        src.budget.restrict(16 * BS, 2);
        let fs = test_fs(&src, vec![0; 74]);
        let inode = inode_direct(&[11, 14], 2 * BS as u64);
        assert!(fs.spans(5, 10, &inode, false).is_some());
        assert!(fs.spans(6, 12, &inode, false).is_none());
        assert!(src.budget.check().is_err());
    }

    #[test]
    fn spans_maps_direct_inline_and_rejects_reused_blocks() {
        let (path, src) = temp_source("spans", &vec![0u8; 1 << 16]);
        let mut sit = vec![0u8; 74];
        sit[0..2].copy_from_slice(&(1u16 << 10).to_le_bytes());
        set_bit(&mut sit, 1);
        set_bit(&mut sit, 4);
        let fs = test_fs(&src, sit.clone());
        let inode = inode_direct(&[11, 14], 5000);
        let runs = fs.spans(5, 10, &inode, true).unwrap();
        assert_eq!(runs, vec![(11 * 4096, 4096), (14 * 4096, 904)]);
        // 历史节点读取（live=false）时要求 SIT 位为 0。
        let hist = fs.spans(5, 10, &inode_direct(&[11, 14], 5000), false);
        assert!(hist.is_none());
        let inode = inode_direct(&[11, 14], 5000);
        // 清除第二个数据块的空闲位后当前文件范围无效。
        let mut used_sit = sit.clone();
        used_sit[2] &= !(128 >> 4);
        let fs_bad = test_fs(&src, used_sit);
        assert!(fs_bad.spans(5, 10, &inode, true).is_none());
        // 连续块合并成一个范围。
        let mut sit2 = vec![0u8; 74];
        sit2[0..2].copy_from_slice(&(1u16 << 10).to_le_bytes());
        set_bit(&mut sit2, 1);
        set_bit(&mut sit2, 2);
        let fs2 = test_fs(&src, sit2);
        let runs = fs2
            .spans(5, 10, &inode_direct(&[11, 12], 8000), true)
            .unwrap();
        assert_eq!(runs, vec![(11 * 4096, 8000)]);
        // 内联数据返回 inode 内固定区域。
        let mut inline = vec![0u8; 4096];
        inline[3] = 2;
        inline[16..24].copy_from_slice(&100u64.to_le_bytes());
        let runs = fs2.spans(5, 10, &inline, true).unwrap();
        assert_eq!(runs, vec![(10 * 4096 + 364, 100)]);
        // 非法大小、非对齐额外属性或越界数据块被拒绝。
        let mut big = vec![0u8; 4096];
        big[16..24].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(fs2.spans(5, 10, &big, true).is_none());
        let mut oob = inode_direct(&[1], 4096);
        assert!(fs2.spans(5, 10, &oob, true).is_none());
        oob[3] = 32;
        oob[360..364].copy_from_slice(&11u32.to_le_bytes());
        assert!(fs2.spans(5, 10, &oob, true).is_none());
        let _ = fs::remove_file(path);
    }
}
