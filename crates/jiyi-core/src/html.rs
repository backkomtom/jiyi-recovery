use std::io::{self, Write};

/// Both offline pages carry their own styles so a copied report stays readable.
pub fn start_document(out: &mut impl Write, title: &str) -> io::Result<()> {
    let title = escaped(title);
    let style = include_str!("report.css");
    write!(
        out,
        r#"<!doctype html>
<html lang="zh-CN"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
<title>辑佚 · {title}</title>
<style>{style}</style></head>
<body><main><header><h1>辑佚 · {title}</h1>"#
    )
}

pub fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => out.push('_'),
            _ => out.push(c),
        }
    }
    out
}
