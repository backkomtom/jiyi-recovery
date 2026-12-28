//! 内置文件/目录选择器：纯 Rust 绘制，不依赖 GTK 或桌面 Portal，风格与主界面一致。

use crate::assets::Icon;
use crate::theme::*;
use crate::widgets::*;
use egui::{Align, Align2, Color32, CornerRadius, CursorIcon, Layout, Pos2, Rect, Sense, Ui, Vec2};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::time::{Duration, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PickKind {
    OpenFile,
    Folder,
    SaveFile,
}

#[derive(Clone)]
pub struct PickMode {
    pub kind: PickKind,
    pub title: String,
    pub hint: String,
    pub exts: Vec<String>,
    pub filename: String,
    pub ext: String,
    pub start: PathBuf,
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| PathBuf::from("/"))
}

impl PickMode {
    pub fn open_file(title: &str, hint: &str) -> Self {
        Self {
            kind: PickKind::OpenFile,
            title: title.into(),
            hint: hint.into(),
            exts: Vec::new(),
            filename: String::new(),
            ext: String::new(),
            start: home_dir(),
        }
    }
    pub fn open_image() -> Self {
        let mut m = Self::open_file(
            "打开磁盘镜像或虚拟磁盘",
            "支持原始镜像、VHD、VHDX、VDI 或 VMDK",
        );
        m.exts = vec![
            "img".into(),
            "raw".into(),
            "dd".into(),
            "bin".into(),
            "iso".into(),
            "vhd".into(),
            "vhdx".into(),
            "vdi".into(),
            "vmdk".into(),
            "qcow2".into(),
        ];
        if let Some(d) = std::env::var_os("HOME") {
            for sub in ["Downloads", "Desktop", "Documents"] {
                let p = PathBuf::from(&d).join(sub);
                if p.is_dir() {
                    m.start = p;
                    break;
                }
            }
        }
        m
    }
    pub fn folder(title: &str, start: &Path) -> Self {
        let start = if start.is_dir() {
            start.to_path_buf()
        } else {
            start
                .parent()
                .filter(|p| p.is_dir())
                .map(Path::to_path_buf)
                .unwrap_or_else(home_dir)
        };
        Self {
            kind: PickKind::Folder,
            title: title.into(),
            hint: "选择文件夹".into(),
            exts: Vec::new(),
            filename: String::new(),
            ext: String::new(),
            start,
        }
    }
    pub fn save_file(title: &str, default_name: &str, ext: &str) -> Self {
        Self {
            kind: PickKind::SaveFile,
            title: title.into(),
            hint: String::new(),
            exts: vec![ext.into()],
            filename: default_name.into(),
            ext: ext.into(),
            start: home_dir(),
        }
    }
}

#[derive(Clone)]
pub enum PickPurpose {
    OpenImage,
    LoadSession,
    SaveSession {
        then_next_batch: bool,
    },
    WpsFolder,
    RebuildDir(usize),
    ExportDir {
        report_only: bool,
        streams: bool,
    },
    ImageDir {
        rescue: bool,
        resume: Option<PathBuf>,
    },
    VerifyDir,
    VerifyFile,
    LogSave,
    HealthMap,
    ResumeMap,
    RaidImage,
    RelatedBackup {
        reference: usize,
    },
    SaveVersionDir,
}

#[derive(Clone)]
pub struct EntryInfo {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<u64>,
}

pub struct PickerState {
    pub mode: PickMode,
    pub purpose: PickPurpose,
    pub cwd: PathBuf,
    pub entries: Vec<EntryInfo>,
    pub error: Option<String>,
    pub selected: Option<usize>,
    pub filename: String,
    pub path_input: String,
    pub show_all: bool,
    pub show_hidden: bool,
    pub version: u64,
    pub places: Vec<(Icon, String, PathBuf)>,
    pending: Option<Receiver<std::io::Result<Vec<EntryInfo>>>>,
}

