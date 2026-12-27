//! Contiguous formats with explicit size fields or a bounded directory.
use super::*;

fn word(h: &[u8], pos: usize) -> Option<usize> {
    Some(u16::from_be_bytes(h.get(pos..pos + 2)?.try_into().ok()?) as usize)
}

pub(super) fn probe(src: &Probe, p: usize, max: usize, h: &[u8], sig: &[u8]) -> Option<Hit> {
    let read = |offset: usize, n: usize| {
        if offset.checked_add(n)? > max {
            return None;
        }
        src.read(p + offset, n).ok()
    };
    match sig {
        b"wOFF" | b"wOF2" => {
            let n = be(h, 8);
            let count = word(h, 12)?;
            let woff = sig == b"wOFF";
            let minimum = if woff { 44 + 20 * count } else { 48 + count };
            if !(1..=4096).contains(&count)
                || word(h, 14)? != 0
                || n <= minimum
                || n > max
                || be(h, 16) < 12 + 16 * count
                || !matches!(&h[4..8], b"OTTO" | b"\0\x01\0\0" | b"ttcf")
            {
                return None;
            }
            if woff {
                let table = read(44, 20 * count)?;
                for row in table.chunks_exact(20) {
                    let (off, len) = (be(row, 4), be(row, 8));
                    if off < minimum || off + len > n || len > be(row, 12) {
                        return None;
                    }
                }
            } else if be(h, 20) == 0 || be(h, 20) > n - minimum {
                return None;
            }
            hit(
                if woff { "woff" } else { "woff2" },
                n,
                "Web 字体头、表数与声明长度吻合",
            )
        }
        b"OTTO" | b"\0\x01\0\0" => {
            let count = word(h, 4)?;
            // Some deployed OpenType fonts carry stale search hints. Derive
            // the table bounds from numTables and validate the tables directly.
            if !(4..=256).contains(&count)
                || !h
                    .get(12..16)?
                    .iter()
                    .all(|b| b.is_ascii_graphic() || *b == b' ')
            {
                return None;
            }
            let table = read(12, count * 16)?;
            let mut tags = std::collections::HashSet::new();
            let mut intervals = Vec::with_capacity(count);
            let mut head = false;
            let mut glyphs = false;
            let mut cmap = false;
            let mut end = 12 + 16 * count;
            for row in table.chunks_exact(16) {
                let (off, len) = (be(row, 8), be(row, 12));
                if !off.is_multiple_of(4) || off < 12 + 16 * count || off + len > max {
                    return None;
                }
                if !tags.insert(&row[..4])
                    || !row[..4].iter().all(|b| b.is_ascii_graphic() || *b == b' ')
                {
                    return None;
                }
                if len > 0 {
                    intervals.push((off, off + len));
                }
                end = end.max(off + len);
                match &row[..4] {
                    b"head" if len >= 54 => head = be(&read(off + 12, 4)?, 0) == 0x5f0f3cf5,
                    b"glyf" | b"CFF " | b"CFF2" if len > 0 => glyphs = true,
                    b"cmap" if len >= 4 => cmap = true,
                    _ => (),
                }
            }
            intervals.sort_unstable();
            if !head || !glyphs || !cmap || intervals.windows(2).any(|w| w[0].1 > w[1].0) {
                return None;
            }
            let pad = end.next_multiple_of(4) - end;
            if pad > 0 && end + pad <= max && read(end, pad)?.iter().all(|&x| x == 0) {
                end += pad;
            }
            hit(
                if sig == b"OTTO" { "otf" } else { "ttf" },
                end,
                "字体表目录、字形表与 head 标记吻合",
            )
        }
        b"AT&TFORM" => {
            let n = be(h, 8) + 12;
            if !matches!(h.get(12..16)?, b"DJVU" | b"DJVM")
                || n > max
                || n < 24
                || !matches!(h.get(16..20)?, b"INFO" | b"DIRM")
                || be(h, 20) > n - 24
            {
                return None;
            }
            hit("djvu", n, "DjVu FORM 与首个目录或页面块")
        }
        b"FWS" => {
            let n = le(h, 4);
            let bits = (h[8] >> 3) as usize;
            let tags = 12 + (5 + 4 * bits).div_ceil(8);
            if bits == 0
                || !(1..=50).contains(&h[3])
                || n > max
                || n < tags + 4
                || u16le(h, tags - 2) == 0
            {
                return None;
            }
            let mut at = tags;
            for _ in 0..16384 {
                if at + 2 > n {
                    return None;
                }
                let tag = u16le(&read(at, 2)?, 0);
                at += 2;
                if tag == 0 {
                    return hit("swf", n, "SWF 标签与结束块吻合").filter(|_| at == n);
                }
                if tag & 63 == 63 {
                    if at + 4 > n {
                        return None;
                    }
                    at += 4 + le(&read(at, 4)?, 0);
                } else {
                    at += tag & 63;
                }
            }
            None
        }
        b"\0\0\0\x0cjP  \r\n\x87\n" => {
            if h.get(16..20)? != b"ftyp" || be(h, 12) < 16 {
                return None;
            }
            let kind = match h.get(20..24)? {
                b"jp2 " => "jp2",
                b"jpx " | b"jpxb" => "jpx",
                _ => return None,
            };
            let mut at = 12 + be(h, 12);
            let mut header = false;
            for _ in 0..256 {
                let block = read(at, 8)?;
                let len = be(&block, 0);
                if len < 8 || at + len > max {
                    return None;
                }
                if &block[4..] == b"jp2h" && len >= 30 && read(at + 12, 4)? == b"ihdr" {
                    header = true;
                }
                if &block[4..] == b"jp2c"
                    && header
                    && len >= 12
                    && read(at + 8, 2)? == [255, 79]
                    && read(at + len - 2, 2)? == [255, 217]
                {
                    let mut result = hit(kind, at + len, "JPEG 2000 首个完整码流，可能仍有附加块")?;
                    result.grade = "C";
                    return Some(result);
                }
                at += len;
            }
            None
        }
        b"FUJIFILMCCD-RAW " => {
            let mut end = 108;
            for at in [84, 92, 100] {
                let (off, n) = (be(h, at), be(h, at + 4));
                if n == 0 || off < end || off + n > max {
                    return None;
                }
                end = off + n;
            }
            if read(be(h, 84), 2)? != [255, 216] {
                return None;
            }
            hit("raf", end, "富士 RAW 预览、目录与感光数据区间吻合")
        }
        b"DDS " => {
            let (mut w, mut height) = (le(h, 16), le(h, 12));
            if le(h, 4) != 124
                || le(h, 76) != 32
                || le(h, 112) != 0
                || w == 0
                || height == 0
                || w.max(height) > 65536
            {
                return None;
            }
            let block = match h.get(84..88)? {
                b"DXT1" | b"ATI1" => 8,
                b"DXT3" | b"DXT5" | b"ATI2" => 16,
                _ => return None,
            };
            let levels = le(h, 28).max(1);
            if levels > 1 + w.max(height).ilog2() as usize {
                return None;
            }
            let mut n = 128;
            for _ in 0..levels {
                n += w.div_ceil(4) * height.div_ceil(4) * block;
                w = (w / 2).max(1);
                height = (height / 2).max(1);
            }
            hit("dds", n, "DDS 压缩纹理与各级尺寸吻合")
        }
        b"\x93NUMPY" => numpy(h),
        _ => None,
    }
}

