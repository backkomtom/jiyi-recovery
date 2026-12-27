use super::*;

// Only read the small tables needed to establish a boundary. All offsets are
// relative to a candidate and must stay in the selected extent.
pub(super) fn binary(src: &Probe, p: usize, max: usize, h: &[u8], sig: &[u8]) -> Option<Hit> {
    let read = |at: usize, n: usize| {
        if at > max || n > max - at {
            return None;
        }
        src.read(p + at, n).ok()
    };
    match sig {
        b"glTF" => {
            let size = le(h, 8);
            let len = le(h, 12);
            if le(h, 4) != 2
                || size > max
                || !size.is_multiple_of(4)
                || len == 0
                || !len.is_multiple_of(4)
                || len > 8 * MIB
                || 20 + len > size
                || h.get(16..20)? != b"JSON"
            {
                return None;
            }
            let data = read(20, len)?;
            let doc: serde_json::Value = serde_json::from_slice(&data).ok()?;
            if doc["asset"]["version"] != "2.0" {
                return None;
            }
            let mut pos = 20 + len;
            for _ in 0..64 {
                if pos == size {
                    return hit("glb", size, "glTF 2.0 资产信息与分块长度吻合");
                }
                if pos + 8 > size {
                    return None;
                }
                let chunk = read(pos, 8)?;
                let count = le(&chunk, 0);
                if !count.is_multiple_of(4) || count > size - pos - 8 || &chunk[4..] == b"JSON" {
                    return None;
                }
                pos += 8 + count;
            }
        }
        b"BLENDER" => {
            let stride = match h[7] {
                b'_' => 20,
                b'-' => 24,
                _ => return None,
            };
            if !matches!(h[8], b'v' | b'V') || !h[9..12].iter().all(u8::is_ascii_digit) {
                return None;
            }
            let mut dna = false;
            let mut pos = 12;
            for _ in 0..131072 {
                let block = read(pos, stride)?;
                let len = if h[8] == b'v' {
                    le(&block, 4)
                } else {
                    be(&block, 4)
                };
                pos += stride;
                if len > max - pos {
                    return None;
                }
                match &block[..4] {
                    b"ENDB" if len == 0 && dna => {
                        return hit("blend", pos, "Blender 块链、SDNA 与结束块吻合")
                    }
                    b"DNA1" if len >= 8 && read(pos, 8)? == b"SDNANAME" => dna = true,
                    _ if len == 0 => return None,
                    _ => (),
                }
                pos += len;
            }
        }
        b".snd" => {
            let start = be(h, 4);
            let n = be(h, 8);
            let channels = be(h, 20);
            if (24..=MIB).contains(&start)
                && n > 0
                && n != u32::MAX as usize
                && (1..=32).contains(&channels)
                && matches!(be(h, 12), 1..=7 | 27)
                && (1000..=768000).contains(&be(h, 16))
                && start + n <= max
            {
                return hit("au", start + n, "AU 声道、采样率与音频区长度吻合");
            }
        }
        b"MSCF\0\0\0\0" => {
            let n = le(h, 8);
            let start = le(h, 16);
            let folders = u16le(h, 26);
            let count = u16le(h, 28);
            if n > max
                || h.get(24..26)? != [3, 1]
                || folders == 0
                || count == 0
                || u16le(h, 30) != 0
                || start < 36 + 8 * folders
                || start + count * 17 >= n
            {
                return None;
            }
            let table = read(36, folders * 8)?;
            for row in table.chunks_exact(8) {
                let at = le(row, 0);
                let blocks = u16le(row, 4);
                if blocks == 0
                    || at < start + 17 * count
                    || at + 8 * blocks > n
                    || u16le(row, 6) & 15 > 3
                {
                    return None;
                }
            }
            return hit("cab", n, "CAB 版本、文件表、数据块与柜长吻合");
        }
        b"!<arch>\ndebian-binary" => {
            let mut pos = 8;
            for part in ["debian-binary", "control.tar", "data.tar"] {
                let entry = read(pos, 60)?;
                let name = std::str::from_utf8(&entry[..16])
                    .ok()?
                    .trim_end()
                    .trim_end_matches('/');
                let len = std::str::from_utf8(&entry[48..58])
                    .ok()?
                    .trim()
                    .parse::<usize>()
                    .ok()?;
                pos += 60;
                if &entry[58..] != b"`\n"
                    || len == 0
                    || len > max - pos
                    || !(name == part
                        || part != "debian-binary"
                            && name.strip_prefix(part).is_some_and(|s| {
                                matches!(s, ".xz" | ".gz" | ".zst" | ".lzma" | ".bz2")
                            }))
                {
                    return None;
                }
                if part == "debian-binary" && (len != 4 || read(pos, 4)? != b"2.0\n") {
                    return None;
                }
                pos += len + len % 2;
                if pos > max {
                    return None;
                }
            }
            return hit("deb", pos, "Debian 2.0 标识与控制包、数据包边界吻合");
        }
        b"\x28\xb5\x2f\xfd" => {
            let flags = h[4];
            if flags & 0x18 != 0 {
                return None;
            }
            let single = usize::from(flags & 32 != 0);
            let len = [single, 2, 4, 8][(flags >> 6) as usize];
            let mut pos = 6 - single + [0, 1, 2, 4][(flags & 3) as usize] + len;
            for _ in 0..65536 {
                let block = read(pos, 3)?;
                let header = block[0] as usize | (u16le(&block, 1) << 8);
                let n = header >> 3;
                let kind = (header >> 1) & 3;
                if kind == 3 || n > 131072 {
                    return None;
                }
                pos += 3 + if kind == 1 { 1 } else { n };
                if pos > max {
                    return None;
                }
                if header & 1 != 0 {
                    if flags & 4 != 0 {
                        pos += 4;
                    }
                    return (pos <= max)
                        .then(|| hit("zst", pos, "Zstandard 单帧块链与末块标记，需解压核对"))
                        .flatten();
                }
            }
        }
        b"\0\0\x01\0" | b"\0\0\x02\0" => {
            let count = u16le(h, 4);
            let icon = h[2] == 1;
            if !(1..=256).contains(&count)
                || h.get(9) != Some(&0)
                || le(h, 18) != 6 + count * 16
                || le(h, 14) < 40
            {
                return None;
            }
            let table = read(6, count * 16)?;
            let mut pos = 6 + count * 16;
            let mut spans = Vec::with_capacity(count);
            for entry in table.chunks_exact(16) {
                if entry[3] != 0 || icon && u16le(entry, 4) > 1 {
                    return None;
                }
                spans.push((le(entry, 12), le(entry, 8)));
            }
            spans.sort_unstable();
            for (start, len) in spans {
                if len < 40 || start != pos || len > max - pos {
                    return None;
                }
                let data = read(start, 16)?;
                if !matches!(le(&data, 0), 40 | 108 | 124)
                    && !(data.starts_with(b"\x89PNG\r\n\x1a\n")
                        && &data[12..] == b"IHDR"
                        && read(start + len - 8, 8)? == b"IEND\xaeB\x60\x82")
                {
                    return None;
                }
                pos += len;
            }
            return hit(
                if icon { "ico" } else { "cur" },
                pos,
                "图标目录及各图像偏移、长度与位图或 PNG 头吻合",
            );
        }
        _ => (),
    }
    None
}