impl PickerState {
    pub fn new(mode: PickMode, purpose: PickPurpose) -> Self {
        let places = build_places();
        let cwd = mode.start.clone();
        let filename = mode.filename.clone();
        let mut s = Self {
            mode,
            purpose,
            cwd: cwd.clone(),
            entries: Vec::new(),
            error: None,
            selected: None,
            filename,
            path_input: cwd.display().to_string(),
            show_all: false,
            show_hidden: false,
            version: 0,
            places,
            pending: None,
        };
        s.refresh();
        s
    }

    pub fn refresh(&mut self) {
        self.entries.clear();
        self.selected = None;
        self.error = None;
        self.path_input = self.cwd.display().to_string();
        self.version += 1;
        let (tx, rx) = sync_channel(2);
        self.pending = Some(rx);
        let cwd = self.cwd.clone();
        let mode = self.mode.clone();
        let all = self.show_all;
        let hidden = self.show_hidden;
        // Opening the directory and stat-ing network entries may block. A
        // new navigation drops the old receiver, so stale batches never mix.
        std::thread::spawn(move || {
            if let Err(e) = Self::read_directory(&cwd, &mode, all, hidden, &tx) {
                let _ = tx.send(Err(e));
            }
        });
    }
    fn read_directory(
        cwd: &Path,
        mode: &PickMode,
        show_all: bool,
        show_hidden: bool,
        tx: &SyncSender<std::io::Result<Vec<EntryInfo>>>,
    ) -> std::io::Result<()> {
        let mut rd = jiyi_app::source::browse_directory(cwd)?;
        let filter_ext = |name: &str| -> bool {
            if show_all || mode.exts.is_empty() {
                return true;
            }
            let ext = Path::new(name)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            mode.exts.iter().any(|x| x == &ext)
        };
        let mut batch = Vec::new();
        while let Some(entry) = rd.next_name()? {
            let filename = std::ffi::OsStr::from_bytes(entry.to_bytes());
            let name = filename.to_string_lossy().to_string();
            if !show_hidden && name.starts_with('.') {
                continue;
            }
            let path = cwd.join(filename);
            let meta = match std::fs::metadata(&path) {
                Ok(m) => m,
                Err(_) => continue,
            };
            let is_dir = meta.is_dir();
            if !is_dir && mode.kind == PickKind::Folder {
                continue;
            }
            if !is_dir && mode.kind == PickKind::OpenFile && !filter_ext(&name) {
                continue;
            }
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs());
            let name = if is_dir && path.is_symlink() {
                format!("{name}  ↗")
            } else {
                name
            };
            batch.push(EntryInfo {
                name,
                path,
                is_dir,
                size: if is_dir { 0 } else { meta.len() },
                modified,
            });
            if batch.len() == 256 && tx.send(Ok(std::mem::take(&mut batch))).is_err() {
                return Ok(());
            }
        }
        if !batch.is_empty() {
            let _ = tx.send(Ok(batch));
        }
        Ok(())
    }

    fn read_batch(&mut self) {
        let Some(rx) = &self.pending else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(batch)) => {
                self.entries.extend(batch);
                return;
            }
            Ok(Err(error)) => self.error = Some(format!("无法读取目录：{error}")),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => (),
        }
        self.pending = None;
        let selected = self
            .selected
            .and_then(|i| self.entries.get(i))
            .map(|e| e.path.clone());
        self.entries
            .sort_by_cached_key(|e| (!e.is_dir, e.name.to_lowercase()));
        self.selected = selected.and_then(|path| self.entries.iter().position(|e| e.path == path));
    }

    fn input_path(&self) -> PathBuf {
        if self.path_input == self.cwd.to_string_lossy() {
            return self.cwd.clone();
        }
        let path = Path::new(&self.path_input);
        if let Ok(rest) = path.strip_prefix("~") {
            return home_dir().join(rest);
        }
        self.cwd.join(path)
    }

    pub fn navigate(&mut self, dir: PathBuf) {
        if dir.is_dir() {
            self.cwd = dir;
            self.refresh();
        } else {
            self.error = Some("目标不是文件夹".into());
        }
    }

    pub fn go_up(&mut self) {
        if let Some(parent) = self.cwd.parent() {
            let parent = parent.to_path_buf();
            self.navigate(parent);
        }
    }

    /// 当前确认将返回的路径（None 表示尚未选中可确认的目标）。
    pub fn confirm_path(&self) -> Option<PathBuf> {
        let edited = self.path_input != self.cwd.to_string_lossy();
        if edited
            && (self.path_input.trim().is_empty() || self.path_input.chars().any(char::is_control))
        {
            return None;
        }
        let base = self.input_path();
        match self.mode.kind {
            PickKind::Folder => {
                if edited {
                    return base.is_dir().then_some(base);
                }
                if let Some(i) = self.selected {
                    if let Some(e) = self.entries.get(i) {
                        if e.is_dir {
                            return Some(e.path.clone());
                        }
                    }
                }
                Some(self.cwd.clone())
            }
            PickKind::OpenFile => {
                if edited {
                    return base.is_file().then_some(base);
                }
                if let Some(i) = self.selected {
                    if let Some(e) = self.entries.get(i) {
                        if !e.is_dir {
                            return Some(e.path.clone());
                        }
                    }
                }
                None
            }
            PickKind::SaveFile => {
                let name = self.filename.as_str();
                if !base.is_dir()
                    || name.chars().any(char::is_control)
                    || name.trim().is_empty()
                    || name.contains('/')
                    || name == "."
                    || name == ".."
                {
                    return None;
                }
                let mut p = base.join(name);
                if !self.mode.ext.is_empty() && p.extension().is_none() {
                    p.set_extension(&self.mode.ext);
                }
                Some(p)
            }
        }
    }

    pub fn handle_submit(&mut self, _ctx: &egui::Context) -> Option<PickResult> {
        if let Some(path) = self.confirm_path() {
            if self.mode.kind == PickKind::SaveFile {
                let problem = match path.symlink_metadata() {
                    Ok(_) => Some("此名称已被占用，请更换文件名"),
                    Err(e)
                        if e.kind() == std::io::ErrorKind::NotFound
                            && path.parent().is_some_and(Path::is_dir) =>
                    {
                        None
                    }
                    Err(_) => Some("无法检查保存位置，请重新选择文件夹"),
                };
                if let Some(message) = problem {
                    self.error = Some(message.into());
                    return None;
                }
            }
            Some(PickResult::Confirm(path))
        } else {
            self.error = Some(match self.mode.kind {
                PickKind::OpenFile => "请先选择文件".into(),
                PickKind::SaveFile => "请输入有效的文件名".into(),
                PickKind::Folder => "请选择文件夹".into(),
            });
            None
        }
    }
}

