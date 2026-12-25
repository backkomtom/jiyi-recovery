//! LVM2 label and circular text metadata reader. enumerate returns name (VG/LV),
//! size, seqno and unsupported. open resolves linear and striped LVs from
//! bounded PV slices of a Reader (a linear concatenation may hold multiple PVs).
//! view.layers: {kind:"lvm",pvs:[[base,len],...],name:"vg/lv"}. No dm writes.
use crate::discover::{probe::bytes, Reader};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io};
fn bad() -> io::Error {
    io::Error::other("LVM2 卷描述或物理范围无效")
}
fn u64at(b: &[u8], p: usize) -> u64 {
    u64::from_le_bytes(b[p..p + 8].try_into().unwrap())
}
fn u32at(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes(b[p..p + 4].try_into().unwrap())
}
fn crc(b: &[u8]) -> u32 {
    let mut c = 0xf597a6cfu32;
    for &v in b {
        c ^= v as u32;
        for _ in 0..8 {
            c = (c >> 1) ^ if c & 1 == 1 { 0xedb88320 } else { 0 }
        }
    }
    c
}
struct Pv {
    id: String,
    base: u64,
    size: u64,
    areas: Vec<(u64, u64)>,
}
fn label(b: &[u8], sector: u64, base: u64, len: u64) -> Option<Pv> {
    if b.len() < 512
        || &b[..8] != b"LABELONE"
        || &b[24..32] != b"LVM2 001"
        || u64at(b, 8) != sector
        || u32at(b, 16) != crc(&b[20..512])
    {
        return None;
    }
    let at = u32at(b, 20) as usize;
    if !(32..=424).contains(&at) {
        return None;
    }
    let uuid = &b[at..at + 32];
    if !uuid.iter().all(u8::is_ascii_alphanumeric) {
        return None;
    }
    let size = u64at(b, at + 32);
    if size < 4096 || size > len {
        return None;
    }
    let mut it = b[at + 40..512].chunks_exact(16);
    let mut areas = vec![];
    for list in 0..2 {
        loop {
            let row = it.next()?;
            let pos = u64at(row, 0);
            let n = u64at(row, 8);
            if pos == 0 {
                break;
            }
            if pos >= size || n > size - pos {
                return None;
            }
            if list == 1 && n >= 512 {
                areas.push((base.checked_add(pos)?, n))
            }
        }
    }
    Some(Pv {
        id: String::from_utf8(uuid.to_vec()).ok()?,
        base,
        size,
        areas,
    })
}
pub fn detect(b: &[u8], base: u64, len: u64) -> Option<u64> {
    b.chunks_exact(512)
        .take(4)
        .enumerate()
        .find_map(|(i, s)| label(s, i as u64, base, len).map(|p| p.size))
}
fn metadata(r: &dyn Reader, at: u64, len: u64) -> Option<Vec<u8>> {
    let h = bytes(r, at, 512).ok()?;
    if &h[4..20] != b" LVM2 x[5A%r0N*>"
        || u32at(&h, 0) != crc(&h[4..])
        || u32at(&h, 20) != 1
        || u64at(&h, 32) != len
        || u32at(&h, 60) & 1 != 0
    {
        return None;
    }
    let p = u64at(&h, 40);
    let n = u64at(&h, 48);
    if p < 512 || p >= len || n == 0 || n > 16 << 20 || n > len - 512 {
        return None;
    }
    let first = n.min(len - p);
    let mut raw = bytes(r, at + p, first as usize).ok()?;
    if n > first {
        raw.extend(bytes(r, at + 512, (n - first) as usize).ok()?)
    }
    (crc(&raw) == u32at(&h, 56)).then_some(raw)
}
#[derive(Default)]
struct Node<'a> {
    fields: BTreeMap<&'a str, Vec<&'a str>>,
    children: BTreeMap<&'a str, Node<'a>>,
}
impl<'a> Node<'a> {
    fn val(&self, key: &str) -> Option<&'a str> {
        self.fields.get(key)?.first().copied()
    }
    fn num(&self, key: &str) -> Option<u64> {
        self.val(key)?.parse().ok()
    }
}
fn parse(text: &str) -> Option<Node<'_>> {
    let mut rest = text.trim_end_matches('\0');
    let mut words = vec![];
    while !rest.is_empty() {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        if words.len() > 300000 {
            return None;
        }
        let end = match rest.as_bytes()[0] {
            b'#' => {
                rest = rest.split_once('\n').map_or("", |(_, t)| t);
                continue;
            }
            b'"' => {
                let end = rest[1..].find('"')? + 1;
                words.push(&rest[1..end]);
                rest = &rest[end + 1..];
                continue;
            }
            b'{' | b'}' | b'=' | b',' | b'[' | b']' => 1,
            _ => rest
                .find(|c: char| c.is_whitespace() || "{}=,[]#".contains(c))
                .unwrap_or(rest.len()),
        };
        if end == 0 {
            return None;
        }
        words.push(&rest[..end]);
        rest = &rest[end..]
    }
    fn group<'a>(it: &mut impl Iterator<Item = &'a str>, depth: u8) -> Option<Node<'a>> {
        if depth > 12 {
            return None;
        }
        let mut node = Node::default();
        while let Some(k) = it.next() {
            if k == "}" {
                return (depth != 0).then_some(node);
            }
            match it.next()? {
                "{" => {
                    if node.children.insert(k, group(it, depth + 1)?).is_some() {
                        return None;
                    }
                }
                "=" => {
                    let v = it.next()?;
                    let mut list = vec![];
                    if v == "[" {
                        loop {
                            match it.next()? {
                                "]" => break,
                                "," => (),
                                x => list.push(x),
                            }
                        }
                    } else {
                        list.push(v)
                    }
                    if node.fields.insert(k, list).is_some() {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        (depth == 0).then_some(node)
    }
    group(&mut words.into_iter(), 0)
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Selection {
    pub pvs: Vec<(u64, u64)>,
    pub name: String,
}
#[derive(Serialize)]
pub struct Info {
    pub name: String,
    pub size: u64,
    pub seqno: u64,
    pub unsupported: Option<String>,
}
struct Segment {
    start: u64,
    end: u64,
    unit: u64,
    legs: Vec<u64>,
}
pub struct Map {
    pub selection: Selection,
    pub size: u64,
    segments: Vec<Segment>,
}
impl Map {
    pub fn read(&self, r: &dyn Reader, mut b: &mut [u8], mut pos: u64) -> io::Result<()> {
        if b.len() as u64 > self.size.saturating_sub(pos) {
            return Err(bad());
        }
        while !b.is_empty() {
            let s = self
                .segments
                .get(self.segments.partition_point(|s| s.end <= pos))
                .ok_or_else(bad)?;
            let x = pos - s.start;
            let chunk = x / s.unit;
            let width = s.legs.len() as u64;
            let at = s.legs[(chunk % width) as usize] + chunk / width * s.unit + x % s.unit;
            let n = (b.len() as u64).min(s.end - pos).min(s.unit - x % s.unit) as usize;
            r.read_exact_at(&mut b[..n], at)?;
            b = &mut b[n..];
            pos += n as u64
        }
        Ok(())
    }
}
fn segments(vg: &Node, lv: &Node, pvs: &[Pv]) -> io::Result<Vec<Segment>> {
    let pe = vg
        .num("extent_size")
        .and_then(|v| v.checked_mul(512))
        .filter(|&n| n >= 512)
        .ok_or_else(bad)?;
    let defs = vg.children.get("physical_volumes").ok_or_else(bad)?;
    let mut lines = vec![];
    for (&key, s) in &lv.children {
        if !key.starts_with("segment") {
            continue;
        }
        if !matches!(s.val("type"), Some("striped" | "linear")) {
            return Err(io::Error::other(
                "暂不支持 thin、快照、镜像或其他特殊 LVM 段",
            ));
        }
        let start = s
            .num("start_extent")
            .and_then(|n| n.checked_mul(pe))
            .ok_or_else(bad)?;
        let len = s
            .num("extent_count")
            .and_then(|n| n.checked_mul(pe))
            .filter(|&n| n > 0)
            .ok_or_else(bad)?;
        let end = start.checked_add(len).ok_or_else(bad)?;
        let stripes = s.fields.get("stripes").ok_or_else(bad)?;
        let width = s.num("stripe_count").unwrap_or(1);
        if !(1..=32).contains(&width) || stripes.len() != 2 * width as usize || len % width != 0 {
            return Err(bad());
        }
        let unit = if width == 1 {
            len
        } else {
            s.num("stripe_size")
                .and_then(|n| n.checked_mul(512))
                .filter(|n| n.is_power_of_two() && (len / width) % n == 0)
                .ok_or_else(bad)?
        };
        let mut legs = vec![];
        for pair in stripes.chunks_exact(2) {
            let def = defs.children.get(pair[0]).ok_or_else(bad)?;
            let id = def
                .val("id")
                .filter(|s| s.len() <= 64)
                .ok_or_else(bad)?
                .replace('-', "");
            let pv = pvs
                .iter()
                .find(|p| p.id == id)
                .ok_or_else(|| io::Error::other("逻辑卷缺少物理卷"))?;
            let first = pair[1].parse::<u64>().map_err(|_| bad())?;
            let offset = def
                .num("pe_start")
                .and_then(|x| x.checked_mul(512))
                .and_then(|p| p.checked_add(first.checked_mul(pe)?))
                .ok_or_else(bad)?;
            if offset < 2048
                || len / width > pv.size.saturating_sub(offset)
                || len / width / pe > def.num("pe_count").ok_or_else(bad)?.saturating_sub(first)
            {
                return Err(bad());
            }
            legs.push(pv.base + offset)
        }
        lines.push(Segment {
            start,
            end,
            unit,
            legs,
        })
    }
    lines.sort_by_key(|s| s.start);
    if Some(lines.len() as u64) != lv.num("segment_count")
        || lines.first().is_none_or(|s| s.start != 0)
        || lines.windows(2).any(|x| x[0].end != x[1].start)
    {
        return Err(bad());
    }
    Ok(lines)
}
fn collect(
    r: &dyn Reader,
    size: u64,
    slices: &[(u64, u64)],
    want: Option<&str>,
) -> io::Result<(Vec<Info>, Option<Map>)> {
    if !(1..=32).contains(&slices.len()) {
        return Err(bad());
    }
    let mut pvs = Vec::new();
    let mut best = None;
    let mut seq = 0;
    let mut group = String::new();
    for &(base, len) in slices {
        if len < 2048 || len > size.saturating_sub(base) {
            return Err(bad());
        }
        let h = bytes(r, base, 2048)?;
        let pv = h
            .chunks_exact(512)
            .enumerate()
            .find_map(|(i, b)| label(b, i as u64, base, len))
            .ok_or_else(bad)?;
        if pvs
            .iter()
            .any(|p: &Pv| p.id == pv.id || p.base < base + len && p.base + p.size > base)
        {
            return Err(bad());
        }
        for &(p, n) in pv.areas.iter().take(2) {
            if let Some(data) = metadata(r, p, n) {
                let Some(node) = std::str::from_utf8(&data).ok().and_then(parse) else {
                    continue;
                };
                let Some(vg) = node
                    .children
                    .values()
                    .find(|x| x.children.contains_key("physical_volumes"))
                else {
                    continue;
                };
                let id = vg.val("id").ok_or_else(bad)?;
                if !group.is_empty() && group != id {
                    return Err(bad());
                }
                group = id.into();
                let generation = vg.num("seqno").ok_or_else(bad)?;
                if generation > seq {
                    seq = generation;
                    best = Some(data)
                }
            }
        }
        pvs.push(pv)
    }
    let data = best.ok_or_else(|| io::Error::other("找不到完整的 LVM2 元数据副本"))?;
    let node = parse(std::str::from_utf8(&data).map_err(|_| bad())?).ok_or_else(bad)?;
    let (name, vg) = node
        .children
        .iter()
        .find(|(_, x)| x.children.contains_key("physical_volumes"))
        .ok_or_else(bad)?;
    let mut info = vec![];
    if let Some(lvs) = vg.children.get("logical_volumes") {
        for (key, lv) in &lvs.children {
            if name.len() + key.len() > 255 || info.len() >= 8192 {
                return Err(bad());
            }
            let name = format!("{name}/{key}");
            if want.is_some_and(|s| s != name) {
                continue;
            }
            let map = segments(vg, lv, &pvs);
            if want.is_some() {
                let segments = map?;
                return Ok((
                    info,
                    Some(Map {
                        size: segments.last().ok_or_else(bad)?.end,
                        segments,
                        selection: Selection {
                            name,
                            pvs: slices.to_vec(),
                        },
                    }),
                ));
            }
            info.push(Info {
                name,
                seqno: seq,
                size: map
                    .as_ref()
                    .ok()
                    .and_then(|m| m.last())
                    .map_or(0, |s| s.end),
                unsupported: map.err().map(|e| e.to_string()),
            })
        }
    }
    Ok((info, None))
}
pub fn enumerate(r: &dyn Reader, size: u64, pvs: &[(u64, u64)]) -> io::Result<Vec<Info>> {
    Ok(collect(r, size, pvs, None)?.0)
}
pub fn open(r: &dyn Reader, size: u64, s: &Selection) -> io::Result<Map> {
    collect(r, size, &s.pvs, Some(&s.name))?
        .1
        .ok_or_else(|| io::Error::other("未找到指定逻辑卷"))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mem(Vec<u8>);
    impl Reader for Mem {
        fn read_exact_at(&self, buf: &mut [u8], pos: u64) -> io::Result<()> {
            let at = pos as usize;
            let end = at.checked_add(buf.len()).ok_or_else(bad)?;
            if end > self.0.len() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf.copy_from_slice(&self.0[at..end]);
            Ok(())
        }
    }
    const PV_LEN: u64 = 1 << 20;
    const META_POS: u64 = 4096;
    const META_LEN: u64 = 4096;
    const DATA: u64 = 8192;

    fn label(mut b: [u8; 512], uuid: &str, size: u64, areas: &[(u64, u64)]) -> [u8; 512] {
        b[..8].copy_from_slice(b"LABELONE");
        b[8..16].copy_from_slice(&0u64.to_le_bytes());
        b[24..32].copy_from_slice(b"LVM2 001");
        let at = 32usize;
        b[20..24].copy_from_slice(&(at as u32).to_le_bytes());
        b[at..at + 32].copy_from_slice(uuid.as_bytes());
        b[at + 32..at + 40].copy_from_slice(&size.to_le_bytes());
        let mut p = at + 40;
        // 数据区列表为空
        p += 16;
        for &(pos, len) in areas {
            b[p..p + 8].copy_from_slice(&pos.to_le_bytes());
            b[p + 8..p + 16].copy_from_slice(&len.to_le_bytes());
            p += 16;
        }
        p += 16; // 终止项
        assert!(p <= 512);
        let sum = crc(&b[20..512]);
        b[16..20].copy_from_slice(&sum.to_le_bytes());
        b
    }
    fn metadata_header(text: &str, _seqno: u32, area_len: u64) -> Vec<u8> {
        let mut h = vec![0u8; 512];
        h[4..20].copy_from_slice(b" LVM2 x[5A%r0N*>");
        h[20..24].copy_from_slice(&1u32.to_le_bytes());
        h[32..40].copy_from_slice(&area_len.to_le_bytes());
        h[40..48].copy_from_slice(&512u64.to_le_bytes());
        h[48..56].copy_from_slice(&(text.len() as u64).to_le_bytes());
        h[56..60].copy_from_slice(&crc(text.as_bytes()).to_le_bytes());
        let sum = crc(&h[4..]);
        h[0..4].copy_from_slice(&sum.to_le_bytes());
        h
    }
    fn place_meta(img: &mut [u8], base: u64, at: u64, text: &str, seqno: u32) {
        assert!(text.len() + 512 <= META_LEN as usize);
        let h = metadata_header(text, seqno, META_LEN);
        img[(base + at) as usize..(base + at) as usize + 512].copy_from_slice(&h);
        let d = (base + at) as usize + 512;
        img[d..d + text.len()].copy_from_slice(text.as_bytes());
    }
    fn vg(seqno: u32, lvs: &str) -> String {
        format!(
            "main {{\n id = \"vg-id\"\n seqno = {seqno}\n extent_size = 8\n physical_volumes {{\n pv0 {{ id = \"{PV0}\" pe_start = 16 pe_count = 250 }}\n pv1 {{ id = \"{PV1}\" pe_start = 16 pe_count = 250 }}\n }}\n logical_volumes {{\n{lvs}\n }}\n}}\n"
        )
    }
    const PV0: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const PV1: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
    const LINEAR: &str = " lvlin { segment_count = 1 segment1 { start_extent = 0 extent_count = 100 type = \"striped\" stripe_count = 1 stripes = [ \"pv0\", 0 ] } }";
    const STRIPED: &str = " lvstripe { segment_count = 1 segment1 { start_extent = 0 extent_count = 4 type = \"striped\" stripe_count = 2 stripes = [ \"pv0\", 0, \"pv1\", 128 ] stripe_size = 8 } }";
    const THIN: &str = " lvthin { segment_count = 1 segment1 { start_extent = 0 extent_count = 4 type = \"thin\" stripe_count = 1 stripes = [ \"pv0\", 0 ] } }";

    fn image(meta: &str, seqno: u32) -> Vec<u8> {
        let mut img = vec![0u8; (2 * PV_LEN) as usize];
        let l0 = label([0; 512], PV0, PV_LEN, &[(META_POS, META_LEN)]);
        let l1 = label([0; 512], PV1, PV_LEN, &[(META_POS, META_LEN)]);
        img[0..512].copy_from_slice(&l0);
        img[PV_LEN as usize..PV_LEN as usize + 512].copy_from_slice(&l1);
        place_meta(&mut img, 0, META_POS, meta, seqno);
        place_meta(&mut img, PV_LEN, META_POS, meta, seqno);
        img
    }

    #[test]
    fn detects_labels_and_enumerates_supported_and_unsupported_lvs() {
        let img = image(&vg(7, &format!("{LINEAR} {STRIPED} {THIN}")), 7);
        let disk = Mem(img);
        assert_eq!(detect(&disk.0[..2048], 0, PV_LEN), Some(PV_LEN));
        assert!(detect(&disk.0[512..2048], 0, PV_LEN).is_none());
        let list = enumerate(&disk, 2 * PV_LEN, &[(0, PV_LEN), (PV_LEN, PV_LEN)]).unwrap();
        let names: Vec<_> = list.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["main/lvlin", "main/lvstripe", "main/lvthin"]);
        assert_eq!(list[0].size, 100 * 4096);
        assert_eq!(list[0].seqno, 7);
        assert!(list[0].unsupported.is_none());
        assert_eq!(list[1].size, 4 * 4096);
        assert!(list[1].unsupported.is_none());
        assert_eq!(list[2].size, 0);
        assert!(list[2].unsupported.as_deref().unwrap().contains("thin"));
    }

    #[test]
    fn linear_and_striped_maps_read_expected_bytes() {
        // 线性卷：pv0 数据区 32768+ 字节。
        let lin: Vec<u8> = (0..(100 * 4096u32)).map(|i| (i % 251) as u8).collect();
        let mut img = image(&vg(2, LINEAR), 2);
        img[DATA as usize..DATA as usize + lin.len()].copy_from_slice(&lin);
        let disk = Mem(img);
        let sel = Selection {
            pvs: vec![(0, PV_LEN)],
            name: "main/lvlin".into(),
        };
        let map = open(&disk, PV_LEN, &sel).unwrap();
        assert_eq!(map.size, 100 * 4096);
        let mut buf = vec![0u8; 10000];
        map.read(&disk, &mut buf, 3000).unwrap();
        assert_eq!(&buf[..4196], &lin[3000..3000 + 4196]);
        let mut tail = vec![0u8; 2000];
        map.read(&disk, &mut tail, map.size - 2000).unwrap();
        assert_eq!(&tail[..], &lin[100 * 4096 - 2000..100 * 4096]);
        assert!(map.read(&disk, &mut [0; 10], map.size - 5).is_err());

        // 条带卷：4 个 4KiB 块，chunk0/2 在 pv0，chunk1/3 在 pv1（首 extent 128）。
        let mut img = image(&vg(2, STRIPED), 2);
        let chunks: Vec<Vec<u8>> = (0..4).map(|c| vec![0x10 + c as u8; 4096]).collect();
        for (i, chunk) in chunks.iter().enumerate() {
            let base = if i % 2 == 0 { 0 } else { PV_LEN };
            let first = if i % 2 == 0 { 0 } else { 128 * 4096 };
            let off = base + DATA + first + (i / 2) as u64 * 4096;
            img[off as usize..off as usize + 4096].copy_from_slice(chunk);
        }
        let disk = Mem(img);
        let sel = Selection {
            pvs: vec![(0, PV_LEN), (PV_LEN, PV_LEN)],
            name: "main/lvstripe".into(),
        };
        let map = open(&disk, 2 * PV_LEN, &sel).unwrap();
        assert_eq!(map.size, 4 * 4096);
        let mut all = vec![0u8; map.size as usize];
        map.read(&disk, &mut all, 0).unwrap();
        let expect: Vec<u8> = chunks.concat();
        assert_eq!(all, expect);
        let mut cross = vec![0u8; 6000];
        map.read(&disk, &mut cross, 3500).unwrap();
        assert_eq!(&cross[..], &expect[3500..9500]);
    }

    #[test]
    fn chooses_newest_valid_metadata_copy_and_falls_back() {
        let old = vg(1, LINEAR);
        let new = vg(5, LINEAR);
        let mut img = vec![0u8; (2 * PV_LEN) as usize];
        let lab = label(
            [0; 512],
            PV0,
            PV_LEN,
            &[(META_POS, META_LEN), (8192, META_LEN)],
        );
        img[0..512].copy_from_slice(&lab);
        place_meta(&mut img, 0, META_POS, &old, 1);
        place_meta(&mut img, 0, 8192, &new, 5);
        let disk = Mem(img.clone());
        let list = enumerate(&disk, PV_LEN, &[(0, PV_LEN)]).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].seqno, 5);

        // 新版副本损坏时回退到旧副本。
        let mut bad = img;
        bad[8192 + 4] ^= 1;
        let disk = Mem(bad);
        let list = enumerate(&disk, PV_LEN, &[(0, PV_LEN)]).unwrap();
        assert_eq!(list[0].seqno, 1);
    }

    #[test]
    fn rejects_bad_slices_missing_pvs_and_unknown_lvs() {
        let meta = vg(3, STRIPED);
        let img = image(&meta, 3);
        let disk = Mem(img);
        assert!(collect(&disk, 2 * PV_LEN, &[], None).is_err());
        // 同一段 PV 重复/重叠。
        assert!(enumerate(&disk, 2 * PV_LEN, &[(0, PV_LEN), (0, PV_LEN)]).is_err());
        assert!(open(
            &disk,
            2 * PV_LEN,
            &Selection {
                pvs: vec![(0, PV_LEN), (0, PV_LEN)],
                name: "main/lvstripe".into()
            }
        )
        .is_err());
        // 缺少 pv1 时条带卷无法映射。
        assert!(open(
            &disk,
            PV_LEN,
            &Selection {
                pvs: vec![(0, PV_LEN)],
                name: "main/lvstripe".into()
            }
        )
        .is_err());
        assert!(open(
            &disk,
            2 * PV_LEN,
            &Selection {
                pvs: vec![(0, PV_LEN), (PV_LEN, PV_LEN)],
                name: "main/nope".into()
            }
        )
        .is_err());
        // 标签校验失败。
        let mut bad = Mem(disk.0.clone());
        bad.0[16] ^= 1;
        assert_eq!(detect(&bad.0[..2048], 0, PV_LEN), None);
    }
}
