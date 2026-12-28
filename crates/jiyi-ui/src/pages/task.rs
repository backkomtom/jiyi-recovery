//! 任务进度、速率估算与暂停状态。

use super::*;
use jiyi_app::ScanStage;
use jiyi_core::VideoPhase;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
struct ProgressTrack {
    job: Instant,
    position: u64,
    total: u64,
    tween: Tween,
    speed_started: f64,
    speed_ready: bool,
    video_phase: Option<VideoPhase>,
}

impl ProgressTrack {
    fn new(job: Instant, position: u64, total: u64, time: f64) -> Self {
        Self {
            job,
            position,
            total,
            tween: Tween::new(Self::fraction(position, total), time),
            speed_started: 0.0,
            speed_ready: false,
            video_phase: None,
        }
    }

    fn fraction(position: u64, total: u64) -> f32 {
        if total == 0 {
            0.0
        } else {
            (position.min(total) as f64 / total as f64) as f32
        }
    }

    fn update(&mut self, position: u64, total: u64, time: f64, moving: bool) -> Option<f32> {
        let target = Self::fraction(position, total);
        if !moving || total != self.total || position < self.position || position >= total {
            self.tween = Tween::new(target, time);
        } else {
            self.tween.set(target, time, 0.32);
        }
        self.position = position;
        self.total = total;
        (total > 0).then(|| self.tween.value(time))
    }
}

/// 未知总量只表示任务仍在处理。活动段始终完整可见，在轨道两端平滑折返。
fn activity_segment(track: Rect, time: f64) -> Rect {
    let t = activity_phase(time);
    let width = track.width() * 0.24;
    let left = track.left() + t * (track.width() - width);
    Rect::from_min_size(
        Pos2::new(left, track.top()),
        Vec2::new(width, track.height()),
    )
}

fn activity_bar(painter: &egui::Painter, track: Rect, pal: &Palette, time: f64, moving: bool) {
    painter.rect_filled(track, 5, pal.bg_soft2);
    if moving && enabled(painter.ctx()) {
        let segment = activity_segment(track, time);
        progress_bar(painter, segment, 1.0, pal, time, false);
    } else {
        for dx in [-9.0, 0.0, 9.0] {
            painter.circle_filled(track.center() + Vec2::new(dx, 0.0), 2.0, pal.text_muted);
        }
    }
}

