//! 自绘控件库：按钮、输入框、下拉选择、分段标签、勾选、进度环等。
//!
//! 所有控件共享同一套交互反馈：悬停亮度平滑过渡、按下轻微缩放、焦点描边与
//! 统一的圆角/间距；颜色全部来自 [`Palette`]，随深浅主题实时插值。

use egui::epaint::Shadow;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Id, Layout, Margin, Pos2, Rect, Response,
    RichText, ScrollArea, Sense, Shape, Stroke, StrokeKind, TextEdit, Ui, Vec2,
};

use crate::assets::{Assets, Icon};
use crate::motion::*;
use crate::theme::{self, *};

/// 绘制上下文：配色、图标资源与当前动画时间。
#[derive(Clone, Copy)]
pub struct Cx<'a> {
    pub pal: &'a Palette,
    pub assets: &'a Assets,
    pub time: f64,
}

impl<'a> Cx<'a> {
    pub fn new(pal: &'a Palette, assets: &'a Assets, time: f64) -> Self {
        Self { pal, assets, time }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Medium,
    Semi,
}

pub fn font_of(weight: Weight, size: f32) -> egui::FontId {
    match weight {
        Weight::Regular => font(size),
        Weight::Medium => font_medium(size),
        Weight::Semi => font_semi(size),
    }
}

/// 在已经分配的空间内创建子 UI，且**不改变父 UI 的布局游标**。
///
/// egui 的 `scope_builder`/`put`/`with_layout` 会把父游标推进到子内容末尾，
/// 若用在已 `allocate_exact_size` 的行/卡片内部，会反向拉回游标造成行重叠或交互区域错位。
/// 本函数直接使用 `new_child`，只负责绘制与交互，不影响外层布局。
pub fn overlay_ui<R>(
    ui: &mut Ui,
    rect: Rect,
    layout: egui::Layout,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    add(&mut child)
}

/// 单行文本（不换行）。返回布局后的 `Response`。
pub fn text(
    ui: &mut Ui,
    s: impl Into<String>,
    size: f32,
    weight: Weight,
    color: Color32,
) -> Response {
    let rich = RichText::new(s.into())
        .font(font_of(weight, size))
        .color(color);
    ui.add(egui::Label::new(rich).truncate().selectable(false))
}

/// 可被截断的单行文本；调用前应在有限宽度的容器内。
pub fn trunc(
    ui: &mut Ui,
    s: impl Into<String>,
    size: f32,
    weight: Weight,
    color: Color32,
) -> Response {
    let rich = RichText::new(s.into())
        .font(font_of(weight, size))
        .color(color);
    ui.add(egui::Label::new(rich).truncate().selectable(false))
}

/// 可选中复制的文本块（预览、十六进制、日志、协议）。
pub fn selectable(
    ui: &mut Ui,
    s: impl Into<String>,
    size: f32,
    weight: Weight,
    color: Color32,
    mono: bool,
    wrap: bool,
) -> Response {
    let font = if mono {
        font_mono(size)
    } else {
        font_of(weight, size)
    };
    let rich = RichText::new(s.into()).font(font).color(color);
    let label = egui::Label::new(rich).selectable(true);
    ui.add(if wrap { label.wrap() } else { label.extend() })
}

// ---------------------------------------------------------------------------
// 表面与装饰
// ---------------------------------------------------------------------------

/// 标准卡片框架：白底、细边框、大圆角与柔和投影。
pub fn card_frame(pal: &Palette) -> egui::Frame {
    egui::Frame::NONE
        .fill(pal.card)
        .stroke(Stroke::new(1.0_f32, pal.border))
        .corner_radius(CornerRadius::same(R_LG))
        .inner_margin(Margin::same(18))
        .shadow(theme::shadow(8, 26, pal.shadow_soft))
}

/// 低一级的内嵌表面（统计块、提示条）。
pub fn soft_frame(pal: &Palette) -> egui::Frame {
    egui::Frame::NONE
        .fill(pal.bg_soft)
        .stroke(Stroke::new(1.0_f32, pal.border.gamma_multiply(0.6)))
        .corner_radius(CornerRadius::same(R_MD))
        .inner_margin(Margin::same(12))
}

/// 在给定矩形上绘制卡片底色、边框与投影。
pub fn paint_card(painter: &egui::Painter, rect: Rect, pal: &Palette, fill: Color32, radius: u8) {
    painter.add(theme::shadow(8, 26, pal.shadow_soft).as_shape(rect, CornerRadius::same(radius)));
    painter.rect_filled(rect, CornerRadius::same(radius), fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(radius),
        Stroke::new(1.0_f32, pal.border),
        StrokeKind::Inside,
    );
}

/// 细分割线。
pub fn divider(ui: &mut Ui, pal: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, 0.0, pal.border.gamma_multiply(0.85));
}

/// 横向布局并自动使用全部可用宽度。
pub fn row<R>(ui: &mut Ui, gap: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        add(ui)
    })
    .inner
}

/// 纵向布局（默认方向），显式间距。
pub fn col<R>(ui: &mut Ui, gap: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = gap;
        add(ui)
    })
    .inner
}

/// 图标徽标：带浅色底的圆角方块图标容器。
pub fn icon_badge(
    ui: &mut Ui,
    cx: &Cx,
    icon: Icon,
    size: f32,
    tint: Color32,
    bg: Color32,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let r = (size * 0.3).min(12.0) as u8;
    ui.painter().rect_filled(rect, CornerRadius::same(r), bg);
    cx.assets
        .paint(ui.painter(), icon, rect.center(), size * 0.55, tint);
    resp
}

/// 直接以固定尺寸绘制图标并占位。
pub fn icon(ui: &mut Ui, cx: &Cx, icon: Icon, size: f32, tint: Color32) -> Response {
    cx.assets.show(ui, icon, size, tint)
}

/// 标签胶囊。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChipKind {
    Neutral,
    Primary,
    Success,
    Warning,
    Danger,
    Accent,
}

pub fn chip(ui: &mut Ui, pal: &Palette, label: &str, kind: ChipKind) -> Response {
    let (bg, fg) = match kind {
        ChipKind::Neutral => (pal.bg_soft2, pal.text_soft),
        ChipKind::Primary => (pal.primary_soft, pal.primary),
        ChipKind::Success => (pal.success_soft, pal.success),
        ChipKind::Warning => (pal.warning_soft, pal.warning),
        ChipKind::Danger => (pal.danger_soft, pal.danger),
        ChipKind::Accent => (pal.accent_soft, pal.accent),
    };
    let font = font_medium(11.5);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let size = Vec2::new(galley.size().x + 14.0, 21.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(7), bg);
    ui.painter()
        .galley(pos2_center(rect.center(), galley.size()), galley, fg);
    resp
}