pub(super) fn qoi(b: &[u8]) -> Option<Hit> {
    let pixels = be(b, 4).checked_mul(be(b, 8))?;
    if pixels == 0 || pixels > 268_435_456 || !matches!(b.get(12)?, 3 | 4) || *b.get(13)? > 1 {
        return None;
    }
    let mut pos = 14;
    let mut written = 0;
    while written < pixels {
        let op = *b.get(pos)?;
        pos += 1;
        match op {
            0xfe => pos += 3,
            0xff => pos += 4,
            0xc0..=0xfd => written += (op & 63) as usize,
            0x80..=0xbf => pos += 1,
            _ => (),
        }
        written += 1;
    }
    if written != pixels || b.get(pos..pos + 8)? != [0, 0, 0, 0, 0, 0, 0, 1] {
        return None;
    }
    hit("qoi", pos + 8, "QOI 像素指令数量、图像尺寸及尾标记吻合")
}

pub(super) fn xml_root(h: &[u8]) -> Option<(&'static str, &'static str)> {
    let mut root = h;
    if root.starts_with(b"<?xml") {
        root = root.get(find(root, b"?>")? + 2..)?.trim_ascii_start();
        if root.starts_with(b"<!DOCTYPE plist ") {
            root = root.get(find(root, b">")? + 1..)?.trim_ascii_start();
        }
    }
    for &(prefix, ext) in formats::XML_ROOTS {
        let tag = &prefix[1..];
        if root.first() == Some(&b'<')
            && root[1..].starts_with(tag.as_bytes())
            && root
                .get(tag.len() + 1)
                .is_some_and(|c| c.is_ascii_whitespace() || *c == b'>')
        {
            return Some((tag, ext));
        }
    }
    None
}

