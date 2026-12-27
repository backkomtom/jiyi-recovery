//! Older containers whose length is stored in an allocation header or
//! inferred from a chain of records. Mark inferred boundaries explicitly.
use super::*;

pub(super) fn access(data: &[u8], last: bool) -> Option<Hit> {
    let (kind, page) = match (data.get(4..19)?, data.get(20)?) {
        (b"Standard Jet DB", 0) => ("mdb", 2048),
        (b"Standard Jet DB", 1) => ("mdb", 4096),
        (b"Standard ACE DB", 2..=6) => ("accdb", 4096),
        _ => return None,
    };
    if data[19] != 0 {
        return None;
    }
    let mut pos = page;
    let mut tables = 0;
    let mut rows = 0;
    while pos + page <= data.len() {
        let record = &data[pos..pos + page];
        if !matches!(record[1], 0 | 1) || !(1..=5).contains(&record[0]) || u16le(record, 2) > page {
            break;
        }
        if record[0] == 2 {
            tables += 1;
        }
        if record[0] == 1 && le(record, 4) > 0 {
            rows += 1;
        }
        pos += page;
    }
    if tables == 0 || rows == 0 || !last && pos + page > data.len() {
        return None;
    }
    partial(
        kind,
        pos,
        "Access 文件头及连续表页和数据页，仅确认片段，请核对表与记录",
    )
}

pub(super) fn outlook(h: &[u8], max: usize) -> Option<Hit> {
    let kind = match h.get(8..10)? {
        b"SM" => "pst",
        b"SO" => "ost",
        _ => return None,
    };
    let (offset, width) = match u16le(h, 10) {
        14 | 15 => (168, 4),
        23 | 36 => (184, 8),
        _ => return None,
    };
    if h.get(14..16)? != [1, 1] {
        return None;
    }
    let int = |pos| if width == 8 { wide(h, pos) } else { le(h, pos) };
    let size = int(offset);
    let unit = if u16le(h, 10) == 36 { 4096 } else { 512 };
    if size < 3 * unit
        || size > max
        || !size.is_multiple_of(unit)
        || int(offset + 5 * width) == int(offset + 7 * width)
    {
        return None;
    }
    // ROOT: EOF, last AMap, free counts, then NBT and BBT BREF pairs.
    for index in [5, 7] {
        let page = int(offset + index * width);
        if page < unit || page > size - unit || !page.is_multiple_of(unit) {
            return None;
        }
    }
    hit(
        kind,
        size,
        "Outlook 存储头、文件长度和两棵索引树根页位置吻合",
    )
}

pub(super) fn dwg(h: &[u8], max: usize) -> Option<Hit> {
    // R13–2000 have an unencoded section locator at 0x15. Later formats
    // require a different section map. Never rely on the AC version alone.
    if h.get(6..11)? != [0; 5] {
        return None;
    }
    let count = le(h, 21);
    if !(3..=16).contains(&count) {
        return None;
    }
    let start = 25 + count * 9;
    if h.get(start + 2..start + 18)?
        != b"\x95\xa0\x4e\x28\x99\x82\x1a\xe5\x5e\x41\xe0\x5f\x9d\x3a\x4d\0"
    {
        return None;
    }
    let mut end = start + 18;
    let mut required = 0;
    for entry in h[25..start].chunks_exact(9) {
        let pos = le(entry, 1);
        let size = le(entry, 5);
        if size == 0 {
            continue;
        }
        if pos < start + 18 || pos + size > max {
            return None;
        }
        if entry[0] < 3 {
            required |= 1 << entry[0];
        }
        end = end.max(pos + size);
    }
    if required != 7 {
        return None;
    }
    partial(
        "dwg",
        end,
        "DWG R13–2000 节目录和结束哨兵吻合，尾部附加数据需复核",
    )
}

