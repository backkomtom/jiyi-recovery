use super::*;

fn number(data: &[u8]) -> Option<(usize, &[u8])> {
    let digits = data.iter().take_while(|b| b.is_ascii_digit()).count();
    let n = std::str::from_utf8(&data[..digits]).ok()?.parse().ok()?;
    Some((n, &data[digits..]))
}

pub(super) fn rtf_header(data: &[u8]) -> bool {
    data.starts_with(br"{\rtf1") && data.get(6).is_some_and(|b| !b.is_ascii_digit())
}

pub(super) fn rtf(data: &[u8]) -> Option<Hit> {
    let mut depth = 1;
    let mut pos = 6;
    while pos < data.len() {
        let byte = data[pos];
        pos += 1;
        match byte {
            b'\\' if data[pos..].starts_with(b"bin") && data.get(pos + 3)?.is_ascii_digit() => {
                let (length, rest) = number(&data[pos + 3..])?;
                let rest = rest.strip_prefix(b" ").unwrap_or(rest);
                pos = (data.len() - rest.len()).checked_add(length)?;
            }
            b'\\' => pos += 1,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return hit("rtf", pos, "RTF 版本、二进制段长度与分组闭合");
                }
            }
            _ => (),
        }
    }
    None
}

pub(super) fn pdf_header(data: &[u8]) -> bool {
    if !data.starts_with(b"%PDF-")
        || !matches!(
            data.get(5..9),
            Some([b'1', b'.', b'0'..=b'7', b'\r' | b'\n'] | [b'2', b'.', b'0', b'\r' | b'\n'])
        )
    {
        return false;
    }
    let first = skip_comments(&data[8..]);
    first.len() < 32 || object(first).is_some()
}

fn object(data: &[u8]) -> Option<&[u8]> {
    let (id, tail) = number(data)?;
    let (generation, tail) = number(tail.trim_ascii_start())?;
    if id == 0 || generation > 65535 || !tail.first()?.is_ascii_whitespace() {
        return None;
    }
    let body = tail.trim_ascii_start().strip_prefix(b"obj")?;
    body.first()
        .filter(|c| c.is_ascii_whitespace() || b"<[/+(%-".contains(c))?;
    Some(body.trim_ascii_start())
}

fn skip_comments(mut data: &[u8]) -> &[u8] {
    loop {
        data = data.trim_ascii_start();
        if !data.starts_with(b"%") || data.starts_with(b"%PDF-") {
            return data;
        }
        let Some(end) = memchr::memchr2(b'\r', b'\n', data) else {
            return &[];
        };
        data = &data[end..];
    }
}

// Bound the dictionary probe even for large xref tables and binary streams.
fn xref(section: &[u8]) -> Option<&[u8]> {
    let dict = if let Some(table) = section.strip_prefix(b"xref") {
        if !table.first()?.is_ascii_whitespace() {
            return None;
        }
        let (_, rest) = number(table.trim_ascii_start())?;
        let (count, rest) = number(rest.trim_ascii_start())?;
        let (_, rest) = number(rest.trim_ascii_start())?;
        let (_, rest) = number(rest.trim_ascii_start())?;
        if count == 0 || !matches!(rest.trim_ascii_start().first(), Some(b'f' | b'n')) {
            return None;
        }
        let tail = &table[table.len().saturating_sub(16384)..];
        tail[memchr::memmem::rfind(tail, b"trailer")? + 7..].trim_ascii()
    } else {
        let head = &section[..section.len().min(16384)];
        let body = object(head)?;
        let dict = body[..find(body, b"stream")?].trim_ascii();
        let kind = dict[find(dict, b"/Type")? + 5..].trim_ascii_start();
        if !kind.starts_with(b"/XRef") || !section.trim_ascii_end().ends_with(b"endobj") {
            return None;
        }
        dict
    };
    if !dict.starts_with(b"<<") || !dict.ends_with(b">>") {
        return None;
    }
    let (size, _) = number(dict[find(dict, b"/Size")? + 5..].trim_ascii_start())?;
    (size > 0).then_some(dict)
}

fn revision(data: &[u8], start: usize, eof: usize, previous: Option<usize>) -> Option<usize> {
    let near = &data[start.max(eof.saturating_sub(256))..eof];
    let marker = memchr::memmem::rfind(near, b"startxref")?;
    let (offset, rest) = number(near[marker + 9..].trim_ascii_start())?;
    if !rest.trim_ascii().is_empty() || offset < start {
        return None;
    }
    let dict = xref(data.get(offset..eof - near.len() + marker)?)?;
    if let Some(expected) = previous {
        let (prev, _) = number(dict[find(dict, b"/Prev")? + 5..].trim_ascii_start())?;
        if prev != expected {
            return None;
        }
    }
    Some(offset)
}

