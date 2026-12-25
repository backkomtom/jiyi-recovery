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

fn small_entry(body: &[u8], method: usize) -> Option<std::borrow::Cow<'_, [u8]>> {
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
    let mut slide = None;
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
            ("/xl/workbook.xml", "ms-excel.addin.macroEnabled.main+xml") => return Some("xlam"),
            ("/ppt/presentation.xml", "ms-powerpoint.addin.macroEnabled.main+xml") => {
                return Some("ppam")
            }
            (
                "/ppt/slides/slide1.xml",
                "openxmlformats-officedocument.presentationml.slide+xml",
            ) => slide = Some("sldx"),
            ("/ppt/slides/slide1.xml", "ms-powerpoint.slide.macroEnabled.12") => {
                slide = Some("sldm")
            }
            _ => (),
        }
    }
    slide
}

impl Parts {
    pub(super) fn entry(&mut self, name: &[u8], body: &[u8], method: usize) {
        match name {
            b"[Content_Types].xml" if !self.content_types => {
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
        match (kind, self.office) {
            ("docx" | "docm", Some(ext @ ("dotx" | "dotm")))
            | ("xlsx" | "xlsm", Some(ext @ ("xltx" | "xltm" | "xlam")))
            | ("pptx" | "pptm", Some(ext @ ("potx" | "potm" | "ppsx" | "ppsm" | "ppam"))) => ext,
            ("zip", Some(ext @ ("sldx" | "sldm"))) => ext,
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
