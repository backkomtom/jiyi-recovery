use super::*;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

struct Bitmap {
    group: usize,
    bytes: Rc<[u8]>,
}

struct BitmapCache {
    slots: Vec<RefCell<Bitmap>>,
    bytes: usize,
}

impl BitmapCache {
    fn new(groups: usize, bits: usize) -> Self {
        let slots = (0..groups.min(1024))
            .map(|_| {
                RefCell::new(Bitmap {
                    group: usize::MAX,
                    bytes: Rc::default(),
                })
            })
            .collect();
        Self {
            slots,
            bytes: bits.div_ceil(8),
        }
    }

    fn get(&self, src: &Source, group: usize, offset: Option<usize>) -> io::Result<Rc<[u8]>> {
        let mut slot = self.slots[group % self.slots.len()].borrow_mut();
        if slot.group != group {
            let bytes = match offset {
                Some(at) => src.read(at, self.bytes)?.into(),
                None => Rc::default(),
            };
            *slot = Bitmap { group, bytes };
        }
        // Directory entries can refer to another group in the same cache slot.
        // Keep the current inode map valid until its table has been processed.
        Ok(Rc::clone(&slot.bytes))
    }
}

struct Group {
    table: usize,
    initialized: usize,
    block_map: Option<usize>,
    inode_map: Option<usize>,
}
struct Fs<'a> {
    src: &'a Source,
    bs: usize,
    first: usize,
    total: usize,
    bpg: usize,
    ipg: usize,
    stride: usize,
    groups: Vec<Group>,
    blocks: BitmapCache,
    inodes: BitmapCache,
    journal: usize,
    seed: Option<u32>,
    sparse_skipped: std::cell::Cell<u64>,
}
const CRC32C_TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut v = i as u32;
        let mut n = 0;
        while n < 8 {
            v = (v >> 1) ^ if v & 1 != 0 { 0x82f63b78 } else { 0 };
            n += 1;
        }
        table[i] = v;
        i += 1;
    }
    table
};
fn crc32c(mut value: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        value = (value >> 8) ^ CRC32C_TABLE[((value as u8) ^ b) as usize];
    }
    value
}
fn bit(bits: &[u8], n: usize) -> bool {
    bits.get(n / 8).is_none_or(|x| x & (1 << (n % 8)) != 0)
}
impl<'a> Fs<'a> {
    fn load(src: &'a Source, metadata: bool) -> Result<Self> {
        let mut copies = discover::probe::ext_copies(&src.file, src.base as u64, src.size as u64);
        let (offset, h) = copies
            .next()
            .ok_or("未找到有效的 ext2/3/4 主或备份超级块")?;
        let inc = le(&h, 96);
        if inc & 0x10010 != 0 || le(&h, 100) & 0x200 != 0 || le(&h, 228) != 0 {
            return Err("加密、外置日志或 bigalloc 分区暂仅支持全盘深度扫描".into());
        }
        if inc & 0x10 != 0 || le(&h, 24) > 2 {
            return Err("不支持的 ext4 块组布局".into());
        }
        let bs = 1024 << le(&h, 24);
        let first = le(&h, 20);
        let bpg = le(&h, 32);
        let ipg = le(&h, 40);
        let stride = if le(&h, 76) == 0 { 128 } else { u16le(&h, 88) };
        let large = inc & 128 != 0;
        let total = le(&h, 4) + if large { le(&h, 336) << 32 } else { 0 };
        let desc = if large { u16le(&h, 254) } else { 32 };
        if total > src.size / bs
            || first > 1
            || total <= first
            || !(1..=bs * 8).contains(&bpg)
            || !(1..=bs * 8).contains(&ipg)
            || !(128..=bs).contains(&stride)
            || !bs.is_multiple_of(stride)
            || !(32..=bs).contains(&desc)
            || large && desc < 64
        {
            return Err("ext4 超级块或镜像长度异常".into());
        }
        let count = (total - first).div_ceil(bpg);
        if count > 256 * MIB / bs {
            return Err("位图过大，请选择全盘深度扫描".into());
        }
        let table_blocks = (ipg * stride).div_ceil(bs);
        if table_blocks + 2 > total / count {
            return Err("ext4 组位图和 inode 表总长度超过卷范围".into());
        }
        let seed = if le(&h, 100) & 0x400 == 0 {
            None
        } else {
            if crc32c(!0, &h[..1020]) != le(&h, 1020) as u32 {
                return Err("ext4 超级块校验失败，请使用全盘深度扫描".into());
            }
            Some(if inc & 0x2000 != 0 {
                le(&h, 624) as u32
            } else {
                crc32c(!0, &h[104..120])
            })
        };
        let mut tables = vec![if offset == 1024 {
            (first + 1) * bs
        } else {
            offset as usize + bs
        }];
        let mut groups = Vec::new();
        // flex_bg allows locating metadata in a neighbouring group. Check the
        // actual block intervals rather than assuming fixed group boundaries.
        let mut occupied = BTreeMap::new();
        for i in 0..count {
            let valid = |d: &[u8]| {
                let addr = |k| le(d, k) + if large { le(d, k + 32) << 32 } else { 0 };
                if !(1..total).contains(&addr(0))
                    || !(1..total).contains(&addr(4))
                    || !(1..total).contains(&addr(8))
                    || addr(8) + table_blocks > total
                    || addr(0) == addr(4)
                {
                    return false;
                }
                if let Some(seed) = seed {
                    let c = crc32c(seed, &(i as u32).to_le_bytes());
                    let c = crc32c(crc32c(crc32c(c, &d[..30]), &[0, 0]), &d[32..]);
                    return c as u16 as usize == u16le(d, 30);
                }
                if le(&h, 100) & 0x10 != 0 {
                    let mut crc = 0xffffu16;
                    for byte in h[104..120]
                        .iter()
                        .chain(&(i as u32).to_le_bytes())
                        .chain(&d[..30])
                        .chain(&d[32..])
                    {
                        crc ^= *byte as u16;
                        for _ in 0..8 {
                            crc = (crc >> 1) ^ if crc & 1 != 0 { 0xa001 } else { 0 }
                        }
                    }
                    return crc as usize == u16le(d, 30);
                }
                true
            };
            let mut index = 0;
            let d = loop {
                src.budget.check()?;
                if index == tables.len() {
                    let (pos, _) = copies
                        .find(|(_, alt)| {
                            alt[104..120] == h[104..120]
                                && alt[20..44] == h[20..44]
                                && alt[92..104] == h[92..104]
                                && alt[254..256] == h[254..256]
                        })
                        .ok_or("ext 块组描述符及备份均无法验证")?;
                    tables.push(pos as usize + bs)
                }
                if let Some(d) = tables[index]
                    .checked_add(i * desc)
                    .and_then(|p| src.read(p, desc).ok())
                    .filter(|d| valid(d))
                {
                    break d;
                }
                index += 1;
            };
            let addr = |k| le(&d, k) + if large { le(&d, k + 32) << 32 } else { 0 };
            let table = addr(8);
            for (start, count) in [(table, table_blocks), (addr(0), 1), (addr(4), 1)] {
                let end = start + count;
                if occupied
                    .range(..end)
                    .next_back()
                    .is_some_and(|(_, &prior_end)| prior_end > start)
                {
                    return Err("ext4 组位图或 inode 表重叠".into());
                }
                occupied.insert(start, end);
            }
            let flags = u16le(&d, 18);
            let block_map = (flags & 2 == 0).then_some(addr(0) * bs);
            groups.push(Group {
                table,
                initialized: if seed.is_some() {
                    ipg.saturating_sub(u16le(&d, 28))
                } else {
                    ipg
                },
                block_map,
                inode_map: (flags & 1 == 0).then_some(addr(4) * bs),
            })
        }
        Ok(Self {
            src,
            bs,
            first,
            total,
            bpg,
            ipg,
            stride,
            groups,
            sparse_skipped: Default::default(),
            // Free-space carving needs one block bitmap. Metadata scans cache
            // at most 4 MiB each for the two kinds of allocation bitmap.
            blocks: BitmapCache::new(if metadata { count } else { 1 }, bpg),
            inodes: BitmapCache::new(if metadata { count } else { 1 }, ipg),
            journal: le(&h, 224),
            seed,
        })
    }
    fn valid_inode(&self, id: usize, node: &[u8]) -> bool {
        let Some(seed) = self.seed else { return true };
        let seed = crc32c(crc32c(seed, &(id as u32).to_le_bytes()), &node[100..104]);
        let mut bytes = node.to_vec();
        bytes[124..126].fill(0);
        let high = node.len() >= 132 && u16le(node, 128) >= 4;
        if high {
            bytes[130..132].fill(0)
        }
        let hash = crc32c(seed, &bytes) as usize;
        (hash & 65535) == u16le(node, 124) && (!high || (hash >> 16) == u16le(node, 130))
    }
    fn bitmap(&self, group: usize) -> io::Result<Rc<[u8]>> {
        self.blocks
            .get(self.src, group, self.groups[group].block_map)
    }
    fn allocated(&self, b: usize) -> io::Result<bool> {
        if b < self.first || b >= self.total {
            return Ok(true);
        }
        let n = b - self.first;
        Ok(bit(&self.bitmap(n / self.bpg)?, n % self.bpg))
    }
    fn inode(&self, n: usize) -> Option<Vec<u8>> {
        let g = self.groups.get((n - 1) / self.ipg)?;
        self.src
            .read(
                g.table * self.bs + (n - 1) % self.ipg * self.stride,
                self.stride,
            )
            .ok()
    }
    fn skip_sparse(&self) -> Option<()> {
        self.sparse_skipped.set(self.sparse_skipped.get() + 1);
        None
    }
    fn collect(
        &self,
        node: &[u8],
        level: usize,
        out: &mut Vec<(usize, usize)>,
        logical_next: &mut usize,
        budget: &mut usize,
    ) -> Option<()> {
        if level > 5 || u16le(node, 0) != 0xf30a || u16le(node, 6) != level || *budget == 0 {
            return None;
        }
        *budget -= 1;
        let entries = u16le(node, 2);
        if entries > node.len().saturating_sub(12) / 12 {
            return None;
        }
        self.src.budget.probes(entries).ok()?;
        for i in 0..entries {
            let e = node.get(12 + i * 12..24 + i * 12)?;
            if level > 0 {
                let at = le(e, 4) + (u16le(e, 8) << 32);
                if at >= self.total {
                    return None;
                }
                self.collect(
                    &self.src.read(at * self.bs, self.bs).ok()?,
                    level - 1,
                    out,
                    logical_next,
                    budget,
                )?
            } else {
                // ext4 treats exactly 0x8000 as 32768 initialized blocks.
                let encoded = u16le(e, 4);
                let unwritten = encoded > 0x8000;
                let count = if unwritten { encoded - 0x8000 } else { encoded };
                let at = le(e, 8) + (u16le(e, 6) << 32);
                if count == 0
                    || at == 0
                    || at + count > self.total
                    || out.len() > 16384
                    || le(e, 0) < *logical_next
                {
                    return None;
                }
                if unwritten || le(e, 0) > *logical_next {
                    return self.skip_sparse();
                }
                out.push((at * self.bs, count * self.bs));
                *logical_next += count;
            }
        }
        Some(())
    }
    fn pointers(
        &self,
        block: usize,
        depth: usize,
        left: &mut usize,
        seen: &mut HashSet<usize>,
        out: &mut catalog::Runs,
    ) -> Option<()> {
        self.src.budget.probes(1).ok()?;
        if block == 0 {
            return self.skip_sparse();
        }
        if block >= self.total || seen.len() >= 131072 || !seen.insert(block) {
            return None;
        }
        if depth == 0 {
            let n = (*left).min(self.bs);
            catalog::push(out, block * self.bs, n)?;
            *left -= n;
        } else {
            let buf = self.src.read(block * self.bs, self.bs).ok()?;
            for p in buf.chunks_exact(4) {
                if *left == 0 {
                    break;
                }
                self.pointers(le(p, 0), depth - 1, left, seen, out)?;
            }
        }
        Some(())
    }
    fn ranges(&self, node: &[u8]) -> Option<Vec<(usize, usize)>> {
        let size = le(node, 4) + (le(node, 108) << 32);
        if size == 0 || size > self.src.size {
            return None;
        }
        let mut out = vec![];
        if le(node, 32) & 0x80000 == 0 {
            if le(node, 32) & 0x10000804 != 0 {
                return None;
            }
            let mut left = size;
            let mut seen = HashSet::new();
            for i in 0usize..15 {
                if left == 0 {
                    break;
                }
                self.pointers(
                    le(node, 40 + i * 4),
                    i.saturating_sub(11),
                    &mut left,
                    &mut seen,
                    &mut out,
                )?
            }
            return (left == 0).then_some(out);
        }
        self.collect(
            node.get(40..100)?,
            u16le(node, 46),
            &mut out,
            &mut 0,
            &mut 4096,
        )?;
        let mut left = size;
        for (_, n) in &mut out {
            *n = (*n).min(left);
            left -= *n
        }
        out.retain(|&(_, n)| n > 0);
        if left != 0 {
            self.skip_sparse()?;
        }
        Some(out)
    }
}
mod journal;
use journal::{Copies, Tx};

