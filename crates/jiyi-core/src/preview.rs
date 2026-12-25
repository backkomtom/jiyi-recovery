//! Bounded text preview of XML members. Never extract or open archive paths.
use super::*;
use flate2::read::DeflateDecoder;
use roxmltree::{Document, Node, ParsingOptions};

fn numbered<'a>(name: &'a str, prefix: &str) -> Option<&'a str> {
    let suffix = name.strip_prefix(prefix)?.strip_suffix(".xml")?;
    (!suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())).then_some(suffix)
}
fn caption(name: &str) -> Option<String> {
    if let Some(index) = numbered(name, "xl/worksheets/sheet") {
        return Some(format!("工作表 {index}\n"));
    }
    if let Some(index) = numbered(name, "ppt/slides/slide") {
        return Some(format!("幻灯片 {index}\n"));
    }
    if matches!(
        name,
        "word/document.xml" | "xl/sharedStrings.xml" | "content.xml" | "OFD.xml"
    ) || (name.starts_with("Doc_")
        && name.contains("/Pages/Page_")
        && name.ends_with("/Content.xml"))
    {
        return Some(String::new());
    }
    None
}
fn plain(root: Node<'_, '_>) -> String {
    root.descendants()
        .filter(Node::is_text)
        .filter_map(|n| n.text())
        .collect()
}
fn xml(data: &[u8], shared: &mut Vec<String>) -> String {
    let text = String::from_utf8_lossy(data);
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: 50000,
    };
    let Ok(doc) = Document::parse_with_options(&text, options) else {
        // Large members may end mid-element. Show only literal text between
        // tags and never resolve references or fetch a DTD.
        return text
            .split('<')
            .filter_map(|piece| piece.split_once('>'))
            .map(|(_, s)| s)
            .collect();
    };
    let root = doc.root_element();
    let mut lines = Vec::new();
    match root.tag_name().name() {
        "sst" => {
            for entry in root.children().filter(Node::is_element).take(32768) {
                shared.push(plain(entry).trim().chars().take(2048).collect());
            }
            return String::new();
        }
        "worksheet" => {
            for cell in root
                .descendants()
                .filter(|node| node.has_tag_name("c"))
                .take(1024)
            {
                let mut value: String = cell
                    .descendants()
                    .filter(|n| matches!(n.tag_name().name(), "v" | "t"))
                    .filter_map(|n| n.text())
                    .flat_map(str::chars)
                    .take(2048)
                    .collect();
                if cell.attribute("t") == Some("s") {
                    if let Ok(index) = value.parse::<usize>() {
                        value = shared
                            .get(index)
                            .cloned()
                            .unwrap_or_else(|| "共享文本未读取".into());
                    }
                }
                if !value.is_empty() {
                    lines.push(format!(
                        "{}    {value}",
                        cell.attribute("r").unwrap_or_default()
                    ));
                }
            }
        }
        "document" | "sld" => {
            let mut current = String::new();
            for node in root.descendants().filter(Node::is_element) {
                match node.tag_name().name() {
                    "p" if !current.is_empty() => lines.push(std::mem::take(&mut current)),
                    "t" => current.push_str(node.text().unwrap_or_default()),
                    _ => (),
                }
            }
            if !current.is_empty() {
                lines.push(current);
            }
        }
        _ => (),
    }
    if lines.is_empty() {
        plain(root)
    } else {
        lines.join("\n")
    }
}

pub fn preview(data: &[u8]) -> Option<String> {
    let end = memchr::memmem::rfind(data, b"PK\x05\x06")?;
    let count = u16le(data, end + 10);
    if count > 2048 || le(data, end + 12) > 2 * MIB || carve::zip(data).is_none() {
        return None;
    }
    let mut members = Vec::new();
    let mut names = Vec::new();
    let mut pos = le(data, end + 16);
    for _ in 0..count {
        let local = le(data, pos + 42);
        let base = local + 30 + u16le(data, local + 26) + u16le(data, local + 28);
        let next = pos + 46 + u16le(data, pos + 28);
        let name = String::from_utf8_lossy(data.get(pos + 46..next)?);
        if let Some(title) = caption(&name) {
            if u16le(data, pos + 8) & 1 != 0 {
                return None;
            }
            let body = data.get(base..base + le(data, pos + 20))?;
            members.push((
                name != "xl/sharedStrings.xml",
                title,
                body,
                u16le(data, pos + 10),
            ));
        }
        if names.len() < 60 {
            names.push(name);
        }
        pos = next + u16le(data, pos + 30) + u16le(data, pos + 32);
    }
    members.sort_by_key(|m| m.0);
    let mut shared = Vec::new();
    let mut text = String::new();
    for (_, title, body, method) in members.into_iter().take(64) {
        let mut buf = Vec::new();
        let source: &mut dyn Read = match method {
            0 => &mut &body[..],
            8 => &mut DeflateDecoder::new(body),
            _ => return None,
        };
        source.take(262144).read_to_end(&mut buf).ok()?;
        let part = xml(&buf, &mut shared);
        if !part.trim().is_empty() {
            text.push_str(&title);
            text.push_str(part.trim());
            text.push('\n');
        }
        if text.len() >= 65536 * 4 {
            break;
        }
    }
    if text.is_empty() {
        text = if shared.is_empty() {
            names.join("\n")
        } else {
            shared[..shared.len().min(1000)].join("\n")
        };
    }
    Some(text.chars().take(65536).collect())
}
#[cfg(unix)]
pub fn run() -> Result<()> {
    let mut bytes = Vec::new();
    io::stdin()
        .lock()
        .take((16 * MIB + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 16 * MIB {
        return Err("文档超过预览上限".into());
    }
    let text = preview(&bytes).ok_or("压缩包目录不完整、超限或正文不可读")?;
    println!("{}", json!(text));
    Ok(())
}
