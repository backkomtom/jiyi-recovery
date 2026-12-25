//! 结果筛选。文件类型来自当前范围，草稿在应用前独立于列表和勾选状态。
use super::*;
use scope::{
    category_row, editor_footer, editor_header, format_columns, format_tile, EditorAction,
};
use std::collections::HashSet;
use std::time::{Duration, Instant};

pub struct FilterDraft {
    pub ext: String,
    pub folder: String,
    pub grade: usize,
    pub assessment: usize,
    pub min: String,
    pub max: String,
    pub error: Option<String>,
    pub group: usize,
    pub choices: Vec<(String, usize)>,
    /// 当前搜索及目录范围内的总条数、叠加草稿后的匹配条数。
    pub preview: (usize, usize),
    pending: Option<(Instant, Filter)>,
}

fn size_text(bytes: u64) -> String {
    if bytes == 0 {
        return String::new();
    }
    for (unit, suffix) in [(core::MIB, ""), (1024, " KiB")] {
        if bytes.is_multiple_of(unit) {
            return format!("{}{suffix}", bytes / unit);
        }
    }
    format!("{bytes} B")
}

fn size_value(value: &str, label: &str) -> Result<Option<u64>, String> {
    let value = value.trim();
    // 未指定单位时按 MiB 处理，显式单位按深扫选项的规则解析。
    if value.ends_with(|c: char| c.is_ascii_digit()) {
        formats::parse_bytes(&format!("{value}MiB"), label)
    } else {
        formats::parse_bytes(value, label)
    }
    .map_err(|_| format!("{label}无效或超出范围。请输入整数，例如 100、512 KiB 或 2 GiB。"))
}

impl FilterDraft {
    pub(crate) fn new(app: &App) -> Self {
        let f = &app.list.filter;
        Self {
            ext: f.ext.clone(),
            folder: f.folder.clone(),
            grade: f.grade,
            assessment: f.assessment,
            min: size_text(f.min),
            max: size_text(f.max),
            error: None,
            group: 0,
            choices: app.filter_extensions(),
            preview: app.filter_preview(f),
            pending: None,
        }
    }

    fn parse(&self) -> Result<Filter, String> {
        let min = size_value(&self.min, "最小值")?.unwrap_or(0);
        let max = size_value(&self.max, "最大值")?;
        if max == Some(0) {
            return Err("最大值须大于 0，留空表示不限大小。".into());
        }
        if max.is_some_and(|n| n < min) {
            return Err("最小值不能大于最大值，请调整文件大小范围。".into());
        }
        Ok(Filter {
            ext: split_extensions(&self.ext).join(" "),
            folder: self.folder.trim().trim_matches('/').to_owned(),
            grade: self.grade,
            assessment: self.assessment,
            min,
            max: max.unwrap_or(0),
        })
    }

    fn refresh_preview(&mut self, app: &App, ctx: &Context, changed: bool) {
        let now = Instant::now();
        if changed {
            // 大结果集输入文字时只在停顿后计数，避免每次按键都遍历索引。
            let large = app
                .session
                .as_ref()
                .is_some_and(|s| s.index.rows.len() > 20_000);
            self.error = None;
            self.pending = None;
            match self.parse() {
                Ok(filter) if large => {
                    self.pending = Some((now + Duration::from_millis(180), filter))
                }
                Ok(filter) => self.preview = app.filter_preview(&filter),
                Err(error) => self.error = Some(error),
            }
        }
        if let Some((at, filter)) = &self.pending {
            if *at > now {
                ctx.request_repaint_after(*at - now);
            } else {
                self.preview = app.filter_preview(filter);
                self.pending = None;
            }
        }
    }
}

