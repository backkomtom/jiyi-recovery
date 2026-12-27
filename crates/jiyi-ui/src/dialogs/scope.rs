//! 深扫范围编辑器。按可用窗口高度分配格式区，范围、对齐和操作栏保持可见。
use super::*;
use std::sync::OnceLock;

struct FormatGroup {
    name: &'static str,
    extensions: Vec<&'static str>,
}

impl FormatGroup {
    fn count(&self, draft: &ScopeDraft) -> usize {
        self.extensions
            .iter()
            .filter(|ext| draft.selected.contains(**ext))
            .count()
    }
}

fn groups(mode: &str) -> &'static [FormatGroup] {
    static ALL: OnceLock<Vec<FormatGroup>> = OnceLock::new();
    static FREE: OnceLock<Vec<FormatGroup>> = OnceLock::new();
    let combined = mode == "deep";
    let groups = if combined { &ALL } else { &FREE };
    groups.get_or_init(|| {
        let catalog = formats::catalog();
        formats::GROUPS
            .iter()
            .skip(1)
            .map(|(name, items)| FormatGroup {
                name,
                extensions: items
                    .split_whitespace()
                    .filter(|ext| catalog.contains(ext) || combined && formats::directory_only(ext))
                    .collect(),
            })
            .collect()
    })
}

/// 让名称和数量各自保留可读空间。返回是否需要悬停显示原文。
fn format_labels(
    ui: &Ui,
    rect: Rect,
    name: &str,
    name_font: egui::FontId,
    name_color: Color32,
    label: &str,
    label_color: Color32,
) -> bool {
    let p = ui.painter();
    let label_font = font_medium(11.3);
    let measure = |text: &str, font| {
        p.layout_no_wrap(text.to_owned(), font, Color32::WHITE)
            .size()
            .x
    };
    let name_width = measure(name, name_font.clone());
    let label_width = measure(label, label_font.clone());
    let space = (rect.width() - 6.0).max(0.0);
    let overflow = name_width + label_width > space;
    if overflow {
        let reserved = label_width
            .ceil()
            .max(10.0)
            .min((space - name_width).max(space * 0.5));
        let split = rect.right() - reserved;
        let left = Rect::from_min_max(rect.min, Pos2::new(split - 6.0, rect.bottom()));
        let right = Rect::from_min_max(Pos2::new(split, rect.top()), rect.max);
        paint_text_clipped(
            p,
            ui,
            left,
            name,
            name_font,
            name_color,
            Align2::LEFT_CENTER,
        );
        paint_text_clipped(
            p,
            ui,
            right,
            label,
            label_font,
            label_color,
            Align2::RIGHT_CENTER,
        );
    } else {
        p.text(
            rect.left_center(),
            Align2::LEFT_CENTER,
            name,
            name_font,
            name_color,
        );
        p.text(
            rect.right_center(),
            Align2::RIGHT_CENTER,
            label,
            label_font,
            label_color,
        );
    }
    overflow
}

pub(super) fn category_row(
    ui: &mut Ui,
    cx: &Cx,
    id: usize,
    name: &str,
    label: &str,
    active: bool,
    row_height: f32,
) -> bool {
    let pal = cx.pal;
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), row_height), Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let clicked = response.clicked();
    let active = active || clicked;
    let hover = animate_bool(
        ui.ctx(),
        response.id.with("hover"),
        response.hovered(),
        0.12,
        ease_out_cubic,
    );
    let p = ui.painter();
    let (icon, tint) = if id == 0 {
        (Icon::Layers, pal.primary)
    } else {
        Icon::for_group(id, pal)
    };
    let row = rect.shrink2(Vec2::new(0.0, 1.0));
    if active {
        p.rect_filled(row, 8, pal.card_active);
    } else if hover > 0.0 {
        p.rect_filled(row, 8, tint_alpha(pal.text_soft, hover * 0.06));
    }
    cx.assets.paint(
        p,
        icon,
        row.left_center() + Vec2::new(18.0, 0.0),
        16.0,
        if active { pal.primary } else { tint },
    );
    let labels = Rect::from_min_max(
        row.min + Vec2::new(34.0, 0.0),
        row.max - Vec2::new(9.0, 0.0),
    );
    let clipped = format_labels(
        ui,
        labels,
        name,
        if active { font_semi(12.8) } else { font(12.8) },
        if active { pal.primary } else { pal.text_soft },
        label,
        // 深扫仅在本组有勾选时显示“已选/总数”。
        if active || label.contains('/') {
            pal.primary
        } else {
            pal.text_muted
        },
    );
    if clipped {
        response.on_hover_text(format!("{name}    {label}"));
    }
    clicked
}

