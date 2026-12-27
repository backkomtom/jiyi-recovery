//! Subtypes are selected only after validating ZIP central/local entries.
use super::*;

#[derive(Default)]
pub(super) struct Parts {
    main: Option<&'static str>,
    conflict: bool,
    slide: bool,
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
    android: bool,
    classes: bool,
    dex: bool,
    bundle: bool,
    base_manifest: bool,
    toc: bool,
    apk: bool,
    web: bool,
    enterprise: bool,
    vsix: bool,
    nuspec: bool,
    appx: bool,
    block_map: bool,
    mozilla: bool,
    qgis: bool,
    geogebra: bool,
    sketch: bool,
    sketch_pages: bool,
    container: bool,
    score: bool,
    muse: bool,
    project_seen: bool,
    numpy: Option<bool>,
    scratch: Option<&'static str>,
}

pub(super) fn small_entry(body: &[u8], method: usize) -> Option<std::borrow::Cow<'_, [u8]>> {
    const LIMIT: usize = 128 * 1024;
    if body.len() > LIMIT {
        return None;
    }
    match method {
        0 => Some(std::borrow::Cow::Borrowed(body)),
        8 => {
            let mut buf = Vec::new();
            flate2::read::DeflateDecoder::new(body)
                .take(LIMIT as u64 + 1)
                .read_to_end(&mut buf)
                .ok()?;
            if buf.len() > LIMIT {
                return None;
            }
            Some(std::borrow::Cow::Owned(buf))
        }
        _ => None,
    }
}

fn office_type(body: &[u8], method: usize) -> Option<&'static str> {
    let data = small_entry(body, method)?;
    let doc = roxmltree::Document::parse(std::str::from_utf8(&data).ok()?).ok()?;
    if !doc.root_element().has_tag_name("Types") {
        return None;
    }
    let mut main = None;
    let mut slide = None;
    for node in doc
        .root_element()
        .children()
        .filter(|n| n.has_tag_name("Override"))
    {
        let content = node.attribute("ContentType").unwrap_or("");
        let part = node.attribute("PartName").unwrap_or("");
        let ext = match (part, content.strip_prefix("application/vnd.").unwrap_or("")) {
            (
                "/word/document.xml",
                "openxmlformats-officedocument.wordprocessingml.document.main+xml",
            ) => "docx",
            ("/word/document.xml", "ms-word.document.macroEnabled.main+xml") => "docm",
            ("/xl/workbook.xml", "openxmlformats-officedocument.spreadsheetml.sheet.main+xml") => {
                "xlsx"
            }
            ("/xl/workbook.xml", "ms-excel.sheet.macroEnabled.main+xml") => "xlsm",
            (
                "/ppt/presentation.xml",
                "openxmlformats-officedocument.presentationml.presentation.main+xml",
            ) => "pptx",
            ("/ppt/presentation.xml", "ms-powerpoint.presentation.macroEnabled.main+xml") => "pptm",
            (
                "/word/document.xml",
                "openxmlformats-officedocument.wordprocessingml.template.main+xml",
            ) => "dotx",
            ("/word/document.xml", "ms-word.template.macroEnabledTemplate.main+xml") => "dotm",
            (
                "/xl/workbook.xml",
                "openxmlformats-officedocument.spreadsheetml.template.main+xml",
            ) => "xltx",
            ("/xl/workbook.xml", "ms-excel.template.macroEnabled.main+xml") => "xltm",
            (
                "/ppt/presentation.xml",
                "openxmlformats-officedocument.presentationml.template.main+xml",
            ) => "potx",
            ("/ppt/presentation.xml", "ms-powerpoint.template.macroEnabled.main+xml") => "potm",
            (
                "/ppt/presentation.xml",
                "openxmlformats-officedocument.presentationml.slideshow.main+xml",
            ) => "ppsx",
            ("/ppt/presentation.xml", "ms-powerpoint.slideshow.macroEnabled.main+xml") => "ppsm",
            ("/xl/workbook.xml", "ms-excel.addin.macroEnabled.main+xml") => "xlam",
            ("/ppt/presentation.xml", "ms-powerpoint.addin.macroEnabled.main+xml") => "ppam",
            (
                "/ppt/slides/slide1.xml",
                "openxmlformats-officedocument.presentationml.slide+xml",
            ) => {
                slide = Some("sldx");
                continue;
            }
            ("/ppt/slides/slide1.xml", "ms-powerpoint.slide.macroEnabled.12") => {
                slide = Some("sldm");
                continue;
            }
            ("/word/document.xml" | "/xl/workbook.xml" | "/ppt/presentation.xml", _) => {
                return None
            }
            _ => continue,
        };
        if main.replace(ext).is_some() {
            return None;
        }
    }
    main.or(slide)
}

