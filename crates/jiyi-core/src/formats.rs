//! Each row connects one on-disk signature to all of its possible subtypes.
//! Both the application and the scanner use the same list.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Default)]
pub enum NameEncoding {
    #[default]
    Auto,
    Utf8,
    Gb18030,
    Escaped,
}

pub fn raw_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

// Decode each component in isolation. Mixed-encoding directory trees are
// common when a legacy volume has subsequently been used on a UTF-8 system.
pub fn display_path(bytes: &[u8], encoding: NameEncoding) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for (i, part) in bytes.split(|&b| b == b'/').enumerate() {
        if i > 0 {
            out.push('/');
        }
        if matches!(encoding, NameEncoding::Auto | NameEncoding::Utf8) {
            if let Ok(s) = std::str::from_utf8(part) {
                out.push_str(s);
                continue;
            }
        }
        if matches!(encoding, NameEncoding::Auto | NameEncoding::Gb18030) {
            if let Some(s) =
                encoding_rs::GB18030.decode_without_bom_handling_and_without_replacement(part)
            {
                out.push_str(&s);
                continue;
            }
        }
        for &b in part {
            if b.is_ascii_graphic() && b != b'%' {
                out.push(b as char);
            } else {
                write!(out, "%{b:02X}").unwrap();
            }
        }
    }
    out
}

// XML signatures double as the root-name allowlist for structural parsing.
pub(crate) const XML_ROOTS: &[(&str, &str)] = &[
    ("<kml", "kml"),
    ("<gpx", "gpx"),
    ("<FictionBook", "fb2"),
    ("<plist", "plist"),
    ("<TrainingCenterDatabase", "tcx"),
    ("<COLLADA", "dae"),
    ("<X3D", "x3d"),
    ("<amf", "amf"),
    ("<LandXML", "landxml"),
    ("<graphml", "graphml"),
    ("<gexf", "gexf"),
    ("<mxfile", "drawio"),
    ("<map", "mm"),
    ("<score-partwise", "musicxml"),
    ("<score-timewise", "musicxml"),
    ("<museScore", "mscx"),
    ("<rss", "rss"),
    ("<feed", "atom"),
    ("<opml", "opml"),
    ("<xbel", "xbel"),
    ("<playlist", "xspf"),
    ("<MPD", "mpd"),
    ("<smil", "smil"),
    ("<tt", "ttml"),
    ("<tmx", "tmx"),
    ("<xliff", "xliff"),
    ("<TS", "ts"),
    ("<ui", "ui"),
    ("<RCC", "qrc"),
    ("<root", "resx"),
    ("<pnml", "pnml"),
    ("<qgis", "qgs"),
];

pub fn xml_type(ext: &str) -> bool {
    XML_ROOTS.iter().any(|&(_, kind)| kind == ext)
}

