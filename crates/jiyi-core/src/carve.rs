use super::*;
use aho_corasick::AhoCorasick;
use flate2::bufread::GzDecoder;

pub(super) struct Hit {
    pub(super) kind: String,
    pub(super) n: usize,
    grade: &'static str,
    why: String,
}
fn hit(kind: &str, n: usize, why: &str) -> Option<Hit> {
    Some(Hit {
        kind: kind.into(),
        n,
        grade: "B",
        why: why.into(),
    })
}
fn partial(kind: &str, n: usize, why: &str) -> Option<Hit> {
    Some(Hit {
        kind: kind.into(),
        n,
        grade: "C",
        why: why.into(),
    })
}
mod binary;
pub(crate) mod database;
mod documents;
mod drawing;
mod legacy;
mod mail;
mod recordings;
pub(super) use documents::pdf_status;
mod extra;
pub(crate) use extra::ebml_size;
mod packages;
mod structured;

pub(super) fn xml_matches(data: &[u8], ext: &str) -> bool {
    structured::xml(data).is_some_and(|h| h.kind == ext && data[h.n..].trim_ascii().is_empty())
}

const MAX_ZIP: usize = 128 * MIB;
const READ_BUDGET: usize = 320 * MIB;
// Count logical parser input (including cache hits), decompression and
// in-window validation. Leave room to finish one full candidate at a time.
const REVIEW_WORK: usize = 1024 * MIB;
const REVIEW_HEADERS: usize = 131_072;
const HEADER_WORK: usize = 4096;

#[derive(Default)]
struct ReviewBudget {
    headers: usize,
    work: usize,
}

impl ReviewBudget {
    fn allow(&mut self) -> bool {
        if self.headers >= REVIEW_HEADERS || self.work + HEADER_WORK + READ_BUDGET > REVIEW_WORK {
            return false;
        }
        self.headers += 1;
        self.work += HEADER_WORK;
        true
    }
}
const MAX_ZIP_ENDS: usize = 65536;

// Each signature family has its own allowance for additional I/O per MiB.
// The sequential search and in-window header checks never spend that allowance.
pub(super) struct Probe<'a> {
    source: &'a Source,
    remaining: std::cell::Cell<usize>,
    exhausted: std::cell::Cell<bool>,
}
impl Probe<'_> {
    pub(super) fn charge(&self, bytes: usize) -> bool {
        if let Some(n) = self.remaining.get().checked_sub(bytes) {
            self.remaining.set(n);
            true
        } else {
            self.exhausted.set(true);
            false
        }
    }
    pub(super) fn read(&self, p: usize, n: usize) -> io::Result<Vec<u8>> {
        if !self.charge(n.max(512)) {
            return Err(io::Error::other("已达到探测读取上限"));
        }
        self.source.read_data(p, n)
    }
}

// Derive archive starts from EOCD offsets. The search cursor only advances,
// including for ZIPs with data descriptors and unknown local entry sizes.
#[derive(Default)]
struct ZipIndex {
    next: usize,
    ends: std::collections::BTreeMap<usize, usize>,
}
impl ZipIndex {
    fn lookup(&mut self, src: &Probe, p: usize, max: usize, h: &[u8]) -> Option<Hit> {
        let limit = max.min(MAX_ZIP);
        let name = u16le(h, 26);
        let body = 30 + name + u16le(h, 28);
        if !(10..=63).contains(&u16le(h, 4))
            || name == 0
            || u16le(h, 6) & 0xc000 != 0
            || !matches!(u16le(h, 8), 0..=6 | 8..=10 | 12 | 14 | 20 | 93..=99)
            || body + le(h, 18) + 46 + name + 22 > limit
        {
            return None;
        }
        while self.ends.first_key_value().is_some_and(|(&k, _)| k < p) {
            self.ends.pop_first();
        }
        self.next = self.next.max(p);
        while !self.ends.contains_key(&p) && self.next + 22 <= p + limit {
            let n = (p + limit - self.next).min(MIB + 21);
            let data = src.read(self.next, n).ok()?;
            for e in memchr::memmem::find_iter(&data, b"PK\x05\x06") {
                if e + 22 > n {
                    break;
                }
                let count = u16le(&data, e + 10);
                let dir_len = le(&data, e + 12);
                let size = dir_len + le(&data, e + 16) + 22 + u16le(&data, e + 20);
                let end = self.next + e + 22 + u16le(&data, e + 20);
                if le(&data, e + 4) != 0
                    || count == 0
                    || count == 65535
                    || count != u16le(&data, e + 8)
                    || count * 46 > dir_len
                    || size > MAX_ZIP
                    || end < size
                    || end - size < p
                    || end > p + max
                {
                    continue;
                }
                if self.ends.len() >= MAX_ZIP_ENDS {
                    self.ends.clear();
                    src.exhausted.set(true);
                    return None;
                }
                self.ends.entry(end - size).or_insert(size);
            }
            self.next += n - 21;
        }
        let size = self.ends.remove(&p)?;
        zip(&src.read(p, size).ok()?)
    }
}

fn riff(src: &Probe, p: usize, max: usize, h: &[u8]) -> Option<Hit> {
    let size = 8 + le(h, 4);
    if size < 20 || size > max {
        return None;
    }
    let mut pos = 12;
    let mut header_seen = false;
    let mut kind = None;
    for _ in 0..4096 {
        if pos == size {
            return hit(kind?, size, "RIFF 类型、子块边界和声明长度吻合");
        }
        if pos + 8 > size {
            return None;
        }
        let header = src.read(p + pos, 8).ok()?;
        let len = le(&header, 4);
        if pos + 8 + len > size {
            return None;
        }
        match (&h[8..12], &header[..4]) {
            (b"ACON", b"anih") if len == 36 => header_seen = true,
            (b"ACON", b"LIST")
                if header_seen && len >= 4 && src.read(p + pos + 8, 4).ok()? == b"fram" =>
            {
                kind = Some("ani")
            }
            (b"RMID", b"data") if len >= 14 && src.read(p + pos + 8, 4).ok()? == b"MThd" => {
                kind = Some("rmi")
            }
            (b"PAL ", b"data") if len >= 8 => {
                let prefix = src.read(p + pos + 8, 4).ok()?;
                if u16le(&prefix, 0) == 0x300 && 4 + 4 * u16le(&prefix, 2) == len {
                    kind = Some("pal");
                }
            }
            (b"sfbk", b"LIST") if len >= 4 && src.read(p + pos + 8, 4).ok()? == b"pdta" => {
                kind = Some("sf2")
            }
            (b"DLS ", b"colh") if len == 4 => kind = Some("dls"),
            (form, b"LIST") if form.starts_with(b"CDR") && len >= 4 => kind = Some("cdr"),
            (b"QLCM", b"fmt ") if len >= 16 => header_seen = true,
            (b"QLCM", b"data") if header_seen && len > 0 => kind = Some("qcp"),
            (b"WAVE", b"fmt ") if len >= 16 => header_seen = true,
            (b"WAVE", b"data") if header_seen && len > 0 => kind = Some("wav"),
            (b"AVI ", b"LIST") if len >= 4 && src.read(p + pos + 8, 4).ok()? == b"hdrl" => {
                kind = Some("avi")
            }
            (b"WEBP", b"VP8 " | b"VP8L" | b"ANMF") if len >= 5 => kind = Some("webp"),
            _ => {}
        }
        pos += 8 + len;
        if pos < size {
            pos += len % 2;
        }
    }
    None
}