// Free-space carving needs only the current group's block bitmap. Keep the
// open run across group boundaries so a contiguous file can span two groups.
pub fn free_ranges(
    src: &Source,
    start: usize,
) -> Result<impl Iterator<Item = io::Result<(usize, usize)>> + '_> {
    let fs = Fs::load(src, false)?;
    let mut block = fs.first.max(start / fs.bs);
    Ok(std::iter::from_fn(move || {
        let mut begin = None;
        while block < fs.total {
            let group = (block - fs.first) / fs.bpg;
            let bits = match fs.bitmap(group) {
                Ok(bits) => bits,
                Err(err) => {
                    block = fs.total;
                    return Some(Err(err));
                }
            };
            let base = group * fs.bpg + fs.first;
            let end = (base + fs.bpg).min(fs.total);
            while block < end {
                let local = block - base;
                if bit(&bits, local) {
                    if let Some(pos) = begin {
                        return Some(Ok((pos, block * fs.bs)));
                    }
                } else if begin.is_none() {
                    begin = Some(block * fs.bs);
                }
                if bits.is_empty() {
                    block = end;
                } else if local.is_multiple_of(8)
                    && block + 8 <= end
                    && matches!(bits[local / 8], 0 | 255)
                {
                    block += 8;
                } else {
                    block += 1;
                }
            }
        }
        begin.map(|pos| Ok((pos, fs.total * fs.bs)))
    }))
}