fn numpy(h: &[u8]) -> Option<Hit> {
    let (start, len) = match h[6] {
        1 => (10, u16le(h, 8)),
        2 | 3 => (12, le(h, 8)),
        _ => return None,
    };
    let offset = start + len;
    let header = std::str::from_utf8(h.get(start..offset)?).ok()?;
    if !header.ends_with('\n') || !header.contains("'fortran_order'") {
        return None;
    }
    let dtype = header
        .split_once("'descr'")?
        .1
        .trim()
        .strip_prefix(':')?
        .trim()
        .strip_prefix('\'')?
        .split_once('\'')?
        .0;
    if !matches!(dtype.as_bytes().first()?, b'<' | b'>' | b'|' | b'=')
        || !matches!(
            *dtype.as_bytes().get(1)?,
            b'i' | b'u' | b'f' | b'c' | b'b' | b'S'
        )
    {
        return None;
    }
    let mut bytes = dtype.get(2..)?.parse::<usize>().ok()?;
    let dims = header
        .split_once("'shape'")?
        .1
        .split_once('(')?
        .1
        .split_once(')')?
        .0;
    for d in dims
        .trim()
        .trim_end_matches(',')
        .split(',')
        .filter(|d| !d.is_empty())
    {
        bytes = bytes.checked_mul(d.trim().parse().ok()?)?;
    }
    hit(
        "npy",
        offset.checked_add(bytes)?,
        "NumPy 数组类型、维度与数据长度",
    )
}

pub(super) fn network_graphics(b: &[u8]) -> Option<Hit> {
    let mng = b[0] == 0x89;
    let mut at = 8;
    let mut data = false;
    for _ in 0..65536 {
        let n = be(b, at);
        let kind = b.get(at + 4..at + 8)?;
        let end = at + n + 12;
        if end > b.len() || crc32fast::hash(&b[at + 4..end - 4]) as usize != be(b, end - 4) {
            return None;
        }
        if at == 8 && !matches!((mng, kind, n), (true, b"MHDR", 28) | (false, b"JHDR", 16)) {
            return None;
        }
        data |= matches!(kind, b"IDAT" | b"JDAT") && n > 0;
        if matches!((mng, kind), (true, b"MEND") | (false, b"IEND")) && n == 0 && data {
            return hit(
                if mng { "mng" } else { "jng" },
                end,
                "图像块长度、CRC 和结束标记吻合",
            );
        }
        at = end;
    }
    None
}