fn pos2_center(center: Pos2, size: Vec2) -> Pos2 {
    Pos2::new(center.x - size.x * 0.5, center.y - size.y * 0.5)
}

/// 圆形状态点。
pub fn dot(ui: &mut Ui, color: Color32, size: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    ui.painter().circle_filled(rect.center(), size * 0.5, color);
    resp
}

// ---------------------------------------------------------------------------
// 按钮
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BtnKind {
    Primary,
    Secondary,
    Soft,
    Ghost,
    Danger,
    Link,
}

pub struct Btn<'a> {
    label: &'a str,
    kind: BtnKind,
    icon: Option<Icon>,
    trailing: Option<Icon>,
    enabled: bool,
    height: f32,
    size: f32,
    pad_h: f32,
    min_width: f32,
    grow: bool,
    tooltip: Option<String>,
    loading: bool,
}

impl<'a> Btn<'a> {
    pub fn new(label: &'a str, kind: BtnKind) -> Self {
        Self {
            label,
            kind,
            icon: None,
            trailing: None,
            enabled: true,
            height: 36.0,
            size: 13.5,
            pad_h: 14.0,
            min_width: 0.0,
            grow: false,
            tooltip: None,
            loading: false,
        }
    }
    pub fn primary(label: &'a str) -> Self {
        Self::new(label, BtnKind::Primary)
    }
    pub fn secondary(label: &'a str) -> Self {
        Self::new(label, BtnKind::Secondary)
    }
    pub fn soft(label: &'a str) -> Self {
        Self::new(label, BtnKind::Soft)
    }
    pub fn ghost(label: &'a str) -> Self {
        Self::new(label, BtnKind::Ghost)
    }
    pub fn danger(label: &'a str) -> Self {
        Self::new(label, BtnKind::Danger)
    }
    pub fn link(label: &'a str) -> Self {
        Self::new(label, BtnKind::Link)
            .height(28.0)
            .size(13.0)
            .pad(8.0)
    }
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
    pub fn trailing(mut self, icon: Icon) -> Self {
        self.trailing = Some(icon);
        self
    }
    pub fn enabled(mut self, v: bool) -> Self {
        self.enabled = v;
        self
    }
    pub fn loading(mut self, v: bool) -> Self {
        self.loading = v;
        self
    }
    pub fn height(mut self, h: f32) -> Self {
        self.height = h;
        self
    }
    pub fn size(mut self, s: f32) -> Self {
        self.size = s;
        self
    }
    pub fn pad(mut self, p: f32) -> Self {
        self.pad_h = p;
        self
    }
    pub fn min_width(mut self, w: f32) -> Self {
        self.min_width = w;
        self
    }
    pub fn grow(mut self) -> Self {
        self.grow = true;
        self
    }
    pub fn tip(mut self, tip: impl Into<String>) -> Self {
        self.tooltip = Some(tip.into());
        self
    }

    pub fn show(self, ui: &mut Ui, cx: &Cx) -> Response {
        let pal = cx.pal;
        let icon_size = if self.kind == BtnKind::Link {
            14.0
        } else {
            16.0
        };
        let gap = 6.0;
        let fg = if !self.enabled {
            pal.text_faint
        } else {
            match self.kind {
                BtnKind::Primary => pal.on_primary,
                BtnKind::Secondary => pal.text,
                BtnKind::Soft | BtnKind::Link => pal.primary,
                BtnKind::Ghost => pal.text_soft,
                BtnKind::Danger => pal.on_danger_soft,
            }
        };
        let galley = ui
            .painter()
            .layout_no_wrap(self.label.to_owned(), font_medium(self.size), fg);
        let icon_w = if self.icon.is_some() || self.loading {
            icon_size
        } else {
            0.0
        };
        let trail_w = if self.trailing.is_some() {
            icon_size
        } else {
            0.0
        };
        let content_w = icon_w
            + if icon_w > 0.0 && galley.size().x > 0.0 {
                gap
            } else {
                0.0
            }
            + galley.size().x
            + if trail_w > 0.0 && galley.size().x > 0.0 {
                gap
            } else {
                0.0
            }
            + trail_w;
        let width = if self.grow {
            ui.available_width()
        } else {
            (content_w + self.pad_h * 2.0).max(self.min_width)
        };
        let height = self.height;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
        let hovered = self.enabled && resp.hovered() && self.kind != BtnKind::Link;
        let anim_id = resp.id.with("anim");
        let hover = animate_bool(ui.ctx(), anim_id.with("h"), hovered, 0.14, ease_out_cubic);
        let down_target = self.enabled && resp.is_pointer_button_down_on();
        let down = animate_bool(
            ui.ctx(),
            anim_id.with("d"),
            down_target,
            0.09,
            ease_out_cubic,
        );

        // 按下时轻微内缩，营造按下反馈。
        let scale = 1.0 - 0.022 * down;
        let draw_rect = Rect::from_center_size(rect.center(), rect.size() * scale);
        let radius = if self.kind == BtnKind::Link {
            CornerRadius::same(R_SM)
        } else {
            CornerRadius::same((height * 0.3).min(12.0) as u8)
        };
        let painter = ui.painter().clone();

        let active = self.enabled && resp.has_focus();

        match self.kind {
            BtnKind::Primary => {
                if self.enabled {
                    let base = gradient_mix(pal.gradient_a, pal.gradient_b, 0.52);
                    let fill = if down > 0.01 {
                        gradient_mix(base, pal.primary_pressed, down)
                    } else {
                        gradient_mix(base, pal.primary_hover, hover)
                    };
                    let sh = 0.55 + 0.45 * hover;
                    painter.add(
                        Shadow {
                            offset: [0, 5 + (hover * 2.0) as i8],
                            blur: 16,
                            spread: 0,
                            color: theme::tint_alpha(pal.gradient_b, 0.20 * sh),
                        }
                        .as_shape(draw_rect, radius),
                    );
                    painter.rect_filled(draw_rect, radius, fill);
                    // 顶部高光
                    let hi = Rect::from_min_max(
                        Pos2::new(draw_rect.left() + radius.nw as f32, draw_rect.top() + 1.0),
                        Pos2::new(draw_rect.right() - radius.nw as f32, draw_rect.top() + 1.6),
                    );
                    painter.rect_filled(
                        hi,
                        1.0,
                        Color32::from_white_alpha((26.0 * (0.5 + hover * 0.5)) as u8),
                    );
                } else {
                    painter.rect_filled(draw_rect, radius, pal.bg_soft2);
                }
            }
            BtnKind::Secondary => {
                let fill = gradient_mix(
                    if self.enabled { pal.card } else { pal.bg_soft },
                    pal.card_hover,
                    hover,
                );
                let border = gradient_mix(pal.border_strong, pal.primary, hover * 0.55);
                if self.enabled {
                    painter.add(
                        Shadow {
                            offset: [0, 2],
                            blur: 6,
                            spread: 0,
                            color: pal.shadow_soft,
                        }
                        .as_shape(draw_rect, radius),
                    );
                }
                painter.rect_filled(draw_rect, radius, fill);
                painter.rect_stroke(
                    draw_rect,
                    radius,
                    Stroke::new(1.0_f32, if self.enabled { border } else { pal.border }),
                    StrokeKind::Inside,
                );
            }
            BtnKind::Soft => {
                let fill = if self.enabled {
                    gradient_mix(pal.primary_soft, pal.primary_soft2, hover.max(down * 0.6))
                } else {
                    pal.bg_soft
                };
                painter.rect_filled(draw_rect, radius, fill);
            }
            BtnKind::Ghost => {
                let fill = if self.enabled {
                    theme::tint_alpha(pal.text_soft, 0.0 + 0.08 * hover.max(down))
                } else {
                    Color32::TRANSPARENT
                };
                painter.rect_filled(draw_rect, radius, fill);
            }
            BtnKind::Danger => {
                let fill = gradient_mix(pal.danger_soft, pal.danger, hover * 0.06 + down * 0.04);
                painter.rect_filled(draw_rect, radius, fill);
            }
            BtnKind::Link => {
                let fill = theme::tint_alpha(pal.primary, 0.10 * hover.max(down));
                painter.rect_filled(draw_rect, radius, fill);
            }
        }
        if active {
            painter.rect_stroke(
                rect.expand(1.5),
                CornerRadius::same(radius.nw.saturating_add(2)),
                Stroke::new(1.5_f32, pal.primary),
                StrokeKind::Outside,
            );
        }

        // 内容
        let mut x = draw_rect.center().x - content_w * 0.5;
        let cy = draw_rect.center().y;
        if self.loading {
            spinner_at(
                &painter,
                Pos2::new(x + icon_size * 0.5, cy),
                icon_size * 0.72,
                fg,
                cx.time,
            );
            x += icon_size + gap;
        } else if let Some(ic) = self.icon {
            cx.assets.paint(
                &painter,
                ic,
                Pos2::new(x + icon_size * 0.5, cy),
                icon_size,
                fg,
            );
            x += icon_size + gap;
        }
        painter.galley(Pos2::new(x, cy - galley.size().y * 0.5), galley.clone(), fg);
        x += galley.size().x;
        if let Some(ic) = self.trailing {
            x += gap;
            cx.assets.paint(
                &painter,
                ic,
                Pos2::new(x + icon_size * 0.5, cy),
                icon_size,
                fg,
            );
        }

        // 交互
        let resp = if self.enabled {
            resp.interact(Sense::click())
        } else {
            resp
        };
        let resp = if self.enabled {
            resp.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            resp
        };
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                self.enabled && ui.is_enabled(),
                self.label,
            )
        });
        if let Some(tip) = self.tooltip {
            resp.on_hover_text(tip)
        } else {
            resp
        }
    }
}

