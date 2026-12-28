//! 模态对话框：宿主渲染、确认/消息、协议与指引、恢复工具、选项、结果汇总与关于。

use crate::actions;
use crate::app::*;
use crate::assets::Icon;
use crate::filepick::{render_picker, PickResult};
use crate::motion::*;
use crate::ops;
use crate::pages::ListAct;
use crate::theme::{self, *};
use crate::widgets::*;
use egui::{
    Align, Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Id, Layout, Margin,
    Pos2, Rect, Sense, Stroke, Ui, UiBuilder, Vec2,
};
use jiyi_app as core;
use jiyi_app::files::verify::Report;
use jiyi_app::{field, formats, human, number, update, Target};
use serde_json::Value;
use std::path::{Path, PathBuf};

mod filters;
mod guide;
mod scope;

pub use filters::FilterDraft;

pub struct ModalState {
    pub kind: ModalKind,
    pub opened: f64,
    pub closing: Option<f64>,
}

pub enum ModalKind {
    Confirm(ConfirmDialog),
    Message(MessageDialog),
    License,
    Guide,
    Tools,
    Scope(Box<ScopeDraft>),
    Discover(Box<DiscoverDraft>),
    Filters(Box<FilterDraft>),
    Compare(Box<ops::CompareData>),
    RelatedChoice { reference: usize },
    RelatedList(Box<RelatedListDialog>),
    RelatedCompare(Box<RelatedCompareData>),
    Health(Box<HealthState>),
    SelfCheck(Box<Value>),
    PackageVersions(Box<String>),
    Terms,
    ThirdParty,
    ExportResult(Box<ExportResultState>),
    ImageResult { path: PathBuf, warning: String },
    ImageChoice,
    InstallConfirm { stage: Option<update::Stage> },
    Alias(AliasDialog),
    Picker(Box<crate::filepick::PickerState>),
    DevicePick(Box<DevicePickDialog>),
    LiveResults(Box<crate::dialogs_extra::LiveResultsState>),
    Container(Box<crate::dialogs_extra::ContainerState>),
    About,
}

impl ModalKind {
    pub fn width(&self) -> f32 {
        match self {
            ModalKind::Confirm(_) => 500.0,
            ModalKind::Message(_) => 520.0,
            ModalKind::License => 760.0,
            ModalKind::Guide => 760.0,
            ModalKind::Tools => 660.0,
            ModalKind::Scope(_) | ModalKind::Filters(_) => 836.0,
            ModalKind::Discover(_) => 560.0,
            ModalKind::Compare(_) => 880.0,
            ModalKind::RelatedChoice { .. } => 520.0,
            ModalKind::RelatedList(_) => 600.0,
            ModalKind::RelatedCompare(_) => 920.0,
            ModalKind::Health(_) => 660.0,
            ModalKind::SelfCheck(_) => 620.0,
            ModalKind::PackageVersions(_) => 580.0,
            ModalKind::Terms => 760.0,
            ModalKind::ThirdParty => 760.0,
            ModalKind::ExportResult(_) => 580.0,
            ModalKind::ImageResult { .. } => 560.0,
            ModalKind::ImageChoice => 540.0,
            ModalKind::InstallConfirm { .. } => 520.0,
            ModalKind::Alias(_) => 540.0,
            ModalKind::Picker(_) => 760.0,
            ModalKind::DevicePick(_) => 580.0,
            ModalKind::LiveResults(_) => 860.0,
            ModalKind::Container(_) => 680.0,
            ModalKind::About => 700.0,
        }
    }
    pub fn name(&self) -> &'static str {
        match self {
            ModalKind::Confirm(_) => "Confirm",
            ModalKind::Message(_) => "Message",
            ModalKind::License => "License",
            ModalKind::Guide => "Guide",
            ModalKind::Tools => "Tools",
            ModalKind::Scope(_) => "Scope",
            ModalKind::Discover(_) => "Discover",
            ModalKind::Filters(_) => "Filters",
            ModalKind::Compare(_) => "Compare",
            ModalKind::RelatedChoice { .. } => "RelatedChoice",
            ModalKind::RelatedList(_) => "RelatedList",
            ModalKind::RelatedCompare(_) => "RelatedCompare",
            ModalKind::Health(_) => "Health",
            ModalKind::SelfCheck(_) => "SelfCheck",
            ModalKind::PackageVersions(_) => "PackageVersions",
            ModalKind::Terms => "Terms",
            ModalKind::ThirdParty => "ThirdParty",
            ModalKind::ExportResult(_) => "ExportResult",
            ModalKind::ImageResult { .. } => "ImageResult",
            ModalKind::ImageChoice => "ImageChoice",
            ModalKind::InstallConfirm { .. } => "InstallConfirm",
            ModalKind::Alias(_) => "Alias",
            ModalKind::Picker(_) => "Picker",
            ModalKind::DevicePick(_) => "DevicePick",
            ModalKind::LiveResults(_) => "LiveResults",
            ModalKind::Container(_) => "Container",
            ModalKind::About => "About",
        }
    }
    /// 是否允许点击遮罩或 Esc 关闭。
    pub fn dismissable(&self) -> bool {
        !matches!(self, ModalKind::License)
    }
}

pub struct ConfirmDialog {
    pub title: String,
    pub body: String,
    pub confirm: String,
    pub cancel: String,
    pub tone: Tone,
    pub icon: Icon,
    pub require_check: Option<String>,
    pub checked: bool,
    pub action: ConfirmAction,
}

pub enum ConfirmAction {
    None,
    Exit,
    Home,
    WpsDefault,
    OpenContainer,
    WpsFolder(PathBuf),
    OpenImage {
        path: PathBuf,
        after: OpenAfter,
    },
    NextBatch(PathBuf),
    SelectDevice(usize),
    OpenDevice {
        path: PathBuf,
        size: u64,
        device: Option<u64>,
        after: OpenAfter,
    },
    RaidAssemble,
    RaidAssembleForce,
    OpenRaid,
    LoadPartial {
        path: PathBuf,
    },
    LoadSessionNow(PathBuf),
    ClearLogs,
    ClearSettings,
    ExportRisk {
        target: Target,
        purpose: TargetPurpose,
    },
    ScanMode {
        mode: String,
        restart: bool,
    },
    Assess,
    Fragments,
    LogExport {
        path: PathBuf,
    },
    EnableRawErrors,
}

#[allow(dead_code)]
pub enum TargetPurpose {
    Rebuild(usize),
    Export {
        report_only: bool,
        streams: bool,
    },
    SaveSession {
        file: PathBuf,
        then_next_batch: bool,
    },
    Image {
        rescue: bool,
        resume: Option<PathBuf>,
    },
}

pub struct MessageDialog {
    pub title: String,
    pub body: String,
    pub tone: Tone,
    pub icon: Icon,
    pub open_dir: Option<PathBuf>,
}

pub struct AliasDialog {
    pub hit: usize,
    pub options: Vec<String>,
    pub selected: usize,
}

pub struct ScopeDraft {
    pub confirm_scope: Option<core::formats::Scope>,
    pub mode: String,
    /// 明确勾选的格式扩展名；为空表示扫描所有支持格式。
    pub selected: std::collections::BTreeSet<String>,
    /// 当前浏览的类别（`formats::GROUPS` 下标，从 1 开始）。
    pub group: usize,
    /// 当前类别内格式筛选词。
    pub query: String,
    pub start: String,
    pub end: String,
    pub align: usize,
    pub error: Option<String>,
}

pub struct DiscoverDraft {
    pub start: String,
    pub end: String,
    pub items: Option<Vec<jiyi_app::discover::Found>>,
    pub selected: usize,
    pub error: Option<String>,
}

pub struct ExportResultState {
    pub summary: Value,
    pub report_only: bool,
    pub single: bool,
}

pub struct RelatedListDialog {
    pub reference: usize,
    pub rows: Vec<ops::RelatedRow>,
    pub external: bool,
    pub selected: Option<usize>,
}

pub struct RelatedCompareData {
    pub reference: usize,
    pub cand_index: usize,
    pub external: bool,
    pub ref_name: String,
    pub cand_name: String,
    pub a_text: String,
    pub b_text: String,
    pub left: String,
    pub right: String,
    pub count: usize,
    pub tab_a: usize,
    pub tab_b: usize,
}

pub enum HealthPhase {
    Choice,
    Gaps(Value),
    Smart(Value),
    Error(String),
}

pub struct HealthState {
    pub phase: HealthPhase,
    pub busy: bool,
}

pub struct DevicePickDialog {
    pub purpose: DevicePurpose,
    pub selected: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DevicePurpose {
    Health,
    RaidDevice,
}

impl App {
    // ------------------------------------------------------------------
    // 模态宿主
    // ------------------------------------------------------------------