pub(super) fn rpm(src: &Probe, p: usize, max: usize, h: &[u8]) -> Option<Hit> {
    if !matches!(h[4], 3 | 4) || h.get(78..80)? != [0, 5] {
        return None;
    }
    let mut pos = 96;
    let mut size = None;
    for signature in [true, false] {
        if pos + 16 > max {
            return None;
        }
        let header = src.read(p + pos, 16).ok()?;
        if header[..8] != [0x8e, 0xad, 0xe8, 1, 0, 0, 0, 0] {
            return None;
        }
        let (count, n) = (be(&header, 8), be(&header, 12));
        if !(1..=65536).contains(&count) || n > 16 * MIB {
            return None;
        }
        let end = pos + 16 + count * 16 + n;
        if end > max {
            return None;
        }
        let bytes = src.read(p + pos + 16, end - pos - 16).ok()?;
        let store = &bytes[count * 16..];
        let mut named = false;
        for entry in bytes[..count * 16].chunks_exact(16) {
            let off = be(entry, 8);
            if off > n {
                return None;
            }
            match (signature, be(entry, 0), be(entry, 4), be(entry, 12)) {
                (true, 1000, 4, 1) if off + 4 <= n => size = Some(be(store, off)),
                (true, 270, 5, 1) if off + 8 <= n => {
                    size = Some((be(store, off) << 32) | be(store, off + 4))
                }
                (false, 1000, 6, 1) => {
                    named = store[off..]
                        .iter()
                        .position(|&b| b == 0)
                        .is_some_and(|v| v > 0)
                }
                _ => (),
            }
        }
        if !signature {
            let total = pos.checked_add(size?)?;
            if !named || total <= end || total > max {
                return None;
            }
            return hit(
                "rpm",
                total,
                "RPM 引导区、签名头声明长度与软件包名吻合，未验数字签名",
            );
        }
        pos = end.next_multiple_of(8);
    }
    None
}

// bzip2 block and end markers need not be byte aligned. The combined CRC
// checks the sequence of stored block CRCs, not the inflated data.
pub(super) fn bzip(data: &[u8]) -> Option<Hit> {
    if !matches!(data.get(3)?, b'1'..=b'9') || data.get(4..10)? != b"1AY&SY" {
        return None;
    }
    let mut combined = be(data, 10) as u32;
    let mut bits = 0u64;
    for (i, &byte) in data.iter().enumerate().skip(14) {
        bits = (bits << 8) | u64::from(byte);
        if i < 19 {
            continue;
        }
        for padding in 0..8 {
            let marker = (bits >> padding) & 0xffffffffffff;
            if !matches!(marker, 0x314159265359 | 0x177245385090) {
                continue;
            }
            let checksum = (((bits & 255) << 32 | be(data, i + 1) as u64) >> padding) as u32;
            if i + 5 > data.len() {
                return None;
            }
            if marker == 0x177245385090 {
                if checksum != combined || data[i + 4] & ((1 << padding) - 1) != 0 {
                    return None;
                }
                return hit(
                    "bz2",
                    i + 5,
                    "bzip2 块标记、尾标记与组合 CRC 一致，内容待解压核对",
                );
            }
            combined = combined.rotate_left(1) ^ checksum;
        }
    }
    None
}

/// Palm database record offsets and the MOBI end-of-file record provide a
/// boundary for books that still have a complete record directory.
pub(super) fn mobi(src: &Probe, p: usize, max: usize, h: &[u8]) -> Option<Hit> {
    let count = usize::from(u16::from_be_bytes(h.get(76..78)?.try_into().ok()?));
    if count < 3 || 78 + count * 8 > max {
        return None;
    }
    let table = src.read(p + 78, count * 8).ok()?;
    let mut last = 77 + table.len();
    for row in table.chunks_exact(8) {
        let pos = be(row, 0);
        if pos <= last || pos + 4 > max {
            return None;
        }
        last = pos;
    }
    let first = be(&table, 0);
    if be(&table, 8) < first + 24
        || src.read(p + first + 16, 4).ok()? != b"MOBI"
        || src.read(p + last, 4).ok()? != [0xe9, 0x8e, 0x0d, 0x0a]
    {
        return None;
    }
    hit(
        "mobi",
        last + 4,
        "Palm 电子书记录目录、MOBI 头和结束记录吻合",
    )
}
