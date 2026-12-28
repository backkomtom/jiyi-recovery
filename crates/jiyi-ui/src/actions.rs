//! 用户意图处理：任务启动、结果回填、弹窗确认与文件选择收尾。

use crate::app::*;
use crate::assets::Icon;
use crate::dialogs::*;
use crate::filepick::*;
use crate::ops;
use crate::pages::{mode_label, ListAct, VerifyAct, WpsAct};
use jiyi_app as core;
use jiyi_app::files::verify::{self, Plan, Report};
use jiyi_app::{
    available, field, files, human, imaging, number, wps, Access, Result, Session, Source,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Instant;

pub struct JobMeta {
    pub title: String,
    pub detail: String,
    pub visual: JobVisual,
    pub pause: bool,
    pub cancel: bool,
    pub cancel_label: String,
    pub lookup_allowed: bool,
}

impl JobMeta {
    pub fn new(title: impl Into<String>, detail: impl Into<String>, visual: JobVisual) -> Self {
        Self {
            title: title.into(),
            detail: detail.into(),
            visual,
            pause: false,
            cancel: false,
            cancel_label: "停止".into(),
            lookup_allowed: false,
        }
    }
    pub fn pause(mut self) -> Self {
        self.pause = true;
        self
    }
    pub fn cancel(mut self, label: &str) -> Self {
        self.cancel = true;
        self.cancel_label = label.into();
        self
    }
    pub fn lookup(mut self, allowed: bool) -> Self {
        self.lookup_allowed = allowed;
        self
    }
}

pub(crate) fn spawn(app: &mut App, meta: JobMeta, f: impl FnOnce() -> JobDone + Send + 'static) {
    spawn_job(app, meta, false, move |_| f());
}

/// 让工作函数只借用会话。异常展开时会话仍归外层任务所有，可随错误一并归还。
pub(crate) fn spawn_session<T>(
    app: &mut App,
    meta: JobMeta,
    run: impl FnOnce(&mut Session) -> T + Send + 'static,
    done: impl FnOnce(Session, T) -> JobDone + Send + 'static,
) {
    spawn_job(app, meta, true, move |slot| {
        let result = run(slot.as_mut().expect("会话任务已接收来源"));
        done(slot.take().expect("会话任务应归还来源"), result)
    });
}

fn spawn_job(
    app: &mut App,
    meta: JobMeta,
    with_session: bool,
    run: impl FnOnce(&mut Option<Session>) -> JobDone + Send + 'static,
) {
    if app.busy() || app.license_required || (with_session && app.session.is_none()) {
        return;
    }
    let (tx, rx) = mpsc::channel();
    // 线程创建成功后再移交会话，启动失败不会消耗原列表。
    let (handoff, session_rx) = mpsc::sync_channel(1);
    let ctx = app.ctx.clone();
    let worker = std::thread::Builder::new()
        .name("jiyi-job".into())
        .spawn(move || {
            let Ok(mut session) = session_rx.recv() else {
                return;
            };
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&mut session)))
                .unwrap_or_else(|_| JobDone::Interrupted(session));
            let _ = tx.send(done);
            ctx.request_repaint();
        });
    if let Err(e) = worker {
        app.interrupt_job(None, &e.to_string());
        return;
    }
    core::reset_control();
    let session = if with_session {
        app.session.take()
    } else {
        None
    };
    if let Err(e) = handoff.send(session) {
        app.interrupt_job(e.0, "无法移交任务");
        return;
    }
    register_job(app, meta, rx, None);
}

fn register_job(
    app: &mut App,
    meta: JobMeta,
    rx: mpsc::Receiver<JobDone>,
    live: Option<core::live::Handle>,
) {
    app.speed_hist.clear();
    app.speed_now = 0.0;
    app.speed_at = Instant::now();
    app.speed_last_pos = 0;
    app.speed_initial = 0;
    app.job = Some(ActiveJob {
        title: meta.title,
        detail: meta.detail,
        visual: meta.visual,
        pause: meta.pause,
        cancel: meta.cancel,
        cancel_label: meta.cancel_label,
        started: Instant::now(),
        started_at: app.time,
        paused_at: None,
        paused_total: std::time::Duration::ZERO,
        rx,
        initial_pos: 0,
        stopping: false,
        lookup_allowed: meta.lookup_allowed,
        live,
    });
    app.ctx.request_repaint();
}

impl App {
    pub fn reset_filters(&mut self) {
        self.list.query = Query::default();
        self.list.filter = Filter::default();
        self.list.same = None;
        self.list.page = 0;
        self.tree.clear();
        self.list.dirty = true;
    }

    pub fn reset_session_view(&mut self) {
        self.list = ListState {
            dirty: true,
            ..Default::default()
        };
        self.tree.clear();
        self.clear_preview();
        self.streams = false;
        self.list.focus = None;
    }
}

// ---------------------------------------------------------------------------
// 顶部导航 / 启动请求
// ---------------------------------------------------------------------------

pub fn switch_tab(app: &mut App, tab: Tab) {
    if app.busy() {
        return;
    }
    match tab {
        Tab::Disk => {
            // 先退出校验页，再按磁盘恢复目标处理 WPS 会话，避免从校验页点“磁盘恢复”又跳回 WPS。
            app.verify.active = false;
            app.raid_open = false;
            if app.wps_mode() {
                guard_unsaved(
                    app,
                    "结果保存在内存。离开会释放当前列表和断点，请先保存需要的会话或恢复文件。",
                    ConfirmAction::Home,
                );
            }
        }
        Tab::Wps => {
            app.verify.active = false;
            app.raid_open = false;
            if app.wps_mode() && app.in_results {
                return;
            }
            if app.session.is_some() {
                guard_unsaved(
                    app,
                    "结果保存在内存。离开会释放当前列表和断点，请先保存需要的会话或恢复文件。",
                    ConfirmAction::WpsDefault,
                );
            } else {
                start_wps_default(app);
            }
        }
        Tab::Verify => {
            if app.verify.active {
                return;
            }
            app.verify.active = true;
            app.raid_open = false;
            if app.verify.plan.is_none() && app.verify.message.is_none() {
                app.verify.message = None;
            }
        }
    }
}