fn category_list(ui: &mut Ui, cx: &Cx, draft: &mut ScopeDraft) {
    let pal = cx.pal;
    let (title, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
    ui.painter().text(
        title.left_center() + Vec2::new(10.0, 0.0),
        Align2::LEFT_CENTER,
        "文件类型",
        font_semi(13.5),
        pal.text,
    );
    let row_height = (ui.available_height() / groups(&draft.mode).len() as f32)
        .clamp(20.0, 32.0)
        .floor();
    egui::ScrollArea::vertical()
        .id_salt("scope-categories")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (index, group) in groups(&draft.mode).iter().enumerate() {
                let id = index + 1;
                let count = group.count(draft);
                let label = if count > 0 {
                    format!("{count}/{}", group.extensions.len())
                } else {
                    group.extensions.len().to_string()
                };
                let active = draft.group == id;
                if category_row(ui, cx, id, group.name, &label, active, row_height) && !active {
                    draft.group = id;
                    draft.query.clear();
                }
            }
        });
}

pub(super) fn format_tile(
    ui: &mut Ui,
    cx: &Cx,
    ext: &str,
    selected: bool,
    size: Vec2,
    count: Option<usize>,
) -> bool {
    let pal = cx.pal;
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let clicked = response.clicked();
    let selected = selected != clicked;
    let hover = animate_bool(
        ui.ctx(),
        response.id.with("hover"),
        response.hovered(),
        0.1,
        ease_out_cubic,
    );
    let fill = if selected {
        pal.card_active
    } else {
        gradient_mix(pal.card, pal.bg_soft2, hover * 0.6)
    };
    let line = gradient_mix(
        pal.border,
        pal.primary,
        if selected { 0.75 } else { hover * 0.5 },
    );
    let p = ui.painter();
    p.rect(
        rect,
        8,
        fill,
        Stroke::new(1.0_f32, line),
        egui::StrokeKind::Inside,
    );
    let center = rect.left_center() + Vec2::new(17.0, 0.0);
    let check = Rect::from_center_size(center, Vec2::splat(14.0));
    if selected {
        p.rect_filled(check, 4, pal.primary);
        cx.assets
            .paint(p, Icon::Check, center, 11.0, pal.selection_mark);
    } else {
        p.rect_stroke(
            check,
            4,
            Stroke::new(1.2_f32, pal.border_strong),
            egui::StrokeKind::Inside,
        );
    }
    let name = if count.is_none() && formats::directory_only(ext) {
        response
            .clone()
            .on_hover_text("仅通过目录快扫按原扩展名查找，需要可读的文件系统记录");
        format!(".{ext} *")
    } else if ext.is_empty() {
        "无扩展名".to_owned()
    } else {
        format!(".{ext}")
    };
    let name_font = font_medium(if size.x < 100.0 { 12.0 } else { 12.5 });
    let name_color = if selected { pal.primary } else { pal.text_soft };
    let labels = Rect::from_min_max(
        rect.min + Vec2::new(31.0, 0.0),
        rect.max - Vec2::new(9.0, 0.0),
    );
    if let Some(count) = count {
        let clipped = format_labels(
            ui,
            labels,
            &name,
            name_font,
            name_color,
            &count.to_string(),
            if selected {
                pal.primary
            } else {
                pal.text_muted
            },
        );
        if clipped {
            response.on_hover_text(format!("{name}    {count} 个文件"));
        }
    } else {
        p.text(
            labels.left_center(),
            Align2::LEFT_CENTER,
            name,
            name_font,
            name_color,
        );
    }
    clicked
}