pub fn task_page(app: &mut App, ui: &mut Ui, cx: &Cx, live_snap: Option<core::live::ScanSnapshot>) {
    let Some(mut job) = app.job.take() else {
        return;
    };
    let pal = cx.pal;
    let time = cx.time;
    let area = ui.max_rect();
    let visual = job.visual;
    let stage = live_snap
        .as_ref()
        .map_or_else(core::scan_stage, |s| s.stage);
    let names = matches!(stage, ScanStage::Names(_));
    let scan = visual == JobVisual::Scan && !names;
    let card_w = 780.0_f32.min(area.width() - 40.0);
    let (card_h, offset) = if scan { (436.0, 18.0) } else { (294.0, 6.0) };
    let rect = Rect::from_center_size(
        Pos2::new(area.center().x, area.center().y - offset),
        Vec2::new(card_w, card_h),
    );
    let stopped = live_snap.as_ref().map_or_else(core::stopped, |s| {
        !matches!(
            s.status,
            core::live::Status::Running | core::live::Status::Paused
        )
    });
    let paused = live_snap
        .as_ref()
        .map_or_else(core::is_paused, |s| s.status == core::live::Status::Paused);
    let low = live_snap
        .as_ref()
        .map_or_else(core::low_memory, |s| s.memory_wait);
    // 主扫描停止后，工作线程可能已接着核对原名。此时允许再次暂停或结束核对。
    if names && job.live.is_some() && !stopped {
        job.stopping = false;
    }
    let running = !low && !paused && !stopped && !job.stopping;
    let moving = enabled(ui.ctx()) && running;
    let breath = scan && moving;
    let phase = if breath {
        ((time * 1.35).sin() as f32 * 0.5 + 0.5).clamp(0.0, 1.0)
    } else {
        0.0
    };
    // 在扫描任务运行时，按资源策略启用外框呼吸光。
    {
        let painter = ui.painter().clone();
        let tint = theme::breath_tint(pal);
        painter.add(theme::shadow(16, 52, pal.shadow).as_shape(rect, CornerRadius::same(24)));
        if breath {
            painter.rect_filled(
                rect.expand(3.0 + 4.0 * phase),
                CornerRadius::same(28),
                theme::tint_alpha(tint, 0.016 + 0.040 * phase),
            );
        }
        painter.rect_filled(rect, CornerRadius::same(24), pal.card);
        let border = if breath {
            gradient_mix(pal.border, tint, 0.12 + 0.32 * phase)
        } else {
            pal.border
        };
        painter.rect_stroke(
            rect,
            CornerRadius::same(24),
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
    }
    let inner = rect.shrink2(Vec2::new(30.0, 26.0));
    let (position, count, bound) = live_snap
        .as_ref()
        .map_or_else(core::progress, |s| (s.position, s.count as u64, s.total));
    let start = live_snap.as_ref().map_or(0, |s| s.scope_start);
    let (pos, total) = stage.processed_range(position, bound, start);
    let now_i = Instant::now();
    let mut just_resumed = false;
    if !running {
        if job.paused_at.is_none() {
            job.paused_at = Some(now_i);
        }
    } else if let Some(at) = job.paused_at.take() {
        job.paused_total += now_i.saturating_duration_since(at);
        just_resumed = true;
    }
    let paused_extra = job
        .paused_at
        .map(|at| now_i.saturating_duration_since(at))
        .unwrap_or_default();
    let elapsed = now_i
        .saturating_duration_since(job.started)
        .saturating_sub(job.paused_total + paused_extra)
        .as_secs_f64();
    let (progress, rate_ready, average) = ui.ctx().data_mut(|data| {
        let id = Id::new("task-progress");
        let has_samples = !app.speed_hist.is_empty();
        let fresh = || ProgressTrack {
            speed_ready: has_samples,
            ..ProgressTrack::new(job.started, pos, total, time)
        };
        let track = data.get_temp_mut_or_insert_with(id, fresh);
        if track.job != job.started {
            *track = fresh();
        }
        let phase = match stage {
            ScanStage::Video(video) => Some(video.phase),
            _ => None,
        };
        let changed = total != track.total || pos < track.position || phase != track.video_phase;
        if phase != track.video_phase {
            track.video_phase = phase;
            track.tween = Tween::new(ProgressTrack::fraction(pos, total), time);
        }
        let progress = track.update(pos, total, time, moving);
        if !scan {
            return (progress, false, None);
        }
        // 更换统计范围或回退到新卷时，旧速率和插值起点均已失效。
        if changed {
            app.speed_hist.clear();
            app.speed_initial = pos;
            track.speed_started = elapsed;
        }
        let first_sample = app.speed_initial == 0 && pos > 0;
        if first_sample {
            app.speed_initial = pos;
            track.speed_started = elapsed;
        }
        if changed || first_sample || just_resumed || !running {
            app.speed_at = now_i;
            app.speed_last_pos = pos;
            track.speed_ready = false;
        }
        let interval = now_i.saturating_duration_since(app.speed_at);
        // Large video units can take several frames to finish on a slow disk.
        // Keep the full sampling interval for the next update.
        let awaiting_unit =
            phase.is_some() && pos == app.speed_last_pos && interval < Duration::from_secs(2);
        if running && total > 0 && !awaiting_unit && interval >= Duration::from_millis(250) {
            let delta = pos.saturating_sub(app.speed_last_pos);
            app.speed_now = delta as f32 / interval.as_secs_f32();
            app.speed_at = now_i;
            app.speed_last_pos = pos;
            app.speed_hist.push_back(app.speed_now);
            while app.speed_hist.len() > 56 {
                app.speed_hist.pop_front();
            }
            track.speed_ready = true;
        }
        let active_time = elapsed - track.speed_started;
        let average = if active_time > 1.0 && pos > app.speed_initial && total > 0 {
            Some(((pos - app.speed_initial) as f64 / active_time) as u64)
        } else {
            None
        };
        (progress, track.speed_ready, average)
    });

    let pause_allowed = job.pause;
    let cancel_allowed = job.cancel;
    let cancel_label = if names {
        "直接查看结果"
    } else {
        job.cancel_label.as_str()
    };
    let stopping = job.stopping;
    let lookup_allowed = job.lookup_allowed && matches!(stage, ScanStage::Main);
    let live_handle = job.live.clone();
    let mut stop_requested = false;
    let mut pause_clicked = false;
    let mut open_live = false;

    {
        let ui = &mut ui.new_child(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::top_down(Align::Min)),
        );
        ui.spacing_mut().item_spacing.y = 0.0;
        let state = if stopping {
            Some(("正在停止…", ChipKind::Warning))
        } else if low {
            Some(("内存不足，自动等待", ChipKind::Warning))
        } else if paused {
            Some(("已暂停", ChipKind::Warning))
        } else if names && running {
            Some(("核对中", ChipKind::Accent))
        } else if scan && running {
            Some(("扫描中", ChipKind::Accent))
        } else if running && progress.is_none() {
            Some(("处理中", ChipKind::Accent))
        } else {
            None
        };
        task_header(ui, cx, &job, stage, progress, state);
        ui.add_space(20.0);
        let (bar_rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 10.0), Sense::hover());
        if let Some(fraction) = progress.filter(|&value| value > 0.0) {
            progress_bar(ui.painter(), bar_rect, fraction, pal, elapsed, moving);
        } else {
            activity_bar(ui.painter(), bar_rect, pal, elapsed, moving);
        }
        if moving {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
        ui.add_space(24.0);
        let (captions, values): ([&str; 4], [String; 4]) = match (stage, visual) {
            (ScanStage::Video(_), _) => (
                ["主扫描进度", "本阶段已处理", "本阶段总量", "已用时间"],
                [
                    format!("{:.1}%", ProgressTrack::fraction(position, bound) * 100.0),
                    human(pos),
                    human(total),
                    hms(elapsed),
                ],
            ),
            (ScanStage::Names(names) | ScanStage::Directories(names), _) => (
                ["当前卷", "卷内位置", "已核对记录", "已用时间"],
                [
                    format!("{} / {}", names.volume, names.volumes),
                    names.position.map(human).unwrap_or_else(|| "—".into()),
                    format!("{} 项", names.records),
                    hms(elapsed),
                ],
            ),
            (ScanStage::Review(review), _) => (
                ["已补扫区域", "已处理范围", "记录数量", "已用时间"],
                [
                    format!("{} / {}", review.completed, review.regions),
                    human(pos),
                    format!("{count} 项"),
                    hms(elapsed),
                ],
            ),
            (_, JobVisual::Verify) => (
                ["已核对", "清单项目", "异常", "已用时间"],
                [
                    format!("{pos} 项"),
                    if total > 0 {
                        format!("{total} 项")
                    } else {
                        "—".into()
                    },
                    format!("{count} 项"),
                    hms(elapsed),
                ],
            ),
            (_, JobVisual::Scan) => (
                [
                    if start == 0 {
                        "当前位置"
                    } else {
                        "范围内已处理"
                    },
                    "处理范围",
                    "记录数量",
                    "已用时间",
                ],
                [
                    human(pos),
                    if total > 0 {
                        human(total)
                    } else {
                        "—".into()
                    },
                    format!("{count} 项"),
                    hms(elapsed),
                ],
            ),
            (_, JobVisual::Image) => (
                ["当前位置", "镜像容量", "已用时间", "平均速率"],
                [
                    human(pos),
                    if total > 0 {
                        human(total)
                    } else {
                        "—".into()
                    },
                    hms(elapsed),
                    if elapsed > 0.4 && pos > 0 {
                        format!("{}/秒", human((pos as f64 / elapsed) as u64))
                    } else {
                        "—".into()
                    },
                ],
            ),
            _ => (
                ["已处理", "已用时间", "运行状态", "当前模式"],
                [
                    if count > 0 {
                        format!("{count} 项")
                    } else {
                        "—".into()
                    },
                    hms(elapsed),
                    if stopping || stopped {
                        "停止中".into()
                    } else if low {
                        "等待内存".into()
                    } else if paused {
                        "已暂停".into()
                    } else {
                        "进行中".into()
                    },
                    if app.live {
                        "内存模式".into()
                    } else {
                        "常规模式".into()
                    },
                ],
            ),
        };
        let (metrics, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 56.0), Sense::hover());
        let column = metrics.width() / 4.0;
        for i in 0..4 {
            let start = metrics.left() + column * i as f32;
            if i > 0 {
                ui.painter().vline(
                    start,
                    metrics.top() + 4.0..=metrics.bottom() - 4.0,
                    Stroke::new(1.0_f32, pal.border),
                );
            }
            let x = if i == 0 { start } else { start + 22.0 };
            ui.painter().text(
                Pos2::new(x, metrics.top() + 10.0),
                Align2::LEFT_CENTER,
                captions[i],
                font(13.0),
                pal.text_muted,
            );
            let value_rect = Rect::from_min_max(
                Pos2::new(x, metrics.top() + 23.0),
                Pos2::new(start + column - 8.0, metrics.bottom()),
            );
            let color = if visual == JobVisual::Verify && i == 2 && count > 0 {
                pal.warning
            } else {
                pal.text
            };
            paint_text_clipped(
                ui.painter(),
                ui,
                value_rect,
                &values[i],
                font_semi(20.0),
                color,
                Align2::LEFT_CENTER,
            );
        }
        if scan {
            ui.add_space(20.0);
            let height = if lookup_allowed { 94.0 } else { 124.0 };
            let (panel, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
            speed_panel(ui, cx, app, panel, rate_ready, average);
        }
        if lookup_allowed {
            ui.add_space(14.0);
            checkbox(
                ui,
                cx,
                &mut app.lookup_checked,
                false,
                Some("停止后核对原名与目录"),
                !stopping,
            );
        }
        // 采样数和运行状态变化时，暂停、继续与停止按钮始终留在卡片底部。
        let footer = Rect::from_min_max(inner.left_bottom() - Vec2::new(0.0, 40.0), inner.max);
        ui.painter().hline(
            footer.x_range(),
            footer.top() - 12.0,
            Stroke::new(1.0_f32, pal.border),
        );
        overlay_ui(ui, footer, Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if cancel_allowed {
                let label = if stopping {
                    "正在停止…"
                } else {
                    cancel_label
                };
                let b = Btn::primary(label)
                    .icon(if stopping { Icon::Refresh } else { Icon::Stop })
                    .height(38.0)
                    .size(13.5)
                    .enabled(!stopping)
                    .show(ui, cx);
                if b.clicked() {
                    stop_requested = true;
                }
            }
            if pause_allowed {
                let b = Btn::secondary(if paused { "继续" } else { "暂停" })
                    .icon(if paused { Icon::Play } else { Icon::Pause })
                    .height(38.0)
                    .size(13.5)
                    .enabled(!stopping)
                    .show(ui, cx);
                if b.clicked() {
                    pause_clicked = true;
                }
            }
            if live_handle.is_some() && visual == JobVisual::Scan {
                let label = format!("实时结果 · {} 项", count);
                if Btn::secondary(&label)
                    .icon(Icon::Eye)
                    .height(38.0)
                    .size(12.8)
                    .enabled(!stopping)
                    .show(ui, cx)
                    .clicked()
                {
                    open_live = true;
                }
            }
            let free = app.mem_free.map(human).unwrap_or_else(|| "未知".into());
            let space = ui.available_rect_before_wrap();
            cx.assets.paint(
                ui.painter(),
                Icon::Chip,
                space.left_center() + Vec2::new(8.0, 0.0),
                16.0,
                pal.text_muted,
            );
            paint_text_clipped(
                ui.painter(),
                ui,
                Rect::from_min_max(space.min + Vec2::new(24.0, 0.0), space.max),
                &format!("可用内存  {free}"),
                font(12.5),
                pal.text_muted,
                Align2::LEFT_CENTER,
            );
        });
    }
    if stop_requested {
        if names && job.live.is_some() {
            // 用户已明确跳过核对，结束扫描后不再自动发起下一轮。
            app.lookup_checked = false;
        }
        if let Some(h) = &job.live {
            h.stop_with_lookup(lookup_allowed && app.lookup_checked);
        } else {
            core::set_paused(false);
            core::request_stop();
        }
        job.stopping = true;
    }
    if pause_clicked {
        if let Some(h) = &job.live {
            if paused {
                h.resume();
            } else {
                h.pause();
            }
        } else {
            core::set_paused(!core::is_paused());
        }
    }
    app.job = Some(job);
    if open_live {
        if let Some(h) = live_handle {
            actions::open_live_results(app, h);
        }
    }
}

