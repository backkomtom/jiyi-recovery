//! Classic TIFF uses offsets relative to the file header, including in SubIFDs.
use super::*;

struct Image {
    end: usize,
    kind: &'static str,
    preview: Option<(usize, usize)>,
}

pub(super) fn detect(data: &[u8]) -> Option<Hit> {
    let image = parse(data, false)?;
    hit(image.kind, image.end, "TIFF 目录、子目录及图像数据范围")
}

/// Only expose a JPEG explicitly referenced by a TIFF directory.
pub fn embedded_jpeg(data: &[u8]) -> Option<&[u8]> {
    let (offset, n) = parse(data, true)?.preview?;
    let bytes = data.get(offset..offset + n)?;
    (jpeg(bytes)?.n == n).then_some(bytes)
}

fn parse(b: &[u8], preview_only: bool) -> Option<Image> {
    if !matches!(b.get(..4)?, b"II*\0" | b"MM\0*") {
        return None;
    }
    let little = b[0] == b'I';
    let value = |pos: usize, width: usize| -> Option<usize> {
        let raw = b.get(pos..pos + width)?;
        Some(if little {
            raw.iter()
                .rev()
                .fold(0usize, |acc, &v| acc * 256 + v as usize)
        } else {
            raw.iter().fold(0usize, |acc, &v| acc * 256 + v as usize)
        })
    };
    let mut pending = vec![value(4, 4)?];
    let mut seen = std::collections::HashSet::new();
    let mut dng = false;
    let mut raw = false;
    let mut make = &[][..];
    let mut preview = None;
    let mut image = false;
    let mut total_offsets = 0;
    let mut end = 8;
    while let Some(dir) = pending.pop() {
        if dir < 8 || seen.len() >= 64 || !seen.insert(dir) {
            return None;
        }
        let mut jpeg_offset = None;
        let mut jpeg_size = None;
        let entries = value(dir, 2)?;
        if entries == 0 || entries > 2048 {
            return None;
        }
        let mut offsets = vec![];
        let mut lengths = vec![];
        for i in 0..entries {
            let pos = dir + 2 + 12 * i;
            let tag = value(pos, 2)?;
            let ty = value(pos + 2, 2)?;
            let width = match ty {
                1 | 2 | 6 | 7 => 1,
                3 | 8 => 2,
                4 | 9 | 11 | 13 => 4,
                5 | 10 | 12 => 8,
                _ => return None,
            };
            let count = value(pos + 4, 4)?;
            let len = width * count;
            let addr = if len > 4 { value(pos + 8, 4)? } else { pos + 8 };
            end = end.max(addr + len);
            if !preview_only && end > b.len() {
                return None;
            }
            match tag {
                271 if ty == 2 && len <= 128 => make = b.get(addr..addr + len)?,
                50706 if ty == 1 && count == 4 && b.get(addr) == Some(&1) => dng = true,
                262 if ty == 3 && count == 1 && matches!(value(addr, 2)?, 32803 | 34892) => {
                    raw = true
                }
                330 | 34665 | 34853 | 40965 if matches!(ty, 4 | 13) => {
                    if pending.len() + count > 64 {
                        return None;
                    }
                    for j in 0..count {
                        pending.push(value(addr + 4 * j, 4)?);
                    }
                }
                513 if count == 1 && ty == 4 => jpeg_offset = Some(value(addr, 4)?),
                514 if count == 1 && ty == 4 => jpeg_size = Some(value(addr, 4)?),
                _ => (),
            }
            if matches!(tag, 273 | 279 | 324 | 325) {
                total_offsets += count;
                if count > 65536 || total_offsets > 262144 || !matches!(ty, 3 | 4) {
                    return None;
                }
                let list = if matches!(tag, 273 | 324) {
                    &mut offsets
                } else {
                    &mut lengths
                };
                for j in 0..count {
                    list.push(value(addr + j * width, width)?)
                }
            }
        }
        if let (Some(pos), Some(n)) = (jpeg_offset, jpeg_size) {
            if n == 0 || pos < 8 {
                return None;
            }
            if pos + n <= b.len() && b[pos..].starts_with(b"\xff\xd8\xff") {
                preview = Some((pos, n));
                if preview_only {
                    return Some(Image {
                        kind: "tiff",
                        end: pos + n,
                        preview,
                    });
                }
            }
            end = end.max(pos + n);
            image = true;
        } else if jpeg_offset.is_some() || jpeg_size.is_some() {
            return None;
        }
        if offsets.len() != lengths.len() {
            return None;
        }
        for (offset, n) in offsets.into_iter().zip(lengths) {
            if offset < 8 || n == 0 {
                return None;
            }
            end = end.max(offset + n);
            image = true;
        }
        let next = dir + 2 + entries * 12;
        end = end.max(next + 4);
        let linked = value(next, 4)?;
        if linked != 0 {
            pending.push(linked);
        }
    }
    if !image {
        return None;
    }
    let kind = if dng {
        "dng"
    } else if b.get(8..12) == Some(b"CR\x02\0") && little && seen.contains(&le(b, 12)) {
        "cr2"
    } else if raw && make.starts_with(b"NIKON") {
        "nef"
    } else if raw && make.starts_with(b"SONY") {
        "arw"
    } else if raw {
        "raw"
    } else {
        "tiff"
    };
    Some(Image { kind, end, preview })
}