mod paths;
use paths::DirectoryIndex;

type Ranges = Vec<(usize, usize)>;

impl Fs<'_> {
    fn live(&self, id: usize) -> io::Result<bool> {
        if id == 0 || id > self.ipg * self.groups.len() {
            return Ok(false);
        }
        let group = (id - 1) / self.ipg;
        let bits = self
            .inodes
            .get(self.src, group, self.groups[group].inode_map)?;
        Ok(!bits.is_empty() && bit(&bits, (id - 1) % self.ipg))
    }

    // Linux may zero i_size and discard the extent tree during unlink. A committed
    // older inode is useful only within the same inode generation and lifetime.
    fn previous_ranges(
        &self,
        id: usize,
        node: &[u8],
        journal: &Copies,
    ) -> Result<Vec<(Ranges, Tx, usize)>> {
        let mut versions = Vec::new();
        let local = (id - 1) % self.ipg;
        let per = self.bs / self.stride;
        let block = self.groups[(id - 1) / self.ipg].table + local / per;
        if let Some(copies) = journal.get(&block) {
            for &(seq, offset) in copies {
                let old = self
                    .src
                    .read(offset + (local % per) * self.stride, self.stride)?;
                if !self.valid_inode(id, &old)
                    || le(&old, 100) != le(node, 100)
                    || u16le(&old, 0) & 0xf000 != u16le(node, 0) & 0xf000
                    || u16le(&old, 26) == 0
                    || le(&old, 20) != 0
                    || le(&old, 16) > le(node, 20)
                    || (node.len() >= 148 && le(node, 144) != 0 && le(node, 144) != le(&old, 144))
                {
                    continue;
                }
                if let Some(ranges) = self.ranges(&old) {
                    let directory = u16le(node, 0) & 0xf000 == 0x4000;
                    if directory || self.data_matches(&ranges, false)? {
                        if versions
                            .iter()
                            .any(|(prior, _, _)| overlaps(prior, &ranges))
                        {
                            continue;
                        }
                        versions.push((ranges, seq, le(&old, 16)));
                        if directory || versions.len() == 8 {
                            break;
                        }
                    }
                }
            }
        }
        Ok(versions)
    }

    // When unlink left no inode to compare against, require independent,
    // checksummed inode and direct directory records in the same transaction.
    fn cleared_file(&self, id: usize, tx: Tx, journal: &Copies) -> Result<Option<Candidate>> {
        let group = &self.groups[(id - 1) / self.ipg];
        let local = (id - 1) % self.ipg;
        if group.inode_map.is_none() || self.seed.is_none() || !tx.verified || self.live(id)? {
            return Ok(None);
        }
        let per = self.bs / self.stride;
        let block = group.table + local / per;
        let Some(copies) = journal.get(&block) else {
            return Ok(None);
        };
        let Some(index) = copies.iter().position(|&(seq, _)| seq == tx) else {
            return Ok(None);
        };
        if !self
            .inode(id)
            .is_some_and(|node| node.iter().all(|&b| b == 0))
        {
            return Ok(None);
        }
        let at = (local % per) * self.stride;
        let old = self.src.read(copies[index].1 + at, self.stride)?;
        if !self.valid_inode(id, &old)
            || u16le(&old, 0) & 0xf000 != 0x8000
            || le(&old, 20) != 0
            || u16le(&old, 26) == 0
            || u16le(&old, 46) != 0
        {
            return Ok(None);
        }
        for &(_, offset) in &copies[..index] {
            let newer = self.src.read(offset + at, self.stride)?;
            if !newer.iter().all(|&b| b == 0)
                && (!self.valid_inode(id, &newer)
                    || le(&newer, 100) != le(&old, 100)
                    || le(&newer, 144) != le(&old, 144)
                    || u16le(&newer, 0) & 0xf000 != 0x8000)
            {
                return Ok(None);
            }
        }
        let Some(ranges) = self.ranges(&old) else {
            return Ok(None);
        };
        if !self.data_matches(&ranges, false)? {
            return Ok(None);
        }
        Ok(Some(Candidate {
            id,
            ranges,
            deleted: 0,
            residual: false,
            journal_only: Some(tx),
            evidence: format!(
                "JBD2 已提交事务 {tx} 的目录与历史 inode 校验通过，当前 inode 已清空，内容需复核"
            ),
        }))
    }

    fn data_matches(&self, ranges: &Ranges, allocated: bool) -> io::Result<bool> {
        for &(p, n) in ranges {
            for block in p / self.bs..(p + n).div_ceil(self.bs) {
                self.src.budget.probes(1)?;
                if self.allocated(block)? != allocated {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    // Never guess a length from a freed block. Only use the leftover first
    // extent to corroborate an independently carved file with a known length.
    fn leftover(&self, node: &[u8]) -> Option<(usize, usize)> {
        if le(node, 32) & 0x80000 == 0
            || u16le(node, 40) != 0xf30a
            || u16le(node, 46) != 0
            || u16le(node, 44) != 4
            || le(node, 52) != 0
        {
            return None;
        }
        let block = le(node, 60) + (u16le(node, 58) << 32);
        let count = u16le(node, 56);
        if block == 0
            || block >= self.total
            || count == 0
            || count > 32768
            || block + count > self.total
        {
            return None;
        }
        Some((block * self.bs, count * self.bs))
    }
}

// A journal holds metadata. Reusing a physical block cannot reconstruct its old bytes.
fn overlaps(a: &Ranges, b: &Ranges) -> bool {
    let mut sorted = a.clone();
    sorted.sort_unstable();
    b.iter().any(|&(start, len)| {
        let i = sorted.partition_point(|&(p, _)| p < start + len);
        i > 0 && sorted[i - 1].0 + sorted[i - 1].1 > start
    })
}

struct Candidate {
    id: usize,
    ranges: Ranges,
    evidence: String,
    deleted: usize,
    residual: bool,
    journal_only: Option<Tx>,
}

pub fn recover(src: &Source, action: &str, targets: &HashMap<usize, usize>) -> Result<()> {
    let lookup = action != "quick";
    let manual = action == "names";
    let only_matches = matches!(action, "link" | "link-free");
    let include_live = lookup && action != "link-free";
    let fs = Fs::load(src, true)?;
    let mut names = DirectoryIndex::default();
    let mut hits = BTreeMap::new();
    let mut history = Vec::new();
    let journal = fs.journal_copies().unwrap_or_default();
    let mut orphan_dirs = HashMap::new();
    let mut remnants = HashMap::new();
    for (index, g) in fs.groups.iter().enumerate() {
        if g.inode_map.is_none() || g.initialized == 0 {
            continue;
        }
        let inodes = fs.inodes.get(src, index, g.inode_map)?;
        let chunk = fs.bs / fs.stride * 64;
        for first in (0..g.initialized).step_by(chunk) {
            let num = (g.initialized - first).min(chunk);
            src.budget.probes(num)?;
            let data = src.read(g.table * fs.bs + first * fs.stride, num * fs.stride)?;
            for (j, node) in data.chunks_exact(fs.stride).enumerate() {
                let local = first + j;
                let id = index * fs.ipg + local + 1;
                let mode = u16le(node, 0) & 0xf000;
                let live = bit(&inodes, local);
                let deleted = le(node, 20);
                if (!live && (deleted == 0 || u16le(node, 26) != 0)) || (id < 11 && id != 2) {
                    continue;
                }
                if mode == 0x4000 && fs.valid_inode(id, node) {
                    let mut ranges = fs.ranges(node);
                    if !live && ranges.is_none() {
                        if let Some((r, _, _)) =
                            fs.previous_ranges(id, node, &journal)?.into_iter().next()
                        {
                            ranges = Some(r);
                        }
                    }
                    if !live {
                        orphan_dirs.insert(id, le(node, 100));
                    }
                    if let Some(blocks) = ranges {
                        let Some(&(blocks_start, _)) = blocks.first() else {
                            continue;
                        };
                        for (base, n) in blocks {
                            for off in (0..n).step_by(fs.bs).take(65536) {
                                src.budget.directory(fs.bs)?;
                                let at = base + off;
                                if live || !fs.allocated(at / fs.bs)? {
                                    let block = src.read(at, fs.bs)?;
                                    if live
                                        || if at == blocks_start {
                                            names.check_owner(&block, id, &fs, le(node, 100))
                                        } else {
                                            names.checksum(&block, id, &fs, le(node, 100))
                                        }
                                    {
                                        // A historical extent identifies an address, not the age of the bytes there.
                                        names.add_block(&block, id, None, &fs)?;
                                        if names.has_parent(id) {
                                            orphan_dirs.remove(&id);
                                        }
                                    }
                                }
                                if let Some(past) = journal.get(&(at / fs.bs)) {
                                    for &(seq, old) in past {
                                        src.budget.directory(fs.bs)?;
                                        let block = src.read(old, fs.bs)?;
                                        if (off == 0
                                            && at == blocks_start
                                            && names.check_owner(&block, id, &fs, le(node, 100)))
                                            || (at != blocks_start
                                                && names.checksum(&block, id, &fs, le(node, 100)))
                                        {
                                            names.add_block(&block, id, Some(seq), &fs)?;
                                        }
                                    }
                                }
                            }
                        }
                    } else if let Some((at, _)) = fs.leftover(node) {
                        if !fs.allocated(at / fs.bs)? {
                            src.budget.directory(fs.bs)?;
                            let block = src.read(at, fs.bs)?;
                            if names.check_owner(&block, id, &fs, le(node, 100)) {
                                names.add_block(&block, id, None, &fs)?;
                                orphan_dirs.remove(&id);
                            }
                        }
                    }
                    continue;
                }
                if mode != 0x8000 || (live && !include_live) {
                    continue;
                }
                if live {
                    // Avoid reading indirect trees for every current file during deep lookup.
                    if if le(node, 32) & 0x80000 == 0 {
                        !targets.contains_key(&(le(node, 40) * fs.bs))
                    } else {
                        u16le(node, 46) != 0
                            || fs
                                .leftover(node)
                                .is_none_or(|(p, _)| !targets.contains_key(&p))
                    } {
                        continue;
                    }
                }
                if !fs.valid_inode(id, node) {
                    continue;
                }
                let mut ranges = fs.ranges(node);
                let mut evidence = if live {
                    "当前文件仍在使用，非删除记录"
                } else {
                    if le(node, 32) & 0x80000 == 0 {
                        "已删除 inode 与传统块指针"
                    } else {
                        "已删除 inode 与 extent"
                    }
                }
                .to_owned();
                let mut residual = false;
                if let Some(r) = &ranges {
                    if !live && !fs.data_matches(r, false)? {
                        ranges = None;
                    }
                }
                if !live {
                    for (prior, seq, modified) in fs.previous_ranges(id, node, &journal)? {
                        if ranges.as_ref().is_some_and(|r| overlaps(r, &prior))
                            || (only_matches && !targets.contains_key(&prior[0].0))
                        {
                            continue;
                        }
                        let additional = ranges.is_some()
                            || history.last().is_some_and(|h: &Candidate| h.id == id);
                        if additional && (!seq.verified || fs.seed.is_none()) {
                            continue;
                        }
                        history.push(Candidate {
                            id,
                            ranges: prior,
                            deleted,
                            residual: false,
                            journal_only: Some(seq),
                            evidence: format!("JBD2 已提交事务 {seq} 与 inode 代次吻合 · 历史版本 · 修改时间戳 {modified}"),
                        });
                        if hits.len() + history.len() > MAX_HITS {
                            return Err("候选数量超过本版上限".into());
                        }
                    }
                }
                if !live && ranges.is_none() && history.last().is_none_or(|h| h.id != id) {
                    if let Some((p, span)) = fs.leftover(node) {
                        if let Some(&n) = targets.get(&p) {
                            if n > 0
                                && n <= span
                                && n <= src.size - p
                                && n.div_ceil(fs.bs) == span / fs.bs
                            {
                                *remnants.entry(p).or_insert(0usize) += 1;
                                ranges = Some(vec![(p, n)]);
                                residual = true;
                                evidence = "残留首块和块数与深扫结果吻合，原名需复核".to_owned();
                            }
                        }
                    }
                }
                let Some(ranges) = ranges else { continue };
                if (only_matches || live) && !targets.contains_key(&ranges[0].0) {
                    continue;
                }
                if residual && !fs.data_matches(&ranges, false)? {
                    continue;
                }
                hits.insert(
                    id,
                    Candidate {
                        id,
                        ranges,
                        evidence,
                        deleted,
                        residual,
                        journal_only: None,
                    },
                );
                if hits.len() + history.len() > MAX_HITS {
                    return Err("候选数量超过本版上限".into());
                }
            }
        }
        let scale = if manual { 2 } else { 1 };
        src.emit(json!({"position":((index+1) as u128 * src.size as u128 / fs.groups.len() as u128) as usize / scale}))?;
    }
    if !orphan_dirs.is_empty() {
        names.find_orphans(&fs, &journal, &mut orphan_dirs, manual)?;
    }
    for (id, tx) in names.logged_files() {
        if hits.contains_key(&id) {
            continue;
        }
        if let Some(file) = fs.cleared_file(id, tx, &journal)? {
            if only_matches && !targets.contains_key(&file.ranges[0].0) {
                continue;
            }
            hits.insert(id, file);
            if hits.len() + history.len() > MAX_HITS {
                return Err("候选数量超过本版上限".into());
            }
        }
    }
    let trash = names.trash(&fs, &mut hits, !only_matches)?;
    let backups = if only_matches {
        HashMap::new()
    } else {
        names.wps_backups(&fs, &mut hits)?
    };
    if hits.len() + history.len() > MAX_HITS {
        return Err("候选数量超过本版上限".into());
    }
    for hit in hits.values().chain(&history) {
        let id = hit.id;
        let at = hit.ranges[0].0;
        let existing = targets.get(&at);
        let length: usize = hit.ranges.iter().map(|&(_, size)| size).sum();
        let contiguous = hit.ranges.windows(2).all(|w| w[0].0 + w[0].1 == w[1].0);
        if hit.residual && remnants.get(&at) != Some(&1) {
            continue;
        }
        let mut info = names.resolve_at(id, hit.journal_only);
        if hit.journal_only.is_some() && hit.deleted != 0 && info.state == "unknown" {
            info = names.resolve(id);
            if info.state != "unknown" {
                info.proof.push_str("，其他时间的名称待核对");
            }
        }
        let allocated = hit.deleted == 0 && hit.journal_only.is_none();
        let trashed = info.apply_trash(&trash, allocated);
        let live = allocated && trashed.is_none();
        if info.state == "unknown" && (live || only_matches || hit.residual) {
            continue;
        }
        let mut ranges = hit.ranges.clone();
        if contiguous && hit.ranges.len() > 1 {
            ranges = vec![(at, length)];
        }
        let mut evidence = hit.evidence.clone();
        if trashed.is_some() {
            evidence.push_str(" · 回收站目录项与 .trashinfo 配对");
        }
        // A carved record already includes the decoded path. Avoid duplicating
        // long paths in the merged candidate's bounded evidence field.
        if existing.is_none() && hit.journal_only.is_none() {
            if let Some(description) = trash.descriptions.get(&id) {
                evidence.push_str(" · ");
                evidence.push_str(description);
            }
        }
        if !info.proof.is_empty() {
            evidence.push_str(" · ");
            evidence.push_str(&info.proof);
        }
        if hit.deleted != 0 || hit.journal_only.is_some() {
            evidence.push_str(" · 数据块空闲");
        }
        let grade = if info.state == "full"
            && !hit.residual
            && hit.journal_only.is_none()
            && !trashed.is_some_and(|s| s.residual)
        {
            "B"
        } else {
            "C"
        };
        let backup = backups.get(&id);
        let row = json!({"name":info.path,"ranges":ranges,"grade":grade,"time":backup.copied().unwrap_or(hit.deleted),
            "why":format!("{evidence} · inode {id}"),"path_state":info.state,"alternates":info.alternates,"raw_names":info.raw_names,
            "current":live,"residual":hit.residual,"match_only":only_matches || (live && backup.is_none()) || hit.residual});
        if let Some(&carved) = existing {
            if contiguous
                && carved < length
                && length - carved <= 4096
                && length <= src.size - at
                && carved > 0
                && src
                    .read(at + carved, length - carved)?
                    .iter()
                    .all(|b| matches!(b, 0 | b' ' | b'\n' | b'\r' | b'\t'))
            {
                // Keep the existing carved bytes and selection, even if a document has trailing padding.
                let mut partial = row;
                partial["ranges"] = json!([[at, carved]]);
                partial["match_only"] = json!(true);
                partial["why"] = json!(format!("{evidence} · inode {id} · 尾部填充未入深扫副本"));
                src.emit(partial)?;
                continue;
            }
        }
        if existing == Some(&length) && contiguous
            || (!only_matches && !live && !hit.residual)
            || backup.is_some()
        {
            src.emit(row)?;
        }
    }
    if fs.sparse_skipped.get() > 0 {
        src.emit(json!({"position":src.size,"sparse_skipped":fs.sparse_skipped.get()}))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn groups(second_table: u8) -> Source {
        let mut data = vec![0; 33 * 1024];
        let sb = &mut data[1024..2048];
        sb[4] = 33;
        sb[20] = 1;
        sb[32] = 16;
        sb[40] = 16;
        sb[56..58].copy_from_slice(&0xef53u16.to_le_bytes());
        for (i, table) in [5, second_table].into_iter().enumerate() {
            let desc = &mut data[2048 + i * 32..];
            desc[0] = 3 + 16 * i as u8;
            desc[4] = 4 + 16 * i as u8;
            desc[8] = table;
        }
        Source::fixture(&data)
    }

    #[test]
    fn gbk_directory_bytes_survive_path_resolution() {
        let src = groups(21);
        let fs = Fs::load(&src, true).unwrap();
        let mut names = DirectoryIndex::default();
        let entry = b"\x0b\0\0\0\x14\0\x0c\x01\xd6\xd0\xce\xc4\xce\xc4\xb5\xb5.txt";
        names.add_block(entry, 2, None, &fs).unwrap();
        let info = names.resolve(11);
        assert_eq!(info.path, "中文文档.txt");
        assert_eq!(info.raw_names[&info.path], "d6d0cec4cec4b5b52e747874");
    }

    #[test]
    fn group_metadata_must_not_overlap_but_can_cross_group_boundaries() {
        for table in [3, 4, 5, 6, 18, 19, 20] {
            let src = groups(table);
            let err = Fs::load(&src, true).err().unwrap();
            assert!(err.to_string().contains("重叠"));
        }
        for table in [7, 16, 21] {
            assert!(Fs::load(&groups(table), false).is_ok());
        }
    }

    #[test]
    fn historical_directory_blocks_are_bound_to_inode_and_generation() {
        let src = groups(21);
        let mut fs = Fs::load(&src, true).unwrap();
        let names = DirectoryIndex::default();
        let mut block = vec![0; fs.bs];
        let tail = fs.bs - 12;
        block[tail..tail + 8].copy_from_slice(&[0, 0, 0, 0, 12, 0, 0, 222]);
        fs.seed = Some(12);
        let seed = crc32c(crc32c(12, &15u32.to_le_bytes()), &3u32.to_le_bytes());
        let sum = crc32c(seed, &block[..tail]);
        block[tail + 8..].copy_from_slice(&sum.to_le_bytes());
        assert!(names.checksum(&block, 15, &fs, 3));
        assert!(!names.checksum(&block, 16, &fs, 3));
        assert!(!names.checksum(&block, 15, &fs, 4));
    }
    #[test]
    fn sparse_and_unwritten_mappings_are_reported() {
        let src = groups(21);
        let fs = Fs::load(&src, true).unwrap();
        let mut leaf = [0u8; 24];
        leaf[..2].copy_from_slice(&0xf30au16.to_le_bytes());
        leaf[2] = 1;
        leaf[20] = 1;
        for (start, len) in [(0, 0x8005u16), (3, 1)] {
            leaf[12] = start;
            leaf[16..18].copy_from_slice(&len.to_le_bytes());
            let mut runs = vec![];
            assert!(fs.collect(&leaf, 0, &mut runs, &mut 0, &mut 1).is_none());
            assert!(runs.is_empty());
        }
        assert_eq!(fs.sparse_skipped.get(), 2);
    }
    #[test]
    fn extent_progress_is_linear_and_continues_across_leaves() {
        let src = groups(21);
        let fs = Fs::load(&src, true).unwrap();
        src.budget.restrict(MIB, 16384);
        let mut leaf = vec![0; 12 + 16384 * 12];
        leaf[..2].copy_from_slice(&0xf30au16.to_le_bytes());
        leaf[2..4].copy_from_slice(&16384u16.to_le_bytes());
        for (i, entry) in leaf[12..].chunks_exact_mut(12).enumerate() {
            entry[..4].copy_from_slice(&(i as u32).to_le_bytes());
            entry[4] = 1;
            entry[8] = 1;
        }
        let mut out = Vec::new();
        let mut logical = 0;
        fs.collect(&leaf, 0, &mut out, &mut logical, &mut 1)
            .unwrap();
        assert_eq!((out.len(), logical), (16384, 16384));
        assert!(src.budget.probes(1).is_err());
        let src = groups(21);
        let fs = Fs::load(&src, true).unwrap();
        leaf[2..4].copy_from_slice(&1u16.to_le_bytes());
        assert!(fs
            .collect(&leaf, 0, &mut out, &mut logical, &mut 1)
            .is_none());
        leaf[12..16].copy_from_slice(&16384u32.to_le_bytes());
        fs.collect(&leaf, 0, &mut out, &mut logical, &mut 1)
            .unwrap();
        assert_eq!(logical, 16385);
    }
}