// UOF packages may declare multiple namespaces. Retain the generic suffix
// when the content prefix doesn't identify exactly one document family.
fn uof_kind(body: &[u8], method: usize) -> &'static str {
    const LIMIT: usize = 16384;
    let mut decoded = Vec::new();
    let content = match method {
        0 => &body[..body.len().min(LIMIT)],
        8 => {
            let compressed = &body[..body.len().min(65536)];
            let mut reader = flate2::read::DeflateDecoder::new(compressed).take(LIMIT as u64);
            if reader.read_to_end(&mut decoded).is_err() {
                return "uof";
            }
            &decoded
        }
        _ => return "uof",
    };
    let mut kind = "uof";
    for (marker, suffix) in [
        ("/wordproc", "uot"),
        ("/spreadsheet", "uos"),
        ("/presentation", "uop"),
    ] {
        if find(content, marker.as_bytes()).is_some() {
            if kind != "uof" {
                return "uof";
            }
            kind = suffix;
        }
    }
    kind
}

pub(super) fn zip(b: &[u8]) -> Option<Hit> {
    let mut p = 0;
    while let Some(k) = find(&b[p..], b"PK\x05\x06") {
        let e = p + k;
        p = e + 4;
        if e + 22 + u16le(b, e + 20) != b.len() || le(b, e + 12) + le(b, e + 16) != e {
            continue;
        }
        let mut i = le(b, e + 16);
        let count = u16le(b, e + 10);
        let mut kind = "zip";
        let mut macro_file = false;
        let mut parts = packages::Parts::default();
        let mut uof = false;
        let mut fixed_document = false;
        let mut content = None;
        for _ in 0..count {
            if i + 46 > e || le(b, i) != 0x02014b50 {
                return None;
            }
            let local = le(b, i + 42);
            if local + 30 > e || le(b, local) != 0x04034b50 {
                return None;
            }
            let body = local + 30 + u16le(b, local + 26) + u16le(b, local + 28);
            if body + le(b, i + 20) > le(b, e + 16) || u16le(b, local + 8) != u16le(b, i + 10) {
                return None;
            }
            let end = i + 46 + u16le(b, i + 28);
            let name = b.get(i + 46..end)?;
            if name.is_empty() || b.get(local + 30..local + 30 + u16le(b, local + 26))? != name {
                return None;
            }
            parts.entry(name, &b[body..body + le(b, i + 20)], u16le(b, i + 10));
            kind = match name {
                b"word/document.xml" => "docx",
                b"xl/workbook.xml" => "xlsx",
                b"ppt/presentation.xml" => "pptx",
                b"word/vbaProject.bin"
                | b"xl/vbaProject.bin"
                | b"ppt/vbaProject.bin"
                | b"visio/vbaProject.bin" => {
                    macro_file = true;
                    kind
                }
                b"xl/workbook.bin" => "xlsb",
                b"visio/document.xml" => "vsdx",
                b"doc.kml" => "kmz",
                name if name.ends_with(b".fdseq") && !fixed_document => {
                    fixed_document = true;
                    let data =
                        packages::small_entry(&b[body..body + le(b, i + 20)], u16le(b, i + 10));
                    match data {
                        Some(text)
                            if find(&text, b"http://schemas.openxps.org/oxps/v1.0").is_some() =>
                        {
                            "oxps"
                        }
                        _ if name == b"FixedDocumentSequence.fdseq" => "xps",
                        _ => kind,
                    }
                }
                b"OFD.xml" => "ofd",
                b"uof.xml" => {
                    uof = true;
                    kind
                }
                b"content.xml" => {
                    content = Some((&b[body..body + le(b, i + 20)], u16le(b, i + 10)));
                    kind
                }
                b"META-INF/MANIFEST.MF" if kind == "zip" => "jar",
                b"AndroidManifest.xml" => "apk",
                b"mimetype" => match b.get(body..body + le(b, i + 20))? {
                    b"application/vnd.oasis.opendocument.text" => "odt",
                    b"application/vnd.oasis.opendocument.spreadsheet" => "ods",
                    b"application/vnd.oasis.opendocument.presentation" => "odp",
                    b"application/vnd.oasis.opendocument.graphics" => "odg",
                    b"application/vnd.oasis.opendocument.formula" => "odf",
                    b"application/vnd.oasis.opendocument.database" => "odb",
                    b"application/vnd.oasis.opendocument.text-template" => "ott",
                    b"application/vnd.oasis.opendocument.spreadsheet-template" => "ots",
                    b"application/vnd.oasis.opendocument.presentation-template" => "otp",
                    b"application/vnd.oasis.opendocument.graphics-template" => "otg",
                    b"application/vnd.oasis.opendocument.text-master" => "odm",
                    b"application/vnd.oasis.opendocument.text-web" => "oth",
                    b"application/vnd.oasis.opendocument.chart" => "odc",
                    b"application/vnd.oasis.opendocument.image" => "odi",
                    b"application/vnd.oasis.opendocument.text-master-template" => "otm",
                    b"application/vnd.sun.xml.writer" => "sxw",
                    b"application/vnd.sun.xml.calc" => "sxc",
                    b"application/vnd.sun.xml.impress" => "sxi",
                    b"application/vnd.sun.xml.draw" => "sxd",
                    b"application/vnd.sun.xml.writer.global" => "sxg",
                    b"application/vnd.sun.xml.math" => "sxm",
                    b"application/vnd.sun.xml.writer.template" => "stw",
                    b"application/vnd.sun.xml.calc.template" => "stc",
                    b"application/vnd.sun.xml.impress.template" => "sti",
                    b"application/vnd.sun.xml.draw.template" => "std",
                    b"application/vnd.adobe.indesign-idml-package" => "idml",
                    b"application/epub+zip" => "epub",
                    b"image/openraster" => "ora",
                    b"application/x-krita" => "kra",
                    _ => kind,
                },
                _ => kind,
            };
            i = end + u16le(b, i + 30) + u16le(b, i + 32);
        }
        if i == e && count > 0 {
            if kind == "zip" && uof {
                if let Some((body, method)) = content {
                    kind = uof_kind(body, method);
                }
            }
            if macro_file {
                kind = match kind {
                    "docx" => "docm",
                    "xlsx" => "xlsm",
                    "pptx" => "pptm",
                    "vsdx" => "vsdm",
                    _ => kind,
                };
            }
            return hit(
                parts.resolve(kind),
                e + 22 + u16le(b, e + 20),
                "ZIP 中央目录、文件头与条目边界吻合",
            );
        }
    }
    None
}
pub(super) fn png(b: &[u8]) -> Option<Hit> {
    if b.get(12..16)? != b"IHDR" {
        return None;
    }
    let mut i = 8;
    while i + 12 <= b.len() {
        let end = i + 8 + be(b, i);
        if end + 4 > b.len() || crc32fast::hash(&b[i + 4..end]) as usize != be(b, end) {
            return None;
        }
        if &b[i + 4..i + 8] == b"IEND" {
            return Some(Hit {
                kind: "png".into(),
                n: end + 4,
                grade: "A",
                why: "PNG 各区块 CRC 与结束标记通过".into(),
            });
        }
        i = end + 4;
    }
    None
}
fn gif(b: &[u8]) -> Option<Hit> {
    let colors = |x: u8| if x & 128 != 0 { 6usize << (x & 7) } else { 0 };
    let mut i = 13 + colors(*b.get(10)?);
    loop {
        match *b.get(i)? {
            0x3b => return hit("gif", i + 1, "GIF 数据块边界与尾标记"),
            0x21 => i += 2,
            0x2c => i += 11 + colors(*b.get(i + 9)?),
            _ => return None,
        }
        loop {
            let n = *b.get(i)? as usize;
            i += 1 + n;
            if n == 0 {
                break;
            }
        }
    }
}
fn is_aac(sig: &[u8]) -> bool {
    matches!(sig, [0xff, 0xf0 | 0xf1 | 0xf8 | 0xf9])
}
fn is_mail(sig: &[u8]) -> bool {
    sig == b"From " || sig.ends_with(b":")
}
fn access(h: &[u8]) -> bool {
    matches!(
        h.get(4..20),
        Some(b"Standard Jet DB\0" | b"Standard ACE DB\0")
    )
}
fn raw_audio(sig: &[u8]) -> bool {
    matches!(sig, [0xff, 0xfa | 0xfb | 0xf2 | 0xf3 | 0xe2 | 0xe3])
}

