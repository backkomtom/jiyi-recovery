//! Bounded probes for additional contiguous formats. Large payloads are skipped
//! by length so an invalid header never triggers an unbounded allocation.
use super::*;

fn word(b: &[u8], start: usize) -> Option<usize> {
    Some(u16::from_be_bytes(b.get(start..start + 2)?.try_into().ok()?) as usize)
}

pub(super) fn midi(src: &Probe, p: usize, max: usize, h: &[u8]) -> Option<Hit> {
    let tracks = word(h, 10)?;
    if be(h, 4) != 6 || word(h, 8)? > 2 || !(1..=1024).contains(&tracks) || word(h, 12)? == 0 {
        return None;
    }
    let mut cursor = 14;
    for _ in 0..tracks {
        if cursor + 8 > max {
            return None;
        }
        let header = src.read(p + cursor, 8).ok()?;
        let size = be(&header, 4);
        if !header.starts_with(b"MTrk") || size < 4 {
            return None;
        }
        cursor += 8 + size;
        if cursor > max || src.read(p + cursor - 3, 3).ok()? != b"\xff\x2f\0" {
            return None;
        }
    }
    hit("mid", cursor, "MIDI 音轨数量、长度与结束事件吻合")
}

pub(super) fn aiff(src: &Probe, p: usize, max: usize, h: &[u8]) -> Option<Hit> {
    let kind = match h.get(8..12)? {
        b"AIFF" => "aiff",
        b"AIFC" => "aifc",
        _ => return None,
    };
    let end = be(h, 4) + 8;
    if end > max {
        return None;
    }
    let mut pos = 12;
    let mut common = false;
    let mut sound = false;
    for _ in 0..4096 {
        if pos == end && common && sound {
            return hit(kind, end, "AIFF 声道信息、音频块与容器边界吻合");
        }
        if pos + 8 > end {
            break;
        }
        let block = src.read(p + pos, 8).ok()?;
        let n = be(&block, 4);
        common |= block.starts_with(b"COMM") && n >= 18;
        sound |= block.starts_with(b"SSND") && n >= 8;
        pos += 8 + n + n % 2;
    }
    None
}

pub(super) fn icns(src: &Probe, p: usize, max: usize, h: &[u8]) -> Option<Hit> {
    let size = be(h, 4);
    if size < 16 || size > max {
        return None;
    }
    let mut offset = 8;
    for _ in 0..4096 {
        if offset + 8 > size {
            return None;
        }
        let block = src.read(p + offset, 8).ok()?;
        let length = be(&block, 4);
        if length < 8 || !block[..4].is_ascii() {
            return None;
        }
        offset += length;
        if offset == size {
            return hit("icns", size, "ICNS 容器与图标块边界吻合");
        }
    }
    None
}

pub(super) fn psd(src: &Probe, p: usize, max: usize, h: &[u8]) -> Option<Hit> {
    if word(h, 4)? != 1 || h.get(6..12)? != [0u8; 6] || h.len() < 26 {
        return None;
    }
    let channels = word(h, 12)?;
    let rows = be(h, 14);
    let width = be(h, 18);
    let bits = word(h, 22)?;
    if !(1..=56).contains(&channels)
        || !(1..=30000).contains(&rows)
        || !(1..=30000).contains(&width)
        || !matches!(bits, 1 | 8 | 16 | 32)
        || word(h, 24)? > 9
    {
        return None;
    }
    let mut pos = 26;
    // Color data, resource blocks, then layer and mask data.
    for _ in 0..3 {
        if pos + 4 > max {
            return None;
        }
        pos += 4 + be(&src.read(p + pos, 4).ok()?, 0);
    }
    if pos + 2 > max {
        return None;
    }
    let compression = word(&src.read(p + pos, 2).ok()?, 0)?;
    pos += 2;
    match compression {
        0 => pos += (width * bits).div_ceil(8) * rows * channels,
        1 => {
            let bytes = rows * channels * 2;
            if pos + bytes > max {
                return None;
            }
            let sizes = src.read(p + pos, bytes).ok()?;
            pos += bytes;
            for entry in sizes.chunks_exact(2) {
                let len = word(entry, 0)?;
                if len == 0 {
                    return None;
                }
                pos += len;
            }
        }
        _ => return None,
    }
    hit("psd", pos, "PSD 图层区与原始或 RLE 合成图像长度")
}

pub(crate) fn ebml_size(b: &[u8]) -> Option<(usize, usize)> {
    let width = b.first()?.leading_zeros() as usize + 1;
    if width > 8 {
        return None;
    }
    let marker = 1usize << (7 * width);
    let size = b
        .get(..width)?
        .iter()
        .fold(0usize, |a, &v| a * 256 + v as usize)
        - marker;
    // A streaming segment with unknown length has all size bits set.
    (size != marker - 1).then_some((width, size))
}

