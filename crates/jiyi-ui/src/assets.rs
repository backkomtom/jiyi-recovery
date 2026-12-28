//! 静态视觉资源：内嵌图标、品牌标识与预览图纹理。
//!
//! 图标由 `assets/icons/*.svg` 预先栅格化为 128px 白色 PNG，运行时一次性解码并缓存为
//! GPU 纹理，再以着色方式绘制，因此任意尺寸都保持清晰且可以跟随主题变色。

use egui::{Color32, ColorImage, Context, Painter, Pos2, Rect, TextureHandle, TextureOptions, Ui};
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Drive,
    Partition,
    Image,
    Quick,
    Free,
    Layers,
    Shield,
    Book,
    Logs,
    About,
    Search,
    Filter,
    Sliders,
    Refresh,
    Folder,
    FolderOpen,
    File,
    FileText,
    FileImage,
    FileVideo,
    FileAudio,
    FileArchive,
    FileCode,
    FilePdf,
    FileOffice,
    FileGeneric,
    Download,
    Upload,
    Save,
    Trash,
    Play,
    Pause,
    Stop,
    Check,
    CheckCircle,
    X,
    XCircle,
    AlertTriangle,
    AlertCircle,
    Info,
    HeartPulse,
    Grid,
    Stack,
    Compare,
    History,
    Tools,
    Copy,
    External,
    ArrowLeft,
    ArrowRight,
    ChevronDown,
    ChevronUp,
    ChevronRight,
    ChevronLeft,
    Clock,
    Chip,
    Eye,
    Lock,
    Wps,
    Sun,
    Moon,
    Hex,
    Tag,
    User,
    Monitor,
    Dot,
    Plus,
    Minus,
}

macro_rules! icon_table {
    ($($variant:ident => $name:literal),* $(,)?) => {
        impl Icon {
            pub const ALL: &'static [(Icon, &'static str, &'static [u8])] = &[
                $((Icon::$variant, $name, include_bytes!(concat!("../assets/icons/png/", $name, ".png")))),*
            ];
        }
    };
}

icon_table! {
    Drive => "drive",
    Partition => "partition",
    Image => "image",
    Quick => "quick",
    Free => "free",
    Layers => "layers",
    Shield => "shield",
    Book => "book",
    Logs => "logs",
    About => "about",
    Search => "search",
    Filter => "filter",
    Sliders => "sliders",
    Refresh => "refresh",
    Folder => "folder",
    FolderOpen => "folder-open",
    File => "file",
    FileText => "file-text",
    FileImage => "file-image",
    FileVideo => "file-video",
    FileAudio => "file-audio",
    FileArchive => "file-archive",
    FileCode => "file-code",
    FilePdf => "file-pdf",
    FileOffice => "file-office",
    FileGeneric => "file-generic",
    Download => "download",
    Upload => "upload",
    Save => "save",
    Trash => "trash",
    Play => "play",
    Pause => "pause",
    Stop => "stop",
    Check => "check",
    CheckCircle => "check-circle",
    X => "x",
    XCircle => "x-circle",
    AlertTriangle => "alert-triangle",
    AlertCircle => "alert-circle",
    Info => "info",
    HeartPulse => "heart-pulse",
    Grid => "grid",
    Stack => "stack",
    Compare => "compare",
    History => "history",
    Tools => "tools",
    Copy => "copy",
    External => "external",
    ArrowLeft => "arrow-left",
    ArrowRight => "arrow-right",
    ChevronDown => "chevron-down",
    ChevronUp => "chevron-up",
    ChevronRight => "chevron-right",
    ChevronLeft => "chevron-left",
    Clock => "clock",
    Chip => "chip",
    Eye => "eye",
    Lock => "lock",
    Wps => "wps",
    Sun => "sun",
    Moon => "moon",
    Hex => "hex",
    Tag => "tag",
    User => "user",
    Monitor => "monitor",
    Dot => "dot",
    Plus => "plus",
    Minus => "minus",
}

