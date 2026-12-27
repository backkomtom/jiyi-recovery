//! Inspect a candidate before copying. A pass describes specific structural
//! evidence, never application compatibility or a probability of recovery.
use super::*;
use flate2::{Decompress, FlushDecompress, Status};
use std::collections::HashSet;
#[cfg(unix)]
use std::io::{BufRead, Write};

type Verdict = (&'static str, &'static str);
const LIMIT: Verdict = ("limited", "超过结构检查预算，可先另存副本核对");
const BROKEN: Verdict = ("review", "文件结构、数据边界或校验值异常");
const LOCKED: Verdict = ("locked", "检测到加密内容，请使用原口令打开副本");
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

fn expand(data: &[u8], size: usize, zlib: bool) -> std::result::Result<Vec<u8>, Verdict> {
    let mut decoder = Decompress::new(zlib);
    let mut bytes = vec![0; size + 1];
    let status = decoder
        .decompress(data, &mut bytes, FlushDecompress::Finish)
        .map_err(|_| BROKEN)?;
    if status != Status::StreamEnd
        || decoder.total_in() as usize != data.len()
        || decoder.total_out() as usize != size
    {
        return Err(BROKEN);
    }
    bytes.truncate(size);
    Ok(bytes)
}

pub(super) fn png(data: &[u8], budget: &mut usize) -> Verdict {
    if !data.starts_with(PNG_MAGIC)
        || be(data, 8) != 13
        || carve::png(data).is_none_or(|h| h.n != data.len())
    {
        return BROKEN;
    }
    let (width, height) = (be(data, 16), be(data, 20));
    let bits = data[24] as usize;
    let channels = match (data[25], bits) {
        (0, 1 | 2 | 4 | 8 | 16) | (3, 1 | 2 | 4 | 8) => 1,
        (2, 8 | 16) => 3,
        (4, 8 | 16) => 2,
        (6, 8 | 16) => 4,
        _ => return BROKEN,
    };
    if width == 0 || height == 0 || data[26..28] != [0, 0] || data[28] > 1 {
        return BROKEN;
    }
    let line = 1 + (width * bits * channels).div_ceil(8);
    let size = line.saturating_mul(height);
    if size > 64 * MIB || data[28] == 1 {
        return ("limited", "PNG 区块 CRC 通过，交错或超大图像未解码");
    }
    let mut compressed = Vec::new();
    let mut pos = 8;
    let mut palette = false;
    while pos < data.len() {
        let end = pos + 8 + be(data, pos);
        match &data[pos + 4..pos + 8] {
            b"IDAT" => compressed.extend_from_slice(&data[pos + 8..end]),
            b"PLTE" => palette = end > pos + 8,
            b"IEND" if end != pos + 8 => return BROKEN,
            _ => (),
        }
        pos = end + 4;
    }
    if data[25] == 3 && !palette {
        return BROKEN;
    }
    if size > *budget {
        *budget = 0;
        return LIMIT;
    }
    *budget -= size;
    let Ok(pixels) = expand(&compressed, size, true) else {
        return BROKEN;
    };
    if pixels.iter().step_by(line).any(|&filter| filter > 4) {
        return BROKEN;
    }
    ("ok", "PNG 区块 CRC、像素解压、行数与滤波标记通过")
}

fn xml(data: &[u8], tag: &str) -> std::result::Result<(), Verdict> {
    if data.len() > 4 * MIB {
        return Err(LIMIT);
    }
    let text = std::str::from_utf8(data).map_err(|_| ("limited", "主部件编码需用办公软件核对"))?;
    let options = roxmltree::ParsingOptions {
        allow_dtd: false,
        nodes_limit: 200_000,
    };
    let doc = roxmltree::Document::parse_with_options(text, options).map_err(|e| match e {
        roxmltree::Error::NodesLimitReached => LIMIT,
        _ => ("review", "主文档 XML 解析失败"),
    })?;
    let root = doc.root_element();
    if !(tag.is_empty()
        || root.has_tag_name(tag)
        || (tag == "uof" && root.tag_name().name().to_lowercase().contains("uof")))
        || (tag == "document" && !root.children().any(|n| n.has_tag_name("body")))
    {
        return Err(("review", "主部件类型或正文节点异常"));
    }
    Ok(())
}