    pub fn show_modal(&mut self, ctx: &Context, cx: &Cx) {
        let Some(mut state) = self.modal.take() else {
            return;
        };
        let now = self.time;
        let pal = *cx.pal;
        let opening = ease_out_quint(progress(ctx, now - state.opened, 0.26));
        let closing = state
            .closing
            .map(|c| ease_out_cubic(progress(ctx, now - c, 0.18)));
        let t = closing.map(|c| 1.0 - c).unwrap_or(opening);
        if closing.is_some_and(|c| c >= 0.999) {
            self.on_modal_closed(&state.kind);
            return;
        }
        if opening < 1.0 || closing.is_some() {
            ctx.request_repaint();
        }
        let interactive = closing.is_none() && opening > 0.35;
        let width = state.kind.width();
        let screen = ctx.screen_rect();

        // 遮罩
        // 遮罩不参与 Area 的“点击置顶”提升：否则点击弹层外空白后遮罩会盖到卡片上方，
        // 导致协议等不可关闭弹层变暗且无法继续操作。遮罩内部仍分配点击感知区域用于点击外部关闭。
        let backdrop = egui::Area::new(Id::new("jiyi-modal-backdrop"))
            .fade_in(false)
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .interactable(false)
            .show(ctx, |ui| {
                let sense = if interactive && state.kind.dismissable() {
                    Sense::click()
                } else {
                    Sense::hover()
                };
                let (r, resp) = ui.allocate_exact_size(screen.size(), sense);
                ui.painter().rect_filled(
                    r,
                    CornerRadius::same(0),
                    theme::tint_alpha(pal.overlay, 0.92 * t),
                );
                resp
            });
        let clicked_outside = interactive && state.kind.dismissable() && backdrop.inner.clicked();

        self.modal_taken = true;
        self.modal_close_request = false;
        let offset_y = (1.0 - opening) * 18.0 + closing.unwrap_or(0.0) * 10.0;
        let max_h = screen.height() - 64.0;
        let card = egui::Area::new(Id::new("jiyi-modal-card"))
            .fade_in(false)
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::new(0.0, offset_y))
            .show(ctx, |ui| {
                ui.set_opacity(t.clamp(0.0, 1.0));
                ui.set_width(width);
                ui.set_max_height(max_h);
                // 用带点击感知的作用域包住卡片：点击卡片空白处不会穿透到遮罩导致弹层关闭。
                ui.scope_builder(UiBuilder::new().sense(Sense::click()), |ui| {
                    Frame::NONE
                        .fill(pal.card)
                        .stroke(Stroke::new(1.0_f32, pal.border))
                        .corner_radius(CornerRadius::same(20))
                        .inner_margin(Margin::same(22))
                        .shadow(theme::shadow(18, 64, pal.shadow))
                        .show(ui, |ui| {
                            ui.set_width(width - 44.0);
                            if !interactive {
                                ui.disable();
                            }
                            self.modal_content(&mut state.kind, ui, cx, width - 44.0);
                        });
                });
            });
        ctx.memory_mut(|m| m.set_modal_layer(card.response.layer_id));
        let forced = !self.modal_taken;
        self.modal_taken = false;
        let request_close = self.modal_close_request;
        self.modal_close_request = false;
        if forced || self.modal.is_some() {
            // A picker consumes its result in modal_content. Treating a committed
            // selection as cancellation would undo the single-export selection.
            if !matches!(state.kind, ModalKind::Picker(_)) {
                self.on_modal_closed(&state.kind);
            }
            return;
        }
        if (clicked_outside || request_close) && state.closing.is_none() {
            state.closing = Some(now);
            ctx.request_repaint();
        }
        if state.closing.is_some() {
            if let ModalKind::Container(container) = &mut state.kind {
                use zeroize::Zeroize;
                container.password.zeroize();
            }
        }
        self.modal = Some(state);
    }

    pub(crate) fn on_modal_closed(&mut self, kind: &ModalKind) {
        match kind {
            ModalKind::RelatedList(_)
            | ModalKind::RelatedCompare(_)
            | ModalKind::RelatedChoice { .. } => {
                let continuing = matches!(
                    self.modal.as_ref().map(|m| &m.kind),
                    Some(ModalKind::RelatedList(_) | ModalKind::RelatedCompare(_))
                );
                if !continuing && !self.single_export.as_ref().is_some_and(|s| s.external) {
                    self.related_external = None;
                }
            }
            ModalKind::Confirm(d) if matches!(d.action, ConfirmAction::Exit) => {
                if self.modal.is_none() {
                    self.modal = self.previous_modal.take();
                    self.ctx.request_repaint();
                } else if let Some(previous) = self.previous_modal.take() {
                    self.on_modal_closed(&previous.kind);
                }
            }
            ModalKind::Confirm(d) if matches!(d.action, ConfirmAction::LoadPartial { .. }) => {
                self.pending_session = None;
            }
            ModalKind::Confirm(d) => {
                // 风险确认被 Esc/遮罩/取消关闭时，恢复单版本另存的现场。
                if !self.busy() && matches!(d.action, ConfirmAction::ExportRisk { .. }) {
                    crate::actions::restore_single(self);
                }
            }
            ModalKind::Picker(st) => {
                // 选择器被 Esc 或遮罩关闭：等同取消。
                let purpose = st.purpose.clone();
                let keep = self.modal.take();
                crate::actions::finish_pick(self, purpose, None);
                self.modal = keep;
            }
            _ => {}
        }
    }

    pub fn modal_content(&mut self, kind: &mut ModalKind, ui: &mut Ui, cx: &Cx, width: f32) {
        let pal = *cx.pal;
        match kind {
            ModalKind::Confirm(d) => {
                if modal_header(ui, cx, Some(d.icon), &d.title, None, false) {
                    self.close_modal();
                }
                ui.add_space(8.0);
                scroll_fit(
                    ui,
                    ("message-body", &d.title),
                    (ui.ctx().screen_rect().height() - 298.0).max(80.0),
                    |ui| {
                        body_text(ui, &pal, &d.body, 13.0, pal.text_soft);
                    },
                );
                ui.add_space(16.0);
                let mut can_confirm = true;
                if let Some(label) = d.require_check.clone() {
                    let _ = checkbox(ui, cx, &mut d.checked, false, Some(&label), true);
                    can_confirm = d.checked;
                    ui.add_space(10.0);
                }
                row(ui, 8.0, |ui| {
                    right_aligned(ui, |ui| {
                        let confirm_kind = if matches!(d.tone, Tone::Danger | Tone::Warning)
                            && d.require_check.is_some()
                        {
                            BtnKind::Primary
                        } else if matches!(d.tone, Tone::Danger) {
                            BtnKind::Danger
                        } else {
                            BtnKind::Primary
                        };
                        let confirm = Btn::new(&d.confirm, confirm_kind)
                            .height(38.0)
                            .size(13.0)
                            .pad(18.0)
                            .enabled(can_confirm)
                            .show(ui, cx);
                        if confirm.clicked() {
                            let action = std::mem::replace(&mut d.action, ConfirmAction::None);
                            actions::confirm_action(self, action);
                        }
                        let cancel = Btn::secondary(&d.cancel)
                            .height(38.0)
                            .size(13.0)
                            .pad(18.0)
                            .show(ui, cx);
                        if cancel.clicked() {
                            self.close_modal();
                        }
                    });
                });
            }
            ModalKind::Message(d) => {
                if modal_header(ui, cx, Some(d.icon), &d.title, None, true) {
                    self.close_modal();
                }
                ui.add_space(8.0);
                scroll_fit(
                    ui,
                    ("message-body", &d.title),
                    (ui.ctx().screen_rect().height() - 298.0).max(80.0),
                    |ui| {
                        body_text(ui, &pal, &d.body, 13.0, pal.text_soft);
                    },
                );
                ui.add_space(16.0);
                row(ui, 8.0, |ui| {
                    right_aligned(ui, |ui| {
                        if Btn::primary("关闭")
                            .height(38.0)
                            .size(13.0)
                            .pad(20.0)
                            .show(ui, cx)
                            .clicked()
                        {
                            self.close_modal();
                        }
                        if let Some(dir) = &d.open_dir {
                            if Btn::secondary("打开目录")
                                .icon(Icon::External)
                                .height(38.0)
                                .size(13.0)
                                .pad(16.0)
                                .show(ui, cx)
                                .clicked()
                            {
                                self.open_directory(dir.clone());
                            }
                        }
                    });
                });
            }
            ModalKind::License => self.license_modal(ui, cx, width),
            ModalKind::Guide => self.guide_modal(ui, cx),
            ModalKind::Tools => self.tools_modal(ui, cx),
            ModalKind::Scope(draft) => self.scope_modal(ui, cx, draft),
            ModalKind::Discover(draft) => self.discover_modal(ui, cx, draft),
            ModalKind::Filters(draft) => self.filters_modal(ui, cx, draft),
            ModalKind::Compare(data) => self.compare_modal(ui, cx, data),
            ModalKind::RelatedChoice { reference } => self.related_choice_modal(ui, cx, *reference),
            ModalKind::RelatedList(dialog) => self.related_list_modal(ui, cx, dialog),
            ModalKind::RelatedCompare(data) => self.related_compare_modal(ui, cx, data),
            ModalKind::Health(state) => self.health_modal(ui, cx, state),
            ModalKind::SelfCheck(value) => self.selfcheck_modal(ui, cx, value),
            ModalKind::PackageVersions(text) => self.package_versions_modal(ui, cx, text),
            ModalKind::Terms => self.terms_modal(ui, cx, false),
            ModalKind::ThirdParty => self.terms_modal(ui, cx, true),
            ModalKind::ExportResult(state) => self.export_result_modal(ui, cx, state),
            ModalKind::ImageResult { path, warning } => {
                self.image_result_modal(ui, cx, path, warning)
            }
            ModalKind::ImageChoice => self.image_choice_modal(ui, cx),
            ModalKind::InstallConfirm { stage } => self.install_confirm_modal(ui, cx, stage),
            ModalKind::Alias(dialog) => self.alias_modal(ui, cx, dialog),
            ModalKind::Picker(st) => {
                if let Some(res) = render_picker(ui, cx, &pal, st, width) {
                    let purpose = st.purpose.clone();
                    match res {
                        PickResult::Confirm(path) => {
                            self.modal = None;
                            self.modal_taken = false;
                            self.modal_close_request = false;
                            actions::finish_pick(self, purpose, Some(path));
                        }
                        PickResult::Cancel => {
                            self.modal = None;
                            self.modal_taken = false;
                            self.modal_close_request = false;
                            actions::finish_pick(self, purpose, None);
                        }
                    }
                }
            }
            ModalKind::DevicePick(dialog) => self.device_pick_modal(ui, cx, dialog),
            ModalKind::LiveResults(dialog) => self.live_results_modal(ui, cx, dialog),
            ModalKind::Container(dialog) => self.container_modal(ui, cx, dialog),
            ModalKind::About => self.about_modal(ui, cx),
        }
    }