fn audio_frame(h: usize, first: usize) -> Option<usize> {
    if h & 0xffe60000 != 0xffe20000 || (h ^ first) & 0x180c00 != 0 {
        return None;
    }
    let ver = (h >> 19) & 3;
    let rate = (h >> 10) & 3;
    if rate == 3 || ver == 1 {
        return None;
    }
    let kbps = if ver == 3 {
        [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
        ]
    } else {
        [
            0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
        ]
    };
    let speed = kbps[(h >> 12) & 15];
    if speed == 0 {
        return None;
    }
    let n = (if ver == 0 { 288000 } else { 144000 }) * speed / [44100, 48000, 32000][rate]
        + ((h >> 9) & 1);
    Some(n)
}

fn mp3(b: &[u8], final_window: bool) -> Option<Hit> {
    let tagged = b.starts_with(b"ID3");
    let mut i = 0;
    if tagged {
        i = 10;
        for &x in b.get(6..10)? {
            if x >= 128 {
                return None;
            }
            i = (i - 10) * 128 + x as usize + 10
        }
    }
    let mut frames = 0;
    let first = be(b, i);
    while i + 4 <= b.len() {
        let h = be(b, i);
        let Some(n) = audio_frame(h, first) else {
            break;
        };
        if i + n > b.len() {
            if !final_window {
                return None;
            }
            break;
        }
        i += n;
        frames += 1;
    }
    if frames < if tagged { 2 } else { 5 } || !final_window && i + 128 > b.len() {
        return None;
    }
    if b.get(i..i + 3) == Some(b"TAG") && i + 128 <= b.len() {
        i += 128;
    }
    hit(
        "mp3",
        i,
        if tagged {
            "ID3 与连续 MPEG 音频帧"
        } else {
            "连续 MPEG Layer III 帧，版本和采样率一致"
        },
    )
}
fn media(src: &Probe, p: usize, max: usize) -> Option<Hit> {
    let mut i = 0;
    let mut video = false;
    let mut info = false;
    let mut fragmented = false;
    let mut indexed = false;
    let mut kind = "mp4";
    for _ in 0..4096 {
        if i + 16 > max {
            break;
        }
        let head = src.read(p + i, 16).ok()?;
        let (header, size) = match be(&head, 0) {
            1 => (16, (be(&head, 8) << 32) | be(&head, 12)),
            n => (8, n),
        };
        if size < header || size > max - i {
            break;
        }
        match &head[4..8] {
            b"ftyp" => {
                if i > 0 {
                    break;
                }
                kind = match &head[8..12] {
                    b"qt  " => "mov",
                    b"M4A " => "m4a",
                    b"M4V " => "m4v",
                    b"M4B " => "m4b",
                    b"M4P " => "m4p",
                    b"M4R " => "m4r",
                    b"F4V " => "f4v",
                    b"F4A " => "f4a",
                    b"F4B " => "f4b",
                    b"mjp2" => "mj2",
                    b"3gp4" | b"3gp5" | b"3gp6" | b"3gp7" => "3gp",
                    b"3g2a" | b"3g2b" => "3g2",
                    b"heic" | b"heix" => "heic",
                    b"avif" | b"avis" => "avif",
                    b"mif1" | b"msf1" => "heif",
                    b"crx " => "cr3",
                    _ => "mp4",
                }
            }
            b"moov" | b"meta" if size > header => info = true,
            b"mdat" if size > header => video = true,
            b"moof" => fragmented = true,
            b"mfra" => indexed = true,
            b"free" | b"wide" | b"skip" | b"uuid" | b"sidx" => {}
            _ => break,
        }
        i += size;
    }
    if video && info && fragmented && !indexed {
        let mut candidate = hit(
            kind,
            i,
            "分片媒体缺少末尾随机访问索引，可能仅含部分片段，请核对时长",
        )?;
        candidate.grade = "C";
        Some(candidate)
    } else if video && info {
        hit(kind, i, "ISO 媒体容器目录与数据块")
    } else {
        None
    }
}
// Skip APP segments so an embedded Exif thumbnail cannot truncate a JPEG.
pub(crate) fn seven_header(h: &[u8]) -> Option<(usize, usize)> {
    if !h.starts_with(b"7z\xbc\xaf\x27\x1c\0")
        || crc32fast::hash(h.get(12..32)?) as usize != le(h, 8)
    {
        return None;
    }
    let start = 32usize.checked_add(wide(h, 12))?;
    Some((start, start.checked_add(wide(h, 20))?))
}

pub(crate) fn seven_crc(h: &[u8], next: &[u8]) -> bool {
    (matches!(next.first(), Some(1 | 0x17)) || next.is_empty() && wide(h, 12) == 0)
        && crc32fast::hash(next) as usize == le(h, 28)
}

fn exif(tiff: &[u8]) -> Option<()> {
    let (offset, count) = match tiff.get(..4)? {
        b"II*\0" => {
            let off = le(tiff, 4);
            (off, u16le(tiff, off))
        }
        b"MM\0*" => {
            let off = be(tiff, 4);
            (off, be(tiff, off) >> 16)
        }
        _ => return None,
    };
    (offset >= 8 && offset + 2 + count * 12 + 4 <= tiff.len()).then_some(())
}

