//! Read-only NTFS 3.x, including MFT continuation records. A filename alone is insufficient:
//! require a fixed-up MFT record and verify ownership of every non-resident cluster.
use super::*;
use std::collections::HashSet;

type Ranges = Vec<(usize, usize)>;
const MAX_RUNS: usize = 16384;
const PAGE: usize = 64 * 1024;
const ROOT: usize = 5;

struct Geometry {
    cluster: usize,
    record: usize,
    length: usize,
    mft: usize,
}

impl Geometry {
    fn parse(b: &[u8], size: usize) -> Option<Self> {
        let sector = u16le(b, 11);
        let cluster = sector * b[13] as usize;
        let length = wide(b, 40).checked_mul(sector)?;
        let mft = wide(b, 48).checked_mul(cluster)?;
        let record = match b[64] as i8 {
            n @ -16..=-9 => 1 << (-n as usize),
            n @ 1..=64 => cluster * n as usize,
            _ => return None,
        };
        if b[510..512] != [0x55, 0xaa]
            || !matches!(sector, 512 | 1024 | 2048 | 4096)
            || !cluster.is_power_of_two()
            || cluster > 2 * MIB
            || !record.is_power_of_two()
            || !(512..=65536).contains(&record)
            || length > size
            || mft == 0
            || mft.checked_add(record)? > length
        {
            return None;
        }
        Some(Self {
            cluster,
            record,
            length,
            mft,
        })
    }
}

// Replace the update sequence markers with their saved words. Remember the
// physical location of each replacement for small resident file exports.
fn fixup(record: &mut [u8]) -> Option<usize> {
    if record.get(..4)? != b"FILE" || le(record, 28) != record.len() {
        return None;
    }
    let usa = u16le(record, 4);
    let words = u16le(record, 6);
    if usa < 42 || words != record.len() / 512 + 1 || usa + words * 2 > u16le(record, 20).min(510) {
        return None;
    }
    let marker = u16le(record, usa);
    for i in 1..words {
        let off = 512 * i - 2;
        if u16le(record, off) != marker {
            return None;
        }
        record.copy_within(usa + i * 2..usa + i * 2 + 2, off);
    }
    Some(usa)
}

fn attributes(record: &[u8]) -> Option<Vec<&[u8]>> {
    parse_attrs(record, false)
}
fn parse_attrs(record: &[u8], mft: bool) -> Option<Vec<&[u8]>> {
    let mut pos = u16le(record, 20);
    let end = le(record, 24);
    if end > record.len() || wide(record, 32) != 0 {
        return None;
    }
    let mut attrs = Vec::new();
    while pos + 4 <= end {
        let kind = le(record, pos);
        if kind == 0xffffffff {
            return Some(attrs);
        }
        let size = le(record, pos + 4);
        if (kind == 0x20 && !mft) || size < 24 || size > end - pos || attrs.len() >= 128 {
            return None;
        }
        attrs.push(&record[pos..pos + size]);
        pos += size;
    }
    None
}

fn resident(attr: &[u8]) -> Option<&[u8]> {
    let off = u16le(attr, 20);
    if attr[8] != 0 || off < 24 {
        return None;
    }
    attr.get(off..off + le(attr, 16))
}

fn data_attr<'a>(attrs: &[&'a [u8]]) -> Option<&'a [u8]> {
    let mut streams = attrs
        .iter()
        .copied()
        .filter(|a| le(a, 0) == 0x80 && a[9] == 0);
    let attr = streams.next()?;
    if streams.next().is_some() || u16le(attr, 12) != 0 {
        return None;
    }
    Some(attr)
}

fn number(bytes: &[u8], signed: bool) -> Option<i64> {
    if bytes.is_empty() || bytes.len() > 8 {
        return None;
    }
    let sign = signed && bytes.last()? & 128 != 0;
    let mut buf = if sign { [255; 8] } else { [0; 8] };
    buf[..bytes.len()].copy_from_slice(bytes);
    Some(i64::from_le_bytes(buf))
}

struct Stream {
    runs: Ranges,
    size: usize,
}

