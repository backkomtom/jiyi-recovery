use super::*;
use serde::Serialize;
use std::collections::HashSet;
use std::io::{BufReader, Seek, SeekFrom};

pub const MAGIC: &[u8] = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1";
const MAX: usize = 128 * MIB;
// FAT entries cover allocated sectors, including the FAT and DIFAT themselves.
// Count only referenced sectors, not the unused tail of the last FAT page.
pub fn length(src: &carve::Probe, p: usize, available: usize) -> Option<usize> {
    let h = src.read(p, 512).ok()?;
    let shift = u16le(&h, 30);
    if !matches!(shift, 9 | 12) || u16le(&h, 28) != 65534 || u16le(&h, 32) != 6 {
        return None;
    }
    let sector = 1 << shift;
    let limit = available.min(MAX) / sector;
    let n = le(&h, 44);
    if n == 0 || n > limit * 4 / sector + 2 {
        return None;
    }
    let read_sector = |id: usize| {
        if id + 1 < limit {
            src.read(p + (id + 1) * sector, sector).ok()
        } else {
            None
        }
    };
    let mut fat: Vec<_> = (0..n.min(109)).map(|i| le(&h, 76 + 4 * i)).collect();
    let mut next = le(&h, 68);
    let mut visited = HashSet::new();
    while fat.len() < n {
        if !visited.insert(next) {
            return None;
        }
        let page = read_sector(next)?;
        for i in (0..sector - 4).step_by(4) {
            if fat.len() == n {
                break;
            }
            fat.push(le(&page, i))
        }
        next = le(&page, sector - 4);
    }
    let mut end = 0;
    for (i, id) in fat.into_iter().enumerate() {
        if !visited.insert(id) {
            return None;
        }
        let page = read_sector(id)?;
        for j in 0..sector / 4 {
            if le(&page, 4 * j) != 0xffffffff {
                end = i * (sector / 4) + j + 2
            }
        }
    }
    (end >= 3 && end * sector <= MAX).then_some(end * sector)
}
fn utf16(b: &[u8]) -> String {
    String::from_utf16_lossy(
        &b.chunks_exact(2)
            .map(|s| u16le(s, 0) as u16)
            .collect::<Vec<_>>(),
    )
}
fn latin(b: &[u8]) -> String {
    b.iter().map(|&v| char::from(v)).collect()
}
fn doc(b: &[u8], table: &[u8]) -> Option<String> {
    if u16le(b, 0) != 0xa5ec {
        return None;
    }
    let mut p = 34 + 2 * u16le(b, 32);
    let chars = le(b, p + 14).min(131072);
    p += 2 + 4 * u16le(b, p);
    if u16le(b, p) <= 33 {
        return None;
    }
    let clx = p + 2 + 33 * 8;
    let off = le(b, clx);
    let t = table.get(off..off + le(b, clx + 4))?;
    let mut i = 0;
    while t.get(i) == Some(&1) {
        i += 3 + u16le(t, i + 1)
    }
    if t.get(i) != Some(&2) {
        return None;
    }
    let data = t.get(i + 5..i + 5 + le(t, i + 1))?;
    let n = data.len().checked_sub(4)? / 12;
    let mut text = String::new();
    for j in 0..n.min(8192) {
        let start = le(data, 4 * j);
        if start >= chars {
            break;
        }
        let len = le(data, 4 * j + 4).min(chars).checked_sub(start)?;
        let fc = le(data, 4 * (n + 1) + 8 * j + 2);
        let pos = fc & 0x3fffffff;
        if fc & 0x40000000 != 0 {
            text.push_str(
                &encoding_rs::WINDOWS_1252
                    .decode(b.get(pos / 2..pos / 2 + len)?)
                    .0,
            )
        } else {
            text.push_str(&utf16(b.get(pos..pos + 2 * len)?))
        }
        if text.len() > 262144 {
            break;
        }
    }
    Some(text.replace('\r', "\n"))
}
fn xl_string(d: &[u8], len: usize) -> Option<(String, usize)> {
    let flags = *d.first()?;
    let mut start = 1;
    let mut suffix = 0;
    if flags & 8 != 0 {
        suffix += 4 * u16le(d, start);
        start += 2
    }
    if flags & 4 != 0 {
        suffix += le(d, start);
        start += 4
    }
    let end = start + len * (1 + usize::from(flags & 1));
    let s = d.get(start..end)?;
    Some((
        if flags & 1 == 1 { utf16(s) } else { latin(s) },
        end + suffix,
    ))
}
fn xls(b: &[u8]) -> (bool, String, bool) {
    let mut out = String::new();
    let mut sst = Vec::new();
    let mut i = 0;
    let mut valid = false;
    let mut open = false;
    while i + 4 <= b.len() {
        let id = u16le(b, i);
        let len = u16le(b, i + 2);
        i += 4;
        let Some(d) = b.get(i..i + len) else {
            return (false, out, false);
        };
        i += len;
        match id {
            0x2f if open => return (true, String::new(), true),
            0x809 | 0x409 | 0x209 if len >= 4 && !open => open = true,
            0x809 | 0x409 | 0x209 => return (false, out, false),
            0x0a if open && len == 0 => {
                valid = true;
                open = false;
            }
            0x0a => return (false, out, false),
            0 if !open && len == 0 => (),
            _ if !open => return (false, out, false),
            _ if out.len() >= 65536 => continue,
            0x85 if len >= 8 => {
                if let Some((name, _)) = xl_string(&d[7..], d[6] as usize) {
                    out.push_str(&format!("工作表  {name}\n"))
                }
            }
            0xfc => {
                let mut k = 8;
                for _ in 0..le(d, 4).min(10000) {
                    let Some((s, used)) = d.get(k + 2..).and_then(|v| xl_string(v, u16le(d, k)))
                    else {
                        break;
                    };
                    sst.push(s);
                    k += 2 + used
                }
            }
            0xfd | 0x203 | 0x27e | 0x204 if len >= 10 && u16le(d, 0) < 200 && u16le(d, 2) < 50 => {
                let val = match id {
                    0xfd => sst.get(le(d, 6)).cloned().unwrap_or_default(),
                    0x203 if len >= 14 => f64::from_bits(wide(d, 6) as u64).to_string(),
                    0x27e => {
                        let rk = le(d, 6);
                        let mut value = if rk & 2 != 0 {
                            ((rk as i32) >> 2) as f64
                        } else {
                            f64::from_bits(((rk & !3) as u64) << 32)
                        };
                        if rk & 1 != 0 {
                            value /= 100.
                        }
                        value.to_string()
                    }
                    _ => xl_string(&d[8..], u16le(d, 6))
                        .map(|x| x.0)
                        .unwrap_or_default(),
                };
                let col = u16le(d, 2);
                let prefix = if col >= 26 { "A" } else { "" };
                out.push_str(&format!(
                    "{prefix}{}{}   {val}\n",
                    (65 + (col % 26) as u8) as char,
                    u16le(d, 0) + 1
                ))
            }
            _ => {}
        }
    }
    (valid && !open && b[i..].iter().all(|&v| v == 0), out, false)
}
fn ppt(b: &[u8], level: u8, out: &mut String) -> bool {
    let mut i = 0;
    let mut valid = false;
    while i + 8 <= b.len() {
        let id = u16le(b, i + 2);
        let end = i + 8 + le(b, i + 4);
        let Some(d) = b.get(i + 8..end) else {
            return false;
        };
        if matches!(id, 1000 | 1006 | 4085 | 4080) {
            valid = true
        }
        if matches!(id, 1016 | 1008) || out.len() >= 65536 {
            i = end;
            continue;
        }
        if u16le(b, i) & 15 == 15 && level < 30 {
            ppt(d, level + 1, out);
        } else if matches!(id, 4000 | 4008) && d.len() < 262144 {
            out.push_str(&if id == 4008 { latin(d) } else { utf16(d) });
            out.push('\n')
        }
        i = end;
    }
    valid && b[i..].iter().all(|&v| v == 0)
}
fn summary(b: &[u8]) -> String {
    let p = le(b, 44);
    let mut parts = vec![];
    for i in 0..le(b, p + 4).min(128) {
        let pos = p + 8 + i * 8;
        let id = le(b, pos);
        if id != 2 && id != 4 {
            continue;
        }
        let q = p + le(b, pos + 4);
        let n = le(b, q + 4).min(256);
        let msg = match le(b, q) {
            30 => {
                let raw = b.get(q + 8..q + 8 + n).unwrap_or_default();
                std::str::from_utf8(raw)
                    .map(str::to_owned)
                    .unwrap_or_else(|_| encoding_rs::GBK.decode(raw).0.into_owned())
            }
            31 => utf16(b.get(q + 8..q + 8 + n * 2).unwrap_or_default()),
            _ => continue,
        };
        parts.push(msg.trim_matches('\0').to_owned());
    }
    parts.join("  ")
}
#[derive(Serialize)]
pub struct Info {
    pub ext: String,
    pub valid: bool,
    pub encrypted: bool,
    pub title: String,
    pub text: String,
    pub streams: Vec<String>,
    pub macros: bool,
}
const MAIN_STREAMS: &[(&str, &str)] = &[
    ("/WpsDocument", "wps"),
    ("/EtDocument", "et"),
    ("/DpsDocument", "dps"),
    ("/WordDocument", "doc"),
    ("/Workbook", "xls"),
    ("/Book", "xls"),
    ("/PowerPoint Document", "ppt"),
    ("/VisioDocument", "vsd"),
];