// The signature scanner checks names, local headers and central offsets. For
// reconstruction also require every member's expanded length and CRC, and
// disjoint local records. No path from the archive is ever opened.
pub(super) fn archive(
    data: &[u8],
    ext: &str,
    budget: &mut usize,
) -> std::result::Result<String, Verdict> {
    let end = memchr::memmem::rfind(data, b"PK\x05\x06").ok_or(BROKEN)?;
    if end + 22 > data.len()
        || end + 22 + u16le(data, end + 20) != data.len()
        || le(data, end + 16) + le(data, end + 12) != end
    {
        return Err(BROKEN);
    }
    let count = u16le(data, end + 10);
    if count > 2048 || le(data, end + 12) > 2 * MIB || le(data, end + 4) != 0 {
        return Err(LIMIT);
    }
    if count != u16le(data, end + 8) || !data.starts_with(b"PK\x03\x04") {
        return Err(BROKEN);
    }
    let hit = carve::zip(data).ok_or(BROKEN)?;
    let mut names = HashSet::new();
    let mut spans = Vec::new();
    let mut pos = le(data, end + 16);
    let mut total = 0;
    let mut has_child = false;
    for _ in 0..count {
        if pos + 46 > end || le(data, pos) != 0x02014b50 {
            return Err(BROKEN);
        }
        let start = le(data, pos + 42);
        if start + 30 > end {
            return Err(BROKEN);
        }
        let base = start + 30 + u16le(data, start + 26) + u16le(data, start + 28);
        let n = le(data, pos + 20);
        let size = le(data, pos + 24);
        let name_end = pos + 46 + u16le(data, pos + 28);
        let name = data.get(pos + 46..name_end).ok_or(BROKEN)?;
        let flags = u16le(data, pos + 8);
        if flags & 1 != 0 {
            return Err(LOCKED);
        }
        if !names.insert(name)
            || flags != u16le(data, start + 6)
            || base + n > le(data, end + 16)
            || (flags & 8 == 0 && data[start + 14..start + 26] != data[pos + 16..pos + 28])
        {
            return Err(BROKEN);
        }
        spans.push((start, base + n));
        total += size;
        if size + n > *budget {
            *budget = 0;
            return Err(LIMIT);
        }
        if total > 96 * MIB {
            return Err(LIMIT);
        }
        *budget -= size + n;
        let body = &data[base..base + n];
        let expanded;
        let bytes = match u16le(data, pos + 10) {
            0 => body,
            8 => {
                expanded = expand(body, size, false)?;
                &expanded[..]
            }
            _ => return Err(("limited", "压缩方式暂不支持完整检查")),
        };
        if size != bytes.len() || crc32fast::hash(bytes) as usize != le(data, pos + 16) {
            return Err(BROKEN);
        }
        let child = |prefix: &[u8]| {
            name.strip_prefix(prefix)
                .and_then(|s| s.strip_suffix(b".xml"))
                .is_some_and(|digits| !digits.is_empty() && digits.iter().all(u8::is_ascii_digit))
        };
        match name {
            b"word/document.xml" => xml(bytes, "document")?,
            b"xl/workbook.xml" => xml(bytes, "workbook")?,
            b"ppt/presentation.xml" => xml(bytes, "presentation")?,
            b"[Content_Types].xml" => xml(bytes, "Types")?,
            b"uof.xml" => xml(bytes, "uof")?,
            b"content.xml" => xml(bytes, "")?,
            _ if family(&hit.kind) == "xlsx" && child(b"xl/worksheets/sheet") => {
                xml(bytes, "worksheet")?;
                has_child = true;
            }
            _ if family(&hit.kind) == "pptx" && child(b"ppt/slides/slide") => {
                xml(bytes, "sld")?;
                has_child = true;
            }
            _ => (),
        }
        pos = name_end + u16le(data, pos + 30) + u16le(data, pos + 32);
    }
    spans.sort_unstable();
    if pos != end
        || spans.first().is_none_or(|s| s.0 != 0)
        || spans.windows(2).any(|v| v[0].1 > v[1].0)
    {
        return Err(BROKEN);
    }
    let actual = family(&hit.kind);
    if matches!(actual, "docx" | "xlsx" | "pptx")
        && (!names.contains(&b"[Content_Types].xml"[..]) || (actual != "docx" && !has_child))
    {
        return Err(("review", "缺少内容类型清单、工作表或幻灯片"));
    }
    if family(ext) == "uof" {
        if !names.contains(&b"uof.xml"[..]) || !names.contains(&b"content.xml"[..]) {
            return Err(BROKEN);
        }
    } else if !matches!(ext, "" | "zip") && family(ext) != actual {
        return Err(("review", "压缩包内容和文档类型不匹配"));
    }
    Ok(hit.kind)
}