fn categories(ui: &mut Ui, cx: &Cx, draft: &mut FilterDraft) {
    let mut totals = [0; formats::GROUPS.len() + 1];
    totals[0] = draft.preview.0;
    for (ext, count) in &draft.choices {
        totals[group_of(ext)] += count;
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    let (head, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
    ui.painter().text(
        head.left_center() + Vec2::new(10.0, 0.0),
        Align2::LEFT_CENTER,
        "文件类型",
        font_semi(13.5),
        cx.pal.text,
    );
    let rows = totals.iter().filter(|&&n| n > 0).count().max(1);
    let height = (ui.available_height() / rows as f32)
        .clamp(27.0, 35.0)
        .floor();
    egui::ScrollArea::vertical()
        .id_salt("filter-categories")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (id, count) in totals.into_iter().enumerate() {
                if id != 0 && count == 0 {
                    continue;
                }
                let name = formats::GROUPS.get(id).map_or("其他类型", |g| g.0);
                if category_row(
                    ui,
                    cx,
                    id,
                    name,
                    &count.to_string(),
                    draft.group == id,
                    height,
                ) {
                    draft.group = id;
                }
            }
        });
}

fn extensions(ui: &mut Ui, cx: &Cx, rect: Rect, draft: &mut FilterDraft) -> bool {
    let (sidebar, panel) = format_columns(ui, cx, rect);
    overlay_ui(ui, sidebar, Layout::top_down(Align::Min), |ui| {
        categories(ui, cx, draft)
    });
    let group = draft.group;
    let choices: Vec<_> = draft
        .choices
        .iter()
        .filter(|(ext, _)| group == 0 || group_of(ext) == group)
        .collect();
    let mut selected = split_extensions(&draft.ext);
    let checked: HashSet<_> = selected.iter().map(String::as_str).collect();
    let mut toggle = None;
    let mut clear = false;
    let mut select_group = false;
    let head = Rect::from_min_size(panel.min, Vec2::new(panel.width(), 34.0));
    overlay_ui(ui, head, Layout::left_to_right(Align::Center), |ui| {
        text(ui, "扩展名", 14.5, Weight::Semi, cx.pal.text);
        let hint = if selected.is_empty() {
            "不限格式".to_owned()
        } else {
            format!("已选 {} 种", selected.len())
        };
        text(ui, hint, 12.0, Weight::Regular, cx.pal.text_muted);
        right_aligned(ui, |ui| {
            clear = Btn::ghost("清空已选")
                .height(30.0)
                .size(12.5)
                .pad(10.0)
                .enabled(!selected.is_empty())
                .show(ui, cx)
                .clicked();
            if group != 0 {
                select_group = Btn::soft("全选本类")
                    .height(30.0)
                    .size(12.5)
                    .pad(10.0)
                    .enabled(
                        choices
                            .iter()
                            .any(|(ext, _)| !checked.contains(ext.as_str())),
                    )
                    .show(ui, cx)
                    .clicked();
            }
        });
    });
    let grid = Rect::from_min_max(
        panel.min + Vec2::new(0.0, 42.0),
        panel.max - Vec2::new(0.0, 47.0),
    );
    if choices.is_empty() {
        ui.painter().text(
            grid.center(),
            Align2::CENTER_CENTER,
            "当前范围没有可列出的扩展名",
            font(13.0),
            cx.pal.text_muted,
        );
    } else {
        overlay_ui(ui, grid, Layout::top_down(Align::Min), |ui| {
            ui.shrink_clip_rect(grid);
            ui.spacing_mut().item_spacing = Vec2::splat(8.0);
            let columns = 4;
            let rows = choices.len().div_ceil(columns);
            let height = ((grid.height() + 8.0) / rows as f32 - 8.0)
                .clamp(32.0, 44.0)
                .floor();
            egui::ScrollArea::vertical()
                .id_salt(("filter-types", group))
                .auto_shrink([false, false])
                .show_rows(ui, height, rows, |ui, visible| {
                    let size = Vec2::new((ui.available_width() - 24.0) / 4.0, height);
                    for index in visible {
                        let start = index * columns;
                        row(ui, 8.0, |ui| {
                            for (ext, count) in
                                &choices[start..(start + columns).min(choices.len())]
                            {
                                if format_tile(
                                    ui,
                                    cx,
                                    ext,
                                    checked.contains(ext.as_str()),
                                    size,
                                    Some(*count),
                                ) {
                                    toggle = Some(ext.as_str());
                                }
                            }
                        });
                    }
                });
        });
    }
    let changed = clear || select_group || toggle.is_some();
    if clear {
        draft.ext.clear();
    } else if select_group {
        selected.extend(choices.into_iter().map(|(ext, _)| ext.clone()));
        draft.ext = split_extensions(&selected.join(" ")).join(" ");
    } else if let Some(ext) = toggle {
        if checked.contains(ext) {
            selected.retain(|item| item != ext);
        } else {
            selected.push(ext.to_owned());
        }
        draft.ext = selected.join(" ");
    }
    let edit = Rect::from_min_max(panel.left_bottom() - Vec2::new(0.0, 36.0), panel.max);
    let typed = overlay_ui(ui, edit, Layout::left_to_right(Align::Center), |ui| {
        input(
            ui,
            cx,
            "flt-ext",
            &mut draft.ext,
            "可直接输入扩展名，用空格或逗号分隔",
            Some(Icon::Tag),
            0.0,
            36.0,
        )
        .changed()
    });
    changed || typed
}