fn task_header(
    ui: &mut Ui,
    cx: &Cx,
    job: &ActiveJob,
    stage: ScanStage,
    progress: Option<f32>,
    state: Option<(&str, ChipKind)>,
) {
    let pal = cx.pal;
    let (header, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 60.0), Sense::hover());
    let painter = ui.painter().clone();
    let center = header.left_center() + Vec2::new(30.0, 0.0);
    let icon = match job.visual {
        JobVisual::Scan => Icon::Layers,
        JobVisual::Verify => Icon::Shield,
        JobVisual::Export => Icon::Download,
        JobVisual::Image => Icon::Image,
        JobVisual::Generic => Icon::Refresh,
    };
    painter.circle_filled(center, 23.0, pal.primary_soft);
    ring_progress(
        &painter,
        center,
        28.0,
        3.5,
        progress.unwrap_or_default(),
        pal,
    );
    cx.assets.paint(&painter, icon, center, 26.0, pal.primary);

    let mut title_right = header.right();
    if let Some(progress) = progress {
        let unit = painter.text(
            header.right_center() + Vec2::new(0.0, 7.0),
            Align2::RIGHT_CENTER,
            "%",
            font_semi(24.0),
            pal.primary,
        );
        painter.text(
            Pos2::new(unit.left() - 3.0, header.center().y - 1.0),
            Align2::RIGHT_CENTER,
            format!("{:.1}", progress * 100.0),
            font_semi(44.0),
            pal.primary,
        );
        // 预留 100.0% 所需的宽度，避免来源路径随百分比位数来回跳动。
        title_right -= 170.0;
    }
    let left = header.left() + 76.0;
    let title = Rect::from_min_max(
        Pos2::new(left, header.top()),
        Pos2::new(title_right, header.top() + 34.0),
    );
    overlay_ui(ui, title, Layout::left_to_right(Align::Center), |ui| {
        let reserve = if state.is_some() { 132.0 } else { 0.0 };
        let label = if let ScanStage::Video(video) = stage {
            match video.phase {
                VideoPhase::Index => "碎片重组 · 查找索引和记录",
                VideoPhase::Locate => "视频重组 · 全盘定位片段",
                VideoPhase::Compare => "视频重组 · 比对片段与断点",
                VideoPhase::Validate => "视频重组 · 核对候选内容",
            }
        } else if matches!(stage, ScanStage::Directories(_)) {
            "深度扫描 · 先查找目录记录"
        } else if matches!(stage, ScanStage::Names(_)) && job.visual == JobVisual::Scan {
            "补找原名与目录"
        } else {
            &job.title
        };
        let name = elide(ui, label, font_semi(21.0), title.width() - reserve);
        text(ui, name, 21.0, Weight::Semi, pal.text);
        if let Some((label, kind)) = state {
            chip(ui, pal, label, kind);
        }
    });
    paint_path_clipped(
        &painter,
        ui,
        Rect::from_min_max(title.left_bottom(), Pos2::new(title_right, header.bottom())),
        &job.detail.replace('\n', "   ·   "),
        font(13.5),
        pal.text_muted,
        Align2::LEFT_CENTER,
    );
    if !job.detail.is_empty() {
        response.on_hover_text(&job.detail);
    }
}