pub(crate) fn jpeg(b: &[u8]) -> Option<Hit> {
    if !b.starts_with(b"\xff\xd8\xff") {
        return None;
    }
    let mut pos = 2;
    let mut components = None;
    let mut scan = false;
    let mut scanned = false;
    while pos < b.len() {
        if scan {
            let bytes = b[pos..].iter().position(|&x| x == 255)?;
            pos += bytes;
            scanned |= bytes > 0;
        }
        if b[pos] != 255 {
            return None;
        }
        while b.get(pos) == Some(&255) {
            pos += 1;
        }
        let marker = *b.get(pos)?;
        pos += 1;
        if scan && matches!(marker, 0 | 0xd0..=0xd7) {
            scanned |= marker == 0;
            continue;
        }
        if scan && !scanned {
            return None;
        }
        scan = false;
        if marker == 0xd9 && scanned {
            return hit("jpg", pos, "JPEG 帧尺寸、扫描段、Exif 目录边界与结束标记");
        }
        if matches!(marker, 0 | 0xd0..=0xd9) {
            return None;
        }
        let n = u16::from_be_bytes(b.get(pos..pos + 2)?.try_into().ok()?) as usize;
        let segment = b.get(pos + 2..pos + n)?;
        match marker {
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                let count = *segment.get(5)? as usize;
                if components.is_some()
                    || count == 0
                    || n != 8 + 3 * count
                    || segment[1..3] == [0, 0]
                    || segment[3..5] == [0, 0]
                {
                    return None;
                }
                components = Some(&segment[6..]);
            }
            0xda => {
                let count = *segment.first()? as usize;
                let ids = components?;
                if !(1..=4).contains(&count) || n != 6 + 2 * count || count > ids.len() / 3 {
                    return None;
                }
                for selector in segment[1..1 + count * 2].chunks_exact(2) {
                    if !ids.chunks_exact(3).any(|c| c[0] == selector[0]) {
                        return None;
                    }
                }
                scan = true;
                scanned = false;
            }
            0xe1 if segment.starts_with(b"Exif\0\0") => exif(&segment[6..])?,
            _ => (),
        }
        pos += n;
    }
    None
}
mod tiff;
pub use tiff::embedded_jpeg;
// A review may encounter thousands of damaged headers in the same MiB.
// Share their overlapping look-ahead reads, bounded by the window plus the
// 32 MiB parser limit. Charge each parser separately even for cached bytes.
struct ReviewBuffer {
    start: usize,
    data: Vec<u8>,
    error: Option<io::Error>,
}

impl ReviewBuffer {
    fn read(&mut self, src: &Probe, p: usize, n: usize) -> Option<&[u8]> {
        if !src.charge(n.max(512)) {
            return None;
        }
        let offset = p - self.start;
        let end = offset + n;
        let have = self.data.len();
        if end > have {
            let file_offset = src.source.base + self.start + have;
            self.data.resize(end, 0);
            if let Err(error) = src
                .source
                .file
                .read_exact_at(&mut self.data[have..], file_offset as u64)
            {
                self.error = Some(error);
                return None;
            }
        }
        Some(&self.data[offset..end])
    }
}