pub const SIGNATURES: &[(&[u8], &str)] = &[
    (
        b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1",
        "doc xls ppt wps et dps ole msg vsd",
    ),
    (b"%PDF-", "pdf ai"),
    (b"[Trash Info]", "trashinfo"),
    (b"BOOKMOBI", "mobi"),
    (b"%!PS-Adobe-", "eps ai"), (b"solid ", "stl"), (b"solid\n", "stl"), (b"solid\r\n", "stl"),
    (b"#!AMR\n", "amr"), (b"#!AMR-WB\n", "amr"),
    (b"ISO-10303-21;", "step"),
    (b"  0\r\nSECTION", "dxf"), (b"0\r\nSECTION", "dxf"),
    (b"  0\nSECTION", "dxf"), (b"0\nSECTION", "dxf"),
    (b"\x1a\x45\xdf\xa3", "mkv webm"),
    (b"Rar!\x1a\x07", "rar"),
    (b"MThd", "mid"),
    (b"FORM", "aiff aifc"),
    (b"icns", "icns"),
    (b"wOFF", "woff"), (b"wOF2", "woff2"),
    (b"OTTO", "otf"), (b"\x00\x01\x00\x00", "ttf mdb accdb"),
    (b"AT&TFORM", "djvu"),
    (b"FWS", "swf"), (b"\x00\x00\x00\x0cjP  \r\n\x87\n", "jp2 jpx"),
    (b"\x89MNG\r\n\x1a\n", "mng"), (b"\x8bJNG\r\n\x1a\n", "jng"),
    (b"\x93NUMPY", "npy"), (b"DDS ", "dds"),
    (b"FUJIFILMCCD-RAW ", "raf raw"),
    (b"8BPS", "psd"),
    (b"<svg", "svg"),
    (b"BEGIN:VCARD", "vcf"),
    (b"BEGIN:VCALENDAR", "ics"),
    (
        b"PK\x03\x04",
        concat!("zip docx docm dotx dotm xlsx xlsm xlsb xltx xltm pptx pptm potx potm ppsx ppsm ",
        "vsdx vsdm kmz xps oxps ofd uof uot uos uop jar apk odt ods odp odg odf odb ott ots otp epub ",
        "ora kra 3mf ipa xmind pages numbers key whl otg odm oth odc odi otm sxw sxc sxi sxd sxg sxm stw stc sti std ",
        "idml vsix nupkg war ear aar aab apks xapk appx xpi qgz ggb sb3 sb2 ",
        "sketch mxl mscz npz xlam ppam sldx sldm"),
    ),
    (b"\xff\xd8\xff", "jpg"),
    (b"\x89PNG\r\n\x1a\n", "png"),
    (b"GIF87a", "gif"),
    (b"GIF89a", "gif"),
    (b"II*\0", "tiff raw dng cr2 arw nef"),
    (b"MM\0*", "tiff raw dng arw nef"),
    (b"\xfd7zXZ\0", "xz"),
    (b"BM", "bmp"),
    (b"RIFF", "avi wav webp ani rmi pal sf2 dls cdr qcp"),
    (b"SQLite format 3\0", "sqlite"),
    (b"7z\xbc\xaf\x27\x1c", "7z"),
    (b"ftyp", "mp4 mov m4a m4v m4b 3gp 3g2 heic avif heif cr3 raw m4p m4r f4v f4a f4b mj2"),
    (b"{\\rtf", "rtf"),
    (b"\x47\x40\x00", "ts mts"), (b"\x47\x40\x11", "ts mts"),
    (b"\x30\x26\xb2\x75\x8e\x66\xcf\x11\xa6\xd9\0\xaa\0\x62\xce\x6c", "wmv wma"),
    (b"FLV\x01", "flv"), (b"\0\0\x01\xba", "mpeg mpg"), (b".RMF", "rmvb"),
    (b"fLaC", "flac"), (b"\xff\xf0", "aac"), (b"\xff\xf1", "aac"),
    (b"\xff\xf8", "aac"), (b"\xff\xf9", "aac"),
    (b"!BDN", "pst ost"), (b"AC1012", "dwg"), (b"AC1014", "dwg"), (b"AC1015", "dwg"),
    (b"\xed\xab\xee\xdb", "rpm"), (b"BZh", "bz2"),
    (b"From ", "mbox"), (b"From:", "eml"), (b"Return-Path:", "eml"),
    (b"Received:", "eml"), (b"Date:", "eml"), (b"Message-ID:", "eml"), (b"MIME-Version:", "eml"),
    (b"ID3", "mp3"),
    (b"\xff\xfb", "mp3"), (b"\xff\xfa", "mp3"),
    (b"\xff\xf3", "mp3"), (b"\xff\xf2", "mp3"),
    (b"\xff\xe3", "mp3"), (b"\xff\xe2", "mp3"),
    (b"\x37\x7f\x06\x82", "wal"), (b"\x37\x7f\x06\x83", "wal"),
    (b"\x1f\x8b\x08", "gz tgz svgz"),
    (b"OggS\0", "ogg opus ogv spx"),
    (b"ustar", "tar"),
    (b"<!DOCTYPE html", "html"),
    (b"<html", "html"),
    (b"glTF", "glb"),
    (b"BLENDER", "blend"),
    (b"qoif", "qoi"),
    (b".snd", "au"),
    (b"MSCF\0\0\0\0", "cab"),
    (b"!<arch>\ndebian-binary", "deb"),
    (b"\x28\xb5\x2f\xfd", "zst"),
    (b"\0\0\x01\0", "ico"),
    (b"\0\0\x02\0", "cur"),
];