    // ------------------------------------------------------------------
    // 协议与用户指引
    // ------------------------------------------------------------------

    fn license_modal(&mut self, ui: &mut Ui, cx: &Cx, width: f32) {
        let pal = *cx.pal;
        let y = ui.ctx().screen_rect().height() - 250.0;
        // 顶部品牌
        row(ui, 12.0, |ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(46.0), Sense::hover());
            ui.painter().image(
                self.assets.logo().id(),
                r,
                Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
            col(ui, 2.0, |ui| {
                text(ui, "欢迎使用辑佚数据恢复", 19.0, Weight::Semi, pal.text);
                text(
                    ui,
                    "开始前，请阅读并同意用户协议与隐私政策",
                    12.3,
                    Weight::Regular,
                    pal.text_muted,
                );
            });
        });
        ui.add_space(12.0);
        let h = (y - 120.0).clamp(240.0, 460.0);
        let (r, _) = ui.allocate_exact_size(Vec2::new(width, h), Sense::hover());
        ui.painter()
            .rect_filled(r, CornerRadius::same(12), pal.bg_soft);
        ui.painter().rect_stroke(
            r,
            CornerRadius::same(12),
            Stroke::new(1.0_f32, pal.border),
            egui::StrokeKind::Inside,
        );
        let inner = r.shrink(14.0);
        let (plain, marks) = emphasis(core::TERMS);
        overlay_ui(ui, inner, Layout::top_down(Align::Min), |ui| {
            scroll(ui, "license-scroll", h - 28.0, |ui| {
                // 只读、可选中复制；**重点** 标记渲染为加黑，不进入复制文本。
                legal_text(
                    ui,
                    &plain,
                    &marks,
                    font(12.2),
                    font_semi(12.2),
                    pal.text_soft,
                    pal.text,
                );
            });
        });
        ui.add_space(12.0);
        row(ui, 8.0, |ui| {
            checkbox(
                ui,
                cx,
                &mut self.license_agreed,
                false,
                Some("我已阅读并同意《用户协议》与《隐私政策》"),
                true,
            );
            if !self.live {
                right_aligned(ui, |ui| {
                    checkbox(
                        ui,
                        cx,
                        &mut self.remember_consent,
                        false,
                        Some("在本机记住同意"),
                        true,
                    )
                    .on_hover_text("勾选后才会写入同意记录，下次启动可跳过协议和指引。");
                });
            }
        });
        ui.add_space(10.0);
        row(ui, 10.0, |ui| {
            if Btn::ghost("退出应用")
                .height(40.0)
                .size(13.0)
                .pad(16.0)
                .show(ui, cx)
                .clicked()
            {
                let ctx = self.ctx.clone();
                self.quit(&ctx);
            }
            right_aligned(ui, |ui| {
                let ok = Btn::primary("同意并继续")
                    .icon(Icon::ArrowRight)
                    .height(40.0)
                    .size(13.8)
                    .pad(20.0)
                    .enabled(self.license_agreed)
                    .show(ui, cx);
                if ok.clicked() && self.license_agreed {
                    if self.remember_consent && !self.live {
                        if let Err(e) = core::accept(true) {
                            self.log_error("保存同意记录", "未能保存", &e.to_string());
                            self.toast(Tone::Warning, "保存失败，本次同意仅在当前窗口有效");
                        }
                    }
                    self.license_required = false;
                    self.license_agreed = false;
                    self.remember_consent = false;
                    self.modal = None;
                    self.modal_taken = false;
                    if self.guide_after_license {
                        self.guide_after_license = false;
                        self.open_modal(ModalKind::Guide);
                    }
                }
            });
        });
    }

    // ------------------------------------------------------------------
    // 恢复工具
    // ------------------------------------------------------------------

    fn tools_modal(&mut self, ui: &mut Ui, cx: &Cx) {
        let pal = *cx.pal;
        if modal_header(
            ui,
            cx,
            Some(Icon::Tools),
            "恢复工具",
            Some("补充扫描、结构检查、版本对比与报告"),
            true,
        ) {
            self.close_modal();
        }
        ui.add_space(8.0);
        let (pending, fragment_action, has_volumes, any_selected, has_focus, batch_ready) = {
            match &self.session {
                Some(s) => {
                    let pending: u64 = s
                        .points
                        .values()
                        .map(|p| p.regions.len().saturating_sub(p.reviewed) as u64)
                        .sum();
                    (
                        pending,
                        s.fragment_action(),
                        !s.volumes().is_empty(),
                        s.index.rows.iter().any(|h| h.selected != 0),
                        self.list.focus.is_some(),
                        s.can_continue_batch(),
                    )
                }
                None => (0, None, false, false, false, false),
            }
        };
        let mut click: Option<&'static str> = None;
        let mut rebuild = None;
        let section = |ui: &mut Ui, title: &str| {
            ui.add_space(6.0);
            text(ui, title, 12.0, Weight::Medium, pal.text_muted);
            ui.add_space(2.0);
        };
        scroll_fit(
            ui,
            "tools-scroll",
            ui.ctx().screen_rect().height() - 330.0,
            |ui| {
                section(ui, "恢复前核对");
                row(ui, 8.0, |ui| {
                    let h2 = ((ui.available_width() - 8.0) * 0.5).max(120.0);
                    let w = (ui.available_width() - 8.0) * 0.5;
                    if Btn::secondary("检查所选文件的可用性")
                        .icon(Icon::CheckCircle)
                        .height(38.0)
                        .size(12.6)
                        .min_width(h2)
                        .enabled(any_selected)
                        .show(ui, cx)
                        .clicked()
                    {
                        click = Some("assess");
                    }
                    if Btn::secondary("相关版本与 WPS 备份")
                        .icon(Icon::History)
                        .height(38.0)
                        .size(12.6)
                        .min_width(w)
                        .enabled(has_focus)
                        .show(ui, cx)
                        .clicked()
                    {
                        click = Some("related");
                    }
                });
                section(ui, "补充扫描");
                row(ui, 8.0, |ui| {
                    let h2 = ((ui.available_width() - 8.0) * 0.5).max(120.0);
                    if Btn::secondary("补找原名与目录")
                        .icon(Icon::Search)
                        .height(38.0)
                        .size(12.6)
                        .min_width(h2)
                        .enabled(has_volumes)
                        .show(ui, cx)
                        .clicked()
                    {
                        click = Some("names");
                    }
                    let rlabel = format!("补扫受限区域  ·  {pending}");
                    if Btn::secondary(&rlabel)
                        .icon(Icon::Shield)
                        .height(38.0)
                        .size(12.6)
                        .min_width(h2)
                        .enabled(pending > 0)
                        .show(ui, cx)
                        .clicked()
                    {
                        click = Some("review");
                    }
                });
                section(ui, "碎片与分批");
                row(ui, 8.0, |ui| {
                    let h2 = ((ui.available_width() - 8.0) * 0.5).max(120.0);
                    let flabel = fragment_action.unwrap_or("查找碎片与视频");
                    if Btn::secondary(flabel)
                        .icon(Icon::Layers)
                        .height(38.0)
                        .size(12.6)
                        .min_width(h2)
                        .enabled(fragment_action.is_some())
                        .show(ui, cx)
                        .clicked()
                    {
                        click = Some("fragments");
                    }
                    if Btn::secondary("保存本批并继续")
                        .icon(Icon::Save)
                        .height(38.0)
                        .size(12.6)
                        .min_width(h2)
                        .enabled(batch_ready)
                        .show(ui, cx)
                        .clicked()
                    {
                        click = Some("batch");
                    }
                });
                text(
                    ui,
                    "不限类型和对齐的全区深扫完成或停止后，可单独查找碎片。结果已满时请先分批续扫。",
                    11.5,
                    Weight::Regular,
                    pal.text_faint,
                );
                if let Some(point) = self
                    .session
                    .as_ref()
                    .and_then(|s| s.points.get("deep"))
                    .filter(|p| !p.rebuilds.is_empty())
                {
                    section(ui, "尝试重建视频索引");
                    body_text(
                        ui,
                        &pal,
                        "尝试保留 AAC 原声。无法确认音轨时只保存画面，缺少帧率时按 30 帧/秒处理。",
                        12.0,
                        pal.text_soft,
                    );
                    for (i, plan) in point.rebuilds.iter().enumerate() {
                        let start = plan.ranges[0].0;
                        if plan.width == 0 {
                            body_text(
                                ui,
                                &pal,
                                &format!("#{} · 偏移 {start} · 需通过命令行提供参考索引", i + 1),
                                12.0,
                                pal.text_muted,
                            );
                            continue;
                        }
                        let label = format!(
                            "重建 #{} · {}×{} · {} 帧 · 偏移 {start}",
                            i + 1,
                            plan.width,
                            plan.height,
                            plan.frames
                        );
                        if Btn::secondary(&label)
                            .height(36.0)
                            .size(12.6)
                            .show(ui, cx)
                            .clicked()
                        {
                            rebuild = Some(i);
                        }
                    }
                }
                section(ui, "设备与报告");
                row(ui, 8.0, |ui| {
                    let h2 = ((ui.available_width() - 8.0) * 0.5).max(120.0);
                    if Btn::secondary("磁盘健康与读错分布")
                        .icon(Icon::HeartPulse)
                        .height(38.0)
                        .size(12.6)
                        .min_width(h2)
                        .show(ui, cx)
                        .clicked()
                    {
                        click = Some("health");
                    }
                    if Btn::secondary("校验恢复结果")
                        .icon(Icon::Shield)
                        .height(38.0)
                        .size(12.6)
                        .min_width(h2)
                        .show(ui, cx)
                        .clicked()
                    {
                        click = Some("verify");
                    }
                });
                row(ui, 8.0, |ui| {
                    let h2 = ((ui.available_width() - 8.0) * 0.5).max(120.0);
                    if Btn::secondary("导出扫描报告与目录树")
                        .icon(Icon::FileText)
                        .height(38.0)
                        .size(12.6)
                        .min_width(h2)
                        .enabled(!self.wps_mode())
                        .show(ui, cx)
                        .clicked()
                    {
                        click = Some("report");
                    }
                    if Btn::secondary("浏览原目录")
                        .icon(Icon::FolderOpen)
                        .height(38.0)
                        .size(12.6)
                        .min_width(h2)
                        .show(ui, cx)
                        .clicked()
                    {
                        click = Some("folders");
                    }
                });
            },
        );
        ui.add_space(8.0);
        row(ui, 8.0, |ui| {
            let _h2 = ((ui.available_width() - 8.0) * 0.5).max(120.0);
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
        if let Some(index) = rebuild {
            self.modal = None;
            self.modal_taken = false;
            actions::choose_rebuild_dir(self, index);
        }
        if let Some(c) = click {
            self.modal = None;
            self.modal_taken = false;
            match c {
                "assess" => actions::list_action(self, ListAct::Assess),
                "related" => {
                    if let Some(hit) = self.list.focus {
                        actions::open_related_choice(self, hit);
                    }
                }
                "names" => actions::start_names(self, true),
                "review" => actions::list_action(self, ListAct::Review),
                "fragments" => actions::list_action(self, ListAct::Fragments),
                "batch" => actions::list_action(self, ListAct::Batch),
                "health" => actions::open_health(self),
                "verify" => {
                    self.verify.active = true;
                    self.raid_open = false;
                }
                "report" => actions::start_export_flow(self, true),
                "folders" => {
                    actions::list_action(self, ListAct::TreeMode(1));
                    self.close_modal();
                }
                _ => {}
            }
        }
    }

    // ------------------------------------------------------------------
    // 查找分区
    // ------------------------------------------------------------------

    fn discover_modal(&mut self, ui: &mut Ui, cx: &Cx, draft: &mut DiscoverDraft) {
        let pal = *cx.pal;
        let (size, has_found) = self
            .session
            .as_ref()
            .map(|s| (s.src.size, s.found.is_some()))
            .unwrap_or((0, false));
        if let Some(items) = draft.items.as_ref() {
            // 结果阶段
            if modal_header(
                ui,
                cx,
                Some(Icon::Grid),
                "选择快速扫描和原名核对使用的卷",
                Some("程序仅读取来源，候选不会写入分区表"),
                true,
            ) {
                self.close_modal();
            }
            ui.add_space(8.0);
            let mut clicked: Option<usize> = None;
            let h = (ui.ctx().screen_rect().height() - 340.0).clamp(120.0, 320.0);
            scroll(ui, "discover-result", h, |ui| {
                let parts = self
                    .session
                    .as_ref()
                    .map(|s| s.src.parts.clone())
                    .unwrap_or_default();
                for (i, v) in items.iter().enumerate() {
                    let known = parts.iter().any(|p| p.base == v.base);
                    let (r, resp) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 52.0), Sense::click());
                    let sel = draft.selected == i;
                    let hover = animate_bool(
                        ui.ctx(),
                        resp.id.with("h"),
                        resp.hovered(),
                        0.1,
                        ease_out_cubic,
                    );
                    ui.painter().rect_filled(
                        r,
                        CornerRadius::same(12),
                        if sel {
                            pal.primary_soft
                        } else {
                            theme::tint_alpha(pal.bg_soft, hover)
                        },
                    );
                    if sel {
                        ui.painter().rect_stroke(
                            r,
                            CornerRadius::same(12),
                            Stroke::new(1.0_f32, pal.primary),
                            egui::StrokeKind::Inside,
                        );
                    }
                    let dot = Pos2::new(r.left() + 22.0, r.center().y);
                    ui.painter().circle_stroke(
                        dot,
                        8.0,
                        Stroke::new(1.6_f32, if sel { pal.primary } else { pal.border_strong }),
                    );
                    if sel {
                        ui.painter().circle_filled(dot, 4.5, pal.primary);
                    }
                    ui.painter().text(
                        Pos2::new(r.left() + 42.0, r.top() + 19.0),
                        Align2::LEFT_CENTER,
                        format!("{}    {}", v.fs, human(v.len)),
                        font_medium(13.2),
                        pal.text,
                    );
                    ui.painter().text(
                        Pos2::new(r.left() + 42.0, r.top() + 37.0),
                        Align2::LEFT_CENTER,
                        format!("起点 {} 字节", v.base),
                        font(11.5),
                        pal.text_muted,
                    );
                    let (ct, ck) = if known {
                        ("已识别", ChipKind::Success)
                    } else {
                        ("候选", ChipKind::Primary)
                    };
                    let chip_w = 56.0;
                    let cr = Rect::from_center_size(
                        Pos2::new(r.right() - 40.0, r.center().y),
                        Vec2::new(chip_w, 22.0),
                    );
                    let (bg, fg) = match ck {
                        ChipKind::Success => (pal.success_soft, pal.success),
                        _ => (pal.primary_soft, pal.primary),
                    };
                    ui.painter().rect_filled(cr, CornerRadius::same(7), bg);
                    ui.painter().text(
                        cr.center(),
                        Align2::CENTER_CENTER,
                        ct,
                        font_medium(11.0),
                        fg,
                    );
                    if resp.clicked() {
                        clicked = Some(i);
                    }
                }
            });
            if let Some(i) = clicked {
                draft.selected = i;
            }
            ui.add_space(10.0);
            let items_clone = items.clone();
            row(ui, 8.0, |ui| {
                right_aligned(ui, |ui| {
                    if Btn::primary("使用此卷")
                        .height(38.0)
                        .size(13.0)
                        .pad(22.0)
                        .show(ui, cx)
                        .clicked()
                    {
                        if let Some(v) = items_clone.get(draft.selected) {
                            let spec = format!("{}:{}", v.base, v.len);
                            let res = self.session.as_mut().map(|s| s.select_volume(Some(&spec)));
                            match res {
                                Some(Ok(())) => {
                                    if let Some(s) = self.session.as_mut() {
                                        let idx = if s.volumes().is_empty() { 2 } else { 0 };
                                        self.scenario = None;
                                        self.mode = idx;
                                        s.mode = core::MODES[idx].into();
                                    }
                                    if self.has_scan {
                                        self.unsaved = true;
                                    }
                                    self.list.dirty = true;
                                    self.preview = PreviewState::default();
                                    self.list.focus = None;
                                    self.log(
                                        LogLevel::Info,
                                        "查找分区",
                                        &format!("使用 {} 卷", v.fs),
                                    );
                                    self.toast(Tone::Success, "已切换到找回的卷，可开始快速扫描");
                                    self.close_modal();
                                }
                                Some(Err(e)) => {
                                    self.error(e);
                                }
                                None => {}
                            }
                        }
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
            return;
        }

        if modal_header(
            ui,
            cx,
            Some(Icon::Grid),
            "查找分区",
            Some("只读查找候选卷，不会写入分区表"),
            true,
        ) {
            self.close_modal();
        }
        ui.add_space(8.0);
        body_text(
            ui,
            &pal,
            &format!(
                "在指定范围内查找完整的 NTFS、FAT12/16/32、exFAT、ext4、APFS 和 HFS+ 卷。全盘查找可能耗时较长。来源容量 {}。",
                human(size)
            ),
            12.8,
            pal.text_soft,
        );
        ui.add_space(10.0);
        row(ui, 8.0, |ui| {
            let w = (ui.available_width() - 28.0) * 0.5;
            input(
                ui,
                cx,
                "discover-start",
                &mut draft.start,
                "起点，默认 0",
                None,
                w,
                36.0,
            );
            text(ui, "至", 12.5, Weight::Regular, pal.text_muted);
            input(
                ui,
                cx,
                "discover-end",
                &mut draft.end,
                "终点，默认末尾",
                None,
                w,
                36.0,
            );
        });
        ui.add_space(6.0);
        body_text(
            ui,
            &pal,
            "可填整数字节、MiB 或 GiB。候选卷用于快速扫描和补找原名，深扫范围单独设置。",
            11.8,
            pal.text_muted,
        );
        if let Some(err) = &draft.error {
            ui.add_space(6.0);
            body_text(ui, &pal, err, 12.0, pal.danger);
        }
        ui.add_space(14.0);
        let mut find = false;
        let mut revert = false;
        row(ui, 8.0, |ui| {
            if has_found
                && Btn::ghost("返回原分区表")
                    .height(38.0)
                    .size(12.6)
                    .pad(12.0)
                    .show(ui, cx)
                    .clicked()
            {
                revert = true;
            }
            right_aligned(ui, |ui| {
                if Btn::primary("查找")
                    .icon(Icon::Search)
                    .height(38.0)
                    .size(13.0)
                    .pad(22.0)
                    .show(ui, cx)
                    .clicked()
                {
                    find = true;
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
        if revert {
            if let Some(s) = self.session.as_mut() {
                match s.select_volume(None) {
                    Ok(()) => {
                        self.toast(Tone::Info, "已返回原分区表");
                        self.list.dirty = true;
                        self.close_modal();
                    }
                    Err(e) => self.error(e),
                }
            }
            return;
        }
        if find {
            match formats::Scope::parse(
                "",
                &format!("{}:{}", draft.start.trim(), draft.end.trim()),
                "0",
                size,
            ) {
                Err(e) => draft.error = Some(e),
                Ok(scope) => {
                    if let Some(s) = self.session.as_ref() {
                        let detail = s.src.paths().replace('\n', "   ·   ");
                        self.modal = None;
                        self.modal_taken = false;
                        let meta =
                            actions::JobMeta::new("查找残留分区结构", detail, JobVisual::Generic)
                                .cancel("停止");
                        actions::spawn_discover(self, meta, scope);
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // 导出结果 / 镜像结果 / 镜像方式 / 安装确认 / 别名
    // ------------------------------------------------------------------

    fn export_result_modal(&mut self, ui: &mut Ui, cx: &Cx, st: &mut ExportResultState) {
        let pal = *cx.pal;
        let v = &st.summary;
        let cancelled = v["cancelled"] == true;
        let written = number(v, "written");
        let failed = number(v, "failed");
        let review = number(v, "review");
        let limited = number(v, "limited");
        let duplicates = number(v, "duplicates");
        let streams = number(v, "streams");
        let directory = field(v, "directory").to_string();
        let title = if cancelled {
            "恢复已停止"
        } else if st.report_only {
            "报告已导出"
        } else {
            "恢复完成"
        };
        let (icon, _tone) = if cancelled || failed > 0 {
            (Icon::AlertTriangle, Tone::Warning)
        } else {
            (Icon::CheckCircle, Tone::Success)
        };
        if modal_header(ui, cx, Some(icon), title, None, true) {
            self.close_modal();
            return;
        }
        ui.add_space(8.0);
        if st.report_only {
            body_text(
                ui,
                &pal,
                "已生成报告、完整候选目录 directory.html 和 JSON 清单。",
                13.0,
                pal.text_soft,
            );
        } else if st.single {
            body_text(
                ui,
                &pal,
                if failed == 0 {
                    "所选版本已另存成功。"
                } else {
                    "所选版本未能保存，请检查原因后重试。"
                },
                13.0,
                pal.text_soft,
            );
        } else {
            let tiles = [
                ("成功", written.to_string(), pal.success),
                (
                    "失败",
                    failed.to_string(),
                    if failed > 0 {
                        pal.danger
                    } else {
                        pal.text_muted
                    },
                ),
                (
                    "需复核",
                    review.to_string(),
                    if review > 0 {
                        pal.warning
                    } else {
                        pal.text_muted
                    },
                ),
                ("有限检查", limited.to_string(), pal.text_muted),
            ];
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let w = (ui.available_width() - 24.0) / 4.0;
                for (cap, val, color) in tiles {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 62.0), Sense::hover());
                    ui.painter()
                        .rect_filled(r, CornerRadius::same(11), pal.bg_soft);
                    ui.painter().text(
                        Pos2::new(r.left() + 12.0, r.top() + 18.0),
                        Align2::LEFT_CENTER,
                        cap,
                        font(11.2),
                        pal.text_muted,
                    );
                    ui.painter().text(
                        Pos2::new(r.left() + 12.0, r.top() + 42.0),
                        Align2::LEFT_CENTER,
                        val,
                        font_semi(17.0),
                        color,
                    );
                }
            });
            ui.add_space(8.0);
            let mut extra = format!("重复 {duplicates} 项");
            if streams > 0 {
                extra += &format!("    ·    修复材料 {streams} 份");
            }
            text(ui, &extra, 12.0, Weight::Regular, pal.text_muted);
            ui.add_space(4.0);
            text(
                ui,
                "具体结果与修复建议请查看 report.html。",
                12.0,
                Weight::Regular,
                pal.text_muted,
            );
        }
        ui.add_space(10.0);
        let (dr, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), Sense::hover());
        ui.painter()
            .rect_filled(dr, CornerRadius::same(9), pal.bg_soft);
        paint_path_clipped(
            ui.painter(),
            ui,
            dr.shrink2(Vec2::new(10.0, 0.0)),
            &directory,
            font_mono(11.2),
            pal.text_soft,
            Align2::LEFT_CENTER,
        );
        ui.add_space(12.0);
        let mut open_dir = false;
        let mut verify_copy = false;
        let mut only_failed = false;
        let failed_ids: Vec<usize> =
            serde_json::from_value(v["failed_ids"].clone()).unwrap_or_default();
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
                if !st.single
                    && Btn::ghost("打开目录")
                        .icon(Icon::External)
                        .height(38.0)
                        .size(12.8)
                        .pad(12.0)
                        .show(ui, cx)
                        .clicked()
                {
                    open_dir = true;
                }
                if !st.report_only
                    && written > 0
                    && !st.single
                    && Btn::secondary("校验副本")
                        .icon(Icon::Shield)
                        .height(38.0)
                        .size(12.8)
                        .pad(14.0)
                        .show(ui, cx)
                        .clicked()
                {
                    verify_copy = true;
                }
                if failed > 0
                    && !st.report_only
                    && !st.single
                    && Btn::secondary("仅勾选失败项")
                        .height(38.0)
                        .size(12.8)
                        .pad(14.0)
                        .show(ui, cx)
                        .clicked()
                {
                    only_failed = true;
                }
            });
        });
        if open_dir {
            self.open_directory(PathBuf::from(&directory));
        }
        if only_failed {
            if let Some(s) = self.session.as_mut() {
                for h in &mut s.index.rows {
                    h.selected = failed_ids.contains(&h.id) as u8;
                }
            }
            self.list.dirty = true;
            self.unsaved = true;
            self.toast(Tone::Info, format!("已勾选 {} 个失败项", failed_ids.len()));
            self.close_modal();
        }
        if verify_copy {
            self.close_modal();
            self.verify.active = true;
            self.verify.plan = None;
            self.verify.report = Report::default();
            self.verify.started = false;
            self.verify.message = None;
            self.verify.ids.clear();
            self.verify.focus = None;
            actions::start_verify_load(
                self,
                std::path::PathBuf::from(directory).join("manifest.json"),
            );
        }
    }

    fn image_result_modal(&mut self, ui: &mut Ui, cx: &Cx, path: &Path, warning: &str) {
        let pal = *cx.pal;
        if modal_header(
            ui,
            cx,
            Some(Icon::CheckCircle),
            "镜像已通过全量回读校验",
            Some("已核对 SHA-256 摘要"),
            true,
        ) {
            self.close_modal();
        }
        ui.add_space(8.0);
        let (dr, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), Sense::hover());
        ui.painter()
            .rect_filled(dr, CornerRadius::same(9), pal.bg_soft);
        paint_path_clipped(
            ui.painter(),
            ui,
            dr.shrink2(Vec2::new(10.0, 0.0)),
            &path.display().to_string(),
            font_mono(11.2),
            pal.text_soft,
            Align2::LEFT_CENTER,
        );
        if !warning.is_empty() {
            ui.add_space(8.0);
            body_text(ui, &pal, warning, 12.2, pal.warning);
        }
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
                if Btn::secondary("打开所在目录")
                    .icon(Icon::External)
                    .height(38.0)
                    .size(12.8)
                    .pad(14.0)
                    .show(ui, cx)
                    .clicked()
                {
                    if let Some(dir) = path.parent() {
                        self.open_directory(dir.to_path_buf());
                    }
                }
            });
        });
    }

    fn image_choice_modal(&mut self, ui: &mut Ui, cx: &Cx) {
        let pal = *cx.pal;
        if modal_header(
            ui,
            cx,
            Some(Icon::Image),
            "制作磁盘镜像",
            Some("原样保存来源，校验全量回读摘要"),
            true,
        ) {
            self.close_modal();
        }
        ui.add_space(8.0);
        body_text(
            ui,
            &pal,
            "普通镜像会在读取出错时停止。容错模式按小块有限重试，保留缺失区间和续作记录。续作会另建镜像。",
            12.8,
            pal.text_soft,
        );
        ui.add_space(12.0);
        let mut choice: Option<u8> = None;
        let opts: [(u8, Icon, &str, &str); 3] = [
            (
                0,
                Icon::CheckCircle,
                "普通镜像",
                "逐段读取并在出错时停止，适合状态良好的来源",
            ),
            (
                1,
                Icon::Shield,
                "容错镜像",
                "读取出错时按 4 KiB 重试，保留缺失区间与续作记录",
            ),
            (
                2,
                Icon::Refresh,
                "从记录续作",
                "选择 rescue.map.json，继续未完成的容错镜像",
            ),
        ];
        for (id, icon, title, desc) in opts {
            let (r, resp) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 62.0), Sense::click());
            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
            let hover = animate_bool(
                ui.ctx(),
                resp.id.with("h"),
                resp.hovered(),
                0.12,
                ease_out_cubic,
            );
            ui.painter().rect_filled(
                r,
                CornerRadius::same(12),
                gradient_mix(pal.bg_soft, pal.primary_soft, hover * 0.7),
            );
            ui.painter().rect_stroke(
                r,
                CornerRadius::same(12),
                Stroke::new(1.0_f32, gradient_mix(pal.border, pal.primary, hover * 0.7)),
                egui::StrokeKind::Inside,
            );
            let ib =
                Rect::from_center_size(Pos2::new(r.left() + 30.0, r.center().y), Vec2::splat(34.0));
            ui.painter()
                .rect_filled(ib, CornerRadius::same(10), pal.primary_soft);
            cx.assets
                .paint(ui.painter(), icon, ib.center(), 18.0, pal.primary);
            ui.painter().text(
                Pos2::new(r.left() + 58.0, r.top() + 21.0),
                Align2::LEFT_CENTER,
                title,
                font_semi(13.5),
                pal.text,
            );
            ui.painter().text(
                Pos2::new(r.left() + 58.0, r.top() + 41.0),
                Align2::LEFT_CENTER,
                desc,
                font(11.5),
                pal.text_muted,
            );
            if resp.clicked() {
                choice = Some(id);
            }
            ui.add_space(8.0);
        }
        ui.add_space(6.0);
        row(ui, 8.0, |ui| {
            right_aligned(ui, |ui| {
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
        if let Some(c) = choice {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/"));
            match c {
                0 => {
                    self.modal = None;
                    self.modal_taken = false;
                    crate::filepick::open_picker(
                        self,
                        crate::filepick::PickMode::folder("选择另一块磁盘上的目标文件夹", &home),
                        crate::filepick::PickPurpose::ImageDir {
                            rescue: false,
                            resume: None,
                        },
                    );
                }
                1 => {
                    self.modal = None;
                    self.modal_taken = false;
                    crate::filepick::open_picker(
                        self,
                        crate::filepick::PickMode::folder("选择另一块磁盘上的目标文件夹", &home),
                        crate::filepick::PickPurpose::ImageDir {
                            rescue: true,
                            resume: None,
                        },
                    );
                }
                _ => {
                    let mut mode = crate::filepick::PickMode::open_file(
                        "选择 rescue.map.json",
                        "容错镜像续作记录",
                    );
                    mode.exts = vec!["json".into()];
                    self.modal = None;
                    self.modal_taken = false;
                    crate::filepick::open_picker(
                        self,
                        mode,
                        crate::filepick::PickPurpose::ResumeMap,
                    );
                }
            }
        }
    }

    fn install_confirm_modal(&mut self, ui: &mut Ui, cx: &Cx, stage: &mut Option<update::Stage>) {
        let Some(verified) = stage.as_ref() else {
            return;
        };
        if modal_header(
            ui,
            cx,
            Some(Icon::Shield),
            "更新已验证",
            Some(&format!("辑佚数据恢复 {}", verified.version)),
            true,
        ) {
            self.close_modal();
        }
        ui.add_space(10.0);
        if verified.version.contains("-Beta-") {
            body_text(
                ui,
                cx.pal,
                "这是 Beta 测试版，功能可能不稳定。",
                13.0,
                cx.pal.warning,
            );
        }
        let install_label = if verified.single_package() {
            body_text(ui, cx.pal,
                "APT 检测到其他软件包缺少依赖。辑佚新旧版本的依赖相同，可用 dpkg 仅更新辑佚。其他软件包的依赖问题仍需单独处理。",
                13.0, cx.pal.warning);
            "仅更新辑佚"
        } else {
            "安装更新"
        };
        body_text(ui, cx.pal,
            "签名、摘要和安装包信息已通过核验。请先保存需要的会话。确认后将再次核验并请求系统授权，关闭此窗口会清理下载的副本。",
            13.0, cx.pal.text_soft);
        ui.add_space(16.0);
        row(ui, 8.0, |ui| {
            if Btn::ghost("暂不更新").height(38.0).show(ui, cx).clicked() {
                self.close_modal();
            }
            right_aligned(ui, |ui| {
                if Btn::primary(install_label)
                    .icon(Icon::Download)
                    .enabled(!self.live && !self.busy())
                    .height(38.0)
                    .pad(20.0)
                    .show(ui, cx)
                    .clicked()
                {
                    self.modal_taken = false;
                    if let Some(stage) = stage.take() {
                        actions::spawn_install(self, format!("版本 {}", stage.version), stage);
                    }
                }
            });
        });
    }

    fn alias_modal(&mut self, ui: &mut Ui, cx: &Cx, dialog: &mut AliasDialog) {
        let pal = *cx.pal;
        if modal_header(
            ui,
            cx,
            Some(Icon::Tag),
            "选择历史名称",
            Some("从恢复线索中找到的其他可用路径"),
            true,
        ) {
            self.close_modal();
        }
        ui.add_space(8.0);
        let mut clicked: Option<usize> = None;
        let h = (ui.ctx().screen_rect().height() - 330.0).clamp(100.0, 300.0);
        scroll_fit(ui, "alias-scroll", h, |ui| {
            for (i, name) in dialog.options.iter().enumerate() {
                let (r, resp) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::click());
                let sel = dialog.selected == i;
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
                paint_path_clipped(
                    ui.painter(),
                    ui,
                    Rect::from_min_max(
                        Pos2::new(r.left() + 12.0, r.top()),
                        Pos2::new(r.right() - 34.0, r.bottom()),
                    ),
                    name,
                    font(12.5),
                    if sel { pal.primary } else { pal.text_soft },
                    Align2::LEFT_CENTER,
                );
                if sel {
                    cx.assets.paint(
                        ui.painter(),
                        Icon::Check,
                        Pos2::new(r.right() - 18.0, r.center().y),
                        14.0,
                        pal.primary,
                    );
                }
                if resp.clicked() {
                    clicked = Some(i);
                }
                ui.add_space(4.0);
            }
        });
        if let Some(i) = clicked {
            dialog.selected = i;
        }
        ui.add_space(12.0);
        let mut apply = false;
        row(ui, 8.0, |ui| {
            right_aligned(ui, |ui| {
                if Btn::primary("使用此路径")
                    .height(38.0)
                    .size(13.0)
                    .pad(20.0)
                    .show(ui, cx)
                    .clicked()
                {
                    apply = true;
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
        if apply {
            let sel = dialog.selected;
            let hit = dialog.hit;
            let res = self
                .session
                .as_mut()
                .and_then(|s| s.index.rows.get_mut(hit))
                .map(|h| h.choose(sel));
            match res {
                Some(Ok(())) => {
                    self.unsaved = true;
                    self.list.dirty = true;
                    self.close_modal();
                    // 刷新预览
                    if self.list.focus == Some(hit) {
                        self.focus_hit(hit);
                    }
                    self.toast(Tone::Success, "已使用所选历史名称");
                }
                Some(Err(e)) => self.error(e),
                None => {}
            }
        }
    }

    // ------------------------------------------------------------------
    // 自检 / 软件包版本 / 协议 / 第三方声明
    // ------------------------------------------------------------------

    fn selfcheck_modal(&mut self, ui: &mut Ui, cx: &Cx, value: &Value) {
        let pal = *cx.pal;
        let passed = value["passed"] == true;
        if modal_header(
            ui,
            cx,
            Some(if passed {
                Icon::CheckCircle
            } else {
                Icon::AlertTriangle
            }),
            "环境详情与自检",
            Some(if passed {
                "离线自检通过"
            } else {
                "请检查未通过的项目"
            }),
            true,
        ) {
            self.close_modal();
        }
        ui.add_space(8.0);
        let ok = |field: &str| {
            if value[field] == true {
                "通过"
            } else {
                "请检查"
            }
        };
        let os_name = ops::os_name();
        let rows: Vec<(&str, String, bool)> = vec![
            (
                "操作系统",
                format!("{os_name}    ·    {}", std::env::consts::ARCH),
                true,
            ),
            (
                "运行模式",
                if self.live {
                    "内存模式".into()
                } else {
                    "常规模式".into()
                },
                true,
            ),
            (
                "设备列表",
                ok("device_list").into(),
                value["device_list"] == true,
            ),
            (
                "恢复引擎摘要测试",
                ok("engine_hash").into(),
                value["engine_hash"] == true,
            ),
            (
                "可用内存",
                value["memory_available"]
                    .as_u64()
                    .map(human)
                    .unwrap_or_else(|| "未知".into()),
                true,
            ),
            ("索引预算", human(number(value, "index_budget")), true),
            (
                "会话格式",
                format!(".jiyi    v{}", value["session_format"]),
                true,
            ),
            ("版本", core::VERSION.to_string(), true),
        ];
        let (r, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), 8.0 + rows.len() as f32 * 34.0),
            Sense::hover(),
        );
        ui.painter()
            .rect_filled(r, CornerRadius::same(12), pal.bg_soft);
        let mut y = r.top() + 6.0;
        for (title, val, good) in &rows {
            ui.painter().text(
                Pos2::new(r.left() + 14.0, y + 15.0),
                Align2::LEFT_CENTER,
                *title,
                font(12.0),
                pal.text_muted,
            );
            let vr = Rect::from_min_max(
                Pos2::new(r.left() + 150.0, y),
                Pos2::new(r.right() - 14.0, y + 30.0),
            );
            paint_text_clipped(
                ui.painter(),
                ui,
                vr,
                val,
                font_medium(12.3),
                if *good { pal.text } else { pal.warning },
                Align2::LEFT_CENTER,
            );
            y += 34.0;
        }
        ui.add_space(10.0);
        if let Ok(key) = std::fs::read(update::INSTALLED_KEY) {
            let k = core::hex(&key);
            if !self.live && !k.is_empty() {
                text(
                    ui,
                    format!("更新公钥 SHA-256    {k}"),
                    10.8,
                    Weight::Regular,
                    pal.text_faint,
                );
                ui.add_space(6.0);
            }
        }
        let mut act: Option<&'static str> = None;
        row(ui, 8.0, |ui| {
            if Btn::ghost("本机软件包版本")
                .icon(Icon::Chip)
                .height(36.0)
                .size(12.4)
                .show(ui, cx)
                .clicked()
            {
                act = Some("packages");
            }
            if Btn::ghost("第三方声明")
                .icon(Icon::FileText)
                .height(36.0)
                .size(12.4)
                .show(ui, cx)
                .clicked()
            {
                act = Some("third");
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
        if let Some(a) = act {
            match a {
                "packages" => {
                    self.modal = None;
                    self.modal_taken = false;
                    actions::start_package_versions(self);
                }
                "third" => {
                    self.modal = None;
                    self.modal_taken = false;
                    self.open_modal(ModalKind::ThirdParty);
                }
                _ => {}
            }
        }
    }

    fn package_versions_modal(&mut self, ui: &mut Ui, cx: &Cx, text: &str) {
        let pal = *cx.pal;
        if modal_header(
            ui,
            cx,
            Some(Icon::Chip),
            "本机软件包版本",
            Some("仅列出本机已安装的相关组件"),
            true,
        ) {
            self.close_modal();
        }
        ui.add_space(8.0);
        body_text(
            ui,
            &pal,
            "系统组件版本来自本机软件包记录。",
            12.0,
            pal.text_muted,
        );
        ui.add_space(8.0);
        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 300.0), Sense::hover());
        ui.painter()
            .rect_filled(r, CornerRadius::same(12), pal.bg_soft);
        let inner = r.shrink(12.0);
        let mut t = text.to_string();
        overlay_ui(ui, inner, Layout::top_down(Align::Min), |ui| {
            scroll(ui, "pkg-scroll", 276.0, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut t)
                        .frame(false)
                        .interactive(false)
                        .font(font_mono(11.5))
                        .text_color(pal.text_soft)
                        .desired_width(ui.available_width()),
                );
            });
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

    fn terms_modal(&mut self, ui: &mut Ui, cx: &Cx, third_party: bool) {
        let pal = *cx.pal;
        let policy_title = format!("辑佚数据恢复 · 第 {} 版", core::POLICY);
        let (title, subtitle, content) = if third_party {
            (
                "软件许可与第三方声明",
                "PolyForm Noncommercial 1.0.0 · 第三方组件遵循各自的许可",
                concat!(
                    include_str!("../../../NOTICE"),
                    "\n",
                    include_str!("../../../LICENSE"),
                    "\n\n",
                    include_str!("../../../assets/legal/third-party.txt")
                ),
            )
        } else {
            ("用户协议与隐私政策", policy_title.as_str(), core::TERMS)
        };
        if modal_header(ui, cx, Some(Icon::FileText), title, Some(subtitle), true) {
            self.close_modal();
        }
        ui.add_space(8.0);
        let h = (ui.ctx().screen_rect().height() - 260.0).clamp(240.0, 520.0);
        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::hover());
        ui.painter()
            .rect_filled(r, CornerRadius::same(12), pal.bg_soft);
        let inner = r.shrink(14.0);
        let (plain, marks) = emphasis(content);
        let (regular, bold) = if third_party {
            (font_mono(11.2), font_semi(11.2))
        } else {
            (font(12.2), font_semi(12.2))
        };
        overlay_ui(ui, inner, Layout::top_down(Align::Min), |ui| {
            scroll(
                ui,
                if third_party {
                    "third-scroll"
                } else {
                    "terms-scroll"
                },
                h - 28.0,
                |ui| {
                    legal_text(
                        ui,
                        &plain,
                        &marks,
                        regular.clone(),
                        bold.clone(),
                        pal.text_soft,
                        pal.text,
                    );
                },
            );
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
    // 关于与更新
    // ------------------------------------------------------------------

    fn about_modal(&mut self, ui: &mut Ui, cx: &Cx) {
        let pal = *cx.pal;
        row(ui, 14.0, |ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(54.0), Sense::hover());
            ui.painter().image(
                self.assets.logo().id(),
                r,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
            col(ui, 2.0, |ui| {
                row(ui, 10.0, |ui| {
                    text(ui, "辑佚数据恢复", 20.0, Weight::Semi, pal.text);
                    chip(ui, &pal, core::VERSION, ChipKind::Primary);
                });
                row(ui, 0.0, |ui| {
                    text(ui, "© 2026", 12.3, Weight::Regular, pal.text_muted);
                    web_link(
                        ui,
                        cx,
                        Btn::link("backkomtom"),
                        "https://github.com/backkomtom",
                        !self.live,
                    );
                });
            });
            right_aligned(ui, |ui| {
                if icon_btn(ui, cx, Icon::X, "关闭", 32.0, false, true).clicked() {
                    self.close_modal();
                }
                web_link(ui, cx, Btn::ghost("项目主页"), update::PROJECT, !self.live);
            });
        });
        ui.add_space(16.0);
        let body_h = (ui.ctx().screen_rect().height() - 236.0).clamp(150.0, 540.0);
        scroll_fit(ui, "about-scroll", body_h, |ui| {
            let card = Frame::NONE
                .fill(pal.bg_soft)
                .corner_radius(CornerRadius::same(14))
                .inner_margin(Margin::same(16));
            card.show(ui, |ui| {
                ui.set_width(ui.available_width());
                row(ui, 8.0, |ui| {
                    icon_badge(ui, cx, Icon::Download, 32.0, pal.primary, pal.primary_soft);
                    text(ui, "版本更新", 15.0, Weight::Semi, pal.text);
                    right_aligned(ui, |ui| {
                        if Btn::primary("检查更新")
                            .icon(Icon::Refresh)
                            .height(34.0)
                            .size(12.8)
                            .enabled(!self.live && !self.busy())
                            .show(ui, cx)
                            .clicked()
                        {
                            self.modal_taken = false;
                            actions::start_update_check(self, false);
                        }
                        web_link(ui, cx, Btn::link("发布记录"), update::RELEASES, !self.live);
                    });
                });
                ui.add_space(6.0);
                if self.live {
                    body_text(
                        ui,
                        &pal,
                        "Live 模式已暂停联网更新、外部链接和设置写入。",
                        12.5,
                        pal.warning,
                    );
                } else if let Some(Ok(msg)) = &self.update_msg {
                    body_text(ui, &pal, msg, 12.5, pal.success);
                } else if let Some(Err(error)) = &self.update_msg {
                    body_text(ui, &pal, &error.to_string(), 12.5, pal.danger);
                    if error.is::<update::VerificationError>() {
                        web_link(
                            ui,
                            cx,
                            Btn::secondary("前往 GitHub 重新下载"),
                            update::RELEASES,
                            true,
                        );
                    }
                } else {
                    body_text(
                        ui,
                        &pal,
                        "通过 GitHub Releases 检查适用于本机的版本。下载和安装均需您确认。",
                        12.5,
                        pal.text_soft,
                    );
                }
                ui.add_space(7.0);
                let can_change = !self.live && !self.busy();
                if checkbox(
                    ui,
                    cx,
                    &mut self.update_beta,
                    false,
                    Some("手动检查时包含 Beta 测试版（仅本次运行）"),
                    can_change,
                )
                .changed()
                {
                    self.update_available = None;
                    self.update_msg = None;
                }
                row(ui, 6.0, |ui| {
                    checkbox(
                        ui,
                        cx,
                        &mut self.update_auto,
                        false,
                        Some("启动时自动检查更新"),
                        !self.live,
                    );
                    if Btn::link("保存设置")
                        .enabled(!self.live && !self.busy())
                        .show(ui, cx)
                        .clicked()
                    {
                        match update::store(self.update_auto) {
                            Ok(()) => self.toast(
                                Tone::Success,
                                if self.update_auto {
                                    "已启用启动时检查更新"
                                } else {
                                    "已关闭自动检查并清除更新设置"
                                },
                            ),
                            Err(_) => {
                                self.update_auto = update::automatic();
                                self.toast(Tone::Danger, "设置保存失败，请检查配置目录权限");
                            }
                        }
                    }
                    if self.update_available.is_some() {
                        right_aligned(ui, |ui| {
                            if Btn::secondary("下载并验证")
                                .icon(Icon::Shield)
                                .height(34.0)
                                .size(12.8)
                                .enabled(!self.live && !self.busy())
                                .show(ui, cx)
                                .clicked()
                            {
                                self.modal_taken = false;
                                actions::start_update_download(self);
                            }
                        });
                    }
                });
            });
            ui.add_space(12.0);
            card.show(ui, |ui| {
                ui.set_width(ui.available_width());
                row(ui, 8.0, |ui| {
                    icon_badge(ui, cx, Icon::AlertCircle, 32.0, pal.primary, pal.primary_soft);
                    text(ui, "问题反馈", 15.0, Weight::Semi, pal.text);
                    right_aligned(ui, |ui| {
                        web_link(ui, cx, Btn::secondary("GitHub Issues").height(34.0), update::ISSUES, !self.live);
                    });
                });
                ui.add_space(6.0);
                body_text(ui, &pal, "先搜索已有问题。新建 Issue 时，请写明软件版本、系统与架构、复现步骤、预期和实际结果。", 12.5, pal.text_soft);
                ui.add_space(3.0);
                body_text(ui, &pal, "提交前请隐去个人信息、文件名和磁盘路径，请勿公开敏感信息。", 12.5, pal.text_muted);
            });
            ui.add_space(12.0);
            Frame::NONE
                .stroke(Stroke::new(1.0_f32, pal.border))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(Margin::symmetric(16, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    row(ui, 12.0, |ui| {
                        text(ui, "运行环境", 12.8, Weight::Regular, pal.text_muted);
                        text(
                            ui,
                            format!("{} · {}", ops::os_name(), std::env::consts::ARCH),
                            13.0,
                            Weight::Medium,
                            pal.text,
                        );
                        right_aligned(ui, |ui| {
                            if Btn::link("环境详情与自检").show(ui, cx).clicked() {
                                self.modal_taken = false;
                                actions::start_self_test(self);
                            }
                        });
                    });
                    ui.add_space(6.0);
                    divider(ui, &pal);
                    ui.add_space(6.0);
                    row(ui, 12.0, |ui| {
                        text(ui, "软件许可", 12.8, Weight::Regular, pal.text_muted);
                        text(
                            ui,
                            "PolyForm Noncommercial 1.0.0",
                            13.0,
                            Weight::Medium,
                            pal.text,
                        );
                        right_aligned(ui, |ui| {
                            if Btn::link("许可与第三方声明").show(ui, cx).clicked() {
                                self.open_modal(ModalKind::ThirdParty);
                            }
                        });
                    });
                });
        });
        ui.add_space(14.0);
        row(ui, 4.0, |ui| {
            if Btn::ghost("协议与隐私")
                .icon(Icon::FileText)
                .size(12.6)
                .show(ui, cx)
                .clicked()
            {
                self.open_modal(ModalKind::Terms);
            }
            if Btn::ghost("清除本地设置")
                .icon(Icon::Trash)
                .size(12.6)
                .enabled(!self.live && !self.busy())
                .show(ui, cx)
                .clicked()
            {
                self.open_modal(ModalKind::Confirm(ConfirmDialog {
                    title: "清除本地设置".into(),
                    body: "清除本机同意记录和更新设置后将退出程序。未保存的结果会丢失，下次启动需重新阅读协议。".into(),
                    confirm: "清除并退出".into(), cancel: "取消".into(), tone: Tone::Danger,
                    icon: Icon::Trash, require_check: None, checked: false, action: ConfirmAction::ClearSettings,
                }));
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
    }
}

/// 解析法律文本中的 `**重点**` 标记：返回去掉标记后的纯文本与加黑区间（字节范围指向纯文本）。
/// 未配对的 `**` 按普通文本保留，不会吞掉后续内容。
pub fn emphasis(text: &str) -> (String, Vec<(usize, usize)>) {
    let mut plain = String::with_capacity(text.len());
    let mut ranges = Vec::new();
    let mut open: Option<usize> = None;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'*') {
            let closing = open.is_some();
            let paired_ahead = text[i + 2..].contains("**");
            if closing || paired_ahead {
                match open.take() {
                    Some(start) if plain.len() > start => ranges.push((start, plain.len())),
                    Some(_) => {}
                    None => open = Some(plain.len()),
                }
                i += 2;
                continue;
            }
            plain.push_str("**");
            i += 2;
            continue;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        plain.push(ch);
        i += ch.len_utf8();
    }
    (plain, ranges)
}

/// 只读、可选中复制的法律文本控件：`marks` 区间使用加黑字体与更深的文字色。
fn legal_text(
    ui: &mut Ui,
    text: &str,
    marks: &[(usize, usize)],
    regular: FontId,
    bold: FontId,
    normal: Color32,
    strong: Color32,
) {
    let mut shown = text;
    let mut layouter = |ui: &Ui, text: &str, wrap_width: f32| {
        let format = |font_id: &FontId, color: Color32| egui::text::TextFormat {
            font_id: font_id.clone(),
            color,
            ..Default::default()
        };
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = wrap_width;
        let mut at = 0usize;
        for &(start, end) in marks {
            let (start, end) = (start.min(text.len()), end.min(text.len()));
            if start <= at
                || end <= start
                || !text.is_char_boundary(start)
                || !text.is_char_boundary(end)
            {
                continue;
            }
            if start > at {
                job.append(&text[at..start], 0.0, format(&regular, normal));
            }
            job.append(&text[start..end], 0.0, format(&bold, strong));
            at = end;
        }
        if at < text.len() {
            job.append(&text[at..], 0.0, format(&regular, normal));
        }
        ui.fonts(|f| f.layout_job(job))
    };
    ui.add(
        egui::TextEdit::multiline(&mut shown)
            .frame(false)
            .font(regular.clone())
            .text_color(normal)
            .desired_width(ui.available_width())
            .layouter(&mut layouter),
    );
}

/// Only fixed project URLs reach the platform. No logs or device details are attached.
fn web_link(ui: &mut Ui, cx: &Cx, button: Btn<'_>, url: &'static str, enabled: bool) {
    if button
        .trailing(Icon::External)
        .size(12.6)
        .enabled(enabled)
        .tip(url)
        .show(ui, cx)
        .clicked()
    {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
}

/// 模态标题栏。返回是否点击了关闭按钮。
pub fn modal_header(
    ui: &mut Ui,
    cx: &Cx,
    icon: Option<Icon>,
    title: &str,
    subtitle: Option<&str>,
    closable: bool,
) -> bool {
    let pal = cx.pal;
    let mut closed = false;
    row(ui, 10.0, |ui| {
        if let Some(ic) = icon {
            let _ = icon_badge(ui, cx, ic, 36.0, pal.primary, pal.primary_soft);
        }
        let reserve = if closable { 40.0 } else { 4.0 };
        let text_w = (ui.available_width() - reserve).max(80.0);
        if let Some(s) = subtitle {
            ui.allocate_ui_with_layout(
                Vec2::new(text_w, 38.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    trunc(ui, title, 16.3, Weight::Semi, pal.text);
                    trunc(ui, s, 11.8, Weight::Regular, pal.text_muted);
                },
            );
        } else {
            // 仅有标题时在左侧图标右侧垂直居中，避免文字贴顶。
            ui.allocate_ui_with_layout(
                Vec2::new(text_w, 36.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    trunc(ui, title, 16.3, Weight::Semi, pal.text);
                },
            );
        }
        if closable {
            right_aligned(ui, |ui| {
                if icon_btn(ui, cx, Icon::X, "关闭", 30.0, false, true).clicked() {
                    closed = true;
                }
            });
        }
    });
    closed
}

/// 自动换行的多行说明文字。
pub fn body_text(ui: &mut Ui, pal: &Palette, text_str: &str, size: f32, color: Color32) {
    let w = ui.available_width();
    let galley = ui
        .painter()
        .layout(text_str.to_owned(), font(size), color, w);
    let h = galley.size().y;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h + 2.0), Sense::hover());
    ui.painter()
        .galley(Pos2::new(rect.left(), rect.top()), galley, color);
    let _ = pal;
}

#[cfg(test)]
mod tests {
    use super::emphasis;

    #[test]
    fn emphasis_marks_bold_ranges_without_leaving_markers() {
        let (plain, ranges) = emphasis("甲**乙**丙**丁**戊");
        assert_eq!(plain, "甲乙丙丁戊");
        let marked: Vec<&str> = ranges.iter().map(|&(s, e)| &plain[s..e]).collect();
        assert_eq!(marked, ["乙", "丁"]);
    }

    #[test]
    fn emphasis_keeps_unpaired_markers_as_plain_text() {
        let (plain, ranges) = emphasis("保留 ** 落单标记");
        assert_eq!(plain, "保留 ** 落单标记");
        assert!(ranges.is_empty());
    }

    #[test]
    fn terms_have_balanced_emphasis_and_plain_copy_text() {
        let (plain, ranges) = emphasis(jiyi_app::TERMS);
        assert_eq!(plain, jiyi_app::plain_terms());
        assert!(!plain.contains("**"));
        assert!(!ranges.is_empty());
        assert!(ranges.iter().all(|&(s, e)| s < e && e <= plain.len()));
        assert!(ranges.windows(2).all(|w| w[0].1 <= w[1].0));
        assert!(ranges
            .iter()
            .all(|&(s, e)| plain.is_char_boundary(s) && plain.is_char_boundary(e)));
    }
}