pub fn handle_request(app: &mut App, req: u8) {
    // 请求码沿用旧版：2=about, 3=wps, 4=verify, 5=health, 6=image, 7=disk
    match req {
        2 => open_about(app),
        3 => switch_tab(app, Tab::Wps),
        4 => switch_tab(app, Tab::Verify),
        5 => open_health(app),
        6 => home_action(app, "image"),
        7 => switch_tab(app, Tab::Disk),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// 通用弹窗/未保存守卫
// ---------------------------------------------------------------------------

pub fn guard_unsaved(app: &mut App, body: &str, action: ConfirmAction) {
    if app.unsaved && app.session.is_some() {
        app.open_modal(ModalKind::Confirm(ConfirmDialog {
            title: "离开当前扫描？".into(),
            body: body.into(),
            confirm: "离开".into(),
            cancel: "返回".into(),
            tone: Tone::Warning,
            icon: Icon::AlertTriangle,
            require_check: None,
            checked: false,
            action,
        }));
    } else {
        confirm_action(app, action);
    }
}

pub fn confirm_action(app: &mut App, action: ConfirmAction) {
    app.close_modal();
    match action {
        ConfirmAction::None => {}
        ConfirmAction::Exit => {
            app.previous_modal = None;
            app.quit(&app.ctx.clone());
        }
        ConfirmAction::OpenImage { path, after } => open_image_now(app, path, after),
        ConfirmAction::NextBatch(path) => begin_next_batch(app, path, available()),
        ConfirmAction::WpsFolder(path) => begin_wps_load(app, path),
        ConfirmAction::Home => go_home(app),
        ConfirmAction::WpsDefault => {
            go_home(app);
            start_wps_default(app);
        }
        ConfirmAction::SelectDevice(i) => {
            let pending = app.pending_session.take();
            go_home(app);
            app.pending_session = pending.clone();
            app.device_sel = Some(i);
            if let Some(path) = pending {
                open_device_confirm(app, i, OpenAfter::LoadSession(path));
            }
        }
        ConfirmAction::OpenDevice {
            path,
            size,
            device,
            after,
        } => open_device_now(app, path, size, device, after),
        ConfirmAction::OpenContainer => container_modal_with(app, None),
        ConfirmAction::RaidAssemble => start_raid_assemble(app),
        ConfirmAction::RaidAssembleForce => spawn_raid_open(app),
        ConfirmAction::OpenRaid => {
            app.verify.active = false;
            app.raid_open = true;
            app.raid = RaidState::new();
        }
        ConfirmAction::LoadPartial { path } => start_session_op(
            app,
            SessionOp::Load {
                path,
                partial: true,
            },
        ),
        ConfirmAction::LoadSessionNow(path) => start_session_op(
            app,
            SessionOp::Load {
                path,
                partial: false,
            },
        ),
        ConfirmAction::ClearLogs => {
            app.logs.clear();
            app.log_focus = None;
        }
        ConfirmAction::ClearSettings => clear_settings(app),
        ConfirmAction::ExportRisk { target, purpose } => match purpose {
            TargetPurpose::Rebuild(index) => begin_rebuild(app, target, index),
            TargetPurpose::Export {
                report_only,
                streams,
            } => begin_export(app, target, report_only, streams),
            TargetPurpose::SaveSession {
                file,
                then_next_batch,
            } => begin_save_session(app, target, file, then_next_batch),
            TargetPurpose::Image { rescue, resume } => begin_image(app, target, rescue, resume),
        },
        ConfirmAction::ScanMode { mode, restart } => begin_scan_job(app, mode, restart),
        ConfirmAction::Assess => start_session_op(app, SessionOp::Assess),
        ConfirmAction::Fragments => list_action(app, ListAct::Fragments),
        ConfirmAction::LogExport { path } => write_logs(app, &path),
        ConfirmAction::EnableRawErrors => {
            app.raw_errors = true;
            app.log(
                LogLevel::Warn,
                "日志",
                "已开启原始异常信息记录（可能包含路径或文件名）",
            );
            app.toast(Tone::Warning, "已开启原始异常记录，请谨慎导出或分享日志");
        }
    }
}

pub fn go_home(app: &mut App) {
    app.session = None;
    app.containers.clear();
    app.related_external = None;
    app.single_export = None;
    app.has_scan = false;
    app.unsaved = false;
    app.in_results = false;
    app.pending_session = None;
    app.device_sel = None;
    app.mode = 0;
    app.preferred = 0;
    app.scenario = None;
    app.raid_open = false;
    app.verify.active = false;
    app.wps_keys.clear();
    app.wps_groups.clear();
    app.reset_session_view();
    app.reset_filters();
}

fn clear_settings(app: &mut App) {
    if let Err(e) = core::clear_settings() {
        app.error_with_event("未能清除全部本地设置", e);
        return;
    }
    let ctx = app.ctx.clone();
    app.quit(&ctx);
}

// ---------------------------------------------------------------------------
// 设备与来源
// ---------------------------------------------------------------------------

pub fn select_device(app: &mut App, i: usize) {
    if app.busy() || app.devices.get(i).is_none() {
        return;
    }
    if app.device_sel != Some(i) {
        if app.session.is_some() && app.unsaved {
            app.open_modal(ModalKind::Confirm(ConfirmDialog {
                title: "离开当前扫描？".into(),
                body: "结果保存在内存。离开会释放当前列表和断点，请先保存需要的会话或恢复文件。"
                    .into(),
                confirm: "离开".into(),
                cancel: "返回".into(),
                tone: Tone::Warning,
                icon: Icon::AlertTriangle,
                require_check: None,
                checked: false,
                action: ConfirmAction::SelectDevice(i),
            }));
            return;
        }
        app.session = None;
        app.containers.clear();
        app.related_external = None;
        app.has_scan = false;
        app.in_results = false;
        app.mode = 0;
        app.device_sel = Some(i);
        app.reset_session_view();
        app.reset_filters();
    }
    if let Some(path) = app.pending_session.clone() {
        open_device_confirm(app, i, OpenAfter::LoadSession(path));
    }
}

pub fn open_device_confirm(app: &mut App, index: usize, after: OpenAfter) {
    let Some(v) = app.devices.get(index) else {
        return;
    };
    use std::os::unix::fs::MetadataExt;
    let path = field(v, "path").to_string();
    let device = Path::new(&path).metadata().ok().map(|m| m.rdev());
    let size = human(number(v, "size"));
    let model = field(v, "model").to_string();
    app.open_modal(ModalKind::Confirm(ConfirmDialog {
        title: "确认只读访问".into(),
        body: format!(
            "{path}    {size}    {model}\n\n辑佚将只读打开此设备，必要时由系统请求管理员授权。若分区正在使用，系统仍可能写入数据。请先停止写入，建议卸载后制作镜像。"
        ),
        confirm: "只读打开".into(),
        cancel: "取消".into(),
        tone: Tone::Info,
        icon: Icon::Lock,
        require_check: None,
        checked: false,
        action: ConfirmAction::OpenDevice { path:path.into(),size:number(v,"size"),device,after },
    }));
}

fn open_device_now(app: &mut App, path: PathBuf, size: u64, device: Option<u64>, after: OpenAfter) {
    app.close_modal();
    let p2 = path.clone();
    let detail = format!("{}  ·  {}", path.display(), human(size));
    spawn(
        app,
        JobMeta::new("只读访问设备", detail, JobVisual::Generic).cancel("停止"),
        move || {
            let result = (|| -> Result<Session> {
                let src = Source::open(&p2, true, Access::Desktop)?;
                if src.size != size || device.is_some() && src.device_number() != device {
                    return Err("设备号或容量已变化，请刷新设备后重新选择".into());
                }
                Ok(Session::new(src))
            })();
            let containers = result
                .as_ref()
                .map(|s| s.src.containers())
                .unwrap_or_default();
            JobDone::Open {
                result,
                after,
                device: Some((path, size)),
                containers,
            }
        },
    );
}

pub fn open_image_picker(app: &mut App) {
    open_picker(app, PickMode::open_image(), PickPurpose::OpenImage);
}

pub fn open_path_as_source(app: &mut App, path: PathBuf, after: OpenAfter) {
    if !app.busy() {
        guard_unsaved(
            app,
            "打开镜像会替换当前会话。请先保存需要的结果、勾选和断点。",
            ConfirmAction::OpenImage { path, after },
        );
    }
}

fn open_image_now(app: &mut App, path: PathBuf, after: OpenAfter) {
    let detail = path.display().to_string();
    spawn(
        app,
        JobMeta::new("读取镜像信息", detail, JobVisual::Generic).cancel("停止"),
        move || {
            let result = Source::open(&path, false, Access::Desktop).map(Session::new);
            let containers = result
                .as_ref()
                .map(|s| s.src.containers())
                .unwrap_or_default();
            JobDone::Open {
                result,
                after,
                device: None,
                containers,
            }
        },
    );
}

pub(crate) fn after_open_continue(app: &mut App, action: &str, requested: usize) {
    let (ok_quick, ok_free) = app
        .session
        .as_ref()
        .map(|s| (!s.volumes().is_empty(), s.src.parts.iter().any(|v| v.free)))
        .unwrap_or((false, false));
    let valid = match requested {
        0 => ok_quick,
        1 => ok_free,
        _ => true,
    };
    app.mode = requested;
    match action {
        "scan" => {
            if !valid {
                app.mode = if ok_quick { 0 } else { 2 };
                app.error_modal(
                    "操作未完成",
                    "实际读取后发现此扫描方式不可用，已更新扫描设置，请重新选择。",
                );
            } else {
                begin_scan_job(app, core::MODES[requested].to_string(), false);
            }
        }
        "options" => {
            if !valid {
                app.mode = if ok_quick { 0 } else { 2 };
                app.error_modal(
                    "操作未完成",
                    "实际读取后发现此扫描方式不可用，已更新扫描设置，请重新选择。",
                );
            } else {
                open_scope_modal(app);
            }
        }
        "discover" => open_discover_modal(app),
        "image_copy" => open_image_choice(app),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// 首页动作
// ---------------------------------------------------------------------------

pub fn home_action(app: &mut App, action: &str) {
    if app.busy() {
        return;
    }
    match action {
        "health" => open_health(app),
        "refresh" => refresh_devices_keep(app),
        "image" => open_image_picker(app),
        "cancel_pending" => {
            app.pending_session = None;
            app.toast(Tone::Info, "已取消载入会话");
        }
        "load" => {
            // 选择文件后，finish_pick 会在替换当前会话前确认未保存状态。
            choose_session_file(app, app.session.is_some());
        }
        "containers" => {
            if app.session.is_none() {
                app.toast(Tone::Warning, "请先打开来源");
            } else {
                open_container_modal(app);
            }
        }
        "image_copy" | "inspect" | "scan" | "options" | "discover" => {
            let discover_first = app
                .scenario
                .and_then(|i| core::scenarios::ALL.get(i).copied())
                .is_some_and(|s| {
                    matches!(
                        s,
                        core::scenarios::Scenario::Reinstalled | core::scenarios::Scenario::Lost
                    )
                });
            let action = if action == "scan" && discover_first {
                "discover"
            } else {
                action
            };
            if app.session.is_none() {
                let Some(i) = app.device_sel else {
                    app.toast(Tone::Warning, "请先选择左侧的磁盘、分区或镜像");
                    return;
                };
                let after = match action {
                    "scan" => OpenAfter::StartScan {
                        mode: core::MODES[app.mode.min(2)].to_string(),
                    },
                    other => OpenAfter::Continue(other.to_string()),
                };
                open_device_confirm(app, i, after);
                return;
            }
            let requested = app.mode.min(2);
            match action {
                "scan" => after_open_continue(app, "scan", requested),
                "options" => after_open_continue(app, "options", requested),
                "discover" => open_discover_modal(app),
                "image_copy" => open_image_choice(app),
                "inspect" => {}
                _ => {}
            }
        }
        "raid" => {
            app.verify.active = false;
            app.raid_open = true;
            app.raid = RaidState::new();
        }
        "restart" => {
            app.open_modal(ModalKind::Confirm(ConfirmDialog {
                title: "从头重扫？".into(),
                body: "将重置此方式的断点和补扫记录，已找到的文件会保留。".into(),
                confirm: "从头重扫".into(),
                cancel: "取消".into(),
                tone: Tone::Warning,
                icon: Icon::Refresh,
                require_check: None,
                checked: false,
                action: ConfirmAction::ScanMode {
                    mode: core::MODES[app.mode.min(2)].into(),
                    restart: true,
                },
            }));
        }
        _ => {}
    }
}

fn refresh_devices_keep(app: &mut App) {
    // 枚举顺序会随热插拔变化，按路径和容量重新定位，不能复用旧行号。
    let selected = app
        .device_sel
        .and_then(|i| app.devices.get(i))
        .map(|v| (PathBuf::from(field(v, "path")), number(v, "size")));
    let active = app
        .session
        .as_ref()
        .filter(|s| s.src.raw && !matches!(s.src.file, core::disk::Disk::Array(_)))
        .map(|s| (s.src.path.clone(), s.src.size));
    if !app.refresh_devices() {
        return;
    }
    let opened = active.is_some();
    if let Some((path, size)) = active.or(selected) {
        app.device_sel = app
            .devices
            .iter()
            .position(|v| Path::new(field(v, "path")) == path && number(v, "size") == size);
        if opened && app.device_sel.is_none() {
            app.error_modal(
                "操作未完成",
                "当前设备已断开，请保存需要的会话后重新选择来源。",
            );
            return;
        }
    }
    app.toast(
        Tone::Info,
        format!("已刷新，发现 {} 个设备与分区", app.devices.len()),
    );
}

// ---------------------------------------------------------------------------
// 会话扫描任务
// ---------------------------------------------------------------------------

pub(crate) fn start_session_op(app: &mut App, op: SessionOp) {
    if app.busy() || app.license_required {
        return;
    }
    let Some(s) = app.session.as_ref() else {
        return;
    };
    let (meta, _) = op_meta(app, s, &op);
    let live_request = match &op {
        SessionOp::Scan { mode, restart } => Some((mode.clone(), *restart, false)),
        SessionOp::NextBatch => Some((s.mode.clone(), false, true)),
        _ => None,
    };
    if let Some((mode, restart, next_batch)) = live_request {
        let (tx, rx) = mpsc::channel();
        let ctx = app.ctx.clone();
        let result_op = SessionOp::Scan {
            mode: mode.clone(),
            restart,
        };
        core::reset_control();
        let result = core::live::LiveScan::start_job(
            &mut app.session,
            mode,
            restart,
            next_batch,
            move |session, result| {
                let _ = tx.send(JobDone::Session {
                    session,
                    op: result_op,
                    result,
                });
                ctx.request_repaint();
            },
        );
        match result {
            Ok(handle) => {
                if next_batch {
                    app.tree.clear();
                    app.lookup_checked = true;
                    app.toast(Tone::Info, "本批已保存，正在准备下一批");
                }
                register_job(app, meta, rx, Some(handle));
            }
            Err(e) => app.error_with_event("无法启动扫描", e),
        }
        return;
    }
    let work = op.clone();
    spawn_session(
        app,
        meta,
        move |s| match &work {
            SessionOp::Scan { .. } | SessionOp::NextBatch => unreachable!(),
            SessionOp::Names { manual, .. } => s.names(*manual),
            SessionOp::Review => s.review_for_ui(),
            SessionOp::Fragments => s.fragments(),
            SessionOp::Assess => s.assess(),
            SessionOp::Save { path, .. } => {
                let parent = path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                let target = s.src.output(parent, false)?;
                s.save_with_control(&target, path, core::running)
            }
            SessionOp::Load { path, partial } => s.load(path, *partial),
        },
        move |session, result| JobDone::Session {
            session,
            op,
            result,
        },
    );
}

fn op_meta(app: &App, s: &Session, op: &SessionOp) -> (JobMeta, String) {
    let detail = s.src.paths().replace('\n', "   ·   ");
    let meta = match op {
        SessionOp::Scan { mode, .. } => {
            JobMeta::new(mode_label(mode), detail.clone(), JobVisual::Scan)
                .pause()
                .cancel("停止并查看结果")
                .lookup(mode != "quick" && !s.volumes().is_empty())
        }
        SessionOp::Names { manual, .. } => {
            let mut m = JobMeta::new(
                if *manual {
                    "补找原名与目录"
                } else {
                    "补找原名"
                },
                detail.clone(),
                JobVisual::Generic,
            )
            .pause()
            .cancel("直接查看结果");
            m.lookup_allowed = false;
            m
        }
        SessionOp::Review => JobMeta::new("补扫受限区域", detail.clone(), JobVisual::Scan)
            .pause()
            .cancel("停止"),
        SessionOp::Fragments => {
            let cont = s
                .points
                .get("deep")
                .is_some_and(|p| p.fragment_position.is_some());
            JobMeta::new(
                if cont {
                    "继续查找碎片与视频"
                } else {
                    "查找可重组的碎片"
                },
                detail.clone(),
                JobVisual::Scan,
            )
            .pause()
            .cancel("停止")
        }
        SessionOp::NextBatch => JobMeta::new("继续下一批", detail.clone(), JobVisual::Scan)
            .pause()
            .cancel("停止并查看结果"),
        SessionOp::Assess => JobMeta::new("检查文件结构", detail.clone(), JobVisual::Generic)
            .pause()
            .cancel("停止"),
        SessionOp::Save { path, .. } => {
            JobMeta::new("保存会话", path.display().to_string(), JobVisual::Generic).cancel("停止")
        }
        SessionOp::Load { path, .. } => JobMeta::new(
            "校验并载入会话",
            path.display().to_string(),
            JobVisual::Generic,
        )
        .cancel("停止"),
    };
    let _ = app;
    (meta, detail)
}

pub(crate) fn begin_next_batch(app: &mut App, saved: PathBuf, free: Option<u64>) {
    if app.busy() || app.session.is_none() {
        return;
    }
    if let Some(free) = free.filter(|&v| v < 128 * 1024 * 1024) {
        app.open_modal(ModalKind::Confirm(ConfirmDialog {
            title: "当前可用内存较低".into(),
            body: format!("本批已保存至 {}。当前可用内存 {}，下一批至少需要 128 MiB。返回后仍可查看本批结果。",saved.display(),human(free)),
            confirm: "重新检查".into(),
            cancel: "返回".into(),
            tone: Tone::Warning,
            icon: Icon::AlertTriangle,
            require_check: None,
            checked: false,
            action: ConfirmAction::NextBatch(saved),
        }));
        return;
    }
    start_session_op(app, SessionOp::NextBatch);
}

pub(crate) fn begin_scan_job(app: &mut App, mode: String, restart: bool) {
    if app.busy() || app.session.is_none() {
        return;
    }
    if let Some(free) = available().filter(|&v| v < 128 * 1024 * 1024) {
        app.open_modal(ModalKind::Confirm(ConfirmDialog {
            title: "当前可用内存较低".into(),
            body: format!(
                "剩余 {}，启动扫描至少需要 128 MiB。请先关闭其他应用，再重新检查。",
                human(free)
            ),
            confirm: "重新检查".into(),
            cancel: "返回".into(),
            tone: Tone::Warning,
            icon: Icon::AlertTriangle,
            require_check: None,
            checked: false,
            action: ConfirmAction::ScanMode { mode, restart },
        }));
        return;
    }
    if let Some(i) = app
        .scenario
        .and_then(|i| core::scenarios::ALL.get(i).copied())
    {
        let (fs, quick, free) = crate::pages::scenario_caps(app);
        let preset = core::scenarios::preset(i, &fs, quick, free);
        // 预设只用于首次扫描，显式配置和已保存的断点范围优先。
        if preset.mode == mode
            && !preset.scope.is_default()
            && app
                .session
                .as_ref()
                .is_some_and(|s| !s.points.contains_key(&mode))
        {
            if let Some(s) = app.session.as_mut() {
                if let Err(e) = s.configure(&mode, preset.scope.clone()) {
                    app.error(e);
                    return;
                }
                s.mode = mode.clone();
            }
        }
    }
    if !app.has_scan || app.preferred != 0 {
        app.tree.prefer(app.preferred);
    }
    app.list.page = 0;
    app.list.focus = None;
    app.clear_preview();
    app.lookup_checked = true;
    start_session_op(app, SessionOp::Scan { mode, restart });
}

pub fn start_names(app: &mut App, manual: bool) {
    if app.session.is_none() || app.busy() {
        return;
    }
    let can = app
        .session
        .as_ref()
        .is_some_and(|s| !s.volumes().is_empty());
    if !can {
        app.toast(Tone::Warning, "未识别到支持原名查找的目录结构");
        return;
    }
    start_session_op(
        app,
        SessionOp::Names {
            manual,
            auto: false,
        },
    );
}

pub fn list_action(app: &mut App, act: ListAct) {
    if app.busy() && !matches!(act, ListAct::Filters) {
        return;
    }
    match act {
        ListAct::Resume => {
            if let Some(s) = &app.session {
                let mode = s.mode.clone();
                begin_scan_job(app, mode, false);
            }
        }
        ListAct::Restart => {
            if let Some(s) = &app.session {
                let mode = s.mode.clone();
                app.open_modal(ModalKind::Confirm(ConfirmDialog {
                    title: "从头重扫？".into(),
                    body: "将重置此方式的断点和补扫记录，已找到的文件会保留。".into(),
                    confirm: "从头重扫".into(),
                    cancel: "取消".into(),
                    tone: Tone::Warning,
                    icon: Icon::Refresh,
                    require_check: None,
                    checked: false,
                    action: ConfirmAction::ScanMode {
                        mode,
                        restart: true,
                    },
                }));
            }
        }
        ListAct::Review => {
            let pending = app
                .session
                .as_ref()
                .is_some_and(|s| s.points.values().any(|p| p.reviewed < p.regions.len()));
            if pending {
                start_session_op(app, SessionOp::Review);
            } else {
                app.toast(Tone::Info, "没有待补扫的受限区域");
            }
        }
        ListAct::Fragments => {
            if app
                .session
                .as_ref()
                .and_then(Session::fragment_action)
                .is_none()
            {
                return;
            }
            start_session_op(app, SessionOp::Fragments);
        }
        ListAct::AppendScan => {
            if app.session.is_none() {
                return;
            }
            app.in_results = false;
            app.verify.active = false;
            app.raid_open = false;
        }
        ListAct::SaveSession => {
            if app.wps_mode() {
                app.toast(Tone::Warning, "WPS 版本请直接另存副本");
                return;
            }
            open_picker(
                app,
                PickMode::save_file(
                    "保存扫描会话",
                    &format!("辑佚_{}.jiyi", core::now()),
                    "jiyi",
                ),
                PickPurpose::SaveSession {
                    then_next_batch: false,
                },
            );
        }
        ListAct::LoadSession => choose_session_file(app, true),
        ListAct::ChangeSource => guard_unsaved(
            app,
            "结果保存在内存。离开会释放当前列表和断点，请先保存需要的会话或恢复文件。",
            ConfirmAction::Home,
        ),
        ListAct::Tools => open_tools(app),
        ListAct::Filters => open_filters(app),
        ListAct::TreeMode(i) => {
            let scope = app.result_scope();
            if i == 1 {
                app.tree.directory();
            } else {
                if app.tree.folders {
                    app.list.filter.ext.clear();
                }
                app.tree.clear();
            }
            // 原目录根节点只接收完整路径，按当前范围重新选中对应的分支。
            app.set_result_scope(scope);
        }
        ListAct::ToggleRow(id) => {
            if let Some(hit) = app.session.as_mut().and_then(|s| s.index.rows.get_mut(id)) {
                hit.selected = u8::from(hit.selected == 0);
                app.selection_changed();
            }
        }
        ListAct::FocusRow(id) => app.focus_hit(id),
        ListAct::SelectAllFiltered => {
            if let Some(s) = app.session.as_mut() {
                for &i in &app.list.ids {
                    if let Some(h) = s.index.rows.get_mut(i) {
                        h.selected = 1;
                    }
                }
                app.selection_changed();
            }
        }
        ListAct::ClearSelection => {
            if let Some(s) = app.session.as_mut() {
                for h in &mut s.index.rows {
                    h.selected = 0;
                }
                app.selection_changed();
            }
        }
        ListAct::PagePrev => {
            app.list.page = app.list.page.saturating_sub(1);
        }
        ListAct::PageNext => {
            let max = app.list.ids.len().div_ceil(PAGE_SIZE).max(1);
            if app.list.page + 1 < max {
                app.list.page += 1;
            }
        }
        ListAct::Alias => {
            if let Some(hit) = app.list.focus {
                if let Some(h) = app.session.as_ref().and_then(|s| s.index.rows.get(hit)) {
                    if !h.alternates.is_empty() {
                        app.open_modal(ModalKind::Alias(AliasDialog {
                            hit,
                            options: h.alternates.clone(),
                            selected: 0,
                        }));
                    }
                }
            }
        }
        ListAct::Related => {
            if let Some(hit) = app.list.focus {
                open_related_choice(app, hit);
            } else {
                app.toast(Tone::Info, "请先选择一个文件");
            }
        }
        ListAct::SaveSingle => {
            if let Some(hit) = app.list.focus {
                save_single(app, false, hit);
            }
        }
        ListAct::Recover => start_export_flow(app, false),
        ListAct::Report => {
            if app.wps_mode() {
                app.toast(
                    Tone::Warning,
                    "WPS 备份页不提供扫描报告，请使用恢复工具或另存副本",
                );
                return;
            }
            start_export_flow(app, true);
        }
        ListAct::Assess => {
            if app.session.is_none() {
                return;
            }
            if available().is_some_and(|v| v < 128 * 1024 * 1024) {
                app.open_modal(ModalKind::Confirm(ConfirmDialog {
                    title: "当前可用内存较低".into(),
                    body: "检查文件结构至少需要 128 MiB 可用内存。请关闭其他应用后重试。".into(),
                    confirm: "重新检查".into(),
                    cancel: "返回".into(),
                    tone: Tone::Warning,
                    icon: Icon::AlertTriangle,
                    require_check: None,
                    checked: false,
                    action: ConfirmAction::Assess,
                }));
                return;
            }
            start_session_op(app, SessionOp::Assess);
        }
        ListAct::Batch => {
            if app.wps_mode() {
                return;
            }
            open_picker(
                app,
                PickMode::save_file(
                    "保存本批会话",
                    &format!("辑佚_{}.jiyi", core::now()),
                    "jiyi",
                ),
                PickPurpose::SaveSession {
                    then_next_batch: true,
                },
            );
        }
    }
}

pub fn tree_choose(app: &mut App, i: usize) {
    if app.busy() {
        return;
    }
    app.tree.choose(i);
    app.list.page = 0;
    app.list.dirty = true;
}

pub fn tree_toggle(app: &mut App, i: usize) {
    if app.busy() {
        return;
    }
    let changed = {
        let tree = &mut app.tree;
        match app.session.as_mut() {
            Some(s) => tree.toggle(s, i),
            None => false,
        }
    };
    if changed {
        app.selection_changed();
        app.recompute_list();
        let visible = app.session.as_ref().map_or(0, |s| {
            app.list
                .ids
                .iter()
                .filter(|&&i| s.index.rows[i].selected == 1)
                .count()
        });
        let hidden = app.list.checked.saturating_sub(visible);
        if hidden > 0 {
            app.toast(
                Tone::Info,
                format!(
                    "已勾选 {} 项，其中 {hidden} 项在当前筛选范围外",
                    app.list.checked
                ),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// WPS 动作
// ---------------------------------------------------------------------------

pub(crate) fn default_wps_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join(".local/share/Kingsoft/office6/data/backup/")
}

pub fn start_wps_default(app: &mut App) {
    let dir = default_wps_dir();
    if dir.is_dir() {
        begin_wps_load(app, dir);
    } else {
        open_picker(
            app,
            PickMode::folder(
                "选择 WPS 备份目录",
                &std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("/")),
            ),
            PickPurpose::WpsFolder,
        );
    }
}

pub fn begin_wps_load(app: &mut App, path: PathBuf) {
    let detail = path.display().to_string();
    spawn(
        app,
        JobMeta::new("查找 WPS 备份", detail, JobVisual::Generic).cancel("停止"),
        move || JobDone::Wps {
            result: wps::inventory(&path),
        },
    );
}

pub fn wps_action(app: &mut App, act: WpsAct) {
    if app.busy() {
        return;
    }
    match act {
        WpsAct::Local => {
            guard_unsaved(
                app,
                "结果保存在内存。离开会释放当前列表和断点，请先保存需要的副本。",
                ConfirmAction::WpsDefault,
            );
        }
        WpsAct::Folder => {
            let start = app
                .session
                .as_ref()
                .map(|s| s.src.path.clone())
                .unwrap_or_else(default_wps_dir);
            let start = if start.is_dir() {
                start
            } else {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("/"))
            };
            open_picker(
                app,
                PickMode::folder("选择 WPS 备份目录", &start),
                PickPurpose::WpsFolder,
            );
        }
        WpsAct::Reload => {
            let path = app
                .session
                .as_ref()
                .map(|s| s.src.path.clone())
                .filter(|p| p.is_dir())
                .unwrap_or_else(default_wps_dir);
            if path.is_dir() {
                guard_unsaved(
                    app,
                    "重新查找会替换当前列表和勾选。",
                    ConfirmAction::WpsFolder(path),
                );
            } else {
                guard_unsaved(
                    app,
                    "重新查找会替换当前列表和勾选。",
                    ConfirmAction::WpsDefault,
                );
            }
        }
        WpsAct::Same => {
            let key = if app.list.same.is_some() {
                None
            } else {
                app.list.focus.and_then(|i| app.wps_keys.get(i).cloned())
            };
            app.reset_filters();
            app.list.same = key;
            app.list.dirty = true;
        }
        WpsAct::Compare => compare_selected(app),
        WpsAct::Latest => {
            let mut found = HashSet::new();
            let ids = app.list.ids.clone();
            let keys = app.wps_keys.clone();
            if let Some(s) = app.session.as_mut() {
                for &i in &ids {
                    let Some(key) = keys.get(i) else {
                        continue;
                    };
                    if let Some(h) = s.index.rows.get_mut(i) {
                        h.selected = u8::from(found.insert(key));
                    }
                }
            }
            app.unsaved = true;
            app.list.dirty = true;
        }
    }
}

fn compare_selected(app: &mut App) {
    let selected: Vec<usize> = match &app.session {
        Some(s) => s
            .index
            .rows
            .iter()
            .enumerate()
            .filter(|(_, h)| h.selected != 0)
            .map(|(i, _)| i)
            .collect(),
        None => Vec::new(),
    };
    if selected.len() != 2 || !app.wps_mode() {
        app.toast(Tone::Warning, "请勾选两份备份");
        return;
    }
    let (a, b) = (selected[0], selected[1]);
    spawn_session(
        app,
        JobMeta::new("对比备份文字", "比对所选备份", JobVisual::Generic),
        move |s| ops::compare_backups(s, a, b),
        |session, result| JobDone::Compare { session, result },
    );
}

// ---------------------------------------------------------------------------
// 校验动作
// ---------------------------------------------------------------------------

pub fn verify_action(app: &mut App, act: VerifyAct) {
    if app.busy() {
        return;
    }
    match act {
        VerifyAct::Back => {
            app.verify.active = false;
        }
        VerifyAct::PickFolder => {
            open_picker(
                app,
                PickMode::folder(
                    "选择恢复目录",
                    &std::env::var_os("HOME")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("/")),
                ),
                PickPurpose::VerifyDir,
            );
        }
        VerifyAct::PickFile => {
            let mut mode = PickMode::open_file("选择恢复清单", "恢复清单 manifest.json");
            mode.exts = vec!["json".into()];
            open_picker(app, mode, PickPurpose::VerifyFile);
        }
        VerifyAct::Start => {
            let (Some(path), Some(plan)) = (app.verify.path.clone(), app.verify.plan) else {
                return;
            };
            start_verify_run(app, path, plan);
        }
        VerifyAct::OpenDir(dir) => app.open_directory(dir),
    }
}

pub fn start_verify_load(app: &mut App, path: PathBuf) {
    let path = if path.is_dir() {
        path.join("manifest.json")
    } else {
        path
    };
    let detail = path.display().to_string();
    let p2 = path.clone();
    spawn(
        app,
        JobMeta::new("读取恢复清单", detail, JobVisual::Generic),
        move || {
            let result = verify::inspect(&p2);
            JobDone::VerifyLoad { result, path: p2 }
        },
    );
}

fn start_verify_run(app: &mut App, path: PathBuf, plan: Plan) {
    app.verify.running = true;
    app.verify.message = None;
    app.verify.focus = None;
    app.verify.page = 0;
    let detail = path.display().to_string();
    let p2 = path.clone();
    spawn(
        app,
        JobMeta::new("校验恢复结果", detail, JobVisual::Verify).cancel("停止"),
        move || {
            let mut report = Report::default();
            let result = report.run(&p2, plan).map(|_| report);
            JobDone::Verify {
                result,
                path: p2,
                plan,
            }
        },
    );
}

// ---------------------------------------------------------------------------
// 图片、导出、会话保存/载入、镜像
// ---------------------------------------------------------------------------

pub fn choose_rebuild_dir(app: &mut App, index: usize) {
    let start = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    open_picker(
        app,
        PickMode::folder("选择重建视频保存位置，推荐另一块物理磁盘", &start),
        PickPurpose::RebuildDir(index),
    );
}

fn begin_rebuild(app: &mut App, target: core::Target, index: usize) {
    spawn_session(
        app,
        JobMeta::new(
            "重建视频并回读核对",
            target.dir.display().to_string(),
            JobVisual::Generic,
        )
        .cancel("停止"),
        move |s| files::rebuild_video(s, &target, index, None, None),
        |session, result| JobDone::Rebuild { session, result },
    );
}

pub fn start_export_flow(app: &mut App, report_only: bool) {
    if app.session.is_none() {
        return;
    }
    if !report_only && app.list.checked == 0 {
        app.toast(
            Tone::Warning,
            if app.wps_mode() {
                "请先勾选要另存的版本"
            } else {
                "请先勾选待恢复文件"
            },
        );
        return;
    }
    open_picker(
        app,
        PickMode::folder(
            if report_only {
                "选择报告保存位置，推荐另一块物理磁盘"
            } else if app.wps_mode() {
                "选择备份目录之外的保存位置"
            } else {
                "选择保存位置，推荐另一块物理磁盘"
            },
            &std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/")),
        ),
        PickPurpose::ExportDir {
            report_only,
            streams: app.streams,
        },
    );
}

fn begin_export(app: &mut App, target: core::Target, report_only: bool, streams: bool) {
    let Some(main) = app.session.as_ref() else {
        restore_single(app);
        return;
    };
    // 选择目录和确认同盘风险时保留原扫描来源。启动任务前再校验备份目录并移交会话。
    let target = if let Some(single) = app.single_export.as_mut().filter(|s| s.external) {
        let Some(backup) = app.related_external.as_ref() else {
            restore_single(app);
            app.toast(Tone::Warning, "外部备份已关闭，请重新查找");
            return;
        };
        let checked = ops::prepare_target(&backup.src, &target.dir, false).and_then(|dest| {
            target.check(&main.src)?;
            Ok(dest)
        });
        let dest = match checked {
            Ok(dest) => dest,
            Err(e) => {
                restore_single(app);
                app.error(e);
                return;
            }
        };
        single.main_session = std::mem::replace(&mut app.session, app.related_external.take());
        dest
    } else {
        target
    };
    let wps_mode = app.wps_mode();
    let dir = target.dir.display().to_string();
    let dest = target.dir.clone();
    let title = if report_only {
        "导出报告"
    } else if wps_mode {
        "另存勾选版本"
    } else {
        "恢复并回读副本"
    };
    let streams = streams && !report_only;
    spawn_session(
        app,
        JobMeta::new(title, dir, JobVisual::Export).cancel("停止"),
        move |s| files::export(s, &target, report_only, streams),
        move |session, result| JobDone::Export {
            session,
            result,
            report_only,
            dest,
            streams,
        },
    );
}

pub fn restore_single(app: &mut App) {
    let Some(se) = app.single_export.take() else {
        return;
    };
    if let Some(main) = se.main_session {
        app.related_external = app.session.replace(main);
    }
    let source = if se.external {
        app.related_external.as_mut()
    } else {
        app.session.as_mut()
    };
    if let Some(s) = source {
        for (h, v) in s.index.rows.iter_mut().zip(se.selection) {
            h.selected = v;
        }
    }
    app.list.dirty = true;
}

pub fn save_single(app: &mut App, external: bool, index: usize) {
    if app.busy() || app.license_required || app.single_export.is_some() || app.session.is_none() {
        return;
    }
    let source = if external {
        app.related_external.as_mut()
    } else {
        app.session.as_mut()
    };
    let Some(s) = source else {
        app.toast(Tone::Warning, "外部备份已关闭，请重新查找");
        return;
    };
    if index >= s.index.rows.len() {
        app.toast(Tone::Warning, "相关版本不存在，请重新查找");
        return;
    }
    let selection = s.index.rows.iter().map(|h| h.selected).collect();
    for (i, h) in s.index.rows.iter_mut().enumerate() {
        h.selected = u8::from(i == index);
    }
    app.single_export = Some(SingleExport {
        external,
        selection,
        main_session: None,
    });
    app.close_modal();
    open_picker(
        app,
        PickMode::folder(
            "选择保存位置，推荐另一块物理磁盘",
            &std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/")),
        ),
        PickPurpose::ExportDir {
            report_only: false,
            streams: false,
        },
    );
}

fn begin_save_session(app: &mut App, _target: core::Target, path: PathBuf, then_next_batch: bool) {
    start_session_op(
        app,
        SessionOp::Save {
            path,
            then_next_batch,
        },
    );
}

fn begin_image(app: &mut App, target: core::Target, rescue: bool, resume: Option<PathBuf>) {
    let dir = target.dir.display().to_string();
    spawn_session(
        app,
        JobMeta::new("制作并回读镜像", dir, JobVisual::Image).cancel("停止"),
        move |s| imaging::image(&mut s.src, &target, rescue, resume.as_deref()),
        move |session, result| JobDone::Image {
            session,
            result,
            rescue,
        },
    );
}

pub fn open_image_choice(app: &mut App) {
    if app.session.is_none() {
        return;
    }
    if app
        .session
        .as_ref()
        .is_some_and(|s| s.src.partial.is_some())
    {
        app.toast(Tone::Warning, "请从原始来源制作镜像");
        return;
    }
    app.open_modal(ModalKind::ImageChoice);
}

pub fn choose_session_file(app: &mut App, _replace: bool) {
    let mut mode = PickMode::open_file("打开扫描会话", "扫描会话 .jiyi");
    mode.exts = vec!["jiyi".into()];
    open_picker(app, mode, PickPurpose::LoadSession);
}

// ---------------------------------------------------------------------------
// 文件选择收尾
// ---------------------------------------------------------------------------

fn confirm_target(app: &mut App, target: core::Target, purpose: TargetPurpose) {
    app.open_modal(ModalKind::Confirm(ConfirmDialog {
        title: "确认写入位置".into(),
        body: format!("{}。建议改用另一块物理磁盘。", target.risk),
        confirm: "仅本次继续".into(),
        cancel: "返回".into(),
        tone: Tone::Warning,
        icon: Icon::AlertTriangle,
        require_check: Some("我已知晓写入可能永久覆盖待恢复数据".into()),
        checked: false,
        action: ConfirmAction::ExportRisk { target, purpose },
    }));
}

pub fn finish_pick(app: &mut App, purpose: PickPurpose, path: Option<PathBuf>) {
    let Some(path) = path else {
        // 取消：若处于单版本另存，恢复现场
        restore_single(app);
        return;
    };
    match purpose {
        PickPurpose::OpenImage => {
            let after = app
                .pending_session
                .clone()
                .map(OpenAfter::LoadSession)
                .unwrap_or(OpenAfter::None);
            open_path_as_source(app, path, after);
        }
        PickPurpose::LoadSession => {
            if app.session.is_none() {
                app.pending_session = Some(path.clone());
                app.toast(Tone::Info, "已选择会话，请选择对应来源（设备、镜像或阵列）");
                if let Some(i) = app.device_sel {
                    open_device_confirm(app, i, OpenAfter::LoadSession(path));
                }
            } else if app.unsaved && app.session.is_some() {
                app.open_modal(ModalKind::Confirm(ConfirmDialog {
                    title: "载入会话".into(),
                    body: "载入成功后将替换当前结果，请先保存需要的会话。".into(),
                    confirm: "继续".into(),
                    cancel: "返回".into(),
                    tone: Tone::Warning,
                    icon: Icon::AlertTriangle,
                    require_check: None,
                    checked: false,
                    action: ConfirmAction::LoadSessionNow(path),
                }));
            } else {
                start_session_op(
                    app,
                    SessionOp::Load {
                        path,
                        partial: false,
                    },
                );
            }
        }
        PickPurpose::SaveSession { then_next_batch } => {
            let mut file = path;
            if file.extension().is_none() {
                file.set_extension("jiyi");
            }
            if file.symlink_metadata().is_ok() {
                app.error_modal("操作未完成", "请选择未使用的新会话文件名");
                return;
            }
            let parent = file
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."))
                .to_path_buf();
            let Some(src) = app.session.as_ref().map(|s| &s.src) else {
                return;
            };
            match ops::prepare_target(src, &parent, false) {
                Ok(t) if t.risk.is_empty() => {
                    begin_save_session(app, t, file, then_next_batch);
                }
                Ok(t) => confirm_target(
                    app,
                    t,
                    TargetPurpose::SaveSession {
                        file,
                        then_next_batch,
                    },
                ),
                Err(e) => app.error(e),
            }
        }
        PickPurpose::WpsFolder => guard_unsaved(
            app,
            "打开备份目录会替换当前结果和勾选。请先保存需要的文件。",
            ConfirmAction::WpsFolder(path),
        ),
        PickPurpose::ExportDir {
            report_only,
            streams,
        } => {
            let Some(src) = app.session.as_ref().map(|s| &s.src) else {
                return;
            };
            match ops::prepare_target(src, &path, false) {
                Ok(t) if t.risk.is_empty() => begin_export(app, t, report_only, streams),
                Ok(t) => confirm_target(
                    app,
                    t,
                    TargetPurpose::Export {
                        report_only,
                        streams,
                    },
                ),
                Err(e) => {
                    restore_single(app);
                    app.error(e);
                }
            }
        }
        PickPurpose::RebuildDir(index) => {
            let Some(session) = &app.session else {
                return;
            };
            match ops::prepare_target(&session.src, &path, false) {
                Ok(t) if t.risk.is_empty() => begin_rebuild(app, t, index),
                Ok(t) => confirm_target(app, t, TargetPurpose::Rebuild(index)),
                Err(e) => app.error(e),
            }
        }
        PickPurpose::ImageDir { rescue, resume } => {
            let Some(src) = app.session.as_ref().map(|s| &s.src) else {
                return;
            };
            match ops::prepare_target(src, &path, true) {
                Ok(t) if t.risk.is_empty() => begin_image(app, t, rescue, resume),
                Ok(t) => confirm_target(app, t, TargetPurpose::Image { rescue, resume }),
                Err(e) => app.error(e),
            }
        }
        PickPurpose::VerifyDir | PickPurpose::VerifyFile => start_verify_load(app, path),
        PickPurpose::LogSave => export_logs_to(app, path),
        PickPurpose::HealthMap => start_gap_map(app, path),
        PickPurpose::ResumeMap => {
            open_picker(
                app,
                PickMode::folder(
                    "选择另一块磁盘上的目标文件夹",
                    &std::env::var_os("HOME")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("/")),
                ),
                PickPurpose::ImageDir {
                    rescue: true,
                    resume: Some(path),
                },
            );
        }
        PickPurpose::RaidImage => raid_add_path(app, path),
        PickPurpose::RelatedBackup { reference } => start_related_external(app, reference, path),
        PickPurpose::SaveVersionDir => {}
    }
}

// ---------------------------------------------------------------------------
// 导出日志
// ---------------------------------------------------------------------------

pub fn export_logs(app: &mut App) {
    if app.logs.is_empty() {
        app.toast(Tone::Info, "当前没有日志可导出");
        return;
    }
    open_picker(
        app,
        PickMode::save_file(
            "保存运行日志",
            &format!("辑佚运行日志-{}.log", core::now()),
            "log",
        ),
        PickPurpose::LogSave,
    );
}

fn export_logs_to(app: &mut App, path: PathBuf) {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let canon = parent
        .canonicalize()
        .unwrap_or_else(|_| parent.to_path_buf());
    if core::persistent(&canon).is_err() {
        app.error_modal("操作未完成", "临时工作区退出时将被清理，请选择其他位置。");
        return;
    }
    if let Some(s) = app.session.as_ref() {
        match s.src.output(&canon, false) {
            Ok(t) if t.risk.is_empty() => {}
            Ok(t) => {
                app.open_modal(ModalKind::Confirm(ConfirmDialog {
                    title: "确认日志保存位置".into(),
                    body: format!(
                        "{}。即使日志文件很小，写入也可能影响仍可恢复的数据；建议改存到另一块物理磁盘或只读介质。",
                        t.risk
                    ),
                    confirm: "仅本次继续".into(),
                    cancel: "返回".into(),
                    tone: Tone::Warning,
                    icon: Icon::AlertTriangle,
                    require_check: Some("我已知晓写入可能影响待恢复数据".into()),
                    checked: false,
                    action: ConfirmAction::LogExport { path },
                }));
                return;
            }
            Err(e) => {
                app.error(e);
                return;
            }
        }
    }
    write_logs(app, &path);
}

fn write_logs(app: &mut App, path: &Path) {
    let content = app
        .logs
        .iter()
        .map(|e| e.line())
        .collect::<Vec<_>>()
        .join("\n");
    let result = files::atomic_new(path, |f| {
        use std::io::Write;
        Ok(f.write_all(content.as_bytes())?)
    });
    match result {
        Ok(()) => {
            app.toast(Tone::Success, format!("日志已导出至 {}", path.display()));
            app.log(LogLevel::Info, "导出日志", "完成");
        }
        Err(e) => app.error(e),
    }
}

// ---------------------------------------------------------------------------
// 健康检查
// ---------------------------------------------------------------------------

pub fn start_health(app: &mut App, path: PathBuf) {
    let detail = format!("{}  ·  SMART", path.display());
    spawn(
        app,
        JobMeta::new("读取 SMART", detail, JobVisual::Generic).cancel("停止"),
        move || JobDone::Health {
            result: core::source::smart(&path),
        },
    );
}

// ---------------------------------------------------------------------------
// RAID 组合
// ---------------------------------------------------------------------------

pub fn raid_add_picker(app: &mut App) {
    let mut mode = PickMode::open_file("添加成员镜像", "选择阵列成员镜像");
    mode.exts = vec![
        "img".into(),
        "raw".into(),
        "dd".into(),
        "bin".into(),
        "vhd".into(),
        "vhdx".into(),
        "vdi".into(),
        "vmdk".into(),
    ];
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    for sub in ["Downloads", "Desktop", "Documents"] {
        let p = home.join(sub);
        if p.is_dir() {
            mode.start = p;
            break;
        }
    }
    open_picker(app, mode, PickPurpose::RaidImage);
}

pub fn raid_device_picker(app: &mut App) {
    app.open_modal(ModalKind::DevicePick(Box::new(
        crate::dialogs::DevicePickDialog {
            purpose: crate::dialogs::DevicePurpose::RaidDevice,
            selected: None,
        },
    )));
}

pub fn raid_add_path(app: &mut App, path: PathBuf) {
    if app.raid.paths.len() >= 32 {
        app.toast(Tone::Warning, "阵列最多 32 个位置");
        return;
    }
    if app.raid.paths.contains(&path) {
        app.toast(Tone::Warning, "该成员已添加");
        return;
    }
    app.raid.paths.push(path);
}

pub fn raid_missing(app: &mut App) {
    if app.raid.paths.len() >= 32 {
        app.toast(Tone::Warning, "阵列最多 32 个位置");
        return;
    }
    app.raid.paths.push(PathBuf::from("-"));
}

pub fn raid_edit(app: &mut App, i: usize, k: usize) {
    let n = app.raid.paths.len();
    match k {
        0 if i > 0 && i < n => app.raid.paths.swap(i, i - 1),
        1 if i + 1 < n => app.raid.paths.swap(i, i + 1),
        2 if i < n => {
            app.raid.paths.remove(i);
        }
        _ => {}
    }
}

pub fn raid_assemble(app: &mut App) {
    let opts = match app.raid.options() {
        Ok(o) => o,
        Err(e) => {
            app.error(e);
            return;
        }
    };
    if opts.device {
        app.open_modal(ModalKind::Confirm(ConfirmDialog {
            title: "确认只读访问阵列".into(),
            body: format!(
                "请先停止写入并卸载已挂载分区。请按顺序核对阵列成员和起点。\n\n{}",
                app.raid
                    .paths
                    .iter()
                    .enumerate()
                    .map(|(i, path)| {
                        let name = if path.as_os_str() == "-" {
                            "缺失成员".into()
                        } else {
                            core::clean(&path.to_string_lossy())
                        };
                        let capacity = app
                            .devices
                            .iter()
                            .find(|v| Path::new(field(v, "path")) == path)
                            .map(|v| number(v, "size"))
                            .or_else(|| path.metadata().ok().map(|m| m.len()))
                            .filter(|&n| n > 0)
                            .map(human)
                            .unwrap_or_default();
                        format!("{}. {name}    {capacity}", i + 1)
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
            confirm: "只读打开".into(),
            cancel: "取消".into(),
            tone: Tone::Info,
            icon: Icon::Lock,
            require_check: None,
            checked: false,
            action: ConfirmAction::RaidAssemble,
        }));
    } else {
        start_raid_assemble(app);
    }
}

pub fn start_raid_assemble(app: &mut App) {
    if app.session.is_some() && app.unsaved {
        app.open_modal(ModalKind::Confirm(ConfirmDialog {
            title: "离开当前扫描？".into(),
            body: "结果保存在内存。打开新阵列会释放当前列表和断点，请先保存需要的会话或恢复文件。"
                .into(),
            confirm: "离开并打开阵列".into(),
            cancel: "返回".into(),
            tone: Tone::Warning,
            icon: Icon::AlertTriangle,
            require_check: None,
            checked: false,
            action: ConfirmAction::RaidAssembleForce,
        }));
        return;
    }
    spawn_raid_open(app);
}

fn spawn_raid_open(app: &mut App) {
    app.close_modal();
    let paths = app.raid.paths.clone();
    let opts = match app.raid.options() {
        Ok(o) => o,
        Err(e) => {
            app.error(e);
            return;
        }
    };
    let detail = format!(
        "{} 个成员 · RAID {}",
        paths.len(),
        match app.raid.level {
            0 => "0",
            1 => "1",
            2 => "5",
            3 => "10",
            5 => "MD",
            _ => "线性拼接",
        }
    );
    app.raid_open = false;
    let after = app
        .pending_session
        .clone()
        .map(OpenAfter::LoadSession)
        .unwrap_or(OpenAfter::None);
    spawn(
        app,
        JobMeta::new("组合只读阵列", detail, JobVisual::Generic).cancel("停止"),
        move || {
            let result = Source::array(&paths, &opts, Access::Desktop).map(Session::new);
            let containers = result
                .as_ref()
                .map(|s| s.src.containers())
                .unwrap_or_default();
            JobDone::Open {
                result,
                after,
                device: None,
                containers,
            }
        },
    );
}

// 页面与对话框共用的任务入口。
pub use crate::workflows::{
    open_about, open_discover_modal, open_filters, open_health, open_related_choice,
    open_scope_modal, open_tools, related_compare, spawn_discover, spawn_install, start_gap_map,
    start_package_versions, start_related_current, start_related_external, start_self_test,
    start_update_check, start_update_download,
};

// ---------------------------------------------------------------------------
// 实时结果与容器/加密卷
// ---------------------------------------------------------------------------

pub fn open_live_results(app: &mut App, handle: core::live::Handle) {
    let mut state = crate::dialogs_extra::LiveResultsState::new(handle, app.time);
    state.refresh(app.time);
    app.open_modal(ModalKind::LiveResults(Box::new(state)));
}

fn build_container_entries(session: &Session) -> Vec<crate::dialogs_extra::ContainerEntry> {
    use crate::dialogs_extra::{ContainerDetail, ContainerEntry};
    session
        .src
        .containers()
        .into_iter()
        .take_while(|_| !core::stopped())
        .map(|found| {
            let (base, len) = (found.base, found.len);
            let detail = match found.fs.as_str() {
                "LVM2_member" => {
                    core::lvm::enumerate(&session.src.file, session.src.size, &[(base, len)])
                        .map(ContainerDetail::Lvm)
                        .map_err(|e| e.to_string())
                }
                "LUKS1" | "LUKS2" => core::luks::inspect(&session.src.file, base, len)
                    .map(ContainerDetail::Luks)
                    .map_err(|e| e.to_string()),
                "BitLocker" => core::bitlocker::inspect(&session.src.file, base, len)
                    .map(ContainerDetail::BitLocker)
                    .map_err(|e| e.to_string()),
                other => Err(format!("不支持的容器类型：{other}")),
            };
            ContainerEntry { found, detail }
        })
        .collect()
}

pub fn open_container_modal(app: &mut App) {
    guard_unsaved(
        app,
        "切换到逻辑卷或加密卷将替换当前会话。请先保存需要的结果和断点。",
        ConfirmAction::OpenContainer,
    );
}

pub fn open_container_modal_error(app: &mut App, error: String) {
    container_modal_with(app, (!error.is_empty()).then_some(error));
}

fn container_modal_with(app: &mut App, error: Option<String>) {
    spawn_session(
        app,
        JobMeta::new("读取容器信息", "检查逻辑卷与加密卷", JobVisual::Generic).cancel("停止"),
        |s| build_container_entries(s),
        move |session, entries| JobDone::Containers {
            session,
            entries,
            error,
        },
    );
}

fn open_volume(
    app: &mut App,
    meta: JobMeta,
    open: impl FnOnce(Source) -> (Option<Source>, Result<Source>) + Send + 'static,
) {
    if app.busy() || app.session.is_none() {
        return;
    }
    app.close_modal();
    spawn_job(app, meta, true, move |slot| {
        let mut session = slot.take().expect("已接收容器会话");
        let (old, result) = open(session.src);
        match result {
            Ok(src) => {
                let mapped = slot.insert(Session::new(src));
                let containers = mapped.src.containers();
                JobDone::Open {
                    result: Ok(slot.take().expect("已接收子卷会话")),
                    after: OpenAfter::None,
                    device: None,
                    containers,
                }
            }
            Err(e) => {
                let session = if let Some(src) = old {
                    session.src = src;
                    Some(session)
                } else {
                    None
                };
                JobDone::UnlockFailed {
                    session,
                    error: e.to_string(),
                }
            }
        }
    });
}

pub fn open_logical_volume(app: &mut App, base: u64, len: u64, name: String) {
    let detail = format!("LVM · {name}");
    let selection = core::lvm::Selection {
        pvs: vec![(base, len)],
        name,
    };
    open_volume(
        app,
        JobMeta::new("打开逻辑卷", detail, JobVisual::Generic),
        move |src| src.logical_keep(&selection),
    );
}

pub fn unlock_luks_volume(app: &mut App, base: u64, len: u64, slot: u32, password: String) {
    let secret = core::crypt::Secret::new(password.into_bytes());
    let detail = format!("LUKS · 密钥槽 {slot} · 偏移 {}", human(base));
    open_volume(
        app,
        JobMeta::new("解锁加密卷", detail, JobVisual::Generic),
        move |src| src.unlock_luks_keep(base, len, slot, secret),
    );
}

pub fn unlock_bitlocker_volume(app: &mut App, base: u64, len: u64, slot: u32, password: String) {
    let secret = core::crypt::Secret::new(password.into_bytes());
    let detail = format!("BitLocker · 保护器 {slot} · 偏移 {}", human(base));
    open_volume(
        app,
        JobMeta::new("解锁 BitLocker 卷", detail, JobVisual::Generic),
        move |src| src.unlock_bitlocker_keep(base, len, slot, secret),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn test_app() -> (App, PathBuf) {
        let mut app = App::new_with_ctx(
            egui::Context::default(),
            AppOptions {
                live: false,
                instance: None,
                request: None,
                demo: true,
            },
        );
        let dir = core::private_dir(&std::env::temp_dir(), "jiyi-task").unwrap();
        let mut session = Session::new(Source::folder(&dir).unwrap());
        session.index.rows.push(core::Hit::default());
        session.points.entry("deep".into()).or_default().position = 1024;
        app.session = Some(session);
        (app, dir)
    }

    #[test]
    fn replacing_modal_cleans_abandoned_state_and_keeps_single_export_handoff() {
        let (mut app, dir) = test_app();
        app.pending_session = Some(dir.join("incomplete.jiyi"));
        app.finish_job(
            JobDone::Session {
                session: Session::new(Source::folder(&dir).unwrap()),
                op: SessionOp::Load {
                    path: dir.join("incomplete.jiyi"),
                    partial: false,
                },
                result: Err("partial:truncated".into()),
            },
            &app.ctx.clone(),
        );
        assert!(app.pending_session.is_some());
        app.open_modal(ModalKind::Tools);
        assert!(app.pending_session.is_none());

        let mut external = Session::new(Source::folder(&dir).unwrap());
        external.index.rows.push(core::Hit::default());
        app.related_external = Some(external);
        app.open_modal(ModalKind::RelatedChoice { reference: 0 });
        save_single(&mut app, true, 0);
        assert!(app.single_export.is_some());
        assert_eq!(
            app.related_external.as_ref().unwrap().index.rows[0].selected,
            1
        );
        app.open_modal(ModalKind::About);
        assert!(app.single_export.is_none());
        assert_eq!(
            app.related_external.as_ref().unwrap().index.rows[0].selected,
            0
        );
        assert!(matches!(app.modal.as_ref().unwrap().kind, ModalKind::About));
        app.open_modal(ModalKind::RelatedChoice { reference: 0 });
        app.open_modal(ModalKind::Tools);
        assert!(app.related_external.is_none());
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn cancelled_open_and_smart_discard_late_results() {
        let (mut app, dir) = test_app();
        let ctx = app.ctx.clone();
        for done in [
            JobDone::Open {
                result: Ok(Session::new(Source::folder(&dir).unwrap())),
                after: OpenAfter::None,
                device: None,
                containers: vec![],
            },
            JobDone::Health {
                result: Ok(serde_json::Value::Null),
            },
        ] {
            let (tx, rx) = mpsc::channel();
            register_job(
                &mut app,
                JobMeta::new("读取", "", JobVisual::Generic).cancel("停止"),
                rx,
                None,
            );
            tx.send(done).unwrap();
            core::request_stop();
            app.poll_job(&ctx);
            assert!(!app.busy() && app.modal.is_none());
            assert_eq!(app.session.as_ref().unwrap().points["deep"].position, 1024);
        }
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn job_interruption_restores_session_and_verification_controls() {
        let (mut app, dir) = test_app();
        let ctx = app.ctx.clone();
        app.verify.started = true;
        app.verify.running = true;
        app.single_export = Some(SingleExport {
            external: false,
            selection: vec![1],
            main_session: None,
        });
        spawn_session(
            &mut app,
            JobMeta::new("初始任务", "", JobVisual::Generic),
            |_| -> () { panic!("测试工作线程中断") },
            |_, ()| unreachable!(),
        );
        spawn(
            &mut app,
            JobMeta::new("重复任务", "", JobVisual::Generic),
            || unreachable!(),
        );
        assert_eq!(app.job.as_ref().unwrap().title, "初始任务");
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.busy() && Instant::now() < deadline {
            app.poll_job(&ctx);
            std::thread::yield_now();
        }
        assert!(!app.busy() && !app.verify.running && !app.verify.started);
        assert!(app.single_export.is_none());
        assert_eq!(app.session.as_ref().unwrap().index.rows[0].selected, 1);

        app.verify.started = true;
        app.verify.running = true;
        let (tx, rx) = mpsc::channel();
        register_job(
            &mut app,
            JobMeta::new("断开任务", "", JobVisual::Generic),
            rx,
            None,
        );
        drop(tx);
        app.poll_job(&ctx);
        assert!(!app.busy() && !app.verify.running && !app.verify.started);
        assert!(app.session.is_some());

        // 桌面会话结束时允许直接调用 on_exit，跳过窗口的退出确认流程。
        spawn(
            &mut app,
            JobMeta::new("退出清理", "", JobVisual::Generic),
            || JobDone::Interrupted(None),
        );
        core::set_paused(true);
        eframe::App::on_exit(&mut app, None);
        assert!(core::stopped() && !core::is_paused() && !app.busy());
        core::reset_control();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn low_memory_next_batch_keeps_rows_and_checkpoint() {
        let (mut app, dir) = test_app();
        let path = dir.join("batch.jiyi");
        begin_next_batch(&mut app, path.clone(), Some(64 * 1024 * 1024));
        assert!(matches!(app.modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Confirm(d)) if matches!(&d.action,ConfirmAction::NextBatch(saved) if saved == &path)));
        app.close_modal();
        assert!(!app.busy());
        let session = app.session.as_ref().unwrap();
        assert_eq!(session.index.rows.len(), 1);
        assert_eq!(session.points["deep"].position, 1024);
        std::fs::remove_dir(dir).unwrap();
    }
}