pub fn inspect(data: &[u8], extract: bool) -> Option<Info> {
    inspect_reader(io::Cursor::new(data), extract)
}

// A descriptor inherited from Python shares its offset with the parent's buffered
// file. Keep CFB seeks local, also when parsing a slice of a larger disk image.
struct Document<'a> {
    file: &'a dyn discover::Reader,
    base: u64,
    length: u64,
    position: u64,
    prepaid: usize,
    probe: Option<&'a carve::Probe<'a>>,
}

impl Read for Document<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = buf.len().min((self.length - self.position) as usize);
        if let Some(probe) = self.probe {
            // The scan reserves the whole document up front. Count extra
            // reads caused by seeking back across the same sectors as well.
            if len > self.prepaid && !probe.charge(len - self.prepaid) {
                return Err(io::Error::other("已达到探测读取上限"));
            }
            self.prepaid = self.prepaid.saturating_sub(len);
        }
        let count = len;
        self.file
            .read_exact_at(&mut buf[..len], self.base + self.position)?;
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for Document<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.length.checked_add_signed(n),
            SeekFrom::Current(n) => self.position.checked_add_signed(n),
        };
        self.position = pos
            .filter(|&p| p <= self.length)
            .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

pub fn inspect_file(
    file: &dyn discover::Reader,
    base: usize,
    length: usize,
    extract: bool,
    probe: Option<&carve::Probe>,
) -> Option<Info> {
    let document = Document {
        file,
        base: base as u64,
        length: length as u64,
        position: 0,
        prepaid: length,
        probe,
    };
    inspect_reader(BufReader::new(document), extract)
}