fn format_grid(ui: &mut Ui, cx: &Cx, draft: &mut ScopeDraft, group: &FormatGroup) {
    let query = draft
        .query
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    let visible: Vec<_> = group
        .extensions
        .iter()
        .copied()
        .filter(|e| e.contains(&query) || *e == formats::scan_type(&query))
        .collect();
    if visible.is_empty() {
        let rect = ui.available_rect_before_wrap();
        let message = if formats::directory_only(&query) {
            "请用快扫，再按原扩展名筛选"
        } else {
            "当前类别没有匹配的格式"
        };
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            message,
            font(13.0),
            cx.pal.text_muted,
        );
        return;
    }
    // 每列使用相同的宽度。按类别总行数排版，筛选时第一行位置和按钮宽度保持稳定。
    let (columns, gap) = if ui.available_height() >= 160.0 {
        (5, 9.0)
    } else {
        (6, 6.0)
    };
    let rows = group.extensions.len().div_ceil(columns) as f32;
    let width = (ui.available_width() - (columns - 1) as f32 * gap) / columns as f32;
    let height = ((ui.available_height() + gap) / rows - gap)
        .clamp(27.0, 42.0)
        .floor();
    egui::ScrollArea::vertical()
        .id_salt(("scope-formats", draft.group))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(gap);
            ui.spacing_mut().interact_size.y = height;
            for line in visible.chunks(columns) {
                row(ui, gap, |ui| {
                    for &ext in line {
                        let selected = draft.selected.contains(ext);
                        if format_tile(ui, cx, ext, selected, Vec2::new(width, height), None) {
                            if selected {
                                draft.selected.remove(ext);
                            } else {
                                draft.selected.insert(ext.to_owned());
                            }
                        }
                    }
                });
            }
        });
}

fn format_picker(ui: &mut Ui, cx: &Cx, draft: &mut ScopeDraft) {
    let pal = cx.pal;
    let group = &groups(&draft.mode)[draft.group - 1];
    let selected = group.count(draft);
    let rect = ui.available_rect_before_wrap();
    let strip = |y, height| {
        Rect::from_min_size(
            rect.min + Vec2::new(0.0, y),
            Vec2::new(rect.width(), height),
        )
    };
    overlay_ui(
        ui,
        strip(0.0, 34.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            text(ui, group.name, 14.5, Weight::Semi, pal.text);
            text(
                ui,
                format!("已选 {selected} / {}", group.extensions.len()),
                12.0,
                Weight::Regular,
                pal.text_muted,
            );
            right_aligned(ui, |ui| {
                if Btn::ghost("清空本类")
                    .height(30.0)
                    .size(12.5)
                    .pad(10.0)
                    .enabled(selected > 0)
                    .show(ui, cx)
                    .clicked()
                {
                    for ext in &group.extensions {
                        draft.selected.remove(*ext);
                    }
                }
                if Btn::soft("全选本类")
                    .height(30.0)
                    .size(12.5)
                    .pad(10.0)
                    .enabled(selected < group.extensions.len())
                    .show(ui, cx)
                    .clicked()
                {
                    draft
                        .selected
                        .extend(group.extensions.iter().map(|e| (*e).to_owned()));
                }
            });
        },
    );
    overlay_ui(
        ui,
        strip(39.0, 34.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            input(
                ui,
                cx,
                "scope-filter",
                &mut draft.query,
                "筛选当前类别的扩展名",
                Some(Icon::Search),
                0.0,
                34.0,
            );
        },
    );
    let summary = strip(rect.height() - 38.0, 38.0);
    let grid = strip(84.0, rect.height() - 132.0);
    overlay_ui(ui, grid, Layout::top_down(Align::Min), |ui| {
        ui.shrink_clip_rect(grid);
        format_grid(ui, cx, draft, group);
    });
    let count = draft.selected.len();
    let (label, tint) = if count == 0 {
        (
            if draft.mode == "deep" {
                "先快扫目录，再扫描文件特征。* 表示依赖目录记录。"
            } else {
                "默认扫描全部支持的格式"
            }
            .to_owned(),
            pal.text_muted,
        )
    } else {
        let kinds = draft
            .selected
            .iter()
            .map(|e| format!(".{e}"))
            .collect::<Vec<_>>()
            .join("   ");
        let hint = if draft
            .selected
            .iter()
            .any(|ext| formats::directory_only(ext))
        {
            " · * 依赖目录记录"
        } else {
            ""
        };
        (format!("已选 {count} 种{hint}    {kinds}"), pal.primary)
    };
    ui.painter().rect_filled(summary, 8, pal.bg_soft);
    cx.assets.paint(
        ui.painter(),
        Icon::Tag,
        summary.left_center() + Vec2::new(18.0, 0.0),
        16.0,
        tint,
    );
    let line = Rect::from_min_max(
        summary.min + Vec2::new(34.0, 0.0),
        summary.max - Vec2::new(if count > 0 { 90.0 } else { 8.0 }, 0.0),
    );
    paint_text_clipped(
        ui.painter(),
        ui,
        line,
        &label,
        font(12.0),
        tint,
        Align2::LEFT_CENTER,
    );
    if count > 0 {
        ui.interact(line, ui.id().with("selected"), Sense::hover())
            .on_hover_text(label);
        overlay_ui(
            ui,
            summary.shrink2(Vec2::new(6.0, 0.0)),
            Layout::right_to_left(Align::Center),
            |ui| {
                if Btn::ghost("清空已选")
                    .height(30.0)
                    .size(12.0)
                    .pad(8.0)
                    .show(ui, cx)
                    .clicked()
                {
                    draft.selected.clear();
                }
            },
        );
    }
}