/// 仅图标的方形按钮（顶栏、翻页、清除等）。
pub fn icon_btn(
    ui: &mut Ui,
    cx: &Cx,
    icon: Icon,
    tooltip: &str,
    size: f32,
    active: bool,
    enabled: bool,
) -> Response {
    let pal = cx.pal;
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let hover = animate_bool(
        ui.ctx(),
        resp.id.with("h"),
        enabled && resp.hovered(),
        0.12,
        ease_out_cubic,
    );
    let painter = ui.painter().clone();
    let radius = CornerRadius::same((size * 0.28) as u8);
    let bg = if active {
        gradient_mix(pal.primary_soft, pal.primary_soft2, hover)
    } else {
        theme::tint_alpha(pal.text_soft, 0.09 * hover)
    };
    painter.rect_filled(rect, radius, bg);
    let tint = if !enabled {
        pal.text_faint
    } else if active {
        pal.primary
    } else {
        gradient_mix(pal.text_soft, pal.text, hover)
    };
    cx.assets
        .paint(&painter, icon, rect.center(), size * 0.52, tint);
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            enabled && ui.is_enabled(),
            tooltip,
        )
    });
    if enabled && resp.has_focus() {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.5_f32, pal.primary),
            StrokeKind::Inside,
        );
    }
    if enabled {
        resp.interact(Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(tooltip)
    } else {
        resp
    }
}

// ---------------------------------------------------------------------------
// 勾选与开关
// ---------------------------------------------------------------------------

/// 自绘勾选框：勾选时填充品牌色并带轻微回弹，支持半选（整组勾选）。
pub fn checkbox(
    ui: &mut Ui,
    cx: &Cx,
    checked: &mut bool,
    partial: bool,
    label: Option<&str>,
    enabled: bool,
) -> Response {
    let pal = cx.pal;
    let box_size = 18.0;
    let font = font_medium(13.5);
    let label_w = label
        .map(|s| {
            ui.painter()
                .layout_no_wrap(s.to_owned(), font.clone(), pal.text)
                .size()
                .x
        })
        .unwrap_or(0.0);
    let gap = if label.is_some() { 8.0 } else { 0.0 };
    let total_w = box_size + gap + label_w;
    let (rect, mut resp) = ui.allocate_exact_size(
        Vec2::new(total_w, 28.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if enabled && resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Checkbox,
            enabled && ui.is_enabled(),
            *checked,
            label.unwrap_or("选择"),
        )
    });
    let box_rect = Rect::from_min_size(
        Pos2::new(rect.left(), rect.center().y - box_size * 0.5),
        Vec2::splat(box_size),
    );
    draw_checkbox(
        ui,
        cx,
        &resp,
        box_rect,
        *checked,
        partial,
        enabled,
        label,
        rect.center().y,
    );
    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// 在指定矩形（通常是表格行/树节点的左侧单元格）内绘制并交互勾选框，不参与外层布局。