/// Names that share an on-disk representation. Retain the detected
/// format for export rather than guessing a template or slideshow suffix.
pub fn scan_type(ext: &str) -> &str {
    match ext {
        "jpeg" => "jpg",
        "tif" => "tiff",
        "midi" => "mid",
        "aif" => "aiff",
        "stp" => "step",
        "htm" => "html",
        "sqlite3" | "db3" | "db" => "sqlite",
        "dot" => "doc",
        "xlt" => "xls",
        "pps" => "ppt",
        "wpt" => "wps",
        "ett" => "et",
        "dpt" => "dps",
        other => other,
    }
}

/// These suffixes are useful when a directory entry survives but have no
/// supported content-only detector. Keep the UI and CLI explanation in sync.
pub fn directory_only(ext: &str) -> bool {
    matches!(
        ext,
        "txt"
            | "md"
            | "caj"
            | "csv"
            | "tsv"
            | "skp"
            | "obj"
            | "sql"
            | "json"
            | "css"
            | "js"
            | "tsx"
            | "py"
            | "c"
            | "cpp"
            | "go"
            | "rs"
            | "java"
            | "yaml"
            | "yml"
            | "sh"
            | "log"
            | "ini"
            | "conf"
    )
}

pub fn catalog() -> BTreeSet<&'static str> {
    SIGNATURES
        .iter()
        .flat_map(|(_, types)| types.split_whitespace())
        .chain(XML_ROOTS.iter().map(|&(_, ext)| ext))
        .chain(["xml", "dbf"])
        .collect()
}

#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Scope {
    pub start: u64,
    pub end: Option<u64>,
    pub align: u64,
    pub types: BTreeSet<String>,
}

impl Scope {
    pub fn needs_directory(&self) -> bool {
        self.types.iter().any(|ext| directory_only(ext))
    }
    pub fn has_signatures(&self) -> bool {
        self.types.is_empty() || self.types.iter().any(|ext| !directory_only(ext))
    }
    pub fn matches_extension(&self, ext: &str) -> bool {
        self.types.is_empty()
            || self.types.contains(scan_type(ext))
            || self.types.contains("raw")
                && matches!(ext, "arw" | "dng" | "nef" | "cr2" | "cr3" | "raf")
            || matches!(ext, "mpeg" | "mpg")
                && (self.types.contains("mpeg") || self.types.contains("mpg"))
    }
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
    pub fn validate(&self, size: u64) -> Result<(), String> {
        let end = self.end.unwrap_or(size);
        if self.start >= end || end > size || !matches!(self.align, 0 | 512 | 4096) {
            return Err("扫描起点须小于终点，范围应在来源内，对齐可选 0、512 或 4096 字节".into());
        }
        let all = catalog();
        for ext in &self.types {
            if !all.contains(ext.as_str()) && !directory_only(ext) {
                return Err(format!("深扫暂不支持指定 {ext}，请从类型列表选择"));
            }
        }
        Ok(())
    }
    pub fn parse(types: &str, range: &str, align: &str, size: u64) -> Result<Self, String> {
        let (a, b) = range.split_once(':').ok_or("请用 起点:终点 指定范围")?;
        let mut scope = Self {
            start: parse_bytes(a, "起始偏移")?.unwrap_or(0),
            end: parse_bytes(b, "结束偏移")?,
            align: align.parse().map_err(|_| "对齐值无效")?,
            ..Self::default()
        };
        for token in types
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | '，' | '、'))
            .filter(|s| !s.is_empty())
        {
            let lower = token.trim_start_matches('.').to_ascii_lowercase();
            let ext = scan_type(&lower);
            scope.types.insert(ext.to_owned());
        }
        if !types.trim().is_empty() && scope.types.is_empty() {
            return Err("请输入文件类型".into());
        }
        scope.validate(size)?;
        Ok(scope)
    }
}
/// 扫描偏移与文件大小共用的整数解析。裸数按字节处理。
pub fn parse_bytes(text: &str, label: &str) -> Result<Option<u64>, String> {
    let value = text.trim().to_ascii_lowercase();
    if value.is_empty() {
        return Ok(None);
    }
    let mut raw = value.as_str();
    let mut scale = 1;
    for (suffix, unit) in [
        ("kib", 1024),
        ("mib", 1 << 20),
        ("gib", 1 << 30),
        ("tib", 1u64 << 40),
        ("b", 1),
    ] {
        if let Some(n) = value.strip_suffix(suffix) {
            raw = n.trim();
            scale = unit;
            break;
        }
    }
    raw.parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(scale))
        .map(Some)
        .ok_or_else(|| {
            format!("{label}无效或超出范围，请输入整数字节或使用 KiB、MiB、GiB、TiB 单位")
        })
}