fn constraints(ui: &mut Ui, cx: &Cx, rect: Rect, draft: &mut FilterDraft) -> bool {
    let pal = cx.pal;
    let at = |offset: f32, height| {
        Rect::from_min_size(
            rect.left_bottom() - Vec2::new(0.0, offset),
            Vec2::new(rect.width(), height),
        )
    };
    let labels = at(279.0, 26.0);
    let half = (rect.width() - 16.0) * 0.5;
    let size_width = (half - 12.0) * 0.5;
    let painter = ui.painter();
    painter.text(
        labels.left_center(),
        Align2::LEFT_CENTER,
        "原目录",
        font_semi(13.5),
        pal.text,
    );
    painter.text(
        labels.left_center() + Vec2::new(53.0, 0.0),
        Align2::LEFT_CENTER,
        "含子目录",
        font(12.0),
        pal.text_muted,
    );
    painter.text(
        labels.left_center() + Vec2::new(half + 16.0, 0.0),
        Align2::LEFT_CENTER,
        "文件大小",
        font_semi(13.5),
        pal.text,
    );
    painter.text(
        labels.right_center(),
        Align2::RIGHT_CENTER,
        "默认 MiB，也可输入 B、KiB、GiB、TiB",
        font(11.8),
        pal.text_muted,
    );
    let mut changed = overlay_ui(
        ui,
        at(247.0, 38.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            let folder = input(
                ui,
                cx,
                "flt-folder",
                &mut draft.folder,
                "例如 PROJECT/报告",
                Some(Icon::Folder),
                half,
                38.0,
            );
            ui.spacing_mut().item_spacing.x = 12.0;
            let min = input(
                ui,
                cx,
                "flt-min",
                &mut draft.min,
                "最小值",
                None,
                size_width,
                38.0,
            );
            let max = input(
                ui,
                cx,
                "flt-max",
                &mut draft.max,
                "最大值",
                None,
                size_width,
                38.0,
            );
            folder.changed() || min.changed() || max.changed()
        },
    );
    for (offset, title, index, labels) in [
        (
            194.0,
            "恢复等级",
            &mut draft.grade,
            ["全部等级", "A", "B", "C", "D"].as_slice(),
        ),
        (
            144.0,
            "结构检查",
            &mut draft.assessment,
            CHECK_LABELS.as_slice(),
        ),
    ] {
        let row = at(offset, 38.0);
        ui.painter().text(
            row.left_center(),
            Align2::LEFT_CENTER,
            title,
            font_semi(13.5),
            pal.text,
        );
        let choices = Rect::from_min_max(row.min + Vec2::new(92.0, 0.0), row.max);
        changed |= overlay_ui(ui, choices, Layout::left_to_right(Align::Center), |ui| {
            segmented(ui, cx, ("filter", title), index, labels, 0.0, 38.0)
        });
    }
    changed
}