impl Stream {
    fn parse(attr: &[u8], g: &Geometry) -> Option<Self> {
        if attr[8] != 1 || attr.len() < 64 || wide(attr, 16) != 0 || u16le(attr, 34) != 0 {
            return None;
        }
        let size = wide(attr, 48);
        let initialized = wide(attr, 56);
        if size == 0 || size > g.length || initialized > size {
            return None;
        }
        let mut pos = u16le(attr, 32);
        if pos < 64 {
            return None;
        }
        let mut lcn = 0i64;
        let mut total = 0usize;
        let mut runs = Vec::new();
        while *attr.get(pos)? != 0 {
            let tag = attr[pos] as usize;
            let n = tag & 15;
            let delta = tag >> 4;
            pos += 1;
            let count = usize::try_from(number(attr.get(pos..pos + n)?, false)?).ok()?;
            pos += n;
            lcn = lcn.checked_add(number(attr.get(pos..pos + delta)?, true)?)?;
            pos += delta;
            let start = usize::try_from(lcn).ok()?.checked_mul(g.cluster)?;
            let bytes = count.checked_mul(g.cluster)?;
            if count == 0
                || start == 0
                || start.checked_add(bytes)? > g.length
                || runs.len() >= MAX_RUNS
            {
                return None;
            }
            total = total.checked_add(bytes)?;
            runs.push((start, bytes));
        }
        if total < size
            || total > g.length
            || total != wide(attr, 40)
            || total / g.cluster - 1 != wide(attr, 24)
        {
            return None;
        }
        let mut ordered = runs.clone();
        ordered.sort_unstable();
        if ordered
            .windows(2)
            .any(|pair| pair[0].0 + pair[0].1 > pair[1].0)
        {
            return None;
        }
        Some(Self {
            runs,
            size: initialized,
        })
    }

    fn slice(&self, mut pos: usize, mut length: usize) -> Option<Ranges> {
        if length == 0 || pos.checked_add(length)? > self.size {
            return None;
        }
        let mut result = Vec::new();
        for &(base, n) in &self.runs {
            if pos >= n {
                pos -= n;
                continue;
            }
            let len = length.min(n - pos);
            result.push((base + pos, len));
            length -= len;
            if length == 0 {
                return Some(result);
            }
            pos = 0;
        }
        None
    }

    fn read(&self, src: &Source, p: usize, n: usize) -> Result<Vec<u8>> {
        let runs = self.slice(p, n).ok_or("NTFS 元数据范围无效")?;
        if runs.len() == 1 {
            return Ok(src.read(runs[0].0, n)?);
        }
        let mut result = Vec::with_capacity(n);
        for (at, len) in runs {
            result.extend_from_slice(&src.read(at, len)?);
        }
        Ok(result)
    }
}

