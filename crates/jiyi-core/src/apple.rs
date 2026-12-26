//! HFS+ catalog and APFS checkpoint readers. Keep names, streams and data
//! extents within the same catalog generation. Never infer missing file data.
use super::*;
use std::collections::{BTreeMap, HashSet};
type Runs = Vec<(usize, usize)>;
const MAX_RECORDS: usize = 500_000;
fn be16(b: &[u8], at: usize) -> usize {
    u16::from_be_bytes(b[at..at + 2].try_into().unwrap()) as usize
}
fn be64(b: &[u8], at: usize) -> usize {
    (be(b, at) << 32) | be(b, at + 4)
}
fn valid(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.len() <= 1024
        && !s.chars().any(|c| c.is_control() || matches!(c, '/' | '\\'))
}
struct Item {
    parent: usize,
    name: String,
    bytes: usize,
    runs: Runs,
    time: usize,
}
#[derive(Default)]
struct Catalog {
    dirs: HashMap<usize, (usize, String)>,
    files: Vec<Item>,
}
impl Catalog {
    fn output(
        self,
        src: &Source,
        action: &str,
        targets: &HashMap<usize, usize>,
        fs: &str,
        current: bool,
        seen: &mut HashSet<(usize, usize, String)>,
    ) -> Result<()> {
        for item in self.files {
            let Some(&(p, _)) = item.runs.first() else {
                continue;
            };
            if item.runs.len() > 16384
                || !valid(&item.name)
                || item.bytes == 0
                || (action.starts_with("link") && targets.get(&p) != Some(&item.bytes))
            {
                continue;
            }
            let mut physical = item.runs.clone();
            physical.sort_unstable();
            if physical.windows(2).any(|w| w[0].0 + w[0].1 > w[1].0) {
                continue;
            }
            let mut name = item.name;
            let mut parent = item.parent;
            for _ in 0..60 {
                if parent == 2 {
                    break;
                }
                let Some((up, folder)) = self.dirs.get(&parent) else {
                    break;
                };
                if !valid(folder) || name.len() + folder.len() > 3900 {
                    break;
                }
                name = format!("{folder}/{name}");
                parent = *up;
            }
            if !seen.insert((p, item.bytes, name.clone())) {
                continue;
            }
            if seen.len() > MAX_RECORDS {
                return Err("目录记录过多，请按卷处理".into());
            }
            let origin = if current {
                "当前目录记录"
            } else {
                "历史目录记录，数据块可能已重用，请复核内容"
            };
            src.emit(json!({"name":name,"time":item.time.min(u32::MAX as usize),"ranges":item.runs,"grade":if current {"B"} else {"C"},"current":current,"match_only":action.starts_with("link"),"path_state":if parent==2 {"full"}else{"partial"},"why":format!("{fs} · {origin} · 目录与数据区间核对")}))?;
        }
        Ok(())
    }
}
fn push(runs: &mut Runs, at: usize, len: usize) {
    if let Some(last) = runs.last_mut() {
        if last.0 + last.1 == at {
            last.1 += len;
            return;
        }
    }
    runs.push((at, len));
}
fn fork(b: &[u8], bs: usize, limit: usize) -> Option<Runs> {
    let mut left = be64(b, 0);
    let mut runs = vec![];
    for e in b[16..80].chunks_exact(8) {
        if left == 0 {
            break;
        }
        let pos = be(e, 0) * bs;
        let n = be(e, 4) * bs;
        if pos == 0 || n == 0 || n > limit.saturating_sub(pos) {
            return None;
        }
        let take = left.min(n);
        push(&mut runs, pos, take);
        left -= take;
    }
    (left == 0).then_some(runs)
}
fn read_fork(src: &Source, runs: &Runs, mut pos: usize, mut n: usize) -> Result<Vec<u8>> {
    let mut b = Vec::with_capacity(n);
    for &(at, len) in runs {
        if pos >= len {
            pos -= len;
            continue;
        }
        let take = n.min(len - pos);
        b.extend(src.read(at + pos, take)?);
        n -= take;
        pos = 0;
        if n == 0 {
            return Ok(b);
        }
    }
    Err("HFS+ 目录区间不完整".into())
}
fn hfs_record(c: &mut Catalog, record: &[u8], bs: usize, limit: usize) -> Option<()> {
    if record.len() < 8 {
        return None;
    }
    let key = be16(record, 0) + 2;
    let parent = be(record, 2);
    if key != 8 + be16(record, 6) * 2 {
        return None;
    }
    let name = String::from_utf16(
        &record
            .get(8..key)?
            .chunks_exact(2)
            .map(|p| be16(p, 0) as u16)
            .collect::<Vec<_>>(),
    )
    .ok()?;
    let data = record.get(key..)?;
    if !valid(&name) || data.len() < 12 {
        return None;
    }
    match be16(data, 0) {
        1 => {
            c.dirs.insert(be(data, 8), (parent, name));
        }
        2 if data.len() >= 248 && be16(data, 42) & 0xf000 == 0x8000 && be(data, 44) & 0x20 == 0 => {
            let f = &data[88..168];
            let runs = fork(f, bs, limit)?;
            c.files.push(Item {
                parent,
                name,
                bytes: be64(f, 0),
                runs,
                time: be(data, 16).saturating_sub(2082844800),
            });
        }
        _ => (),
    }
    Some(())
}
pub fn hfs(src: &Source, action: &str, targets: &HashMap<usize, usize>) -> Result<()> {
    let h = src.read(1024, 512)?;
    let bs = be(&h, 40);
    if !(512..=1 << 20).contains(&bs) || !bs.is_power_of_two() || be(&h, 44) > src.size / bs {
        return Err("HFS+ 卷参数异常".into());
    }
    let limit = bs * be(&h, 44);
    let runs = fork(&h[272..352], bs, limit).ok_or("HFS+ 目录需要额外溢出区间或已损坏")?;
    let header = read_fork(src, &runs, 0, 128)?;
    let unit = be16(&header, 32);
    let count = be(&header, 36);
    if header[8] != 1
        || !unit.is_power_of_two()
        || !(512..=32768).contains(&unit)
        || count > be64(&h, 272) / unit
        || count > 4_000_000
    {
        return Err("HFS+ 目录树参数错误".into());
    }
    let mut live = HashSet::new();
    let mut node = be(&header, 24);
    let mut c = Catalog::default();
    let mut seen = HashSet::new();
    // Follow the current leaf chain first. Unlinked intact leaves are historical evidence.
    for current in [true, false] {
        for index in 1..count {
            let id = if current {
                if node == 0 {
                    break;
                }
                if node >= count || !live.insert(node) {
                    return Err("HFS+ 目录链异常".into());
                }
                node
            } else {
                if live.contains(&index) {
                    continue;
                }
                index
            };
            let b = read_fork(src, &runs, id * unit, unit)?;
            if current {
                node = be(&b, 0)
            }
            if b[8] != 255 || b[9] != 1 {
                continue;
            }
            let records = be16(&b, 10);
            if records > unit / 4 {
                continue;
            }
            for j in 0..records {
                src.budget.probes(1)?;
                let start = be16(&b, unit - 2 * j - 2);
                let end = be16(&b, unit - 2 * j - 4);
                if start >= 14 && start < end && end <= unit - 2 * (records + 1) {
                    hfs_record(&mut c, &b[start..end], bs, limit);
                }
                if c.files.len() + c.dirs.len() > MAX_RECORDS {
                    return Err("HFS+ 目录记录过多".into());
                }
            }
        }
        std::mem::take(&mut c).output(src, action, targets, "HFS+", current, &mut seen)?;
    }
    src.emit(json!({"position":src.size}))
}