pub enum PickResult {
    Confirm(PathBuf),
    Cancel,
}

fn build_places() -> Vec<(Icon, String, PathBuf)> {
    let home = home_dir();
    let mut v = vec![(Icon::User, "主目录".to_string(), home.clone())];
    for (icon, name, sub) in [
        (Icon::Monitor, "桌面", "Desktop"),
        (Icon::Download, "下载", "Downloads"),
        (Icon::FileText, "文档", "Documents"),
    ] {
        let p = home.join(sub);
        if p.is_dir() {
            v.push((icon, name.into(), p));
        }
    }
    for (name, p) in [
        ("/media", "/media"),
        ("/mnt", "/mnt"),
        ("/run/media", "/run/media"),
    ] {
        let pb = PathBuf::from(p);
        if pb.is_dir() {
            v.push((Icon::Drive, name.into(), pb));
        }
    }
    v.push((Icon::Chip, "根目录".into(), PathBuf::from("/")));
    v
}

fn format_time(ts: Option<u64>) -> String {
    match ts {
        Some(t) => {
            let s = jiyi_app::date(t);
            if s.len() >= 16 {
                s[5..16].to_string()
            } else {
                s
            }
        }
        None => String::new(),
    }
}

/// 渲染文件选择器内容（由模态宿主调用）。返回 Some 表示用户确认或取消。
pub fn render_picker(
    ui: &mut Ui,
    cx: &Cx,
    pal: &Palette,
    st: &mut PickerState,
    width: f32,
) -> Option<PickResult> {
    st.read_batch();
    if st.pending.is_some() {
        ui.ctx().request_repaint_after(Duration::from_millis(16));
    }
    let mut result: Option<PickResult> = None;
    ui.set_width(width);
    col(ui, 12.0, |ui| {
        // 标题（与模态标题栏共用布局，保证单行/双行文字均在图标右侧垂直居中）
        let pick_icon = match st.mode.kind {
            PickKind::Folder => Icon::FolderOpen,
            PickKind::SaveFile => Icon::Save,
            PickKind::OpenFile => Icon::FolderOpen,
        };
        let hint = if st.mode.hint.is_empty() {
            None
        } else {
            Some(st.mode.hint.as_str())
        };
        if crate::dialogs::modal_header(ui, cx, Some(pick_icon), &st.mode.title, hint, true) {
            result = Some(PickResult::Cancel);
        }

        // 位置栏
        row(ui, 6.0, |ui| {
            if icon_btn(
                ui,
                cx,
                Icon::ArrowLeft,
                "上一级",
                34.0,
                false,
                st.cwd.parent().is_some(),
            )
            .clicked()
            {
                st.go_up();
            }
            let resp = input(
                ui,
                cx,
                "picker-path",
                &mut st.path_input,
                "输入路径后回车",
                Some(Icon::Folder),
                (width - 80.0).max(120.0),
                34.0,
            );
            if resp.changed() {
                st.selected = None;
                st.error = None;
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let p = st.input_path();
                if p.is_dir() {
                    st.navigate(p);
                } else if p.is_file() && matches!(st.mode.kind, PickKind::OpenFile) {
                    result = Some(PickResult::Confirm(p));
                } else {
                    st.error = Some("路径不存在或不是文件夹".into());
                }
            }
            if icon_btn(ui, cx, Icon::Refresh, "刷新", 34.0, false, true).clicked() {
                st.refresh();
            }
        });

        // 主体：左侧常用位置 + 右侧目录列表
        let body_h = 320.0;
        let side_w = 150.0;
        let list_w = width - side_w - 10.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            // 常用位置
            ui.allocate_ui_with_layout(
                Vec2::new(side_w, body_h),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let places = st.places.clone();
                    for (icon, name, path) in places {
                        let active = st.cwd == path;
                        let (r, resp) = ui.allocate_exact_size(
                            Vec2::new(side_w, if st.places.len() > 7 { 29.0 } else { 32.0 }),
                            Sense::click(),
                        );
                        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                        let hover = animate_bool(
                            ui.ctx(),
                            resp.id.with("h"),
                            resp.hovered(),
                            0.1,
                            ease_out_cubic,
                        );
                        let bg = if active {
                            pal.primary_soft
                        } else {
                            theme_tint(pal, hover)
                        };
                        ui.painter().rect_filled(r, CornerRadius::same(8), bg);
                        cx.assets.paint(
                            ui.painter(),
                            icon,
                            Pos2::new(r.left() + 15.0, r.center().y),
                            14.0,
                            if active { pal.primary } else { pal.text_muted },
                        );
                        ui.painter().text(
                            Pos2::new(r.left() + 30.0, r.center().y),
                            Align2::LEFT_CENTER,
                            name,
                            if active {
                                font_medium(12.3)
                            } else {
                                font(12.3)
                            },
                            if active { pal.primary } else { pal.text_soft },
                        );
                        if resp.clicked() {
                            st.navigate(path);
                        }
                    }
                    ui.add_space(8.0);
                    let mut hidden = st.show_hidden;
                    checkbox(ui, cx, &mut hidden, false, Some("显示隐藏项"), true);
                    let mut all = st.show_all;
                    if st.mode.kind == PickKind::OpenFile && !st.mode.exts.is_empty() {
                        checkbox(ui, cx, &mut all, false, Some("显示所有文件"), true);
                    }
                    if all != st.show_all || hidden != st.show_hidden {
                        st.show_all = all;
                        st.show_hidden = hidden;
                        st.refresh();
                    }
                },
            );
            // 目录列表
            ui.allocate_ui_with_layout(
                Vec2::new(list_w, body_h),
                Layout::top_down(Align::Min),
                |ui| {
                    let (list_rect, _) =
                        ui.allocate_exact_size(Vec2::new(list_w, body_h), Sense::hover());
                    ui.painter()
                        .rect_filled(list_rect, CornerRadius::same(10), pal.bg_soft);
                    let inner = list_rect.shrink(6.0);
                    overlay_ui(ui, inner, Layout::top_down(Align::Min), |ui| {
                        // 列表内容
                        if let Some(err) = &st.error {
                            let y = 26.0;
                            let (r, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), y),
                                Sense::hover(),
                            );
                            ui.painter().text(
                                Pos2::new(r.left() + 4.0, r.center().y),
                                Align2::LEFT_CENTER,
                                err,
                                font(11.8),
                                pal.warning,
                            );
                        }
                        let mut new_sel: Option<usize> = None;
                        let mut enter_dir: Option<PathBuf> = None;
                        let mut choose_file: Option<PathBuf> = None;
                        let entries = &st.entries;
                        let selected = st.selected;
                        let ver = st.version;
                        let scroll_h = ui.available_height();
                        let id = egui::Id::new(("picker-list", ver));
                        ui.spacing_mut().item_spacing.y = 0.0;
                        egui::ScrollArea::vertical()
                            .id_salt(id)
                            .max_height(scroll_h)
                            .auto_shrink([false, false])
                            .show_rows(ui, 30.0, entries.len().max(1), |ui, visible| {
                                if entries.is_empty() && st.error.is_none() {
                                    ui.add_space(26.0);
                                    ui.vertical_centered(|ui| {
                                        text(
                                            ui,
                                            if st.pending.is_some() {
                                                "正在读取目录…"
                                            } else {
                                                "此文件夹为空"
                                            },
                                            12.5,
                                            Weight::Regular,
                                            pal.text_muted,
                                        );
                                        if matches!(st.mode.kind, PickKind::Folder) {
                                            text(
                                                ui,
                                                "可直接选择当前文件夹",
                                                11.5,
                                                Weight::Regular,
                                                pal.text_faint,
                                            );
                                        }
                                    });
                                }
                                for i in visible {
                                    let Some(e) = entries.get(i) else { break };
                                    let (r, resp) = ui.allocate_exact_size(
                                        Vec2::new(ui.available_width(), 30.0),
                                        Sense::click(),
                                    );
                                    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                                    let is_sel = selected == Some(i);
                                    let hover = animate_bool(
                                        ui.ctx(),
                                        resp.id.with("h"),
                                        resp.hovered(),
                                        0.1,
                                        ease_out_cubic,
                                    );
                                    let bg = if is_sel {
                                        pal.primary_soft
                                    } else {
                                        Color32::from_rgba_unmultiplied(
                                            pal.card_hover.r(),
                                            pal.card_hover.g(),
                                            pal.card_hover.b(),
                                            (hover * 180.0) as u8,
                                        )
                                    };
                                    if is_sel || hover > 0.01 {
                                        ui.painter().rect_filled(r, CornerRadius::same(7), bg);
                                    }
                                    let icon = if e.is_dir {
                                        Icon::Folder
                                    } else {
                                        Icon::for_ext(
                                            e.path
                                                .extension()
                                                .and_then(|x| x.to_str())
                                                .unwrap_or(""),
                                        )
                                    };
                                    cx.assets.paint(
                                        ui.painter(),
                                        icon,
                                        Pos2::new(r.left() + 16.0, r.center().y),
                                        15.0,
                                        if e.is_dir {
                                            if is_sel {
                                                pal.primary
                                            } else {
                                                pal.warning
                                            }
                                        } else {
                                            pal.text_muted
                                        },
                                    );
                                    // 时间列固定靠右；大小列位于其左侧；名称列占用剩余宽度，避免信息互相覆盖。
                                    let date = format_time(e.modified);
                                    let date_rect = Rect::from_min_max(
                                        Pos2::new(r.right() - 84.0, r.top()),
                                        Pos2::new(r.right() - 8.0, r.bottom()),
                                    );
                                    paint_text_clipped(
                                        ui.painter(),
                                        ui,
                                        date_rect,
                                        &date,
                                        font(10.8),
                                        pal.text_faint,
                                        Align2::RIGHT_CENTER,
                                    );
                                    let name_right = if e.is_dir {
                                        r.right() - 92.0
                                    } else {
                                        let size_rect = Rect::from_min_max(
                                            Pos2::new(r.right() - 164.0, r.top()),
                                            Pos2::new(r.right() - 92.0, r.bottom()),
                                        );
                                        paint_text_clipped(
                                            ui.painter(),
                                            ui,
                                            size_rect,
                                            &human_size(e.size),
                                            font(10.8),
                                            pal.text_faint,
                                            Align2::RIGHT_CENTER,
                                        );
                                        r.right() - 172.0
                                    };
                                    paint_text_clipped(
                                        ui.painter(),
                                        ui,
                                        Rect::from_min_max(
                                            Pos2::new(r.left() + 32.0, r.top()),
                                            Pos2::new(name_right, r.bottom()),
                                        ),
                                        &e.name,
                                        if is_sel {
                                            font_medium(12.5)
                                        } else {
                                            font(12.5)
                                        },
                                        if is_sel { pal.primary } else { pal.text },
                                        Align2::LEFT_CENTER,
                                    );
                                    if resp.clicked() {
                                        new_sel = Some(i);
                                    }
                                    if resp.double_clicked() {
                                        if e.is_dir {
                                            enter_dir = Some(e.path.clone());
                                        } else if matches!(st.mode.kind, PickKind::OpenFile) {
                                            choose_file = Some(e.path.clone());
                                        } else {
                                            new_sel = Some(i);
                                        }
                                    }
                                }
                            });
                        if let Some(i) = new_sel {
                            st.selected = Some(i);
                        }
                        if let Some(d) = enter_dir {
                            st.navigate(d);
                        }
                        if let Some(f) = choose_file {
                            result = Some(PickResult::Confirm(f));
                        }
                    });
                },
            );
        });

        // 保存文件名输入
        if matches!(st.mode.kind, PickKind::SaveFile) {
            row(ui, 8.0, |ui| {
                text(ui, "文件名", 12.3, Weight::Medium, pal.text_soft);
                let edit = input(
                    ui,
                    cx,
                    "picker-name",
                    &mut st.filename,
                    "输入文件名",
                    Some(Icon::FileText),
                    0.0,
                    34.0,
                );
                if edit.changed() {
                    st.error = None;
                }
                if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    result = st.handle_submit(ui.ctx());
                }
            });
        }

        // 底部
        row(ui, 8.0, |ui| {
            let preview = st.confirm_path();
            let show = match &preview {
                Some(path) if st.mode.kind == PickKind::Folder => path
                    .canonicalize()
                    .unwrap_or_else(|_| path.clone())
                    .display()
                    .to_string(),
                Some(path) if st.mode.kind == PickKind::SaveFile => path
                    .parent()
                    .and_then(|dir| dir.canonicalize().ok())
                    .and_then(|dir| path.file_name().map(|name| dir.join(name)))
                    .unwrap_or_else(|| path.clone())
                    .display()
                    .to_string(),
                Some(path) => path.display().to_string(),
                None if st.path_input != st.cwd.to_string_lossy() => {
                    "请检查输入的路径和名称".into()
                }
                None if st.pending.is_some() => {
                    format!("正在读取目录 · 已列出 {} 项", st.entries.len())
                }
                None => String::new(),
            };
            let left_w = (ui.available_width() - 218.0).max(100.0);
            ui.allocate_ui_with_layout(
                Vec2::new(left_w, 36.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    path_label_w(ui, &show, 11.5, Weight::Regular, pal.text_muted, left_w)
                        .on_hover_text(&show);
                },
            );
            right_aligned(ui, |ui| {
                let label = match st.mode.kind {
                    PickKind::Folder => "选择此文件夹",
                    PickKind::OpenFile => "打开",
                    PickKind::SaveFile => "保存",
                };
                let enabled = preview.is_some();
                if Btn::primary(label)
                    .height(36.0)
                    .size(12.8)
                    .pad(18.0)
                    .enabled(enabled)
                    .show(ui, cx)
                    .clicked()
                {
                    if let Some(r) = st.handle_submit(ui.ctx()) {
                        result = Some(r);
                    }
                }
                if Btn::secondary("取消")
                    .height(36.0)
                    .size(12.8)
                    .pad(18.0)
                    .show(ui, cx)
                    .clicked()
                {
                    result = Some(PickResult::Cancel);
                }
            });
        });
    });
    result
}