pub(super) fn format_columns(ui: &mut Ui, cx: &Cx, rect: Rect) -> (Rect, Rect) {
    let pal = cx.pal;
    let sidebar = Rect::from_min_size(rect.min, Vec2::new(174.0, rect.height()));
    let picker = Rect::from_min_max(
        rect.min + Vec2::new(190.0, 6.0),
        rect.max - Vec2::new(14.0, 12.0),
    );
    let p = ui.painter();
    p.rect_filled(
        sidebar,
        CornerRadius {
            nw: 13,
            sw: 13,
            ..Default::default()
        },
        pal.bg_soft,
    );
    p.vline(
        sidebar.right(),
        rect.y_range(),
        Stroke::new(1.0_f32, pal.border),
    );
    p.rect_stroke(
        rect,
        13,
        Stroke::new(1.0_f32, pal.border),
        egui::StrokeKind::Inside,
    );
    (sidebar.shrink2(Vec2::new(7.0, 6.0)), picker)
}

fn format_panel(ui: &mut Ui, cx: &Cx, draft: &mut ScopeDraft, rect: Rect) {
    let (sidebar, picker) = format_columns(ui, cx, rect);
    draft.group = draft.group.clamp(1, groups(&draft.mode).len());
    overlay_ui(ui, sidebar, Layout::top_down(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        category_list(ui, cx, draft);
    });
    overlay_ui(ui, picker, Layout::top_down(Align::Min), |ui| {
        format_picker(ui, cx, draft)
    });
}

