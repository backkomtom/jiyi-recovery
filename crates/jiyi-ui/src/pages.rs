//! 页面渲染：任务进度、磁盘恢复首页、RAID 组合、扫描结果、WPS 备份、校验。
//!
//! 所有页面只读取应用状态并收集用户意图，真正的状态变更集中在 `actions.rs`。

use crate::actions;
use crate::app::*;
use crate::assets::Icon;
use crate::dialogs::*;
use crate::motion::*;
use crate::theme::{self, *};
use crate::widgets::*;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Id, Layout, Pos2, Rect, Sense, Stroke, Ui,
    UiBuilder, Vec2,
};
use jiyi_app as core;
use jiyi_app::files::verify::State as VerifyItemState;
use jiyi_app::{formats, human, Hit};
use std::path::PathBuf;

mod file_list;
mod home;
mod preview;
mod task;
pub use home::{home_page, mount_count, quick_device, scenario_caps, system_disk};
pub use task::task_page;

pub fn mode_label(mode: &str) -> String {
    core::modes()[mode].as_str().unwrap_or(mode).to_string()
}

pub fn check_label(key: &str) -> &'static str {
    match key {
        "ok" => "结构通过",
        "review" => "需复核",
        "limited" => "有限检查",
        "locked" => "已加密",
        "unchecked" => "未支持",
        _ => "",
    }
}

/// 左侧卡片 + 右侧固定宽度卡片的两栏布局。
pub fn two_pane<R>(
    ui: &mut Ui,
    right_w: f32,
    gap: f32,
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui) -> R,
) -> R {
    let avail = ui.available_size();
    let full_h = avail.y;
    let left_w = (avail.x - right_w - gap).max(320.0);
    let mut out: Option<R> = None;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let (lrect, _) = ui.allocate_exact_size(Vec2::new(left_w, full_h), Sense::hover());
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(lrect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                left(ui);
            },
        );
        ui.add_space(gap);
        let rrect = Rect::from_min_size(
            Pos2::new(lrect.right() + gap, lrect.top()),
            Vec2::new(right_w, full_h),
        );
        let r = ui
            .scope_builder(
                UiBuilder::new()
                    .max_rect(rrect)
                    .layout(Layout::top_down(Align::Min)),
                |ui| right(ui),
            )
            .inner;
        out = Some(r);
    });
    out.unwrap()
}

/// 填满父容器剩余空间的卡片。
pub fn fill_card<R>(ui: &mut Ui, pal: &Palette, add: impl FnOnce(&mut Ui) -> R) -> R {
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, Sense::hover());
    paint_card(ui.painter(), rect, pal, pal.card, R_LG);
    // 固定面板先分配外框，再在内部布局。边框也计入内缩，长列表只在面板内滚动。
    let inner = rect - card_frame(pal).total_margin();
    overlay_ui(ui, inner, Layout::top_down(Align::Min), |ui| {
        ui.shrink_clip_rect(rect.shrink(1.0));
        add(ui)
    })
}

/// 页头：标题 + 状态胶囊 + 副标题，右侧可放操作按钮。
pub fn page_header(
    ui: &mut Ui,
    cx: &Cx,
    title: &str,
    chip_text: Option<(&str, ChipKind)>,
    subtitle: &str,
    right: impl FnOnce(&mut Ui),
) {
    let pal = cx.pal;
    row(ui, 10.0, |ui| {
        text(ui, title, 21.0, Weight::Semi, pal.text);
        if let Some((t, k)) = chip_text {
            let _ = chip(ui, pal, t, k);
        }
        ui.add_space(2.0);
        trunc(ui, subtitle, 12.5, Weight::Regular, pal.text_muted);
        right_aligned(ui, |ui| {
            right(ui);
        });
    });
}

fn soft_separator(ui: &mut Ui, pal: &Palette) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .rect_filled(r, 0.0, pal.border.gamma_multiply(0.7));
}

// ---------------------------------------------------------------------------
// RAID 组合页
// ---------------------------------------------------------------------------

