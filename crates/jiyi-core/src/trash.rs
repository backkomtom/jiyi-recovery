//! freedesktop.org Trash Info. Decoded names are export labels only.
use crate::formats;

pub const MAX_SIZE: usize = 16 * 1024;
pub(crate) const HEADER: &[u8] = b"[Trash Info]";

#[derive(Debug, Eq, PartialEq)]
pub struct Record {
    pub(crate) raw: Vec<u8>,
    pub path: String,
    pub deleted: Option<String>,
    pub(crate) length: usize,
}

impl Record {
    pub fn description(&self) -> String {
        let mut text = format!("回收站记录 · 原路径：{}", self.path);
        if let Some(date) = &self.deleted {
            text.push_str(" · 移入时间：");
            text.push_str(date);
        }
        text
    }
}

// Local wall time. The record has no time zone, so do not convert to UTC.
fn date(s: &[u8]) -> Option<String> {
    if s.len() != 19 || [s[4], s[7], s[10], s[13], s[16]] != *b"--T::" {
        return None;
    }
    let pair = |i: usize| -> Option<u32> {
        Some((s[i] as char).to_digit(10)? * 10 + (s[i + 1] as char).to_digit(10)?)
    };
    let year = pair(0)? * 100 + pair(2)?;
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match pair(5)? {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if year == 0
        || !(1..=days).contains(&pair(8)?)
        || pair(11)? >= 24
        || pair(14)? >= 60
        || pair(17)? >= 60
    {
        return None;
    }
    Some(std::str::from_utf8(s).ok()?.to_owned())
}

fn decode(raw: &[u8]) -> Option<(Vec<u8>, bool)> {
    let mut bytes = Vec::new();
    let mut chars = raw.iter().copied();
    while let Some(c) = chars.next() {
        if c == b'%' {
            let high = (chars.next()? as char).to_digit(16)?;
            let low = (chars.next()? as char).to_digit(16)?;
            bytes.push((high * 16 + low) as u8);
        } else {
            bytes.push(c);
        }
    }
    let path = bytes.strip_prefix(b"/").unwrap_or(&bytes);
    if path.len() > 4096
        || path.contains(&b'\\')
        || path.iter().any(u8::is_ascii_control)
        || path
            .split(|&c| c == b'/')
            .any(|part| matches!(part, b"" | b"." | b".."))
    {
        return None;
    }
    Some((path.to_vec(), bytes.starts_with(b"/")))
}

/// A named file has an independent length and may lack DeletionDate. In
/// unallocated space require both fields and stop after the last one.
pub fn parse(bytes: &[u8]) -> Option<Record> {
    if bytes.len() > MAX_SIZE || bytes.contains(&0) {
        return None;
    }
    read(bytes, false)
}

pub(crate) fn carve(bytes: &[u8]) -> Option<Record> {
    read(&bytes[..bytes.len().min(MAX_SIZE)], true)
}

fn read(bytes: &[u8], carved: bool) -> Option<Record> {
    let bytes = bytes.split(|&b| b == 0).next()?;
    let mut lines = bytes.split_inclusive(|&b| b == b'\n');
    let first = lines.next()?;
    if first.trim_ascii_end() != HEADER {
        return None;
    }
    let mut length = first.len();
    let mut path = None;
    let mut deleted = None;
    for line in lines {
        length += line.len();
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if let Some(value) = line.strip_prefix(b"Path=") {
            if path.is_some() {
                return None;
            }
            path = Some(decode(value)?);
        } else if let Some(value) = line.strip_prefix(b"DeletionDate=") {
            if deleted.is_some() {
                return None;
            }
            deleted = Some(date(value)?);
        } else if line.starts_with(b"[") || carved && !line.is_empty() {
            return None;
        }
        if carved && path.is_some() && deleted.is_some() {
            let tail = &bytes[length..];
            if tail.starts_with(b"Path=")
                || tail.starts_with(b"DeletionDate=")
                || length == MAX_SIZE && !bytes.ends_with(b"\n")
            {
                return None;
            }
            break;
        }
    }
    if carved && deleted.is_none() {
        return None;
    }
    let (raw, absolute) = path?;
    let mut path = formats::display_path(&raw, Default::default());
    // Preview keeps the absolute marker; export always receives a relative label.
    if absolute {
        path.insert(0, '/');
    }
    if path.len() > 4096 || path.chars().any(char::is_control) {
        return None;
    }
    Some(Record {
        raw,
        path,
        deleted,
        length,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_trash_record_is_bounded_and_decoded_once() {
        let data = b"[Trash Info]\r\nPath=/home/user/%E6%A1%8C%E9%9D%A2/a+b%20%25.mp4\r\nDeletionDate=2026-12-28T16:34:24\r\n";
        let info = carve(&[&data[..], b"next file"].concat()).unwrap();
        assert_eq!(info.path, "/home/user/桌面/a+b %.mp4");
        assert_eq!(info.length, data.len());
        assert_eq!(info.deleted.as_deref(), Some("2026-12-28T16:34:24"));
        let info = parse(b"[Trash Info]\nPath=folder/%D6%D0%CE%C4.txt\n").unwrap();
        assert_eq!(info.path, "folder/中文.txt");
        assert_eq!(info.raw, b"folder/\xd6\xd0\xce\xc4.txt");
    }

    #[test]
    fn rejects_ambiguous_and_incomplete_records() {
        for path in [
            "/",
            "a/%2e%2E/b",
            "%00",
            "a%5Cb",
            "a%",
            "a\nPath=b",
            "//host",
            "a%0Ab",
        ] {
            let record = format!("[Trash Info]\nPath={path}\nDeletionDate=2026-12-28T16:34:24\n");
            assert!(parse(record.as_bytes()).is_none());
            assert!(carve(record.as_bytes()).is_none());
        }
        assert!(parse(b"[Trash Info]\nPath=a\0hidden").is_none());
        assert!(
            carve(b"[Trash Info]\nPath=a\nDeletionDate=2026-12-28T16:34:24\nPath=b\n").is_none()
        );
        assert!(carve(b"[Trash Info]\nPath=video.mp4").is_none());
        assert!(carve(b"[Trash Info]\nPath=video.mp4\nDeletionDate=2026-02-29T10:10:10").is_none());
    }
}