pub(super) fn family(ext: &str) -> &str {
    match ext {
        "docm" | "dotx" | "dotm" | "doc" | "wps" | "wpt" => "docx",
        "xlam" | "xlsm" | "xltx" | "xltm" | "xls" | "et" | "ett" => "xlsx",
        "ppam" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" | "ppt" | "dps" | "dpt" => "pptx",
        "uot" | "uos" | "uop" => "uof",
        other => other,
    }
}

fn movie_type(ext: &str) -> bool {
    matches!(
        ext,
        "mov"
            | "mp4"
            | "m4v"
            | "3gp"
            | "3g2"
            | "m4a"
            | "m4b"
            | "m4r"
            | "m4p"
            | "f4v"
            | "f4a"
            | "f4b"
            | "mj2"
    )
}
fn movie(data: &[u8], exported: bool) -> Verdict {
    let mut rest = data;
    let mut index = false;
    let mut payload = false;
    let mut fragmented = false;
    for _ in 0..65536 {
        if rest.len() < 8 {
            break;
        }
        let (length, header) = match be(rest, 0) {
            0 => (rest.len(), 8),
            1 if rest.len() >= 16 => ((be(rest, 8) << 32) | be(rest, 12), 16),
            size => (size, 8),
        };
        if length < header || length > rest.len() {
            return BROKEN;
        }
        if length > header {
            index |= &rest[4..8] == b"moov";
            payload |= &rest[4..8] == b"mdat";
            fragmented |= &rest[4..8] == b"moof";
        }
        rest = &rest[length..];
    }
    if rest.is_empty() && index && payload {
        match video::check(data) {
            Some(true) => (
                "limited",
                "视频样本索引、NAL 边界和关键帧标记通过，请播放核对画面和声音",
            ),
            Some(false) => (
                "review",
                "视频样本与索引不符，可能有碎片或覆盖，请尝试查找碎片与视频",
            ),
            None if fragmented => (
                "limited",
                "分片索引或轨道未能完整核对，请检查片段顺序和总时长",
            ),
            None if exported => ("ok", "检测到媒体索引和数据块，外层边界吻合，样本需播放核对"),
            None => ("limited", "媒体索引和容器边界通过，音视频帧待核对"),
        }
    } else {
        BROKEN
    }
}

