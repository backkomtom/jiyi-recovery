//! 扫描结果与历史备份共用的文件列表、分页和恢复操作栏。
use super::*;

#[derive(Default)]
pub(super) struct RowData {
    id: usize,
    name: String,
    parent: String,
    size: String,
    grade: String,
    origin: String,
    ext: String,
    selected: bool,
}

fn origin_of(
    h: &Hit,
    wps: bool,
    groups: &std::collections::HashMap<String, usize>,
    key: &str,
) -> String {
    if wps {
        groups.get(key).copied().unwrap_or(1).to_string()
    } else if h.current == 1 {
        "现存".into()
    } else if h.why.contains("碎片重组") {
        "重组".into()
    } else {
        match h.mode.as_str() {
            "quick" => "快速",
            "free" => "空闲",
            _ => "深度",
        }
        .into()
    }
}

fn row_from_hit(
    id: usize,
    h: &Hit,
    wps: bool,
    groups: &std::collections::HashMap<String, usize>,
    key: &str,
) -> RowData {
    let (parent, file) = h.name.rsplit_once('/').unwrap_or((
        if h.path_state == "full" {
            "根目录"
        } else {
            "未知"
        },
        &h.name,
    ));
    RowData {
        id,
        name: file.to_string(),
        parent: if wps {
            jiyi_app::date(h.time.into())
        } else {
            parent.to_string()
        },
        size: human(h.size),
        grade: h.grade.clone(),
        origin: origin_of(h, wps, groups, key),
        ext: h.ext.clone(),
        selected: h.selected != 0,
    }
}

pub(super) fn current_rows(app: &mut App, wps: bool) -> Vec<RowData> {
    if app.list.dirty {
        app.recompute_list();
    }
    app.list.page = app.list.page.min(app.max_page() - 1);
    let start = app.list.page * PAGE_SIZE;
    let end = (start + PAGE_SIZE).min(app.list.ids.len());
    if app
        .list
        .focus
        .is_some_and(|id| !app.list.ids[start..end].contains(&id))
    {
        app.list.focus = None;
        app.clear_preview();
    }
    let session = app.session.as_ref().unwrap();
    app.list.ids[start..end]
        .iter()
        .map(|&id| {
            let key = app.wps_keys.get(id).map(String::as_str).unwrap_or("");
            row_from_hit(id, &session.index.rows[id], wps, &app.wps_groups, key)
        })
        .collect()
}

// 让浮动滚动条位于行边框外，表头和行始终使用相同宽度。
const SCROLL_GUTTER: f32 = 8.0;

/// 表头和内容按同一套边界对齐。窄栏把目录移到文件名下，给扩展名留出空间。
struct Columns {
    check: Rect,
    icon: Rect,
    name: Rect,
    detail: Rect,
    size: Rect,
    grade: Option<Rect>,
    origin: Rect,
    stacked: bool,
}

impl Columns {
    fn new(rect: Rect, wps: bool) -> Self {
        let cell = |left, right| {
            Rect::from_min_max(Pos2::new(left, rect.top()), Pos2::new(right, rect.bottom()))
        };
        let check = cell(rect.left(), rect.left() + 44.0);
        let icon = Rect::from_center_size(
            Pos2::new(check.right() + 17.0, rect.center().y),
            Vec2::splat(30.0),
        );
        let origin = cell(
            rect.right() - if wps { 64.0 } else { 52.0 },
            rect.right() - 4.0,
        );
        let grade = (!wps).then(|| cell(origin.left() - 42.0, origin.left()));
        let size_end = grade.unwrap_or(origin).left() - 5.0;
        let size = cell(size_end - 72.0, size_end);
        let start = icon.right() + 10.0;
        let end = size.left() - 8.0;
        let stacked = end - start < 300.0;
        let (name, detail) = if stacked {
            let both = cell(start, end);
            (
                both.translate(Vec2::new(0.0, -9.0)),
                both.translate(Vec2::new(0.0, 10.0)),
            )
        } else {
            let split = if wps {
                end - 148.0
            } else {
                start + (end - start) * 0.60
            };
            (cell(start, split - 12.0), cell(split, end))
        };
        Self {
            check,
            icon,
            name,
            detail,
            size,
            grade,
            origin,
            stacked,
        }
    }