impl Icon {
    /// 文件类型树与深扫格式选择器共用 formats::GROUPS 的分组顺序。
    pub fn for_group(idx: usize, p: &crate::theme::Palette) -> (Self, Color32) {
        match idx {
            1 => (Self::FileText, p.primary),
            2 => (Self::Grid, p.success),
            3 => (Self::Monitor, p.primary),
            4 => (Self::FileImage, p.accent),
            5 => (Self::FileVideo, p.primary),
            6 => (Self::FileAudio, p.warning),
            7 => (Self::FileArchive, p.warning),
            8 => (Self::Layers, p.accent),
            9 => (Self::Stack, p.success),
            10 => (Self::Clock, p.accent),
            11 => (Self::FileCode, p.accent),
            12 => (Self::Clock, p.text_muted),
            _ => (Self::FileGeneric, p.text_muted),
        }
    }

    /// 按扩展名选择文件图标。
    pub fn for_ext(ext: &str) -> Self {
        match ext.to_ascii_lowercase().as_str() {
            "doc" | "docx" | "docm" | "dot" | "dotx" | "dotm" | "wps" | "wpt" | "rtf" | "odt"
            | "ott" | "uof" | "uot" | "fb2" => Icon::FileText,
            "xls" | "xlsx" | "xlsm" | "xlsb" | "xlt" | "xltx" | "xltm" | "et" | "ett" | "ods"
            | "ots" | "uos" | "csv" | "tsv" => Icon::FileOffice,
            "ppt" | "pptx" | "pptm" | "pot" | "potx" | "potm" | "pps" | "ppsx" | "ppsm" | "dps"
            | "dpt" | "odp" | "otp" => Icon::FileOffice,
            "pdf" => Icon::FilePdf,
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "tif" | "tiff" | "webp" | "heic" | "heif"
            | "psd" | "svg" | "svgz" | "ico" | "cur" | "qoi" | "cr3" | "cr2" | "nef" | "arw"
            | "dng" | "kra" | "ora" | "xcf" | "avif" | "jxl" => Icon::FileImage,
            "mp4" | "mov" | "m4v" | "mkv" | "avi" | "wmv" | "flv" | "webm" | "3gp" | "3g2"
            | "mpg" | "mpeg" | "ts" | "mts" | "m2ts" | "vob" | "rmvb" | "rm" | "asf" | "mjpeg"
            | "mjpg" | "h264" | "h265" => Icon::FileVideo,
            "mp3" | "wav" | "flac" | "aac" | "ogg" | "oga" | "opus" | "m4a" | "m4b" | "wma"
            | "aif" | "aiff" | "aifc" | "ape" | "mid" | "midi" | "amr" | "au" => Icon::FileAudio,
            "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "cab" | "deb"
            | "rpm" | "iso" | "jar" | "apk" | "ipa" | "whl" | "msi" | "dmg" | "3mf" | "glb"
            | "blend" | "zw3" | "xmind" => Icon::FileArchive,
            "txt" | "md" | "log" | "eml" => Icon::FileText,
            "ics" | "vcf" => Icon::FileGeneric,
            "ini" | "cfg" | "conf" | "json" | "xml" | "yaml" | "yml" | "toml" | "html" | "htm"
            | "css" | "js" | "py" | "rs" | "c" | "cpp" | "h" | "hpp" | "go" | "java" | "sql"
            | "sh" | "bat" | "kml" | "gpx" | "plist" | "jiyi" => Icon::FileCode,
            "vhd" | "vhdx" | "vdi" | "vmdk" | "img" | "raw" | "dd" | "bin" | "dsk" | "qcow2"
            | "vmem" | "vmsn" | "hds" | "hdi" => Icon::Image,
            _ => Icon::FileGeneric,
        }
    }

    /// 文件图标的着色，用于列表中的快速视觉分类。
    pub fn file_tint(self, p: &crate::theme::Palette) -> Color32 {
        match self {
            Icon::FileText => p.primary,
            Icon::FileOffice => p.success,
            Icon::FilePdf => p.danger,
            Icon::FileImage => p.accent,
            Icon::FileVideo => p.warning,
            Icon::FileAudio => p.primary,
            Icon::FileArchive => p.warning,
            Icon::FileCode => p.accent,
            Icon::Image => p.primary,
            _ => p.text_muted,
        }
    }
}

