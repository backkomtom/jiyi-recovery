//! Subtypes are selected only after validating ZIP central/local entries.
use super::*;

#[derive(Default)]
pub(super) struct Parts {
    office: Option<&'static str>,
    model: bool,
    content_types: bool,
    wheel: Option<Vec<u8>>,
    metadata: Option<Vec<u8>>,
    mind: bool,
    manifest: bool,
    ios: bool,
    iwork: bool,
    tables: bool,
    sheets: bool,
    slides: bool,
}

fn office_type(body: &[u8], method: usize) -> Option<&'static str> {
    const LIMIT: usize = 128 * 1024;
    if body.len() > LIMIT {
        return None;
    }
    let mut buf = Vec::new();
    let data = match method {
        0 => body,
        8 => {
            flate2::read::DeflateDecoder::new(body)
                .take(LIMIT as u64 + 1)
                .read_to_end(&mut buf)
                .ok()?;
            if buf.len() > LIMIT {
                return None;
            }
            &buf
        }
        _ => return None,
    };
    let doc = roxmltree::Document::parse(std::str::from_utf8(data).ok()?).ok()?;
    for node in doc
        .root_element()
        .children()
        .filter(|n| n.has_tag_name("Override"))
    {
        let content = node.attribute("ContentType").unwrap_or("");
        let part = node.attribute("PartName").unwrap_or("");
        match (part, content.strip_prefix("application/vnd.").unwrap_or("")) {
            (
                "/word/document.xml",
                "openxmlformats-officedocument.wordprocessingml.template.main+xml",
            ) => return Some("dotx"),
            ("/word/document.xml", "ms-word.template.macroEnabledTemplate.main+xml") => {
                return Some("dotm")
            }
            (
                "/xl/workbook.xml",
                "openxmlformats-officedocument.spreadsheetml.template.main+xml",
            ) => return Some("xltx"),
            ("/xl/workbook.xml", "ms-excel.template.macroEnabled.main+xml") => return Some("xltm"),
            (
                "/ppt/presentation.xml",
                "openxmlformats-officedocument.presentationml.template.main+xml",
            ) => return Some("potx"),
            ("/ppt/presentation.xml", "ms-powerpoint.template.macroEnabled.main+xml") => {
                return Some("potm")
            }
            (
                "/ppt/presentation.xml",
                "openxmlformats-officedocument.presentationml.slideshow.main+xml",
            ) => return Some("ppsx"),
            ("/ppt/presentation.xml", "ms-powerpoint.slideshow.macroEnabled.main+xml") => {
                return Some("ppsm")
            }
            _ => (),
        }
    }
    None
}

impl Parts {
    pub(super) fn entry(&mut self, name: &[u8], body: &[u8], method: usize) {
        match name {
            b"[Content_Types].xml" if !self.content_types => {
                self.content_types = true;
                self.office = office_type(body, method);
            }
            b"3D/3dmodel.model" => self.model = true,
            b"content.json" => self.mind = true,
            b"manifest.json" => self.manifest = true,
            b"Index/Document.iwa" => self.iwork = true,
            b"Index/CalculationEngine.iwa" => self.tables = true,
            b"Index/DocumentStylesheet.iwa" => self.sheets = true,
            b"Index/Slide.iwa" => self.slides = true,
            _ if name.starts_with(b"Index/Slide-") && name.ends_with(b".iwa") => self.slides = true,
            _ if name.starts_with(b"Payload/")
                && name.ends_with(b".app/Info.plist")
                && name.split(|c| *c == b'/').count() == 3 =>
            {
                self.ios = true
            }
            _ if name.ends_with(b".dist-info/WHEEL") => {
                self.wheel = Some(name[..name.len() - 5].to_vec())
            }
            _ if name.ends_with(b".dist-info/METADATA") => {
                self.metadata = Some(name[..name.len() - 8].to_vec())
            }
            _ => (),
        }
    }
    pub(super) fn resolve(&self, kind: &'static str) -> &'static str {
        match (kind, self.office) {
            ("docx" | "docm", Some(ext @ ("dotx" | "dotm")))
            | ("xlsx" | "xlsm", Some(ext @ ("xltx" | "xltm")))
            | ("pptx" | "pptm", Some(ext @ ("potx" | "potm" | "ppsx" | "ppsm"))) => ext,
            ("zip", _) if self.model && self.content_types => "3mf",
            ("zip", _) if self.ios => "ipa",
            ("zip", _) if self.wheel.is_some() && self.wheel == self.metadata => "whl",
            ("zip", _) if self.mind && self.manifest => "xmind",
            ("zip", _) if self.iwork && self.slides => "key",
            ("zip", _) if self.iwork && self.tables => "numbers",
            ("zip", _) if self.iwork && self.sheets => "pages",
            _ => kind,
        }
    }
}
