//! 来源选择、设备表和扫描配置。每帧先推导来源能力，两个面板共用同一份状态。

use super::*;
use jiyi_app::scenarios::{self, Scenario, ALL as SCENARIOS};
use jiyi_app::{field, number};

pub fn mount_count(v: &serde_json::Value) -> usize {
    usize::from(field(v, "mountpoint").starts_with('/'))
        + v["children"]
            .as_array()
            .into_iter()
            .flatten()
            .map(mount_count)
            .sum::<usize>()
}

// 交换区、上层设备占用和状态未知都是设备状态，不能计作路径或显示为未挂载。
fn usage_note(v: &serde_json::Value) -> Option<&str> {
    let point = field(v, "mountpoint");
    if !point.is_empty() && !point.starts_with('/') {
        return Some(point);
    }
    v["children"].as_array()?.iter().find_map(usage_note)
}

fn mount_label(v: &serde_json::Value) -> String {
    let point = field(v, "mountpoint");
    if !point.is_empty() {
        return point.to_owned();
    }
    match mount_count(v) {
        0 => usage_note(v).unwrap_or("未挂载").to_owned(),
        n => format!("{n} 个挂载点"),
    }
}

pub fn system_disk(v: &serde_json::Value) -> bool {
    matches!(field(v, "mountpoint"), "/" | "[SWAP]")
        || v["children"]
            .as_array()
            .into_iter()
            .flatten()
            .any(system_disk)
}

pub fn quick_device(v: &serde_json::Value) -> bool {
    matches!(
        field(v, "fstype").to_ascii_lowercase().as_str(),
        "ext2"
            | "ext3"
            | "ext4"
            | "btrfs"
            | "xfs"
            | "f2fs"
            | "ntfs"
            | "ntfs3"
            | "vfat"
            | "msdos"
            | "fat12"
            | "fat16"
            | "fat32"
            | "exfat"
            | "hfsplus"
            | "apfs"
    ) || v["children"]
        .as_array()
        .into_iter()
        .flatten()
        .any(quick_device)
}

struct HomeInfo {
    allowed: [bool; 3],
    note: String,
    cta: String,
    path: String,
    detail: String,
    hint: String,
    resumable: bool,
    options_visible: bool,
    targeted: bool,
    has_found: bool,
}