fn feedback(ui: &mut Ui, cx: &Cx, rect: Rect, draft: &FilterDraft, checked: usize) {
    let line = Rect::from_min_size(
        rect.left_bottom() - Vec2::new(0.0, 91.0),
        Vec2::new(rect.width(), 40.0),
    );
    let pal = cx.pal;
    let painter = ui.painter();
    let (total, matched) = draft.preview;
    let (icon, tint, bg, label) = if let Some(error) = &draft.error {
        (
            Icon::AlertCircle,
            pal.danger,
            pal.danger_soft,
            error.clone(),
        )
    } else if draft.pending.is_some() {
        (
            Icon::Search,
            pal.text_muted,
            pal.bg_soft,
            "正在统计匹配文件…".into(),
        )
    } else if matched == 0 {
        (
            Icon::Info,
            pal.warning,
            pal.bg_soft,
            "没有匹配项，请调整筛选条件或搜索范围。".into(),
        )
    } else {
        (
            Icon::Search,
            pal.primary,
            pal.bg_soft,
            format!("匹配 {matched} / {total} 项"),
        )
    };
    painter.rect_filled(line, 9, bg);
    cx.assets.paint(
        painter,
        icon,
        line.left_center() + Vec2::new(20.0, 0.0),
        16.0,
        tint,
    );
    painter.text(
        line.left_center() + Vec2::new(37.0, 0.0),
        Align2::LEFT_CENTER,
        label,
        font_medium(12.8),
        tint,
    );
    if checked > 0 && draft.error.is_none() {
        painter.text(
            line.right_center() - Vec2::new(14.0, 0.0),
            Align2::RIGHT_CENTER,
            format!("保留已勾选的 {checked} 项"),
            font(12.0),
            pal.text_muted,
        );
    }
}

impl App {
    pub(super) fn filters_modal(&mut self, ui: &mut Ui, cx: &Cx, draft: &mut FilterDraft) {
        let height = (ui.ctx().screen_rect().height() - 118.0).clamp(560.0, 608.0);
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
        let subtitle = format!("当前范围  {} 项", draft.preview.0);
        if editor_header(ui, cx, rect, Icon::Filter, "结果筛选", &subtitle) {
            self.close_modal();
            return;
        }
        let panel = Rect::from_min_max(
            rect.min + Vec2::new(0.0, 58.0),
            rect.max - Vec2::new(0.0, 290.0),
        );
        let mut changed = extensions(ui, cx, panel, draft);
        changed |= constraints(ui, cx, rect, draft);
        draft.refresh_preview(self, ui.ctx(), changed);
        feedback(ui, cx, rect, draft, self.list.checked);
        match editor_footer(ui, cx, rect, "重置筛选", draft.error.is_none()) {
            Some(EditorAction::Reset) => self.list.filter = Filter::default(),
            Some(EditorAction::Apply) => match draft.parse() {
                Ok(filter) => self.list.filter = filter,
                Err(error) => {
                    draft.error = Some(error);
                    return;
                }
            },
            Some(EditorAction::Cancel) => {
                self.close_modal();
                return;
            }
            None => return,
        }
        self.list.page = 0;
        self.list.dirty = true;
        self.close_modal();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_inputs_keep_mib_defaults_and_round_trip_exact_limits() {
        assert_eq!(size_value("", "最小值").unwrap(), None);
        assert_eq!(size_value("2", "最小值").unwrap(), Some(2 * core::MIB));
        assert_eq!(size_value(" 8 kIb ", "最小值").unwrap(), Some(8192));
        for n in [1, 1024, 1025, 4 * core::MIB, u64::MAX] {
            assert_eq!(size_value(&size_text(n), "最大值").unwrap(), Some(n));
        }
        for invalid in ["-1", "12 MB", "2.5", "18446744073709551615 GiB"] {
            assert!(size_value(invalid, "最大值").is_err());
        }
    }
}