// Resolve extension records through the part of the MFT already mapped. Never
// assume that an unreadable next segment follows the previous one on disk.
fn master(src: &Source, g: &Geometry) -> Option<Stream> {
    let mut row = src.read(g.mft, g.record).ok()?;
    fixup(&mut row)?;
    if u16le(&row, 22) & 1 == 0 || le(&row, 44) != 0 {
        return None;
    }
    let attrs = parse_attrs(&row, true)?;
    let data = data_attr(&attrs)?;
    let Some(list) = attrs.iter().find(|a| le(a, 0) == 0x20) else {
        return Stream::parse(data, g);
    };
    if data.len() < 64 || wide(data, 16) != 0 || u16le(list, 12) != 0 {
        return None;
    }
    let list = if list[8] == 0 {
        resident(list)?.to_vec()
    } else {
        let s = Stream::parse(list, g)?;
        if s.size > 4 * MIB {
            return None;
        }
        s.read(src, 0, s.size).ok()?
    };
    let size = wide(data, 56);
    let allocation = wide(data, 40);
    if size > wide(data, 48) || wide(data, 48) > allocation || allocation > g.length {
        return None;
    }
    let mut entries = vec![];
    let mut p = 0;
    while p + 26 <= list.len() {
        let n = u16le(&list, p + 4);
        if n < 26 || p + n > list.len() {
            return None;
        }
        if le(&list, p) == 0x80 && list[p + 6] == 0 {
            entries.push((
                wide(&list, p + 8),
                wide(&list, p + 16),
                u16le(&list, p + 24),
            ));
            if entries.len() > 1024 {
                return None;
            }
        }
        p += n;
    }
    let seq = u16le(&row, 16);
    let mut result = Stream {
        runs: vec![],
        size: 0,
    };
    for (vcn, reference, attr_id) in entries {
        if vcn.checked_mul(g.cluster)? != result.size {
            return None;
        }
        let id = reference & 0xffff_ffff_ffff;
        let mut part = if id == 0 {
            if vcn != 0 || reference >> 48 != seq || attr_id != u16le(data, 14) {
                return None;
            }
            data.to_vec()
        } else {
            let mut ext = result.read(src, id.checked_mul(g.record)?, g.record).ok()?;
            fixup(&mut ext)?;
            if u16le(&ext, 22) & 1 == 0
                || le(&ext, 44) != id
                || u16le(&ext, 16) != reference >> 48
                || wide(&ext, 32) != seq << 48
            {
                return None;
            }
            ext[32..40].fill(0);
            let a = parse_attrs(&ext, true)?
                .into_iter()
                .find(|a| le(a, 0) == 0x80 && a[9] == 0 && u16le(a, 14) == attr_id)?;
            a.to_vec()
        };
        if part.len() < 64 || wide(&part, 16) != vcn || u16le(&part, 12) != 0 {
            return None;
        }
        let count = wide(&part, 24).checked_sub(vcn)?.checked_add(1)?;
        let bytes = count.checked_mul(g.cluster)?;
        part[16..24].fill(0);
        part[24..32].copy_from_slice(&((count - 1) as u64).to_le_bytes());
        for off in [40, 48, 56] {
            part[off..off + 8].copy_from_slice(&(bytes as u64).to_le_bytes())
        }
        let s = Stream::parse(&part, g)?;
        result.size = result.size.checked_add(bytes)?;
        if result.size > allocation || result.runs.len() + s.runs.len() > MAX_RUNS {
            return None;
        }
        result.runs.extend(s.runs);
    }
    let mut order = result.runs.clone();
    order.sort_unstable();
    if result.size != allocation
        || order.is_empty()
        || order.windows(2).any(|v| v[0].0 + v[0].1 > v[1].0)
    {
        return None;
    }
    result.size = size;
    Some(result)
}

/// A virtual BPB is usable only after validating MFT, its bitmap and root.
pub fn infer(src: &Source, damaged: &[u8]) -> Option<[u8; 512]> {
    let mut offsets = vec![4 * MIB, 3 * 1024 * MIB, 6 * 1024 * MIB, 12 * 1024 * MIB];
    for sector in [512, 1024, 2048, 4096] {
        for per in [1, 2, 4, 8, 16, 32, 64, 128] {
            if let Some(p) = wide(damaged, 48).checked_mul(sector * per) {
                offsets.push(p)
            }
        }
    }
    let mut at = 0;
    while at < src.size.min(16 * MIB) {
        let b = src.read(at, MIB.min(src.size - at)).ok()?;
        for (i, entry) in b.chunks_exact(512).enumerate() {
            if &entry[..4] == b"FILE"
                && le(entry, 44) == 0
                && wide(entry, 32) == 0
                && offsets.len() < 128
            {
                offsets.push(at + i * 512)
            }
        }
        at += b.len()
    }
    offsets.sort_unstable();
    offsets.dedup();
    for p in offsets.into_iter().filter(|&p| p >= 512 && p < src.size) {
        let Ok(row) = src.read(p, 512) else { continue };
        let rec = le(&row, 28);
        if &row[..4] != b"FILE"
            || le(&row, 44) != 0
            || !rec.is_power_of_two()
            || !(512..=65536).contains(&rec)
        {
            continue;
        }
        for sector in [512u16, 1024, 2048, 4096] {
            if !src.size.is_multiple_of(sector as usize) {
                continue;
            }
            for per in [1u8, 2, 4, 8, 16, 32, 64, 128] {
                let cluster = sector as usize * per as usize;
                if !p.is_multiple_of(cluster) {
                    continue;
                }
                let mut b = [0; 512];
                b[3..11].copy_from_slice(b"NTFS    ");
                b[11..13].copy_from_slice(&sector.to_le_bytes());
                b[13] = per;
                b[40..48].copy_from_slice(&((src.size / sector as usize - 1) as u64).to_le_bytes());
                b[48..56].copy_from_slice(&((p / cluster) as u64).to_le_bytes());
                b[64] = (-(rec.ilog2() as i8)) as u8;
                b[510..].copy_from_slice(&[85, 170]);
                if let Ok(v) = Volume::open(src, &b) {
                    let mut root = v.mft.read(src, 5 * rec, rec).ok()?;
                    if fixup(&mut root).is_some() && le(&root, 44) == 5 && u16le(&root, 22) & 3 == 3
                    {
                        return Some(b);
                    }
                }
            }
        }
    }
    None
}
struct Volume<'a> {
    src: &'a Source,
    g: Geometry,
    mft: Stream,
    bitmap: Stream,
    page: usize,
    bits: Vec<u8>,
}