pub fn checkbox_rect(
    ui: &mut Ui,
    cx: &Cx,
    cell: Rect,
    id_salt: impl std::hash::Hash,
    checked: &mut bool,
    partial: bool,
    enabled: bool,
) -> Response {
    let id = Id::new(("jiyi-cb", id_salt));
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let mut resp = ui.interact(cell, id, sense);
    if enabled && resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }
    let box_rect = Rect::from_center_size(cell.center(), Vec2::splat(18.0));
    draw_checkbox(
        ui,
        cx,
        &resp,
        box_rect,
        *checked,
        partial,
        enabled,
        None,
        cell.center().y,
    );
    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_checkbox(
    ui: &Ui,
    cx: &Cx,
    resp: &Response,
    box_rect: Rect,
    checked: bool,
    partial: bool,
    enabled: bool,
    label: Option<&str>,
    center_y: f32,
) {
    let pal = cx.pal;
    let target = checked || partial;
    if enabled && resp.has_focus() {
        ui.painter().rect_stroke(
            box_rect.expand(2.0),
            7,
            Stroke::new(1.5_f32, pal.primary),
            StrokeKind::Outside,
        );
    }
    let t = animate_bool(ui.ctx(), resp.id.with("c"), target, 0.18, ease_out_cubic);
    let hover = animate_bool(
        ui.ctx(),
        resp.id.with("h"),
        enabled && resp.hovered(),
        0.12,
        ease_out_cubic,
    );
    let painter = ui.painter().clone();
    let radius = CornerRadius::same(6);
    let (fill, border) = if !enabled {
        (
            pal.bg_soft,
            if target {
                pal.border_strong
            } else {
                pal.border
            },
        )
    } else if target {
        (
            gradient_mix(pal.border_strong, pal.primary, t),
            gradient_mix(pal.border_strong, pal.primary, t),
        )
    } else {
        (
            gradient_mix(pal.card, pal.primary_soft, hover * 0.9),
            gradient_mix(pal.border_strong, pal.primary, hover * 0.75),
        )
    };
    painter.rect_filled(box_rect, radius, fill);
    painter.rect_stroke(
        box_rect,
        radius,
        Stroke::new(1.4_f32, border),
        StrokeKind::Inside,
    );
    if t > 0.01 {
        let mark = if partial && !checked {
            Icon::Minus
        } else {
            Icon::Check
        };
        let a = (t * if !enabled { 0.55 } else { 1.0 }).clamp(0.0, 1.0);
        let pop = if partial { t } else { ease_out_back(t) };
        let s = 12.5 * (0.72 + 0.28 * pop.min(1.15));
        cx.assets.paint(
            &painter,
            mark,
            box_rect.center(),
            s,
            theme::tint_alpha(
                if enabled {
                    pal.selection_mark
                } else {
                    pal.text
                },
                a,
            ),
        );
    }
    if let Some(label) = label {
        let color = if !enabled {
            pal.text_faint
        } else if target {
            pal.text
        } else {
            pal.text_soft
        };
        painter.text(
            Pos2::new(box_rect.right() + 8.0, center_y),
            Align2::LEFT_CENTER,
            label,
            font_medium(13.5),
            color,
        );
    }
}

/// 开关控件。
pub fn switch(ui: &mut Ui, cx: &Cx, on: &mut bool, enabled: bool) -> Response {
    let pal = cx.pal;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(38.0, 22.0), Sense::click());
    if enabled && resp.clicked() {
        *on = !*on;
    }
    let t = animate_bool(ui.ctx(), resp.id.with("s"), *on, 0.2, ease_out_cubic);
    let painter = ui.painter().clone();
    let track = Rect::from_center_size(rect.center(), Vec2::new(38.0, 22.0));
    let fill = if enabled {
        gradient_mix(pal.bg_soft2, pal.primary, t)
    } else {
        pal.bg_soft2
    };
    painter.rect_filled(track, CornerRadius::same(11), fill);
    let r = 8.0;
    let x = lerp(track.left() + 3.0 + r, track.right() - 3.0 - r, t);
    painter.circle_filled(Pos2::new(x, track.center().y), r + 0.5, pal.shadow_soft);
    painter.circle_filled(
        Pos2::new(x, track.center().y),
        r,
        if enabled {
            Color32::WHITE
        } else {
            pal.text_faint
        },
    );
    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    }
}

// ---------------------------------------------------------------------------
// 输入框与下拉选择
// ---------------------------------------------------------------------------

/// 单行输入框。支持图标、占位文字与焦点描边动画。
#[expect(
    clippy::too_many_arguments,
    reason = "保留现有控件的尺寸、外观和交互参数接口"
)]
pub fn input(
    ui: &mut Ui,
    cx: &Cx,
    id_salt: impl std::hash::Hash,
    value: &mut String,
    hint: &str,
    icon: Option<Icon>,
    width: f32,
    height: f32,
) -> Response {
    input_impl(ui, cx, id_salt, value, hint, icon, width, height, false)
}

/// 口令输入框：外观与 `input` 一致，输入内容以圆点遮罩。
#[expect(
    clippy::too_many_arguments,
    reason = "保留现有控件的尺寸、外观和交互参数接口"
)]
pub fn password_input(
    ui: &mut Ui,
    cx: &Cx,
    id_salt: impl std::hash::Hash,
    value: &mut String,
    hint: &str,
    icon: Option<Icon>,
    width: f32,
    height: f32,
) -> Response {
    input_impl(ui, cx, id_salt, value, hint, icon, width, height, true)
}