fn hms(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn speed_panel(ui: &Ui, cx: &Cx, app: &App, rect: Rect, running: bool, average: Option<u64>) {
    let pal = cx.pal;
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(14), pal.bg_soft);
    let left = rect.left() + 18.0;
    let center = rect.center().y;
    let current = (running && !app.speed_hist.is_empty()).then_some(app.speed_now as u64);
    let rate = |speed: Option<u64>| match speed {
        Some(bytes) => format!("{}/秒", human(bytes)),
        None => "—".into(),
    };
    painter.text(
        Pos2::new(left, center - 26.0),
        Align2::LEFT_CENTER,
        "当前速率",
        font(12.5),
        pal.text_muted,
    );
    let chart = Rect::from_min_max(
        rect.min + Vec2::new(212.0, 15.0),
        rect.max - Vec2::new(20.0, 15.0),
    );
    let readout = Rect::from_min_max(
        Pos2::new(left, center - 15.0),
        Pos2::new(chart.left() - 10.0, center + 15.0),
    );
    paint_text_clipped(
        painter,
        ui,
        readout,
        &rate(current),
        font_semi(21.0),
        pal.accent,
        Align2::LEFT_CENTER,
    );
    paint_text_clipped(
        painter,
        ui,
        readout.translate(Vec2::new(0.0, 26.0)),
        &format!("平均速率  {}", rate(average)),
        font(12.5),
        pal.text_muted,
        Align2::LEFT_CENTER,
    );
    paint_sparkline(painter, chart, &app.speed_hist, pal);
}

