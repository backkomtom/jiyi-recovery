//! 设计系统：配色、字体、圆角与阴影。
//!
//! 每次启动时使用浅色，深色与其共享同一套语义色。

use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, Visuals,
};
use std::sync::Arc;

use crate::motion::lerp;

/// 全局配色令牌。所有控件只读取这里定义的颜色，便于深浅主题平滑插值。
#[derive(Clone, Copy, PartialEq)]
pub struct Palette {
    pub dark: bool,
    /// 窗口底色
    pub bg: Color32,
    /// 低对比度表面（轨道、提示条、表头）
    pub bg_soft: Color32,
    pub bg_soft2: Color32,
    /// 卡片表面
    pub card: Color32,
    pub card_hover: Color32,
    pub card_active: Color32,
    /// 边框
    pub border: Color32,
    pub border_strong: Color32,
    /// 文本层级
    pub text: Color32,
    pub text_soft: Color32,
    pub text_muted: Color32,
    pub text_faint: Color32,
    /// 品牌色
    pub primary: Color32,
    pub primary_hover: Color32,
    pub primary_pressed: Color32,
    pub primary_soft: Color32,
    pub primary_soft2: Color32,
    pub on_primary: Color32,
    pub selection_mark: Color32,
    pub gradient_a: Color32,
    pub gradient_b: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    /// 语义色
    pub success: Color32,
    pub success_soft: Color32,
    pub warning: Color32,
    pub warning_soft: Color32,
    pub danger: Color32,
    pub danger_soft: Color32,
    pub on_danger_soft: Color32,
    /// 遮罩、阴影、装饰光斑
    pub overlay: Color32,
    pub shadow: Color32,
    pub shadow_soft: Color32,
    pub aurora1: Color32,
    pub aurora2: Color32,
    pub aurora3: Color32,
    pub scrollbar: Color32,
    pub scrollbar_hover: Color32,
    pub selection: Color32,
    pub tooltip_bg: Color32,
    pub tooltip_text: Color32,
}

fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}
fn rgba(hex: u32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied((hex >> 16) as u8, (hex >> 8) as u8, hex as u8, a)
}

impl Palette {
    pub fn light() -> Self {
        Self {
            dark: false,
            bg: rgb(0xEFF3F9),
            bg_soft: rgb(0xF4F7FC),
            bg_soft2: rgb(0xE7EEF8),
            card: rgb(0xFFFFFF),
            card_hover: rgb(0xF6F9FE),
            card_active: rgb(0xEAF2FF),
            border: rgb(0xDCE5F0),
            border_strong: rgb(0xC8D4E4),
            text: rgb(0x11203B),
            text_soft: rgb(0x344966),
            text_muted: rgb(0x526580),
            text_faint: rgb(0x5B6B83),
            primary: rgb(0x225BDD),
            primary_hover: rgb(0x1D4FD0),
            primary_pressed: rgb(0x1944BA),
            primary_soft: rgb(0xEAF2FF),
            primary_soft2: rgb(0xDCEAFF),
            on_primary: rgb(0xFFFFFF),
            selection_mark: rgb(0xFFFFFF),
            gradient_a: rgb(0x3576FE),
            gradient_b: rgb(0x284FE5),
            accent: rgb(0x007D88),
            accent_soft: rgb(0xE4F7F6),
            success: rgb(0x007957),
            success_soft: rgb(0xE6F7F0),
            warning: rgb(0xAD5907),
            warning_soft: rgb(0xFFF4E5),
            danger: rgb(0xCD3249),
            danger_soft: rgb(0xFEECEC),
            on_danger_soft: rgb(0xB3233F),
            overlay: rgba(0x11203B, 120),
            shadow: rgba(0x1D2A4D, 24),
            shadow_soft: rgba(0x1D2A4D, 10),
            aurora1: rgba(0x3576FE, 18),
            aurora2: rgba(0x22C7B8, 16),
            aurora3: rgba(0x859ADB, 12),
            scrollbar: rgba(0x586D8A, 46),
            scrollbar_hover: rgba(0x344966, 96),
            selection: rgba(0x225BDD, 70),
            tooltip_bg: rgb(0x111827),
            tooltip_text: rgb(0xF8FAFC),
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            bg: rgb(0x07090D),
            bg_soft: rgb(0x0E1219),
            bg_soft2: rgb(0x1E2632),
            card: rgb(0x141922),
            card_hover: rgb(0x202C3E),
            card_active: rgb(0x172F4D),
            border: rgb(0x2B3443),
            border_strong: rgb(0x414F63),
            text: rgb(0xF2F7FF),
            text_soft: rgb(0xC3D4E9),
            text_muted: rgb(0xA1B1C6),
            text_faint: rgb(0x8596AD),
            primary: rgb(0x67B6FF),
            primary_hover: rgb(0x508FFF),
            primary_pressed: rgb(0x2355D1),
            primary_soft: rgba(0x4099FF, 25),
            primary_soft2: rgba(0x4099FF, 44),
            on_primary: rgb(0xFFFFFF),
            selection_mark: rgb(0x07090D),
            gradient_a: rgb(0x168AFF),
            gradient_b: rgb(0x424CE8),
            accent: rgb(0x45E0D3),
            accent_soft: rgba(0x45E0D3, 34),
            success: rgb(0x42DDA3),
            success_soft: rgba(0x42DDA3, 34),
            warning: rgb(0xFFBF67),
            warning_soft: rgba(0xFFBF67, 34),
            danger: rgb(0xFF8091),
            danger_soft: rgba(0xFF8091, 36),
            on_danger_soft: rgb(0xFF8091),
            overlay: rgba(0x020617, 168),
            shadow: rgba(0x000000, 90),
            shadow_soft: rgba(0x000000, 46),
            aurora1: rgba(0x4B78F5, 23),
            aurora2: rgba(0x1FB8AC, 12),
            aurora3: rgba(0x4351CF, 24),
            scrollbar: rgba(0xC3D4E9, 46),
            scrollbar_hover: rgba(0xDCE5F7, 92),
            selection: rgba(0x67B6FF, 96),
            tooltip_bg: rgb(0xE8EDF8),
            tooltip_text: rgb(0x101828),
        }
    }