#[expect(
    clippy::too_many_arguments,
    reason = "保留现有控件的尺寸、外观和交互参数接口"
)]
fn input_impl(
    ui: &mut Ui,
    cx: &Cx,
    id_salt: impl std::hash::Hash,
    value: &mut String,
    hint: &str,
    icon: Option<Icon>,
    width: f32,
    height: f32,
    masked: bool,
) -> Response {
    let pal = cx.pal;
    let width = if width <= 0.0 {
        ui.available_width()
    } else {
        width
    };
    let id = Id::new(("jiyi-input", id_salt));
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let focused = ui.memory(|m| m.has_focus(id));
    let hovered = ui.rect_contains_pointer(rect);
    let focus_t = animate_bool(ui.ctx(), id.with("f"), focused, 0.14, ease_out_cubic);
    let hover_t = animate_bool(ui.ctx(), id.with("h"), hovered, 0.12, ease_out_cubic);
    let painter = ui.painter().clone();
    let radius = CornerRadius::same(10);
    let bg = gradient_mix(pal.bg_soft, pal.card, focus_t);
    painter.rect_filled(rect, radius, bg);
    let border = gradient_mix(
        gradient_mix(pal.border, pal.border_strong, hover_t * 0.8),
        pal.primary,
        focus_t,
    );
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0 + 0.6 * focus_t, border),
        StrokeKind::Inside,
    );
    if focus_t > 0.01 {
        painter.rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(12),
            Stroke::new(2.0_f32, theme::tint_alpha(pal.primary, 0.16 * focus_t)),
            StrokeKind::Outside,
        );
    }
    let mut text_left = rect.left() + 12.0;
    if let Some(ic) = icon {
        cx.assets.paint(
            &painter,
            ic,
            Pos2::new(text_left + 8.0, rect.center().y),
            15.0,
            if focused { pal.primary } else { pal.text_muted },
        );
        text_left += 24.0;
    }
    let text_rect = Rect::from_min_max(
        Pos2::new(text_left, rect.top() + 1.0),
        Pos2::new(rect.right() - 10.0, rect.bottom() - 1.0),
    );
    let edit = TextEdit::singleline(value)
        .char_limit(if masked { usize::MAX } else { 4096 })
        .id(id)
        .frame(false)
        .margin(Margin {
            left: 0,
            right: 0,
            top: ((height - 22.0) * 0.5).max(0.0) as i8,
            bottom: 0,
        })
        .font(font(13.5))
        .text_color(pal.text)
        .hint_text(RichText::new(hint).font(font(13.5)).color(pal.text_faint))
        .desired_width(text_rect.width())
        .password(masked)
        .cursor_at_end(false);
    let response = overlay_ui(
        ui,
        text_rect,
        egui::Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| ui.add(edit),
    );
    if !masked && response.changed() {
        value.retain(|ch| !ch.is_control());
    }
    // egui 将编辑历史保存在控件状态中，口令输入不应在撤销队列中保留副本。
    if masked {
        if let Some(mut state) = TextEdit::load_state(ui.ctx(), id) {
            state.clear_undoer();
            state.store(ui.ctx(), id);
        }
    }
    response
}

/// 下拉选择器。返回新选中的序号（发生改变时）。
#[expect(
    clippy::too_many_arguments,
    reason = "保留现有控件的尺寸、外观和交互参数接口"
)]
pub fn select(
    ui: &mut Ui,
    cx: &Cx,
    id_salt: impl std::hash::Hash + Clone,
    current: usize,
    options: &[&str],
    width: f32,
    height: f32,
    enabled: bool,
) -> Option<usize> {
    let pal = cx.pal;
    let width = if width <= 0.0 {
        ui.available_width()
    } else {
        width
    };
    let popup_id = Id::new(("jiyi-select", &id_salt));
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let resp = if enabled {
        resp.interact(Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    if resp.clicked() && enabled {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    }
    let open = ui.memory(|m| m.is_popup_open(popup_id));
    let hover = animate_bool(
        ui.ctx(),
        resp.id.with("h"),
        enabled && (resp.hovered() || open),
        0.12,
        ease_out_cubic,
    );
    let painter = ui.painter().clone();
    let radius = CornerRadius::same(10);
    let bg = gradient_mix(pal.bg_soft, pal.card, hover);
    painter.rect_filled(rect, radius, bg);
    let border = gradient_mix(pal.border, pal.primary, hover * 0.8);
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, if enabled { border } else { pal.border }),
        StrokeKind::Inside,
    );
    let fg = if enabled { pal.text } else { pal.text_faint };
    let label = options.get(current).copied().unwrap_or("");
    let galley = painter.layout_no_wrap(label.to_owned(), font(13.5), fg);
    let clip = Rect::from_min_max(rect.min, Pos2::new(rect.right() - 28.0, rect.bottom()));
    let clipped = painter.with_clip_rect(clip.intersect(ui.clip_rect()));
    clipped.galley(
        Pos2::new(rect.left() + 12.0, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    let chev = if open {
        Icon::ChevronUp
    } else {
        Icon::ChevronDown
    };
    cx.assets.paint(
        &painter,
        chev,
        Pos2::new(rect.right() - 15.0, rect.center().y),
        14.0,
        if enabled {
            pal.text_muted
        } else {
            pal.text_faint
        },
    );
    let mut chosen = None;
    egui::popup::popup_below_widget(
        ui,
        popup_id,
        &resp,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            ui.set_min_width(width.max(160.0));
            ui.style_mut().spacing.item_spacing.y = 2.0;
            let max_h = 280.0;
            ScrollArea::vertical()
                .max_height(max_h)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (i, opt) in options.iter().enumerate() {
                        let (r, item_resp) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 32.0),
                            Sense::click(),
                        );
                        let hov = item_resp.hovered();
                        let active = i == current;
                        if hov || active {
                            ui.painter().rect_filled(
                                r,
                                CornerRadius::same(8),
                                if active {
                                    pal.primary_soft
                                } else {
                                    pal.bg_soft
                                },
                            );
                        }
                        ui.painter().text(
                            Pos2::new(r.left() + 10.0, r.center().y),
                            Align2::LEFT_CENTER,
                            *opt,
                            font_medium(13.5),
                            if active { pal.primary } else { pal.text },
                        );
                        if active {
                            cx.assets.paint(
                                ui.painter(),
                                Icon::Check,
                                Pos2::new(r.right() - 14.0, r.center().y),
                                13.0,
                                pal.primary,
                            );
                        }
                        if item_resp.clicked() {
                            chosen = Some(i);
                        }
                    }
                });
        },
    );
    if let Some(i) = chosen {
        ui.memory_mut(|m| m.close_popup());
        if i != current {
            return Some(i);
        }
    }
    None
}