// Apple File System Reference, btree_info_t and apfs_superblock_t.
// Only the root stores btree_info_t. BTNODE_HASHED describes child hashes.
const BTNODE_ROOT: usize = 0x0001;
const BTREE_INFO_SIZE: usize = 40;
const APFS_FS_FLAGS_OFFSET: usize = 264;
const APFS_FS_UNENCRYPTED: usize = 1;

fn unencrypted_volume(h: &[u8], id: usize) -> bool {
    h.len() >= APFS_FS_FLAGS_OFFSET + 8
        && &h[32..36] == b"APSB"
        && u16le(h, 24) == 13
        && wide(h, 8) == id
        && wide(h, APFS_FS_FLAGS_OFFSET) & APFS_FS_UNENCRYPTED != 0
}

struct Container<'a> {
    src: &'a Source,
    bs: usize,
    blocks: usize,
    xid: usize,
}
type Map = HashMap<usize, (usize, usize)>;
impl Container<'_> {
    fn block(&self, id: usize) -> Result<Vec<u8>> {
        if id >= self.blocks {
            return Err("APFS 元数据地址越界".into());
        }
        let b = self.src.read(id * self.bs, self.bs)?;
        if !discover::apfs_checksum(&b) || wide(&b, 16) > self.xid {
            return Err("APFS 元数据校验或事务号异常".into());
        }
        Ok(b)
    }
    fn tree(
        &self,
        root: usize,
        map: Option<&Map>,
        mut record: impl FnMut(&[u8], &[u8]),
    ) -> Result<()> {
        let mut stack = vec![root];
        let mut visited = HashSet::new();
        let mut rows = 0;
        while let Some(id) = stack.pop() {
            if !visited.insert(id) || visited.len() > MAX_RECORDS {
                return Err("APFS 目录树过大或循环".into());
            }
            let pos = if let Some(m) = map {
                m.get(&id).ok_or("APFS 目录缺少对象映射")?.1
            } else {
                id
            };
            let b = self.block(pos)?;
            let flags = u16le(&b, 32);
            let leaf = flags & 2 != 0;
            let fixed = flags & 4 != 0;
            let n = le(&b, 36);
            let table = 56 + u16le(&b, 40);
            let keys = table + u16le(&b, 42);
            let is_root = flags & BTNODE_ROOT != 0;
            let end = b.len() - if is_root { BTREE_INFO_SIZE } else { 0 };
            let stride = if fixed { 4 } else { 8 };
            if wide(&b, 8) != id
                || is_root != (id == root)
                || u16le(&b, 24) != if is_root { 2 } else { 3 }
                || le(&b, 28) != if map.is_none() { 11 } else { 14 }
                || fixed != map.is_none()
                || keys > end
                || table + n * stride > keys
                || leaf != (u16le(&b, 34) == 0)
            {
                return Err("APFS 树节点布局异常".into());
            }
            rows += n;
            if rows > 2_000_000 {
                return Err("APFS 索引记录超限".into());
            }
            for entry in b[table..table + n * stride].chunks_exact(stride) {
                self.src.budget.probes(1)?;
                let k = keys + u16le(entry, 0);
                let (kl, back, vl) = if fixed {
                    (16, u16le(entry, 2), if leaf { 16 } else { 8 })
                } else {
                    (u16le(entry, 2), u16le(entry, 4), u16le(entry, 6))
                };
                if back > end || vl > back || k + kl > end - back || kl < 8 || (!leaf && vl < 8) {
                    return Err("APFS 目录项越界".into());
                }
                let val = &b[end - back..end - back + vl];
                if leaf {
                    record(&b[k..k + kl], val)
                } else {
                    stack.push(wide(val, 0))
                }
            }
        }
        Ok(())
    }
    fn omap(&self, block: usize) -> Result<Map> {
        let b = self.block(block)?;
        if u16le(&b, 24) != 11 || wide(&b, 8) != block {
            return Err("APFS 对象映射无效".into());
        }
        let mut map = Map::new();
        self.tree(wide(&b, 48), None, |k, v| {
            let (id, tx) = (wide(k, 0), wide(k, 8));
            if tx <= self.xid && map.get(&id).is_none_or(|(old, _)| tx > *old) {
                let p = if le(v, 0) & 5 == 0 && le(v, 4) == self.bs {
                    wide(v, 8)
                } else {
                    usize::MAX
                };
                map.insert(id, (tx, p));
            }
        })?;
        Ok(map)
    }
}