impl<'a> Volume<'a> {
    fn open(src: &'a Source, boot: &[u8]) -> Result<Self> {
        let g = Geometry::parse(boot, src.size).ok_or("无法识别 NTFS 卷参数，请尝试全区深扫。")?;
        let meta = |mut row: Vec<u8>| -> Option<Stream> {
            fixup(&mut row)?;
            if u16le(&row, 22) & 1 == 0 {
                return None;
            }
            Stream::parse(data_attr(&attributes(&row)?)?, &g)
        };
        let mft = master(src, &g).ok_or("无法读取 NTFS 主文件表，请尝试全区深扫。")?;
        if mft.runs[0].0 != g.mft || mft.size < 16 * g.record {
            return Err("NTFS 主文件表位置或长度异常".into());
        }
        let bitmap = meta(mft.read(src, 6 * g.record, g.record)?)
            .ok_or("无法读取 NTFS 分配位图，请尝试全区深扫。")?;
        if bitmap.size < (g.length / g.cluster).div_ceil(8) {
            return Err("NTFS 分配位图不完整".into());
        }
        Ok(Self {
            src,
            g,
            mft,
            bitmap,
            page: usize::MAX,
            bits: Vec::new(),
        })
    }

    fn allocated_as(&mut self, ranges: &Ranges, live: bool) -> Result<bool> {
        for &(p, n) in ranges {
            let mut cluster = p / self.g.cluster;
            let end = (p + n).div_ceil(self.g.cluster);
            while cluster < end {
                self.src.budget.probes(1)?;
                let page = cluster / 8 / PAGE;
                if page != self.page {
                    if page * PAGE >= self.bitmap.size {
                        return Ok(false);
                    }
                    self.bits = self.bitmap.read(
                        self.src,
                        page * PAGE,
                        PAGE.min(self.bitmap.size - page * PAGE),
                    )?;
                    self.page = page;
                }
                let Some(&byte) = self.bits.get(cluster / 8 % PAGE) else {
                    return Ok(false);
                };
                let count = (8 - cluster % 8).min(end - cluster);
                let mask = (255u8 >> (8 - count)) << (cluster % 8);
                if (byte & mask) != if live { mask } else { 0 } {
                    return Ok(false);
                }
                cluster += count;
            }
        }
        Ok(true)
    }

    fn resident_ranges(&self, index: usize, attr: &[u8], row: &[u8], usa: usize) -> Option<Ranges> {
        let value = resident(attr)?;
        let mut pos = value.as_ptr() as usize - row.as_ptr() as usize;
        let end = pos + value.len();
        let mut runs = Vec::new();
        while pos < end {
            let sector = pos / 512;
            let edge = (sector + 1) * 512 - 2;
            let (start, n) = if pos < edge {
                (pos, (edge - pos).min(end - pos))
            } else {
                (
                    usa + 2 * (sector + 1) + pos - edge,
                    (edge + 2 - pos).min(end - pos),
                )
            };
            runs.extend(self.mft.slice(index * self.g.record + start, n)?);
            pos += n;
        }
        (!runs.is_empty()).then_some(runs)
    }
}

