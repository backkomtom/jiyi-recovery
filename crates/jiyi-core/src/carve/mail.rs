//! Only consider messages with independent headers and a MIME delimiter,
//! source end or zero padding. Bare mail text has no universal terminator.
use super::*;

fn headers(bytes: &[u8]) -> Option<(usize, Option<Vec<u8>>)> {
    let mut pos = 0;
    let (mut from, mut date, mut other) = (false, false, false);
    let mut content = false;
    let mut boundary = None;
    let bytes = &bytes[..bytes.len().min(65536)];
    for _ in 0..256 {
        let tail = &bytes[pos..];
        let n = tail.iter().position(|&b| b == b'\n')?;
        let line = tail[..n].strip_suffix(b"\r").unwrap_or(&tail[..n]);
        pos += n + 1;
        if line.is_empty() {
            return (from && date && other).then_some((pos, boundary));
        }
        if line.contains(&0) || line.len() > 4096 {
            return None;
        }
        if !line[0].is_ascii_whitespace() {
            let k = line.iter().position(|&b| b == b':')?;
            if k == 0
                || !line[..k]
                    .iter()
                    .all(|v| v.is_ascii_alphanumeric() || *v == b'-')
            {
                return None;
            }
            let value = line[k + 1..].trim_ascii();
            let field = line[..k].to_ascii_lowercase();
            match field.as_slice() {
                b"from" => from = value.contains(&b'@'),
                b"date" => {
                    date = value.contains(&b':')
                        && value.iter().filter(|v| v.is_ascii_digit()).count() >= 6
                }
                b"message-id" | b"to" | b"subject" => other |= !value.is_empty(),
                _ => (),
            }
            content = field == b"content-type";
        }
        if content {
            if let Some(at) = find(&line.to_ascii_lowercase(), b"boundary=") {
                let raw = line[at + 9..].trim_ascii();
                let value = if let Some(v) = raw.strip_prefix(b"\"") {
                    &v[..v.iter().position(|&c| c == b'"')?]
                } else {
                    raw.split(|&b| b == b';').next()?.trim_ascii()
                };
                if !(1..=70).contains(&value.len()) {
                    return None;
                }
                boundary = Some([b"\n--", value, b"--"].concat());
            }
        }
    }
    None
}

fn envelope(bytes: &[u8]) -> Option<usize> {
    let n = memchr::memchr(b'\n', &bytes[..bytes.len().min(1024)])?;
    let line = &bytes[..n];
    if !line.starts_with(b"From ")
        || !line.contains(&b':')
        || line.split(|&b| b == b' ').count() < 6
    {
        return None;
    }
    Some(n + 1)
}

pub(super) fn detect(b: &[u8], mbox: bool, last: bool) -> Option<Hit> {
    let mut pos = 0;
    let end = memchr::memchr(0, b).unwrap_or(b.len());
    let bytes = &b[..end];
    for _ in 0..16384 {
        if mbox {
            pos += envelope(&bytes[pos..])?;
        }
        let (len, boundary) = headers(&bytes[pos..])?;
        pos += len;
        let text = &bytes[pos..];
        if text.is_empty() {
            return None;
        }
        if mbox {
            if let Some(next) = find(text, b"\nFrom ") {
                pos += next + 1;
                continue;
            }
        } else if let Some(delimiter) = boundary {
            let offset = find(text, &delimiter)? + delimiter.len();
            let suffix = &text[offset..];
            let extra = if suffix.starts_with(b"\r\n") {
                2
            } else if suffix.starts_with(b"\n") {
                1
            } else if suffix.is_empty() && (last || end < b.len()) {
                0
            } else {
                return None;
            };
            return hit(
                "eml",
                pos + offset + extra,
                "邮件头与 MIME 多部分结束边界吻合",
            );
        }
        if end == b.len() && !last || !text.ends_with(b"\n") || text.iter().any(|&c| c < 9) {
            return None;
        }
        return partial(
            if mbox { "mbox" } else { "eml" },
            end,
            "邮件头和正文边界可读，缺少独立文件尾标记，请核对邮件与附件",
        );
    }
    None
}

pub(super) fn plausible(bytes: &[u8], mbox: bool) -> Option<()> {
    let start = if mbox { envelope(bytes)? } else { 0 };
    let prefix = &bytes[start..];
    if prefix.contains(&0)
        || find(prefix, b"\n\n").is_some()
        || find(prefix, b"\r\n\r\n").is_some()
        || prefix.len() >= 65536
    {
        headers(prefix)?;
    } else if !prefix.contains(&b'\n') && prefix.len() >= 4096 {
        return None;
    }
    Some(())
}