pub(super) fn assess(data: &[u8], ext: &str) -> Verdict {
    if data.starts_with(office::MAGIC) {
        return match office::inspect(data, false) {
            Some(info) if info.encrypted => LOCKED,
            Some(info) if info.valid && family(&info.ext) == family(ext) => {
                ("ok", "复合文档目录和主要数据流可解析")
            }
            Some(info) if matches!(info.ext.as_str(), "wps" | "et" | "dps" | "ole") => {
                ("limited", "复合文档目录可读，请用 WPS 核对专有格式")
            }
            _ => BROKEN,
        };
    }
    if data.starts_with(b"PK\x03\x04") || ext == "zip" {
        return match archive(data, ext, &mut (128 * MIB)) {
            Ok(_) => (
                "ok",
                "压缩包目录、条目解压与 CRC 通过，已核对支持的文档主部件",
            ),
            Err(v) => v,
        };
    }
    match ext {
        "png" => png(data, &mut (64 * MIB)),
        "ts" if video::transport::length(data) == Some(data.len()) => {
            ("limited", "MPEG-TS 节目表和包计数连续，请核对时长")
        }
        "ts" if video::transport::header(data) => ("review", "视频包不连续或节目表未确认"),
        "mkv" | "webm" => match video::matroska_valid(data, ext) {
            Some(true) => ("limited", "Segment、块边界与 Cues 一致，请播放核对"),
            Some(false) => ("review", "无法核实块边界或索引，请播放核对"),
            None => ("unchecked", "缺少支持的有限段或索引"),
        },
        _ if movie_type(ext) => movie(data, false),
        _ if formats::xml_type(ext) && data.len() > 8 * MIB => LIMIT,
        _ if formats::xml_type(ext) && carve::xml_matches(data, ext) => {
            ("ok", "XML 根元素和文档边界吻合")
        }
        _ if formats::xml_type(ext) => ("review", "未确认 XML 类型或文档边界，请核对副本"),
        "jpg" | "jpeg" if carve::jpeg(data).is_some_and(|r| r.n == data.len()) => {
            ("limited", "JPEG 帧与扫描段边界通过，请核对实际画面")
        }
        "sqlite" | "sqlite3" | "db" | "db3" if data.starts_with(b"SQLite format 3\0") => {
            if carve::database::database(data) == Some(data.len()) {
                ("limited", "SQLite 首页 B 树与声明页数吻合")
            } else {
                BROKEN
            }
        }
        "wal" => {
            if carve::database::wal(data, true) == Some(data.len()) {
                (
                    "limited",
                    "WAL 滚动校验通过，末帧为提交点，请核对所属数据库",
                )
            } else {
                BROKEN
            }
        }
        "7z" => match carve::seven_header(data) {
            Some((start, end)) if end == data.len() && carve::seven_crc(data, &data[start..]) => {
                ("limited", "7z 双头 CRC 通过，请解压检验数据流")
            }
            _ => BROKEN,
        },
        "pdf" => carve::pdf_status(data),
        "wps" | "wpt" | "et" | "ett" | "dps" | "dpt" => ("limited", "请在 WPS 中核对专有格式"),
        "jpg" | "jpeg" | "doc" | "xls" | "ppt" | "docx" | "xlsx" | "pptx" | "docm" | "xlsm"
        | "pptm" | "uot" | "uos" | "uop" | "uof" => BROKEN,
        _ if data.iter().all(|&v| v == 0) => ("review", "候选内容全为零，可能已清除"),
        _ => ("unchecked", "已读取候选，暂不支持该格式的结构检查"),
    }
}

// Inspect an exported file through its inherited descriptor, or a small
// in-memory preview through stdin. Large media stay seek-based.
#[cfg(unix)]
fn large_movie(file: &File, size: usize) -> io::Result<Verdict> {
    let mut offset = 0;
    let (mut index, mut payload) = (false, false);
    for _ in 0..65536 {
        if size - offset < 8 {
            break;
        }
        let mut header = [0; 16];
        file.read_exact_at(&mut header[..8], offset as u64)?;
        let (length, n) = match be(&header, 0) {
            1 => {
                file.read_exact_at(&mut header[8..], (offset + 8) as u64)?;
                ((be(&header, 8) << 32) | be(&header, 12), 16)
            }
            0 => (size - offset, 8),
            n => (n, 8),
        };
        if length < n || length > size - offset {
            return Ok(BROKEN);
        }
        if length > n {
            index |= &header[4..8] == b"moov";
            payload |= &header[4..8] == b"mdat";
        }
        offset += length;
    }
    Ok(if offset == size && index && payload {
        ("limited", "媒体索引和容器边界通过，超大文件未核对视频样本")
    } else {
        BROKEN
    })
}