fn home_info(app: &mut App) -> HomeInfo {
    let sel = app.device_sel.and_then(|i| app.devices.get(i));
    let (fs, quick, free) = scenario_caps(app);
    let allowed = [quick, free, app.session.is_some() || sel.is_some()];
    let scenario = app.scenario.and_then(|i| SCENARIOS.get(i).copied());
    // 后台任务暂时拿走会话时，首页仍会绘制几帧，保留用户选定的模式。
    if !app.busy() {
        if let Some(s) = scenario {
            app.mode = match scenarios::preset(s, &fs, quick, free).mode {
                "quick" => 0,
                "free" => 1,
                _ => 2,
            };
        } else if !allowed.get(app.mode).copied().unwrap_or(false) {
            app.mode = if quick || !allowed[2] { 0 } else { 2 };
        }
    }
    let mut path = "选择恢复来源".to_string();
    let mut detail = "从下方选择磁盘或分区，也可以打开已有镜像。".to_string();
    let mut hint = "只读访问来源。为避免覆盖原数据，请将恢复文件保存到另一块磁盘。".to_string();
    if let Some(v) = sel {
        let mounted = if system_disk(v) {
            "包含系统根目录或交换区，建议改用 Live 介质启动后再制作镜像。"
        } else if mount_count(v) > 0 {
            "来源正在使用，请停止写入后优先制作镜像。"
        } else if usage_note(v).is_some() {
            "请先检查设备占用情况，确认已停止写入后再制作镜像。"
        } else {
            "请确认同一磁盘上的其他分区也已停止写入。"
        };
        let sector = number(v, "log-sec").max(field(v, "log-sec").parse().unwrap_or(0));
        hint = if sector > 0 {
            format!("逻辑扇区 {sector} 字节    {mounted}")
        } else {
            mounted.into()
        };
        path = field(v, "path").to_owned();
        let capacity = human(number(v, "size"));
        detail = [capacity.as_str(), fs.as_str(), field(v, "model").trim()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("    ·    ");
    }
    if let Some(s) = &app.session {
        let external = !s.src.raw || matches!(s.src.file, core::disk::Disk::Array(_));
        path = match &s.src.file {
            core::disk::Disk::Raw(_) | core::disk::Disk::Volume(_) => {
                s.src.path.display().to_string()
            }
            _ => s.src.paths().replace('\n', "   ·   "),
        };
        let fs = s
            .found
            .as_ref()
            .map_or(s.src.filesystems.as_str(), |v| v.fs.as_str());
        let volumes = if fs.is_empty() {
            "未识别卷".to_string()
        } else {
            format!("{fs}    {} 个可识别卷", s.volumes().len())
        };
        detail = format!(
            "{}    ·    {}    ·    {volumes}",
            s.src.description(),
            human(s.src.size)
        );
        if external {
            hint = "已只读打开来源。保存会话后，可重新打开同一来源继续扫描。".into();
        }
        if !s.src.warning().is_empty() && !sel.is_some_and(system_disk) {
            hint = s.src.warning().into();
        }
    }
    if let Some(p) = &app.pending_session {
        hint = format!(
            "已选会话 {}，请打开对应的镜像、阵列或选择原设备。",
            p.file_name().unwrap_or_default().to_string_lossy()
        );
    }
    let mode = app.mode.min(2);
    let session = app.session.as_ref();
    let point = session.and_then(|s| s.points.get(core::MODES[mode]));
    let resumable = mode != 0 && point.is_some_and(|p| !p.complete && p.position > p.scope.start);
    let targeted = point.is_some_and(|p| !p.scope.is_default());
    let note = if !allowed[2] {
        String::new()
    } else if let Some(p) = point.filter(|_| targeted) {
        let types = if p.scope.types.is_empty() {
            "全部类型".to_string()
        } else {
            format!("{} 种类型", p.scope.types.len())
        };
        let range = p
            .scope
            .end
            .or_else(|| session.map(|s| s.src.size))
            .unwrap_or(0);
        let align = if p.scope.align == 0 {
            "任意位置".to_string()
        } else {
            format!("按 {} 字节对齐", p.scope.align)
        };
        format!(
            "{types} · {} 至 {} · {align}",
            human(p.scope.start),
            human(range)
        )
    } else if resumable {
        format!(
            "已扫描至 {}，可从断点继续",
            human(point.map(|p| p.position).unwrap_or(0))
        )
    } else if app.has_scan {
        "保留当前结果和勾选，自动合并重复项".into()
    } else if session.is_none() && !allowed[0] {
        "可先只读识别，确认可用的扫描方式".into()
    } else if !allowed[0] {
        "未找到目录记录，可查找分区或全区深扫".into()
    } else if !allowed[1] {
        "空闲块扫描仅适用于单个 ext4 卷".into()
    } else {
        String::new()
    };
    let scenario_discover =
        scenario.is_some_and(|s| matches!(s, Scenario::Reinstalled | Scenario::Lost));
    let note = if let Some(s) = scenario {
        let p = scenarios::preset(s, &fs, allowed[0], allowed[1]);
        if note.is_empty() {
            format!("{} · 下一步：{}", p.hint, p.next)
        } else {
            format!("{note} · {}", p.hint)
        }
    } else {
        note
    };
    let cta = if scenario_discover {
        "查找分区"
    } else if resumable {
        "继续扫描"
    } else if point.is_some_and(|p| p.complete) {
        "从头重扫"
    } else if app.has_scan {
        "追加扫描"
    } else {
        "开始扫描"
    }
    .to_string();
    let options_visible = app.mode != 0 && allowed[2];
    HomeInfo {
        allowed,
        note,
        cta,
        path,
        detail,
        hint,
        resumable,
        options_visible,
        targeted,
        has_found: session.is_some_and(|s| s.found.is_some()),
    }
}

/// 当前来源（或首页所选设备）的文件系统与可用扫描能力，用于场景预设约束。
pub fn scenario_caps(app: &App) -> (String, bool, bool) {
    if let Some(s) = &app.session {
        let fs = s
            .found
            .as_ref()
            .map_or(s.src.filesystems.as_str(), |v| v.fs.as_str())
            .split('、')
            .next()
            .unwrap_or("")
            .to_string();
        return (
            fs,
            !s.volumes().is_empty(),
            s.src.parts.iter().any(|v| v.free),
        );
    }
    if let Some(v) = app.device_sel.and_then(|i| app.devices.get(i)) {
        let fs = field(v, "fstype").to_string();
        return (fs.clone(), quick_device(v), fs == "ext4");
    }
    (String::new(), false, false)
}

#[derive(Clone, Copy)]
enum Choice {
    Device(usize),
    Scenario(Option<usize>),
    Mode(usize),
    Priority(usize),
    Action(&'static str),
}

pub fn home_page(app: &mut App, ui: &mut Ui, cx: &Cx) {
    let info = home_info(app);
    let mut left = None;
    let right = two_pane(
        ui,
        374.0,
        16.0,
        |ui| {
            left = sources(app, &info, ui, cx);
        },
        |ui| fill_card(ui, cx.pal, |ui| settings(app, &info, ui, cx)),
    );
    if app.busy() {
        return;
    }
    match left.or(right) {
        Some(Choice::Device(index)) => actions::select_device(app, index),
        Some(Choice::Action(name)) => actions::home_action(app, name),
        Some(Choice::Mode(index)) => {
            app.mode = index;
            app.scenario = None;
        }
        Some(Choice::Scenario(index)) => {
            app.scenario = index;
            if let Some(scenario) = index.and_then(|i| SCENARIOS.get(i)) {
                let (fs, quick, free) = scenario_caps(app);
                let preset = scenarios::preset(*scenario, &fs, quick, free);
                app.toast(Tone::Info, format!("{} · {}", preset.title, preset.next));
                app.log(
                    LogLevel::Info,
                    "恢复场景",
                    &format!("{}：{}", preset.title, preset.hint),
                );
            }
        }
        Some(Choice::Priority(index)) => app.preferred = index,
        None => {}
    }
}

fn sources(app: &App, info: &HomeInfo, ui: &mut Ui, cx: &Cx) -> Option<Choice> {
    let mut choice = source_banner(app, info, ui, cx);
    ui.add_space(14.0);
    let p = cx.pal;
    fill_card(ui, p, |ui| {
        let w = ui.available_width();
        row(ui, 8.0, |ui| {
            text(ui, "磁盘与分区", 18.0, Weight::Semi, p.text);
            text(
                ui,
                app.devices.len().to_string(),
                15.0,
                Weight::Semi,
                p.text_muted,
            );
            right_aligned(ui, |ui| {
                let copy =
                    info.allowed[2] && app.session.as_ref().is_none_or(|s| s.src.partial.is_none());
                if Btn::secondary("制作镜像")
                    .icon(Icon::Image)
                    .size(13.0)
                    .height(34.0)
                    .enabled(copy)
                    .show(ui, cx)
                    .clicked()
                {
                    choice = Some(Choice::Action("image_copy"));
                }
                if Btn::ghost("磁盘健康")
                    .icon(Icon::HeartPulse)
                    .height(34.0)
                    .size(13.0)
                    .show(ui, cx)
                    .clicked()
                {
                    choice = Some(Choice::Action("health"));
                }
                if Btn::ghost("刷新设备")
                    .icon(Icon::Refresh)
                    .height(34.0)
                    .size(13.0)
                    .show(ui, cx)
                    .clicked()
                {
                    choice = Some(Choice::Action("refresh"));
                }
            });
        });
        ui.add_space(12.0);
        let (header, _) = ui.allocate_exact_size(Vec2::new(w, 36.0), Sense::hover());
        ui.painter().rect_filled(header, 8, p.bg_soft);
        device_cells(
            ui,
            cx,
            header,
            ["设备", "容量", "文件系统", "挂载位置", "介质信息"],
            true,
            false,
            false,
        );
        ui.add_space(5.0);
        let list_h = (ui.available_height() - 54.0 - ui.spacing().item_spacing.y).max(0.0);
        if app.devices.is_empty() {
            empty_state_centered(
                ui,
                cx,
                list_h,
                Icon::Drive,
                "未发现本机设备",
                "连接磁盘后刷新设备列表，或从上方打开镜像",
            );
        } else {
            scroll(ui, "device-list", list_h, |ui| {
                for (i, device) in app.devices.iter().enumerate() {
                    let selected = app.device_sel == Some(i)
                        && app.session.as_ref().is_none_or(|session| {
                            session.src.raw
                                && session.src.path == std::path::Path::new(field(device, "path"))
                        });
                    if device_row(ui, cx, device, selected) {
                        choice = Some(Choice::Device(i));
                    }
                }
            });
        }
        ui.add_space(10.0);
        let (note, response) = ui.allocate_exact_size(Vec2::new(w, 44.0), Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(note, 10, p.bg_soft);
        cx.assets.paint(
            painter,
            Icon::Shield,
            note.left_center() + Vec2::new(20.0, 0.0),
            17.0,
            p.accent,
        );
        let extra = if !app.containers.is_empty() {
            Some(("容器与解锁", Icon::Lock, "containers"))
        } else if app.session.is_none() && app.device_sel.is_some() && !info.allowed[0] {
            Some(("只读识别", Icon::Eye, "inspect"))
        } else {
            None
        };
        let inset = if extra.is_some() { 124.0 } else { 12.0 };
        let text_rect = Rect::from_min_max(
            note.min + Vec2::new(38.0, 0.0),
            note.max - Vec2::new(inset, 0.0),
        );
        paint_text_clipped(
            painter,
            ui,
            text_rect,
            &info.hint,
            font(12.5),
            p.text_soft,
            Align2::LEFT_CENTER,
        );
        response.on_hover_text(&info.hint);
        if let Some((label, icon, action)) = extra {
            overlay_ui(
                ui,
                note.shrink(7.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    if Btn::soft(label)
                        .icon(icon)
                        .height(30.0)
                        .size(12.5)
                        .pad(9.0)
                        .show(ui, cx)
                        .clicked()
                    {
                        choice = Some(Choice::Action(action));
                    }
                },
            );
        }
    });
    choice
}

/// 盘片锚定右侧，宽窗口仅延伸左侧的纯色背景。
fn source_banner(app: &App, info: &HomeInfo, ui: &mut Ui, cx: &Cx) -> Option<Choice> {
    let height = (ui.available_height() * 0.292).clamp(174.0, 274.0);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let painter = ui.painter_at(rect);
    let art_w = (height * 3.36).min(rect.width() * 0.72);
    let dark = app.theme_t.value(cx.time).clamp(0.0, 1.0);
    let draw_image = |night, opacity| {
        let texture = cx.assets.platters(ui.ctx(), night);
        let art_h = art_w / texture.aspect_ratio();
        let y = (1.0 - height / art_h) * 0.5;
        let uv = Rect::from_min_max(
            Pos2::new(1.0 - rect.width() / art_w, y),
            Pos2::new(1.0, 1.0 - y),
        );
        let tint = Color32::WHITE.gamma_multiply(opacity);
        painter
            .add(egui::epaint::RectShape::filled(rect, R_LG, tint).with_texture(texture.id(), uv));
        art_h
    };
    let mut art_h = 0.0;
    if dark < 1.0 {
        art_h = draw_image(false, 1.0);
    }
    if dark > 0.0 {
        art_h = draw_image(true, dark);
    }
    painter.rect_stroke(
        rect,
        R_LG,
        Stroke::new(1.0_f32, cx.pal.border),
        egui::StrokeKind::Inside,
    );
    // 更换来源时沿盘面扫过一次，静置时不请求额外帧。
    if crate::motion::enabled(ui.ctx()) && !app.modal_open() && info.allowed[2] {
        let animation = ui.id().with("source-pulse");
        let started = ui.data_mut(|data| {
            let state =
                data.get_temp_mut_or_insert_with(animation, || (info.path.clone(), cx.time));
            if state.0 != info.path {
                *state = (info.path.clone(), cx.time);
            }
            state.1
        });
        let t = ((cx.time - started) / 1.3).clamp(0.0, 1.0) as f32;
        if t < 1.0 {
            let fade = (std::f32::consts::PI * t).sin();
            let spindle_x = lerp(0.415, 0.38, dark);
            let center = Pos2::new(
                rect.right() - spindle_x * art_w,
                rect.center().y + art_h * (0.06 * t - 0.02),
            );
            let radius = Vec2::new(art_w * lerp(0.125, 0.32, t), art_h * lerp(0.17, 0.47, t));
            let line =
                Color32::from_rgb(9, 95, 225).lerp_to_gamma(Color32::from_rgb(111, 235, 255), dark);
            for (width, opacity) in [(7.0_f32, 0.08), (2.0, 0.26), (1.0, 0.84)] {
                painter.add(egui::epaint::EllipseShape::stroke(
                    center,
                    radius,
                    Stroke::new(width, tint_alpha(line, fade * opacity)),
                ));
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(33));
        }
    }
    let margin = (height * 0.135).min(32.0);
    let x = rect.left() + margin;
    let text_w = (rect.width() - art_w * 0.77 - margin).max(250.0);
    let baseline = rect.top() + margin;
    let cyan = cx.pal.accent;
    let label = if app.pending_session.is_some() {
        "等待匹配原始来源"
    } else if app.session.is_some() {
        "已只读打开"
    } else if app.device_sel.is_some() {
        "已选来源"
    } else {
        "磁盘恢复"
    };
    cx.assets.paint(
        &painter,
        Icon::Layers,
        Pos2::new(x + 9.0, baseline + 6.0),
        18.0,
        cyan,
    );
    painter.text(
        Pos2::new(x + 25.0, baseline + 6.0),
        Align2::LEFT_CENTER,
        label,
        font_semi(13.5),
        cyan,
    );
    let line = |offset: f32, h: f32| {
        Rect::from_min_size(Pos2::new(x, baseline + offset), Vec2::new(text_w, h))
    };
    let scale = (height / 225.0).clamp(0.84, 1.08);
    paint_path_clipped(
        &painter,
        ui,
        line(22.0 * scale, 42.0 * scale),
        &info.path,
        font_semi(31.0 * scale),
        cx.pal.text,
        Align2::LEFT_CENTER,
    );
    paint_text_clipped(
        &painter,
        ui,
        line(69.0 * scale, 21.0),
        &info.detail,
        font(14.0),
        cx.pal.text_soft,
        Align2::LEFT_CENTER,
    );
    if info.allowed[2] {
        response.on_hover_text(format!("{}\n{}", info.path, info.detail));
    }
    let buttons = Rect::from_min_size(
        Pos2::new(x, rect.bottom() - margin - 37.0),
        Vec2::new(text_w, 37.0),
    );
    let mut action = None;
    overlay_ui(ui, buttons, Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        if Btn::primary("打开镜像")
            .icon(Icon::FolderOpen)
            .height(37.0)
            .size(13.8)
            .pad(17.0)
            .show(ui, cx)
            .clicked()
        {
            action = Some(Choice::Action("image"));
        }
        let (title, key) = if app.pending_session.is_some() {
            ("取消载入", "cancel_pending")
        } else {
            ("载入会话", "load")
        };
        if Btn::secondary(title)
            .icon(Icon::History)
            .height(37.0)
            .size(13.8)
            .pad(17.0)
            .show(ui, cx)
            .clicked()
        {
            action = Some(Choice::Action(key));
        }
    });
    action
}

fn device_row(ui: &mut Ui, cx: &Cx, v: &serde_json::Value, selected: bool) -> bool {
    let pal = cx.pal;
    let drive = field(v, "type") == "disk";
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 62.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let hover = animate_bool(
        ui.ctx(),
        resp.id.with("hover"),
        resp.hovered(),
        0.14,
        ease_out_cubic,
    );
    let p = ui.painter();
    let surface = rect.shrink2(Vec2::new(0.0, 2.0));
    let bg = if selected {
        gradient_mix(pal.card_active, pal.primary, 0.06 * hover)
    } else {
        gradient_mix(pal.card, pal.card_hover, hover)
    };
    p.rect_filled(surface, 10, bg);
    if selected {
        p.rect_stroke(
            surface,
            10,
            Stroke::new(1.2_f32, pal.primary),
            egui::StrokeKind::Inside,
        );
        let mark = rect.right_center() - Vec2::new(21.0, 0.0);
        p.circle_filled(mark, 8.5, pal.primary);
        cx.assets
            .paint(p, Icon::Check, mark, 13.0, pal.selection_mark);
    } else if hover > 0.0 {
        p.rect_stroke(
            surface,
            10,
            Stroke::new(1.0_f32, tint_alpha(pal.border_strong, hover * 0.65)),
            egui::StrokeKind::Inside,
        );
    }
    let tint = if drive { pal.primary } else { pal.accent };
    let tile = Rect::from_center_size(rect.left_center() + Vec2::new(30.0, 0.0), Vec2::splat(36.0));
    p.rect_filled(tile, 10, tint_alpha(tint, 0.13));
    cx.assets.paint(
        p,
        if drive { Icon::Drive } else { Icon::Partition },
        tile.center(),
        20.0,
        tint,
    );
    let fs = match field(v, "fstype") {
        "" if drive => "整盘",
        "" => "待识别",
        other => other,
    };
    let location = mount_label(v);
    let model = match field(v, "model").trim() {
        "" => "本地设备",
        name => name,
    };
    let trim = number(v, "disc-max") > 0 || field(v, "disc-max").parse::<u64>().unwrap_or(0) > 0;
    let path = field(v, "path");
    let size = human(number(v, "size"));
    device_cells(
        ui,
        cx,
        rect,
        [path, &size, fs, &location, model],
        false,
        selected,
        trim,
    );
    let clicked = resp.clicked();
    if resp.hovered() {
        let feature = if trim { " · TRIM" } else { "" };
        resp.on_hover_text(format!(
            "{path}\n{size}   {fs}   {location}\n{model}{feature}"
        ));
    }
    clicked
}

fn device_cells(
    ui: &Ui,
    cx: &Cx,
    rect: Rect,
    cells: [&str; 5],
    header: bool,
    selected: bool,
    trim: bool,
) {
    let pal = cx.pal;
    let painter = ui.painter();
    let usable = rect.width() - 96.0;
    let stops = [0.0, 0.252, 0.40, 0.552, 0.756, 1.0];
    for (i, label) in cells.iter().enumerate() {
        let mut cell = Rect::from_min_max(
            rect.min + Vec2::new(60.0 + usable * stops[i], 0.0),
            Pos2::new(rect.left() + 52.0 + usable * stops[i + 1], rect.bottom()),
        );
        // 单独预留 TRIM 宽度，型号再长也不会遮住标识或行末勾选。
        if i == 4 && trim {
            let tag = Rect::from_center_size(
                cell.right_center() - Vec2::new(20.0, 0.0),
                Vec2::new(40.0, 20.0),
            );
            painter.rect_filled(tag, 6, pal.bg_soft2);
            painter.text(
                tag.center(),
                Align2::CENTER_CENTER,
                "TRIM",
                font_medium(11.0),
                pal.text_soft,
            );
            cell.max.x = tag.left() - 6.0;
        }
        let (font, color) = if header {
            (font_medium(12.2), pal.text_muted)
        } else if i == 0 {
            (
                font_semi(13.8),
                if selected { pal.primary } else { pal.text },
            )
        } else {
            let size = if i == 4 && cell.width() < 90.0 {
                12.5
            } else {
                13.2
            };
            (font(size), if selected { pal.text } else { pal.text_soft })
        };
        if !header && (i == 0 || (i == 3 && label.starts_with('/'))) {
            paint_path_clipped(painter, ui, cell, label, font, color, Align2::LEFT_CENTER);
        } else {
            paint_text_clipped(painter, ui, cell, label, font, color, Align2::LEFT_CENTER);
        }
    }
}

fn settings(app: &App, info: &HomeInfo, ui: &mut Ui, cx: &Cx) -> Option<Choice> {
    let p = cx.pal;
    let mut choice = None;
    // 720 和 900 高的窗口分别有 592 和 772 点可用，将增量分到卡片和组间距。
    let expansion = ((ui.available_height() - 592.0) / 180.0).clamp(0.0, 2.0);
    let gap = lerp(8.0, 16.0, expansion).round();
    let mode_gap = lerp(6.0, 11.0, expansion).round();
    let mode_h = lerp(64.0, 86.0, expansion).round();
    let memory_h = lerp(66.0, 78.0, expansion).round();
    row(ui, 8.0, |ui| {
        text(ui, "扫描设置", 19.0, Weight::Semi, p.text);
        right_aligned(ui, |ui| {
            if info.options_visible
                && Btn::ghost(if info.targeted {
                    "修改深扫范围"
                } else {
                    "深扫选项"
                })
                .icon(Icon::Sliders)
                .height(32.0)
                .size(12.8)
                .show(ui, cx)
                .clicked()
            {
                choice = Some(Choice::Action("options"));
            }
        });
    });
    ui.add_space(gap);
    row(ui, 16.0, |ui| {
        text(ui, "恢复场景", 13.5, Weight::Medium, p.text_soft);
        let mut labels = vec!["自定义"];
        labels.extend(SCENARIOS.map(|s| scenarios::preset(s, "", false, false).title));
        let selected = app.scenario.map_or(0, |index| index + 1);
        if let Some(i) = select(
            ui,
            cx,
            "home-scenario",
            selected,
            &labels,
            ui.available_width(),
            36.0,
            true,
        ) {
            choice = Some(Choice::Scenario(i.checked_sub(1)));
        }
    });
    ui.add_space(gap);
    let modes = [
        (Icon::Quick, "快速扫描", "按目录记录查找原名和路径"),
        (Icon::Free, "深度扫描 · 空闲块", "仅检查 ext4 未占用的区域"),
        (
            Icon::Layers,
            "深度扫描 · 全部区域",
            "先查目录，再按文件特征查找",
        ),
    ];
    for (i, mode) in modes.into_iter().enumerate() {
        if i > 0 {
            ui.add_space(mode_gap);
        }
        if mode_card(ui, cx, mode, app.mode == i, info.allowed[i], mode_h) {
            choice = Some(Choice::Mode(i));
        }
    }
    ui.add_space(gap);
    row(ui, 16.0, |ui| {
        text(ui, "优先显示", 13.5, Weight::Medium, p.text_soft);
        let labels: Vec<_> = formats::GROUPS.iter().map(|p| p.0).collect();
        if let Some(index) = select(
            ui,
            cx,
            "preferred",
            app.preferred,
            &labels,
            ui.available_width(),
            36.0,
            true,
        ) {
            choice = Some(Choice::Priority(index));
        }
    });

    // 先保留工具、内存和操作按钮的高度。长范围说明和场景提示换行，避免挤走续扫按钮。
    let footer = 38.0 + memory_h + 48.0 + gap * 2.0;
    let heading_h = 22.0;
    let space = (ui.available_height() - footer - heading_h - gap).max(0.0);
    let note_h = (space - 2.0 * gap).clamp(0.0, 64.0);
    let note_gap = (space - note_h) * 0.5;
    let note = if !info.note.is_empty() {
        info.note.as_str()
    } else if !info.allowed[2] {
        "扫描镜像可减少对故障磁盘的反复读取。"
    } else if app.preferred != 0 {
        "扫描后先显示所选分类，可在结果页切回全部文件。"
    } else {
        match app.mode {
            0 => "快速扫描如有遗漏，可追加空闲块扫描。",
            1 => "按文件特征找回的内容可能缺少原名和目录。",
            _ => "可在深扫选项中限定文件类型和扫描范围。",
        }
    };
    ui.add_space(note_gap);
    let (note_rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), note_h), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(note_rect, R_MD, p.bg_soft);
    cx.assets.paint(
        painter,
        if info.resumable {
            Icon::History
        } else {
            Icon::Info
        },
        note_rect.left_center() + Vec2::new(21.0, 0.0),
        17.0,
        p.primary,
    );
    let mut job = egui::text::LayoutJob::simple(
        note.to_owned(),
        font(12.5),
        p.text_soft,
        note_rect.width() - 49.0,
    );
    job.wrap.max_rows = if note_h >= 60.0 { 3 } else { 2 };
    let text = painter.layout_job(job);
    let pos = note_rect.left_center() + Vec2::new(36.0, -text.size().y * 0.5);
    if text.elided {
        response.on_hover_text(note);
    }
    painter
        .with_clip_rect(note_rect)
        .galley(pos, text, p.text_soft);
    ui.add_space(note_gap);

    let (heading, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), heading_h), Sense::hover());
    let title = ui.painter().text(
        heading.left_center(),
        Align2::LEFT_CENTER,
        "磁盘工具",
        font_semi(14.5),
        p.text,
    );
    ui.painter().line_segment(
        [
            title.right_center() + Vec2::new(12.0, 0.0),
            heading.right_center(),
        ],
        Stroke::new(1.0_f32, p.border),
    );
    ui.add_space(gap);
    row(ui, 10.0, |ui| {
        let half = (ui.available_width() - 10.0) * 0.5;
        let discover = if info.has_found {
            "切换分区"
        } else {
            "查找分区"
        };
        let can_discover =
            info.allowed[2] && app.session.as_ref().is_none_or(|s| s.src.partial.is_none());
        for (label, icon, key, allowed) in [
            (discover, Icon::Grid, "discover", can_discover),
            ("RAID 阵列", Icon::Stack, "raid", true),
        ] {
            if Btn::secondary(label)
                .icon(icon)
                .height(38.0)
                .size(13.2)
                .min_width(half)
                .enabled(allowed)
                .show(ui, cx)
                .clicked()
            {
                choice = Some(Choice::Action(key));
            }
        }
    });
    ui.add_space(gap);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), memory_h), Sense::hover());
    response.on_hover_text("索引预算用于记录扫描到的文件信息，随可用内存调整。");
    let painter = ui.painter();
    painter.rect_filled(rect, R_MD, p.bg_soft);
    let center = rect.center();
    painter.line_segment(
        [center - Vec2::new(0.0, 20.0), center + Vec2::new(0.0, 20.0)],
        Stroke::new(1.0_f32, p.border),
    );
    let available = app
        .mem_free
        .map(human)
        .unwrap_or_else(|| "未知".to_string());
    for (x, icon, label, value, tint) in [
        (rect.left(), Icon::Chip, "可用内存", available, p.accent),
        (
            center.x,
            Icon::Layers,
            "索引预算",
            human(app.mem_budget),
            p.primary,
        ),
    ] {
        cx.assets
            .paint(painter, icon, Pos2::new(x + 24.0, center.y), 21.0, tint);
        painter.text(
            Pos2::new(x + 45.0, center.y - 12.0),
            Align2::LEFT_CENTER,
            label,
            font_medium(12.5),
            p.text_muted,
        );
        painter.text(
            Pos2::new(x + 45.0, center.y + 11.0),
            Align2::LEFT_CENTER,
            value,
            font_semi(18.0),
            p.text,
        );
    }
    ui.add_space(gap);
    row(ui, 8.0, |ui| {
        if info.resumable
            && Btn::secondary("从头重扫")
                .height(48.0)
                .size(13.5)
                .min_width(108.0)
                .show(ui, cx)
                .clicked()
        {
            choice = Some(Choice::Action("restart"));
        }
        let icon = if info.resumable {
            Icon::Play
        } else {
            Icon::Search
        };
        if Btn::primary(&info.cta)
            .icon(icon)
            .height(48.0)
            .size(15.8)
            .grow()
            .enabled(info.allowed[2])
            .show(ui, cx)
            .clicked()
        {
            choice = Some(Choice::Action("scan"));
        }
    });
    choice
}