#[derive(Clone)]
struct Name {
    text: String,
    parent: usize,
    seq: usize,
}

fn filename(attrs: &[&[u8]]) -> Option<Name> {
    let attr = attrs
        .iter()
        .filter(|a| le(a, 0) == 0x30)
        .filter_map(|a| resident(a))
        .filter(|v| v.len() >= 66)
        .min_by_key(|v| v[65] == 2)?;
    let n = attr[64] as usize;
    let utf16: Vec<_> = attr
        .get(66..66 + 2 * n)?
        .chunks_exact(2)
        .map(|c| u16le(c, 0) as u16)
        .collect();
    let text = String::from_utf16(&utf16).ok()?;
    if text.is_empty() || text == "." || text == ".." || text.contains(['/', '\\', '\0']) {
        return None;
    }
    Some(Name {
        text,
        parent: wide(attr, 0) & 0xffffffffffff,
        seq: u16le(attr, 6),
    })
}

fn resolve(
    mut name: Name,
    dirs: &HashMap<usize, (usize, Name)>,
    root_seq: usize,
) -> (String, &'static str) {
    let mut parts = Vec::new();
    let mut seen = HashSet::new();
    let mut state = "partial";
    for _ in 0..60 {
        parts.push(name.text);
        if name.parent == ROOT {
            if name.seq == root_seq && root_seq != 0 {
                state = "full";
            }
            break;
        }
        let Some((seq, parent)) = dirs.get(&name.parent) else {
            break;
        };
        if *seq != name.seq || !seen.insert(name.parent) {
            break;
        }
        name = parent.clone();
    }
    parts.reverse();
    (parts.join("/"), state)
}