fn theme_tint(pal: &Palette, t: f32) -> Color32 {
    let c = pal.bg_soft;
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (t.clamp(0.0, 1.0) * 200.0) as u8)
}

fn human_size(n: u64) -> String {
    jiyi_app::human(n)
}

use crate::motion::{animate_bool, ease_out_cubic};

/// 打开内置文件选择器（作为模态对话框显示）。
pub fn open_picker(app: &mut crate::app::App, mode: PickMode, purpose: PickPurpose) {
    if app.busy() {
        return;
    }
    let st = PickerState::new(mode, purpose);
    app.open_modal(crate::dialogs::ModalKind::Picker(Box::new(st)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_keep_native_paths_and_save_conflicts_stay_in_place() -> jiyi_app::Result<()> {
        let dir = jiyi_app::private_dir(&std::env::temp_dir(), "jiyi-picker")?;
        let native = dir.join(std::ffi::OsStr::from_bytes(&[0xff, b'a']));
        // 开发机的文件系统可能只允许 UTF-8 文件名，仍验证列表回传的原始路径。
        #[cfg(not(target_os = "linux"))]
        let actual = dir.join("noext");
        #[cfg(target_os = "linux")]
        let actual = native.clone();
        for path in [
            dir.join("disk.RAW"),
            dir.join("unusual.img.gz"),
            actual.clone(),
        ] {
            std::fs::write(path, b"data")?;
        }
        let mut open = PickMode::open_image();
        open.start = dir.clone();
        let mut picker = PickerState::new(open, PickPurpose::OpenImage);
        while picker.pending.is_some() {
            picker.read_batch()
        }
        assert_eq!(picker.entries.len(), 1);
        picker.show_all = true;
        picker.refresh();
        while picker.pending.is_some() {
            picker.read_batch()
        }
        assert_eq!(picker.entries.len(), 3);
        let at = picker
            .entries
            .iter()
            .position(|e| e.path == actual)
            .unwrap();
        #[cfg(not(target_os = "linux"))]
        {
            picker.entries[at].path = native.clone();
        }
        picker.selected = Some(at);
        assert_eq!(picker.confirm_path(), Some(native));
        picker.path_input = "~/Downloads".into();
        assert_eq!(picker.input_path(), home_dir().join("Downloads"));
        let mut mode = PickMode::save_file("保存", "used", "jiyi");
        mode.start = dir.clone();
        std::fs::write(dir.join("used.jiyi"), b"existing")?;
        let mut save = PickerState::new(
            mode,
            PickPurpose::SaveSession {
                then_next_batch: false,
            },
        );
        let ctx = egui::Context::default();
        assert!(save.handle_submit(&ctx).is_none());
        assert!(save.error.is_some());
        assert_eq!(save.filename, "used");
        save.filename = "new".into();
        assert!(
            matches!(save.handle_submit(&ctx),Some(PickResult::Confirm(p)) if p == dir.join("new.jiyi"))
        );
        let other = dir.join("other");
        std::fs::create_dir(&other)?;
        save.path_input = other.display().to_string();
        assert_eq!(save.confirm_path(), Some(other.join("new.jiyi")));
        save.filename = "bad\nname".into();
        assert!(save.confirm_path().is_none());
        save.filename = "ok".into();
        save.path_input = dir.join("missing").display().to_string();
        assert!(save.confirm_path().is_none());
        picker.mode.kind = PickKind::Folder;
        picker.path_input = save.path_input.clone();
        assert!(picker.confirm_path().is_none());
        picker.path_input = other.display().to_string();
        assert_eq!(picker.confirm_path(), Some(other));
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
