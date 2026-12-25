//! XFS v4/v5: recover emits quick rows or exact target links. INOBT indexes
//! allocated and free slots. Leaf/node indexes address the same dir2/3 data
//! blocks, walked directly to retain entries even with damaged hash indexes.
//! Realtime devices, unwritten/sparse extents and erased forks are skipped.
use super::*;
use catalog::{push, Catalog, Runs};
use discover::probe::{be16, be32, big, xcrc, xfs_at};
use std::cell::RefCell;
use std::collections::HashSet;
struct Fs<'a> {
    src: &'a Source,
    bs: usize,
    ag: usize,
    blocks: usize,
    sector: usize,
    ino: usize,
    aglog: u8,
    ilog: u8,
    dir: usize,
    ftype: bool,
    v5: bool,
    sparse: bool,
    bigtime: bool,
    // v4 directory blocks carry no owner. A block may be read both through
    // the index and through the data fork, but only for the same inode.
    owners: RefCell<HashMap<usize, u64>>,
}
impl Fs<'_> {
    fn physical(&self, fsb: u64) -> Option<usize> {
        let off = (fsb & ((1u64 << self.aglog) - 1)) as usize;
        let group = usize::try_from(fsb >> self.aglog).ok()?;
        let block = group.checked_mul(self.ag)?.checked_add(off)?;
        (off < self.ag && block < self.blocks).then(|| block * self.bs)
    }
    fn walk(
        &self,
        group: usize,
        mut visit: impl FnMut(u64, &[u8], bool) -> Result<()>,
    ) -> Result<()> {
        let start = group * self.ag;
        let length = self.ag.min(self.blocks - start);
        let base = start * self.bs;
        if length * self.bs < self.ino || length * self.bs < 3 * self.sector {
            return Ok(());
        }
        let f = self.src.read(base + self.sector, self.sector)?;
        let i = self.src.read(base + 2 * self.sector, self.sector)?;
        if &f[..4] != b"XAGF"
            || &i[..4] != b"XAGI"
            || [&f, &i]
                .iter()
                .any(|h| be32(h, 8) != group || be32(h, 12) != length)
            || self.v5 && (!xcrc(&i, 312) || !xcrc(&f, 216))
        {
            return Ok(());
        }
        let height = be32(&i, 24);
        if !(1..=10).contains(&height) {
            return Ok(());
        }
        let mut stack = vec![(be32(&i, 20), height - 1)];
        let mut seen = HashSet::new();
        let mut chunks = HashSet::new();
        while let Some((ptr, level)) = stack.pop() {
            if ptr == 0 || ptr >= length || !seen.insert(ptr) {
                continue;
            }
            if seen.len() > 131072 || chunks.len() > 262144 {
                return Err("XFS inode 树超出预算".into());
            }
            let b = self.src.read(base + ptr * self.bs, self.bs)?;
            let head = if self.v5 { 56 } else { 16 };
            if be16(&b, 4) != level
                || if self.v5 {
                    &b[..4] != b"IAB3" || !xcrc(&b, 52)
                } else {
                    &b[..4] != b"IABT"
                }
            {
                continue;
            }
            let count = be16(&b, 6);
            self.src.budget.probes(count)?;
            if level == 0 && count > (b.len() - head) / 16 {
                continue;
            }
            if level != 0 {
                let cap = (b.len() - head) / 8;
                if count <= cap && stack.len() + count <= 131072 {
                    for n in (0..count).rev() {
                        stack.push((be32(&b, head + cap * 4 + 4 * n), level - 1))
                    }
                }
                continue;
            }
            for rec in b[head..].chunks_exact(16).take(count) {
                let first = be32(rec, 0);
                if !first.is_multiple_of(64) || !chunks.insert(first) {
                    continue;
                }
                let holes = if self.sparse { be16(rec, 4) } else { 0 };
                let free = big(rec, 8);
                for n in 0..64 {
                    if holes & (1 << (n / 4)) != 0 {
                        continue;
                    }
                    let Some(offset) = (first + n)
                        .checked_mul(self.ino)
                        .filter(|&x| x <= length * self.bs - self.ino)
                    else {
                        break;
                    };
                    let id = ((group as u64) << (self.aglog + self.ilog)) | (first + n) as u64;
                    let node = self.src.read(base + offset, self.ino)?;
                    if &node[..2] != b"IN"
                        || !matches!(node[4], 1..=3)
                        || node[4] == 3 && (!xcrc(&node, 100) || big(&node, 152) != id)
                    {
                        continue;
                    }
                    visit(id, &node, free & (1u64 << n) == 0)?;
                }
            }
        }
        Ok(())
    }
    fn extents(&self, fork: &[u8], format: u8, n: usize) -> Option<Vec<(u64, usize, usize)>> {
        if !(1..=16384).contains(&n) {
            return None;
        }
        let mut out = Vec::new();
        let mut stack = vec![];
        let mut seen = HashSet::new();
        let mut add = |r: &[u8]| -> Option<()> {
            self.src.budget.probes(1).ok()?;
            let a = big(r, 0);
            let b = big(r, 8);
            let blocks = (b & 0x1fffff) as usize;
            let fsb = ((a & 511) << 43) | (b >> 21);
            let at = self.physical(fsb)?;
            if a >> 63 != 0
                || blocks == 0
                || blocks > self.blocks - at / self.bs
                || blocks > self.ag - at / self.bs % self.ag
                || out.len() >= n
            {
                return None;
            }
            out.push((a >> 9, at, blocks * self.bs));
            Some(())
        };
        if format == 2 {
            for r in fork.get(..n * 16)?.chunks_exact(16) {
                add(r)?
            }
        } else if format == 3 && fork.len() >= 20 {
            let level = be16(fork, 0);
            let count = be16(fork, 2);
            let cap = (fork.len() - 4) / 16;
            if !(1..=9).contains(&level) || count > cap {
                return None;
            }
            for i in (0..count).rev() {
                stack.push((big(fork, 4 + (cap + i) * 8), level - 1))
            }
            while let Some((ptr, l)) = stack.pop() {
                if !seen.insert(ptr) || seen.len() > 16384 {
                    return None;
                }
                let b = self.src.read(self.physical(ptr)?, self.bs).ok()?;
                let h = if self.v5 { 72 } else { 24 };
                if be16(&b, 4) != l
                    || if self.v5 {
                        &b[..4] != b"BMA3" || !xcrc(&b, 64)
                    } else {
                        &b[..4] != b"BMAP"
                    }
                {
                    return None;
                }
                let count = be16(&b, 6);
                let cap = (b.len() - h) / 16;
                if count > cap || stack.len() + count > 16384 {
                    return None;
                }
                if l == 0 {
                    for r in b[h..].chunks_exact(16).take(count) {
                        add(r)?
                    }
                } else {
                    for i in (0..count).rev() {
                        stack.push((big(&b, h + (cap + i) * 8), l - 1))
                    }
                }
            }
        } else {
            return None;
        }
        (out.len() == n).then_some(out)
    }
    fn short(&self, cat: &mut Catalog, id: u64, f: &[u8], live: bool) -> Result<()> {
        if f.len() < 2 {
            return Ok(());
        }
        let width = if f[1] == 0 { 4 } else { 8 };
        let mut pos = 2 + width;
        for _ in 0..f[0] {
            let Some(&n) = f.get(pos) else { break };
            let end = pos + 3 + n as usize;
            let at = end + self.ftype as usize;
            if at + width > f.len() {
                break;
            }
            let child = if width == 4 {
                be32(f, at) as u64
            } else {
                big(f, at)
            };
            cat.link(child, id, &f[pos + 3..end], live)?;
            pos = at + width
        }
        Ok(())
    }
    fn directory(&self, cat: &mut Catalog, id: u64, b: &[u8], live: bool) -> Result<()> {
        let mut pos = match &b[..4] {
            b"XDB3" | b"XDD3" if xcrc(b, 4) && big(b, 40) == id => 64,
            b"XD2B" | b"XD2D" => 16,
            _ => return Ok(()),
        };
        let limit = if matches!(&b[..4], b"XD2B" | b"XDB3") {
            b.len()
                .saturating_sub(8 + be32(b, b.len() - 8).saturating_mul(8).min(b.len()))
        } else {
            b.len()
        };
        while pos + 8 <= limit {
            if be16(b, pos) == 65535 {
                let n = be16(b, pos + 2);
                if n < 8 || !n.is_multiple_of(8) || pos + n > limit {
                    break;
                }
                // A dir2 free record replaces the high half of the inode
                // number. Recover only when all possible inode IDs fit u32
                // and the old entry tag and full name still agree.
                if n >= 16
                    && (self.blocks.div_ceil(self.ag) as u64)
                        .checked_shl((self.aglog + self.ilog) as u32)
                        .is_some_and(|v| v <= 1u64 << 32)
                {
                    let end = pos + 9 + b[pos + 8] as usize;
                    if (end + self.ftype as usize + 2).next_multiple_of(8) == pos + n
                        && be16(b, pos + n - 2) == pos
                    {
                        cat.link(be32(b, pos + 4) as u64, id, &b[pos + 9..end], false)?;
                    }
                }
                pos += n;
                continue;
            }
            if pos + 9 > limit {
                break;
            }
            let end = pos + 9 + b[pos + 8] as usize;
            let next = (end + self.ftype as usize + 2).next_multiple_of(8);
            if next > limit || be16(b, next - 2) != pos {
                break;
            }
            cat.link(big(b, pos), id, &b[pos + 9..end], live)?;
            pos = next
        }
        Ok(())
    }
    // Directory addresses in DA nodes are fsblocks, leaf addresses are units
    // of eight bytes. A single directory block may cross multiple extents.
    fn dir_block(&self, id: u64, ext: &[(u64, usize, usize)], logical: u64) -> Option<Vec<u8>> {
        self.src.budget.directory(self.dir).ok()?;
        let mut b = Vec::with_capacity(self.dir);
        while b.len() < self.dir {
            let block = logical.checked_add((b.len() / self.bs) as u64)?;
            let i = ext.partition_point(|r| r.0 <= block).checked_sub(1)?;
            let (l, p, n) = ext[i];
            let delta = usize::try_from(block - l).ok()?.checked_mul(self.bs)?;
            if delta >= n {
                return None;
            }
            let count = (self.dir - b.len()).min(n - delta);
            if !self.v5 && *self.owners.borrow_mut().entry(p + delta).or_insert(id) != id {
                return None;
            }
            b.extend(self.src.read(p + delta, count).ok()?)
        }
        Some(b)
    }
    fn indexed(
        &self,
        cat: &mut Catalog,
        id: u64,
        ext: &[(u64, usize, usize)],
        live: bool,
    ) -> Result<()> {
        let first = (1u64 << 35) / self.bs as u64;
        let mut stack = vec![(first, None)];
        let mut visited = HashSet::new();
        let mut addresses = vec![];
        while let Some((logical, expected)) = stack.pop() {
            if logical < first || logical >= first * 2 || !visited.insert(logical) {
                continue;
            }
            if visited.len() > 4096 || visited.len() * self.dir > 32 * MIB {
                break;
            }
            let Some(block) = self.dir_block(id, ext, logical) else {
                self.src.budget.check()?;
                continue;
            };
            let magic = be16(&block, 8);
            let (pos, head) = match magic {
                0x3df1 | 0x3dff | 0x3ebe if xcrc(&block, 12) && big(&block, 48) == id => (56, 64),
                0xd2f1 | 0xd2ff | 0xfebe => (12, 16),
                _ => continue,
            };
            let node = matches!(magic, 0xfebe | 0x3ebe);
            let count = be16(&block, pos);
            let level = if node { be16(&block, pos + 2) } else { 0 };
            if level > 8
                || node && level == 0
                || expected.is_some_and(|e| e != level)
                || count > (block.len() - head) / 8
            {
                continue;
            }
            for e in block[head..].chunks_exact(8).take(count) {
                self.src.budget.probes(1)?;
                let ptr = be32(e, 4) as u64;
                if ptr == 0 {
                    continue;
                }
                if node {
                    if stack.len() < 4096 {
                        stack.push((ptr, Some(level - 1)))
                    }
                } else if addresses.len() < 262144 {
                    addresses.push(ptr * 8)
                }
            }
        }
        addresses.sort_unstable();
        addresses.dedup();
        let mut last = None;
        let mut block = vec![];
        let mut budget = 64 * MIB;
        for addr in addresses {
            let index = addr / self.dir as u64;
            let pos = (addr % self.dir as u64) as usize;
            if last != Some(index) {
                if budget < self.dir {
                    break;
                }
                budget -= self.dir;
                last = Some(index);
                block = self
                    .dir_block(id, ext, index * (self.dir / self.bs) as u64)
                    .unwrap_or_default();
                self.src.budget.check()?;
                if block.len() < 64
                    || !match &block[..4] {
                        b"XD2D" => !self.v5,
                        b"XDD3" => self.v5 && xcrc(&block, 4) && big(&block, 40) == id,
                        _ => false,
                    }
                {
                    block.clear()
                }
            }
            if pos + 9 > block.len() || be16(&block, pos) == 65535 {
                continue;
            }
            let end = pos + 9 + block[pos + 8] as usize;
            let next = (end + self.ftype as usize + 2).next_multiple_of(8);
            if next <= block.len() && be16(&block, next - 2) == pos {
                cat.link(big(&block, pos), id, &block[pos + 9..end], live)?
            }
        }
        Ok(())
    }
    fn inode(&self, cat: &mut Catalog, id: u64, node: &[u8], live: bool, dirs: bool) -> Result<()> {
        let mode = be16(node, 2) & 0xf000;
        if (dirs && mode != 0x4000)
            || (!dirs && mode != 0x8000 && (live || mode != 0))
            || be16(node, 90) & 1 != 0
        {
            return Ok(());
        }
        let core = if node[4] == 3 { 176 } else { 100 };
        let end = if node[82] == 0 {
            node.len()
        } else {
            core + 8 * node[82] as usize
        };
        let Some(fork) = node.get(core..end) else {
            return Ok(());
        };
        if dirs && node[5] == 1 {
            return self.short(cat, id, fork, live);
        }
        let n = if node[4] == 3 && big(node, 120) & 32 != 0 {
            usize::try_from(big(node, 24)).unwrap_or(0)
        } else {
            be32(node, 76)
        };
        if !live && !dirs && node[5] == 2 && n == 0 && big(node, 56) == 0 {
            if let Some(first) = self.extents(fork, 2, 1) {
                if let [(0, at, bytes)] = first.as_slice() {
                    if let Some(len) = cat
                        .matched_length(*at)
                        .filter(|&n| n > 0 && n.div_ceil(self.bs) == bytes / self.bs)
                    {
                        cat.emit(
                            id,
                            0,
                            false,
                            vec![(*at, len)],
                            "已释放 inode 的残留首区段与深扫范围吻合，需核对原名",
                        )?
                    }
                }
            }
            return Ok(());
        }
        let Some(ext) = self.extents(fork, node[5], n) else {
            return Ok(());
        };
        if dirs {
            if ext
                .windows(2)
                .any(|v| v[0].0 + (v[0].2 / self.bs) as u64 > v[1].0)
            {
                return Ok(());
            }
            self.indexed(cat, id, &ext, live)?;
            let mut total = 0;
            let step = (self.dir / self.bs) as u64;
            for &(l, _, bytes) in &ext {
                if l >= (1u64 << 35) / self.bs as u64 {
                    continue;
                }
                let mut logical = l.next_multiple_of(step);
                while logical < l + (bytes / self.bs) as u64 && total < 64 * MIB {
                    if let Some(b) = self.dir_block(id, &ext, logical) {
                        self.directory(cat, id, &b, live)?
                    }
                    self.src.budget.check()?;
                    logical += step;
                    total += self.dir
                }
            }
            return Ok(());
        }
        let size = big(node, 56);
        if size == 0 || size > self.src.size as u64 {
            return Ok(());
        }
        let mut left = size as usize;
        let mut runs = Runs::new();
        for (l, p, bytes) in ext {
            if l != (size as usize - left) as u64 / self.bs as u64
                || push(&mut runs, p, left.min(bytes)).is_none()
            {
                return Ok(());
            }
            left = left.saturating_sub(bytes);
            if left == 0 {
                break;
            }
        }
        let time = if self.bigtime && node[4] == 3 && big(node, 120) & 8 != 0 {
            (big(node, 40) / 1_000_000_000).saturating_sub(1 << 31)
        } else {
            be32(node, 40) as u64
        };
        if left == 0 {
            cat.emit(id, time, live, runs, "INOBT 与数据分支范围核对")?
        }
        Ok(())
    }
}
pub fn recover(src: &Source, action: &str, targets: &HashMap<usize, usize>) -> Result<()> {
    let x = xfs_at(&src.file, src.base as u64, src.size as u64).ok_or("XFS 超级块或分配组无效")?;
    let b = x.sb;
    let bs = be32(&b, 4);
    let flags = be32(&b, 216);
    let v5 = be16(&b, 100) & 15 == 5;
    let fs = Fs {
        src,
        bs,
        ag: be32(&b, 84),
        blocks: x.len as usize / bs,
        sector: be16(&b, 102),
        ino: be16(&b, 104),
        aglog: b[124],
        ilog: b[123],
        dir: bs << b[192],
        ftype: if v5 {
            flags & 1 != 0
        } else {
            be32(&b, 200) & 512 != 0
        },
        v5,
        sparse: v5 && flags & 2 != 0,
        bigtime: v5 && flags & 8 != 0,
        owners: RefCell::default(),
    };
    let mut cat = Catalog::new(src, big(&b, 56), "XFS", action, targets);
    let groups = be32(&b, 88);
    for pass in 0..2 {
        for group in 0..groups {
            fs.walk(group, |id, node, live| {
                fs.inode(&mut cat, id, node, live, pass == 0)
            })?;
            src.emit(json!({"position":src.size/(2*groups)*(pass*groups+group+1)}))?
        }
    }
    src.emit(json!({"position":src.size}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discover::probe::crc;
    use crate::disk::Disk;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    fn temp_source(name: &str, data: &[u8]) -> (std::path::PathBuf, Source) {
        let path = std::env::temp_dir().join(format!(
            "jiyi-xfs-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&path, data).unwrap();
        let file = File::open(&path).unwrap();
        let src = Source::new(Disk::Raw(file), 0, data.len());
        (path, src)
    }
    fn test_fs<'a>(src: &'a Source) -> Fs<'a> {
        Fs {
            src,
            bs: 4096,
            ag: 256,
            blocks: 256,
            sector: 512,
            ino: 512,
            aglog: 8,
            ilog: 3,
            dir: 4096,
            ftype: false,
            v5: false,
            sparse: false,
            bigtime: false,
            owners: RefCell::default(),
        }
    }
    fn dir_entry(block: &mut [u8], pos: usize, ino: u64, name: &str, ftype: bool) -> usize {
        let end = pos + 9 + name.len();
        let next = (end + usize::from(ftype) + 2).next_multiple_of(8);
        block[pos..pos + 8].copy_from_slice(&ino.to_be_bytes());
        block[pos + 8] = name.len() as u8;
        block[pos + 9..end].copy_from_slice(name.as_bytes());
        if ftype {
            block[end] = 1;
        }
        block[next - 2..next].copy_from_slice(&(pos as u16).to_be_bytes());
        next
    }
    fn v5_crc(block: &mut [u8]) {
        let c = crc(crc(crc(!0, &block[..4]), &[0; 4]), &block[8..]);
        block[4..8].copy_from_slice(&(!c).to_le_bytes());
    }

    #[test]
    fn shortform_directory_parses_entries() {
        let (path, src) = temp_source("short", &[0u8; 16]);
        let f = test_fs(&src);
        let targets = HashMap::new();
        for ftype in [false, true] {
            let f = Fs {
                ftype,
                ..test_fs(&src)
            };
            let mut data = vec![2u8, 0u8];
            data.extend_from_slice(&256u32.to_be_bytes());
            for (ino, name) in [(101u64, "foo"), (102, "bar.txt")] {
                data.push(name.len() as u8);
                data.extend_from_slice(&0u16.to_be_bytes());
                data.extend_from_slice(name.as_bytes());
                if ftype {
                    data.push(1)
                }
                data.extend_from_slice(&(ino as u32).to_be_bytes());
            }
            let mut cat = Catalog::new(&src, 256, "XFS", "quick", &targets);
            f.short(&mut cat, 256, &data, true).unwrap();
            assert_eq!(cat.link_of(101).unwrap(), &(256, "foo".into(), true));
            assert_eq!(cat.link_of(102).unwrap(), &(256, "bar.txt".into(), true));
            // 截断的条目被安全忽略。
            let mut cat = Catalog::new(&src, 256, "XFS", "quick", &targets);
            f.short(&mut cat, 256, &data[..data.len() - 1], true)
                .unwrap();
            assert!(cat.link_of(102).is_none());
        }
        let _ = &f;
        let _ = fs::remove_file(path);
    }

    #[test]
    fn block_directory_parses_and_recovers_free_record_names() {
        let (path, src) = temp_source("dirblock", &[0u8; 16]);
        let targets = HashMap::new();
        let mut block = vec![0u8; 4096];
        block[..4].copy_from_slice(b"XD2B");
        block[4088..4092].copy_from_slice(&0u32.to_be_bytes());
        let mut pos = 16;
        pos = dir_entry(&mut block, pos, 101, "a.txt", false);
        let _ = dir_entry(&mut block, pos, 102, "b.txt", false);
        let f = test_fs(&src);
        let mut cat = Catalog::new(&src, 256, "XFS", "quick", &targets);
        f.directory(&mut cat, 256, &block, true).unwrap();
        assert_eq!(cat.link_of(101).unwrap().1, "a.txt");
        assert_eq!(cat.link_of(102).unwrap().1, "b.txt");
        assert!(cat.link_of(101).unwrap().2);
        assert!(cat.link_of(103).is_none());

        // 自由记录保留的旧名称与 inode 低位。
        let mut free = vec![0u8; 4096];
        free[..4].copy_from_slice(b"XD2B");
        free[4088..4092].copy_from_slice(&0u32.to_be_bytes());
        let pos = 16usize;
        let n = 16usize;
        free[pos..pos + 2].copy_from_slice(&65535u16.to_be_bytes());
        free[pos + 2..pos + 4].copy_from_slice(&(n as u16).to_be_bytes());
        free[pos + 4..pos + 8].copy_from_slice(&77u32.to_be_bytes());
        free[pos + 8] = 3;
        free[pos + 9..pos + 12].copy_from_slice(b"old");
        let end = pos + 9 + 3;
        assert_eq!((end + 2usize).next_multiple_of(8), pos + n);
        free[pos + n - 2..pos + n].copy_from_slice(&(pos as u16).to_be_bytes());
        let mut cat = Catalog::new(&src, 256, "XFS", "quick", &targets);
        f.directory(&mut cat, 256, &free, true).unwrap();
        assert_eq!(cat.link_of(77).unwrap(), &(256, "old".into(), false));

        // v5 目录块需要 CRC 与 owner 校验，并包含 ftype 字节。
        let f5 = Fs {
            v5: true,
            ftype: true,
            ..test_fs(&src)
        };
        let mut b5 = vec![0u8; 4096];
        b5[..4].copy_from_slice(b"XDB3");
        b5[40..48].copy_from_slice(&256u64.to_be_bytes());
        b5[4088..4092].copy_from_slice(&0u32.to_be_bytes());
        dir_entry(&mut b5, 64, 201, "v5.txt", true);
        v5_crc(&mut b5);
        assert!(crate::discover::probe::xcrc(&b5, 4));
        let mut cat = Catalog::new(&src, 256, "XFS", "quick-encoded", &targets);
        f5.directory(&mut cat, 256, &b5, true).unwrap();
        assert_eq!(cat.link_of(201).unwrap().1, "v5.txt");
        let mut bad = b5.clone();
        bad[100] ^= 1;
        let mut cat = Catalog::new(&src, 256, "XFS", "quick", &targets);
        f5.directory(&mut cat, 256, &bad, true).unwrap();
        assert!(cat.link_of(201).is_none());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn v4_directory_blocks_are_shared_only_by_the_same_owner() {
        let src = Source::fixture(&[0; 4096]);
        let fs = test_fs(&src);
        let ext = [(0, 0, 4096)];
        src.budget.restrict(8192, 4);
        assert!(fs.dir_block(12, &ext, 0).is_some());
        assert!(fs.dir_block(99, &ext, 0).is_none());
        assert!(fs.dir_block(12, &ext, 0).is_some());
        assert!(fs.dir_block(12, &ext, 0).is_none());
        assert!(src.budget.check().is_err());
    }

    #[test]
    fn indexed_directory_walks_leaf_to_data_block() {
        let first = (1u64 << 35) / 4096;
        let mut image = vec![0u8; 3 * 4096];
        let data_phys = 0usize;
        let leaf_phys = 8192usize;
        // 数据块在逻辑块 1，即文件偏移 4096。
        let db = &mut image[4096..8192];
        db[..4].copy_from_slice(b"XD2D");
        dir_entry(db, 16, 101, "leaf.txt", false);
        // 叶块位于逻辑块 first，条目地址为 1*4096+16 = 4112 字节。
        let leaf = &mut image[leaf_phys..leaf_phys + 4096];
        leaf[8..10].copy_from_slice(&0xd2ffu16.to_be_bytes());
        leaf[12..14].copy_from_slice(&1u16.to_be_bytes());
        leaf[16..20].copy_from_slice(&0u32.to_be_bytes());
        leaf[20..24].copy_from_slice(&((4096 + 16u32) / 8).to_be_bytes());
        let (path, src) = temp_source("indexed", &image);
        let f = test_fs(&src);
        let targets = HashMap::new();
        let ext = vec![(0, data_phys, 8192), (first, leaf_phys, 4096)];
        let mut cat = Catalog::new(&src, 256, "XFS", "quick", &targets);
        f.indexed(&mut cat, 256, &ext, true).unwrap();
        assert_eq!(cat.link_of(101).unwrap().1, "leaf.txt");
        assert!(cat.link_of(101).unwrap().2);
        // 叶块损坏时无结果。
        let mut bad = image;
        bad[leaf_phys + 8] ^= 1;
        let (path2, src2) = temp_source("indexed-bad", &bad);
        let f2 = test_fs(&src2);
        let mut cat = Catalog::new(&src2, 256, "XFS", "quick", &targets);
        f2.indexed(&mut cat, 256, &ext, true).unwrap();
        assert!(cat.link_of(101).is_none());
        let _ = fs::remove_file(path);
        let _ = fs::remove_file(path2);
    }

    #[test]
    fn extents_decode_inline_and_bmbt_records_and_reject_bad_flags() {
        let mut image = vec![0u8; 256 * 4096];
        // BMAP 叶块位于物理块 5，包含一个映射到 fsb=7 的 2 块 extent。
        let bmbt = &mut image[5 * 4096..6 * 4096];
        bmbt[..4].copy_from_slice(b"BMAP");
        bmbt[4..6].copy_from_slice(&0u16.to_be_bytes());
        bmbt[6..8].copy_from_slice(&1u16.to_be_bytes());
        let a = 3u64 << 9;
        let b = 2u64 | (7u64 << 21);
        bmbt[24..32].copy_from_slice(&a.to_be_bytes());
        bmbt[32..40].copy_from_slice(&b.to_be_bytes());
        let (path, src) = temp_source("extents", &image);
        let f = test_fs(&src);
        let mut rec = vec![0u8; 16];
        let a = 9u64 << 9;
        let b = 2u64 | (5u64 << 21);
        rec[..8].copy_from_slice(&a.to_be_bytes());
        rec[8..16].copy_from_slice(&b.to_be_bytes());
        let out = f.extents(&rec, 2, 1).unwrap();
        assert_eq!(out, vec![(9, 5 * 4096, 8192)]);
        assert!(f.extents(&rec, 2, 2).is_none());
        let mut sparse = rec.clone();
        let a = (9u64 << 9) | (1u64 << 63);
        sparse[..8].copy_from_slice(&a.to_be_bytes());
        assert!(f.extents(&sparse, 2, 1).is_none());
        // 超过 AG 边界。
        let mut outside = vec![0u8; 16];
        let a = 9u64 << 9;
        let b = 2u64 | (255u64 << 21);
        outside[..8].copy_from_slice(&a.to_be_bytes());
        outside[8..16].copy_from_slice(&b.to_be_bytes());
        assert!(f.extents(&outside, 2, 1).is_none());

        // BMBT 根节点指向 BMAP 叶块。
        let mut root = vec![0u8; 20];
        root[0..2].copy_from_slice(&1u16.to_be_bytes());
        root[2..4].copy_from_slice(&1u16.to_be_bytes());
        root[12..20].copy_from_slice(&5u64.to_be_bytes());
        let out = f.extents(&root, 3, 1).unwrap();
        assert_eq!(out, vec![(3, 7 * 4096, 8192)]);
        // 错误的 BMAP 魔数被拒绝。
        let mut bad = image.clone();
        bad[5 * 4096] ^= 1;
        let (path_bad, src_bad) = temp_source("extents-bad", &bad);
        let f_bad = test_fs(&src_bad);
        assert!(f_bad.extents(&root, 3, 1).is_none());

        // v5 BMA3 叶块带 CRC。
        let mut image5 = vec![0u8; 256 * 4096];
        let b5 = &mut image5[5 * 4096..6 * 4096];
        b5[..4].copy_from_slice(b"BMA3");
        b5[4..6].copy_from_slice(&0u16.to_be_bytes());
        b5[6..8].copy_from_slice(&1u16.to_be_bytes());
        let a5 = 3u64 << 9;
        let b5v = 2u64 | (7u64 << 21);
        b5[72..80].copy_from_slice(&a5.to_be_bytes());
        b5[80..88].copy_from_slice(&b5v.to_be_bytes());
        let c = crc(crc(crc(!0, &b5[..64]), &[0; 4]), &b5[68..]);
        b5[64..68].copy_from_slice(&(!c).to_le_bytes());
        let (path5, src5) = temp_source("extents-v5", &image5);
        let f5 = Fs {
            v5: true,
            ..test_fs(&src5)
        };
        let out = f5.extents(&root, 3, 1).unwrap();
        assert_eq!(out, vec![(3, 7 * 4096, 8192)]);
        let mut bad5 = image5;
        bad5[5 * 4096 + 72] ^= 1;
        let (path6, src6) = temp_source("extents-v5bad", &bad5);
        let f6 = Fs {
            v5: true,
            ..test_fs(&src6)
        };
        assert!(f6.extents(&root, 3, 1).is_none());
        let _ = fs::remove_file(path);
        let _ = fs::remove_file(path_bad);
        let _ = fs::remove_file(path5);
        let _ = fs::remove_file(path6);
    }
}