pub struct Assets {
    icons: HashMap<Icon, TextureHandle>,
    logo: TextureHandle,
    dark_platters: OnceLock<TextureHandle>,
    light_platters: OnceLock<TextureHandle>,
}

impl Assets {
    pub fn load(ctx: &Context) -> Self {
        let mut icons = HashMap::new();
        for &(icon, name, png) in Icon::ALL {
            if let Ok(img) = image::load_from_memory(png) {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let pixels: Vec<Color32> = rgba
                    .pixels()
                    .map(|p| Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3]))
                    .collect();
                let handle = ctx.load_texture(
                    format!("icon-{name}"),
                    ColorImage { size, pixels },
                    TextureOptions::LINEAR,
                );
                icons.insert(icon, handle);
            }
        }
        let logo = load_png_texture(
            ctx,
            "brand-logo",
            include_bytes!("../assets/brand/logo.png"),
        );
        Self {
            icons,
            logo,
            dark_platters: OnceLock::new(),
            light_platters: OnceLock::new(),
        }
    }

    /// 仅解码实际使用的主题，切换时复用已上传的纹理。
    pub(crate) fn platters(&self, ctx: &Context, dark: bool) -> &TextureHandle {
        if dark {
            self.dark_platters.get_or_init(|| {
                load_png_texture(
                    ctx,
                    "platters-dark",
                    include_bytes!("../assets/brand/platters.png"),
                )
            })
        } else {
            self.light_platters.get_or_init(|| {
                load_png_texture(
                    ctx,
                    "platters-light",
                    include_bytes!("../assets/brand/platters-light.png"),
                )
            })
        }
    }

    pub fn logo(&self) -> &TextureHandle {
        &self.logo
    }

    pub fn texture(&self, icon: Icon) -> Option<&TextureHandle> {
        self.icons.get(&icon)
    }

    /// 在 `center` 处绘制边长为 `size` 的图标。
    pub fn paint(&self, painter: &Painter, icon: Icon, center: Pos2, size: f32, tint: Color32) {
        if let Some(tex) = self.icons.get(&icon) {
            let rect = Rect::from_center_size(center, egui::vec2(size, size));
            painter.image(
                tex.id(),
                rect,
                Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
                tint,
            );
        }
    }

    /// 在布局中占位绘制图标（不响应交互）。
    pub fn show(&self, ui: &mut Ui, icon: Icon, size: f32, tint: Color32) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
        self.paint(ui.painter(), icon, rect.center(), size, tint);
        resp
    }
}

pub fn load_png_texture(ctx: &Context, name: &str, png: &[u8]) -> TextureHandle {
    let img = image::load_from_memory(png)
        .map(|i| i.to_rgba8())
        .unwrap_or_else(|_| image::RgbaImage::new(1, 1));
    upload_rgba(ctx, name, &img)
}

pub fn upload_rgba(ctx: &Context, name: &str, img: &image::RgbaImage) -> TextureHandle {
    // 限制单边尺寸，避免超大图片占用显存。
    const MAX: u32 = 1024;
    let img = if img.width() > MAX || img.height() > MAX {
        let scale = MAX as f32 / img.width().max(img.height()) as f32;
        let w = ((img.width() as f32 * scale) as u32).max(1);
        let h = ((img.height() as f32 * scale) as u32).max(1);
        image::imageops::resize(img, w, h, image::imageops::FilterType::Triangle)
    } else {
        img.clone()
    };
    let size = [img.width() as usize, img.height() as usize];
    let pixels: Vec<Color32> = img
        .pixels()
        .map(|p| Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3]))
        .collect();
    ctx.load_texture(name, ColorImage { size, pixels }, TextureOptions::LINEAR)
}

/// 应用窗口图标（用于任务栏与 Alt-Tab）。
pub fn window_icon() -> egui::IconData {
    let img = image::load_from_memory(include_bytes!("../assets/brand/appicon.png"))
        .map(|i| i.to_rgba8())
        .unwrap_or_else(|_| image::RgbaImage::new(1, 1));
    let small = image::imageops::resize(&img, 128, 128, image::imageops::FilterType::Triangle);
    egui::IconData {
        rgba: small.into_raw(),
        width: 128,
        height: 128,
    }
}