fn probe(
    src: &Probe,
    index: &mut ZipIndex,
    p: usize,
    max: usize,
    sig: &[u8],
    window: &[u8],
    mut review: Option<&mut ReviewBuffer>,
) -> Option<Hit> {
    if max < 12 {
        return None;
    }
    let h = &window[..max.min(512)];
    match sig {
        b"\x47\x40\x00" | b"\x47\x40\x11" => {
            if matches!(h.get(4..7), Some(b"\x47\x40\x00" | b"\x47\x40\x11"))
                && h.get(196) == Some(&0x47)
                && h.get(388) == Some(&0x47)
            {
                return partial(
                    "mts",
                    video::transport::contiguous(src, p, max, 192)?,
                    "MTS 192 字节包、节目表 CRC 与视频包连续，请核对时长",
                );
            }
            if !video::transport::header(h) {
                return None;
            }
            let n = video::transport::contiguous(src, p, max, 188)?;
            return Some(Hit {
                kind: "ts".into(),
                n,
                grade: "C",
                why: "MPEG-TS 节目表 CRC 与视频包连续，仅确认片段，请核对时长".into(),
            });
        }
        office::MAGIC => {
            let n = office::length(src, p, max)?;
            let actual = n.min(max);
            if !src.charge(actual) {
                return None;
            }
            let offset = src.source.base + p;
            let info = office::inspect_file(&src.source.file, offset, actual, false, Some(src));
            if src.exhausted.get() {
                return None;
            }
            if let Some(info) = info {
                let why = if info.encrypted {
                    "加密文档，需原口令"
                } else if info.valid {
                    "主数据流结构通过"
                } else {
                    "主数据流需复核"
                };
                return Some(Hit {
                    kind: info.ext,
                    n: actual,
                    grade: if info.valid && n == actual { "B" } else { "C" },
                    why: format!("CFB / OLE2 · {why}"),
                });
            }
            return Some(Hit {
                kind: "ole".into(),
                n: actual,
                grade: "D",
                why: "复合文档分配表残留，目录损坏".into(),
            });
        }
        b"\x30\x26\xb2\x75\x8e\x66\xcf\x11\xa6\xd9\0\xaa\0\x62\xce\x6c" => {
            return recordings::asf(src, p, max, h)
        }
        b".RMF" => return recordings::real(src, p, max, h),
        b"\0\0\x01\xba" if h[4] & 0xc4 != 0x44 && h[4] & 0xf1 != 0x21 => return None,
        b"FLV\x01" if !matches!(h[4], 1 | 4 | 5) || !(9..=4096).contains(&be(h, 5)) => return None,
        b"BOOKMOBI" => return legacy::mobi(src, p, max, h),
        b"!BDN" => return legacy::outlook(h, max),
        b"\x03" => return database::dbase(src, p, max, h),
        s if s.starts_with(b"solid") && find(h, b"facet normal ").is_none() => return None,
        b"AC1012" | b"AC1014" | b"AC1015" => return legacy::dwg(h, max),
        b"\xed\xab\xee\xdb" => return legacy::rpm(src, p, max, h),
        b"BZh" if !matches!(h[3], b'1'..=b'9') || h.get(4..10)? != b"1AY&SY" => return None,
        b"fLaC" if h[4] & 127 != 0 || be(h, 4) & 0xffffff != 34 => return None,
        b"\x00\x01\x00\x00" if access(h) => (),
        b"OTTO"
        | b"\x00\x01\x00\x00"
        | b"wOFF"
        | b"wOF2"
        | b"AT&TFORM"
        | b"FWS"
        | b"\x00\x00\x00\x0cjP  \r\n\x87\n"
        | b"\x93NUMPY"
        | b"DDS "
        | b"FUJIFILMCCD-RAW " => return binary::probe(src, p, max, h, sig),
        b"ftyp" => return media(src, p, max),
        b"\x1a\x45\xdf\xa3" => return extra::matroska(src, p, max, h),
        b"Rar!\x1a\x07" => return extra::rar(src, p, max, h),
        b"MThd" => return extra::midi(src, p, max, h),
        b"FORM" => return extra::aiff(src, p, max, h),
        b"icns" => return extra::icns(src, p, max, h),
        b"8BPS" => return extra::psd(src, p, max, h),
        b"<svg" if !matches!(h[4], b' ' | b'\n' | b'\r' | b'\t' | b'>') => return None,
        b"<?xml" if !h[5].is_ascii_whitespace() => return None,
        s if s.starts_with(b"<")
            && !matches!(s, b"<svg" | b"<?xml" | b"<html" | b"<!DOCTYPE html")
            && structured::xml_root(h).is_none() =>
        {
            return None
        }
        b"glTF"
        | b"BLENDER"
        | b".snd"
        | b"MSCF\0\0\0\0"
        | b"!<arch>\ndebian-binary"
        | b"\x28\xb5\x2f\xfd"
        | b"\0\0\x01\0"
        | b"\0\0\x02\0" => return structured::binary(src, p, max, h, sig),
        b"BEGIN:VCARD" | b"BEGIN:VCALENDAR" if !matches!(*h.get(sig.len())?, b'\n' | b'\r') => {
            return None
        }
        b"BEGIN:VCARD" | b"BEGIN:VCALENDAR" if review.is_some() => {
            // Repeated starts before VERSION cannot introduce separate valid
            // records sharing the same footer. Allow long, folded properties.
            let prefix = &window[..window.len().min(4096)];
            if let Some(next) = find(&prefix[sig.len()..], sig) {
                let before = &prefix[..sig.len() + next];
                if before.ends_with(b"\n") && find(before, b"\nVERSION:").is_none() {
                    return None;
                }
            }
        }
        b"BM" => {
            if !matches!(le(h, 14), 12 | 40 | 52 | 56 | 108 | 124)
                || le(h, 10) < 14 + le(h, 14)
                || le(h, 2) > max
                || u16le(h, if le(h, 14) == 12 { 22 } else { 26 }) != 1
                || le(h, 2) <= le(h, 10)
            {
                return None;
            }
            return hit("bmp", le(h, 2), "位图尺寸与数据偏移");
        }
        b"RIFF" => return riff(src, p, max, h),
        b"SQLite format 3\0" => {
            return hit(
                "sqlite",
                database::database(h)?,
                "SQLite 页尺寸、首页 B 树与模式格式吻合",
            )
        }
        b"7z\xbc\xaf\x27\x1c" => {
            let (start, end) = seven_header(h)?;
            if end > max || end - start > 8 * MIB {
                return None;
            }
            let next = src.read(p + start, end - start).ok()?;
            if !seven_crc(h, &next) {
                return None;
            }
            return hit(
                "7z",
                end,
                "7z 起始头与 NextHeader 边界和 CRC 通过，内容待解压核对",
            );
        }
        b"PK\x03\x04" => return index.lookup(src, p, max, h),
        b"ID3" if h[3] > 4 => return None,
        _ => {}
    }
    if sig == b"%PDF-" && !documents::pdf_header(h) || sig == b"{\\rtf" && !documents::rtf_header(h)
    {
        return None;
    }
    // Reject common false positives without speculative multi-megabyte reads.
    match sig {
        b"\xff\xd8\xff" if matches!(h[3], 0 | 255) => return None,
        b"\x89PNG\r\n\x1a\n"
            if be(h, 8) != 13
                || h.get(12..16)? != b"IHDR"
                || crc32fast::hash(h.get(12..29)?) as usize != be(h, 29) =>
        {
            return None
        }
        b"\x89PNG\r\n\x1a\n" if review.is_some() => {
            // A fully available second chunk with a bad CRC can never pass
            // png(), regardless of the length of the look-ahead.
            let end = 41 + be(h, 33);
            if end + 4 <= h.len() && crc32fast::hash(&h[37..end]) as usize != be(h, end) {
                return None;
            }
        }
        b"\x1f\x8b\x08" if h[3] & 0xe0 != 0 => return None,
        b"ID3" if h[6..10].iter().any(|v| *v >= 128) => return None,
        b"II*\0" if le(h, 4) >= max.min(32 * MIB) => return None,
        b"MM\0*" if be(h, 4) >= max.min(32 * MIB) => return None,
        _ => {}
    }
    let limit = (32 * MIB).min(max);
    // A short candidate can still be recovered after a run of expensive,
    // damaged headers of the same type. Only the look-ahead may be refused.
    let mut size = limit.min(4096).min(window.len());
    loop {
        let buffer;
        let b = if size <= 4096 && size <= window.len() {
            &window[..size]
        } else if size <= window.len() && review.is_none() {
            // Charge the same bytes even when the sequential read has already
            // supplied them. Dense windows must hit the same resume boundary.
            if !src.charge(size.max(512)) {
                return None;
            }
            &window[..size]
        } else if let Some(cache) = review.as_deref_mut() {
            cache.read(src, p, size)?
        } else {
            buffer = src.read(p, size).ok()?;
            &buffer[..]
        };
        let found = match sig {
            b"\x89MNG\r\n\x1a\n" | b"\x8bJNG\r\n\x1a\n" => binary::network_graphics(b),
            b"\x37\x7f\x06\x82" | b"\x37\x7f\x06\x83" => {
                database::wal(b, size == limit).and_then(|n| {
                    hit(
                        "wal",
                        n,
                        "SQLite WAL 头、盐值和逐帧滚动校验通过，截到最后可确认的提交点",
                    )
                })
            }
            b"\x00\x01\x00\x00" if access(h) => legacy::access(b, size == max),
            b"FLV\x01" => recordings::flv(b, size == limit),
            b"\0\0\x01\xba" => recordings::program(b, size == limit),
            b"fLaC" => recordings::flac(b),
            b"BZh" => legacy::bzip(b),
            s if is_aac(s) => {
                recordings::aac_prefix(b, src, p, max)?;
                recordings::aac(b, size == limit)
            }
            s if is_mail(s) => {
                mail::plausible(b, s == b"From ")?;
                let found = mail::detect(b, s == b"From ", size == max);
                if b.contains(&0) {
                    return found;
                }
                found
            }
            s if s.starts_with(b"solid") => drawing::stl(b, size == limit),
            b"%!PS-Adobe-" => drawing::eps(b, size == limit),
            b"#!AMR\n" | b"#!AMR-WB\n" => recordings::amr(b, size == limit),
            b"ISO-10303-21;" => drawing::step(b, size == limit),
            s if s.ends_with(b"SECTION") => drawing::dxf(b, size == limit),
            b"qoif" => structured::qoi(b),
            b"<?xml" if extra::has_svg_root(h) => extra::svg(b),
            b"<?xml" if structured::xml_root(b).is_none() => structured::declared_xml(b),
            b"<svg" => extra::svg(b),
            s if s.starts_with(b"<") && !matches!(s, b"<html" | b"<!DOCTYPE html") => {
                structured::xml(b)
            }
            b"BEGIN:VCARD" => extra::record(b, b"END:VCARD", "vcf"),
            b"BEGIN:VCALENDAR" => extra::record(b, b"END:VCALENDAR", "ics"),
            b"\x89PNG\r\n\x1a\n" => png(b),
            b"GIF87a" | b"GIF89a" => gif(b),
            b"\xff\xd8\xff" => jpeg(b),
            b"II*\0" | b"MM\0*" => tiff::detect(b),
            b"\xfd7zXZ\0" => {
                if crc32fast::hash(&h[6..8]) as usize != le(h, 8) {
                    return None;
                }
                (24..=b.len())
                    .step_by(4)
                    .find(|&i| {
                        &b[i - 2..i] == b"YZ"
                            && b[i - 4..i - 2] == h[6..8]
                            && crc32fast::hash(&b[i - 8..i - 2]) as usize == le(b, i - 12)
                    })
                    .and_then(|i| hit("xz", i, "XZ 头尾校验与压缩标记一致"))
            }
            b"%PDF-" => documents::pdf(b, size == limit).map(|mut file| {
                let pdf = &b[..file.n];
                if find(pdf, b"/Illustrator").is_some() && find(pdf, b"/AIPrivateData").is_some() {
                    file.kind = "ai".into();
                }
                file
            }),
            s if s == b"ID3" || raw_audio(s) => {
                if s != b"ID3" {
                    let first = be(b, 0);
                    let mut offset = 0;
                    for _ in 0..5 {
                        if offset + 4 > size {
                            break;
                        }
                        offset += audio_frame(be(b, offset), first)?;
                    }
                }
                mp3(b, size == limit).map(|mut audio| {
                    if size == limit
                        && size < max
                        && (audio.n + 4 > size
                            || audio_frame(be(b, audio.n), be(b, audio.n)).is_some())
                    {
                        audio.grade = "C";
                        audio.why = "MP3 达到探测上限，仅保留连续完整帧，请核对时长".into();
                    }
                    audio
                })
            }
            b"{\\rtf" => documents::rtf(b),
            b"\x1f\x8b\x08" => {
                let mut gz = GzDecoder::new(b);
                let cap = (64 * MIB).min(src.remaining.get().saturating_add(1));
                let mut reader = (&mut gz).take(cap as u64);
                let mut prefix = Vec::new();
                let decoded = (&mut reader)
                    .take(512)
                    .read_to_end(&mut prefix)
                    .and_then(|_| io::copy(&mut reader, &mut io::sink()));
                let produced = cap - reader.limit() as usize;
                if !src.charge(produced) || produced == cap {
                    return None;
                }
                if decoded.is_ok() {
                    let kind = if prefix.get(257..262) == Some(b"ustar") {
                        "tgz"
                    } else if prefix.trim_ascii_start().starts_with(b"<svg")
                        || extra::has_svg_root(&prefix)
                    {
                        "svgz"
                    } else {
                        "gz"
                    };
                    hit(kind, size - gz.get_ref().len(), "GZIP 解压与校验通过")
                } else if !gz.get_ref().is_empty() {
                    return None;
                } else {
                    None
                }
            }
            b"OggS\0" => {
                let mut i = 0;
                let mut end = None;
                while i + 27 <= size && b[i..].starts_with(b"OggS") {
                    let last = b[i + 5] & 4 != 0;
                    let n = b[i + 26] as usize;
                    if i + 27 + n > size {
                        break;
                    }
                    i += 27
                        + n
                        + b[i + 27..i + 27 + n]
                            .iter()
                            .map(|&x| x as usize)
                            .sum::<usize>();
                    if last {
                        let packet = &b[27 + b[26] as usize..];
                        let kind = if packet.starts_with(b"OpusHead") {
                            "opus"
                        } else if packet.starts_with(b"Speex   ") {
                            "spx"
                        } else if packet.starts_with(b"\x80theora") {
                            "ogv"
                        } else {
                            "ogg"
                        };
                        end = hit(kind, i, "Ogg 页表及末页");
                        break;
                    }
                }
                end
            }
            b"ustar" => {
                let mut i = 0;
                let mut end = None;
                while i + 1024 <= size {
                    if b[i..i + 1024].iter().all(|&x| x == 0) {
                        end = hit("tar", i + 1024, "TAR 条目长度和双空块");
                        break;
                    }
                    let s = std::str::from_utf8(&b[i + 124..i + 136])
                        .ok()?
                        .trim_matches([' ', '\0']);
                    let n = usize::from_str_radix(s, 8).ok()?;
                    i += 512 + n.div_ceil(512) * 512;
                }
                end
            }
            b"<!DOCTYPE html" | b"<html" => {
                find(b, b"</html>").and_then(|i| hit("html", i + 7, "HTML 文档闭合"))
            }
            _ => None,
        };
        if found.is_some() || size == limit {
            return found;
        }
        if (sig.starts_with(b"<")
            || sig.starts_with(b"BEGIN:")
            || sig.ends_with(b"SECTION")
            || sig == b"ISO-10303-21;")
            && b.contains(&0)
        {
            return None;
        }
        size = if size < 65536 {
            65536.min(limit)
        } else {
            (size * 4).min(limit)
        };
    }
}
fn declaration_root(bytes: &[u8]) -> Option<usize> {
    let mut tail = if bytes.starts_with(b"<?xml") {
        bytes.get(find(bytes, b"?>")? + 2..)?.trim_ascii_start()
    } else {
        bytes
    };
    if tail.starts_with(b"<!DOCTYPE ") {
        tail = tail.get(find(tail, b">")? + 1..)?.trim_ascii_start();
    }
    (tail.starts_with(b"<") && tail.len() < bytes.len()).then_some(bytes.len() - tail.len())
}