#[allow(dead_code)]
pub const GROUPS:[(&str,&str);13]=[
 ("全部类型",""),
 ("文档","doc docx docm dot dotx dotm ole wps wpt uot uof odt ott ofd pdf rtf txt md epub xps oxps pages mobi fb2 caj odm oth otm sxw sxg stw djvu"),
 ("表格","xls xlsx xlsm xlsb xlt xltx xltm et ett uos ods ots csv tsv numbers odc sxc stc xlam"),
 ("演示","ppt pptx pptm pps ppsx ppsm potx potm dps dpt uop odp otp key sxi sti ppam sldx sldm"),
 ("图片","jpeg jpg png gif bmp webp tiff tif heic heif avif ico cur qoi icns svg psd raw nef cr2 cr3 dng arw raf dds jp2 jpx ani pal mng jng svgz odi"),
 ("视频","mp4 mov avi mkv webm m4v 3gp 3g2 wmv flv mpeg mpg mts ts rmvb f4v mj2 ogv swf mpd smil ttml"),
 ("音频","wav mp3 m4a m4b flac ogg opus aac wma mid midi aif aiff aifc au amr rmi sf2 dls qcp m4p m4r f4a f4b spx musicxml mxl mscx mscz xspf"),
 ("压缩包","zip rar 7z gz xz tar bz2 tgz zst jar apk cab deb rpm ipa whl vsix nupkg war ear aar aab apks xapk appx xpi"),
 ("设计与图纸","dwg dxf step stp vsd vsdx vsdm odg odf ai eps cdr skp obj stl blend glb 3mf kmz kml gpx xmind ora kra otg sxd sxm std idml qgz ggb sketch tcx dae x3d amf landxml graphml gexf drawio mm pnml qgs"),
 ("数据库","sqlite sqlite3 wal db db3 sql mdb accdb odb dbf npy npz"),
 ("邮件与日程","eml msg mbox pst ost vcf ics"),
 ("网页与代码","html htm xml json css js tsx py c cpp go rs java yaml yml sh log ini conf plist rss atom opml xbel tmx xliff ui qrc resx sb2 sb3 woff woff2 ttf otf"),
 ("回收站记录","trashinfo")];

const OFFICE_TYPES: &str = "wps et dps wpt ett dpt uot uos uop uof doc docx docm dot dotx dotm xls xlsx xlsm xlsb xlam xlt xltx xltm ppt pptx pptm ppam pps ppsx ppsm potx potm odt ods odp rtf pdf ofd csv txt";