/// 分段控件（标签页）：选中背景块平滑滑动。
pub fn segmented(
    ui: &mut Ui,
    cx: &Cx,
    id_salt: impl std::hash::Hash,
    current: &mut usize,
    labels: &[&str],
    width: f32,
    height: f32,
) -> bool {
    let pal = cx.pal;
    let width = if width <= 0.0 {
        ui.available_width()
    } else {
        width
    };
    let n = labels.len().max(1);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let id = Id::new(("jiyi-seg", id_salt));
    let painter = ui.painter().clone();
    let radius = CornerRadius::same((height * 0.32).min(12.0) as u8);
    painter.rect_filled(rect, radius, pal.bg_soft2);
    // 选中块位置平滑过渡
    let mut tween = ui
        .ctx()
        .data_mut(|d| *d.get_temp_mut_or_insert_with(id, || Tween::new(*current as f32, cx.time)));
    tween.set(*current as f32, cx.time, 0.24);
    tween.settle_if_reduced(ui.ctx());
    let pos = tween.value(cx.time);
    ui.ctx().data_mut(|d| d.insert_temp(id, tween));
    if tween.active(cx.time) {
        ui.ctx().request_repaint();
    }
    let tab_w = width / n as f32;
    let inner_pad = 3.0;
    let ind = Rect::from_min_size(
        Pos2::new(
            rect.left() + inner_pad + pos * tab_w,
            rect.top() + inner_pad,
        ),
        Vec2::new(tab_w - inner_pad * 2.0, height - inner_pad * 2.0),
    );
    painter.add(
        Shadow {
            offset: [0, 2],
            blur: 8,
            spread: 0,
            color: pal.shadow_soft,
        }
        .as_shape(
            ind,
            CornerRadius::same((radius.nw as f32 - 1.0).max(4.0) as u8),
        ),
    );
    painter.rect_filled(
        ind,
        CornerRadius::same(radius.nw.saturating_sub(2)),
        pal.card,
    );
    let mut changed = false;
    for (i, label) in labels.iter().enumerate() {
        let tab_rect = Rect::from_min_size(
            Pos2::new(rect.left() + i as f32 * tab_w, rect.top()),
            Vec2::new(tab_w, height),
        );
        let r = ui.interact(
            tab_rect,
            id.with(i),
            if ui.is_enabled() {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        if r.clicked() && *current != i {
            *current = i;
            changed = true;
        }
        let r = r.on_hover_cursor(CursorIcon::PointingHand);
        let active_t =
            1.0 - ((pos - i as f32).abs() + (1.0 - tween.raw(cx.time)).clamp(0.0, 1.0)).min(1.0);
        let color = gradient_mix(pal.text_muted, pal.primary, active_t.clamp(0.0, 1.0));
        painter.text(
            tab_rect.center(),
            Align2::CENTER_CENTER,
            label,
            if active_t > 0.5 {
                font_medium(13.0)
            } else {
                font(13.0)
            },
            color,
        );
        let _ = r;
    }
    let _ = resp;
    changed
}

// ---------------------------------------------------------------------------
// 进度、加载与滚动
// ---------------------------------------------------------------------------

/// 线性进度条：圆角轨道 + 渐变填充 + 流光。
pub fn progress_bar(
    painter: &egui::Painter,
    rect: Rect,
    fraction: f32,
    pal: &Palette,
    time: f64,
    animated: bool,
) {
    let f = fraction.clamp(0.0, 1.0);
    let radius = rect.height() * 0.5;
    let round = CornerRadius::same(radius.round() as u8);
    painter.rect_filled(rect, round, pal.bg_soft2);
    if f <= 0.0 {
        return;
    }
    let fill_w = rect.width() * f;
    let fill = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
    let moving = animated && enabled(painter.ctx());
    // 起始阶段已完成的部分放不下高光，在剩余轨道内显示一条细活动线。
    // 实际填充宽度仍只表示已处理的字节数。
    if moving && fill_w <= rect.height() + 16.0 {
        let remaining = rect.right() - fill.right() - 2.0 * radius;
        if remaining > 16.0 {
            let width = remaining * 0.18;
            let x = fill.right() + radius + (remaining - width) * activity_phase(time);
            let line =
                Rect::from_min_size(Pos2::new(x, rect.center().y - 1.5), Vec2::new(width, 3.0));
            painter.rect_filled(line, 2, theme::tint_alpha(pal.accent, 0.42));
        }
    }
    if fill_w < rect.height() {
        painter.rect_filled(fill, (fill_w * 0.5).round() as u8, pal.gradient_a);
        return;
    }
    // 固体圆角底：为边缘抗锯齿提供同色基底，避免低进度时出现直角。
    painter.rect_filled(fill, round, gradient_mix(pal.gradient_a, pal.accent, 0.28));
    // 用左右半圆帽 + 垂直渐变网格绘制填充，两端始终严格圆角。
    let steps = 12usize;
    let mut columns: Vec<(f32, f32)> = Vec::with_capacity(steps * 2 + 2);
    let half_pi = std::f32::consts::FRAC_PI_2;
    for k in 0..=steps {
        let q = k as f32 / steps as f32;
        let a = q * half_pi;
        columns.push((fill.left() + radius * (1.0 - a.cos()), radius * a.sin()));
    }
    for k in (0..=steps).rev() {
        let q = k as f32 / steps as f32;
        let a = q * half_pi;
        let x = fill.right() - radius * (1.0 - a.cos());
        if columns.last().is_none_or(|(px, _)| x > *px + 0.01) {
            columns.push((x, radius * a.sin()));
        }
    }
    let cy = fill.center().y;
    let mut mesh = egui::Mesh::default();
    let mut indices = Vec::new();
    for (i, &(x, half)) in columns.iter().enumerate() {
        let t = if fill_w > 0.0 {
            ((x - fill.left()) / fill_w).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let color = gradient_mix(pal.gradient_a, pal.accent, t * 0.75);
        let top = Pos2::new(x, cy - half);
        let bottom = Pos2::new(x, cy + half);
        mesh.colored_vertex(top, color);
        mesh.colored_vertex(bottom, color);
        if i > 0 {
            let i = i as u32;
            let a = (i - 1) * 2;
            let b = a + 1;
            let c = i * 2;
            let d = c + 1;
            indices.extend_from_slice(&[a, b, c, c, b, d]);
        }
    }
    mesh.indices = indices;
    // colored_vertex 自带白纹理 UV 与默认纹理。
    painter.add(Shape::mesh(mesh));
    // 流光：只在直边区域裁切，避免溢出圆角。
    let inner_left = fill.left() + radius;
    let inner_right = fill.right() - radius;
    if moving && inner_right - inner_left > 16.0 {
        let phase = activity_phase(time);
        let band_w = (fill_w * 0.32).clamp(18.0, 140.0);
        let cx = lerp(inner_left, inner_right, phase);
        let clip_rect = Rect::from_min_max(
            Pos2::new(inner_left, rect.top()),
            Pos2::new(inner_right, rect.bottom()),
        );
        let clip_painter = painter.with_clip_rect(clip_rect);
        let mut mesh = egui::Mesh::default();
        let c = Color32::from_white_alpha(46);
        let clear = Color32::from_white_alpha(0);
        let x0 = cx - band_w * 0.5;
        let x1 = cx + band_w * 0.5;
        let uv = egui::epaint::WHITE_UV;
        mesh.vertices.push(egui::epaint::Vertex {
            pos: Pos2::new(x0, rect.top()),
            uv,
            color: clear,
        });
        mesh.vertices.push(egui::epaint::Vertex {
            pos: Pos2::new(cx, rect.top()),
            uv,
            color: c,
        });
        mesh.vertices.push(egui::epaint::Vertex {
            pos: Pos2::new(x1, rect.top()),
            uv,
            color: clear,
        });
        mesh.vertices.push(egui::epaint::Vertex {
            pos: Pos2::new(x0, rect.bottom()),
            uv,
            color: clear,
        });
        mesh.vertices.push(egui::epaint::Vertex {
            pos: Pos2::new(cx, rect.bottom()),
            uv,
            color: c,
        });
        mesh.vertices.push(egui::epaint::Vertex {
            pos: Pos2::new(x1, rect.bottom()),
            uv,
            color: clear,
        });
        mesh.indices
            .extend_from_slice(&[0, 1, 3, 1, 4, 3, 1, 2, 4, 2, 5, 4]);
        clip_painter.add(Shape::mesh(mesh));
    }
}

/// 环形进度：渐变圆弧 + 柔光。
pub fn ring_progress(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    thickness: f32,
    fraction: f32,
    pal: &Palette,
) {
    let f = fraction.clamp(0.0, 1.0);
    painter.circle_stroke(center, radius, Stroke::new(thickness, pal.bg_soft2));
    if f <= 0.001 {
        return;
    }
    let start = -std::f32::consts::FRAC_PI_2;
    let sweep = std::f32::consts::TAU * f;
    let segs = ((f * 120.0).ceil() as usize).max(2);
    let mut prev = center + Vec2::new(radius * start.cos(), radius * start.sin());
    for i in 1..=segs {
        let a0 = start + sweep * (i - 1) as f32 / segs as f32;
        let a1 = start + sweep * i as f32 / segs as f32;
        let p0 = center + Vec2::new(radius * a0.cos(), radius * a0.sin());
        let p1 = center + Vec2::new(radius * a1.cos(), radius * a1.sin());
        let t = i as f32 / segs as f32;
        let color = gradient_mix(pal.gradient_a, pal.accent, t);
        painter.line_segment([p0, p1], Stroke::new(thickness, color));
        prev = p1;
    }
    // 端口圆帽
    let cap_color = gradient_mix(pal.gradient_a, pal.accent, f);
    painter.circle_filled(prev, thickness * 0.5, cap_color);
}

/// 旋转加载指示器。
pub fn spinner_at(painter: &egui::Painter, center: Pos2, size: f32, color: Color32, time: f64) {
    let radius = size * 0.5;
    if !enabled(painter.ctx()) {
        // 静态模式用省略号表示任务进行中。
        for offset in [-0.7, 0.0, 0.7] {
            painter.circle_filled(
                center + Vec2::new(radius * offset, 0.0),
                radius * 0.17,
                color,
            );
        }
        return;
    }
    painter
        .ctx()
        .request_repaint_after(std::time::Duration::from_millis(33));
    let start = (time * 4.8) as f32 % std::f32::consts::TAU;
    let segs = 18;
    let sweep = std::f32::consts::TAU * 0.72;
    let mut prev = center + Vec2::new(radius * start.cos(), radius * start.sin());
    for i in 1..=segs {
        let a = start + sweep * i as f32 / segs as f32;
        let p = center + Vec2::new(radius * a.cos(), radius * a.sin());
        let alpha = (i as f32 / segs as f32).powf(1.6);
        painter.line_segment(
            [prev, p],
            Stroke::new(size * 0.16, theme::tint_alpha(color, alpha)),
        );
        prev = p;
    }
}

/// 在布局中放置一个旋转加载指示器（自动请求重绘）。
pub fn spinner(ui: &mut Ui, cx: &Cx, size: f32, color: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    spinner_at(ui.painter(), rect.center(), size, color, cx.time);
    resp
}

/// 细滚动区域。
pub fn scroll<R>(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    height: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let mut area = ScrollArea::vertical()
        .id_salt(id_salt)
        .auto_shrink([false, false]);
    if height > 0.0 {
        area = area.max_height(height);
    }
    area.show(ui, |ui| {
        ui.spacing_mut().scroll = egui::style::ScrollStyle::floating();
        add(ui)
    })
    .inner
}

/// 自适应高度的滚动区域：内容较短时收缩高度，较长时限制为 `max_h`。
pub fn scroll_fit<R>(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    max_h: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    ScrollArea::vertical()
        .id_salt(id_salt)
        .max_height(max_h)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().scroll = egui::style::ScrollStyle::floating();
            add(ui)
        })
        .inner
}

/// 空状态占位：圆形图标 + 标题 + 提示。
pub fn empty_state(ui: &mut Ui, cx: &Cx, icon: Icon, title: &str, hint: &str) {
    let pal = cx.pal;
    ui.vertical_centered(|ui| {
        ui.add_space(28.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(64.0), Sense::hover());
        ui.painter()
            .circle_filled(rect.center(), 32.0, pal.bg_soft2);
        cx.assets
            .paint(ui.painter(), icon, rect.center(), 30.0, pal.text_muted);
        ui.add_space(12.0);
        text(ui, title, 15.0, Weight::Semi, pal.text);
        ui.add_space(4.0);
        text(ui, hint, 12.5, Weight::Regular, pal.text_muted);
        ui.add_space(20.0);
    });
}

/// 在指定高度区域内垂直、水平居中的空状态占位。
pub fn empty_state_centered(
    ui: &mut Ui,
    cx: &Cx,
    height: f32,
    icon: Icon,
    title: &str,
    hint: &str,
) {
    let pal = cx.pal;
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height.max(140.0)), Sense::hover());
    let center = rect.center();
    let cy = center.y;
    let icon_c = Pos2::new(center.x, cy - 26.0);
    ui.painter().circle_filled(icon_c, 32.0, pal.bg_soft2);
    cx.assets
        .paint(ui.painter(), icon, icon_c, 30.0, pal.text_muted);
    let tg = ui
        .painter()
        .layout_no_wrap(title.to_owned(), font_semi(15.0), pal.text);
    ui.painter().galley(
        Pos2::new(center.x - tg.size().x * 0.5, cy + 18.0),
        tg,
        pal.text,
    );
    let hg = ui
        .painter()
        .layout_no_wrap(hint.to_owned(), font(12.5), pal.text_muted);
    ui.painter().galley(
        Pos2::new(center.x - hg.size().x * 0.5, cy + 42.0),
        hg,
        pal.text_muted,
    );
}