fn range_controls(ui: &mut Ui, cx: &Cx, draft: &mut ScopeDraft, rect: Rect) {
    let pal = cx.pal;
    let anchor = rect.left_bottom();
    let row_at =
        |y: f32, h| Rect::from_min_size(anchor - Vec2::new(0.0, y), Vec2::new(rect.width(), h));
    let labels = row_at(251.0, 28.0);
    let width = (rect.width() - 16.0) * 0.5;
    let p = ui.painter();
    p.text(
        labels.left_center(),
        Align2::LEFT_CENTER,
        "起始偏移",
        font_semi(13.5),
        pal.text,
    );
    p.text(
        labels.left_center() + Vec2::new(width + 16.0, 0.0),
        Align2::LEFT_CENTER,
        "结束偏移（不含）",
        font_semi(13.5),
        pal.text,
    );
    p.text(
        labels.right_center(),
        Align2::RIGHT_CENTER,
        "可用字节、KiB、MiB、GiB、TiB",
        font(11.8),
        pal.text_muted,
    );
    overlay_ui(
        ui,
        row_at(216.0, 38.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            let start = input(
                ui,
                cx,
                "scope-start",
                &mut draft.start,
                "默认从 0 开始",
                None,
                width,
                38.0,
            );
            let end = input(
                ui,
                cx,
                "scope-end",
                &mut draft.end,
                "默认到来源末尾",
                None,
                width,
                38.0,
            );
            if start.changed() || end.changed() {
                draft.error = None;
            }
        },
    );
    overlay_ui(
        ui,
        row_at(161.0, 38.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            text(ui, "起始对齐", 13.5, Weight::Semi, pal.text);
            ui.add_space(28.0);
            let labels = ["任意位置 · 推荐", "512 字节边界", "4096 字节边界"];
            if segmented(
                ui,
                cx,
                "scope-align",
                &mut draft.align,
                &labels,
                ui.available_width(),
                38.0,
            ) {
                draft.error = None;
            }
        },
    );
    let note = row_at(107.0, 42.0);
    let p = ui.painter();
    let (icon, color, fill, message) = if let Some(error) = &draft.error {
        (
            Icon::AlertCircle,
            pal.danger,
            pal.danger_soft,
            error.as_str(),
        )
    } else {
        (
            Icon::Info,
            pal.text_soft,
            pal.bg_soft,
            "限制对齐可能漏掉文件。更改选项会重置当前深扫断点与待补扫区域，已找到的结果继续保留。",
        )
    };
    p.rect_filled(note, 9, fill);
    cx.assets.paint(
        p,
        icon,
        note.left_center() + Vec2::new(21.0, 0.0),
        17.0,
        if draft.error.is_some() {
            color
        } else {
            pal.primary
        },
    );
    let line = Rect::from_min_max(
        note.min + Vec2::new(39.0, 0.0),
        note.max - Vec2::new(12.0, 0.0),
    );
    paint_path_clipped(p, ui, line, message, font(12.4), color, Align2::LEFT_CENTER);
    if draft.error.is_some() {
        ui.interact(note, ui.id().with("range-error"), Sense::hover())
            .on_hover_text(message);
    }
}

pub(super) fn editor_header(
    ui: &mut Ui,
    cx: &Cx,
    rect: Rect,
    icon: Icon,
    title: &str,
    subtitle: &str,
) -> bool {
    let pal = cx.pal;
    let head = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 42.0));
    overlay_ui(ui, head, Layout::left_to_right(Align::Center), |ui| {
        icon_badge(ui, cx, icon, 40.0, pal.primary, pal.primary_soft);
        ui.add_space(4.0);
        text(ui, title, 20.0, Weight::Semi, pal.text);
        ui.add_space(6.0);
        text(ui, subtitle, 13.0, Weight::Regular, pal.text_muted);
        right_aligned(ui, |ui| {
            icon_btn(ui, cx, Icon::X, "关闭", 32.0, false, true).clicked()
        })
    })
}

pub(super) enum EditorAction {
    Reset,
    Cancel,
    Apply,
}