    pub fn lerp(a: &Self, b: &Self, t: f32) -> Self {
        macro_rules! mix {
            ($field:ident) => {
                a.$field.lerp_to_gamma(b.$field, t)
            };
        }
        Self {
            dark: if t >= 0.5 { b.dark } else { a.dark },
            bg: mix!(bg),
            bg_soft: mix!(bg_soft),
            bg_soft2: mix!(bg_soft2),
            card: mix!(card),
            card_hover: mix!(card_hover),
            card_active: mix!(card_active),
            border: mix!(border),
            border_strong: mix!(border_strong),
            text: mix!(text),
            text_soft: mix!(text_soft),
            text_muted: mix!(text_muted),
            text_faint: mix!(text_faint),
            primary: mix!(primary),
            primary_hover: mix!(primary_hover),
            primary_pressed: mix!(primary_pressed),
            primary_soft: mix!(primary_soft),
            primary_soft2: mix!(primary_soft2),
            on_primary: mix!(on_primary),
            // 深浅切换时避免勾选标记与蓝色底在过渡中间变为相近的亮度。
            selection_mark: if t >= 0.5 {
                b.selection_mark
            } else {
                a.selection_mark
            },
            gradient_a: mix!(gradient_a),
            gradient_b: mix!(gradient_b),
            accent: mix!(accent),
            accent_soft: mix!(accent_soft),
            success: mix!(success),
            success_soft: mix!(success_soft),
            warning: mix!(warning),
            warning_soft: mix!(warning_soft),
            danger: mix!(danger),
            danger_soft: mix!(danger_soft),
            on_danger_soft: mix!(on_danger_soft),
            overlay: mix!(overlay),
            shadow: mix!(shadow),
            shadow_soft: mix!(shadow_soft),
            aurora1: mix!(aurora1),
            aurora2: mix!(aurora2),
            aurora3: mix!(aurora3),
            scrollbar: mix!(scrollbar),
            scrollbar_hover: mix!(scrollbar_hover),
            selection: mix!(selection),
            tooltip_bg: mix!(tooltip_bg),
            tooltip_text: mix!(tooltip_text),
        }
    }

    /// 带透明度的颜色（用于淡入淡出）
    pub fn alpha(color: Color32, a: f32) -> Color32 {
        color.gamma_multiply(a.clamp(0.0, 1.0))
    }
}

// ---------------------------------------------------------------------------
// 字体
// ---------------------------------------------------------------------------

pub const F_MEDIUM: &str = "jiyi-medium";
pub const F_SEMI: &str = "jiyi-semibold";

/// 安装内嵌字体：Inter（拉丁与数字）+ Noto Sans SC（中文）+ JetBrains Mono（等宽）。
/// 字体已按 GB2312 与界面用字裁剪，随程序静态分发，不依赖目标系统的字体配置。
pub fn install_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let mut add = |name: &str, bytes: &'static [u8]| {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    };
    add("inter", include_bytes!("../assets/fonts/Inter-Regular.ttf"));
    add(
        "inter-m",
        include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    );
    add(
        "inter-s",
        include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    );
    add(
        "noto",
        include_bytes!("../assets/fonts/NotoSansSC-Regular.ttf"),
    );
    add(
        "noto-s",
        include_bytes!("../assets/fonts/NotoSansSC-SemiBold.ttf"),
    );
    add(
        "mono",
        include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    );

    let regular = || vec!["inter".to_owned(), "noto".to_owned()];
    let medium = || vec!["inter-m".to_owned(), "noto".to_owned()];
    let semi = || vec!["inter-s".to_owned(), "noto-s".to_owned()];
    let mono = || vec!["mono".to_owned(), "noto".to_owned()];

    fonts.families.insert(FontFamily::Proportional, regular());
    fonts
        .families
        .insert(FontFamily::Name(F_MEDIUM.into()), medium());
    fonts
        .families
        .insert(FontFamily::Name(F_SEMI.into()), semi());
    fonts.families.insert(FontFamily::Monospace, mono());
    ctx.set_fonts(fonts);
}

pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn font_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(F_MEDIUM.into()))
}
pub fn font_semi(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(F_SEMI.into()))
}
pub fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// 将当前配色同步到 egui 的内置控件样式（输入框、滚动条、提示框、弹出层），
/// 使系统控件与自绘控件保持同一套视觉语言。
pub fn apply_style(ctx: &Context, p: &Palette) {
    let mut style = (*ctx.style()).clone();
    let mut v = Visuals::light();
    v.dark_mode = p.dark;
    v.text_cursor.blink &= style.animation_time > 0.0;
    v.override_text_color = Some(p.text);
    v.panel_fill = p.bg;
    v.window_fill = p.card;
    v.window_stroke = Stroke::new(1.0_f32, p.border);
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(10);
    v.faint_bg_color = p.bg_soft;
    v.extreme_bg_color = p.bg_soft;
    v.code_bg_color = p.bg_soft;
    v.hyperlink_color = p.primary;
    v.warn_fg_color = p.warning;
    v.error_fg_color = p.danger;
    v.selection.bg_fill = p.selection;
    v.selection.stroke = Stroke::new(1.0_f32, p.primary);
    v.window_shadow = egui::epaint::Shadow {
        offset: [0, 8],
        blur: 28,
        spread: 0,
        color: p.shadow,
    };
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 6],
        blur: 20,
        spread: 0,
        color: p.shadow,
    };
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.card;
    w.noninteractive.weak_bg_fill = p.card;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text);
    w.noninteractive.corner_radius = CornerRadius::same(10);
    for (widget, bg, stroke, fg) in [
        (&mut w.inactive, p.card, p.border, p.text),
        (&mut w.hovered, p.card_hover, p.border_strong, p.text),
        (&mut w.active, p.card_active, p.primary, p.text),
        (&mut w.open, p.card_hover, p.border_strong, p.text),
    ] {
        widget.bg_fill = bg;
        widget.weak_bg_fill = bg;
        widget.bg_stroke = Stroke::new(1.0_f32, stroke);
        widget.fg_stroke = Stroke::new(1.0_f32, fg);
        widget.corner_radius = CornerRadius::same(10);
        widget.expansion = 0.0;
    }
    style.visuals = v;
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.scroll = egui::style::ScrollStyle::floating();
    style.spacing.scroll.bar_width = 6.0;
    style.spacing.scroll.dormant_handle_opacity = 0.52;
    style.spacing.scroll.floating_width = 3.0;
    style.spacing.scroll.floating = true;
    style.spacing.scroll.bar_inner_margin = 2.0;
    style.spacing.scroll.bar_outer_margin = 2.0;
    style.spacing.interact_size.y = 32.0;
    style.spacing.window_margin = egui::Margin::same(0);
    style.spacing.tooltip_width = 320.0;
    style.interaction.tooltip_delay = 0.35;
    ctx.set_style(style);
}

// ---------------------------------------------------------------------------
// 间距与圆角常量
// ---------------------------------------------------------------------------
pub const R_SM: u8 = 8;
pub const R_MD: u8 = 12;
pub const R_LG: u8 = 16;
pub const R_XL: u8 = 20;

pub const GAP_XS: f32 = 4.0;
pub const GAP_SM: f32 = 8.0;
pub const GAP_MD: f32 = 12.0;
pub const GAP_LG: f32 = 16.0;
pub const GAP_XL: f32 = 24.0;

/// 阴影工具：卡片、弹层的柔和投影。
pub fn shadow(offset_y: i8, blur: u8, color: Color32) -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, offset_y],
        blur,
        spread: 0,
        color,
    }
}

/// 任务活动描边与选中状态共用品牌色。
pub fn breath_tint(pal: &Palette) -> Color32 {
    pal.accent
}

pub fn tint_alpha(color: Color32, a: f32) -> Color32 {
    let [r, g, b, _] = color.to_array();
    Color32::from_rgba_unmultiplied(r, g, b, (a.clamp(0.0, 1.0) * 255.0) as u8)
}

/// 主按钮渐变中间色（按 t 取 a→b）。
pub fn gradient_mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

pub fn mix_f32(a: f32, b: f32, t: f32) -> f32 {
    lerp(a, b, t.clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dark_tokens_are_translucent() {
        let p = Palette::lerp(&Palette::light(), &Palette::dark(), 1.0);
        let a = p.primary_soft.to_array();
        println!(
            "primary_soft {:?} primary {:?} card {:?}",
            a,
            p.primary.to_array(),
            p.card.to_array()
        );
        let mix = gradient_mix(p.primary_soft, p.primary_soft2, 0.0);
        println!("mix {:?}", mix.to_array());
        let sh = crate::theme::tint_alpha(p.primary, 0.22);
        println!("tint_alpha {:?}", sh.to_array());
        assert!(
            a[3] < 120,
            "dark primary_soft should be translucent, got {:?}",
            a
        );
    }
}