pub fn raid_page(app: &mut App, ui: &mut Ui, cx: &Cx) {
    let pal = cx.pal;
    let area = ui.max_rect();
    let avail = area.size();
    let form_w = 800.0_f32.min(avail.x);
    let rect = Rect::from_min_size(
        Pos2::new(area.left() + (avail.x - form_w) * 0.5, area.top() + 4.0),
        Vec2::new(form_w, avail.y - 8.0),
    );
    let mut action: Option<String> = None;
    let mut add_image = false;
    let mut add_device = false;
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            // 顶部返回 + 标题
            row(ui, 10.0, |ui| {
                if Btn::ghost("返回")
                    .icon(Icon::ArrowLeft)
                    .height(34.0)
                    .show(ui, cx)
                    .clicked()
                {
                    action = Some("back".into());
                }
                text(ui, "组合 RAID / MD 阵列", 21.0, Weight::Semi, pal.text);
                text(
                    ui,
                    "按成员原顺序只读组合，不改动任何成员数据",
                    12.3,
                    Weight::Regular,
                    pal.text_muted,
                );
            });
            ui.add_space(14.0);
            card_frame(pal).show(ui, |ui| {
                ui.set_width(ui.available_width());
                // 表单行
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let w = (ui.available_width() - 36.0) / 4.0;
                    // 级别
                    ui.allocate_ui_with_layout(
                        Vec2::new(w, 62.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            text(ui, "阵列级别", 11.8, Weight::Regular, pal.text_muted);
                            let labels = [
                                "RAID 0",
                                "RAID 1",
                                "RAID 5",
                                "RAID 10",
                                "线性拼接",
                                "Linux MD",
                            ];
                            if let Some(i) = select(
                                ui,
                                cx,
                                "raid-level",
                                app.raid.level,
                                &labels,
                                w,
                                34.0,
                                !app.busy(),
                            ) {
                                app.raid.level = i;
                            }
                        },
                    );
                    // 条带
                    ui.allocate_ui_with_layout(
                        Vec2::new(w, 62.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            text(ui, "条带大小", 11.8, Weight::Regular, pal.text_muted);
                            let labels = [
                                "512 B", "1 KiB", "2 KiB", "4 KiB", "8 KiB", "16 KiB", "32 KiB",
                                "64 KiB", "128 KiB", "256 KiB", "512 KiB", "1 MiB", "2 MiB",
                                "4 MiB", "8 MiB", "16 MiB",
                            ];
                            if let Some(i) = select(
                                ui,
                                cx,
                                "raid-stripe",
                                app.raid.stripe,
                                &labels,
                                w,
                                34.0,
                                app.raid.stripe_enabled() && !app.busy(),
                            ) {
                                app.raid.stripe = i;
                            }
                        },
                    );
                    // 起点
                    ui.allocate_ui_with_layout(
                        Vec2::new(w, 62.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            text(
                                ui,
                                "每盘起点（字节）",
                                11.8,
                                Weight::Regular,
                                pal.text_muted,
                            );
                            input(
                                ui,
                                cx,
                                "raid-offset",
                                &mut app.raid.offset,
                                "0",
                                None,
                                w,
                                34.0,
                            );
                        },
                    );
                    // 校验布局
                    ui.allocate_ui_with_layout(
                        Vec2::new(w, 62.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            text(ui, "RAID 5 校验布局", 11.8, Weight::Regular, pal.text_muted);
                            let labels = ["左对称", "左非对称", "右对称", "右非对称"];
                            if let Some(i) = select(
                                ui,
                                cx,
                                "raid-parity",
                                app.raid.parity,
                                &labels,
                                w,
                                34.0,
                                app.raid.parity_enabled() && !app.busy(),
                            ) {
                                app.raid.parity = i;
                            }
                        },
                    );
                });
                ui.add_space(14.0);
                row(ui, 8.0, |ui| {
                    text(ui, "成员顺序", 14.5, Weight::Semi, pal.text);
                    right_aligned(ui, |ui| {
                        if Btn::secondary("添加镜像")
                            .icon(Icon::Image)
                            .height(32.0)
                            .size(12.5)
                            .enabled(app.raid.paths.len() < 32 && !app.busy())
                            .show(ui, cx)
                            .clicked()
                        {
                            add_image = true;
                        }
                        if Btn::secondary("添加设备")
                            .icon(Icon::Drive)
                            .height(32.0)
                            .size(12.5)
                            .enabled(app.raid.paths.len() < 32 && !app.busy())
                            .show(ui, cx)
                            .clicked()
                        {
                            add_device = true;
                        }
                        if Btn::ghost("插入缺盘")
                            .icon(Icon::Plus)
                            .height(32.0)
                            .size(12.5)
                            .enabled(app.raid.missing_enabled() && !app.busy())
                            .show(ui, cx)
                            .clicked()
                        {
                            action = Some("missing".into());
                        }
                    });
                });
                ui.add_space(4.0);
                // 成员列表
                let list_h = 188.0;
                let mut move_action: Option<(usize, usize)> = None;
                scroll(ui, "raid-members", list_h, |ui| {
                    if app.raid.paths.is_empty() {
                        empty_state(
                            ui,
                            cx,
                            Icon::Stack,
                            "请按原阵列顺序添加成员",
                            "支持镜像、磁盘设备与缺盘占位",
                        );
                    }
                    let n = app.raid.paths.len();
                    for i in 0..n {
                        let text_path = if app.raid.paths[i].as_os_str() == "-" {
                            "缺失成员".to_string()
                        } else {
                            app.raid.paths[i].display().to_string()
                        };
                        let (r, _) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 42.0),
                            Sense::hover(),
                        );
                        ui.painter()
                            .rect_filled(r, CornerRadius::same(10), pal.bg_soft);
                        ui.painter().text(
                            Pos2::new(r.left() + 14.0, r.center().y),
                            Align2::LEFT_CENTER,
                            format!("{}", i + 1),
                            font_medium(12.0),
                            pal.text_muted,
                        );
                        paint_path_clipped(
                            ui.painter(),
                            ui,
                            Rect::from_min_max(
                                Pos2::new(r.left() + 36.0, r.top()),
                                Pos2::new(r.right() - 170.0, r.bottom()),
                            ),
                            &text_path,
                            font(12.8),
                            if app.raid.paths[i].as_os_str() == "-" {
                                pal.warning
                            } else {
                                pal.text
                            },
                            Align2::LEFT_CENTER,
                        );
                        let mut x = r.right() - 156.0;
                        for (k, label) in ["上移", "下移", "移除"].iter().enumerate() {
                            let br = Rect::from_min_size(
                                Pos2::new(x, r.center().y - 14.0),
                                Vec2::new(48.0, 28.0),
                            );
                            let resp = ui.interact(br, Id::new(("raid-btn", i, k)), Sense::click());
                            let active = (k == 0 && i > 0) || (k == 1 && i + 1 < n) || k == 2;
                            if resp.hovered() && active {
                                ui.painter()
                                    .rect_filled(br, CornerRadius::same(7), pal.card);
                            }
                            ui.painter().text(
                                br.center(),
                                Align2::CENTER_CENTER,
                                *label,
                                font(12.0),
                                if active {
                                    pal.text_soft
                                } else {
                                    pal.text_faint
                                },
                            );
                            if resp.clicked() && active && !app.busy() {
                                move_action = Some((i, k));
                            }
                            x += 50.0;
                        }
                    }
                });
                if let Some((i, k)) = move_action {
                    actions::raid_edit(app, i, k);
                }
                ui.add_space(8.0);
                row(ui, 8.0, |ui| {
                    trunc(ui, app.raid.note(), 12.3, Weight::Regular, pal.text_muted);
                    right_aligned(ui, |ui| {
                        let valid = app.raid.valid() && !app.busy();
                        if Btn::primary("只读打开阵列")
                            .icon(Icon::Stack)
                            .height(40.0)
                            .size(13.8)
                            .enabled(valid)
                            .show(ui, cx)
                            .clicked()
                        {
                            action = Some("assemble".into());
                        }
                    });
                });
            });
        },
    );
    if add_image {
        actions::raid_add_picker(app);
    }
    if add_device {
        actions::raid_device_picker(app);
    }
    if let Some(a) = action {
        match a.as_str() {
            "back" => {
                app.raid_open = false;
                app.raid = RaidState::new();
            }
            "missing" => actions::raid_missing(app),
            "assemble" => actions::raid_assemble(app),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// 扫描结果页
// ---------------------------------------------------------------------------

/// 三栏布局：左（固定宽）、中（弹性）、右（固定宽）。
fn three_pane<S, C, R>(
    ui: &mut Ui,
    [left_w, right_w]: [f32; 2],
    gap: f32,
    h: f32,
    sidebar: S,
    center: C,
    right: R,
) where
    S: FnOnce(&mut Ui),
    C: FnOnce(&mut Ui),
    R: FnOnce(&mut Ui),
{
    let total = ui.available_width();
    let center_w = (total - left_w - right_w - gap * 2.0).max(300.0);
    let left = Rect::from_min_size(ui.cursor().min, Vec2::new(left_w, h));
    let mid = Rect::from_min_size(
        Pos2::new(left.right() + gap, left.top()),
        Vec2::new(center_w, h),
    );
    let right_rect = Rect::from_min_size(
        Pos2::new(mid.right() + gap, left.top()),
        Vec2::new(right_w, h),
    );
    ui.allocate_rect(
        Rect::from_min_max(left.min, Pos2::new(right_rect.right(), left.bottom())),
        Sense::hover(),
    );
    overlay_ui(ui, left, Layout::top_down(Align::Min), sidebar);
    overlay_ui(ui, mid, Layout::top_down(Align::Min), center);
    overlay_ui(ui, right_rect, Layout::top_down(Align::Min), right);
}

/// 搜索和筛选使用同一条工具栏，左右内边距与下方卡片一致。
fn result_toolbar(ui: &mut Ui, pal: &Palette, rect: Rect, draw: impl FnOnce(&mut Ui)) {
    let background = rect.expand2(Vec2::new(0.0, 5.0));
    ui.painter().rect(
        background,
        13,
        pal.card,
        Stroke::new(1.0_f32, pal.border),
        egui::StrokeKind::Inside,
    );
    overlay_ui(
        ui,
        rect.shrink2(Vec2::new(10.0, 0.0)),
        Layout::left_to_right(Align::Center),
        draw,
    );
}

fn filter_summary(ui: &mut Ui, pal: &Palette, filter: &Filter) {
    ui.spacing_mut().item_spacing.y = 5.0;
    let mut field = |title: &str, value: &str| {
        if value.is_empty() {
            return;
        }
        // 长路径和多格式只在提示框内折行，给下方的大小、等级等条件留出空间。
        let mut job = egui::text::LayoutJob::simple(value.to_owned(), font(13.0), pal.text, 240.0);
        job.wrap.max_rows = 4;
        let value = ui.painter().layout_job(job);
        let size = Vec2::new(68.0 + value.size().x, value.size().y);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        ui.painter().text(
            rect.min,
            Align2::LEFT_TOP,
            title,
            font_medium(13.0),
            pal.text_muted,
        );
        ui.painter()
            .galley(rect.min + Vec2::new(68.0, 0.0), value, pal.text);
    };
    field("原目录", filter.folder.trim());
    field("扩展名", filter.ext.trim());
    field("等级", ["", "A", "B", "C", "D"][filter.grade]);
    if filter.assessment > 0 {
        field("结构检查", CHECK_LABELS[filter.assessment]);
    }
    if filter.min > 0 {
        field("最小值", &human(filter.min));
    }
    if filter.max > 0 {
        field("最大值", &human(filter.max));
    }
}

fn result_filter_button(ui: &mut Ui, cx: &Cx, app: &App) -> egui::Response {
    let count = app.filter_count();
    let button = if count == 0 {
        Btn::secondary("筛选").icon(Icon::Filter)
    } else {
        Btn::soft("筛选")
    };
    // 两种状态共用原按钮宽度，应用筛选后左右各留一个图标位。
    let response = button
        .pad(0.0)
        .min_width(76.0)
        .height(36.0)
        .size(12.8)
        .show(ui, cx);
    if count == 0 {
        return response;
    }
    let pal = cx.pal;
    let painter = ui.painter_at(response.rect);
    let inset = Vec2::new(13.0, 0.0);
    cx.assets.paint(
        &painter,
        Icon::Filter,
        response.rect.left_center() + inset,
        15.0,
        pal.primary,
    );
    let badge = response.rect.right_center() - inset;
    painter.circle_filled(badge, 8.5, pal.primary);
    painter.text(
        badge,
        Align2::CENTER_CENTER,
        count,
        font_semi(11.5),
        pal.selection_mark,
    );
    response.on_hover_ui(|ui| filter_summary(ui, pal, &app.list.filter))
}

pub fn results_page(app: &mut App, ui: &mut Ui, cx: &Cx) {
    let pal = cx.pal;
    if app.session.is_none() {
        return;
    }
    let wps = app.wps_mode();
    let rows_data = file_list::current_rows(app, wps);
    let (mode_text, badge, source_text, resumable, review_pending, rows_total) = {
        let s = app.session.as_ref().unwrap();
        let point = s.points.get(&s.mode);
        let complete = point.is_some_and(|p| p.complete);
        let badge = if complete {
            ("已完成", ChipKind::Success)
        } else if point.is_some_and(|p| !p.limit_reached.is_empty()) {
            ("部分结果", ChipKind::Warning)
        } else {
            ("已停止", ChipKind::Warning)
        };
        let name = s
            .src
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let kind = s.src.description();
        let summary = if matches!(s.src.file, core::disk::Disk::Array(_)) {
            format!("{kind}   ·   {}", human(s.src.size))
        } else {
            format!("{name}   ·   {kind}   ·   {}", human(s.src.size))
        };
        let resumable = !complete && s.mode != "quick" && !s.can_continue_batch();
        let review_pending: u64 = s
            .points
            .values()
            .map(|p| (p.regions.len().saturating_sub(p.reviewed)) as u64)
            .sum();
        (
            mode_label(&s.mode),
            badge,
            summary,
            resumable,
            review_pending,
            s.index.rows.len(),
        )
    };
    let full_w = ui.available_width();
    let act: std::cell::Cell<Option<ListAct>> = std::cell::Cell::new(None);
    let tab_change: std::cell::Cell<Option<usize>> = std::cell::Cell::new(None);
    let busy_now = app.busy();

    // ---------------- 顶部标题行 ----------------
    let header_h = 40.0;
    let (hrect, _) = ui.allocate_exact_size(Vec2::new(full_w, header_h), Sense::hover());
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(hrect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            let measure = |label: &str, size: f32, icon: bool| -> f32 {
                let w = ui
                    .painter()
                    .layout_no_wrap(label.to_owned(), font_medium(size), pal.text)
                    .size()
                    .x;
                w + if icon { 22.0 } else { 0.0 } + 28.0
            };
            let mut reserve = 0.0_f32;
            if review_pending > 0 {
                reserve += measure(&format!("补扫受限区域 {review_pending}"), 12.3, true) + 8.0;
            }
            if resumable {
                reserve += measure("继续扫描", 12.3, true) + 8.0;
            }
            reserve += measure("追加扫描", 12.5, true) + 8.0;
            reserve += measure("保存会话", 12.5, true) + 8.0;
            reserve += measure("更换来源", 12.5, true) + 12.0;
            let left_w = (ui.available_width() - reserve).max(160.0);
            ui.allocate_ui_with_layout(
                Vec2::new(left_w, header_h),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let mode_icon = match app.session.as_ref().map(|s| s.mode.as_str()) {
                        Some("quick") => Icon::Quick,
                        Some("free") => Icon::Free,
                        _ => Icon::Layers,
                    };
                    icon_badge(ui, cx, mode_icon, 34.0, pal.primary, pal.primary_soft);
                    text(ui, &mode_text, 20.0, Weight::Semi, pal.text);
                    ui.add_space(2.0);
                    let _ = chip(ui, pal, badge.0, badge.1);
                    ui.add_space(4.0);
                    trunc(ui, &source_text, 12.5, Weight::Regular, pal.text_muted)
                        .on_hover_text(&source_text);
                },
            );
            right_aligned(ui, |ui| {
                if review_pending > 0
                    && Btn::ghost(&format!("补扫受限区域 {review_pending}"))
                        .icon(Icon::Shield)
                        .height(32.0)
                        .size(12.3)
                        .show(ui, cx)
                        .clicked()
                {
                    act.set(Some(ListAct::Review));
                }
                if resumable
                    && Btn::ghost("继续扫描")
                        .icon(Icon::Play)
                        .height(32.0)
                        .size(12.3)
                        .show(ui, cx)
                        .clicked()
                {
                    act.set(Some(ListAct::Resume));
                }
                if Btn::secondary("追加扫描")
                    .icon(Icon::Plus)
                    .height(34.0)
                    .size(12.5)
                    .show(ui, cx)
                    .clicked()
                {
                    act.set(Some(ListAct::AppendScan));
                }
                if Btn::secondary("保存会话")
                    .icon(Icon::Save)
                    .height(34.0)
                    .size(12.5)
                    .show(ui, cx)
                    .clicked()
                {
                    act.set(Some(ListAct::SaveSession));
                }
                if Btn::ghost("更换来源")
                    .icon(Icon::Refresh)
                    .height(34.0)
                    .size(12.5)
                    .show(ui, cx)
                    .clicked()
                {
                    act.set(Some(ListAct::ChangeSource));
                }
            });
        },
    );
    ui.add_space(4.0);

    // ---------------- 工具栏 ----------------
    let tool_h = 40.0;
    let (trect, _) = ui.allocate_exact_size(Vec2::new(full_w, tool_h), Sense::hover());
    result_toolbar(ui, pal, trect, |ui| {
        let search_w = (ui.available_width() - 798.0).max(220.0);
        let resp = input(
            ui,
            cx,
            "result-search",
            &mut app.list.query.search,
            "搜索文件名、曾用名或路径",
            Some(Icon::Search),
            search_w,
            36.0,
        );
        if app.search_focus_request {
            resp.request_focus();
            app.search_focus_request = false;
        }
        if resp.changed() {
            app.list.page = 0;
            app.list.dirty = true;
        }
        if Btn::soft("恢复工具")
            .icon(Icon::Tools)
            .height(36.0)
            .size(12.8)
            .show(ui, cx)
            .clicked()
        {
            act.set(Some(ListAct::Tools));
        }
        if result_filter_button(ui, cx, app).clicked() {
            act.set(Some(ListAct::Filters));
        }
        let scope = app.result_scope();
        let scope_labels = [
            "已删或未知",
            "全部结果",
            "现存文件",
            "完整目录",
            "部分路径",
            "未找到原名",
            "WPS 备份",
            "日志记录",
            "碎片重组",
            "需复核",
        ];
        if let Some(i) = select(ui, cx, "q-scope", scope, &scope_labels, 118.0, 36.0, true) {
            app.set_result_scope(i);
        }
        let order = app.list.query.order;
        let order_labels = [
            "扫描顺序",
            "大小降序",
            "时间降序",
            "名称排序",
            "等级优先",
            "按来源",
        ];
        if let Some(i) = select(ui, cx, "q-order", order, &order_labels, 106.0, 36.0, true) {
            app.list.query.order = i;
            app.list.page = 0;
            app.list.dirty = true;
        }
        let mut only = app.list.query.only;
        checkbox(ui, cx, &mut only, false, Some("只看已选"), true);
        if only != app.list.query.only {
            app.list.query.only = only;
            app.list.page = 0;
            app.list.dirty = true;
        }
        if Btn::link("重置").icon(Icon::Refresh).show(ui, cx).clicked() {
            app.reset_filters();
        }
        right_aligned(ui, |ui| {
            let hits = app.list.ids.len();
            let label = format!("匹配 {hits} / {rows_total} 项");
            let width = ui.available_width().max(0.0);
            let (area, response) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::hover());
            let color = if hits < rows_total {
                pal.primary
            } else {
                pal.text_muted
            };
            paint_text_clipped(
                ui.painter(),
                ui,
                area.shrink2(Vec2::new(8.0, 0.0)),
                &label,
                font_medium(12.5),
                color,
                Align2::RIGHT_CENTER,
            );
            if app.list.present != 0 && scope == SCOPE_RECOVERY {
                response.on_hover_text(format!(
                    "{label}，已隐藏 {} 项现存文件。选择“全部结果”或“现存文件”可查看。",
                    app.list.present
                ));
            } else {
                response.on_hover_text(label);
            }
        });
    });
    ui.add_space(8.0);

    // ---------------- 主区域三栏 ----------------
    let (bar_rect, main_h) = file_list::layout(ui);

    // 左侧：类型/原目录树
    let tree_snapshot: Vec<TreeNode> = app.tree.nodes.clone();
    let folders = app.tree.folders;
    let folder_path = app.tree.folder_path.clone();
    let can_parent = app.tree.can_parent;
    let has_next = app.tree.next_key.is_some();
    let has_prev = !app.tree.boundaries.is_empty();
    let mut seg = if folders { 1usize } else { 0usize };
    let mut include_present = matches!(app.result_scope(), SCOPE_ALL | SCOPE_PRESENT | SCOPE_WPS);
    let mut present_changed = false;
    let mut tree_click: Option<usize> = None;
    let mut tree_toggle: Option<usize> = None;
    let mut parent_click = false;
    let tree_nav: std::cell::Cell<Option<String>> = std::cell::Cell::new(None);
    let mut prev_group = false;
    let mut next_group = false;
    let mut names_click = false;
    let mut ext_choice: Option<usize> = None;
    let ext_options: Vec<String> = if folders {
        let mut set = std::collections::BTreeSet::new();
        // 范围收窄后也保留选中的扩展名，用户仍能看见并取消这一筛选。
        if !app.list.filter.ext.is_empty() {
            set.insert(app.list.filter.ext.to_lowercase());
        }
        if let Some(s) = &app.session {
            for h in &s.index.rows {
                if !h.ext.is_empty() && app.tree.contains(&app.tree.active, h) {
                    set.insert(h.ext.clone());
                    if set.len() > 500 {
                        break;
                    }
                }
            }
        }
        let mut v = vec![String::new()];
        v.extend(set);
        v
    } else {
        Vec::new()
    };
    let cur_ext_idx = {
        let e = app.list.filter.ext.to_lowercase();
        ext_options
            .iter()
            .position(|x| x.eq_ignore_ascii_case(&e))
            .unwrap_or(0)
    };
    let names_enabled = app
        .session
        .as_ref()
        .is_some_and(|s| !s.volumes().is_empty())
        && !busy_now;

    three_pane(
        ui,
        [252.0, 360.0],
        14.0,
        main_h,
        |ui| {
            fill_card(ui, pal, |ui| {
                // 分段：文件类型 / 原目录
                let changed = segmented(
                    ui,
                    cx,
                    "tree-mode",
                    &mut seg,
                    &["文件类型", "原目录"],
                    ui.available_width().min(220.0),
                    34.0,
                );
                if changed && !busy_now {
                    act.set(Some(ListAct::TreeMode(seg)));
                }
                ui.add_space(8.0);
                if folders {
                    // 当前目录面包屑：可点击各祖先路径；过长时折叠中间段，仅保留根、省略号与末尾段。
                    let (crumb, _) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::hover());
                    ui.painter()
                        .rect_filled(crumb, CornerRadius::same(8), pal.bg_soft);
                    cx.assets.paint(
                        ui.painter(),
                        Icon::Folder,
                        Pos2::new(crumb.left() + 15.0, crumb.center().y),
                        14.0,
                        pal.primary,
                    );
                    let text_left = crumb.left() + 27.0;
                    let text_right = crumb.right() - if can_parent { 35.0 } else { 8.0 };
                    let max_w = (text_right - text_left).max(20.0);
                    let seg_font = font_medium(11.4);
                    let seg_w = |s: &str| -> f32 {
                        ui.painter()
                            .layout_no_wrap(s.to_owned(), seg_font.clone(), pal.text)
                            .size()
                            .x
                            + 10.0
                    };
                    let sep_w = 11.0_f32;
                    let normalized = folder_path.trim_matches('/');
                    let mut all: Vec<(String, String)> =
                        vec![("原始目录".to_string(), String::new())];
                    if !normalized.is_empty() {
                        let mut acc = String::new();
                        for part in normalized.split('/').filter(|p| !p.is_empty()) {
                            acc.push_str(part);
                            acc.push('/');
                            all.push((part.to_string(), acc.clone()));
                        }
                    }
                    let total_w: f32 = all.iter().map(|(l, _)| seg_w(l)).sum::<f32>()
                        + sep_w * all.len().saturating_sub(1) as f32;
                    let mut visible: Vec<(String, String, bool)> = Vec::new();
                    if total_w <= max_w || all.len() == 1 {
                        visible.extend(all.iter().map(|(l, p)| (l.clone(), p.clone(), false)));
                    } else {
                        let root = all[0].clone();
                        let ell_w = seg_w("…");
                        let mut chosen: Vec<(String, String)> = Vec::new();
                        let mut used = seg_w(&root.0) + sep_w + ell_w;
                        for (label, path) in all.iter().skip(1).rev() {
                            let w = seg_w(label) + sep_w;
                            if used + w > max_w && !chosen.is_empty() {
                                break;
                            }
                            used += w;
                            chosen.push((label.clone(), path.clone()));
                        }
                        chosen.reverse();
                        let first_idx = chosen
                            .first()
                            .and_then(|(_, p)| all.iter().position(|(_, ap)| ap == p))
                            .unwrap_or(all.len());
                        visible.push((root.0.clone(), root.1.clone(), false));
                        if first_idx > 1 {
                            let hidden = all[first_idx - 1].1.clone();
                            visible.push(("…".to_string(), hidden, true));
                        }
                        for (l, p) in chosen {
                            visible.push((l, p, false));
                        }
                    }
                    let tip_path = |target: &str| -> String {
                        if target.is_empty() {
                            "原始目录（根目录）".to_string()
                        } else {
                            target.trim_end_matches('/').to_string()
                        }
                    };
                    let mut x = text_left;
                    let count = visible.len();
                    for (i, (label, target, ell)) in visible.iter().enumerate() {
                        let remaining = (text_right - x).max(0.0);
                        if remaining < 8.0 {
                            break;
                        }
                        let natural = if *ell { seg_w("…") } else { seg_w(label) };
                        let w = if i + 1 == count {
                            natural.min(remaining)
                        } else {
                            natural
                        };
                        let r = Rect::from_min_size(
                            Pos2::new(x, crumb.top() + 3.0),
                            Vec2::new(w, 24.0),
                        );
                        let is_current = !*ell && *target == folder_path;
                        let clickable = !is_current;
                        let resp = ui.interact(r, Id::new(("crumb-seg", i)), Sense::click());
                        let resp = if clickable {
                            resp.on_hover_cursor(CursorIcon::PointingHand)
                        } else {
                            resp
                        };
                        let hover = animate_bool(
                            ui.ctx(),
                            resp.id.with("h"),
                            clickable && resp.hovered(),
                            0.10,
                            ease_out_cubic,
                        );
                        if hover > 0.005 {
                            ui.painter().rect_filled(
                                r,
                                CornerRadius::same(6),
                                theme::tint_alpha(pal.card, hover),
                            );
                        }
                        let tip = if *ell {
                            format!("跳转到 {}", tip_path(target))
                        } else if is_current {
                            format!("当前目录：{}", tip_path(target))
                        } else {
                            format!("跳转到 {}", tip_path(target))
                        };
                        let resp = resp.on_hover_text(tip);
                        if resp.clicked() && clickable {
                            tree_nav.set(Some(target.clone()));
                        }
                        let tr = Rect::from_min_max(
                            Pos2::new(r.left() + 5.0, r.top()),
                            Pos2::new((r.right() - 5.0).max(r.left() + 5.0), r.bottom()),
                        );
                        paint_text_clipped(
                            ui.painter(),
                            ui,
                            tr,
                            label,
                            if is_current || *ell {
                                font_medium(11.4)
                            } else {
                                font(11.4)
                            },
                            if is_current {
                                pal.primary
                            } else if *ell {
                                pal.text_muted
                            } else {
                                pal.text_soft
                            },
                            Align2::LEFT_CENTER,
                        );
                        x += w;
                        if i + 1 < count {
                            cx.assets.paint(
                                ui.painter(),
                                Icon::ChevronRight,
                                Pos2::new(x + sep_w * 0.5, crumb.center().y),
                                8.0,
                                pal.text_faint,
                            );
                            x += sep_w;
                        }
                    }
                    if can_parent {
                        let back_rect = Rect::from_min_max(
                            Pos2::new(crumb.right() - 31.0, crumb.top() + 2.0),
                            Pos2::new(crumb.right() - 4.0, crumb.bottom() - 2.0),
                        );
                        let clicked = overlay_ui(
                            ui,
                            back_rect,
                            Layout::centered_and_justified(egui::Direction::LeftToRight),
                            |ui| {
                                icon_btn(
                                    ui,
                                    cx,
                                    Icon::ArrowLeft,
                                    "返回上级目录",
                                    26.0,
                                    false,
                                    !busy_now,
                                )
                                .clicked()
                            },
                        );
                        if clicked {
                            parent_click = true;
                        }
                    }
                    ui.add_space(4.0);
                    row(ui, 6.0, |ui| {
                        let opts = std::iter::once("所有扩展名".to_string())
                            .chain(ext_options.iter().skip(1).map(|e| e.to_uppercase()))
                            .collect::<Vec<_>>();
                        let refs: Vec<&str> = opts.iter().map(String::as_str).collect();
                        if let Some(i) = select(
                            ui,
                            cx,
                            "ext-select",
                            cur_ext_idx,
                            &refs,
                            0.0,
                            34.0,
                            !busy_now,
                        ) {
                            ext_choice = Some(i);
                        }
                    });
                    ui.add_space(2.0);
                    let mut inc = include_present;
                    let before_inc = inc;
                    let cb = checkbox(ui, cx, &mut inc, false, Some("包含现存文件"), !busy_now);
                    let changed = cb.changed() || inc != before_inc;
                    let _ =
                        cb.on_hover_text("默认保留已删除或状态未知的候选。勾选可切换到全部结果。");
                    if changed {
                        include_present = inc;
                        present_changed = true;
                    }
                }
                // 树节点列表
                let paged = has_prev || has_next;
                let footer_row = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
                let footer_h = 4.0 + if paged { 2.0 * footer_row } else { footer_row };
                let tree_h = (ui.available_height() - footer_h).max(1.0);
                scroll(ui, "tree-scroll", tree_h, |ui| {
                    for (i, node) in tree_snapshot.iter().enumerate() {
                        let row_rect = ui
                            .allocate_exact_size(
                                Vec2::new(ui.available_width(), 34.0),
                                Sense::hover(),
                            )
                            .0;
                        if !ui.is_rect_visible(row_rect) {
                            continue;
                        }
                        // 先量完整数量，深层目录只压缩缩进和标题，保留勾选及导航区域。
                        let count_color = if node.active {
                            pal.primary
                        } else {
                            pal.text_muted
                        };
                        let count = ui.painter().layout_no_wrap(
                            node.totals.count.to_string(),
                            font_medium(12.2),
                            count_color,
                        );
                        let count_x = row_rect.right() - 10.0 - count.size().x;
                        let text_right = count_x - 8.0;
                        let max_indent = (text_right - row_rect.left() - 112.0).max(0.0);
                        let indent = (f32::from(node.depth) * 16.0).min(max_indent);
                        // 选中/悬停底色必须先于箭头、勾选框绘制，否则会盖住左侧控件。
                        let hovered =
                            ui.rect_contains_pointer(row_rect) && !busy_now && !node.active;
                        let hover_t = animate_bool(
                            ui.ctx(),
                            Id::new(("tree-hover", i)),
                            hovered,
                            0.10,
                            ease_out_cubic,
                        );
                        if node.active {
                            ui.painter().rect_filled(
                                row_rect,
                                CornerRadius::same(9),
                                pal.primary_soft,
                            );
                        } else if hover_t > 0.005 {
                            ui.painter().rect_filled(
                                row_rect,
                                CornerRadius::same(9),
                                theme::tint_alpha(pal.bg_soft, hover_t),
                            );
                        }
                        // 展开/折叠箭头
                        let mut label_x = row_rect.left() + 6.0;
                        if node.expandable {
                            let cr = Rect::from_min_size(
                                Pos2::new(label_x + indent, row_rect.center().y - 8.0),
                                Vec2::splat(16.0),
                            );
                            let arrow_resp =
                                ui.interact(cr, Id::new(("tree-arrow", i)), Sense::click());
                            let icon = if node.expanded {
                                Icon::ChevronDown
                            } else {
                                Icon::ChevronRight
                            };
                            cx.assets.paint(
                                ui.painter(),
                                icon,
                                cr.center(),
                                12.0,
                                if node.active {
                                    pal.primary
                                } else {
                                    pal.text_muted
                                },
                            );
                            if arrow_resp.clicked() && !busy_now {
                                tree_click = Some(i);
                            }
                            label_x += 18.0;
                        } else {
                            label_x += 2.0;
                        }
                        // 勾选框
                        let cb_rect = Rect::from_min_size(
                            Pos2::new(label_x + indent, row_rect.top()),
                            Vec2::new(24.0, 34.0),
                        );
                        let mut on =
                            node.totals.count > 0 && node.totals.checked == node.totals.count;
                        let partial =
                            node.totals.checked > 0 && node.totals.checked < node.totals.count;
                        let cb_enabled = node.totals.count > 0 && !busy_now;
                        let cb = checkbox_rect(
                            ui,
                            cx,
                            cb_rect,
                            ("tree-cb", i),
                            &mut on,
                            partial,
                            cb_enabled,
                        );
                        cb.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::Checkbox,
                                cb_enabled && ui.is_enabled(),
                                on,
                                &node.title,
                            )
                        });
                        if cb.clicked() && cb_enabled {
                            tree_toggle = Some(i);
                        }
                        let (icon, tint) = match &node.branch {
                            Branch::All => (Icon::Layers, pal.primary),
                            Branch::Group(idx) => Icon::for_group(*idx, pal),
                            Branch::Extension(ext) => {
                                let icon = Icon::for_ext(ext);
                                (icon, icon.file_tint(pal))
                            }
                            Branch::Folder(_) if node.expanded => (Icon::FolderOpen, pal.warning),
                            Branch::Folder(_) => (Icon::Folder, pal.warning),
                            Branch::Partial => (Icon::Partition, pal.text_muted),
                            Branch::Unknown => (Icon::FileGeneric, pal.text_muted),
                            Branch::Present => (Icon::File, pal.success),
                            Branch::Wps => (Icon::Wps, pal.primary),
                            Branch::Journal => (Icon::Logs, pal.accent),
                            Branch::Fragment => (Icon::Stack, pal.accent),
                        };
                        // 图标与名称共用筛选入口，勾选框独立切换整组。
                        let label_rect = Rect::from_min_max(cb_rect.right_top(), row_rect.max);
                        let response =
                            ui.interact(label_rect, Id::new(("tree-label", i)), Sense::click());
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::SelectableLabel,
                                !busy_now && ui.is_enabled(),
                                node.active,
                                &node.title,
                            )
                        });
                        if response.has_focus() && !busy_now {
                            ui.painter().rect_stroke(
                                label_rect,
                                6,
                                egui::Stroke::new(1.5_f32, pal.primary),
                                egui::StrokeKind::Inside,
                            );
                        }
                        if !busy_now && response.clicked() {
                            tree_click = Some(i);
                        }
                        let response = if busy_now {
                            response
                        } else {
                            response.on_hover_cursor(CursorIcon::PointingHand)
                        };
                        if let Branch::Folder(path) = &node.branch {
                            if !path.is_empty() {
                                response.on_hover_text(path.trim_end_matches('/'));
                            }
                        }
                        cx.assets.paint(
                            ui.painter(),
                            icon,
                            label_rect.left_center() + Vec2::new(11.0, 0.0),
                            16.0,
                            if node.active { pal.primary } else { tint },
                        );
                        let text_rect = Rect::from_min_max(
                            Pos2::new(label_rect.left() + 25.0, row_rect.top()),
                            Pos2::new(text_right, row_rect.bottom()),
                        );
                        paint_text_clipped(
                            ui.painter(),
                            ui,
                            text_rect,
                            &node.title,
                            if node.active {
                                font_medium(12.8)
                            } else {
                                font(12.8)
                            },
                            if node.active {
                                pal.primary
                            } else {
                                pal.text_soft
                            },
                            Align2::LEFT_CENTER,
                        );
                        ui.painter().galley(
                            Pos2::new(count_x, row_rect.center().y - count.size().y * 0.5),
                            count,
                            count_color,
                        );
                    }
                });
                // 提示与中栏的选择操作对齐。仅在存在相邻分组时占用分页行。
                ui.add_space(4.0);
                if paged {
                    row(ui, 4.0, |ui| {
                        prev_group = Btn::ghost("上一组")
                            .icon(Icon::ChevronLeft)
                            .height(28.0)
                            .size(11.8)
                            .pad(6.0)
                            .enabled(has_prev && !busy_now)
                            .show(ui, cx)
                            .clicked();
                        next_group = right_aligned(ui, |ui| {
                            Btn::ghost("下一组")
                                .trailing(Icon::ChevronRight)
                                .height(28.0)
                                .size(11.8)
                                .pad(6.0)
                                .enabled(has_next && !busy_now)
                                .show(ui, cx)
                                .clicked()
                        });
                    });
                }
                row(ui, 5.0, |ui| {
                    let _ = icon(ui, cx, Icon::Info, 14.0, pal.text_muted);
                    text(
                        ui,
                        "勾选整组可跨页选择",
                        11.5,
                        Weight::Regular,
                        pal.text_muted,
                    );
                    if folders {
                        names_click = right_aligned(ui, |ui| {
                            Btn::soft("补找原名")
                                .icon(Icon::Search)
                                .height(30.0)
                                .size(12.0)
                                .pad(5.0)
                                .enabled(names_enabled)
                                .show(ui, cx)
                                .clicked()
                        });
                    }
                });
            });
        },
        |ui| {
            if let Some(action) = file_list::show(ui, cx, app, &rows_data, rows_total, wps) {
                act.set(Some(action));
            }
        },
        |ui| {
            fill_card(ui, pal, |ui| {
                let (tab, action) = preview::show(app, ui, cx);
                if tab != app.preview.tab {
                    tab_change.set(Some(tab));
                }
                if let Some(action) = action {
                    act.set(Some(action));
                }
            });
        },
    );
    if let Some(action) = file_list::footer(ui, cx, app, bar_rect, wps) {
        act.set(Some(action));
    }

    // ---------------- 应用列表动作 ----------------
    if let Some(i) = tree_click {
        if !busy_now {
            actions::tree_choose(app, i);
        }
    }
    if let Some(i) = tree_toggle {
        if !busy_now {
            actions::tree_toggle(app, i);
        }
    }
    if let Some(i) = ext_choice {
        if i == 0 {
            app.list.filter.ext.clear();
        } else if let Some(e) = ext_options.get(i) {
            app.list.filter.ext = e.clone();
        }
        app.list.page = 0;
        app.list.dirty = true;
    }
    if parent_click {
        app.tree.go_parent();
        app.list.page = 0;
        app.list.dirty = true;
    }
    if let Some(path) = tree_nav.take() {
        app.tree.go_to(&path);
        app.list.page = 0;
        app.list.dirty = true;
    }
    if present_changed {
        app.set_result_scope(if include_present {
            SCOPE_ALL
        } else {
            SCOPE_RECOVERY
        });
    }
    if prev_group {
        app.tree.prev_group();
        app.list.dirty = true;
    }
    if next_group {
        app.tree.next_group();
        app.list.dirty = true;
    }
    if names_click {
        actions::start_names(app, true);
    }
    if let Some(t) = tab_change.get() {
        app.preview.tab = t;
    }
    if let Some(a) = act.get() {
        actions::list_action(app, a);
    }
}