fn paint_sparkline(
    painter: &egui::Painter,
    rect: Rect,
    hist: &std::collections::VecDeque<f32>,
    pal: &Palette,
) {
    let grid = Stroke::new(1.0_f32, pal.border.gamma_multiply(0.54));
    for row in 0..=3 {
        painter.hline(
            rect.x_range(),
            rect.top() + rect.height() * row as f32 / 3.0,
            grid,
        );
    }
    for col in 0..=8 {
        painter.vline(
            rect.left() + rect.width() * col as f32 / 8.0,
            rect.y_range(),
            grid,
        );
    }
    if hist.len() < 2 {
        return;
    }

    // 每个顶点对应一次实际采样。以零速率为基线，填充透明度随相对速率变化。
    let peak = hist.iter().copied().fold(1.0_f32, f32::max);
    let step = rect.width() / (hist.len() - 1) as f32;
    let mut points = Vec::with_capacity(hist.len());
    let mut mesh = egui::Mesh::default();
    mesh.vertices.reserve(hist.len() * 2);
    mesh.indices.reserve((hist.len() - 1) * 6);
    for (i, &speed) in hist.iter().enumerate() {
        let x = rect.left() + step * i as f32;
        let ratio = (speed / peak).clamp(0.0, 1.0);
        let point = Pos2::new(x, rect.bottom() - ratio * rect.height());
        points.push(point);
        mesh.colored_vertex(point, theme::tint_alpha(pal.accent, 0.32 * ratio));
        mesh.colored_vertex(
            Pos2::new(x, rect.bottom()),
            theme::tint_alpha(pal.primary, 0.03),
        );
        if i > 0 {
            let a = ((i - 1) * 2) as u32;
            mesh.indices
                .extend_from_slice(&[a, a + 2, a + 1, a + 1, a + 2, a + 3]);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
    let last = points[points.len() - 1];
    painter.add(egui::Shape::line(points, Stroke::new(1.9_f32, pal.accent)));
    painter.circle_filled(last, 6.5, theme::tint_alpha(pal.accent, 0.16));
    painter.circle_filled(last, 4.0, pal.bg_soft);
    painter.circle_filled(last, 2.8, pal.accent);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_remains_visible_and_reverses_at_the_edges() {
        let track = Rect::from_min_size(Pos2::new(16.0, 10.0), Vec2::new(720.0, 10.0));
        let leg = std::f64::consts::PI / 2.2;
        let start = activity_segment(track, 0.0);
        let end = activity_segment(track, leg);
        assert!((start.left() - track.left()).abs() < 0.001);
        assert!((end.right() - track.right()).abs() < 0.001);
        assert_eq!(start, activity_segment(track, 2.0 * leg));
        for i in 0..=60 {
            let rect = activity_segment(track, leg * i as f64 / 30.0);
            assert!((rect.width() - start.width()).abs() < 0.001);
            assert!(track.expand(0.001).contains_rect(rect));
        }
    }

    #[test]
    fn static_activity_ignores_time_and_matches_paused_indicator() {
        let ctx = egui::Context::default();
        let track = Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 10.0));
        let paint = |time, moving| {
            ctx.run(egui::RawInput::default(), |ctx| {
                activity_bar(
                    &ctx.layer_painter(egui::LayerId::background()),
                    track,
                    &Palette::dark(),
                    time,
                    moving,
                );
            })
            .shapes
        };
        assert_ne!(paint(0.0, true), paint(0.8, true));
        let paused = paint(0.0, false);
        ctx.style_mut(|s| s.animation_time = 0.0);
        assert_eq!(paused, paint(0.2, true));
        assert_eq!(paused, paint(1.2, true));
    }

    #[test]
    fn known_progress_moves_even_before_the_first_percent() {
        let ctx = egui::Context::default();
        let track = Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 10.0));
        let paint = |fraction, time, moving| {
            ctx.run(egui::RawInput::default(), |ctx| {
                progress_bar(
                    &ctx.layer_painter(egui::LayerId::background()),
                    track,
                    fraction,
                    &Palette::dark(),
                    time,
                    moving,
                );
            })
            .shapes
        };
        for fraction in [0.001, 0.025, 0.65] {
            assert_ne!(paint(fraction, 0.0, true), paint(fraction, 0.8, true));
            assert_eq!(paint(fraction, 0.0, false), paint(fraction, 0.8, false));
        }
        ctx.style_mut(|s| s.animation_time = 0.0);
        assert_eq!(paint(0.001, 0.0, true), paint(0.001, 0.8, true));
    }

    #[test]
    fn stage_changes_dont_inherit_completion_or_old_tween_targets() {
        let mut track = ProgressTrack::new(Instant::now(), 20, 100, 0.0);
        assert_eq!(track.update(80, 100, 0.0, true), Some(0.2));
        assert_eq!(track.update(80, 100, 0.1, false), Some(0.8));
        assert_eq!(track.update(80, 100, 1.0, true), Some(0.8));
        assert_eq!(track.update(10, 100, 1.1, true), Some(0.1));
        assert_eq!(track.update(10, 20, 1.2, true), Some(0.5));
        assert_eq!(track.update(20, 20, 1.3, true), Some(1.0));
        let lookup = ScanStage::Names(core::NameProgress::default());
        let (position, total) = lookup.processed_range(20, 20, 0);
        assert_eq!(track.update(position, total, 1.4, true), None);
        assert_eq!(track.update(25, 100, 1.5, true), Some(0.25));
        assert_eq!(ScanStage::Main.processed_range(350, 500, 200), (150, 300));
        let nested = ScanStage::Video(jiyi_core::VideoProgress {
            phase: VideoPhase::Locate,
            processed: 30,
            total: 100,
        });
        assert_eq!(nested.processed_range(450, 500, 0), (30, 100));
    }
}