pub(super) fn matroska(src: &Probe, p: usize, max: usize, h: &[u8]) -> Option<Hit> {
    let (width, size) = ebml_size(&h[4..])?;
    let cursor = 4 + width + size;
    let header = h.get(..cursor)?;
    let kind = if find(header, b"\x42\x82\x84webm").is_some() {
        "webm"
    } else if find(header, b"\x42\x82\x88matroska").is_some() {
        "mkv"
    } else {
        return None;
    };
    if h.get(cursor..cursor + 4)? != b"\x18\x53\x80\x67" {
        return None;
    }
    let (width, length) = ebml_size(&h[cursor + 4..])?;
    let start = cursor + 4 + width;
    if start + length > max {
        return None;
    }
    let body = src.read(p + start, length.min(65536)).ok()?;
    find(&body, b"\x15\x49\xa9\x66")?;
    find(&body, b"\x16\x54\xae\x6b")?;
    if start + length <= 8 * MIB {
        let data = src.read(p, start + length).ok()?;
        if video::matroska_valid(&data, kind) == Some(false) {
            return Some(Hit {
                kind: kind.into(),
                n: start + length,
                grade: "C",
                why: "MKV/WebM 索引或块未确认，可尝试查找碎片与视频".into(),
            });
        }
    }
    hit(
        kind,
        start + length,
        "EBML 类型、有限段长度、媒体信息和轨道标记",
    )
}

fn vint(b: &[u8], index: &mut usize) -> Option<usize> {
    let mut result = 0;
    for shift in (0..56).step_by(7) {
        let next = *b.get(*index)?;
        *index += 1;
        result |= ((next & 127) as usize) << shift;
        if next < 128 {
            return Some(result);
        }
    }
    None
}

fn rar_end(n: usize, version: usize, volume: bool) -> Option<Hit> {
    let details = if volume {
        "分卷片段，需收集同组其他分卷"
    } else {
        "归档结束标记"
    };
    Some(Hit {
        kind: "rar".into(),
        n,
        why: format!("RAR {version} 块头 CRC · {details}"),
        grade: if volume { "C" } else { "B" },
    })
}

pub(super) fn rar(src: &Probe, p: usize, max: usize, h: &[u8]) -> Option<Hit> {
    let v5 = h.starts_with(b"Rar!\x1a\x07\x01\0");
    if !v5 && h[6] != 0 {
        return None;
    }
    let mut volume = false;
    let mut pos = if v5 { 8 } else { 7 };
    for index in 0..32768 {
        if pos + 7 > max {
            return None;
        }
        let prefix = src.read(p + pos, (max - pos).min(16)).ok()?;
        let mut offset = 4;
        let size = if v5 {
            let n = vint(&prefix, &mut offset)?;
            offset + n
        } else {
            u16le(&prefix, 5)
        };
        if !(7..=2 * MIB).contains(&size) || pos + size > max {
            return None;
        }
        let block = src.read(p + pos, size).ok()?;
        pos += size;
        let payload = if v5 {
            if le(&block, 0) != crc32fast::hash(&block[4..]) as usize {
                return None;
            }
            let kind = vint(&block, &mut offset)?;
            if index == 0 && kind != 1 {
                return None;
            }
            let flags = vint(&block, &mut offset)?;
            if flags & 1 != 0 {
                vint(&block, &mut offset)?;
            }
            let len = if flags & 2 != 0 {
                vint(&block, &mut offset)?
            } else {
                0
            };
            if kind == 1 {
                volume |= vint(&block, &mut offset)? & 1 != 0;
            }
            if kind == 5 && len == 0 {
                volume |= vint(&block, &mut offset)? & 1 != 0;
                return rar_end(pos, 5, volume);
            }
            len
        } else {
            if u16le(&block, 0) != (crc32fast::hash(&block[2..]) as usize & 0xffff)
                || (index == 0 && block[2] != 0x73)
            {
                return None;
            }
            let flags = u16le(&block, 3);
            if block[2] == 0x73 {
                volume |= flags & 1 != 0;
            }
            if block[2] == 0x7b {
                return rar_end(pos, 4, volume || flags & 1 != 0);
            }
            if block[2] == 0x74 && flags & 0x100 != 0 {
                return None;
            }
            if flags & 0x8000 != 0 || block[2] == 0x74 {
                le(block.get(7..11)?, 0)
            } else {
                0
            }
        };
        if payload > max - pos {
            return None;
        }
        pos += payload;
    }
    None
}

pub(super) fn has_svg_root(h: &[u8]) -> bool {
    let Some(end) = find(h, b"?>") else {
        return false;
    };
    h[end + 2..].trim_ascii_start().starts_with(b"<svg")
}

pub(super) fn svg(b: &[u8]) -> Option<Hit> {
    let start = find(b, b"<svg")?;
    let n = start + find(&b[start..], b"</svg>")? + 6;
    if find(&b[start + 4..n], b"<svg").is_some() || b[..n].contains(&0) {
        return None;
    }
    let mut r = hit("svg", n, "SVG 起止标记，需核对图像内容")?;
    r.grade = "C";
    Some(r)
}

pub(super) fn record(b: &[u8], closing: &[u8], kind: &str) -> Option<Hit> {
    let end = find(b, closing)?;
    if !b[..end].ends_with(b"\n")
        || b[..end].contains(&0)
        || find(&b[..end], b"\nVERSION:").is_none()
    {
        return None;
    }
    let mut n = end + closing.len();
    if b[n..].starts_with(b"\r\n") {
        n += 2;
    } else if b[n..].starts_with(b"\n") {
        n += 1;
    }
    hit(kind, n, "联系人或日历记录版本、起止标记吻合")
}