fn inspect_reader(reader: impl Read + Seek, extract: bool) -> Option<Info> {
    let mut file = cfb::CompoundFile::open(reader).ok()?;
    let names: Vec<_> = file
        .walk()
        .take(4096)
        .filter(|e| e.is_stream())
        .map(|e| e.path().to_string_lossy().into_owned())
        .collect();
    let macros = names.iter().any(|x| x.to_uppercase().contains("VBA"));
    let mut encrypted = names.iter().any(|x| {
        matches!(
            x.as_str(),
            "/EncryptedPackage" | "/EncryptionInfo" | "/EncryptedSummary"
        )
    });
    let mut read = |name: &str| {
        let mut v = Vec::new();
        if let Ok(s) = file.open_stream(name) {
            let length = s.len().min((32 * MIB) as u64);
            v.reserve_exact(length as usize);
            if s.take(length).read_to_end(&mut v).is_err() {
                v.clear();
            }
        }
        v
    };
    let title = summary(&read("/\u{5}SummaryInformation"));
    let mut text = String::new();
    let mut valid = false;
    let mut ext = "ole";
    for &(name, kind) in MAIN_STREAMS {
        let Some(key) = names.iter().find(|path| path.eq_ignore_ascii_case(name)) else {
            continue;
        };
        if ext == "ole" {
            ext = kind;
        }
        let main = read(key);
        match kind {
            "doc" | "wps" => {
                encrypted |= u16le(&main, 0) == 0xa5ec && u16le(&main, 10) & 0x100 != 0;
                let table = read(if u16le(&main, 10) & 0x200 == 0 {
                    "0Table"
                } else {
                    "1Table"
                });
                if !encrypted {
                    if let Some(body) = doc(&main, &table) {
                        text = body;
                        valid = true
                    }
                }
            }
            "xls" | "et" => {
                let (ok, body, protected) = xls(&main);
                valid = ok;
                text = body;
                encrypted |= protected
            }
            "ppt" | "dps" => valid = ppt(&main, 0, &mut text),
            "vsd" => valid = main.starts_with(b"Visio (TM) Drawing") && main.len() >= 32,
            _ => {}
        }
        if encrypted || valid {
            break;
        }
        text.clear();
    }
    if ext == "ole" && names.iter().any(|s| s == "/__properties_version1.0") {
        let props = read("/__properties_version1.0");
        if props.len() >= 48
            && (props.len() - 32).is_multiple_of(16)
            && names.iter().any(|s| s.starts_with("/__substg1.0_"))
        {
            ext = "msg";
            valid = true;
        }
    }
    if extract {
        for name in &names {
            if MAIN_STREAMS
                .iter()
                .any(|(key, _)| name.eq_ignore_ascii_case(key))
                || matches!(name.as_str(), "/0Table" | "/1Table" | "/Current User")
            {
                let bytes = read(name);
                if !bytes.is_empty() {
                    use std::io::Write;
                    println!("{}", json!({"stream":&name[1..],"length":bytes.len()}));
                    io::stdout().write_all(&bytes).ok()?;
                }
            }
        }
    }
    if encrypted {
        text.clear();
        valid = false
    }
    text.retain(|c| !c.is_control() || c == '\n' || c == '\t');
    Some(Info {
        ext: ext.into(),
        valid,
        encrypted,
        title,
        text: text.chars().take(65536).collect(),
        streams: names,
        macros,
    })
}