#[derive(Clone, Copy)]
pub enum ListAct {
    Resume,
    Restart,
    Review,
    Fragments,
    AppendScan,
    SaveSession,
    LoadSession,
    ChangeSource,
    Tools,
    Filters,
    TreeMode(usize),
    ToggleRow(usize),
    FocusRow(usize),
    SelectAllFiltered,
    ClearSelection,
    PagePrev,
    PageNext,
    Alias,
    Related,
    SaveSingle,
    Recover,
    Report,
    Assess,
    Batch,
}

// ---------------------------------------------------------------------------
// WPS 历史备份页
// ---------------------------------------------------------------------------

pub fn wps_page(app: &mut App, ui: &mut Ui, cx: &Cx) {
    let pal = cx.pal;
    if app.session.is_none() {
        return;
    }
    let rows_data = file_list::current_rows(app, true);
    let (path_text, rows_total, groups_count) = {
        let s = app.session.as_ref().unwrap();
        (
            s.src.path.display().to_string(),
            s.index.rows.len(),
            app.wps_groups.len(),
        )
    };
    let checked = app.list.checked;
    let full_w = ui.available_width();
    let mut act: Option<ListAct> = None;
    let mut wps_act: Option<WpsAct> = None;

    // 标题
    row(ui, 10.0, |ui| {
        text(ui, "WPS 历史备份", 20.0, Weight::Semi, pal.text);
        text(
            ui,
            format!("{} 组    ·    {} 份", groups_count, rows_total),
            12.3,
            Weight::Regular,
            pal.text_muted,
        );
        right_aligned(ui, |ui| {
            if Btn::ghost("更换来源")
                .icon(Icon::Refresh)
                .height(34.0)
                .size(12.5)
                .show(ui, cx)
                .clicked()
            {
                act = Some(ListAct::ChangeSource);
            }
            if Btn::secondary("载入会话")
                .icon(Icon::FolderOpen)
                .height(34.0)
                .size(12.5)
                .show(ui, cx)
                .clicked()
            {
                act = Some(ListAct::LoadSession);
            }
        });
    });
    ui.add_space(6.0);

    // 备份目录条
    let dir_rect = ui
        .allocate_exact_size(Vec2::new(full_w, 74.0), Sense::hover())
        .0;
    {
        let p = ui.painter().clone();
        p.add(theme::shadow(6, 20, pal.shadow_soft).as_shape(dir_rect, CornerRadius::same(14)));
        p.rect_filled(dir_rect, CornerRadius::same(14), pal.card);
        p.rect_stroke(
            dir_rect,
            CornerRadius::same(14),
            Stroke::new(1.0_f32, pal.border),
            egui::StrokeKind::Inside,
        );
    }
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(dir_rect.shrink2(Vec2::new(16.0, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            let _ = icon_badge(ui, cx, Icon::Wps, 38.0, pal.primary, pal.primary_soft);
            ui.add_space(6.0);
            let left_w = (ui.available_width() - 316.0).max(120.0);
            ui.allocate_ui_with_layout(
                Vec2::new(left_w, 42.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    text(ui, "备份目录", 11.5, Weight::Regular, pal.text_muted);
                    path_label_w(ui, &path_text, 13.0, Weight::Medium, pal.text, left_w)
                        .on_hover_text(&path_text);
                },
            );
            right_aligned(ui, |ui| {
                if Btn::ghost("刷新")
                    .icon(Icon::Refresh)
                    .height(34.0)
                    .size(12.4)
                    .enabled(!app.busy())
                    .show(ui, cx)
                    .clicked()
                {
                    wps_act = Some(WpsAct::Reload);
                }
                if Btn::secondary("选择备份目录")
                    .icon(Icon::FolderOpen)
                    .height(34.0)
                    .size(12.4)
                    .enabled(!app.busy())
                    .show(ui, cx)
                    .clicked()
                {
                    wps_act = Some(WpsAct::Folder);
                }
                if Btn::secondary("当前用户")
                    .icon(Icon::User)
                    .height(34.0)
                    .size(12.4)
                    .enabled(!app.busy())
                    .show(ui, cx)
                    .clicked()
                {
                    wps_act = Some(WpsAct::Local);
                }
            });
        },
    );
    ui.add_space(10.0);

    // 工具栏
    let tool_rect = ui
        .allocate_exact_size(Vec2::new(full_w, 40.0), Sense::hover())
        .0;
    result_toolbar(ui, pal, tool_rect, |ui| {
        // 预留右侧筛选与操作按钮宽度，避免窄窗口下与搜索框重叠
        let search_w = (ui.available_width() - 710.0).max(160.0);
        let resp = input(
            ui,
            cx,
            "wps-search",
            &mut app.list.query.search,
            "搜索文件名、曾用名或路径",
            Some(Icon::Search),
            search_w,
            36.0,
        );
        if resp.changed() {
            app.list.page = 0;
            app.list.dirty = true;
        }
        let kind = app.list.query.kind;
        let kind_labels: Vec<&str> = formats::GROUPS.iter().map(|p| p.0).collect();
        if let Some(i) = select(ui, cx, "wps-kind", kind, &kind_labels, 104.0, 36.0, true) {
            app.list.query.kind = i;
            app.list.page = 0;
            app.list.dirty = true;
        }
        let period = app.list.query.period;
        let period_labels = ["全部时间", "最近 24 小时", "最近 7 天", "最近 30 天"];
        if let Some(i) = select(
            ui,
            cx,
            "wps-period",
            period,
            &period_labels,
            104.0,
            36.0,
            true,
        ) {
            app.list.query.period = i;
            app.list.page = 0;
            app.list.dirty = true;
        }
        let mut multiple = app.list.query.multiple;
        checkbox(ui, cx, &mut multiple, false, Some("仅多版本"), true);
        if multiple != app.list.query.multiple {
            app.list.query.multiple = multiple;
            app.list.page = 0;
            app.list.dirty = true;
        }
        let same_on = app.list.same.is_some();
        let same_btn = Btn::new(
            if same_on {
                "全部版本"
            } else {
                "查看同名版本"
            },
            if same_on {
                BtnKind::Soft
            } else {
                BtnKind::Ghost
            },
        )
        .height(32.0)
        .size(12.4)
        .enabled(app.list.focus.is_some() || same_on)
        .show(ui, cx);
        if same_btn.clicked() {
            wps_act = Some(WpsAct::Same);
        }
        right_aligned(ui, |ui| {
            if Btn::secondary("对比两版")
                .icon(Icon::Compare)
                .height(34.0)
                .size(12.5)
                .enabled(checked == 2 && !app.busy())
                .show(ui, cx)
                .clicked()
            {
                wps_act = Some(WpsAct::Compare);
            }
            if Btn::secondary("每组勾选最新")
                .icon(Icon::Check)
                .height(34.0)
                .size(12.5)
                .enabled(!app.list.ids.is_empty() && !app.busy())
                .show(ui, cx)
                .clicked()
            {
                wps_act = Some(WpsAct::Latest);
            }
        });
    });
    ui.add_space(8.0);

    // 主区域
    let (bar_rect, main_h) = file_list::layout(ui);
    let total_w = ui.available_width();
    let list_w = (total_w - 360.0 - 14.0).max(360.0);
    let list_rect = Rect::from_min_size(ui.cursor().min, Vec2::new(list_w, main_h));
    let prev_rect = Rect::from_min_size(
        Pos2::new(list_rect.right() + 14.0, list_rect.top()),
        Vec2::new(360.0, main_h),
    );
    ui.allocate_rect(
        Rect::from_min_max(
            list_rect.min,
            Pos2::new(prev_rect.right(), list_rect.bottom()),
        ),
        Sense::hover(),
    );
    overlay_ui(ui, list_rect, Layout::top_down(Align::Min), |ui| {
        if let Some(action) = file_list::show(ui, cx, app, &rows_data, rows_total, true) {
            act = Some(action);
        }
    });
    overlay_ui(ui, prev_rect, Layout::top_down(Align::Min), |ui| {
        fill_card(ui, pal, |ui| {
            let (tab, action) = preview::show(app, ui, cx);
            app.preview.tab = tab;
            if let Some(action) = action {
                act = Some(action);
            }
        });
    });

    if let Some(action) = file_list::footer(ui, cx, app, bar_rect, true) {
        act = Some(action);
    }
    if let Some(w) = wps_act {
        actions::wps_action(app, w);
    }
    if let Some(a) = act {
        actions::list_action(app, a);
    }
}

#[derive(Clone, Copy)]
pub enum WpsAct {
    Local,
    Folder,
    Reload,
    Same,
    Compare,
    Latest,
}

// ---------------------------------------------------------------------------
// 校验恢复结果页
// ---------------------------------------------------------------------------

fn verify_detail(item: &jiyi_app::files::verify::Checked, display: bool) -> String {
    // 窗口用单独的控件展示路径与说明，复制时保留完整的纯文本内容。
    let mut body = if display {
        String::new()
    } else {
        format!(
            "{}\n{}\n\n{}",
            core::clean(&item.expected.path),
            verify_state_label(item.state),
            verify_advice(item.state)
        )
    };
    for (title, expected, actual) in [
        ("SHA-256", &item.expected.sha256, &item.sha256),
        ("SM3", &item.expected.sm3, &item.sm3),
    ] {
        if expected.is_empty() {
            continue;
        }
        let outcome = if actual.is_empty() {
            "未读取"
        } else if expected == actual {
            "一致"
        } else {
            "不一致"
        };
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body += &format!("{title}  ·  {outcome}");
        for (label, digest) in [("清单", expected), ("当前", actual)] {
            if digest.is_empty() {
                continue;
            }
            if display && digest.len() == 64 && digest.is_ascii() {
                let (first, second) = digest.split_at(32);
                if actual == expected {
                    body += &format!("\n{first}\n{second}");
                    break;
                }
                body += &format!("\n{label}  {first}\n\u{3000}\u{3000}  {second}");
            } else {
                body += &format!("\n{label}    {digest}");
            }
        }
    }
    body
}

pub fn verify_page(app: &mut App, ui: &mut Ui, cx: &Cx) {
    let pal = cx.pal;
    let full_w = ui.available_width();
    let mut act: Option<VerifyAct> = None;

    // 顶部标题
    row(ui, 10.0, |ui| {
        text(ui, "校验恢复结果", 20.0, Weight::Semi, pal.text);
        right_aligned(ui, |ui| {
            let back = if app.wps_mode() {
                "返回 WPS 历史备份"
            } else if app.session.is_some() && app.in_results {
                "返回扫描结果"
            } else {
                "返回磁盘恢复"
            };
            if Btn::ghost(back)
                .icon(Icon::ArrowLeft)
                .height(34.0)
                .size(12.5)
                .enabled(!app.verify.running && !app.busy())
                .show(ui, cx)
                .clicked()
            {
                act = Some(VerifyAct::Back);
            }
        });
    });
    ui.add_space(8.0);

    if let Some(msg) = &app.verify.message {
        let y = 30.0;
        let (r, _) = ui.allocate_exact_size(Vec2::new(full_w, y), Sense::hover());
        ui.painter()
            .rect_filled(r, CornerRadius::same(10), pal.warning_soft);
        cx.assets.paint(
            ui.painter(),
            Icon::AlertTriangle,
            Pos2::new(r.left() + 18.0, r.center().y),
            15.0,
            pal.warning,
        );
        paint_text_clipped(
            ui.painter(),
            ui,
            Rect::from_min_max(
                Pos2::new(r.left() + 34.0, r.top()),
                Pos2::new(r.right() - 10.0, r.bottom()),
            ),
            msg,
            font(12.0),
            pal.warning,
            Align2::LEFT_CENTER,
        );
        ui.add_space(8.0);
    }

    if app.verify.plan.is_none() {
        // 引导卡片
        let origin = ui.cursor().min;
        let avail = ui.available_size();
        let card_w = 760.0_f32.min(avail.x);
        let card_h = 420.0_f32.min(avail.y - 8.0);
        let rect = Rect::from_center_size(
            Pos2::new(origin.x + avail.x * 0.5, origin.y + avail.y * 0.5 - 10.0),
            Vec2::new(card_w, card_h),
        );
        ui.allocate_rect(rect, Sense::hover());
        ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            fill_card(ui, pal, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(28.0);
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(92.0), Sense::hover());
                    ui.painter()
                        .circle_filled(r.center(), 46.0, pal.primary_soft);
                    ui.painter().circle_stroke(
                        r.center(),
                        45.0,
                        Stroke::new(1.0_f32, theme::tint_alpha(pal.primary, 0.25)),
                    );
                    cx.assets
                        .paint(ui.painter(), Icon::Shield, r.center(), 42.0, pal.primary);
                    ui.add_space(18.0);
                    text(ui, "核对恢复后的文件", 23.0, Weight::Semi, pal.text);
                    ui.add_space(8.0);
                    text(
                        ui,
                        "选择恢复目录或其中的 manifest.json，逐项核对 SHA-256 和 SM3 摘要",
                        13.0,
                        Weight::Regular,
                        pal.text_muted,
                    );
                    ui.add_space(22.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(348.0, 42.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            if Btn::primary("选择恢复目录")
                                .icon(Icon::FolderOpen)
                                .height(42.0)
                                .size(13.8)
                                .min_width(176.0)
                                .show(ui, cx)
                                .clicked()
                            {
                                act = Some(VerifyAct::PickFolder);
                            }
                            if Btn::secondary("选择清单文件")
                                .icon(Icon::FileText)
                                .height(42.0)
                                .size(13.8)
                                .min_width(162.0)
                                .show(ui, cx)
                                .clicked()
                            {
                                act = Some(VerifyAct::PickFile);
                            }
                        },
                    );
                    ui.add_space(18.0);
                    text(
                        ui,
                        "仅读取清单、恢复副本和 Office 修复材料，无需连接原盘",
                        12.0,
                        Weight::Regular,
                        pal.text_faint,
                    );
                });
            });
        });
    } else {
        let plan = app.verify.plan.unwrap();
        let path_text = app
            .verify
            .path
            .as_ref()
            .map(|p| core::clean(&p.to_string_lossy()))
            .unwrap_or_default();
        // 路径卡
        let rect_w = full_w;
        let (pr, _) = ui.allocate_exact_size(Vec2::new(rect_w, 78.0), Sense::hover());
        {
            let p = ui.painter().clone();
            p.add(theme::shadow(6, 20, pal.shadow_soft).as_shape(pr, CornerRadius::same(14)));
            p.rect_filled(pr, CornerRadius::same(14), pal.card);
            p.rect_stroke(
                pr,
                CornerRadius::same(14),
                Stroke::new(1.0_f32, pal.border),
                egui::StrokeKind::Inside,
            );
        }
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(pr.shrink2(Vec2::new(16.0, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                let _ = icon_badge(ui, cx, Icon::Shield, 38.0, pal.primary, pal.primary_soft);
                ui.add_space(6.0);
                let left_w = (ui.available_width() - 372.0).max(120.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(left_w, 42.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        path_label_w(ui, &path_text, 13.5, Weight::Semi, pal.text, left_w)
                            .on_hover_text(&path_text);
                        trunc(
                            ui,
                            format!(
                                "{} 份副本    ·    {} 份修复材料    ·    {} 项恢复失败",
                                plan.total.saturating_sub(plan.streams + plan.failed),
                                plan.streams,
                                plan.failed
                            ),
                            12.0,
                            Weight::Regular,
                            pal.text_muted,
                        );
                    },
                );
                right_aligned(ui, |ui| {
                    let start_label = if app.verify.started {
                        "重新校验"
                    } else {
                        "开始校验"
                    };
                    if Btn::primary(start_label)
                        .icon(if app.verify.started {
                            Icon::Refresh
                        } else {
                            Icon::Play
                        })
                        .height(38.0)
                        .size(13.3)
                        .enabled(!app.verify.running && !app.busy())
                        .show(ui, cx)
                        .clicked()
                    {
                        act = Some(VerifyAct::Start);
                    }
                    if Btn::secondary("选择清单文件")
                        .height(34.0)
                        .size(12.4)
                        .enabled(!app.verify.running)
                        .show(ui, cx)
                        .clicked()
                    {
                        act = Some(VerifyAct::PickFile);
                    }
                    if Btn::ghost("重新选择")
                        .icon(Icon::FolderOpen)
                        .height(34.0)
                        .size(12.4)
                        .enabled(!app.verify.running)
                        .show(ui, cx)
                        .clicked()
                    {
                        act = Some(VerifyAct::PickFolder);
                    }
                });
            },
        );
        ui.add_space(12.0);

        if app.verify.dirty {
            app.verify.recompute();
        }
        let r = &app.verify.report;
        let running = app.verify.running;
        let started = app.verify.started && !running;
        let checked = if running {
            (core::progress().0 as usize).min(plan.total)
        } else if started {
            r.total()
        } else {
            0
        };
        let (caption, cap_kind) = if running {
            ("正在校验", ChipKind::Primary)
        } else if !started {
            ("待校验", ChipKind::Neutral)
        } else if r.stopped {
            ("已停止", ChipKind::Warning)
        } else if checked == 0 {
            ("暂无记录", ChipKind::Neutral)
        } else if app.verify.issues() > 0 {
            ("发现异常", ChipKind::Warning)
        } else if plan.conflicts > 0 {
            ("数据区重叠", ChipKind::Warning)
        } else if plan.interrupted {
            ("已有副本通过", ChipKind::Success)
        } else {
            ("副本摘要一致", ChipKind::Success)
        };
        let other_color = gradient_mix(pal.primary, pal.danger, 0.5);
        let stats = [
            ("通过", r.passed, pal.success),
            ("摘要不符", r.changed, pal.danger),
            ("文件缺失", r.missing, pal.warning),
            ("其他异常", r.failed + r.unreadable, other_color),
        ];
        let state_color = |state| match state {
            VerifyItemState::Passed => pal.success,
            VerifyItemState::Changed => pal.danger,
            VerifyItemState::Missing => pal.warning,
            VerifyItemState::Unreadable | VerifyItemState::Failed => other_color,
        };
        let mut notes = Vec::new();
        if plan.interrupted {
            notes.push("原恢复任务提前停止，仅核对清单中已记录的项目。".to_string());
        }
        if started && r.stopped {
            notes.push(format!(
                "本次已核对 {checked} / {} 项。点击重新校验可检查全部记录。",
                plan.total
            ));
        }
        if started && checked > r.items.len() {
            notes.push(format!(
                "已统计全部已核对项目，内存中仅保留 {} 项详情。",
                r.items.len()
            ));
        }
        // 概要卡
        card_frame(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            row(ui, 12.0, |ui| {
                let _ = chip(ui, pal, caption, cap_kind);
                stat_block(ui, pal, "已核对", &checked.to_string(), pal.text);
                for (label, count, color) in stats {
                    ui.add_space(16.0);
                    let value = if started {
                        count.to_string()
                    } else {
                        "—".into()
                    };
                    let tint = if started && count > 0 {
                        color
                    } else {
                        pal.text_muted
                    };
                    stat_block(ui, pal, label, &value, tint);
                }
                right_aligned(ui, |ui| {
                    if let Some(p) = &app.verify.path {
                        let dir = p
                            .parent()
                            .map(|d| d.to_path_buf())
                            .unwrap_or_else(|| p.clone());
                        if Btn::ghost("打开恢复目录")
                            .icon(Icon::External)
                            .height(32.0)
                            .size(12.3)
                            .show(ui, cx)
                            .clicked()
                        {
                            act = Some(VerifyAct::OpenDir(dir));
                        }
                    }
                });
            });
            if !notes.is_empty() {
                ui.add_space(4.0);
                text(ui, notes.join("  "), 11.8, Weight::Regular, pal.warning);
            }
            if started || running {
                ui.add_space(8.0);
                let (bar, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 8.0), Sense::hover());
                let total = plan.total.max(1) as f32;
                if running {
                    progress_bar(
                        ui.painter(),
                        bar,
                        checked as f32 / total,
                        pal,
                        cx.time,
                        false,
                    );
                } else {
                    // 以整份清单为分母。中途停止时，尚未校验的部分保留轨道底色。
                    let corners = CornerRadius::same(4);
                    ui.painter().rect_filled(bar, corners, pal.bg_soft2);
                    let mut left = bar.left();
                    let mut cumulative = 0;
                    for (_, count, color) in stats {
                        if count == 0 {
                            continue;
                        }
                        cumulative += count;
                        let right = bar.left() + bar.width() * (cumulative as f32 / total);
                        let segment = Rect::from_min_max(
                            Pos2::new(left, bar.top()),
                            Pos2::new(right, bar.bottom()),
                        );
                        ui.painter()
                            .with_clip_rect(segment.intersect(ui.clip_rect()))
                            .rect_filled(bar, corners, color);
                        left = right;
                    }
                }
            }
        });
        ui.add_space(12.0);

        // 结果区
        let list_h = ui.available_height();
        let list_w = (full_w - 392.0 - 14.0).max(380.0);
        let left_rect = Rect::from_min_size(ui.cursor().min, Vec2::new(list_w, list_h));
        let right_rect = Rect::from_min_size(
            Pos2::new(left_rect.right() + 14.0, left_rect.top()),
            Vec2::new(392.0, list_h),
        );
        ui.allocate_rect(
            Rect::from_min_max(
                left_rect.min,
                Pos2::new(right_rect.right(), left_rect.bottom()),
            ),
            Sense::hover(),
        );
        let item_count = if started { app.verify.ids.len() } else { 0 };
        let pages = item_count.div_ceil(PAGE_SIZE).max(1);
        let page = app.verify.page.min(pages - 1);
        let offset = page * PAGE_SIZE;
        let shown = &app.verify.ids[offset..(offset + PAGE_SIZE).min(item_count)];
        let focus_item = app.verify.focus.filter(|i| shown.contains(i));
        let mut clicked_item: Option<usize> = None;
        let mut search_changed = false;

        ui.scope_builder(UiBuilder::new().max_rect(left_rect), |ui| {
            fill_card(ui, pal, |ui| {
                row(ui, 8.0, |ui| {
                    let w = (ui.available_width() - 128.0).max(120.0);
                    let resp = input(
                        ui,
                        cx,
                        "verify-search",
                        &mut app.verify.search,
                        "搜索文件名或相对路径",
                        Some(Icon::Search),
                        w,
                        34.0,
                    );
                    if resp.changed() {
                        search_changed = true;
                    }
                    let mut filter = app.verify.filter;
                    let labels = [
                        "全部项目",
                        "仅看异常",
                        "通过",
                        "摘要不符",
                        "文件缺失",
                        "无法读取",
                        "恢复失败",
                        "修复材料",
                    ];
                    if let Some(i) =
                        select(ui, cx, "verify-filter", filter, &labels, 118.0, 34.0, true)
                    {
                        filter = i;
                        if filter != app.verify.filter {
                            app.verify.filter = filter;
                            app.verify.dirty = true;
                        }
                    }
                });
                ui.add_space(4.0);
                // 统一表头和行的坐标，给文件名、相对目录和带单位的大小留出独立空间。
                let (head_rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::hover());
                let name_x = head_rect.left() + 48.0;
                let kind_x = head_rect.right() - 258.0;
                let size_x = head_rect.right() - 110.0;
                let state_x = head_rect.right() - 48.0;
                let p = ui.painter().clone();
                for (label, x, align) in [
                    ("文件名与相对目录", name_x, Align2::LEFT_CENTER),
                    ("类别", kind_x, Align2::LEFT_CENTER),
                    ("大小", size_x, Align2::RIGHT_CENTER),
                    ("状态", state_x, Align2::CENTER_CENTER),
                ] {
                    p.text(
                        Pos2::new(x, head_rect.center().y),
                        align,
                        label,
                        font_medium(12.0),
                        pal.text_muted,
                    );
                }
                soft_separator(ui, pal);
                // fill_card 已扣去两侧边框和内边距。剩余高度需留出行间距、间隙和翻页行。
                let footer_h = ui.spacing().interact_size.y.max(30.0);
                let list_h =
                    (ui.available_height() - ui.spacing().item_spacing.y - 4.0 - footer_h).max(1.0);
                scroll(ui, ("verify-scroll", page), list_h, |ui| {
                    if shown.is_empty() {
                        let (title, hint) = if running {
                            ("正在校验", "正在读取副本并核对摘要")
                        } else if !started {
                            ("点击开始校验", "逐项检查文件副本")
                        } else if checked == 0 && r.stopped {
                            ("已停止，尚未核对完第一项", "点击重新校验可检查全部记录")
                        } else if checked == 0 {
                            ("没有可核对的记录", "请选择包含恢复文件的清单")
                        } else {
                            ("没有匹配的项目", "调整搜索或筛选条件")
                        };
                        empty_state_centered(ui, cx, list_h - 8.0, Icon::Shield, title, hint);
                        return;
                    }
                    for &i in shown {
                        let item = &r.items[i];
                        let path = core::clean(&item.expected.path);
                        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path.as_str()));
                        let kind = if path.starts_with("salvage/") {
                            "修复材料"
                        } else {
                            "文件副本"
                        };
                        let (r, resp) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 50.0),
                            Sense::click(),
                        );
                        let resp = resp
                            .on_hover_text(&path)
                            .on_hover_cursor(CursorIcon::PointingHand);
                        let focused = focus_item == Some(i);
                        let hover_t = animate_bool(
                            ui.ctx(),
                            resp.id.with("h"),
                            resp.hovered() || focused,
                            0.12,
                            ease_out_cubic,
                        );
                        let p = ui.painter().clone();
                        if focused {
                            p.rect_filled(r, CornerRadius::same(10), pal.card_active);
                            p.rect_stroke(
                                r,
                                CornerRadius::same(10),
                                Stroke::new(1.0_f32, theme::tint_alpha(pal.primary, 0.32)),
                                egui::StrokeKind::Inside,
                            );
                        } else if hover_t > 0.005 {
                            p.rect_filled(
                                r,
                                CornerRadius::same(10),
                                theme::tint_alpha(pal.bg_soft, hover_t),
                            );
                        }
                        let icon = Icon::for_ext(&core::extension(name));
                        let tint = icon.file_tint(pal);
                        let tile = Rect::from_center_size(
                            Pos2::new(r.left() + 24.0, r.center().y),
                            Vec2::splat(30.0),
                        );
                        p.rect_filled(tile, CornerRadius::same(8), theme::tint_alpha(tint, 0.12));
                        cx.assets.paint(&p, icon, tile.center(), 17.0, tint);
                        let mut name_rect = Rect::from_min_max(
                            Pos2::new(name_x, r.top()),
                            Pos2::new(kind_x - 12.0, r.bottom()),
                        );
                        if !parent.is_empty() {
                            let mut dir_rect = name_rect;
                            dir_rect.min.y = r.center().y - 4.0;
                            name_rect.max.y = r.center().y + 5.0;
                            paint_path_clipped(
                                &p,
                                ui,
                                dir_rect,
                                parent,
                                font(11.8),
                                pal.text_muted,
                                Align2::LEFT_CENTER,
                            );
                        }
                        paint_path_clipped(
                            &p,
                            ui,
                            name_rect,
                            name,
                            font_medium(13.4),
                            if focused { pal.primary } else { pal.text },
                            Align2::LEFT_CENTER,
                        );
                        p.text(
                            Pos2::new(kind_x, r.center().y),
                            Align2::LEFT_CENTER,
                            kind,
                            font(12.0),
                            pal.text_muted,
                        );
                        p.text(
                            Pos2::new(size_x, r.center().y),
                            Align2::RIGHT_CENTER,
                            item.size.map_or_else(|| "—".to_string(), human),
                            font(12.2),
                            pal.text_soft,
                        );
                        let color = state_color(item.state);
                        let chip_r = Rect::from_center_size(
                            Pos2::new(state_x, r.center().y),
                            Vec2::new(72.0, 24.0),
                        );
                        p.rect_filled(
                            chip_r,
                            CornerRadius::same(7),
                            theme::tint_alpha(color, 0.12),
                        );
                        p.text(
                            chip_r.center(),
                            Align2::CENTER_CENTER,
                            verify_state_label(item.state),
                            font_medium(12.0),
                            color,
                        );
                        p.line_segment(
                            [
                                Pos2::new(r.left() + 6.0, r.bottom()),
                                Pos2::new(r.right() - 6.0, r.bottom()),
                            ],
                            Stroke::new(1.0_f32, pal.border.gamma_multiply(0.45)),
                        );
                        if resp.clicked() {
                            clicked_item = Some(i);
                        }
                    }
                });
                ui.add_space(4.0);
                row(ui, 6.0, |ui| {
                    text(
                        ui,
                        &if item_count == 0 {
                            "共 0 项".to_string()
                        } else {
                            format!("共 {item_count} 项    {} / {pages} 页", page + 1)
                        },
                        12.0,
                        Weight::Regular,
                        pal.text_muted,
                    );
                    right_aligned(ui, |ui| {
                        // right_to_left：下一页靠右，上一页靠左。
                        let next = icon_btn(
                            ui,
                            cx,
                            Icon::ChevronRight,
                            "下一页",
                            30.0,
                            false,
                            page + 1 < pages,
                        );
                        let prev =
                            icon_btn(ui, cx, Icon::ChevronLeft, "上一页", 30.0, false, offset > 0);
                        if prev.clicked() {
                            app.verify.page = app.verify.page.saturating_sub(1);
                        }
                        if next.clicked() {
                            app.verify.page += 1;
                        }
                    });
                });
            });
        });

        // 右侧详情
        let detail_id = clicked_item.or(focus_item);
        let detail = detail_id.and_then(|i| r.items.get(i));
        let mut copy_clicked = false;
        ui.scope_builder(UiBuilder::new().max_rect(right_rect), |ui| {
            fill_card(ui, pal, |ui| {
                row(ui, 8.0, |ui| {
                    text(ui, "校验详情", 14.5, Weight::Semi, pal.text);
                    if let Some(item) = detail {
                        text(
                            ui,
                            verify_state_label(item.state),
                            12.5,
                            Weight::Medium,
                            state_color(item.state),
                        );
                    }
                    right_aligned(ui, |ui| {
                        if Btn::ghost("复制详情")
                            .icon(Icon::Copy)
                            .height(30.0)
                            .size(12.0)
                            .enabled(detail.is_some())
                            .show(ui, cx)
                            .clicked()
                        {
                            copy_clicked = true;
                        }
                    });
                });
                ui.add_space(4.0);
                let h = ui.available_height();
                let (cr, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::hover());
                ui.painter()
                    .rect_filled(cr, CornerRadius::same(12), pal.bg_soft);
                let inner = cr.shrink(12.0);
                overlay_ui(ui, inner, Layout::top_down(Align::Min), |ui| {
                    scroll(ui, ("verify-detail", detail_id), inner.height(), |ui| {
                        let Some(item) = detail else {
                            let (title, hint) = if shown.is_empty() {
                                ("暂无详情", "校验后可查看文件路径和摘要")
                            } else {
                                ("选择左侧文件", "查看相对路径、校验说明与摘要")
                            };
                            empty_state_centered(
                                ui,
                                cx,
                                inner.height(),
                                Icon::FileGeneric,
                                title,
                                hint,
                            );
                            return;
                        };
                        selectable(
                            ui,
                            core::clean(&item.expected.path),
                            13.5,
                            Weight::Semi,
                            pal.text,
                            false,
                            true,
                        );
                        selectable(
                            ui,
                            verify_advice(item.state),
                            12.5,
                            Weight::Regular,
                            pal.text_soft,
                            false,
                            true,
                        );
                        let digests = verify_detail(item, true);
                        if !digests.is_empty() {
                            soft_separator(ui, pal);
                            selectable(
                                ui,
                                digests,
                                12.0,
                                Weight::Regular,
                                pal.text_soft,
                                true,
                                true,
                            );
                        }
                    });
                });
            });
        });
        if let Some(item) = detail.filter(|_| copy_clicked) {
            ui.ctx().copy_text(verify_detail(item, false));
            app.toast(Tone::Success, "已复制校验详情");
        }
        if let Some(i) = clicked_item {
            app.verify.focus = Some(i);
        }
        if search_changed {
            app.verify.dirty = true;
        }
        if app.verify.dirty {
            app.verify.recompute();
        }
    }

    if let Some(a) = act {
        actions::verify_action(app, a);
    }
}

#[derive(Clone)]
pub enum VerifyAct {
    Back,
    PickFolder,
    PickFile,
    Start,
    OpenDir(PathBuf),
}