    fn header(ui: &mut Ui, cx: &Cx, wps: bool) {
        let pal = cx.pal;
        let (rect, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width() - SCROLL_GUTTER, 34.0),
            Sense::hover(),
        );
        let cols = Self::new(rect, wps);
        ui.painter().rect_filled(rect, 9, pal.bg_soft);
        cx.assets.paint(
            ui.painter(),
            Icon::File,
            cols.icon.center(),
            15.0,
            pal.text_muted,
        );
        let label = |x, align, text| {
            ui.painter().text(
                Pos2::new(x, rect.center().y),
                align,
                text,
                font_medium(12.2),
                pal.text_muted,
            );
        };
        label(
            cols.name.left(),
            Align2::LEFT_CENTER,
            if wps { "备份文件" } else { "文件名" },
        );
        if !cols.stacked {
            label(
                cols.detail.left(),
                Align2::LEFT_CENTER,
                if wps { "备份时间" } else { "所在目录" },
            );
        }
        label(cols.size.right(), Align2::RIGHT_CENTER, "大小");
        if let Some(grade) = cols.grade {
            label(grade.center().x, Align2::CENTER_CENTER, "等级");
        }
        label(
            cols.origin.center().x,
            Align2::CENTER_CENTER,
            if wps { "同名" } else { "来源" },
        );
        ui.add_space(5.0);
    }

    fn paint(&self, ui: &Ui, cx: &Cx, p: &egui::Painter, file: &RowData, focused: bool) {
        let pal = cx.pal;
        let icon = Icon::for_ext(&file.ext);
        let tint = icon.file_tint(pal);
        p.rect_filled(self.icon, 8, tint_alpha(tint, 0.11));
        cx.assets.paint(p, icon, self.icon.center(), 16.5, tint);
        let name_font = if focused || file.selected {
            font_medium(13.5)
        } else {
            font(13.5)
        };
        paint_path_clipped(
            p,
            ui,
            self.name,
            &file.name,
            name_font,
            if focused { pal.primary } else { pal.text },
            Align2::LEFT_CENTER,
        );
        paint_path_clipped(
            p,
            ui,
            self.detail,
            &file.parent,
            font(if self.stacked { 11.3 } else { 12.0 }),
            pal.text_muted,
            Align2::LEFT_CENTER,
        );
        paint_text_clipped(
            p,
            ui,
            self.size,
            &file.size,
            font(12.0),
            pal.text_soft,
            Align2::RIGHT_CENTER,
        );
        if let Some(grade) = self.grade {
            let color = match file.grade.as_str() {
                "A" => pal.success,
                "B" => pal.primary,
                "C" => pal.warning,
                "D" => pal.danger,
                _ => pal.text_muted,
            };
            let badge = Rect::from_center_size(grade.center(), Vec2::new(22.0, 20.0));
            p.rect_filled(badge, 6, tint_alpha(color, 0.15));
            p.text(
                badge.center(),
                Align2::CENTER_CENTER,
                &file.grade,
                font_semi(11.5),
                color,
            );
            p.text(
                self.origin.center(),
                Align2::CENTER_CENTER,
                &file.origin,
                font(11.5),
                pal.text_muted,
            );
        } else if file.origin == "1" {
            p.text(
                self.origin.center(),
                Align2::CENTER_CENTER,
                "1",
                font(11.5),
                pal.text_muted,
            );
        } else {
            let count = format!("×{}", file.origin);
            let width = (14.0 + count.len() as f32 * 6.0).min(self.origin.width());
            let badge = Rect::from_center_size(self.origin.center(), Vec2::new(width, 20.0));
            p.rect_filled(badge, 6, pal.warning_soft);
            paint_text_clipped(
                p,
                ui,
                badge,
                &count,
                font_semi(11.5),
                pal.warning,
                Align2::CENTER_CENTER,
            );
        }
    }
}