// dstream xfield in the inode supplies exact logical size (the final
// physical extent is usually rounded up to an allocation block).
fn stream_size(v: &[u8]) -> Option<usize> {
    let count = u16le(v, 92);
    let head = 96 + count * 4;
    let mut pos = head;
    for field in v.get(96..head)?.chunks_exact(4) {
        let len = u16le(field, 2);
        if field[0] == 8 && len >= 40 {
            return Some(wide(v.get(pos..pos + len)?, 0));
        }
        pos += len.next_multiple_of(8);
    }
    None
}
impl Container<'_> {
    fn catalog(&self, pos: usize, id: usize) -> Result<Catalog> {
        let h = self.block(pos)?;
        if !unencrypted_volume(&h, id) {
            return Err("仅支持未加密的 APFS 数据卷".into());
        }
        let map = self.omap(wide(&h, 128))?;
        let mut links = HashMap::new();
        let mut streams = HashMap::new();
        let mut runs: HashMap<usize, BTreeMap<usize, (usize, usize)>> = HashMap::new();
        let mut count = 0;
        self.tree(wide(&h, 136), Some(&map), |key, v| {
            count += 1;
            if count > MAX_RECORDS {
                return;
            }
            let owner = wide(key, 0) & 0x0fff_ffff_ffff_ffff;
            match wide(key, 0) >> 60 {
                9 if v.len() >= 18 && key.len() >= 11 => {
                    let start = if wide(&h, 56) & 9 != 0 { 12 } else { 10 };
                    let n = u16le(key, 8) & 1023;
                    if let Some(s) = key
                        .get(start..start + n)
                        .and_then(|s| s.strip_suffix(&[0]))
                        .and_then(|s| std::str::from_utf8(s).ok())
                        .filter(|s| valid(s))
                    {
                        links.insert(wide(v, 0), (owner, s.to_owned()));
                    }
                }
                3 if v.len() >= 96 && u16le(v, 80) & 0xf000 == 0x8000 && le(v, 68) & 0x20 == 0 => {
                    if let Some(n) = stream_size(v) {
                        streams.insert(owner, (wide(v, 8), n, wide(v, 24) / 1_000_000_000));
                    }
                }
                8 if key.len() >= 16 && v.len() >= 24 && wide(v, 16) == 0 => {
                    let p = wide(v, 8);
                    let n = wide(v, 0) & 0x00ff_ffff_ffff_ffff;
                    if p > 0
                        && p < self.blocks
                        && n > 0
                        && n.is_multiple_of(self.bs)
                        && n / self.bs <= self.blocks - p
                    {
                        runs.entry(owner)
                            .or_default()
                            .insert(wide(key, 8), (p * self.bs, n));
                    }
                }
                _ => (),
            }
        })?;
        if count > MAX_RECORDS {
            return Err("APFS 单卷目录记录超过预算".into());
        }
        let mut c = Catalog {
            dirs: links,
            files: vec![],
        };
        for (file, (stream, bytes, time)) in streams {
            let (Some((parent, name)), Some(map)) = (c.dirs.get(&file), runs.get(&stream)) else {
                continue;
            };
            let mut data = vec![];
            let mut pos = 0;
            for (&offset, &(at, len)) in map {
                if offset != pos || pos == bytes {
                    break;
                }
                let n = len.min(bytes - pos);
                push(&mut data, at, n);
                pos += n;
            }
            if pos == bytes {
                c.files.push(Item {
                    parent: *parent,
                    name: name.clone(),
                    bytes,
                    runs: data,
                    time,
                })
            }
        }
        Ok(c)
    }
}
pub fn apfs(src: &Source, action: &str, targets: &HashMap<usize, usize>) -> Result<()> {
    let head = src.read(0, 512)?;
    let bs = le(&head, 36);
    let blocks = wide(&head, 40);
    if !matches!(bs, 4096 | 8192 | 16384 | 32768 | 65536) || blocks > src.size / bs || blocks < 2 {
        return Err("APFS 卷参数异常".into());
    }
    let mut nx = Container {
        src,
        bs,
        blocks,
        xid: usize::MAX,
    };
    let header = nx.block(0)?;
    let mut checkpoints = BTreeMap::new();
    checkpoints.insert(wide(&header, 16), 0);
    let start = wide(&header, 112);
    let n = le(&header, 104);
    if n <= 4096 && n <= blocks.saturating_sub(start) {
        for index in start..start + n {
            let Ok(b) = nx.block(index) else { continue };
            if u16le(&b, 24) == 1 && b[32..48] == header[32..48] && b[72..88] == header[72..88] {
                checkpoints.insert(wide(&b, 16), index);
            }
        }
    }
    let mut seen = HashSet::new();
    let mut loaded = HashSet::new();
    let mut error = None;
    for (generation, (xid, p)) in checkpoints.into_iter().rev().take(8).enumerate() {
        nx.xid = xid;
        let h = nx.block(p)?;
        let map = match nx.omap(wide(&h, 160)) {
            Ok(map) => map,
            Err(e) => {
                error = Some(e);
                continue;
            }
        };
        for i in 0..le(&h, 180).min(100) {
            let id = wide(&h, 184 + i * 8);
            if id == 0 {
                continue;
            }
            let Some(&(tx, pos)) = map.get(&id) else {
                continue;
            };
            if loaded.contains(&(id, tx)) {
                continue;
            }
            match nx.catalog(pos, id) {
                Ok(c) => {
                    loaded.insert((id, tx));
                    c.output(src, action, targets, "APFS", generation == 0, &mut seen)?;
                }
                Err(e) => error = Some(e),
            }
        }
    }
    if loaded.is_empty() {
        return Err(error.unwrap_or_else(|| "没有可读取的 APFS 卷".into()));
    }
    src.emit(json!({"position":src.size}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_requires_the_unencrypted_flag_in_fs_flags() {
        let mut header = [0u8; 4096];
        header[8] = 7;
        header[24] = 13;
        header[32..36].copy_from_slice(b"APSB");
        header[256] = 1;
        header[264] = 8;
        assert!(!unencrypted_volume(&header, 7));
        header[264] |= 1;
        assert!(unencrypted_volume(&header, 7));
        assert!(!unencrypted_volume(&header, 8));
        assert!(!unencrypted_volume(&header[..271], 7));
    }

    fn seal(node: &mut [u8]) {
        let modulus = u32::MAX as u64;
        let (mut a, mut b) = (0, 0);
        for word in node[8..].chunks_exact(4) {
            a = (a + le(word, 0) as u64) % modulus;
            b = (b + a) % modulus;
        }
        let low = modulus - (a + b) % modulus;
        let high = modulus - (a + low) % modulus;
        node[..8].copy_from_slice(&(low | high << 32).to_le_bytes());
    }

    #[test]
    fn only_root_nodes_have_a_footer_even_with_child_hash_flag() {
        let mut data = [0u8; 8192];
        let (root, leaf) = data.split_at_mut(4096);
        for node in [&mut *root, &mut *leaf] {
            node[28] = 11;
            node[36] = 1;
            node[42] = 4;
            node[60] = 42;
        }
        root[24] = 2;
        root[32] = 1 | 4;
        root[34] = 1;
        root[58] = 8;
        root[4096 - 40 - 8] = 1;
        seal(root);
        leaf[8] = 1;
        leaf[24] = 3;
        leaf[32] = 2 | 4 | 8;
        leaf[58] = 16;
        leaf[4096 - 16] = 99;
        seal(leaf);
        let read = |bytes: &[u8]| -> Result<Vec<(usize, usize)>> {
            let src = Source::fixture(bytes);
            let container = Container {
                src: &src,
                bs: 4096,
                blocks: 2,
                xid: 1,
            };
            let mut rows = Vec::new();
            container.tree(0, None, |k, v| rows.push((wide(k, 0), wide(v, 0))))?;
            Ok(rows)
        };
        assert_eq!(read(&data).unwrap(), [(42, 99)]);
        data[4096 + 32] |= 1;
        seal(&mut data[4096..]);
        assert!(read(&data).is_err());
    }
}