impl Parts {
    pub(super) fn entry(&mut self, name: &[u8], body: &[u8], method: usize) {
        match name {
            b"[Content_Types].xml" if self.content_types => self.conflict = true,
            b"word/document.xml" | b"xl/workbook.xml" | b"ppt/presentation.xml" => {
                let (family, root) = match name {
                    b"word/document.xml" => ("docx", "document"),
                    b"xl/workbook.xml" => ("xlsx", "workbook"),
                    _ => ("pptx", "presentation"),
                };
                if self.main.replace(family).is_some() {
                    self.conflict = true;
                } else if let Some(bytes) = small_entry(body, method) {
                    // Leave large or non-UTF-8 parts for the export assessment.
                    if let Ok(text) = std::str::from_utf8(&bytes) {
                        self.conflict |= !roxmltree::Document::parse(text).is_ok_and(|doc| {
                            let node = doc.root_element();
                            node.has_tag_name(root)
                                && (family != "docx"
                                    || node.children().any(|n| n.has_tag_name("body")))
                        });
                    }
                }
            }
            b"ppt/slides/slide1.xml" => self.slide = true,
            b"[Content_Types].xml" => {
                self.content_types = true;
                self.office = office_type(body, method);
            }
            b"AndroidManifest.xml" => self.android = true,
            b"classes.jar" => self.classes = true,
            b"classes.dex" => self.dex = true,
            b"BundleConfig.pb" => self.bundle = true,
            b"base/manifest/AndroidManifest.xml" => self.base_manifest = true,
            b"toc.pb" => self.toc = true,
            b"WEB-INF/web.xml" => self.web = true,
            b"META-INF/application.xml" => self.enterprise = true,
            b"extension.vsixmanifest" => self.vsix = true,
            b"AppxManifest.xml" => self.appx = true,
            b"AppxBlockMap.xml" => self.block_map = true,
            b"META-INF/mozilla.rsa" | b"META-INF/mozilla.sf" => self.mozilla = true,
            b"geogebra.xml" => self.geogebra = true,
            b"document.json" => self.sketch = true,
            b"META-INF/container.xml" => self.container = true,
            b"project.json" if !self.project_seen => {
                self.project_seen = true;
                if let Some(data) = small_entry(body, method) {
                    if find(&data, br#""targets""#).is_some() && find(&data, br#""meta""#).is_some()
                    {
                        self.scratch = Some("sb3");
                    } else if find(&data, br#""objName""#).is_some()
                        && find(&data, br#""children""#).is_some()
                    {
                        self.scratch = Some("sb2");
                    }
                }
            }
            _ if name.ends_with(b".npy") && self.numpy.is_none() => {
                let mut header = [0; 6];
                self.numpy = Some(match method {
                    0 => body.starts_with(b"\x93NUMPY"),
                    8 => {
                        flate2::read::DeflateDecoder::new(body)
                            .read_exact(&mut header)
                            .is_ok()
                            && &header == b"\x93NUMPY"
                    }
                    _ => false,
                });
            }
            _ if name.ends_with(b".nuspec") && !name.contains(&b'/') => self.nuspec = true,
            _ if name.ends_with(b".apk") => self.apk = true,
            _ if name.ends_with(b".qgs") => self.qgis = true,
            _ if name.starts_with(b"pages/") && name.ends_with(b".json") => {
                self.sketch_pages = true
            }
            _ if name.ends_with(b".mscx") => self.muse = true,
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
            _ if !name.starts_with(b"META-INF/")
                && (name.ends_with(b".musicxml") || name.ends_with(b".xml")) =>
            {
                self.score = true
            }
            _ => (),
        }
    }
    pub(super) fn resolve(&self, kind: &'static str) -> &'static str {
        if let Some(main) = self.main {
            let Some(ext) = self.office else { return "zip" };
            if self.conflict || assessment::family(kind) != main || assessment::family(ext) != main
            {
                return "zip";
            }
            if matches!(kind, "docm" | "xlsm" | "pptm")
                && matches!(
                    ext,
                    "docx" | "xlsx" | "pptx" | "dotx" | "xltx" | "potx" | "ppsx"
                )
            {
                return "zip";
            }
            return ext;
        }
        match (kind, self.office) {
            ("zip", Some(ext @ ("sldx" | "sldm"))) if self.slide && !self.conflict => ext,
            ("zip" | "jar" | "apk", _) if self.android && self.classes && !self.dex => "aar",
            ("zip" | "jar", _) if self.bundle && self.base_manifest => "aab",
            ("zip" | "jar", _) if self.web => "war",
            ("zip" | "jar", _) if self.enterprise => "ear",
            ("zip" | "jar", _) if self.mozilla && self.manifest => "xpi",
            ("zip", _) if self.apk && self.toc => "apks",
            ("zip", _) if self.apk && self.manifest => "xapk",
            ("zip", _) if self.vsix && self.content_types => "vsix",
            ("zip", _) if self.nuspec && self.content_types => "nupkg",
            ("zip", _) if self.appx && self.block_map => "appx",
            ("zip", _) if self.numpy == Some(true) => "npz",
            ("zip", _) if self.qgis => "qgz",
            ("zip", _) if self.geogebra => "ggb",
            ("zip", _) if self.sketch && self.sketch_pages => "sketch",
            ("zip", _) if self.container && self.muse => "mscz",
            ("zip", _) if self.container && self.score => "mxl",
            ("zip", _) if self.model && self.content_types => "3mf",
            ("zip", _) if self.ios => "ipa",
            ("zip", _) if self.wheel.is_some() && self.wheel == self.metadata => "whl",
            ("zip", _) if self.mind && self.manifest => "xmind",
            ("zip", _) if self.iwork && self.slides => "key",
            ("zip", _) if self.iwork && self.tables => "numbers",
            ("zip", _) if self.iwork && self.sheets => "pages",
            ("zip", _) => self.scratch.unwrap_or(kind),
            _ => kind,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut data = Vec::new();
        let mut directory = Vec::new();
        for &(name, text) in entries {
            let mut head = [0u8; 30];
            head[..4].copy_from_slice(b"PK\x03\x04");
            head[4] = 20;
            head[14..18].copy_from_slice(&crc32fast::hash(text.as_bytes()).to_le_bytes());
            head[18..22].copy_from_slice(&(text.len() as u32).to_le_bytes());
            head[22..26].copy_from_slice(&(text.len() as u32).to_le_bytes());
            head[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
            let mut record = [0u8; 46];
            record[..4].copy_from_slice(b"PK\x01\x02");
            record[6..32].copy_from_slice(&head[4..]);
            record[42..].copy_from_slice(&(data.len() as u32).to_le_bytes());
            directory.extend(record);
            directory.extend(name.as_bytes());
            data.extend(head);
            data.extend(name.as_bytes());
            data.extend(text.as_bytes());
        }
        let mut end = [0u8; 22];
        end[..4].copy_from_slice(b"PK\x05\x06");
        end[8] = entries.len() as u8;
        end[10] = end[8];
        end[12..16].copy_from_slice(&(directory.len() as u32).to_le_bytes());
        end[16..20].copy_from_slice(&(data.len() as u32).to_le_bytes());
        data.extend(directory);
        data.extend(end);
        data
    }

    #[test]
    fn office_main_part_must_agree_with_manifest() {
        let manifest = (
            "[Content_Types].xml",
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/document.xml" ContentType="application/vnd.ms-word.document.macroEnabled.main+xml"/></Types>"#,
        );
        let word = (
            "word/document.xml",
            r#"<w:document xmlns:w="urn:w"><w:body/></w:document>"#,
        );
        let excel = ("xl/workbook.xml", "<workbook/>");
        let doc = package(&[word, manifest]);
        assert_eq!(zip(&doc).unwrap().kind, "docm");
        assert_eq!(
            assessment::archive(&doc, "docm", &mut (4 * MIB)).unwrap(),
            "docm"
        );
        for entries in [
            vec![word],
            vec![manifest, excel],
            vec![word, excel, manifest],
            vec![manifest, word, word],
            vec![manifest, (word.0, "<wrong/>")],
        ] {
            let data = package(&entries);
            assert_eq!(zip(&data).unwrap().kind, "zip");
            assert!(assessment::archive(&data, "docx", &mut (4 * MIB)).is_err());
        }
        let fake = package(&[(
            "notes.txt",
            "[Content_Types].xml word/document.xml xl/ ppt/",
        )]);
        assert_eq!(formats::backup_zip_hint(&fake, &[]), "");
        assert_eq!(formats::backup_zip_hint(&doc, &[]), "docm");
        assert_eq!(formats::backup_zip_hint(&doc[..90], &doc[90..]), "docx");
        assert_eq!(
            formats::backup_name("方案.ppsx.bak", "pptx").as_deref(),
            Some("方案.ppsx")
        );
    }
}