pub(super) fn xml(b: &[u8]) -> Option<Hit> {
    let (tag, ext) = xml_root(b)?;
    let end = format!("</{tag}>");
    let mut n = find(b, end.as_bytes())? + end.len();
    if n > 8 * MIB {
        return None;
    }
    let input = std::str::from_utf8(&b[..n]).ok()?;
    // Apple's XML property lists use an external DTD declaration. Inspect the
    // root subtree only, leaving all DTD and entity resolution disabled.
    let input =
        if tag == "plist" && input.starts_with("<?xml") && input.contains("<!DOCTYPE plist ") {
            &input[input.find("<plist")?..]
        } else {
            input
        };
    let doc = roxmltree::Document::parse_with_options(
        input,
        roxmltree::ParsingOptions {
            nodes_limit: 100_000,
            ..Default::default()
        },
    )
    .ok()?;
    let root = doc.root_element();
    if root.tag_name().name() != tag || !root.children().any(|n| n.is_element()) {
        return None;
    }
    let child = |name: &str| root.children().any(|node| node.has_tag_name(name));
    let valid = match ext {
        "mm" => child("node") && root.has_attribute("version"),
        "atom" => root.tag_name().namespace() == Some("http://www.w3.org/2005/Atom"),
        "rss" => child("channel"),
        "ttml" => child("body") && root.tag_name().namespace().is_some(),
        "xspf" => child("trackList"),
        "resx" => child("resheader"),
        "ts" => child("context"),
        "ui" => child("widget"),
        "drawio" => child("diagram"),
        "mpd" => child("Period"),
        _ => true,
    };
    if !valid {
        return None;
    }
    if b.get(n..n + 2) == Some(b"\r\n") {
        n += 2;
    } else if b.get(n) == Some(&10) {
        n += 1;
    }
    hit(ext, n, "XML 根元素、子元素与文档边界吻合")
}

// Generic XML needs an explicit declaration. Keep the dedicated validators
// for known document types, including their more restrictive root checks.
pub(super) fn declared_xml(b: &[u8]) -> Option<Hit> {
    let root = b
        .get(find(b, b"?>")? + 2..)?
        .trim_ascii_start()
        .strip_prefix(b"<")?;
    let len = root
        .iter()
        .position(|c| c.is_ascii_whitespace() || *c == b'>')?;
    if !(1..=128).contains(&len) {
        return None;
    }
    let close = [b"</".as_slice(), &root[..len], b">"].concat();
    let end = find(b, &close)? + close.len();
    if end > 8 * MIB {
        return None;
    }
    let text = std::str::from_utf8(&b[..end]).ok()?;
    let doc = roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            nodes_limit: 100_000,
            ..Default::default()
        },
    )
    .ok()?;
    if !doc.root_element().children().any(|n| n.is_element()) {
        return None;
    }
    hit("xml", end, "XML 声明、根元素与子元素闭合")
}