/// 带标题的键值信息块。
pub fn stat_block(ui: &mut Ui, pal: &Palette, caption: &str, value: &str, color: Color32) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        text(ui, caption, 11.5, Weight::Regular, pal.text_muted);
        text(ui, value, 17.0, Weight::Semi, color);
    });
}

/// 横向填满的分隔行（例如卡片标题栏）。
pub fn hline(ui: &mut Ui, pal: &Palette) {
    ui.add_space(2.0);
    divider(ui, pal);
    ui.add_space(2.0);
}

/// 让子界面占满剩余高度并向左上对齐。
pub fn fill<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.with_layout(Layout::top_down(Align::Min), add).inner
}

/// 右对齐的水平布局。
pub fn right_aligned<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.with_layout(Layout::right_to_left(Align::Center), add)
        .inner
}

/// 将文本按最大宽度截断并追加省略号（用于表格单元格）。
pub fn elide(ui: &Ui, text: &str, font: egui::FontId, max_w: f32) -> String {
    if max_w <= 8.0 {
        return String::new();
    }
    let painter = ui.painter();
    let full = painter.layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE);
    if full.size().x <= max_w {
        return text.to_owned();
    }
    let ell = "…";
    let ell_w = painter
        .layout_no_wrap(ell.to_owned(), font.clone(), Color32::WHITE)
        .size()
        .x;
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let s: String = chars[..mid].iter().collect();
        let w = painter
            .layout_no_wrap(s, font.clone(), Color32::WHITE)
            .size()
            .x;
        if w + ell_w <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo == 0 {
        return ell.to_owned();
    }
    let mut s: String = chars[..lo].iter().collect();
    s.push('…');
    s
}

