//! 模态对话框（二）：版本对比、相关版本、磁盘健康与设备选择。

use crate::actions;
use crate::app::*;
use crate::assets::Icon;
use crate::dialogs::*;
use crate::filepick::{PickMode, PickPurpose};
use crate::motion::*;
use crate::ops;
use crate::theme::{self, *};
use crate::widgets::*;
use egui::{Align, Align2, CornerRadius, Id, Layout, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use jiyi_app as core;
use jiyi_app::{field, human, number, Hit};
use std::sync::mpsc::{Receiver, TryRecvError};
use zeroize::{Zeroize, Zeroizing};

impl App {
    // ------------------------------------------------------------------
    // WPS 两版对比
    // ------------------------------------------------------------------

    pub fn compare_modal(&mut self, ui: &mut Ui, cx: &Cx, data: &mut ops::CompareData) {
        let pal = *cx.pal;
        if modal_header(
            ui,
            cx,
            Some(Icon::Compare),
            "对比两版",
            Some(&format!(
                "WPS 历史版本对比 · 预览前 1000 行，共显示 {} 行差异，最多显示 100 行",
                data.count
            )),
            true,
        ) {
            self.close_modal();
        }
        ui.add_space(8.0);
        body_text(
            ui,
            &pal,
            "请另存副本核对格式、图片和公式。文字差异仅为辅助参考。",
            11.8,
            pal.text_muted,
        );
        ui.add_space(10.0);
        let body_h = (ui.ctx().screen_rect().height() - 320.0).clamp(240.0, 440.0);
        let full_w = ui.available_width();
        let gap = 12.0;
        let col_w = (full_w - gap) * 0.5;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for side in 0..2 {
                let (name, time, diff, full) = if side == 0 {
                    (&data.a_name, data.a_time, &data.left, &data.a_text)
                } else {
                    (&data.b_name, data.b_time, &data.right, &data.b_text)
                };
                ui.allocate_ui_with_layout(
                    Vec2::new(col_w, body_h + 84.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        trunc(ui, name, 13.2, Weight::Semi, pal.text);
                        text(
                            ui,
                            format!(
                                "{}    {}",
                                if side == 0 {
                                    "较早版本"
                                } else {
                                    "较新版本"
                                },
                                core::date(time.into())
                            ),
                            11.3,
                            Weight::Regular,
                            pal.text_muted,
                        );
                        ui.add_space(4.0);
                        segmented(
                            ui,
                            cx,
                            if side == 0 { "cmp-tab-a" } else { "cmp-tab-b" },
                            &mut data.tabs[side],
                            &["文字差异", "完整预览"],
                            col_w,
                            32.0,
                        );
                        let tab = data.tabs[side];
                        ui.add_space(4.0);
                        let (r, _) =
                            ui.allocate_exact_size(Vec2::new(col_w, body_h - 50.0), Sense::hover());
                        ui.painter()
                            .rect_filled(r, CornerRadius::same(12), pal.bg_soft);
                        let content: String = if tab == 0 {
                            if diff.is_empty() {
                                "此侧没有可显示的差异行".to_string()
                            } else {
                                diff.clone()
                            }
                        } else {
                            full.clone()
                        };
                        let inner = r.shrink(12.0);
                        overlay_ui(ui, inner, Layout::top_down(Align::Min), |ui| {
                            scroll(ui, ("cmp-scroll", side), body_h - 74.0, |ui| {
                                selectable(
                                    ui,
                                    content,
                                    12.0,
                                    Weight::Regular,
                                    pal.text_soft,
                                    tab == 0,
                                    true,
                                );
                            });
                        });
                    },
                );
            }
        });
        ui.add_space(12.0);
        row(ui, 8.0, |ui| {
            right_aligned(ui, |ui| {
                if Btn::primary("关闭")
                    .height(38.0)
                    .size(13.0)
                    .pad(22.0)
                    .show(ui, cx)
                    .clicked()
                {
                    self.close_modal();
                }
            });
        });
    }

    // ------------------------------------------------------------------
    // 相关版本
    // ------------------------------------------------------------------

    pub fn related_choice_modal(&mut self, ui: &mut Ui, cx: &Cx, reference: usize) {
        let pal = *cx.pal;
        if modal_header(
            ui,
            cx,
            Some(Icon::History),
            "相关版本",
            Some("按名称、类型、inode 线索和文件摘要关联版本"),
            true,
        ) {
            self.close_modal();
        }
        ui.add_space(8.0);
        let (name, ext) = self
            .session
            .as_ref()
            .and_then(|s| s.index.rows.get(reference))
            .map(|h| (h.name.clone(), h.ext.clone()))
            .unwrap_or_default();
        let is_doc = ops::is_document_ext(&ext);
        body_text(ui, &pal, &format!("参照文件：{name}"), 12.8, pal.text);
        ui.add_space(6.0);
        let preset = actions::default_wps_dir();
        let preset_exists = preset.is_dir();
        let preset_text = preset.display().to_string();
        if is_doc {
            body_text(
                ui,
                &pal,
                &format!(
                    "选择“关联 WPS 备份”会优先读取本机预设目录：{preset_text}；该目录不存在或需要其他位置时可选择其他备份目录。“当前结果”只在本次扫描结果中查找。扫描过程不会自动读取本机 WPS 目录，只有在此处或“WPS 历史备份”页主动打开时才会读取。"
                ),
                12.0,
                pal.text_muted,
            );
        } else {
            let kind = if ext.is_empty() {
                "未知类型".to_string()
            } else {
                ext.to_uppercase()
            };
            let frame = egui::Frame::NONE
                .fill(pal.warning_soft)
                .corner_radius(CornerRadius::same(12))
                .inner_margin(egui::Margin::same(12));
            frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                row(ui, 8.0, |ui| {
                    cx.assets.paint(
                        ui.painter(),
                        Icon::AlertCircle,
                        Pos2::new(ui.cursor().min.x + 9.0, ui.cursor().min.y + 10.0),
                        16.0,
                        pal.warning,
                    );
                    ui.add_space(22.0);
                    body_text(
                        ui,
                        &pal,
                        &format!(
                            "当前文件类型为 {kind}，不属于文档类。WPS 备份关联仅支持文档、表格、演示、PDF 与文本类文件；您仍可在当前扫描结果中查找同名、同 inode 或同摘要的相关版本。"
                        ),
                        12.0,
                        pal.warning,
                    );
                });
            });
        }
        ui.add_space(14.0);
        let mut act: Option<&'static str> = None;
        row(ui, 8.0, |ui| {
            let half = ((ui.available_width() - 8.0) * 0.5).max(120.0);
            if is_doc {
                if Btn::secondary("关联 WPS 备份")
                    .icon(Icon::Wps)
                    .height(40.0)
                    .size(12.8)
                    .min_width(half)
                    .show(ui, cx)
                    .clicked()
                {
                    act = Some("external");
                }
                if Btn::primary("当前结果")
                    .icon(Icon::Search)
                    .height(40.0)
                    .size(12.8)
                    .min_width(half)
                    .show(ui, cx)
                    .clicked()
                {
                    act = Some("current");
                }
            } else if Btn::primary("在当前结果中查找")
                .icon(Icon::Search)
                .height(40.0)
                .size(12.8)
                .min_width(ui.available_width())
                .show(ui, cx)
                .clicked()
            {
                act = Some("current");
            }
        });
        ui.add_space(8.0);
        row(ui, 8.0, |ui| {
            if is_doc
                && Btn::ghost("选择其他 WPS 目录…")
                    .icon(Icon::FolderOpen)
                    .height(32.0)
                    .size(12.2)
                    .show(ui, cx)
                    .clicked()
            {
                act = Some("pick");
            }
            right_aligned(ui, |ui| {
                if Btn::ghost("取消")
                    .height(34.0)
                    .size(12.5)
                    .pad(16.0)
                    .show(ui, cx)
                    .clicked()
                {
                    self.close_modal();
                }
            });
        });
        match act {
            Some("current") => actions::start_related_current(self, reference),
            Some("external") if preset_exists => {
                self.modal = None;
                self.modal_taken = false;
                actions::start_related_external(self, reference, preset);
            }
            Some("external") | Some("pick") => {
                self.modal = None;
                self.modal_taken = false;
                let start = if preset_exists {
                    preset
                } else {
                    std::env::var_os("HOME")
                        .map(std::path::PathBuf::from)
                        .unwrap_or_else(|| std::path::PathBuf::from("/"))
                };
                crate::filepick::open_picker(
                    self,
                    PickMode::folder("选择 WPS 备份目录", &start),
                    PickPurpose::RelatedBackup { reference },
                );
            }
            _ => {}
        }
    }

    pub fn related_list_modal(&mut self, ui: &mut Ui, cx: &Cx, dialog: &mut RelatedListDialog) {
        let pal = *cx.pal;
        if modal_header(
            ui,
            cx,
            Some(Icon::History),
            "相关版本 · 最多列出 500 项",
            Some(if dialog.external {
                "对照 WPS 备份目录"
            } else {
                "对照当前扫描结果"
            }),
            true,
        ) {
            self.close_modal();
        }
        ui.add_space(8.0);
        let ref_doc = self
            .session
            .as_ref()
            .and_then(|s| s.index.rows.get(dialog.reference))
            .is_some_and(|h| ops::is_document_ext(&h.ext));
        if !ref_doc {
            body_text(
                ui,
                &pal,
                "当前参照文件不是文档类：可在本次结果中勾选候选版本，但不支持版本文字对比。",
                11.8,
                pal.text_muted,
            );
            ui.add_space(6.0);
        }
        let mut clicked: Option<usize> = None;
        let h = (ui.ctx().screen_rect().height() - 350.0).clamp(140.0, 360.0);
        scroll(ui, "related-list", h, |ui| {
            for (i, row) in dialog.rows.iter().enumerate() {
                let (r, resp) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.0), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                let sel = dialog.selected == Some(i);
                let hover = animate_bool(
                    ui.ctx(),
                    resp.id.with("h"),
                    resp.hovered(),
                    0.1,
                    ease_out_cubic,
                );
                ui.painter().rect_filled(
                    r,
                    CornerRadius::same(10),
                    if sel {
                        pal.primary_soft
                    } else {
                        theme::tint_alpha(pal.bg_soft, hover)
                    },
                );
                if sel {
                    ui.painter().rect_stroke(
                        r,
                        CornerRadius::same(10),
                        Stroke::new(1.0_f32, pal.primary),
                        egui::StrokeKind::Inside,
                    );
                }
                cx.assets.paint(
                    ui.painter(),
                    Icon::FileGeneric,
                    Pos2::new(r.left() + 18.0, r.center().y),
                    15.0,
                    if sel { pal.primary } else { pal.text_muted },
                );
                paint_text_clipped(
                    ui.painter(),
                    ui,
                    Rect::from_min_max(
                        Pos2::new(r.left() + 34.0, r.top()),
                        Pos2::new(r.right() - 10.0, r.bottom()),
                    ),
                    &row.label,
                    if sel { font_medium(12.6) } else { font(12.6) },
                    if sel { pal.primary } else { pal.text },
                    Align2::LEFT_CENTER,
                );
                if resp.clicked() {
                    clicked = Some(i);
                }
            }
        });
        if let Some(i) = clicked {
            dialog.selected = Some(i);
        }
        ui.add_space(12.0);
        let mut compare = false;
        let mut select_this = false;
        let choose = dialog
            .selected
            .and_then(|i| dialog.rows.get(i).map(|r| (i, r.index)));
        let cand_doc = choose
            .map(|(_, cand)| {
                if dialog.external {
                    self.related_external.as_ref()
                } else {
                    self.session.as_ref()
                }
                .and_then(|s| s.index.rows.get(cand))
                .is_some_and(|h| ops::is_document_ext(&h.ext))
            })
            .unwrap_or(false);
        let can_compare = ref_doc && cand_doc;
        row(ui, 8.0, |ui| {
            if !dialog.external
                && choose.is_some()
                && Btn::secondary("勾选所选候选")
                    .icon(Icon::Check)
                    .height(38.0)
                    .size(12.6)
                    .pad(14.0)
                    .show(ui, cx)
                    .clicked()
            {
                select_this = true;
            }
            right_aligned(ui, |ui| {
                if Btn::primary("并排对比")
                    .icon(Icon::Compare)
                    .height(38.0)
                    .size(13.0)
                    .pad(20.0)
                    .enabled(choose.is_some() && can_compare)
                    .tip("仅文档类文件支持文字并排对比；可另存副本后在原应用中核对")
                    .show(ui, cx)
                    .clicked()
                {
                    compare = true;
                }
                if Btn::secondary("取消")
                    .height(38.0)
                    .size(12.8)
                    .pad(18.0)
                    .show(ui, cx)
                    .clicked()
                {
                    self.close_modal();
                }
            });
        });
        if let Some((_, cand)) = choose {
            if compare {
                actions::related_compare(self, dialog.reference, cand, dialog.external);
            } else if select_this {
                if let Some(s) = self.session.as_mut() {
                    for h in &mut s.index.rows {
                        h.selected = 0;
                    }
                    if let Some(h) = s.index.rows.get_mut(cand) {
                        h.selected = 1;
                    }
                }
                self.unsaved = true;
                self.list.dirty = true;
                self.close_modal();
                self.toast(Tone::Success, "已勾选所选候选");
            }
        }
    }

    pub fn related_compare_modal(&mut self, ui: &mut Ui, cx: &Cx, data: &mut RelatedCompareData) {
        let pal = *cx.pal;
        if modal_header(
            ui,
            cx,
            Some(Icon::Compare),
            "版本文字对比",
            Some(&format!("共显示 {} 行差异 · 预览前 1000 行", data.count)),
            true,
        ) {
            self.close_modal();
        }
        ui.add_space(6.0);
        body_text(
            ui,
            &pal,
            "左侧为参照版本（当前文件），右侧为候选版本；“勾选右侧版本”与“另存右侧版本”均针对右侧候选版本。",
            11.8,
            pal.text_muted,
        );
        ui.add_space(8.0);
        let body_h = (ui.ctx().screen_rect().height() - 340.0).clamp(210.0, 410.0);
        let gap = 12.0;
        let full_w = ui.available_width();
        let col_w = (full_w - gap) * 0.5;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            if data.tab_a == 0 || data.tab_a == 1 {
                self.related_side(
                    ui,
                    cx,
                    col_w,
                    body_h,
                    "左侧 · 参照版本",
                    &data.ref_name,
                    &data.left,
                    &data.a_text,
                    &mut data.tab_a,
                    "rel-a",
                );
            }
            if data.tab_b == 0 || data.tab_b == 1 {
                self.related_side(
                    ui,
                    cx,
                    col_w,
                    body_h,
                    "右侧 · 候选版本",
                    &data.cand_name,
                    &data.right,
                    &data.b_text,
                    &mut data.tab_b,
                    "rel-b",
                );
            }
        });
        ui.add_space(12.0);
        let mut save = false;
        let mut check = false;
        row(ui, 8.0, |ui| {
            if !data.external
                && Btn::secondary("勾选右侧版本")
                    .icon(Icon::Check)
                    .height(38.0)
                    .size(12.6)
                    .pad(14.0)
                    .show(ui, cx)
                    .clicked()
            {
                check = true;
            }
            if Btn::secondary("另存右侧版本")
                .icon(Icon::Download)
                .height(38.0)
                .size(12.6)
                .pad(14.0)
                .show(ui, cx)
                .clicked()
            {
                save = true;
            }
            right_aligned(ui, |ui| {
                if Btn::primary("关闭")
                    .height(38.0)
                    .size(13.0)
                    .pad(22.0)
                    .show(ui, cx)
                    .clicked()
                {
                    self.close_modal();
                }
            });
        });
        if check {
            if let Some(s) = self.session.as_mut() {
                for h in &mut s.index.rows {
                    h.selected = 0;
                }
                if let Some(h) = s.index.rows.get_mut(data.cand_index) {
                    h.selected = 1;
                }
            }
            self.unsaved = true;
            self.list.dirty = true;
            self.toast(Tone::Success, "已勾选右侧候选版本");
            self.close_modal();
        }
        if save {
            actions::save_single(self, data.external, data.cand_index);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn related_side(
        &self,
        ui: &mut Ui,
        cx: &Cx,
        w: f32,
        body_h: f32,
        role: &str,
        name: &str,
        diff: &str,
        full: &str,
        tab: &mut usize,
        key: &str,
    ) {
        let pal = *cx.pal;
        ui.allocate_ui_with_layout(
            Vec2::new(w, body_h + 102.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                let _ = chip(ui, &pal, role, ChipKind::Neutral);
                ui.add_space(2.0);
                trunc(ui, name, 13.2, Weight::Semi, pal.text);
                ui.add_space(4.0);
                if segmented(
                    ui,
                    cx,
                    ("rel-tab", key),
                    tab,
                    &["文字差异", "完整预览"],
                    w,
                    32.0,
                ) {
                    // tab 已在 segmented 中更新
                }
                ui.add_space(4.0);
                let (r, _) = ui.allocate_exact_size(Vec2::new(w, body_h - 44.0), Sense::hover());
                ui.painter()
                    .rect_filled(r, CornerRadius::same(12), pal.bg_soft);
                let content: String = if *tab == 0 {
                    if diff.is_empty() {
                        "此侧没有可显示的差异行".into()
                    } else {
                        diff.to_string()
                    }
                } else {
                    full.to_string()
                };
                let inner = r.shrink(12.0);
                overlay_ui(ui, inner, Layout::top_down(Align::Min), |ui| {
                    scroll(ui, ("rel-scroll", key), body_h - 68.0, |ui| {
                        selectable(
                            ui,
                            content,
                            12.0,
                            Weight::Regular,
                            pal.text_soft,
                            *tab == 0,
                            true,
                        );
                    });
                });
            },
        );
    }

    // ------------------------------------------------------------------
    // 磁盘健康与读错分布
    // ------------------------------------------------------------------

    pub fn health_modal(&mut self, ui: &mut Ui, cx: &Cx, state: &mut HealthState) {
        let pal = *cx.pal;
        match &mut state.phase {
            HealthPhase::Choice => {
                if modal_header(
                    ui,
                    cx,
                    Some(Icon::HeartPulse),
                    "磁盘健康与读错分布",
                    Some("读取 SMART 或查看容错镜像记录"),
                    true,
                ) {
                    self.close_modal();
                }
                ui.add_space(8.0);
                body_text(
                    ui,
                    &pal,
                    "选择整盘检查 SMART 健康信息；读取如需额外权限，系统会请求管理员授权。也可查看容错镜像记录中的读错区间。设备和转接器需支持 SMART。",
                    12.8,
                    pal.text_soft,
                );
                ui.add_space(14.0);
                let mut act: Option<&'static str> = None;
                let (r1, rr1) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 62.0), Sense::click());
                let rr1 = rr1.on_hover_cursor(egui::CursorIcon::PointingHand);
                let hover = animate_bool(
                    ui.ctx(),
                    rr1.id.with("h"),
                    rr1.hovered(),
                    0.12,
                    ease_out_cubic,
                );
                ui.painter().rect_filled(
                    r1,
                    CornerRadius::same(12),
                    crate::theme::gradient_mix(pal.bg_soft, pal.primary_soft, hover * 0.7),
                );
                ui.painter().rect_stroke(
                    r1,
                    CornerRadius::same(12),
                    Stroke::new(
                        1.0_f32,
                        crate::theme::gradient_mix(pal.border, pal.primary, hover * 0.7),
                    ),
                    egui::StrokeKind::Inside,
                );
                let ib = Rect::from_center_size(
                    Pos2::new(r1.left() + 30.0, r1.center().y),
                    Vec2::splat(34.0),
                );
                ui.painter()
                    .rect_filled(ib, CornerRadius::same(10), pal.primary_soft);
                cx.assets
                    .paint(ui.painter(), Icon::Drive, ib.center(), 18.0, pal.primary);
                ui.painter().text(
                    Pos2::new(r1.left() + 58.0, r1.top() + 21.0),
                    Align2::LEFT_CENTER,
                    "检查设备 SMART",
                    font_semi(13.5),
                    pal.text,
                );
                ui.painter().text(
                    Pos2::new(r1.left() + 58.0, r1.top() + 41.0),
                    Align2::LEFT_CENTER,
                    "选择一块整盘，读取温度、寿命与扇区统计",
                    font(11.5),
                    pal.text_muted,
                );
                if rr1.clicked() {
                    act = Some("device");
                }
                ui.add_space(8.0);
                let (r2, rr2) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 62.0), Sense::click());
                let rr2 = rr2.on_hover_cursor(egui::CursorIcon::PointingHand);
                let hover = animate_bool(
                    ui.ctx(),
                    rr2.id.with("h"),
                    rr2.hovered(),
                    0.12,
                    ease_out_cubic,
                );
                ui.painter().rect_filled(
                    r2,
                    CornerRadius::same(12),
                    crate::theme::gradient_mix(pal.bg_soft, pal.primary_soft, hover * 0.7),
                );
                ui.painter().rect_stroke(
                    r2,
                    CornerRadius::same(12),
                    Stroke::new(
                        1.0_f32,
                        crate::theme::gradient_mix(pal.border, pal.primary, hover * 0.7),
                    ),
                    egui::StrokeKind::Inside,
                );
                let ib = Rect::from_center_size(
                    Pos2::new(r2.left() + 30.0, r2.center().y),
                    Vec2::splat(34.0),
                );
                ui.painter()
                    .rect_filled(ib, CornerRadius::same(10), pal.primary_soft);
                cx.assets
                    .paint(ui.painter(), Icon::Grid, ib.center(), 18.0, pal.primary);
                ui.painter().text(
                    Pos2::new(r2.left() + 58.0, r2.top() + 21.0),
                    Align2::LEFT_CENTER,
                    "选择续作记录",
                    font_semi(13.5),
                    pal.text,
                );
                ui.painter().text(
                    Pos2::new(r2.left() + 58.0, r2.top() + 41.0),
                    Align2::LEFT_CENTER,
                    "读取 rescue.map.json，查看已读取与缺失区间",
                    font(11.5),
                    pal.text_muted,
                );
                if rr2.clicked() {
                    act = Some("gaps");
                }
                ui.add_space(12.0);
                row(ui, 8.0, |ui| {
                    right_aligned(ui, |ui| {
                        if Btn::secondary("关闭")
                            .height(38.0)
                            .size(12.8)
                            .pad(18.0)
                            .show(ui, cx)
                            .clicked()
                        {
                            self.close_modal();
                        }
                    });
                });
                match act {
                    Some("device") => {
                        self.open_modal(ModalKind::DevicePick(Box::new(DevicePickDialog {
                            purpose: DevicePurpose::Health,
                            selected: None,
                        })));
                    }
                    Some("gaps") => {
                        let mut mode =
                            PickMode::open_file("选择 rescue.map.json", "容错镜像续作记录");
                        mode.exts = vec!["json".into()];
                        self.modal = None;
                        self.modal_taken = false;
                        crate::filepick::open_picker(self, mode, PickPurpose::HealthMap);
                    }
                    _ => {}
                }
            }
            HealthPhase::Gaps(v) => {
                if modal_header(
                    ui,
                    cx,
                    Some(Icon::Grid),
                    "容错镜像读错分布",
                    Some("显示的是所载记录的读取情况"),
                    true,
                ) {
                    self.close_modal();
                }
                ui.add_space(8.0);
                let read = number(v, "read");
                let missing = number(v, "missing");
                let pending = number(v, "pending");
                row(ui, 8.0, |ui| {
                    for (cap, val, color) in [
                        ("已读取", read, pal.primary),
                        (
                            "缺失",
                            missing,
                            if missing > 0 {
                                pal.danger
                            } else {
                                pal.text_muted
                            },
                        ),
                        ("待处理", pending, pal.text_muted),
                    ] {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            text(ui, cap, 11.3, Weight::Regular, pal.text_muted);
                            text(ui, human(val), 16.0, Weight::Semi, color);
                        });
                        ui.add_space(14.0);
                    }
                });
                ui.add_space(10.0);
                let cells: Vec<(u64, u64, String)> = v["cells"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|c| {
                                Some((
                                    c.get(0)?.as_u64()?,
                                    c.get(1)?.as_u64()?,
                                    c.get(2)?.as_str()?.to_string(),
                                ))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let cols = 16usize;
                let rows = cells.len().div_ceil(cols).max(1);
                let cell_h = 14.0;
                let grid_h = rows as f32 * (cell_h + 3.0) + 8.0;
                let scroll_h = (ui.ctx().screen_rect().height() - 430.0).clamp(100.0, 300.0);
                scroll_fit(ui, "gaps-scroll", scroll_h, |ui| {
                    let w = ui.available_width();
                    let gap = 3.0;
                    let cw = (w - gap * (cols as f32 - 1.0)) / cols as f32;
                    let (r, _) =
                        ui.allocate_exact_size(Vec2::new(w, grid_h.min(4000.0)), Sense::hover());
                    for (i, (a, b, kind)) in cells.iter().enumerate() {
                        let row = i / cols;
                        let col = i % cols;
                        let x = r.left() + col as f32 * (cw + gap);
                        let y = r.top() + row as f32 * (cell_h + gap);
                        let cr = Rect::from_min_size(Pos2::new(x, y), Vec2::new(cw, cell_h));
                        let color = match kind.as_str() {
                            "gap" => pal.danger,
                            "read" => pal.primary,
                            "partial" => pal.warning,
                            _ => pal.bg_soft2,
                        };
                        if y + cell_h <= r.bottom() + 0.5 {
                            ui.painter().rect_filled(cr, CornerRadius::same(3), color);
                        }
                        if cw >= 6.0 && kind != "pending" {
                            // 鼠标悬停提示
                            if ui.rect_contains_pointer(cr) {
                                ui.ctx().output_mut(|o| {
                                    o.cursor_icon = egui::CursorIcon::Crosshair;
                                });
                                egui::show_tooltip_at_pointer(
                                    ui.ctx(),
                                    ui.layer_id(),
                                    Id::new(("gap-tip", i)),
                                    |ui| {
                                        ui.label(format!("偏移 {a} 至 {b} 字节（不含结束位置）"));
                                    },
                                );
                            }
                        }
                    }
                });
                ui.add_space(8.0);
                row(ui, 6.0, |ui| {
                    for (label, color) in [
                        ("已读", pal.primary),
                        ("含缺口", pal.danger),
                        ("部分读取", pal.warning),
                        ("待处理", pal.bg_soft2),
                    ] {
                        let (sw, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), Sense::hover());
                        ui.painter().rect_filled(sw, CornerRadius::same(2), color);
                        text(ui, label, 11.2, Weight::Regular, pal.text_muted);
                        ui.add_space(4.0);
                    }
                });
                ui.add_space(10.0);
                row(ui, 8.0, |ui| {
                    right_aligned(ui, |ui| {
                        if Btn::primary("关闭")
                            .height(38.0)
                            .size(13.0)
                            .pad(22.0)
                            .show(ui, cx)
                            .clicked()
                        {
                            self.close_modal();
                        }
                    });
                });
            }
            HealthPhase::Smart(v) => {
                let state_label = field(v, "state").to_string();
                if modal_header(
                    ui,
                    cx,
                    Some(Icon::HeartPulse),
                    "磁盘健康",
                    Some(&state_label),
                    true,
                ) {
                    self.close_modal();
                }
                ui.add_space(10.0);
                let metrics = v["metrics"].as_array().cloned().unwrap_or_default();
                if metrics.is_empty() {
                    body_text(
                        ui,
                        &pal,
                        "设备没有提供可显示的温度、寿命或扇区统计。",
                        12.8,
                        pal.text_soft,
                    );
                } else {
                    let (r, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), 10.0 + metrics.len() as f32 * 34.0),
                        Sense::hover(),
                    );
                    ui.painter()
                        .rect_filled(r, CornerRadius::same(12), pal.bg_soft);
                    for (i, row) in metrics.iter().enumerate() {
                        let y = r.top() + 6.0 + i as f32 * 34.0;
                        let name = row.get(0).and_then(|x| x.as_str()).unwrap_or("");
                        let val = row.get(1).map(|x| x.to_string()).unwrap_or_default();
                        ui.painter().text(
                            Pos2::new(r.left() + 14.0, y + 15.0),
                            Align2::LEFT_CENTER,
                            name,
                            font(12.0),
                            pal.text_muted,
                        );
                        ui.painter().text(
                            Pos2::new(r.right() - 14.0, y + 15.0),
                            Align2::RIGHT_CENTER,
                            val,
                            font_medium(12.5),
                            pal.text,
                        );
                    }
                }
                ui.add_space(10.0);
                body_text(
                    ui,
                    &pal,
                    "SMART 数据由设备固件提供，仅作参考；请结合备份与介质状态判断。",
                    11.5,
                    pal.text_muted,
                );
                ui.add_space(12.0);
                row(ui, 8.0, |ui| {
                    right_aligned(ui, |ui| {
                        if Btn::primary("关闭")
                            .height(38.0)
                            .size(13.0)
                            .pad(22.0)
                            .show(ui, cx)
                            .clicked()
                        {
                            self.close_modal();
                        }
                    });
                });
            }
            HealthPhase::Error(msg) => {
                if modal_header(
                    ui,
                    cx,
                    Some(Icon::AlertTriangle),
                    "无法读取健康信息",
                    None,
                    true,
                ) {
                    self.close_modal();
                }
                ui.add_space(8.0);
                body_text(ui, &pal, msg, 12.8, pal.text_soft);
                ui.add_space(12.0);
                row(ui, 8.0, |ui| {
                    right_aligned(ui, |ui| {
                        if Btn::primary("关闭")
                            .height(38.0)
                            .size(13.0)
                            .pad(22.0)
                            .show(ui, cx)
                            .clicked()
                        {
                            self.close_modal();
                        }
                    });
                });
            }
        }
    }

    // ------------------------------------------------------------------
    // 设备选择
    // ------------------------------------------------------------------

    pub fn device_pick_modal(&mut self, ui: &mut Ui, cx: &Cx, dialog: &mut DevicePickDialog) {
        let pal = *cx.pal;
        let (title, subtitle) = match dialog.purpose {
            DevicePurpose::Health => ("选择整盘检查 SMART", "设备与转接器需支持 SMART"),
            DevicePurpose::RaidDevice => ("选择阵列成员设备", "按原阵列顺序添加，只读打开"),
        };
        if modal_header(ui, cx, Some(Icon::Drive), title, Some(subtitle), true) {
            self.close_modal();
        }
        ui.add_space(8.0);
        let candidates: Vec<usize> = self
            .devices
            .iter()
            .enumerate()
            .filter(|(_, v)| match dialog.purpose {
                DevicePurpose::Health => field(v, "type") == "disk",
                DevicePurpose::RaidDevice => true,
            })
            .map(|(i, _)| i)
            .collect();
        if candidates.is_empty() {
            empty_state(
                ui,
                cx,
                Icon::Drive,
                "暂无可用设备",
                "请连接磁盘后重试，或选择镜像文件",
            );
        } else {
            let mut clicked: Option<usize> = None;
            let h = (ui.ctx().screen_rect().height() - 350.0).clamp(120.0, 320.0);
            scroll(ui, "device-pick-scroll", h, |ui| {
                for &i in &candidates {
                    let v = &self.devices[i];
                    let (r, resp) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 48.0), Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    let sel = dialog.selected == Some(i);
                    let hover = animate_bool(
                        ui.ctx(),
                        resp.id.with("h"),
                        resp.hovered(),
                        0.1,
                        ease_out_cubic,
                    );
                    ui.painter().rect_filled(
                        r,
                        CornerRadius::same(11),
                        if sel {
                            pal.primary_soft
                        } else {
                            crate::theme::tint_alpha(pal.bg_soft, hover)
                        },
                    );
                    if sel {
                        ui.painter().rect_stroke(
                            r,
                            CornerRadius::same(11),
                            Stroke::new(1.0_f32, pal.primary),
                            egui::StrokeKind::Inside,
                        );
                    }
                    let is_disk = field(v, "type") == "disk";
                    cx.assets.paint(
                        ui.painter(),
                        if is_disk {
                            Icon::Drive
                        } else {
                            Icon::Partition
                        },
                        Pos2::new(r.left() + 22.0, r.center().y),
                        17.0,
                        if sel { pal.primary } else { pal.text_muted },
                    );
                    paint_path_clipped(
                        ui.painter(),
                        ui,
                        Rect::from_min_max(
                            Pos2::new(r.left() + 44.0, r.top()),
                            Pos2::new(r.right() - 12.0, r.top() + 28.0),
                        ),
                        field(v, "path"),
                        font_medium(12.8),
                        pal.text,
                        Align2::LEFT_CENTER,
                    );
                    paint_text_clipped(
                        ui.painter(),
                        ui,
                        Rect::from_min_max(
                            Pos2::new(r.left() + 44.0, r.top() + 24.0),
                            Pos2::new(r.right() - 12.0, r.bottom()),
                        ),
                        &format!("{}    {}", human(number(v, "size")), field(v, "model")),
                        font(11.3),
                        pal.text_muted,
                        Align2::LEFT_CENTER,
                    );
                    if resp.clicked() {
                        clicked = Some(i);
                    }
                }
            });
            if let Some(i) = clicked {
                dialog.selected = Some(i);
            }
        }
        ui.add_space(12.0);
        let mut confirm = false;
        row(ui, 8.0, |ui| {
            right_aligned(ui, |ui| {
                if Btn::primary("选择")
                    .height(38.0)
                    .size(13.0)
                    .pad(22.0)
                    .enabled(dialog.selected.is_some())
                    .show(ui, cx)
                    .clicked()
                {
                    confirm = true;
                }
                if Btn::secondary("取消")
                    .height(38.0)
                    .size(12.8)
                    .pad(18.0)
                    .show(ui, cx)
                    .clicked()
                {
                    self.close_modal();
                }
            });
        });
        if confirm {
            if let Some(i) = dialog.selected {
                if let Some(v) = self.devices.get(i) {
                    let path = std::path::PathBuf::from(field(v, "path"));
                    match dialog.purpose {
                        DevicePurpose::Health => {
                            self.modal = None;
                            self.modal_taken = false;
                            actions::start_health(self, path);
                        }
                        DevicePurpose::RaidDevice => {
                            self.close_modal();
                            actions::raid_add_path(self, path);
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 实时扫描结果（LiveScan 分页与预览）
// ---------------------------------------------------------------------------

fn live_status(
    status: core::live::Status,
    stage: core::ScanStage,
    memory_wait: bool,
) -> &'static str {
    use jiyi_app::live::Status;
    match status {
        Status::Running | Status::Paused if memory_wait => "内存不足，自动等待",
        Status::Running if matches!(stage, core::ScanStage::Names(_)) => "核对原名中",
        Status::Running => "扫描中",
        Status::Paused => "已暂停",
        Status::Stopping => "正在停止",
        Status::Done => "已完成",
        Status::Stopped => "已停止",
        Status::Limit => "达到结果上限",
        Status::Failed => "已中断",
    }
}

#[test]
fn live_status_distinguishes_lookup_and_memory_wait() {
    use jiyi_app::live::Status;
    let stage = core::ScanStage::Names(core::NameProgress::default());
    assert_eq!(live_status(Status::Running, stage, false), "核对原名中");
    assert_eq!(
        live_status(Status::Running, stage, true),
        "内存不足，自动等待"
    );
    assert_eq!(live_status(Status::Paused, stage, false), "已暂停");
    assert_eq!(live_status(Status::Stopping, stage, true), "正在停止");
}

pub struct LiveResultsState {
    pub handle: core::live::Handle,
    pub start: usize,
    pub page: usize,
    pub rows: Vec<Hit>,
    pub count: usize,
    pub matched: usize,
    pub query: String,
    pub include_present: bool,
    pub status: core::live::Status,
    pub stage: core::ScanStage,
    pub memory_wait: bool,
    pub revision: u64,
    pub position: u64,
    pub total: u64,
    pub selected: Option<usize>,
    pub preview_title: String,
    pub preview_text: String,
    pub preview_hex: String,
    pub error: Option<String>,
    pub last_fetch: f64,
    pub next_start: usize,
    previous_starts: Vec<usize>,
    search_pending: Option<Receiver<core::Result<core::live::Page>>>,
    preview_pending: Option<Receiver<core::Result<core::Preview>>>,
    // 任何时刻最多有一条查询在执行，只保留最后一次输入。
    search_changed: bool,
}

impl LiveResultsState {
    pub fn new(handle: core::live::Handle, now: f64) -> Self {
        let snap = handle.snapshot();
        let (position, total) =
            snap.stage
                .processed_range(snap.position, snap.total, snap.scope_start);
        Self {
            handle,
            start: 0,
            page: 10,
            rows: Vec::new(),
            count: snap.count,
            matched: 0,
            query: String::new(),
            include_present: false,
            status: snap.status,
            stage: snap.stage,
            memory_wait: snap.memory_wait,
            revision: snap.revision,
            position,
            total,
            selected: None,
            preview_title: String::new(),
            preview_text: String::new(),
            preview_hex: String::new(),
            error: None,
            last_fetch: now,
            next_start: 0,
            previous_starts: Vec::new(),
            search_pending: None,
            preview_pending: None,
            search_changed: false,
        }
    }
    pub fn refresh(&mut self, now: f64) {
        if self.search_pending.is_some() {
            self.search_changed = true;
            return;
        }
        self.last_fetch = now;
        self.search_changed = false;
        self.error = None;
        let snap = self.handle.snapshot();
        self.status = snap.status;
        self.stage = snap.stage;
        self.memory_wait = snap.memory_wait;
        self.revision = snap.revision;
        self.count = snap.count;
        (self.position, self.total) =
            snap.stage
                .processed_range(snap.position, snap.total, snap.scope_start);
        match self.handle.try_search_filtered(
            &self.query,
            self.start,
            self.page,
            self.include_present,
        ) {
            Ok(rx) => self.search_pending = Some(rx),
            Err(_) => self.error = Some("扫描线程暂时无法查询，请稍后刷新。".into()),
        }
    }

    fn clear_selection(&mut self) {
        self.selected = None;
        self.preview_pending = None;
        self.preview_title.clear();
        self.preview_text.clear();
        self.preview_hex.clear();
    }

    fn change_page(&mut self, now: f64) {
        self.clear_selection();
        self.rows.clear();
        self.next_start = self.start;
        self.refresh(now);
    }

    fn accept_page(&mut self, page: core::live::Page, now: f64) {
        self.count = page.total;
        self.matched = page.matched;
        // 核对原名可能改变现存状态，按历史游标回到仍有效的页面。
        if self.start > 0 && self.start >= self.matched {
            while self.start > 0 && self.start >= self.matched {
                self.start = self.previous_starts.pop().unwrap_or(0);
            }
            self.change_page(now);
            return;
        }
        self.rows = page.rows;
        self.next_start = page.next_start;
        if let Some(id) = self.selected {
            if let Some(hit) = self.rows.iter().find(|h| h.id == id) {
                self.preview_title.clone_from(&hit.name);
            } else {
                self.clear_selection();
            }
        }
    }

    pub fn select(&mut self, id: usize) {
        let Some(hit) = self.rows.iter().find(|h| h.id == id) else {
            return;
        };
        self.selected = Some(id);
        self.preview_title.clone_from(&hit.name);
        self.preview_hex.clear();
        self.error = None;
        match self.handle.try_preview(id) {
            Ok(rx) => {
                self.preview_text = "正在读取预览…".into();
                self.preview_pending = Some(rx);
            }
            Err(_) => {
                self.preview_pending = None;
                self.preview_text = "扫描线程暂时无法读取，请稍后重试。".into();
            }
        }
    }

    pub fn pending(&self) -> bool {
        self.search_pending.is_some() || self.preview_pending.is_some()
    }

    fn poll(&mut self, app: &mut App) {
        if let Some(rx) = &self.search_pending {
            let response = rx.try_recv();
            if !matches!(response, Err(TryRecvError::Empty)) {
                self.search_pending = None;
                if self.search_changed {
                    self.refresh(app.time);
                } else {
                    match response {
                        Ok(Ok(page)) => self.accept_page(page, app.time),
                        Ok(Err(e)) => {
                            app.log_error("实时查询", "匹配未完成", &e.to_string());
                            self.error = Some("查询未完成，请缩小范围或稍后刷新。".into());
                        }
                        Err(_) => self.error = Some("实时查询已结束，请查看扫描结果。".into()),
                    }
                }
            }
        }
        if let Some(rx) = &self.preview_pending {
            match rx.try_recv() {
                Ok(Ok(p)) => {
                    self.preview_text = p.text;
                    self.preview_hex = p.hex;
                    self.preview_pending = None;
                }
                Ok(Err(e)) => {
                    self.preview_text = app.error_detail(&e);
                    app.log_error("实时预览", "无法读取预览", &e.to_string());
                    self.preview_pending = None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.preview_text = "实时预览已结束，请查看扫描结果。".into();
                    self.preview_pending = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
    }
}

impl App {
    pub fn live_results_modal(&mut self, ui: &mut Ui, cx: &Cx, dialog: &mut LiveResultsState) {
        let pal = *cx.pal;
        dialog.poll(self);
        let running = matches!(
            dialog.status,
            core::live::Status::Running | core::live::Status::Paused | core::live::Status::Stopping
        );
        if running && dialog.search_pending.is_none() && self.time - dialog.last_fetch > 0.35 {
            dialog.refresh(self.time);
        }
        if running {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(350));
        }
        let status = live_status(dialog.status, dialog.stage, dialog.memory_wait);
        let filtered = !dialog.include_present || !dialog.query.trim().is_empty();
        let count = if filtered {
            format!("匹配 {} 项 / 已发现 {} 项", dialog.matched, dialog.count)
        } else {
            format!("已发现 {} 项", dialog.count)
        };
        let progress = match dialog.stage {
            core::ScanStage::Names(names) => format!(
                "卷 {} / {} · 已核对 {} 项",
                names.volume, names.volumes, names.records
            ),
            _ => format!(
                "已处理 {} / {}",
                human(dialog.position),
                human(dialog.total)
            ),
        };
        let subtitle = format!("{status} · {count} · {progress}");
        if modal_header(
            ui,
            cx,
            Some(Icon::Eye),
            "实时扫描结果",
            Some(&subtitle),
            true,
        ) {
            self.close_modal();
        }
        ui.add_space(8.0);
        let before_present = dialog.include_present;
        checkbox(
            ui,
            cx,
            &mut dialog.include_present,
            false,
            Some("包含现存文件"),
            true,
        )
        .on_hover_text("默认显示已删除或状态未知的候选，包括仅通过文件特征发现的内容。");
        ui.add_space(8.0);
        let before_query = dialog.query.clone();
        let search_resp = input(
            ui,
            cx,
            "live-search",
            &mut dialog.query,
            "搜索文件名、扩展名、曾用名或恢复依据",
            Some(Icon::Search),
            0.0,
            34.0,
        );
        if dialog.include_present != before_present
            || dialog.query != before_query
            || search_resp.changed()
        {
            dialog.start = 0;
            dialog.previous_starts.clear();
            dialog.matched = 0;
            dialog.change_page(self.time);
        }
        let shown_total = dialog.matched;
        ui.add_space(10.0);
        let body_h = (ui.ctx().screen_rect().height() - 414.0).clamp(220.0, 410.0);
        let total_w = ui.available_width();
        let left_w = (total_w * 0.52).max(270.0);
        let right_w = (total_w - left_w - 12.0).max(200.0);
        let mut clicked: Option<usize> = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.allocate_ui_with_layout(
                Vec2::new(left_w, body_h),
                Layout::top_down(Align::Min),
                |ui| {
                    scroll(ui, "live-results-list", body_h, |ui| {
                        if dialog.rows.is_empty() {
                            let (title, hint) = if dialog.search_pending.is_some() {
                                ("正在查询候选…", "可继续输入关键词")
                            } else if !dialog.query.trim().is_empty() {
                                ("没有匹配的候选", "请调整搜索关键词")
                            } else if !dialog.include_present && dialog.count > 0 {
                                ("目前只发现现存文件", "勾选“包含现存文件”可查看")
                            } else {
                                ("尚无可显示的候选", "正在扫描或结果尚未发布")
                            };
                            empty_state(ui, cx, Icon::Search, title, hint);
                        }
                        for h in &dialog.rows {
                            let (r, resp) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 42.0),
                                Sense::click(),
                            );
                            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                            let sel = dialog.selected == Some(h.id);
                            let hover = animate_bool(
                                ui.ctx(),
                                resp.id.with("h"),
                                resp.hovered(),
                                0.1,
                                ease_out_cubic,
                            );
                            ui.painter().rect_filled(
                                r,
                                CornerRadius::same(10),
                                if sel {
                                    pal.primary_soft
                                } else {
                                    theme::tint_alpha(pal.bg_soft, hover)
                                },
                            );
                            if sel {
                                ui.painter().rect_stroke(
                                    r,
                                    CornerRadius::same(10),
                                    Stroke::new(1.0_f32, pal.primary),
                                    egui::StrokeKind::Inside,
                                );
                            }
                            cx.assets.paint(
                                ui.painter(),
                                Icon::FileGeneric,
                                Pos2::new(r.left() + 18.0, r.center().y),
                                15.0,
                                if sel { pal.primary } else { pal.text_muted },
                            );
                            paint_path_clipped(
                                ui.painter(),
                                ui,
                                Rect::from_min_max(
                                    Pos2::new(r.left() + 34.0, r.top()),
                                    Pos2::new(r.right() - 108.0, r.bottom()),
                                ),
                                &format!("{}　{}", h.name, human(h.size)),
                                if sel { font_medium(12.5) } else { font(12.5) },
                                if sel { pal.primary } else { pal.text },
                                Align2::LEFT_CENTER,
                            );
                            ui.painter().text(
                                Pos2::new(r.right() - 12.0, r.center().y),
                                Align2::RIGHT_CENTER,
                                if h.current == 1 {
                                    format!("现存 · {} 级", h.grade)
                                } else {
                                    format!("{} 级", h.grade)
                                },
                                font(11.5),
                                pal.text_muted,
                            );
                            if resp.clicked() {
                                clicked = Some(h.id);
                            }
                        }
                    });
                },
            );
            ui.allocate_ui_with_layout(
                Vec2::new(right_w, body_h),
                Layout::top_down(Align::Min),
                |ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(right_w, body_h), Sense::hover());
                    ui.painter()
                        .rect_filled(r, CornerRadius::same(12), pal.bg_soft);
                    if dialog.selected.is_none() {
                        let p = ui.painter();
                        p.text(
                            Pos2::new(r.center().x, r.center().y - 8.0),
                            Align2::CENTER_CENTER,
                            "点击左侧候选查看预览",
                            font(12.3),
                            pal.text_muted,
                        );
                    } else {
                        let mut body = dialog.preview_text.clone();
                        if !dialog.preview_hex.is_empty() {
                            if !body.is_empty() {
                                body.push_str("\n\n十六进制\n");
                            }
                            body.push_str(&dialog.preview_hex);
                        }
                        overlay_ui(ui, r.shrink(12.0), Layout::top_down(Align::Min), |ui| {
                            text(
                                ui,
                                dialog.preview_title.chars().take(120).collect::<String>(),
                                12.5,
                                Weight::Semi,
                                pal.text,
                            );
                            ui.add_space(4.0);
                            scroll(ui, "live-results-preview", body_h - 54.0, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&body)
                                            .font(font(11.5))
                                            .color(pal.text_soft),
                                    )
                                    .wrap(),
                                );
                            });
                        });
                    }
                },
            );
        });
        if let Some(id) = clicked {
            dialog.select(id);
        }
        ui.add_space(10.0);
        let mut nav: Option<isize> = None;
        let mut refresh = false;
        row(ui, 8.0, |ui| {
            if Btn::secondary("上一页")
                .height(36.0)
                .size(12.5)
                .pad(14.0)
                .enabled(dialog.start > 0)
                .show(ui, cx)
                .clicked()
            {
                nav = Some(-1);
            }
            if Btn::secondary("下一页")
                .height(36.0)
                .size(12.5)
                .pad(14.0)
                .enabled(dialog.next_start > dialog.start && dialog.next_start < shown_total)
                .show(ui, cx)
                .clicked()
            {
                nav = Some(1);
            }
            let page_note = if dialog.rows.is_empty() {
                if dialog.search_pending.is_some() {
                    "正在查询…".into()
                } else {
                    "共 0 项".into()
                }
            } else {
                format!(
                    "第 {}–{} 项 · 共 {shown_total} 项",
                    dialog.start + 1,
                    dialog.next_start
                )
            };
            trunc(ui, &page_note, 11.8, Weight::Regular, pal.text_muted);
            right_aligned(ui, |ui| {
                // right_to_left：关闭按钮保持在最右侧，刷新位于其左侧。
                if Btn::primary("关闭")
                    .height(36.0)
                    .size(12.8)
                    .pad(18.0)
                    .show(ui, cx)
                    .clicked()
                {
                    self.close_modal();
                }
                if Btn::secondary("刷新")
                    .icon(Icon::Refresh)
                    .height(36.0)
                    .size(12.5)
                    .pad(14.0)
                    .enabled(running)
                    .show(ui, cx)
                    .clicked()
                {
                    refresh = true;
                }
            });
        });
        if let Some(err) = &dialog.error {
            ui.add_space(6.0);
            body_text(ui, &pal, err, 11.8, pal.warning);
        }
        if let Some(dir) = nav {
            if dir < 0 {
                dialog.start = dialog.previous_starts.pop().unwrap_or(0);
            } else {
                dialog.previous_starts.push(dialog.start);
                dialog.start = dialog.next_start;
            }
            dialog.change_page(self.time);
        } else if refresh {
            dialog.refresh(self.time);
        }
        if dialog.pending() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(40));
        }
    }
}