fn file_row(
    ui: &mut Ui,
    cx: &Cx,
    app: &App,
    file: &RowData,
    wps: bool,
    index: usize,
    height: f32,
) -> Option<ListAct> {
    let pal = cx.pal;
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width() - SCROLL_GUTTER, height),
        Sense::hover(),
    );
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let cols = Columns::new(rect, wps);
    // 勾选热区覆盖左侧整格。文件图标、名称与其余列只用于打开预览。
    let file_rect = Rect::from_min_max(cols.check.right_top(), rect.max);
    let enabled = !app.busy();
    let id = ui.id().with(("file", file.id));
    let response = ui.interact(
        file_rect,
        id,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let focused = app.list.focus == Some(file.id);
    let hover = animate_bool(
        ui.ctx(),
        id.with("hover"),
        enabled && ui.rect_contains_pointer(rect),
        0.12,
        ease_out_cubic,
    );
    let mut p = ui.painter().clone();
    let progress = app.view_anim.raw(cx.time);
    if progress < 1.0 {
        let delay = index.min(10) as f32 * 0.025;
        p.multiply_opacity(ease_out_cubic(
            ((progress - delay) / (1.0 - delay)).max(0.0),
        ));
    }
    if focused {
        p.rect_filled(rect, 11, pal.card_active);
        p.rect_stroke(
            rect,
            11,
            Stroke::new(1.0_f32, tint_alpha(pal.primary, 0.36)),
            egui::StrokeKind::Inside,
        );
    } else {
        if hover > 0.005 {
            p.rect_filled(rect, 11, tint_alpha(pal.bg_soft, hover));
        }
        p.line_segment(
            [
                Pos2::new(cols.icon.left(), rect.bottom()),
                Pos2::new(rect.right() - 6.0, rect.bottom()),
            ],
            Stroke::new(1.0_f32, pal.border.gamma_multiply(0.45)),
        );
    }
    let mut selected = file.selected;
    let key = if wps { "wps-cb" } else { "row-cb" };
    let cb = checkbox_rect(
        ui,
        cx,
        cols.check,
        (key, file.id),
        &mut selected,
        false,
        enabled,
    );
    cb.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Checkbox,
            enabled && ui.is_enabled(),
            selected,
            &file.name,
        )
    });
    cols.paint(ui, cx, &p, file, focused);
    if cb.clicked() && enabled {
        return Some(ListAct::ToggleRow(file.id));
    }
    if response.clicked() && enabled {
        return Some(ListAct::FocusRow(file.id));
    }
    if response.hovered() && enabled {
        response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(format!("{}\n{}", file.name, file.parent));
    }
    None
}

/// 首屏放下尽量完整的行，保留 40–48 点行高和 4–8 点间隙。
fn row_metrics(height: f32, count: usize) -> (f32, f32) {
    let visible = ((height + 8.0) / 56.0).ceil().min(count as f32).max(1.0);
    let gap = ((height - visible * 48.0) / (visible - 1.0).max(1.0)).clamp(4.0, 8.0);
    let row_h = ((height - (visible - 1.0) * gap) / visible).clamp(40.0, 48.0);
    (row_h, gap)
}