#[cfg(unix)]
fn large_png(file: &File, size: usize) -> io::Result<Verdict> {
    let mut header = [0; 8];
    file.read_exact_at(&mut header, 0)?;
    if header != PNG_MAGIC {
        return Ok(BROKEN);
    }
    let mut buf = vec![0; MIB];
    let mut offset = 8;
    let mut pixels = false;
    for _ in 0..65536 {
        if size - offset < 12 {
            break;
        }
        file.read_exact_at(&mut header, offset as u64)?;
        let kind = &header[4..];
        let length = be(&header, 0);
        if (offset == 8 && (kind != b"IHDR" || length != 13)) || length > size - offset - 12 {
            break;
        }
        offset += 8;
        let end = offset + length;
        let mut crc = crc32fast::Hasher::new();
        crc.update(kind);
        while offset < end {
            let part = &mut buf[..(end - offset).min(MIB)];
            file.read_exact_at(part, offset as u64)?;
            crc.update(part);
            offset += part.len();
        }
        let mut check = [0; 4];
        file.read_exact_at(&mut check, offset as u64)?;
        if u32::from_be_bytes(check) != crc.finalize() {
            return Ok(BROKEN);
        }
        offset += 4;
        pixels |= kind == b"IDAT";
        if kind == b"IEND" && length == 0 && pixels && offset == size {
            return Ok(("limited", "PNG 区块 CRC 通过，超大文件未解码像素"));
        }
    }
    Ok(BROKEN)
}

#[cfg(unix)]
pub fn inspect(ext: &str) -> Result<()> {
    let file = unsafe { File::from_raw_fd(0) };
    let meta = file.metadata()?;
    let size = meta.len() as usize;
    let is_movie = movie_type(ext);
    let result = if meta.is_file() && size > 64 * MIB {
        match ext {
            "png" => large_png(&file, size)?,
            _ if is_movie => large_movie(&file, size)?,
            _ => LIMIT,
        }
    } else {
        let mut bytes = Vec::new();
        if meta.is_file() {
            // A buffered caller can read ahead. Never assume the inherited
            // file description's kernel offset equals its logical position.
            bytes.resize(size, 0);
            file.read_exact_at(&mut bytes, 0)?;
        } else {
            file.take((64 * MIB + 1) as u64).read_to_end(&mut bytes)?;
        }
        if bytes.len() > 64 * MIB {
            LIMIT
        } else if is_movie {
            movie(&bytes, true)
        } else {
            assess(&bytes, ext)
        }
    };
    println!("{}", json!(result));
    Ok(())
}

#[cfg(unix)]
pub fn run(args: &[String], view: Option<disk::View>) -> Result<()> {
    let size = args.get(2).ok_or("缺少来源长度")?.parse::<u64>()?;
    if size > i64::MAX as u64 {
        return Err("来源过大".into());
    }
    let file = imaging::read_only(args.get(3), view)?;
    let mut input = io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        if input
            .by_ref()
            .take(MIB as u64 + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        if line.len() > MIB {
            return Err("候选记录过长".into());
        }
        let (ext, ranges, plan): (String, Vec<(u64, u64)>, Option<Vec<codec::Part>>) =
            match serde_json::from_slice::<(String, Vec<(u64, u64)>)>(&line) {
                Ok((ext, r)) => (ext, r, None),
                Err(_) => serde_json::from_slice(&line)?,
            };
        let length: u64 = if let Some(parts) = &plan {
            imaging::validate_physical(codec::physical(&ranges, parts), size)?;
            codec::size(&ranges, parts)?
        } else {
            imaging::validate(&ranges, size)?;
            ranges.iter().map(|r| r.1).sum()
        };
        let result = if length > 64 * MIB as u64 {
            LIMIT
        } else {
            let mut bytes = Vec::with_capacity(length as usize);
            if let Some(parts) = plan {
                codec::stream(&file, &ranges, &parts, length, |v| {
                    bytes.extend_from_slice(v);
                    Ok(())
                })?
            } else {
                bytes.resize(length as usize, 0);
                let mut at = 0;
                for (pos, n) in ranges {
                    let end = at + n as usize;
                    file.read_exact_at(&mut bytes[at..end], pos)?;
                    at = end;
                }
            }
            assess(&bytes, &ext)
        };
        println!("{}", json!(result));
        io::stdout().flush()?;
    }
    Ok(())
}