/// WPS 只读取文件首尾的短窗口。完整小包复用深扫识别，较大文件只采信
/// ZIP 文件头中的完整部件名，避免把正文中出现的 word/ 当作文档类型。
pub fn backup_zip_hint(head: &[u8], tail: &[u8]) -> &'static str {
    if tail.is_empty() {
        if let Some(hit) = crate::carve::zip(head) {
            return OFFICE_TYPES
                .split_whitespace()
                .find(|&ext| ext == hit.kind)
                .unwrap_or("");
        }
    }
    let mut main = None;
    let mut manifest = false;
    let mut content = false;
    for data in [head, tail] {
        for pos in memchr::memmem::find_iter(data, b"PK") {
            let entry = &data[pos..];
            let (base, length) = match entry.get(2..4) {
                Some(b"\x03\x04") => (30, crate::u16le(entry, 26)),
                Some(b"\x01\x02") => (46, crate::u16le(entry, 28)),
                _ => continue,
            };
            let kind = match entry.get(base..base + length) {
                Some(b"[Content_Types].xml") => {
                    manifest = true;
                    continue;
                }
                Some(b"content.xml") => {
                    content = true;
                    continue;
                }
                Some(b"word/document.xml") => "docx",
                Some(b"xl/workbook.xml") => "xlsx",
                Some(b"xl/workbook.bin") => "xlsb",
                Some(b"ppt/presentation.xml") => "pptx",
                Some(b"OFD.xml") => "ofd",
                Some(b"uof.xml") => "uof",
                _ => continue,
            };
            if main.replace(kind).is_some_and(|previous| previous != kind) {
                return "";
            }
        }
    }
    match main {
        Some("uof") if content => "uof",
        Some("ofd") => "ofd",
        Some(kind) if manifest && kind != "uof" => kind,
        _ => "",
    }
}

pub fn backup_name(name: &str, detected: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let mut stem = name;
    let mut ext = "";
    for (i, _) in lower.match_indices('.') {
        let kind = lower[i + 1..]
            .split(['.', '_', '~', '(', '（', '[', ' ', '-'])
            .next()
            .unwrap_or("");
        if OFFICE_TYPES.split_whitespace().any(|s| s == kind) {
            stem = &name[..i];
            ext = kind;
        }
    }
    // A partial ZIP hint gives a family, not a template or slideshow subtype.
    let preserve_subtype = matches!(detected, "docx" | "xlsx" | "pptx")
        && crate::assessment::family(ext) == detected
        && !matches!(ext, "doc" | "xls" | "ppt");
    if !detected.is_empty()
        && !preserve_subtype
        && (ext.is_empty()
            || detected != "ole"
                && !matches!(
                    ext,
                    "wps"
                        | "wpt"
                        | "et"
                        | "ett"
                        | "dps"
                        | "dpt"
                        | "uot"
                        | "uos"
                        | "uop"
                        | "uof"
                        | "docm"
                        | "xlsm"
                        | "pptm"
                ))
    {
        ext = detected
    }
    if ext.is_empty() {
        return None;
    }
    if stem.is_empty() {
        stem = name
    }
    Some(format!("{stem}.{ext}"))
}

#[cfg(test)]
mod catalog_tests {
    use super::*;
    #[test]
    fn every_carved_type_can_be_selected_in_the_desktop_and_cli() {
        let groups: BTreeSet<_> = GROUPS
            .iter()
            .flat_map(|(_, items)| items.split_whitespace())
            .collect();
        let supported = catalog();
        for ext in &groups {
            let scope = Scope::parse(ext, ":", "0", 4096).unwrap();
            assert!(scope.matches_extension(ext), "{ext}");
            assert_eq!(scope.needs_directory(), directory_only(ext), "{ext}");
            assert_ne!(scope.has_signatures(), directory_only(ext), "{ext}");
            assert_ne!(
                supported.contains(scan_type(ext)),
                directory_only(ext),
                "{ext} needs exactly one detection path"
            );
        }
        for ext in supported {
            assert!(groups.contains(ext), "{ext} missing from filters");
            assert!(Scope::parse(ext, ":", "0", 4096)
                .unwrap()
                .types
                .contains(ext));
        }
    }
}