/// 中间省略：保留开头与结尾，中间以 `…` 连接（用于路径，确保末尾文件名可见）。
pub fn elide_middle(ui: &Ui, text: &str, font: egui::FontId, max_w: f32) -> String {
    if max_w <= 10.0 {
        return String::new();
    }
    let painter = ui.painter();
    let measure = |s: &str| {
        painter
            .layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
    };
    if measure(text) <= max_w {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    if n <= 2 {
        return "…".to_owned();
    }
    let make = |kept: usize| -> String {
        let head = ((kept as f32) * 0.42).round() as usize;
        let head = head.clamp(1, kept.saturating_sub(1).max(1)).min(n - 1);
        let tail = kept.saturating_sub(head).max(1).min(n - head);
        let mut s = String::with_capacity(kept + 3);
        s.extend(&chars[..head]);
        s.push('…');
        s.extend(&chars[n - tail..]);
        s
    };
    let mut lo = 1usize;
    let mut hi = n - 1;
    let mut best: Option<String> = None;
    while lo <= hi {
        let kept = (lo + hi) / 2;
        let candidate = make(kept);
        if measure(&candidate) <= max_w {
            best = Some(candidate);
            lo = kept + 1;
        } else {
            if kept == 1 {
                break;
            }
            hi = kept - 1;
        }
    }
    best.unwrap_or_else(|| {
        if measure("…") <= max_w {
            "…".to_owned()
        } else {
            String::new()
        }
    })
}

/// 在固定矩形内绘制路径类文本：中间省略、保留首尾，并垂直居中。
pub fn paint_path_clipped(
    painter: &egui::Painter,
    ui: &Ui,
    rect: Rect,
    text: &str,
    font: egui::FontId,
    color: Color32,
    align: Align2,
) {
    let clipped = painter.with_clip_rect(rect.intersect(ui.clip_rect()));
    let s = elide_middle(ui, text, font.clone(), rect.width());
    let anchor = match align {
        Align2::LEFT_CENTER => Pos2::new(rect.left(), rect.center().y),
        Align2::RIGHT_CENTER => Pos2::new(rect.right(), rect.center().y),
        _ => rect.center(),
    };
    clipped.text(anchor, align, s, font, color);
}

/// 作为布局控件的路径标签：宽度固定为 max_w，超出时中间省略。
pub fn path_label_w(
    ui: &mut Ui,
    text: &str,
    size: f32,
    weight: Weight,
    color: Color32,
    max_w: f32,
) -> Response {
    let font = font_of(weight, size);
    let max_w = max_w.max(0.0).min(ui.available_width().max(0.0));
    let elided = elide_middle(ui, text, font.clone(), max_w);
    let galley = ui.painter().layout_no_wrap(elided, font, color);
    let h = galley.size().y.max(size + 2.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(max_w, h), Sense::hover());
    let clipped = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    clipped.galley(
        Pos2::new(rect.left(), rect.center().y - galley.size().y * 0.5),
        galley,
        color,
    );
    resp
}

/// 在固定矩形内绘制单行文本（自动截断、垂直居中）。
pub fn paint_text_clipped(
    painter: &egui::Painter,
    ui: &Ui,
    rect: Rect,
    text: &str,
    font: egui::FontId,
    color: Color32,
    align: Align2,
) {
    let clipped = painter.with_clip_rect(rect.intersect(ui.clip_rect()));
    let s = elide(ui, text, font.clone(), rect.width());
    let anchor = match align {
        Align2::LEFT_CENTER => Pos2::new(rect.left(), rect.center().y),
        Align2::RIGHT_CENTER => Pos2::new(rect.right(), rect.center().y),
        _ => rect.center(),
    };
    clipped.text(anchor, align, s, font, color);
}

/// 带圆角与描边的输入框（多行文本域，用于协议、日志详情等可编辑/只读文本）。
#[expect(
    clippy::too_many_arguments,
    reason = "保留现有控件的尺寸、外观和交互参数接口"
)]
pub fn text_area(
    ui: &mut Ui,
    cx: &Cx,
    id_salt: impl std::hash::Hash,
    value: &mut String,
    width: f32,
    height: f32,
    editable: bool,
    mono: bool,
) -> Response {
    let pal = cx.pal;
    let id = Id::new(("jiyi-area", id_salt));
    let width = if width <= 0.0 {
        ui.available_width()
    } else {
        width
    };
    let (rect, _resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let focused = ui.memory(|m| m.has_focus(id));
    let ft = animate_bool(ui.ctx(), id.with("f"), focused, 0.14, ease_out_cubic);
    let painter = ui.painter().clone();
    painter.rect_filled(rect, CornerRadius::same(10), pal.bg_soft);
    painter.rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0 + 0.5 * ft, gradient_mix(pal.border, pal.primary, ft)),
        StrokeKind::Inside,
    );
    let inner = rect.shrink(10.0);
    let mut edit = TextEdit::multiline(value)
        .id(id)
        .frame(false)
        .font(if mono { font_mono(12.0) } else { font(13.0) })
        .text_color(pal.text)
        .desired_width(inner.width())
        .desired_rows(4);
    if !editable {
        edit = edit.interactive(false);
    }
    overlay_ui(ui, inner, egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.spacing_mut().text_edit_width = inner.width();
        ui.add(edit)
    })
}