pub fn recover(
    src: &Source,
    boot: &[u8],
    action: &str,
    targets: &HashMap<usize, usize>,
) -> Result<()> {
    let mut vol = Volume::open(src, boot).or_else(|err| {
        if let Some((alt, v)) = discover::backup(&src.file, src.base as u64, src.size as u64)? {
            if v.fs == "NTFS" && alt != boot {
                if let Ok(volume) = Volume::open(src, &alt) {
                    return Ok(volume);
                }
            }
        }
        match infer(src, boot) {
            Some(v) => Volume::open(src, &v),
            None => Err(err),
        }
    })?;
    let rec = vol.g.record;
    let mut dirs = HashMap::new();
    let mut root_seq = 0;
    let mut hits = 0;
    // Keep directory records only. Stream the file pass without storing the MFT in RAM.
    let count = vol.mft.size / rec;
    if count > 16_000_000 {
        return Err("NTFS 主文件表超过当前支持范围，请使用深度扫描。".into());
    }
    for pass in 0..2 {
        for base in (0..count).step_by(MIB / rec) {
            let amount = (count - base).min(MIB / rec);
            src.budget.probes(amount)?;
            let mut chunk = vol.mft.read(src, base * rec, amount * rec)?;
            for (i, row) in chunk.chunks_exact_mut(rec).enumerate() {
                let id = base + i;
                let flags = u16le(row, 22);
                let directory = flags & 2 != 0;
                let live = flags & 1 != 0;
                if directory != (pass == 0)
                    || (id < 16 && id != ROOT)
                    || (live && pass == 1 && action == "quick")
                {
                    continue;
                }
                let Some(usa) = fixup(row) else {
                    continue;
                };
                if id == ROOT {
                    if live && directory {
                        root_seq = u16le(row, 16);
                    }
                    continue;
                }
                let Some(attrs) = attributes(row) else {
                    continue;
                };
                let Some(name) = filename(&attrs) else {
                    continue;
                };
                if directory {
                    if dirs.len() >= 250000 {
                        return Err("NTFS 目录记录超过上限".into());
                    }
                    let seq = u16le(row, 16);
                    // NTFS increments a record's sequence number when it is freed.
                    dirs.insert(id, (if live { seq } else { seq.saturating_sub(1) }, name));
                    continue;
                }
                let Some(attr) = data_attr(&attrs) else {
                    continue;
                };
                let (ranges, why) = if attr[8] == 0 {
                    let Some(r) = vol.resident_ranges(id, attr, row, usa) else {
                        continue;
                    };
                    (r, "驻留数据与记录修复序列吻合")
                } else {
                    let Some(data) = Stream::parse(attr, &vol.g) else {
                        continue;
                    };
                    let Some(r) = data.slice(0, wide(attr, 48)) else {
                        continue;
                    };
                    if (live || action == "link") && targets.get(&r[0].0) != Some(&wide(attr, 48)) {
                        continue;
                    }
                    if !vol.allocated_as(&r, live)? {
                        continue;
                    }
                    (
                        r,
                        if live {
                            "当前文件仍在使用"
                        } else {
                            "数据运行列表与未分配簇吻合"
                        },
                    )
                };
                let match_only = live || action == "link" || action == "link-free";
                if match_only
                    && (ranges.len() != 1 || targets.get(&ranges[0].0) != Some(&ranges[0].1))
                {
                    continue;
                }
                let (path, state) = resolve(name, &dirs, root_seq);
                if path.len() > 4000 {
                    continue;
                }
                if hits == MAX_HITS {
                    src.emit(json!({"limit":"candidates","position":0}))?;
                    return Ok(());
                }
                hits += 1;
                src.emit(
                    json!({"name":path,"ranges":ranges,"grade":if state=="full" {"B"} else {"C"},
                    "time":0,"why":format!("NTFS 主文件表记录 {id} · {why}"),"current":live,
                    "match_only":match_only,"path_state":state}),
                )?;
            }
            src.emit(json!({"position": (src.size/2)*pass+(src.size/2/count)*(base+amount)}))?;
        }
    }
    src.emit(json!({"position":src.size}))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fragmented() -> (Geometry, Vec<u8>) {
        let g = Geometry {
            cluster: 4096,
            record: 1024,
            length: 4 * MIB,
            mft: 4096,
        };
        let mut attr = vec![0; 64];
        attr[8] = 1;
        attr[24] = 2;
        attr[32] = 64;
        attr[40..48].copy_from_slice(&12288u64.to_le_bytes());
        attr[48..56].copy_from_slice(&9000u64.to_le_bytes());
        attr[56..64].copy_from_slice(&9000u64.to_le_bytes());
        // Two clusters at LCN 20, then one at LCN 5 (signed delta -15).
        attr.extend([0x11, 2, 20, 0x11, 1, 0xf1, 0]);
        (g, attr)
    }

    #[test]
    fn fragmented_stream_and_boundaries() {
        let (g, attr) = fragmented();
        let stream = Stream::parse(&attr, &g).unwrap();
        assert_eq!(
            stream.slice(0, 9000).unwrap(),
            [(81920, 8192), (20480, 808)]
        );
        assert_eq!(stream.slice(8191, 3).unwrap(), [(90111, 1), (20480, 2)]);
        assert!(stream.slice(8192, 809).is_none());
    }

    #[test]
    fn invalid_and_uninitialized_runs() {
        let (g, mut attr) = fragmented();
        attr[56..64].copy_from_slice(&8192u64.to_le_bytes());
        assert!(Stream::parse(&attr, &g).unwrap().slice(0, 9000).is_none());
        attr[69] = 1;
        assert!(Stream::parse(&attr, &g).is_none()); // overlapping physical clusters
        attr[69] = 0xe0;
        assert!(Stream::parse(&attr, &g).is_none()); // negative LCN
        attr[67] = 1;
        assert!(Stream::parse(&attr, &g).is_none()); // sparse
    }

    #[test]
    fn reused_directory_does_not_supply_a_name() {
        let name = Name {
            text: "文档.xls".into(),
            parent: 28,
            seq: 3,
        };
        let parent = Name {
            text: "资料".into(),
            parent: ROOT,
            seq: 1,
        };
        let mut dirs = HashMap::from([(28, (3, parent))]);
        assert_eq!(
            resolve(name.clone(), &dirs, 1),
            ("资料/文档.xls".into(), "full")
        );
        dirs.get_mut(&28).unwrap().0 += 1;
        assert_eq!(resolve(name, &dirs, 1), ("文档.xls".into(), "partial"));
    }
}