pub(super) fn show(
    ui: &mut Ui,
    cx: &Cx,
    app: &App,
    rows: &[RowData],
    total: usize,
    wps: bool,
) -> Option<ListAct> {
    let mut action = None;
    fill_card(ui, cx.pal, |ui| {
        Columns::header(ui, cx, wps);
        let height = (ui.available_height()
            - ui.spacing().item_spacing.y
            - 4.0
            - ui.spacing().interact_size.y)
            .max(0.0);
        let page = app.list.page;
        let pages = app.max_page();
        egui::ScrollArea::vertical()
            .id_salt(("file-list", wps, page))
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .max_height(height)
            .show(ui, |ui| {
                if rows.is_empty() {
                    let (icon, title, hint) = match (wps, total == 0) {
                        (true, true) => (
                            Icon::Wps,
                            "未找到备份",
                            "请检查 WPS 自动备份目录或选择其他目录",
                        ),
                        (true, false) => (
                            Icon::FileGeneric,
                            "没有匹配的备份",
                            "调整搜索、类型或时间筛选",
                        ),
                        (false, true) => (
                            Icon::FileGeneric,
                            "本次没有找到文件",
                            "可调整扫描方式或范围后重试",
                        ),
                        (false, false)
                            if app.result_scope() == SCOPE_RECOVERY
                                && app.list.present == total =>
                        {
                            (
                                Icon::File,
                                "本次只找到现存文件",
                                "在上方选择“现存文件”或“全部结果”查看",
                            )
                        }
                        (false, false) => (
                            Icon::FileGeneric,
                            "没有匹配的结果",
                            "调整搜索、筛选或左侧分类",
                        ),
                    };
                    empty_state_centered(ui, cx, height - 8.0, icon, title, hint);
                }
                let (row_h, gap) = row_metrics(height, rows.len());
                ui.spacing_mut().item_spacing.y = gap;
                for (index, file) in rows.iter().enumerate() {
                    if let Some(act) = file_row(ui, cx, app, file, wps, index, row_h) {
                        action = Some(act);
                    }
                }
            });
        ui.add_space(4.0);
        row(ui, 6.0, |ui| {
            for (label, act) in [
                ("全选筛选结果", ListAct::SelectAllFiltered),
                ("清空勾选", ListAct::ClearSelection),
            ] {
                if Btn::ghost(label)
                    .height(28.0)
                    .size(12.0)
                    .pad(8.0)
                    .enabled(!app.busy())
                    .show(ui, cx)
                    .clicked()
                {
                    action = Some(act);
                }
            }
            right_aligned(ui, |ui| {
                if icon_btn(
                    ui,
                    cx,
                    Icon::ChevronRight,
                    "下一页",
                    30.0,
                    false,
                    page + 1 < pages,
                )
                .clicked()
                {
                    action = Some(ListAct::PageNext);
                }
                if icon_btn(ui, cx, Icon::ChevronLeft, "上一页", 30.0, false, page > 0).clicked()
                {
                    action = Some(ListAct::PagePrev);
                }
                text(
                    ui,
                    format!("{} / {} 页", page + 1, pages),
                    11.8,
                    Weight::Regular,
                    cx.pal.text_muted,
                );
            });
        });
    });
    action
}

/// 从页面下边缘向上分配操作栏和间隙。列表、侧栏和预览都使用同一个下边界。
pub(super) fn layout(ui: &Ui) -> (Rect, f32) {
    let page = ui.max_rect();
    let footer = Rect::from_min_size(
        Pos2::new(page.left(), page.bottom() - 12.0 - 64.0),
        Vec2::new(page.width(), 64.0),
    );
    let main_height = (footer.top() - 14.0 - ui.cursor().min.y).max(0.0);
    (footer, main_height)
}