pub(super) fn pdf(data: &[u8], last: bool) -> Option<Hit> {
    let first = skip_comments(data.get(8..)?);
    object(first)?;
    let mut start = 0;
    let mut previous = None;
    let mut end = None;
    let mut weak = None;
    let mut neighbor = false;
    let mut cursor = 8;
    let mut has_object = false;
    let mut pending = false;
    let mut broken_chain = false;
    for eof in memchr::memmem::find_iter(&data[8..], b"%%EOF").take(4096) {
        let eof = eof + 8;
        let segment = &data[cursor..eof];
        if find(segment, b"%PDF-").is_some() {
            neighbor = true;
            break;
        }
        has_object |= find(segment, b"endobj").is_some();
        cursor = eof + 5;
        if !has_object || !matches!(data.get(eof - 1), Some(b'\n' | b'\r')) {
            continue;
        }
        let mut n = cursor;
        if data.get(n) == Some(&b'\r') {
            n += 1;
        }
        if data.get(n) == Some(&b'\n') {
            n += 1;
        }
        pending = false;
        let Some(offset) = revision(data, start, eof, previous) else {
            if previous.is_some() {
                broken_chain = true;
                break;
            }
            // A line in a content stream is not a reliable end marker.
            weak = Some(n);
            continue;
        };
        previous = Some(offset);
        end = Some(n);
        start = n;
        let next = skip_comments(&data[n..]);
        if !last && next.len() < 16 {
            return None;
        }
        pending = object(next).is_some() || next.starts_with(b"xref");
        if !pending {
            break;
        }
    }
    if let Some(n) = end {
        if !last && pending {
            return None;
        }
        if !pending && !broken_chain {
            return hit("pdf", n, "PDF 对象、交叉引用入口和修订边界吻合");
        }
        let mut candidate = hit(
            "pdf",
            n,
            "PDF 后续修订不完整或引用不符，仅保留已确认的早期版本",
        )?;
        candidate.grade = "C";
        return Some(candidate);
    }
    let n = weak?;
    if !last && !neighbor && !data[n..].starts_with(&[0]) && !data[n..].starts_with(b"%PDF-") {
        return None;
    }
    let mut candidate = hit("pdf", n, "PDF 有对象和结束标记，交叉引用缺失或异常，请复核")?;
    candidate.grade = "C";
    Some(candidate)
}

pub(crate) fn pdf_status(data: &[u8]) -> (&'static str, &'static str) {
    if pdf_header(data)
        && pdf(data, true).is_some_and(|h| h.grade == "B" && data[h.n..].trim_ascii().is_empty())
    {
        ("limited", "PDF 交叉引用入口与边界吻合，页面内容待核对")
    } else {
        ("review", "PDF 文件头、交叉引用或结束位置异常，请复核")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xref_stream_and_invalid_offset_have_different_confidence() {
        let body = "%PDF-2.0\r\n1 0 obj\n<</Type/Catalog>>\nendobj\n";
        let make = |offset| {
            format!("{body}2 0 obj\n<</Type/XRef /Size 3 /W [1 1 1] /Length 9>>\nstream\n123456789\nendstream\nendobj\nstartxref\n{offset}\n%%EOF\r\n")
        };
        let good = make(body.len());
        let bad = make(1);
        assert_eq!(pdf(good.as_bytes(), true).unwrap().grade, "B");
        assert_eq!(pdf_status(good.as_bytes()).0, "limited");
        assert_eq!(pdf(bad.as_bytes(), true).unwrap().grade, "C");
        assert_eq!(pdf_status(bad.as_bytes()).0, "review");
        assert!(pdf(b"%PDF-1.7\nhello\nstartxref\n0\n%%EOF", true).is_none());
    }

    #[test]
    fn rtf_respects_escaped_braces_binary_and_truncation() {
        let doc = br"{\rtf1\ansi {a\}b}\bin4 }{{} text}";
        assert_eq!(rtf(doc).unwrap().n, doc.len());
        assert!(rtf(br"{\rtf1\bin1024 }").is_none());
        assert!(!rtf_header(br"{\rtf123 hello}"));
    }
}