// Only regular, sparse images can report filesystem holes. On unsupported
// filesystems or block devices use the normal sequential read path.
#[cfg(unix)]
pub(super) fn next_data(src: &Source, pos: usize, end: usize) -> usize {
    use std::os::fd::AsRawFd;
    let Some(file) = src.file.plain() else {
        return pos;
    };
    let absolute = src.base + pos;
    // All source reads are positional. lseek only changes the shared cursor.
    let offset = unsafe { libc::lseek(file.as_raw_fd(), absolute as libc::off_t, libc::SEEK_DATA) };
    if offset < 0 {
        return if io::Error::last_os_error().raw_os_error() == Some(libc::ENXIO) {
            end
        } else {
            pos
        };
    }
    // ftyp and ustar occur after a header that may begin inside a hole.
    (offset as usize)
        .saturating_sub(src.base + 257)
        .clamp(pos, end)
}

#[cfg(windows)]
pub(super) fn next_data(_: &Source, pos: usize, _: usize) -> usize {
    pos
}

/// Reuse one bounded input buffer and skip AC for zero-only windows.
/// Tests can disable these optimizations to check result equivalence.
/// Keep ordered probing, review accounting and cursor publication sequential.
pub fn scan_windows(
    src: &Source,
    start: usize,
    ranges: impl IntoIterator<Item = io::Result<(usize, usize)>>,
    review_end: Option<usize>,
    scope: &formats::Scope,
    optimize: bool,
) -> Result<()> {
    scope.validate(src.size as u64)?;
    let start = start.max(scope.start as usize);
    let bound = scope.end.unwrap_or(src.size as u64) as usize;
    #[cfg(windows)]
    let sparse = false;
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    #[cfg(unix)]
    let sparse = src
        .file
        .plain()
        .and_then(|f| f.metadata().ok())
        .is_some_and(|m| m.is_file() && m.blocks().saturating_mul(512) < m.len());
    let mut signatures: Vec<_> = formats::SIGNATURES
        .iter()
        .filter(|(_, kinds)| {
            scope.types.is_empty() || kinds.split_whitespace().any(|s| scope.types.contains(s))
        })
        .map(|(sig, _)| *sig)
        .collect();
    let selected = |ext: &str| scope.types.is_empty() || scope.types.contains(ext);
    let has_xml = formats::XML_ROOTS.iter().any(|&(_, ext)| selected(ext));
    if has_xml || selected("svg") || selected("xml") {
        signatures.push(b"<?xml");
    }
    for &(prefix, ext) in formats::XML_ROOTS {
        if selected(ext) {
            signatures.push(prefix.as_bytes());
        }
    }
    let ac = AhoCorasick::new(&signatures)?;
    // A one-byte dBASE version in the automaton would mask longer signatures
    // (including ZIP). Merge only plausible DBF headers into the scan order.
    let dbf_pattern = signatures.len();
    if selected("dbf") {
        signatures.push(b"\x03");
    }
    let stop = review_end.unwrap_or(bound).min(bound);
    let mut last = start;
    let mut hits = 0;
    let budgets: Vec<_> = signatures
        .iter()
        .map(|_| Probe {
            source: src,
            remaining: READ_BUDGET.into(),
            exhausted: false.into(),
        })
        .collect();
    let mut next_window = start;
    let mut last_update = std::time::Instant::now();
    let mut window = Vec::new();
    let skip_zero = optimize && signatures.iter().all(|s| s.iter().any(|&x| x != 0));
    let mut aggregate = ReviewBudget::default();
    for range in ranges {
        let (begin, end) = range?;
        let end = end.min(bound);
        if begin >= stop {
            break;
        }
        // Restrict the starting offsets, not the length of the file. A
        // signature next to the window edge may span many more windows.
        let scan_end = end.min(stop);
        let mut pos = begin.max(start);
        let mut skip = pos;
        let mut ts_end = 0;
        let mut mp3_end = 0;
        let mut aac_end = 0;
        let mut mpeg_end = 0;
        let mut mail_end = 0;
        let mut declared_root = None;
        let mut index = ZipIndex::default();
        while pos < scan_end {
            if sparse && end - pos > MIB {
                pos = next_data(src, pos, end);
                if pos >= scan_end {
                    break;
                }
            }
            let n = (end - pos).min(MIB + 512);
            if optimize {
                src.read_into(pos, n, &mut window)?
            } else {
                window = src.read_data(pos, n)?
            }
            let bytes = if skip_zero && window.first() == Some(&0) && window.iter().all(|&x| x == 0)
            {
                &[][..]
            } else {
                &window[..]
            };
            let mut review = review_end.map(|_| ReviewBuffer {
                start: pos,
                data: Vec::with_capacity((end - pos).min(33 * MIB)),
                error: None,
            });
            let mut first_limited = None;
            let mut limited = 0usize;
            // ftyp, MTS, BOOKMOBI and ustar signatures follow the file start. A saved
            // cursor must cover all pending starts.
            let mut headers = ac.find_iter(bytes).filter_map(|m| {
                let sig = signatures[m.pattern().as_usize()];
                let back = match sig {
                    b"\x47\x40\x00" | b"\x47\x40\x11"
                        if bytes.get(m.start() + 192) == Some(&0x47)
                            && bytes.get(m.start() + 384) == Some(&0x47)
                            && !(bytes.get(m.start() + 188) == Some(&0x47)
                                && bytes.get(m.start() + 376) == Some(&0x47)) =>
                    {
                        4
                    }
                    b"ftyp" => 4,
                    b"BOOKMOBI" => 60,
                    b"ustar" => 257,
                    _ => 0,
                };
                let delta = m.start().checked_sub(back)?;
                (delta < MIB && pos + delta < scan_end).then_some((delta, m.pattern().as_usize()))
            });
            let mut ordered = Vec::new();
            if selected("dbf") {
                for delta in memchr::memchr2_iter(
                    3,
                    0x83,
                    &bytes[..bytes.len().min(MIB).min(scan_end - pos)],
                ) {
                    if database::dbase_header(&bytes[delta..]) {
                        ordered.push((delta, dbf_pattern));
                    }
                }
            }
            if review.is_some() || !ordered.is_empty() {
                ordered.extend(headers.by_ref());
                ordered.sort_unstable();
            }
            let mut previous = None;
            let mut at_offset = 0;
            for (delta, pattern) in ordered.into_iter().chain(headers) {
                let sig = signatures[pattern];
                let p = pos + delta;
                // A stream repeats its own headers. Keep looking for other
                // formats inside the range even when reviewing dense regions.
                if (p < ts_end && matches!(sig, b"\x47\x40\x00" | b"\x47\x40\x11"))
                    || (p < mp3_end && raw_audio(sig))
                    || (p < aac_end && is_aac(sig))
                    || (p < mpeg_end && sig == b"\0\0\x01\xba")
                    || (p < mail_end && is_mail(sig))
                {
                    continue;
                }
                if p < skip || scope.align != 0 && !(p as u64).is_multiple_of(scope.align) {
                    continue;
                }
                if p >= next_window {
                    for budget in &budgets {
                        budget.remaining.set(READ_BUDGET);
                        budget.exhausted.set(false);
                    }
                    next_window = p.saturating_add(MIB);
                }
                let budget = &budgets[pattern];
                if let Some(end) = review_end {
                    if previous != Some(p) {
                        if !aggregate.allow() {
                            src.emit(json!({"review_resume":p,"end":end,"position":p,
                                "limited":limited,"work":aggregate.work,"headers":aggregate.headers}))?;
                            return Ok(());
                        }
                        previous = Some(p);
                        at_offset = READ_BUDGET;
                    }
                    budget.remaining.set(at_offset);
                    if last_update.elapsed().as_millis() >= 250 {
                        src.emit(json!({"position":p}))?;
                        last_update = std::time::Instant::now();
                    }
                }
                let found = probe(
                    budget,
                    &mut index,
                    p,
                    end - p,
                    sig,
                    if optimize {
                        &bytes[delta..]
                    } else {
                        &bytes[delta..bytes.len().min(delta + 4096)]
                    },
                    review.as_mut(),
                );
                if review.is_some() {
                    aggregate.work += at_offset - budget.remaining.get();
                    at_offset = budget.remaining.get();
                }
                if let Some(error) = review.as_mut().and_then(|cache| cache.error.take()) {
                    return Err(error.into());
                }
                if budget.exhausted.replace(false) {
                    limited += 1;
                    first_limited = Some(first_limited.unwrap_or(p).min(p));
                }
                if let Some(mut r) = found {
                    if r.kind == "mpeg"
                        && scope.types.contains("mpg")
                        && !scope.types.contains("mpeg")
                    {
                        r.kind = "mpg".into();
                    }
                    if r.n < 12 || r.n > end - p || !scope.matches_extension(&r.kind) {
                        continue;
                    }
                    // A declaration and its root describe the same document.
                    // Other nested signatures still get a full review.
                    if declared_root.as_ref().is_some_and(|(root, end, kind)| {
                        *root == p && *end == p + r.n && *kind == r.kind
                    }) {
                        continue;
                    }
                    if matches!(sig, b"<?xml" | b"<!DOCTYPE html") {
                        if let Some(offset) = declaration_root(&bytes[delta..]) {
                            declared_root = Some((p + offset, p + r.n, r.kind.clone()));
                        }
                    }
                    if hits >= MAX_HITS {
                        src.emit(json!({"limit":"candidates", "position":p}))?;
                        return Ok(());
                    }
                    if r.kind == "aac" {
                        aac_end = p + r.n;
                    }
                    if matches!(r.kind.as_str(), "mpeg" | "mpg") {
                        mpeg_end = p + r.n;
                    }
                    if matches!(r.kind.as_str(), "eml" | "mbox") {
                        mail_end = p + r.n;
                    }
                    if matches!(r.kind.as_str(), "ts" | "mts") {
                        ts_end = p + r.n;
                    }
                    if r.kind == "mp3" {
                        mp3_end = p + r.n;
                    }
                    hits += 1;
                    src.emit(json!({"name":format!("恢复_{p:012X}.{}",r.kind),"ranges":[[p,r.n]],"grade":r.grade,"why":r.why,"time":0}))?;
                    // A false positive in a dense window can span another file.
                    // Recheck all observed headers when the user requests it.
                    if review_end.is_none()
                        && !matches!(
                            r.kind.as_str(),
                            "html" | "pdf" | "sqlite" | "bmp" | "pst" | "ost"
                        )
                        && (r.grade == "A"
                            || r.grade == "B"
                            || (sig == b"<?xml" && r.kind == "svg"))
                    {
                        skip = p + r.n
                    }
                }
            }
            let window_end = (pos + MIB).min(scan_end);
            pos = window_end.max(skip).min(scan_end);
            if let Some(first) = first_limited {
                // Publish the region and its resume offset atomically, including
                // when the caller stops immediately upon receiving this line.
                src.emit(
                    json!({"restricted":limited,"start":first,"end":window_end,"position":pos}),
                )?;
                last = pos;
            } else if last == start || pos - last >= 8 * MIB {
                // Publish a first checkpoint even if the next extent skips
                // straight to the end of a sparse image.
                src.emit(json!({"position":pos}))?;
                last = pos
            }
        }
        if end >= stop {
            break;
        }
    }
    if review_end.is_some() {
        src.emit(json!({"position":stop,"work":aggregate.work,"headers":aggregate.headers}))?;
    } else {
        src.emit(json!({"position":stop}))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const PHOTO: &[u8] = b"\xff\xd8\xff\xc0\0\x0b\x08\0\x10\0\x10\x01\x01\x11\0\xff\xda\0\x08\x01\x01\0\0\x3f\0\x33\xff\xd9";
    #[test]
    fn jpeg_checks_dimensions_selectors_and_exif_before_grading() {
        assert_eq!(jpeg(PHOTO).unwrap().n, PHOTO.len());
        for i in [5, 8, 10, 18, 20] {
            let mut broken = PHOTO.to_vec();
            broken[i] = 0;
            assert!(jpeg(&broken).is_none());
            assert_eq!(assessment::assess(&broken, "jpg").0, "review");
        }
        let broken = [
            &PHOTO[..2],
            b"\xff\xe1\0\x10Exif\0\0II*\0\x08\0\0\0",
            &PHOTO[2..],
        ]
        .concat();
        assert!(jpeg(&broken).is_none());
    }

    #[test]
    fn sub_ifd_and_thumbnail_ranges_are_bounded() {
        let mut data = b"II*\0\x08\0\0\0".to_vec();
        for rows in [
            [(330u16, 4u16, 1u32, 38u32), (50706, 1, 4, 1)],
            [(513, 4, 1, 68), (514, 4, 1, PHOTO.len() as u32)],
        ] {
            data.extend(2u16.to_le_bytes());
            for (tag, ty, n, value) in rows {
                data.extend(tag.to_le_bytes());
                data.extend(ty.to_le_bytes());
                data.extend(n.to_le_bytes());
                data.extend(value.to_le_bytes());
            }
            data.extend([0; 4]);
        }
        data.extend(PHOTO);
        assert_eq!(embedded_jpeg(&data), Some(PHOTO));
        let found = tiff::detect(&data).unwrap();
        assert_eq!((found.kind.as_str(), found.n), ("dng", data.len()));
        data[18] = 8;
        assert!(tiff::detect(&data).is_none());
    }

    #[test]
    fn raw_mp3_requires_complete_consistent_frames() {
        let mut frame = vec![0xff, 0xfb, 0x90, 0x64];
        frame.resize(417, 0);
        let mut track = frame.repeat(5);
        assert_eq!(mp3(&track, true).unwrap().n, track.len());
        assert!(mp3(&track[..track.len() - 1], true).is_none());
        track[419] ^= 4;
        assert!(mp3(&track, true).is_none());
    }

    #[test]
    fn seven_zip_next_header_is_independently_checked() {
        let mut file = b"7z\xbc\xaf\x27\x1c\0\x04".to_vec();
        file.resize(32, 0);
        file[20] = 2;
        file.extend([1, 0]);
        let next = crc32fast::hash(&file[32..]);
        file[28..32].copy_from_slice(&next.to_le_bytes());
        let start = crc32fast::hash(&file[12..32]);
        file[8..12].copy_from_slice(&start.to_le_bytes());
        assert_eq!(assessment::assess(&file, "7z").0, "limited");
        file[33] ^= 1;
        assert_eq!(assessment::assess(&file, "7z").0, "review");
    }

    #[test]
    fn review_reserves_whole_candidates() {
        for per_header in [0, 65_536, READ_BUDGET] {
            let mut budget = ReviewBudget::default();
            while budget.allow() {
                budget.work += per_header;
                assert!(budget.work <= REVIEW_WORK);
            }
            assert!((1..=REVIEW_HEADERS).contains(&budget.headers));
            assert!(!budget.allow());
        }
    }
    #[test]
    fn repeated_local_headers_share_a_tail_scan() {
        use std::io::{Seek, Write};
        let mut data = [0u8; 32];
        data[..6].copy_from_slice(b"PK\x03\x04\x14\0");
        data[26] = 1;
        data[30] = b'a';
        let size = MIB / 2;
        let path = std::env::temp_dir().join(format!("jiyi-zip-{}", std::process::id()));
        let mut file = File::options()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        std::fs::remove_file(path).unwrap();
        file.write_all(&data.repeat(size / data.len())).unwrap();
        file.rewind().unwrap();
        let source = Source::new(disk::Disk::Raw(file), 0, size);
        let reader = Probe {
            source: &source,
            remaining: READ_BUDGET.into(),
            exhausted: false.into(),
        };
        let mut index = ZipIndex::default();
        for p in (0..size).step_by(data.len()) {
            assert!(index.lookup(&reader, p, size - p, &data).is_none());
        }
        assert_eq!(READ_BUDGET - reader.remaining.get(), size);
    }
}