pub(super) fn footer(
    ui: &mut Ui,
    cx: &Cx,
    app: &mut App,
    bar_rect: Rect,
    wps: bool,
) -> Option<ListAct> {
    let pal = cx.pal;
    let busy_now = app.busy();
    let checked = app.list.checked;
    let matched = app.list.ids.len();
    let index = &app.session.as_ref()?.index;
    let total = index.rows.len();
    let mut stats = vec![
        ("已选文件", format!("{checked} 项")),
        ("合计大小", human(app.list.bytes)),
    ];
    if wps {
        stats.push(("匹配备份", format!("{matched} / {total} 份")));
        stats.push(("同名分组", format!("{} 组", app.wps_groups.len())));
    } else if app.list.checked_present > 0 {
        stats.push(("其中现存文件", format!("{} 项", app.list.checked_present)));
    } else if index.used > 0 {
        stats.push(("内存索引", human(index.used)));
    }
    let mut action = None;
    ui.allocate_rect(bar_rect, Sense::hover());
    paint_card(ui.painter(), bar_rect, pal, pal.card, R_LG);
    let bar_inner = bar_rect.shrink2(Vec2::new(18.0, 0.0));
    overlay_ui(ui, bar_inner, Layout::left_to_right(Align::Center), |ui| {
        let active = if checked > 0 {
            pal.primary
        } else {
            pal.text_muted
        };
        icon_badge(
            ui,
            cx,
            Icon::CheckCircle,
            36.0,
            active,
            if checked > 0 {
                pal.primary_soft
            } else {
                pal.bg_soft2
            },
        );
        ui.add_space(3.0);
        let item_width = if ui.available_width() < 1100.0 && !wps {
            116.0
        } else {
            144.0
        };
        ui.spacing_mut().item_spacing.x = 0.0;
        for (i, (label, value)) in stats.iter().enumerate() {
            let (area, response) =
                ui.allocate_exact_size(Vec2::new(item_width, 42.0), Sense::hover());
            let x = area.left() + if i == 0 { 0.0 } else { 17.0 };
            let y = area.center().y;
            if i > 0 {
                ui.painter().vline(
                    area.left(),
                    (y - 14.0)..=(y + 14.0),
                    Stroke::new(1.0_f32, pal.border_strong),
                );
            }
            ui.painter().text(
                Pos2::new(x, y - 11.0),
                Align2::LEFT_CENTER,
                label,
                font(11.8),
                pal.text_muted,
            );
            let line = Rect::from_min_max(Pos2::new(x, y), Pos2::new(area.right() - 8.0, y + 21.0));
            paint_text_clipped(
                ui.painter(),
                ui,
                line,
                value,
                font_semi(15.0),
                if i == 0 { active } else { pal.text },
                Align2::LEFT_CENTER,
            );
            response.on_hover_text(format!("{label}  {value}"));
        }
        ui.spacing_mut().item_spacing.x = 8.0;
        right_aligned(ui, |ui| {
            let label = if wps {
                "另存勾选版本"
            } else {
                "恢复所选文件"
            };
            if Btn::primary(label)
                .icon(Icon::Download)
                .height(40.0)
                .size(13.8)
                .enabled(checked > 0 && !busy_now)
                .show(ui, cx)
                .clicked()
            {
                action = Some(ListAct::Recover);
            }
            if !wps
                && Btn::secondary("导出报告")
                    .icon(Icon::FileText)
                    .height(38.0)
                    .size(12.8)
                    .enabled(!busy_now)
                    .show(ui, cx)
                    .clicked()
            {
                action = Some(ListAct::Report);
            }
            if !wps
                && Btn::secondary("恢复前检查")
                    .icon(Icon::CheckCircle)
                    .height(38.0)
                    .size(12.8)
                    .enabled(checked > 0 && !busy_now)
                    .show(ui, cx)
                    .clicked()
            {
                action = Some(ListAct::Assess);
            }
            if app.list.office > 0 {
                // right_to_left 布局：先放提示图标，使其位于复选框文本右侧。
                if icon_btn(ui, cx, Icon::About, "旧版 DOC、XLS、PPT 或部分 WPS 复合文档打不开时，可额外提取内部数据流，作为 .bin 文件放在 salvage 文件夹", 24.0, false, true).clicked() {
                        app.open_modal(ModalKind::Message(MessageDialog {
                            title: "另存 Office 修复材料".into(),
                            body: "普通恢复无需勾选。正常副本保存在 files 文件夹。\n旧版 DOC、XLS、PPT 或部分 WPS 复合文档打不开时，可额外提取内部数据流，作为 .bin 文件放在 salvage 文件夹，供专业人员尝试修复。提取会额外占用空间，内部流通常无法单独打开。\nDOCX、XLSX、PPTX 可直接另存正常副本。".into(),
                            tone: Tone::Info,
                            icon: Icon::Info,
                            open_dir: None,
                        }));
                    }
                ui.add_space(2.0);
                checkbox(
                    ui,
                    cx,
                    &mut app.streams,
                    false,
                    Some("另存 Office 修复材料"),
                    !busy_now,
                );
            }
        });
    });
    action
}