// ---------------------------------------------------------------------------
// LVM / LUKS / BitLocker 容器与加密卷
// ---------------------------------------------------------------------------

pub enum ContainerDetail {
    Lvm(Vec<core::lvm::Info>),
    Luks(core::luks::Info),
    BitLocker(core::bitlocker::Info),
}

pub struct ContainerEntry {
    pub found: core::discover::Found,
    pub detail: std::result::Result<ContainerDetail, String>,
}

pub struct ContainerState {
    pub entries: Vec<ContainerEntry>,
    pub selected: usize,
    pub lvm_selected: usize,
    pub slot: usize,
    pub password: Zeroizing<String>,
    pub error: Option<String>,
}

impl App {
    pub fn container_modal(&mut self, ui: &mut Ui, cx: &Cx, dialog: &mut ContainerState) {
        let pal = *cx.pal;
        if modal_header(
            ui,
            cx,
            Some(Icon::Lock),
            "容器与加密卷",
            Some(&format!(
                "检测到 {} 个 LVM / 加密容器",
                dialog.entries.len()
            )),
            true,
        ) {
            self.close_modal();
        }
        ui.add_space(6.0);
        if dialog.entries.is_empty() {
            body_text(
                ui,
                &pal,
                "当前来源没有可识别的 LVM、LUKS 或 BitLocker 容器。",
                12.5,
                pal.text_muted,
            );
        } else {
            if dialog.selected >= dialog.entries.len() {
                dialog.selected = 0;
            }
            if dialog.entries.len() > 1 {
                let labels: Vec<String> = dialog
                    .entries
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        format!(
                            "{} · 偏移 {} · {}（容器 {}）",
                            e.found.fs,
                            human(e.found.base),
                            human(e.found.len),
                            i + 1
                        )
                    })
                    .collect();
                let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
                row(ui, 8.0, |ui| {
                    text(ui, "选择容器", 12.5, Weight::Medium, pal.text_soft);
                    let w = (ui.available_width() - 78.0).max(180.0);
                    if let Some(i) = select(
                        ui,
                        cx,
                        "container-select",
                        dialog.selected,
                        &refs,
                        w,
                        34.0,
                        true,
                    ) {
                        if i != dialog.selected {
                            dialog.selected = i;
                            dialog.slot = 0;
                            dialog.lvm_selected = 0;
                            dialog.password.zeroize();
                            dialog.error = None;
                        }
                    }
                });
                ui.add_space(5.0);
            }
            let selected = dialog.selected;
            let entry = &dialog.entries[selected];
            let base = entry.found.base;
            let len = entry.found.len;
            let mut open_lvm: Option<String> = None;
            let mut unlock_luks: Option<u32> = None;
            let mut unlock_bitlocker: Option<u32> = None;
            match &entry.detail {
                Err(e) => {
                    body_text(ui, &pal, &self.error_detail(e), 12.5, pal.danger);
                }
                Ok(ContainerDetail::Lvm(list)) => {
                    body_text(
                        ui,
                        &pal,
                        "LVM2 物理卷：选择要打开的逻辑卷。thin、快照或缺失物理卷的卷暂不支持。",
                        12.0,
                        pal.text_muted,
                    );
                    ui.add_space(6.0);
                    let h = if list.is_empty() {
                        140.0
                    } else {
                        (list.len() as f32 * 48.0 + 8.0).clamp(70.0, 300.0)
                    };
                    let mut pick: Option<usize> = None;
                    let cur = dialog.lvm_selected.min(list.len().saturating_sub(1));
                    scroll(ui, "container-lvs", h, |ui| {
                        if list.is_empty() {
                            empty_state(
                                ui,
                                cx,
                                Icon::Stack,
                                "没有可显示的逻辑卷",
                                "可能是元数据损坏或卷类型暂不支持",
                            );
                        }
                        for (idx, info) in list.iter().enumerate() {
                            let (r, resp) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 46.0),
                                Sense::click(),
                            );
                            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                            let sel = cur == idx;
                            let hover = animate_bool(
                                ui.ctx(),
                                resp.id.with("h"),
                                resp.hovered(),
                                0.1,
                                ease_out_cubic,
                            );
                            ui.painter().rect_filled(
                                r,
                                CornerRadius::same(10),
                                if sel {
                                    pal.primary_soft
                                } else {
                                    theme::tint_alpha(pal.bg_soft, hover)
                                },
                            );
                            if sel {
                                ui.painter().rect_stroke(
                                    r,
                                    CornerRadius::same(10),
                                    Stroke::new(1.0_f32, pal.primary),
                                    egui::StrokeKind::Inside,
                                );
                            }
                            cx.assets.paint(
                                ui.painter(),
                                Icon::Stack,
                                Pos2::new(r.left() + 18.0, r.center().y),
                                15.0,
                                if sel { pal.primary } else { pal.text_muted },
                            );
                            paint_path_clipped(
                                ui.painter(),
                                ui,
                                Rect::from_min_max(
                                    Pos2::new(r.left() + 36.0, r.top()),
                                    Pos2::new(r.right() - 118.0, r.bottom()),
                                ),
                                &info.name,
                                font_medium(12.8),
                                if sel {
                                    pal.primary
                                } else if info.unsupported.is_some() {
                                    pal.text_muted
                                } else {
                                    pal.text
                                },
                                Align2::LEFT_CENTER,
                            );
                            if let Some(reason) = &info.unsupported {
                                ui.painter().text(
                                    Pos2::new(r.right() - 12.0, r.center().y),
                                    Align2::RIGHT_CENTER,
                                    "不支持",
                                    font(11.5),
                                    pal.warning,
                                );
                                let _ = reason;
                            } else {
                                ui.painter().text(
                                    Pos2::new(r.right() - 12.0, r.center().y),
                                    Align2::RIGHT_CENTER,
                                    human(info.size),
                                    font(12.0),
                                    pal.text_soft,
                                );
                            }
                            if resp.clicked() {
                                pick = Some(idx);
                            }
                        }
                    });
                    if let Some(idx) = pick {
                        dialog.lvm_selected = idx;
                    }
                    ui.add_space(6.0);
                    let cur = dialog.lvm_selected.min(list.len().saturating_sub(1));
                    if let Some(info) = list.get(cur) {
                        row(ui, 8.0, |ui| {
                            let detail = if let Some(reason) = &info.unsupported {
                                format!("{} · {reason}", info.name)
                            } else {
                                format!("{}  ·  {}", info.name, human(info.size))
                            };
                            trunc(ui, &detail, 12.0, Weight::Regular, pal.text_muted);
                            right_aligned(ui, |ui| {
                                if Btn::primary("打开所选逻辑卷")
                                    .height(36.0)
                                    .size(12.8)
                                    .pad(16.0)
                                    .enabled(info.unsupported.is_none())
                                    .show(ui, cx)
                                    .clicked()
                                {
                                    open_lvm = Some(info.name.clone());
                                }
                            });
                        });
                    }
                }
                Ok(ContainerDetail::Luks(info)) => {
                    let info_text = format!(
                        "LUKS{} · UUID {} · {} · 扇区 {} 字节 · 数据偏移 {}",
                        info.version,
                        info.uuid,
                        info.cipher,
                        info.sector_size,
                        human(info.offset)
                    );
                    body_text(ui, &pal, &info_text, 12.0, pal.text_soft);
                    ui.add_space(8.0);
                    if info.slots.is_empty() {
                        body_text(ui, &pal, "该卷头没有可用的口令密钥槽。", 12.0, pal.warning);
                    } else {
                        let labels: Vec<String> =
                            info.slots.iter().map(|s| format!("密钥槽 {s}")).collect();
                        let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
                        row(ui, 8.0, |ui| {
                            text(ui, "密钥槽", 12.5, Weight::Medium, pal.text_soft);
                            let w = (ui.available_width() - 70.0).max(150.0);
                            if let Some(i) = select(
                                ui,
                                cx,
                                "luks-slot",
                                dialog.slot.min(refs.len() - 1),
                                &refs,
                                w,
                                34.0,
                                true,
                            ) {
                                if dialog.slot != i {
                                    dialog.password.zeroize();
                                    dialog.slot = i;
                                }
                            }
                        });
                        ui.add_space(8.0);
                        text(
                            ui,
                            "口令（通过内存直接传给只读解密层，不写入日志或会话）",
                            12.0,
                            Weight::Medium,
                            pal.text_soft,
                        );
                        ui.add_space(4.0);
                        password_input(
                            ui,
                            cx,
                            "luks-password",
                            &mut dialog.password,
                            "输入 LUKS 口令",
                            Some(Icon::Lock),
                            0.0,
                            36.0,
                        );
                        ui.add_space(10.0);
                        row(ui, 8.0, |ui| {
                            trunc(
                                ui,
                                "口令错误时保留原来源，可重新输入",
                                11.5,
                                Weight::Regular,
                                pal.text_muted,
                            );
                            right_aligned(ui, |ui| {
                                if Btn::primary("解锁并打开")
                                    .icon(Icon::Lock)
                                    .height(38.0)
                                    .size(13.0)
                                    .pad(18.0)
                                    .enabled(!dialog.password.is_empty())
                                    .show(ui, cx)
                                    .clicked()
                                {
                                    unlock_luks =
                                        Some(info.slots[dialog.slot.min(info.slots.len() - 1)]);
                                }
                            });
                        });
                    }
                }
                Ok(ContainerDetail::BitLocker(info)) => {
                    let method = match info.method {
                        0x8002 => "AES-CBC 128",
                        0x8003 => "AES-CBC 256",
                        0x8004 => "AES-XTS 128",
                        0x8005 => "AES-XTS 256",
                        _ => "未知加密方式",
                    };
                    let info_text = format!(
                        "BitLocker v2 · {} · 扇区 {} 字节 · 容量 {}",
                        method,
                        info.sector_size,
                        human(info.size)
                    );
                    body_text(ui, &pal, &info_text, 12.0, pal.text_soft);
                    ui.add_space(8.0);
                    if info.protectors.is_empty() {
                        body_text(
                            ui,
                            &pal,
                            "未找到可用的口令或恢复密码保护器（TPM / 外部密钥暂不支持）。",
                            12.0,
                            pal.warning,
                        );
                    } else {
                        let labels: Vec<String> = info
                            .protectors
                            .iter()
                            .map(|(i, kind)| {
                                let name = match *kind {
                                    "password" => "用户密码",
                                    "recovery" => "48 位恢复密码",
                                    _ => "暂不支持的保护器",
                                };
                                format!("保护器 {i} · {name}")
                            })
                            .collect();
                        let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
                        let slot_idx = dialog.slot.min(refs.len() - 1);
                        row(ui, 8.0, |ui| {
                            text(ui, "解锁保护器", 12.5, Weight::Medium, pal.text_soft);
                            let w = (ui.available_width() - 92.0).max(180.0);
                            if let Some(i) =
                                select(ui, cx, "bl-slot", slot_idx, &refs, w, 34.0, true)
                            {
                                if dialog.slot != i {
                                    dialog.password.zeroize();
                                    dialog.slot = i;
                                }
                            }
                        });
                        let (p_idx, p_kind) = info.protectors[slot_idx];
                        let supported = matches!(p_kind, "password" | "recovery");
                        ui.add_space(8.0);
                        if supported {
                            text(
                                ui,
                                if p_kind == "recovery" {
                                    "恢复密码（48 位数字，可带连字符）"
                                } else {
                                    "用户密码（通过内存直接传给只读解密层）"
                                },
                                12.0,
                                Weight::Medium,
                                pal.text_soft,
                            );
                            ui.add_space(4.0);
                            let hint = if p_kind == "recovery" {
                                "输入 48 位恢复密码"
                            } else {
                                "输入 BitLocker 用户密码"
                            };
                            password_input(
                                ui,
                                cx,
                                "bl-password",
                                &mut dialog.password,
                                hint,
                                Some(Icon::Lock),
                                0.0,
                                36.0,
                            );
                            ui.add_space(10.0);
                            row(ui, 8.0, |ui| {
                                trunc(
                                    ui,
                                    "仅支持已完全加密的 v2 NTFS 卷",
                                    11.5,
                                    Weight::Regular,
                                    pal.text_muted,
                                );
                                right_aligned(ui, |ui| {
                                    if Btn::primary("解锁并打开")
                                        .icon(Icon::Lock)
                                        .height(38.0)
                                        .size(13.0)
                                        .pad(18.0)
                                        .enabled(!dialog.password.is_empty())
                                        .show(ui, cx)
                                        .clicked()
                                    {
                                        unlock_bitlocker = Some(p_idx as u32);
                                    }
                                });
                            });
                        } else {
                            body_text(
                                ui,
                                &pal,
                                "该保护器需要 TPM 或外部密钥，当前版本暂不支持。",
                                12.0,
                                pal.warning,
                            );
                        }
                    }
                }
            }
            if let Some(e) = &dialog.error {
                ui.add_space(6.0);
                body_text(ui, &pal, e, 12.0, pal.danger);
            }
            if let Some(slot) = unlock_luks {
                let password = std::mem::take(&mut *dialog.password);
                actions::unlock_luks_volume(self, base, len, slot, password);
            } else if let Some(slot) = unlock_bitlocker {
                let password = std::mem::take(&mut *dialog.password);
                actions::unlock_bitlocker_volume(self, base, len, slot, password);
            } else if let Some(name) = open_lvm {
                actions::open_logical_volume(self, base, len, name);
            }
        }
        ui.add_space(10.0);
        row(ui, 8.0, |ui| {
            right_aligned(ui, |ui| {
                if Btn::secondary("关闭")
                    .height(36.0)
                    .size(12.8)
                    .pad(18.0)
                    .show(ui, cx)
                    .clicked()
                {
                    self.close_modal();
                }
            });
        });
    }
}