fn mode_card(
    ui: &mut Ui,
    cx: &Cx,
    mode: (Icon, &str, &str),
    selected: bool,
    enabled: bool,
    height: f32,
) -> bool {
    let (icon, title, desc) = mode;
    let pal = cx.pal;
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let resp = if enabled {
        resp.interact(Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    let hover = animate_bool(
        ui.ctx(),
        resp.id.with("h"),
        enabled && resp.hovered(),
        0.14,
        ease_out_cubic,
    );
    let sel = animate_bool(
        ui.ctx(),
        resp.id.with("s"),
        selected && enabled,
        0.22,
        ease_out_cubic,
    );
    let p = ui.painter().clone();
    let radius = CornerRadius::same(14);
    let fill = if !enabled {
        pal.bg_soft
    } else if pal.dark {
        gradient_mix(
            gradient_mix(pal.card, pal.card_hover, hover),
            pal.card_active,
            sel,
        )
    } else {
        gradient_mix(
            gradient_mix(pal.card, pal.primary_soft, hover * 0.7),
            gradient_mix(pal.primary_soft, pal.primary_soft2, hover),
            sel,
        )
    };
    if sel > 0.05 && enabled && !pal.dark {
        p.add(
            theme::shadow(4, 16, theme::tint_alpha(pal.primary, 0.16 * sel)).as_shape(rect, radius),
        );
    }
    p.rect_filled(rect, radius, fill);
    let border = if !enabled {
        pal.border
    } else {
        gradient_mix(
            gradient_mix(pal.border, pal.border_strong, hover),
            pal.primary,
            sel,
        )
    };
    p.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0 + 0.4 * sel, border),
        egui::StrokeKind::Inside,
    );
    let fg = if !enabled { pal.text_faint } else { pal.text };
    let accent = if !enabled {
        pal.text_faint
    } else {
        match icon {
            Icon::Free => pal.accent,
            Icon::Layers if pal.dark => Color32::from_rgb(179, 153, 255),
            Icon::Layers => Color32::from_rgb(107, 80, 206),
            _ => pal.primary,
        }
    };
    // 图标底
    let ib = Rect::from_center_size(
        Pos2::new(rect.left() + 38.0, rect.center().y),
        Vec2::splat(38.0),
    );
    let ibg = if !enabled {
        pal.bg_soft2
    } else {
        tint_alpha(accent, 0.11 + 0.09 * sel.max(hover * 0.5))
    };
    p.rect_filled(ib, CornerRadius::same(11), ibg);
    cx.assets.paint(&p, icon, ib.center(), 21.0, accent);
    p.text(
        Pos2::new(rect.left() + 68.0, rect.center().y - 11.0),
        Align2::LEFT_CENTER,
        title,
        font_semi(15.2),
        fg,
    );
    p.text(
        Pos2::new(rect.left() + 68.0, rect.center().y + 10.0),
        Align2::LEFT_CENTER,
        desc,
        font(12.5),
        if enabled {
            pal.text_muted
        } else {
            pal.text_faint
        },
    );
    // 单选圆点
    let dot_c = Pos2::new(rect.right() - 24.0, rect.center().y);
    let ring = if !enabled {
        pal.border_strong
    } else {
        gradient_mix(pal.border_strong, pal.primary, sel)
    };
    p.circle_stroke(dot_c, 8.0, Stroke::new(1.6_f32, ring));
    if sel > 0.02 && enabled {
        p.circle_filled(dot_c, 8.0 * sel, pal.primary);
        let tick_alpha = ((sel - 0.4) / 0.6).clamp(0.0, 1.0);
        cx.assets.paint(
            &p,
            Icon::Check,
            dot_c,
            11.0 * sel.max(0.6),
            theme::tint_alpha(pal.selection_mark, tick_alpha),
        );
    }
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::{mount_count, mount_label, system_disk};
    use serde_json::json;

    #[test]
    fn parent_disk_distinguishes_mount_paths_from_device_status() {
        for status in ["挂载状态未知", "上层设备使用中", "[SWAP]"] {
            let disk = json!({"children": [{"mountpoint": status}]});
            assert_eq!(mount_count(&disk), 0);
            assert_eq!(mount_label(&disk), status);
            assert_eq!(system_disk(&disk), status == "[SWAP]");
        }
        let disk = json!({"children": [{"mountpoint": "/"}, {"mountpoint": "[SWAP]"}]});
        assert_eq!(mount_label(&disk), "1 个挂载点");
        assert!(system_disk(&disk));
        assert_eq!(mount_label(&json!({"mountpoint": ""})), "未挂载");
    }
}
