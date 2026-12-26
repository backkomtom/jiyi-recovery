//! Single-device CRC32C Btrfs, SINGLE and DUP. Walk system chunks, chunk
//! tree, roots and fs/subvolume trees. Backup roots provide historical rows.
//! quick-encoded opts into codec::Part data; quick never exports
//! compressed bytes. Skip holes, preallocation, unknown codecs and stale trees.
use super::*;
use catalog::Catalog;
use std::collections::{BTreeMap, HashSet};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chunk {
    primary: usize,
    alternate: Option<usize>,
    size: usize,
}
struct Fs<'a> {
    src: &'a Source,
    sb: &'a [u8],
    chunks: BTreeMap<usize, Chunk>,
    node: usize,
    sector: usize,
}
impl Fs<'_> {
    fn chunk(&self, start: usize, data: &[u8]) -> Result<Chunk> {
        if data.len() < 80 {
            return Err("Btrfs 块映射截断".into());
        }
        let flags = wide(data, 24);
        let count = u16le(data, 44);
        let size = wide(data, 0);
        let at = wide(data, 56);
        if !matches!((flags & !7, count), (0, 1) | (32, 2))
            || data.len() < 48 + 32 * count
            || wide(data, 48) != wide(self.sb, 201)
        {
            return Err("仅支持 Btrfs 单设备 SINGLE / DUP 布局".into());
        }
        if size == 0 || size > self.src.size.saturating_sub(at) || start.checked_add(size).is_none()
        {
            return Err("Btrfs 块映射越界".into());
        }
        let alternate = if count == 2 {
            let second = wide(data, 88);
            if wide(data, 80) != wide(self.sb, 201)
                || size > self.src.size.saturating_sub(second)
                || second.abs_diff(at) < size
            {
                return Err("Btrfs DUP 副本映射无效".into());
            }
            Some(second)
        } else {
            None
        };
        Ok(Chunk {
            primary: at,
            alternate,
            size,
        })
    }
    fn pos(&self, logical: usize, n: usize) -> Option<usize> {
        let (&start, chunk) = self.chunks.range(..=logical).next_back()?;
        let delta = logical - start;
        (n != 0 && n <= chunk.size.saturating_sub(delta)).then(|| chunk.primary + delta)
    }
    fn alternate(&self, logical: usize) -> Option<usize> {
        let (&start, chunk) = self.chunks.range(..=logical).next_back()?;
        let delta = logical - start;
        if delta >= chunk.size {
            return None;
        }
        Some(chunk.alternate? + delta)
    }
    fn tree(
        &self,
        root: usize,
        mut visit: impl FnMut(usize, u8, usize, &[u8], usize) -> Result<()>,
    ) -> Result<()> {
        let mut stack = vec![(root, None, None)];
        let mut seen = HashSet::new();
        while let Some((addr, level, generation)) = stack.pop() {
            if seen.len() > 524288 || !seen.insert(addr) {
                return Err("Btrfs 树过大或循环".into());
            }
            let pos = self.pos(addr, self.node).ok_or("Btrfs 树地址无映射")?;
            let read_node = |pos| -> Result<_> {
                let b = self.src.read(pos, self.node)?;
                let depth = b[100];
                let n = le(&b, 96);
                let width = if depth == 0 { 25 } else { 33 };
                if !discover::probe::crc(!0, &b[32..]) != le(&b, 0) as u32
                    || wide(&b, 48) != addr
                    || depth > 8
                    || level.is_some_and(|v| v != depth)
                    || generation.is_some_and(|g| g != wide(&b, 80))
                    || n > (self.node - 101) / width
                    || b[32..48] != self.sb[32..48]
                {
                    return Err("Btrfs 树块校验失败".into());
                }
                if depth == 0 {
                    let mut end = self.node;
                    for entry in b[101..].chunks_exact(width).take(n) {
                        let offset = 101 + le(entry, 17);
                        if offset < 101 + n * width || offset > end || le(entry, 21) > end - offset
                        {
                            return Err("Btrfs 叶子项越界".into());
                        }
                        end = offset;
                    }
                }
                Ok((pos, b, depth, n, width))
            };
            // Never visit a partially validated leaf before retrying DUP.
            let (pos, b, depth, n, width) =
                read_node(pos).or_else(|error| match self.alternate(addr) {
                    Some(second) => read_node(second),
                    None => Err(error),
                })?;
            self.src.budget.probes(n)?;
            if depth != 0 {
                if stack.len() + n > 32768 {
                    return Err("Btrfs 树分支过多".into());
                }
                for entry in b[101..].chunks_exact(width).take(n).rev() {
                    stack.push((wide(entry, 17), Some(depth - 1), Some(wide(entry, 25))))
                }
                continue;
            }
            for entry in b[101..].chunks_exact(width).take(n) {
                let offset = 101 + le(entry, 17);
                let len = le(entry, 21);
                visit(
                    wide(entry, 0),
                    entry[8],
                    wide(entry, 9),
                    &b[offset..offset + len],
                    pos + offset,
                )?
            }
        }
        Ok(())
    }
    fn roots(&self, root: usize) -> Result<BTreeMap<usize, usize>> {
        let mut roots = BTreeMap::new();
        self.tree(root, |id, kind, _, data, _| {
            if kind == 132
                && (id == 5 || (256..usize::MAX - 255).contains(&id))
                && data.len() >= 239
                && le(data, 216) > 0
            {
                if roots.len() >= 1024 {
                    return Err("Btrfs 子卷过多".into());
                }
                roots.insert(id, wide(data, 176));
            }
            Ok(())
        })?;
        Ok(roots)
    }
    fn extent(
        &self,
        b: &[u8],
        pos: usize,
        remaining: usize,
    ) -> Option<((usize, usize), codec::Part)> {
        if b.len() < 21 || remaining == 0 || b[16] > 3 || b[17..20] != [0; 3] {
            return None;
        }
        let ram = wide(b, 8);
        let (at, stored, skip, n) = match b[20] {
            0 => (pos + 21, b.len() - 21, 0, ram),
            1 if b.len() >= 53 && wide(b, 21) != 0 => {
                let stored = wide(b, 29);
                (
                    self.pos(wide(b, 21), stored)?,
                    stored,
                    wide(b, 37),
                    wide(b, 45),
                )
            }
            _ => return None,
        };
        let alternate = if b[20] == 1 {
            self.alternate(wide(b, 21))
        } else {
            None
        };
        let n = n.min(remaining);
        if n == 0 || n > ram.saturating_sub(skip) {
            return None;
        }
        if b[16] == 0 {
            if n > stored.saturating_sub(skip) {
                return None;
            }
            Some((
                (at + skip, n),
                codec::Part(
                    0,
                    n as u64,
                    0,
                    n as u64,
                    0,
                    alternate.map(|at| (at + skip) as u64),
                ),
            ))
        } else if stored > 0 && stored <= 262144 && ram <= 131072 {
            Some((
                (at, stored),
                codec::Part(
                    b[16],
                    ram as u64,
                    skip as u64,
                    n as u64,
                    self.sector as u64,
                    alternate.map(|p| p as u64),
                ),
            ))
        } else {
            None
        }
    }
}
#[derive(Default)]
struct FileItem {
    id: usize,
    size: usize,
    time: u64,
    received: usize,
    runs: catalog::Runs,
    parts: Vec<codec::Part>,
    invalid: bool,
}
impl FileItem {
    fn finish(&self, cat: &mut Catalog, current: bool) -> Result<()> {
        if self.invalid || self.size == 0 || self.received != self.size {
            return Ok(());
        }
        let compressed = self.parts.iter().any(|v| v.0 != 0);
        let why = if compressed {
            "压缩数据区段，恢复时解压"
        } else {
            "文件树与区段映射"
        };
        cat.encoded(
            self.id as u64,
            self.time,
            current,
            self.runs.clone(),
            why,
            if compressed || self.parts.iter().any(|p| p.5.is_some()) {
                &self.parts
            } else {
                &[]
            },
        )
    }
}
pub fn recover(
    src: &Source,
    sb: &[u8],
    action: &str,
    targets: &HashMap<usize, usize>,
) -> Result<()> {
    if sb.len() != 4096
        || !(97..=2048).contains(&le(sb, 160))
        || !(4096..=65536).contains(&le(sb, 148))
        || !le(sb, 148).is_power_of_two()
    {
        return Err("Btrfs 超级块参数异常".into());
    }
    if wide(sb, 136) != 1 {
        return Err("Btrfs 多设备卷暂不支持".into());
    }
    let mut fs = Fs {
        src,
        sb,
        chunks: BTreeMap::new(),
        node: le(sb, 148),
        sector: le(sb, 144),
    };
    let mut sys = &sb[811..811 + le(sb, 160)];
    while !sys.is_empty() {
        if sys.len() < 97 || sys[8] != 228 {
            return Err("Btrfs 系统块记录异常".into());
        }
        let logical = wide(sys, 9);
        let entry = fs.chunk(logical, &sys[17..])?;
        fs.chunks.insert(logical, entry);
        sys = &sys[65 + 32 * u16le(sys, 61)..]
    }
    let mut chunks = BTreeMap::new();
    fs.tree(wide(sb, 88), |_, kind, logical, d, _| {
        if kind == 228 {
            if chunks.len() > 131072 {
                return Err("Btrfs 映射过多".into());
            }
            chunks.insert(logical, fs.chunk(logical, d)?);
        }
        Ok(())
    })?;
    fs.chunks.extend(chunks);
    let mut roots = vec![wide(sb, 80)];
    for i in 0..4 {
        let at = wide(sb, 2859 + i * 168);
        if at != 0 && !roots.contains(&at) {
            roots.push(at)
        }
    }
    let mut seen = HashSet::new();
    let mut trees = HashSet::new();
    let mut visits = 0usize;
    let mut unsupported = 0u64;
    let mut valid_root = false;
    let total = roots.len();
    for (generation, root) in roots.into_iter().enumerate() {
        src.emit(json!({"position":src.size/total*generation}))?;
        let live = generation == 0;
        let subs = match fs.roots(root) {
            Ok(s) if !s.is_empty() => s,
            _ => continue,
        };
        valid_root = true;
        for (sub, tree) in subs {
            // A snapshot can reuse an entire tree under another subvolume.
            // Walk identical roots only once; shared child nodes of different
            // snapshots still count towards this source's metadata budget.
            if !trees.insert(tree) {
                continue;
            }
            let mut cat = Catalog::new(src, 256, "Btrfs", action, targets);
            let result = fs.tree(tree, |parent, kind, _, mut d, _| {
                visits += 1;
                if visits > 32_000_000 {
                    return Err("Btrfs 目录索引过大".into());
                }
                if matches!(kind, 84 | 96) {
                    src.budget.directory(d.len())?;
                    while d.len() >= 30 {
                        let n = u16le(d, 27);
                        let len = 30 + n + u16le(d, 25);
                        if len > d.len() {
                            break;
                        }
                        if d[8] == 1 {
                            cat.link(wide(d, 0) as u64, parent as u64, &d[30..30 + n], live)?
                        }
                        d = &d[len..]
                    }
                }
                Ok(())
            });
            if result.is_err() && !live {
                src.budget.check()?;
                continue;
            }
            result?;
            let mut file = FileItem::default();
            fs.tree(tree, |id, kind, offset, d, pos| {
                if id != file.id {
                    file.finish(&mut cat, live)?;
                    file = FileItem {
                        id,
                        ..FileItem::default()
                    }
                }
                if kind == 1
                    && d.len() >= 160
                    && le(d, 52) & 0xf000 == 0x8000
                    && wide(d, 16) <= src.size
                {
                    if seen.len() >= 1_000_000 {
                        return Err("Btrfs 文件索引达到上限".into());
                    }
                    if seen.insert((sub, id)) {
                        file.size = wide(d, 16);
                        file.time = wide(d, 136) as u64
                    }
                }
                if kind == 108 && file.size > 0 && !file.invalid {
                    if d.len() >= 21 && (d[16] > 3 || d[16] != 0 && action == "quick") {
                        unsupported += 1
                    }
                    if file.runs.len() >= 16384 || offset != file.received {
                        file.invalid = true
                    } else if let Some((range, part)) = fs.extent(d, pos, file.size - file.received)
                    {
                        file.received += part.3 as usize;
                        file.runs.push(range);
                        file.parts.push(part)
                    } else {
                        file.invalid = true
                    }
                }
                Ok(())
            })?;
            file.finish(&mut cat, live)?;
        }
    }
    if !valid_root {
        return Err("Btrfs 当前与备份根均无法识别".into());
    }
    if unsupported > 0 {
        src.emit(json!({"position":src.size,"skipped_extents":unsupported,"reason":"此调用或压缩格式不支持解码，跳过相关文件"}))?
    } else {
        src.emit(json!({"position":src.size}))?
    }
    Ok(())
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
            "jiyi-btrfs-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&path, data).unwrap();
        let file = File::open(&path).unwrap();
        let src = Source::new(Disk::Raw(file), 0, data.len());
        (path, src)
    }
    fn fsid_sb() -> Vec<u8> {
        let mut sb = vec![0u8; 4096];
        sb[32..48].copy_from_slice(&[0xaa; 16]);
        sb[201..209].copy_from_slice(&1u64.to_le_bytes());
        sb
    }
    fn fs<'a>(src: &'a Source, sb: &'a [u8], chunks: BTreeMap<usize, (usize, usize)>) -> Fs<'a> {
        Fs {
            src,
            sb,
            chunks: chunks
                .into_iter()
                .map(|(start, (primary, size))| {
                    (
                        start,
                        Chunk {
                            primary,
                            alternate: None,
                            size,
                        },
                    )
                })
                .collect(),
            node: 16384,
            sector: 4096,
        }
    }
    fn chunk_rec(size: usize, flags: usize, count: u16, devid: u64, at: usize) -> Vec<u8> {
        let mut d = vec![0u8; 48 + 32 * count as usize];
        d[0..8].copy_from_slice(&(size as u64).to_le_bytes());
        d[24..32].copy_from_slice(&(flags as u64).to_le_bytes());
        d[44..46].copy_from_slice(&count.to_le_bytes());
        d[48..56].copy_from_slice(&devid.to_le_bytes());
        d[56..64].copy_from_slice(&(at as u64).to_le_bytes());
        d
    }
    fn extent_rec(codec: u8, ram: u64) -> Vec<u8> {
        let mut b = vec![0u8; 53];
        b[8..16].copy_from_slice(&ram.to_le_bytes());
        b[16] = codec;
        b
    }
    fn recalc_node(b: &mut [u8]) {
        let c = discover::probe::crc(!0, &b[32..]);
        b[0..4].copy_from_slice(&(!c).to_le_bytes());
    }
    fn leaf_node(bytenr: u64, gen: u64, items: &[(u64, u8, u64, &[u8])]) -> Vec<u8> {
        let mut b = vec![0u8; 16384];
        b[32..48].copy_from_slice(&[0xaa; 16]);
        b[48..56].copy_from_slice(&bytenr.to_le_bytes());
        b[80..88].copy_from_slice(&gen.to_le_bytes());
        b[96..100].copy_from_slice(&(items.len() as u32).to_le_bytes());
        b[100] = 0;
        let mut end = b.len();
        for (i, (id, kind, offset, data)) in items.iter().enumerate() {
            end -= data.len();
            b[end..end + data.len()].copy_from_slice(data);
            let e = &mut b[101 + i * 25..101 + (i + 1) * 25];
            e[0..8].copy_from_slice(&id.to_le_bytes());
            e[8] = *kind;
            e[9..17].copy_from_slice(&offset.to_le_bytes());
            e[17..21].copy_from_slice(&((end - 101) as u32).to_le_bytes());
            e[21..25].copy_from_slice(&(data.len() as u32).to_le_bytes());
        }
        recalc_node(&mut b);
        b
    }
    #[test]
    fn chunk_mapping_accepts_single_and_dup_only() {
        let (_path, src) = temp_source("chunks", &vec![0u8; 1 << 17]);
        let sb = fsid_sb();
        let f = fs(&src, &sb, BTreeMap::new());
        let single = chunk_rec(65536, 0, 1, 1, 4096);
        assert_eq!(
            f.chunk(0, &single).unwrap(),
            Chunk {
                primary: 4096,
                alternate: None,
                size: 65536
            }
        );
        let mut dup = chunk_rec(32768, 32, 2, 1, 8192);
        assert!(f.chunk(0, &dup).is_err());
        dup[80..88].copy_from_slice(&1u64.to_le_bytes());
        dup[88..96].copy_from_slice(&65536u64.to_le_bytes());
        assert_eq!(
            f.chunk(0, &dup).unwrap(),
            Chunk {
                primary: 8192,
                alternate: Some(65536),
                size: 32768
            }
        );
        // 不支持的 RAID profile 或条带数量。
        assert!(f.chunk(0, &chunk_rec(65536, 64, 1, 1, 4096)).is_err());
        assert!(f.chunk(0, &chunk_rec(65536, 0, 2, 1, 4096)).is_err());
        assert!(f.chunk(0, &chunk_rec(0, 0, 1, 1, 4096)).is_err());
        assert!(f.chunk(0, &chunk_rec(65536, 0, 1, 2, 4096)).is_err());
        assert!(f.chunk(0, &chunk_rec(65536, 0, 1, 1, 1 << 17)).is_err());
        assert!(f.chunk(0, &[0u8; 40]).is_err());
    }

    #[test]
    fn positions_and_extents_decode_raw_and_compressed_plans() {
        let (path, src) = temp_source("extents", &vec![0u8; 1 << 17]);
        let sb = fsid_sb();
        let mut chunks = BTreeMap::new();
        chunks.insert(0usize, (4096usize, 65536usize));
        chunks.insert(100_000, (70_000, 1000));
        let f = fs(&src, &sb, chunks);
        assert_eq!(f.pos(0, 10), Some(4096));
        assert_eq!(f.pos(100, 10), Some(4196));
        assert_eq!(f.pos(100_500, 500), Some(70_500));
        assert_eq!(f.pos(100_500, 501), None);
        assert_eq!(f.pos(200_000, 1), None);
        assert_eq!(f.pos(0, 0), None);

        // 内联原始 extent：紧跟在 21 字节头后。
        let pos = 4000usize;
        let mut raw = vec![0u8; 21 + 5];
        raw[8..16].copy_from_slice(&5u64.to_le_bytes());
        raw[20] = 0;
        raw[21..].copy_from_slice(b"hello");
        let (range, part) = f.extent(&raw, pos, 5).unwrap();
        assert_eq!(range, (pos + 21, 5));
        assert_eq!(part, codec::Part(0, 5, 0, 5, 0, None));

        // 普通 extent：disk_bytenr 映射后跳过 extent_offset。
        let mut reg = extent_rec(0, 20);
        reg[17..20].copy_from_slice(&[0, 0, 0]);
        reg[20] = 1;
        reg[21..29].copy_from_slice(&1024u64.to_le_bytes());
        reg[29..37].copy_from_slice(&20u64.to_le_bytes());
        reg[37..45].copy_from_slice(&4u64.to_le_bytes());
        reg[45..53].copy_from_slice(&10u64.to_le_bytes());
        let (range, part) = f.extent(&reg, 0, 100).unwrap();
        assert_eq!(range, (4096 + 1024 + 4, 10));
        assert_eq!(part, codec::Part(0, 10, 0, 10, 0, None));
        let (range, part) = f.extent(&reg, 0, 7).unwrap();
        assert_eq!(range, (4096 + 1024 + 4, 7));
        assert_eq!(part, codec::Part(0, 7, 0, 7, 0, None));
        assert!(f.extent(&reg, 0, 0).is_none());
        // skip 大于有效数据时拒绝。
        let mut bad = reg.clone();
        bad[37..45].copy_from_slice(&20u64.to_le_bytes());
        assert!(f.extent(&bad, 0, 10).is_none());

        // 压缩 extent：映射到 stored 字节范围并保留 skip/logical/sector。
        let mut z = extent_rec(1, 64);
        z[20] = 1;
        z[21..29].copy_from_slice(&100_000u64.to_le_bytes());
        z[29..37].copy_from_slice(&80u64.to_le_bytes());
        z[37..45].copy_from_slice(&4u64.to_le_bytes());
        z[45..53].copy_from_slice(&60u64.to_le_bytes());
        let (range, part) = f.extent(&z, 0, 50).unwrap();
        assert_eq!(range, (70_000, 80));
        assert_eq!(part, codec::Part(1, 64, 4, 50, 4096, None));
        let (range, part) = f.extent(&z, 0, 60).unwrap();
        assert_eq!(range, (70_000, 80));
        assert_eq!(part, codec::Part(1, 64, 4, 60, 4096, None));
        // 不支持的压缩编码、类型、额外标志或过大长度。
        let mut bad = z.clone();
        bad[16] = 4;
        assert!(f.extent(&bad, 0, 60).is_none());
        let mut bad = z.clone();
        bad[20] = 2;
        assert!(f.extent(&bad, 0, 60).is_none());
        let mut bad = z.clone();
        bad[17] = 1;
        assert!(f.extent(&bad, 0, 60).is_none());
        let mut bad = z.clone();
        bad[29..37].copy_from_slice(&(300_000u64).to_le_bytes());
        assert!(f.extent(&bad, 0, 60).is_none());
        let mut bad = z.clone();
        bad[8..16].copy_from_slice(&200_000u64.to_le_bytes());
        assert!(f.extent(&bad, 0, 60).is_none());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn dup_retries_invalid_nodes_without_duplicate_visits() {
        let good = leaf_node(0, 7, &[(1, 1, 0, b"ok")]);
        let mut corrupt = good.clone();
        corrupt[0] ^= 1;
        let sb = fsid_sb();
        for first in [good.clone(), corrupt.clone(), leaf_node(4096, 7, &[])] {
            let src = Source::fixture(&[first, good.clone()].concat());
            let mut fs = fs(&src, &sb, BTreeMap::new());
            fs.chunks.insert(
                0,
                Chunk {
                    primary: 0,
                    alternate: Some(good.len()),
                    size: good.len(),
                },
            );
            let mut count = 0;
            fs.tree(0, |_, _, _, d, _| {
                assert_eq!(d, b"ok");
                count += 1;
                Ok(())
            })
            .unwrap();
            assert_eq!(count, 1);
        }
        let src = Source::fixture(&corrupt.repeat(2));
        let mut fs = fs(&src, &sb, BTreeMap::new());
        fs.chunks.insert(
            0,
            Chunk {
                primary: 0,
                alternate: Some(good.len()),
                size: good.len(),
            },
        );
        assert!(fs.tree(0, |_, _, _, _, _| Ok(())).is_err());
    }
    #[test]
    fn tree_passes_share_the_same_read_budget() {
        let leaf = leaf_node(0, 7, &[(42, 1, 0, b"inode")]);
        let src = Source::fixture(&leaf);
        src.budget.restrict(leaf.len(), 10);
        let sb = fsid_sb();
        let fs = fs(&src, &sb, BTreeMap::from([(0, (0, leaf.len()))]));
        fs.tree(0, |_, _, _, _, _| Ok(())).unwrap();
        assert!(fs.tree(0, |_, _, _, _, _| Ok(())).is_err());
        assert!(src.budget.check().is_err());
    }

    #[test]
    fn tree_walks_leaf_and_rejects_corrupt_checksums() {
        let leaf = leaf_node(0, 7, &[(42, 1, 0, b"inode"), (7, 108, 99, b"extent!!")]);
        let (path, src) = temp_source("tree", &leaf);
        let sb = fsid_sb();
        let mut chunks = BTreeMap::new();
        chunks.insert(0usize, (0, 16384));
        let f = fs(&src, &sb, chunks);
        let mut got = vec![];
        f.tree(0, |id, kind, off, data, pos| {
            got.push((id, kind, off, data.to_vec(), pos));
            Ok(())
        })
        .unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].0, got[0].1, got[0].2), (42, 1, 0));
        assert_eq!(got[0].3, b"inode");
        assert_eq!(got[0].4, 16384 - 5);
        assert_eq!((got[1].0, got[1].1, got[1].2), (7, 108, 99));
        assert_eq!(got[1].3, b"extent!!");
        assert_eq!(got[1].4, 16384 - 5 - 8);
        // 错误描述符会带来校验失败。
        let mut corrupt = leaf;
        corrupt[12] ^= 1;
        let (path2, src2) = temp_source("tree-bad", &corrupt);
        let f2 = fs(&src2, &sb, BTreeMap::new());
        assert!(f2.tree(0, |_, _, _, _, _| Ok(())).is_err());
        let _ = fs::remove_file(path);
        let _ = fs::remove_file(path2);
    }

    #[test]
    fn internal_nodes_carry_level_and_generation_to_children() {
        let leaf = leaf_node(16384, 7, &[(9, 1, 0, b"payload")]);
        let mut root = vec![0u8; 16384];
        root[32..48].copy_from_slice(&[0xaa; 16]);
        root[48..56].copy_from_slice(&0u64.to_le_bytes());
        root[80..88].copy_from_slice(&7u64.to_le_bytes());
        root[96..100].copy_from_slice(&1u32.to_le_bytes());
        root[100] = 1;
        let e = &mut root[101..134];
        e[0..8].copy_from_slice(&9u64.to_le_bytes());
        e[8] = 1;
        e[9..17].copy_from_slice(&0u64.to_le_bytes());
        e[17..25].copy_from_slice(&16384u64.to_le_bytes());
        e[25..33].copy_from_slice(&7u64.to_le_bytes());
        recalc_node(&mut root);
        let mut image = root;
        image.extend_from_slice(&leaf);
        let (path, src) = temp_source("tree-node", &image);
        let sb = fsid_sb();
        let mut chunks = BTreeMap::new();
        chunks.insert(0usize, (0, 16384));
        chunks.insert(16384usize, (16384, 16384));
        let f = fs(&src, &sb, chunks);
        let mut count = 0;
        f.tree(0, |id, kind, _, data, _| {
            assert_eq!((id, kind), (9, 1));
            assert_eq!(data, b"payload");
            count += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(count, 1);
        // 子节点代次不符时拒绝。
        image[16384 + 80..16384 + 88].copy_from_slice(&8u64.to_le_bytes());
        let mut bad = image;
        recalc_node(&mut bad[16384..]);
        let (path2, src2) = temp_source("tree-gen", &bad);
        let mut chunks = BTreeMap::new();
        chunks.insert(0usize, (0, 16384));
        chunks.insert(16384usize, (16384, 16384));
        let f2 = fs(&src2, &sb, chunks);
        assert!(f2.tree(0, |_, _, _, _, _| Ok(())).is_err());
        let _ = fs::remove_file(path);
        let _ = fs::remove_file(path2);
    }

    #[test]
    fn file_item_emits_encoded_plans_only_when_complete() {
        let (path, src) = temp_source("item", &[0u8; 4096]);
        let targets = HashMap::new();
        let mut cat = Catalog::new(&src, 256, "Btrfs", "quick-encoded", &targets);
        cat.link(257, 256, b"dir", true).unwrap();
        let mut item = FileItem {
            id: 257,
            size: 5,
            time: 12,
            received: 5,
            runs: vec![(100, 5)],
            parts: vec![codec::Part(1, 5, 0, 5, 4096, None)],
            invalid: false,
        };
        item.finish(&mut cat, true).unwrap();
        assert_eq!(cat.rows.len(), 1);
        assert_eq!(cat.rows[0]["encoded"][0][0], 1);
        assert!(cat.rows[0]["why"].as_str().unwrap().contains("压缩"));
        // 不完整、无效或空文件不产生行。
        let mut cat = Catalog::new(&src, 256, "Btrfs", "quick-encoded", &targets);
        cat.link(257, 256, b"dir", true).unwrap();
        let bad = FileItem {
            id: 257,
            size: 6,
            time: 12,
            received: 5,
            runs: vec![(100, 5)],
            parts: vec![],
            invalid: false,
        };
        bad.finish(&mut cat, true).unwrap();
        item.invalid = true;
        item.finish(&mut cat, true).unwrap();
        item.invalid = false;
        item.size = 0;
        item.finish(&mut cat, true).unwrap();
        assert!(cat.rows.is_empty());
        let _ = fs::remove_file(path);
    }
}