pub(super) fn editor_footer(
    ui: &mut Ui,
    cx: &Cx,
    rect: Rect,
    reset_label: &str,
    can_apply: bool,
) -> Option<EditorAction> {
    let footer = Rect::from_min_max(rect.left_bottom() - Vec2::new(0.0, 40.0), rect.max);
    overlay_ui(ui, footer, Layout::left_to_right(Align::Center), |ui| {
        let mut action = None;
        if Btn::ghost(reset_label)
            .icon(Icon::Refresh)
            .height(40.0)
            .size(13.0)
            .pad(10.0)
            .show(ui, cx)
            .clicked()
        {
            action = Some(EditorAction::Reset);
        }
        right_aligned(ui, |ui| {
            if Btn::primary("应用")
                .height(40.0)
                .size(13.5)
                .min_width(102.0)
                .enabled(can_apply)
                .show(ui, cx)
                .clicked()
            {
                action = Some(EditorAction::Apply);
            }
            if Btn::secondary("取消")
                .height(40.0)
                .size(13.5)
                .min_width(88.0)
                .show(ui, cx)
                .clicked()
            {
                action = Some(EditorAction::Cancel);
            }
        });
        action
    })
}

impl App {
    pub(super) fn scope_modal(&mut self, ui: &mut Ui, cx: &Cx, draft: &mut ScopeDraft) {
        let size = self.session.as_ref().map(|s| s.src.size).unwrap_or(0);
        let height = (ui.ctx().screen_rect().height() - 118.0).clamp(560.0, 700.0);
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
        let subtitle = format!("来源容量  {}", human(size));
        if editor_header(ui, cx, rect, Icon::Sliders, "深扫选项", &subtitle) {
            self.close_modal();
        }
        let picker = Rect::from_min_max(
            rect.min + Vec2::new(0.0, 58.0),
            rect.max - Vec2::new(0.0, 266.0),
        );
        format_panel(ui, cx, draft, picker);
        range_controls(ui, cx, draft, rect);
        match editor_footer(ui, cx, rect, "恢复默认", true) {
            Some(EditorAction::Reset) => {
                draft.selected.clear();
                draft.query.clear();
                draft.start.clear();
                draft.end.clear();
                draft.align = 0;
                draft.error = None;
            }
            Some(EditorAction::Apply) => self.apply_scope(draft, size),
            Some(EditorAction::Cancel) => self.close_modal(),
            None => {}
        }
    }

    fn apply_scope(&mut self, draft: &mut ScopeDraft, size: u64) {
        let list = draft.selected.iter().cloned().collect::<Vec<_>>();
        let scope = formats::Scope::parse(
            &list.join(" "),
            &format!("{}:{}", draft.start.trim(), draft.end.trim()),
            ["0", "512", "4096"][draft.align.min(2)],
            size,
        );
        match scope {
            Ok(scope) => {
                let mode = draft.mode.clone();
                let prior = self
                    .session
                    .as_ref()
                    .and_then(|s| s.points.get(&mode))
                    .map(|p| p.scope.clone())
                    .unwrap_or_default();
                if scope == prior {
                    self.scenario = None;
                    self.close_modal();
                    return;
                }
                let reset = self
                    .session
                    .as_ref()
                    .and_then(|s| s.points.get(&mode))
                    .is_some_and(|p| {
                        p.position > p.scope.start
                            || !p.regions.is_empty()
                            || p.fragment_position.is_some()
                    });
                if reset && (draft.confirm_scope.as_ref() != Some(&scope) || draft.error.is_none())
                {
                    draft.confirm_scope = Some(scope);
                    draft.error = Some(
                        "更改选项会清除该模式的扫描断点和待补扫区域。再次点“应用”确认。".into(),
                    );
                    return;
                }
                if let Some(s) = self.session.as_mut() {
                    match s.configure(&mode, scope) {
                        Ok(()) => {
                            self.scenario = None;
                            s.mode = mode.clone();
                            for (i, m) in core::MODES.iter().enumerate() {
                                if *m == mode {
                                    self.mode = i;
                                }
                            }
                            if self.has_scan {
                                self.unsaved = true;
                            }
                            self.list.dirty = true;
                            self.toast(Tone::Success, "深扫选项已应用");
                            self.log(LogLevel::Info, "深扫选项", "已更新");
                            self.close_modal();
                        }
                        Err(e) => draft.error = Some(e.to_string()),
                    }
                }
            }
            Err(e) => draft.error = Some(e),
        }
    }
}
