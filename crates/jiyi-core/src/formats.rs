//! Each row connects one on-disk signature to all of its possible subtypes.
//! Both the application and the scanner use the same list.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const SIGNATURES: &[(&[u8], &str)] = &[
    (
        b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1",
        "doc xls ppt wps et dps ole",
    ),
    (b"%PDF-", "pdf"),
    (b"\x1a\x45\xdf\xa3", "mkv webm"),
    (b"Rar!\x1a\x07", "rar"),
    (b"MThd", "mid"),
    (b"FORM", "aiff aifc"),
    (b"icns", "icns"),
    (b"8BPS", "psd"),
    (b"<?xml", "svg kml gpx fb2 plist"),
    (b"<svg", "svg"),
    (b"<kml", "kml"),
    (b"<gpx", "gpx"),
    (b"<FictionBook", "fb2"),
    (b"<plist", "plist"),
    (b"BEGIN:VCARD", "vcf"),
    (b"BEGIN:VCALENDAR", "ics"),
    (
        b"PK\x03\x04",
        concat!("zip docx docm dotx dotm xlsx xlsm xlsb xltx xltm pptx pptm potx potm ppsx ppsm ",
        "vsdx vsdm kmz xps ofd uof uot uos uop jar apk odt ods odp odg odf odb ott ots otp epub ",
        "ora kra 3mf ipa xmind pages numbers key whl"),
    ),
    (b"\xff\xd8\xff", "jpg"),
    (b"\x89PNG\r\n\x1a\n", "png"),
    (b"GIF87a", "gif"),
    (b"GIF89a", "gif"),
    (b"II*\0", "tiff"),
    (b"MM\0*", "tiff"),
    (b"\xfd7zXZ\0", "xz"),
    (b"BM", "bmp"),
    (b"RIFF", "avi wav webp"),
    (b"SQLite format 3\0", "sqlite"),
    (b"7z\xbc\xaf\x27\x1c", "7z"),
    (b"ftyp", "mp4 mov m4a m4v m4b 3gp 3g2 heic avif heif cr3"),
    (b"{\\rtf", "rtf"),
    (b"ID3", "mp3"),
    (b"\x1f\x8b\x08", "gz"),
    (b"OggS\0", "ogg opus"),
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

pub fn catalog() -> BTreeSet<&'static str> {
    SIGNATURES
        .iter()
        .flat_map(|(_, types)| types.split_whitespace())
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
            if !all.contains(ext.as_str()) {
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
            let ext = match lower.as_str() {
                "jpeg" => "jpg",
                "tif" => "tiff",
                "midi" => "mid",
                "aif" => "aiff",
                other => other,
            };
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
pub const GROUPS:[(&str,&str);12]=[
 ("全部类型",""),
 ("文档","doc docx docm dot dotx dotm ole wps wpt uot uof odt ott ofd pdf rtf txt md epub xps oxps pages mobi fb2 caj"),
 ("表格","xls xlsx xlsm xlsb xlt xltx xltm et ett uos ods ots csv tsv numbers"),
 ("演示","ppt pptx pptm pps ppsx ppsm potx potm dps dpt uop odp otp key"),
 ("图片","jpeg jpg png gif bmp webp tiff tif heic heif avif ico cur qoi icns svg psd raw nef cr2 cr3 dng arw"),
 ("视频","mp4 mov avi mkv webm m4v 3gp 3g2 wmv flv mpeg mpg mts ts rmvb"),
 ("音频","wav mp3 m4a m4b flac ogg opus aac wma mid midi aif aiff aifc au amr"),
 ("压缩包","zip rar 7z gz xz tar bz2 tgz zst jar apk cab deb rpm ipa whl"),
 ("设计与图纸","dwg dxf vsd vsdx vsdm odg odf ai eps cdr skp obj stl blend glb 3mf kmz kml gpx xmind ora kra"),
 ("数据库","sqlite sqlite3 db db3 sql mdb accdb odb dbf"),
 ("邮件与日程","eml msg mbox pst ost vcf ics"),
 ("网页与代码","html htm xml json css js tsx py c cpp go rs java yaml yml sh log ini conf plist")];

pub fn backup_name(name: &str, detected: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let mut stem = name;
    let mut ext = "";
    for (i, _) in lower.match_indices('.') {
        let kind = lower[i + 1..]
            .split(['.', '_', '~', '(', '（', '[', ' ', '-'])
            .next()
            .unwrap_or("");
        const OFFICE_TYPES: &str = "wps et dps wpt ett dpt uot uos uop uof doc docx docm dot dotx dotm xls xlsx xlsm xlsb xlt xltx xltm ppt pptx pptm pps ppsx ppsm potx potm odt ods odp rtf pdf ofd csv txt";
        if OFFICE_TYPES.split_whitespace().any(|s| s == kind) {
            stem = &name[..i];
            ext = kind;
        }
    }
    if !detected.is_empty()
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
