//! 应用状态、任务调度与主壳层（顶栏、背景、提示、日志抽屉）。

use crate::assets::{self, Assets, Icon};
use crate::dialogs::*;
use crate::motion::*;
use crate::ops;
use crate::pages;
use crate::theme::{self, *};
use crate::widgets::*;
use egui::{
    Align, Align2, Context, CornerRadius, Frame, Id, Layout, Pos2, Rect, Sense, Stroke, Ui,
    UiBuilder, Vec2, ViewportCommand,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::os::unix::fs::FileTypeExt;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use jiyi_app as core;
use jiyi_app::files::verify::{Plan, Report, State as VerifyItemState};
use jiyi_app::{available, budget, files, formats, human, now, update, Hit, Result, Session};

pub const PAGE_SIZE: usize = 40;
pub const VERDICTS: [&str; 7] = ["*", "", "ok", "limited", "review", "locked", "unchecked"];
pub const CHECK_LABELS: [&str; 7] = [
    "全部检查状态",
    "尚未检查",
    "结构通过",
    "有限检查",
    "需复核",
    "已加密",
    "未支持",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Disk,
    Wps,
    Verify,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ViewKind {
    Home,
    Raid,
    Results,
    Wps,
    Verify,
}

// 与结果页的范围菜单相同。启动、载入会话和重置均使用第一个选项。
pub const SCOPE_RECOVERY: usize = 0;
pub const SCOPE_ALL: usize = 1;
pub const SCOPE_PRESENT: usize = 2;
pub const SCOPE_WPS: usize = 6;

#[derive(Clone, PartialEq, Default)]
pub struct Query {
    pub search: String,
    pub kind: usize,
    pub scope: usize,
    pub order: usize,
    pub period: usize,
    pub multiple: bool,
    pub only: bool,
}

#[derive(Clone, PartialEq, Default)]
pub struct Filter {
    pub assessment: usize,
    pub folder: String,
    pub ext: String,
    pub grade: usize,
    pub min: u64,
    pub max: u64,
}

/// 按输入顺序去重，便于在弹窗中增删后缀并回填文本框。
pub(crate) fn split_extensions(value: &str) -> Vec<String> {
    let normalized = value.to_lowercase();
    let mut seen = HashSet::new();
    normalized
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '，' | '、' | ';' | '；'))
        .map(|part| part.trim_start_matches('.'))
        .filter(|&ext| !ext.is_empty() && seen.insert(ext))
        .map(str::to_owned)
        .collect()
}

impl Filter {
    fn matcher(&self) -> impl Fn(&Hit) -> bool + '_ {
        let extensions: HashSet<_> = split_extensions(&self.ext).into_iter().collect();
        let folder = if self.folder.is_empty() {
            String::new()
        } else {
            format!("{}/", self.folder.trim_matches('/'))
        };
        move |h| {
            (self.assessment == 0 || h.assessment == VERDICTS[self.assessment])
                && (extensions.is_empty() || extensions.contains(&h.ext))
                && (folder.is_empty() || h.path_state == "full" && h.name.starts_with(&folder))
                && (self.grade == 0 || h.grade == ["", "A", "B", "C", "D"][self.grade])
                && h.size >= self.min
                && (self.max == 0 || h.size <= self.max)
        }
    }
}

#[derive(Default)]
pub struct ListState {
    pub query: Query,
    pub filter: Filter,
    pub ids: Vec<usize>,
    pub folder_extensions: Vec<String>,
    pub page: usize,
    pub focus: Option<usize>,
    pub dirty: bool,
    pub checked: usize,
    pub checked_present: usize,
    pub present: usize,
    pub office: usize,
    pub bytes: u64,
    /// WPS：按同名分组过滤
    pub same: Option<String>,
}

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub enum Branch {
    #[default]
    All,
    Group(usize),
    Extension(String),
    Folder(String),
    Partial,
    Unknown,
    Present,
    Wps,
    Journal,
    Fragment,
}
// 目录记录可以包含任意扩展名。“其他类型”只用于结果树，不参与深扫格式选择。
const OTHER_GROUP: usize = formats::GROUPS.len();

pub(crate) fn group_of(ext: &str) -> usize {
    static TYPES: std::sync::OnceLock<HashMap<&str, usize>> = std::sync::OnceLock::new();
    let types = TYPES.get_or_init(|| {
        formats::GROUPS
            .iter()
            .enumerate()
            .flat_map(|(i, (_, kinds))| kinds.split_whitespace().map(move |ext| (ext, i)))
            .collect()
    });
    types.get(ext).copied().unwrap_or(OTHER_GROUP)
}

impl Branch {
    pub fn contains(&self, h: &Hit) -> bool {
        match self {
            Self::All => true,
            Self::Group(id) => group_of(&h.ext) == *id,
            Self::Extension(ext) => h.ext == *ext,
            Self::Folder(path) => h.path_state == "full" && h.name.starts_with(path),
            Self::Partial => h.path_state == "partial",
            Self::Unknown => h.path_state == "unknown",
            Self::Present => h.current == 1,
            Self::Wps => h.backup.is_some() || h.name.contains(core::WPS),
            Self::Journal => h.why.contains("JBD2"),
            Self::Fragment => h.why.contains("碎片重组"),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub count: usize,
    pub checked: usize,
}
impl Totals {
    fn add(&mut self, h: &Hit) {
        self.count += 1;
        self.checked += h.selected as usize;
    }
}

#[derive(Clone)]
pub struct TreeNode {
    pub branch: Branch,
    pub title: String,
    pub totals: Totals,
    /// 目录层级缩进深度（0 为根层）。
    pub depth: u8,
    pub expandable: bool,
    pub expanded: bool,
    pub active: bool,
}

#[derive(Default)]
pub struct Tree {
    pub folders: bool,
    /// 本次树节点统计所用的范围，整组勾选时仍使用同一范围。
    scope: usize,
    pub active: Branch,
    pub expanded: Option<Branch>,
    pub boundaries: Vec<String>,
    pub nodes: Vec<TreeNode>,
    pub next_key: Option<String>,
    pub can_parent: bool,
    pub folder_path: String,
}

impl Tree {
    fn in_scope(scope: usize, h: &Hit) -> bool {
        match scope {
            SCOPE_ALL => true,
            SCOPE_PRESENT => h.current == 1,
            SCOPE_WPS => Branch::Wps.contains(h),
            // 仅文件系统证据可确认现存。保留只有文件特征或现存状态未知的候选。
            _ if h.current == 1 => false,
            3 => h.path_state == "full",
            4 => h.path_state == "partial",
            5 => h.path_state == "unknown",
            7 => Branch::Journal.contains(h),
            8 => Branch::Fragment.contains(h),
            9 => h.assessment == "review",
            _ => true,
        }
    }
    /// 现存文件和历史备份是独立入口，用户可直接打开或勾选。
    fn matches(scope: usize, branch: &Branch, h: &Hit) -> bool {
        (matches!(branch, Branch::Present | Branch::Wps) || Self::in_scope(scope, h))
            && branch.contains(h)
    }
    pub fn contains(&self, branch: &Branch, h: &Hit) -> bool {
        Self::matches(self.scope, branch, h)
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    pub fn directory(&mut self) {
        self.clear();
        self.folders = true;
        self.active = Branch::Folder(String::new());
        self.expanded = Some(Branch::Folder(String::new()));
    }
    pub fn prefer(&mut self, index: usize) {
        self.clear();
        if index > 0 {
            self.active = Branch::Group(index);
            self.expanded = Some(self.active.clone());
        }
    }
    pub fn go_parent(&mut self) {
        if let Some(Branch::Folder(path)) = &self.expanded {
            let parent = path
                .trim_end_matches('/')
                .rsplit_once('/')
                .map_or(String::new(), |(prefix, _)| format!("{prefix}/"));
            self.go_to(&parent);
        }
    }
    /// 直接跳转到任意祖先目录（面包屑导航使用）。
    pub fn go_to(&mut self, path: &str) {
        let trimmed = path.trim_matches('/');
        let dir = if trimmed.is_empty() {
            String::new()
        } else {
            format!("{trimmed}/")
        };
        self.active = Branch::Folder(dir.clone());
        self.expanded = Some(Branch::Folder(dir));
        self.boundaries.clear();
    }
    pub fn choose(&mut self, index: usize) {
        let Some(node) = self.nodes.get(index) else {
            return;
        };
        self.active = node.branch.clone();
        if matches!(self.active, Branch::Extension(_)) {
            return;
        }
        self.boundaries.clear();
        self.expanded = match &self.active {
            Branch::Group(_) if self.expanded.as_ref() != Some(&self.active) => {
                Some(self.active.clone())
            }
            Branch::Folder(_) => Some(self.active.clone()),
            _ => None,
        };
    }
    pub fn prev_group(&mut self) {
        self.boundaries.pop();
    }
    pub fn next_group(&mut self) {
        if let Some(next) = self.next_key.take() {
            self.boundaries.push(next);
        }
    }
    /// 切换整组勾选（包含所有页和子目录），返回是否有变化。
    pub fn toggle(&mut self, s: &mut Session, index: usize) -> bool {
        let Some(node) = self.nodes.get(index) else {
            return false;
        };
        let selected = u8::from(node.totals.checked < node.totals.count);
        let mut changed = false;
        for h in &mut s.index.rows {
            if self.contains(&node.branch, h) && h.selected != selected {
                h.selected = selected;
                changed = true;
            }
        }
        changed
    }
    /// 根据当前候选重新计算树节点。
    pub fn rebuild(&mut self, rows: &[Hit]) {
        use std::collections::BTreeMap;
        let mut nodes = Vec::new();
        let mut push = |branch: Branch,
                        title: String,
                        t: Totals,
                        depth: u8,
                        expandable: bool,
                        expanded_flag: bool| {
            let active = self.active == branch;
            nodes.push(TreeNode {
                branch,
                title,
                totals: t,
                depth,
                expandable,
                expanded: expanded_flag,
                active,
            });
        };
        if self.folders {
            // 原目录模式：以“恢复目录”为根，只统计可恢复的完整路径文件（可切换包含现存文件）。
            let path = match &self.expanded {
                Some(Branch::Folder(p)) if self.folders => p.clone(),
                _ => String::new(),
            };
            let chain: Vec<String> = path
                .trim_matches('/')
                .split('/')
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            let mut prefixes: Vec<String> = Vec::new();
            if !path.is_empty() {
                let mut acc = String::new();
                for seg in &chain {
                    acc.push_str(seg);
                    acc.push('/');
                    prefixes.push(acc.clone());
                }
            }
            let lower = self.boundaries.last().map(String::as_str).unwrap_or("");
            let (mut root, mut partial, mut unknown, mut present) = (
                Totals::default(),
                Totals::default(),
                Totals::default(),
                Totals::default(),
            );
            let mut ancestor = vec![Totals::default(); prefixes.len()];
            let mut folder_total = Totals::default();
            let mut children: BTreeMap<String, Totals> = BTreeMap::new();
            for h in rows {
                if h.current == 1 {
                    present.add(h);
                }
                if !Self::in_scope(self.scope, h) {
                    continue;
                }
                match h.path_state.as_str() {
                    "partial" => partial.add(h),
                    "unknown" => unknown.add(h),
                    _ => {}
                }
                if h.path_state != "full" {
                    continue;
                }
                root.add(h);
                for (i, pref) in prefixes.iter().enumerate() {
                    if h.name.starts_with(pref.as_str()) {
                        ancestor[i].add(h);
                    }
                }
                if path.is_empty() {
                    if let Some((name, _)) = h.name.split_once('/') {
                        if !name.is_empty() && name >= lower {
                            children.entry(name.to_string()).or_default().add(h);
                        }
                    }
                } else if let Some(rest) = h.name.strip_prefix(&path) {
                    folder_total.add(h);
                    if let Some((name, _)) = rest.split_once('/') {
                        if !name.is_empty() && name >= lower {
                            children.entry(name.to_string()).or_default().add(h);
                        }
                    }
                }
            }
            let all_children: Vec<(String, Totals)> = children.into_iter().collect();
            self.next_key = all_children.get(100).map(|(name, _)| name.clone());
            let kept: Vec<(String, Totals)> = all_children.into_iter().take(100).collect();
            self.folder_path = path.clone();
            self.can_parent = !path.is_empty();
            push(
                Branch::Folder(String::new()),
                "恢复目录".into(),
                root,
                0,
                true,
                true,
            );
            if path.is_empty() {
                for (name, t) in kept {
                    push(Branch::Folder(format!("{name}/")), name, t, 1, true, false);
                }
            } else {
                for (i, pref) in prefixes.iter().enumerate() {
                    let seg = pref
                        .trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .unwrap_or(pref)
                        .to_string();
                    let total = if i + 1 == prefixes.len() {
                        folder_total
                    } else {
                        ancestor[i]
                    };
                    push(
                        Branch::Folder(pref.clone()),
                        seg,
                        total,
                        (i + 1).min(250) as u8,
                        true,
                        true,
                    );
                }
                let depth = (prefixes.len() + 1).min(250) as u8;
                for (name, t) in kept {
                    push(
                        Branch::Folder(format!("{path}{name}/")),
                        name,
                        t,
                        depth,
                        true,
                        false,
                    );
                }
            }
            if partial.count > 0 || self.active == Branch::Partial {
                push(Branch::Partial, "部分路径".into(), partial, 0, false, false);
            }
            if unknown.count > 0 || self.active == Branch::Unknown {
                push(Branch::Unknown, "原名未知".into(), unknown, 0, false, false);
            }
            if present.count > 0 || self.active == Branch::Present {
                push(Branch::Present, "现存文件".into(), present, 0, false, false);
            }
            self.nodes = nodes;
            return;
        }
        // 文件类型模式
        let mut totals = [Totals::default(); OTHER_GROUP + 1];
        let special: Vec<(Branch, &str)> = vec![
            (Branch::Wps, "WPS 历史备份"),
            (Branch::Journal, "ext4 日志线索"),
            (Branch::Fragment, "碎片重组"),
        ];
        let mut other = vec![Totals::default(); special.len()];
        let expanded = self.expanded.clone();
        let mut children: BTreeMap<&str, Totals> = BTreeMap::new();
        let lower = self.boundaries.last().map(String::as_str).unwrap_or("");
        for h in rows {
            for ((key, _), n) in special.iter().zip(other.iter_mut()) {
                if self.contains(key, h) {
                    n.add(h);
                }
            }
            if !Self::in_scope(self.scope, h) {
                continue;
            }
            totals[0].add(h);
            let group = group_of(&h.ext);
            totals[group].add(h);
            if expanded.as_ref() == Some(&Branch::Group(group)) && h.ext.as_str() >= lower {
                children.entry(h.ext.as_str()).or_default().add(h);
            }
        }
        let ext_children: Vec<(&str, Totals)> = children.into_iter().collect();
        self.next_key = ext_children.get(100).map(|(name, _)| (*name).to_string());
        let kept: Vec<(&str, Totals)> = ext_children.into_iter().take(100).collect();
        push(Branch::All, "全部文件".into(), totals[0], 0, false, false);
        self.folder_path.clear();
        self.can_parent = false;
        for ((key, title), n) in special.iter().cloned().zip(other.iter().cloned()) {
            if n.count == 0 && key != self.active {
                continue;
            }
            push(key, title.into(), n, 0, false, false);
        }
        for (i, n) in totals.iter().enumerate().skip(1) {
            let key = Branch::Group(i);
            if n.count == 0 && self.active != key {
                continue;
            }
            let is_expanded = expanded.as_ref() == Some(&key);
            push(
                key,
                formats::GROUPS
                    .get(i)
                    .map_or("其他类型", |p| p.0)
                    .to_string(),
                *n,
                0,
                true,
                is_expanded,
            );
            if is_expanded {
                for (ext, t) in &kept {
                    let title = if ext.is_empty() {
                        "无扩展名".to_string()
                    } else {
                        ext.to_uppercase()
                    };
                    push(
                        Branch::Extension((*ext).to_string()),
                        title,
                        *t,
                        1,
                        false,
                        false,
                    );
                }
            }
        }
        self.nodes = nodes;
    }
}

#[derive(Default)]
pub struct PreviewState {
    pub hit: Option<usize>,
    pub tab: usize,
    pub title: String,
    pub summary: String,
    pub summary_tip: String,
    pub text: String,
    pub hex: String,
    pub basis: String,
    pub image: Option<egui::TextureHandle>,
    pub has_preview: bool,
    pub is_image: bool,
}

#[derive(Default)]
pub struct VerifyState {
    pub active: bool,
    pub path: Option<PathBuf>,
    pub plan: Option<Plan>,
    pub report: Report,
    pub started: bool,
    pub running: bool,
    pub search: String,
    pub filter: usize,
    pub page: usize,
    pub focus: Option<usize>,
    pub ids: Vec<usize>,
    pub folder_extensions: Vec<String>,
    pub message: Option<String>,
    pub dirty: bool,
}

impl VerifyState {
    pub fn recompute(&mut self) {
        let filter = self.filter;
        let term = self.search.trim().to_lowercase();
        self.ids.clear();
        for (i, item) in self.report.items.iter().enumerate() {
            let include = match filter {
                1 => item.state != VerifyItemState::Passed,
                2 => item.state == VerifyItemState::Passed,
                3 => item.state == VerifyItemState::Changed,
                4 => item.state == VerifyItemState::Missing,
                5 => item.state == VerifyItemState::Unreadable,
                6 => item.state == VerifyItemState::Failed,
                7 => item.expected.path.starts_with("salvage/"),
                _ => true,
            };
            if include && (term.is_empty() || item.expected.path.to_lowercase().contains(&term)) {
                self.ids.push(i);
            }
        }
        self.page = 0;
        self.dirty = false;
    }
    pub fn issues(&self) -> usize {
        self.report.total() - self.report.passed
    }
}

pub fn verify_state_label(state: VerifyItemState) -> &'static str {
    match state {
        VerifyItemState::Passed => "通过",
        VerifyItemState::Changed => "摘要不符",
        VerifyItemState::Missing => "文件缺失",
        VerifyItemState::Unreadable => "无法读取",
        VerifyItemState::Failed => "恢复失败",
    }
}
pub fn verify_advice(state: VerifyItemState) -> &'static str {
    match state {
        VerifyItemState::Passed => "两种摘要均与恢复时一致。文件内容还需用原应用打开确认。",
        VerifyItemState::Changed => {
            "副本内容与恢复时不同。请核对是否编辑过，必要时从原来源重新恢复。"
        }
        VerifyItemState::Missing => "请检查副本是否移动或改名，保留恢复时的相对路径后重新校验。",
        VerifyItemState::Unreadable => {
            "请检查读取权限、文件类型和连接状态。文件在校验中变化时也需重试。"
        }
        VerifyItemState::Failed => "恢复时未生成可校验的副本。请在原恢复任务中检查此文件并重试。",
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}
impl LogLevel {
    pub fn label(self) -> &'static str {
        match self {
            LogLevel::Info => "操作",
            LogLevel::Warn => "提醒",
            LogLevel::Error => "错误",
        }
    }
    pub fn color(self, p: &Palette) -> egui::Color32 {
        match self {
            LogLevel::Info => p.primary,
            LogLevel::Warn => p.warning,
            LogLevel::Error => p.danger,
        }
    }
}
#[derive(Clone)]
pub struct LogEntry {
    pub time: String,
    pub level: LogLevel,
    pub event: String,
    pub detail: String,
}
impl LogEntry {
    pub fn line(&self) -> String {
        format!(
            "{}    {}    {}    {}",
            self.time,
            self.level.label(),
            self.event,
            self.detail
        )
    }
}

pub struct Toast {
    pub id: u64,
    pub born: f64,
    pub icon: Icon,
    pub tone: Tone,
    pub text: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Info,
    Success,
    Warning,
    Danger,
}

#[derive(Clone)]
pub enum SessionOp {
    Scan {
        mode: String,
        restart: bool,
    },
    Names {
        manual: bool,
        auto: bool,
    },
    Review,
    Fragments,
    NextBatch,
    Assess,
    Save {
        path: PathBuf,
        then_next_batch: bool,
    },
    Load {
        path: PathBuf,
        partial: bool,
    },
}

#[derive(Clone)]
pub enum OpenAfter {
    None,
    LoadSession(PathBuf),
    StartScan { mode: String },
    Continue(String),
}

pub struct CompareDone {
    pub data: ops::CompareData,
}

pub struct PreviewContent {
    pub text: String,
    pub hex: String,
    pub image: Option<image::RgbaImage>,
}

pub enum JobDone {
    Session {
        session: Session,
        op: SessionOp,
        result: Result<()>,
    },
    Open {
        result: Result<Session>,
        after: OpenAfter,
        device: Option<(PathBuf, u64)>,
        containers: Vec<core::discover::Found>,
    },
    Interrupted(Option<Session>),
    Preview {
        session: Session,
        index: usize,
        result: Result<PreviewContent>,
    },
    Containers {
        session: Session,
        entries: Vec<crate::dialogs_extra::ContainerEntry>,
        error: Option<String>,
    },
    CompareRelated {
        session: Session,
        external: Option<Session>,
        result: Result<Box<RelatedCompareData>>,
    },
    UnlockFailed {
        session: Option<Session>,
        error: String,
    },
    Wps {
        result: Result<Session>,
    },
    Rebuild {
        session: Session,
        result: Result<serde_json::Value>,
    },
    Export {
        session: Session,
        result: Result<serde_json::Value>,
        report_only: bool,
        dest: PathBuf,
        streams: bool,
    },
    Image {
        session: Session,
        result: Result<PathBuf>,
        rescue: bool,
    },
    Verify {
        result: Result<Report>,
        path: PathBuf,
        plan: Plan,
    },
    Update {
        result: Result<Option<update::Release>>,
        auto: bool,
    },
    Install {
        result: Result<update::InstallOutcome>,
    },
    Health {
        result: Result<serde_json::Value>,
    },
    GapMap {
        result: Result<serde_json::Value>,
        path: PathBuf,
    },
    Related {
        session: Session,
        external: Option<Session>,
        reference: usize,
        result: Result<Vec<ops::RelatedRow>>,
    },
    Compare {
        session: Session,
        result: Result<ops::CompareData>,
    },
    Discover {
        session: Session,
        result: Result<Vec<jiyi_app::discover::Found>>,
    },
    VerifyLoad {
        result: Result<Plan>,
        path: PathBuf,
    },
    SelfTest {
        result: Result<serde_json::Value>,
    },
    PackageVersions {
        result: Result<String>,
    },
    DownloadUpdate {
        result: Result<update::Stage>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum JobVisual {
    Scan,
    Verify,
    Export,
    Image,
    Generic,
}

pub struct ActiveJob {
    pub title: String,
    pub detail: String,
    pub visual: JobVisual,
    pub pause: bool,
    pub cancel: bool,
    pub cancel_label: String,
    pub started: Instant,
    pub started_at: f64,
    /// 当前暂停开始时刻与累计暂停时长（用于冻结计时与平均速率）。
    pub paused_at: Option<Instant>,
    pub paused_total: Duration,
    pub rx: Receiver<JobDone>,
    pub initial_pos: u64,
    pub stopping: bool,
    pub lookup_allowed: bool,
    /// 实时扫描句柄（普通扫描使用 LiveScan 时存在）。
    pub live: Option<core::live::Handle>,
}

const EXIT_GRACE: Duration = Duration::from_secs(2);

impl ActiveJob {
    fn stop_for_exit(&self) {
        if let Some(handle) = &self.live {
            handle.stop_with_lookup(false);
        }
        core::request_stop();
        core::set_paused(false);
    }
}

/// 单版本另存时的临时状态：保存结束后恢复选择与主会话。
pub struct SingleExport {
    pub external: bool,
    pub selection: Vec<u8>,
    pub main_session: Option<Session>,
}

pub struct App {
    // 基础设施
    pub ctx: Context,
    pub assets: Arc<Assets>,
    pub time: f64,
    pub last_time: f64,
    pub live: bool,
    motion: MotionPolicy,
    pub pal: Palette,
    pub dark_target: bool,
    pub theme_t: Tween,

    // 导航与转场
    pub tab: Tab,
    pub last_view: ViewKind,
    pub view_anim: Transition,
    pub tab_anim: Tween,
    pub raid_open: bool,

    // 设备与来源
    pub devices: Vec<serde_json::Value>,
    pub device_sel: Option<usize>,
    pub session: Option<Session>,
    pub pending_session: Option<PathBuf>,
    pub mode: usize,
    pub preferred: usize,
    /// 恢复场景索引（`jiyi_app::scenarios::ALL`），None 表示自定义。
    pub scenario: Option<usize>,
    /// 当前来源中检测到的 LVM / LUKS / BitLocker 容器。
    pub containers: Vec<core::discover::Found>,
    pub has_scan: bool,
    pub unsaved: bool,
    pub in_results: bool,
    pub mem_free: Option<u64>,
    pub mem_budget: u64,
    pub next_mem: Instant,
    pub mount_at: Instant,
    pub speed_at: Instant,
    pub speed_last_pos: u64,
    pub speed_now: f32,
    pub speed_hist: VecDeque<f32>,
    pub speed_initial: u64,
    pub lookup_checked: bool,

    // 结果视图
    pub list: ListState,
    pub tree: Tree,
    pub preview: PreviewState,
    pub wps_keys: Vec<String>,
    pub wps_groups: HashMap<String, usize>,
    pub streams: bool,
    pub search_focus_request: bool,

    // 校验
    pub verify: VerifyState,

    // WPS 对比
    pub compare_busy: bool,
    pub related_external: Option<Session>,
    pub single_export: Option<SingleExport>,

    // 弹层/提示/日志
    pub modal: Option<ModalState>,
    pub modal_taken: bool,
    pub modal_close_request: bool,
    pub(crate) license_required: bool,
    pub(crate) previous_modal: Option<ModalState>,
    pub license_agreed: bool,
    pub remember_consent: bool,
    pub toasts: Vec<Toast>,
    pub next_toast: u64,
    directory_errors: (mpsc::Sender<String>, Receiver<String>),
    pub log_open: bool,
    pub log_anim: Tween,
    pub log_level: usize,
    pub log_search: String,
    pub log_focus: Option<usize>,
    pub logs: VecDeque<LogEntry>,
    /// 是否在日志中记录原始异常文本（默认关闭，可能包含路径、文件名等敏感信息）。
    pub raw_errors: bool,

    // 任务
    pub job: Option<ActiveJob>,
    pub job_visible: bool,
    // 任务接管会话后，短暂保留最后一帧，避免快速预览在首页和结果页之间闪跳。
    results_frame: Option<egui::layers::PaintList>,

    // RAID 页面状态
    pub raid: RaidState,

    // 关于/更新
    pub update_auto: bool,
    pub update_beta: bool,
    pub update_available: Option<update::Release>,
    pub update_msg: Option<Result<String>>,

    // 单实例
    pub instance: Option<std::os::unix::net::UnixDatagram>,
    pub want_quit: bool,
    quit_started: Option<Instant>,
    pub pending_request: Option<u8>,
    pub startup_done: bool,
    pub guide_after_license: bool,
    pub guide_step: usize,

    // 测试/演示
    pub demo: bool,
}

#[derive(Default)]
pub struct RaidState {
    pub level: usize,
    pub stripe: usize,
    pub offset: String,
    pub parity: usize,
    pub paths: Vec<PathBuf>,
}

impl RaidState {
    pub fn new() -> Self {
        Self {
            level: 0,
            stripe: 7,
            offset: String::new(),
            parity: 0,
            paths: Vec::new(),
        }
    }
    pub fn note(&self) -> &'static str {
        match self.level {
            0 => "至少两块成员盘，需全部在位。",
            1 => "至少两个位置，须有一个完整镜像成员。",
            2 => "至少三个位置，可用一个缺盘占位。请核对校验布局。",
            3 => "至少四个位置，相邻两盘组成一对，至少保留其中一块。",
            5 => "Linux MD：按成员内元数据识别角色与顺序，允许缺盘；无需手工填写条带。",
            _ => "至少两块成员盘，按列表顺序首尾拼接。",
        }
    }
    pub fn missing(&self) -> usize {
        self.paths.iter().filter(|p| p.as_os_str() == "-").count()
    }
    pub fn stripe_enabled(&self) -> bool {
        matches!(self.level, 0 | 2 | 3)
    }
    pub fn parity_enabled(&self) -> bool {
        self.level == 2
    }
    pub fn missing_enabled(&self) -> bool {
        (self.level == 5 || matches!(self.level, 1..=3))
            && (self.level != 2 || self.missing() == 0)
            && self.paths.len() < 32
    }
    pub fn valid(&self) -> bool {
        let count = self.paths.len();
        let missing = self.missing();
        match self.level {
            2 => count >= 3 && missing <= 1,
            3 => {
                count >= 4
                    && count.is_multiple_of(2)
                    && self
                        .paths
                        .chunks_exact(2)
                        .all(|pair| pair.iter().any(|p| p.as_os_str() != "-"))
            }
            1 => count >= 2 && missing < count,
            5 => count >= 1 && missing < count,
            _ => count >= 2 && missing == 0,
        }
    }
    pub fn options(&self) -> Result<jiyi_app::disk::Options> {
        let offset = self.offset.trim();
        Ok(jiyi_app::disk::Options {
            device: self
                .paths
                .iter()
                .any(|p| p.metadata().is_ok_and(|m| m.file_type().is_block_device())),
            raid: ["0", "1", "5", "10", "linear", "md"][self.level].into(),
            stripe: 512usize << self.stripe,
            offset: if offset.is_empty() {
                0
            } else {
                offset.parse().map_err(|_| "起点应为非负整数字节数")?
            },
            layout: [
                "left-symmetric",
                "left-asymmetric",
                "right-symmetric",
                "right-asymmetric",
            ][self.parity]
                .into(),
            ..Default::default()
        })
    }
}

pub struct AppOptions {
    pub live: bool,
    pub instance: Option<std::os::unix::net::UnixDatagram>,
    pub request: Option<u8>,
    /// 仅调试构建的离屏界面测试使用。发布构建始终检查协议。
    pub demo: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, opts: AppOptions) -> Self {
        let mut app = Self::new_with_ctx(cc.egui_ctx.clone(), opts);
        app.motion.check_renderer(cc.gl.as_deref());
        app
    }

    pub fn new_with_ctx(ctx: Context, opts: AppOptions) -> Self {
        theme::install_fonts(&ctx);
        let assets = Arc::new(Assets::load(&ctx));
        let live = opts.live;
        let pal = Palette::light();
        theme::apply_style(&ctx, &pal);
        let t = ctx.input(|i| i.time);
        let mem_free = available();
        let mut app = Self {
            ctx,
            assets,
            time: t,
            last_time: t,
            live,
            motion: MotionPolicy::new(live),
            pal,
            dark_target: false,
            theme_t: Tween::new(0.0, t),
            tab: Tab::Disk,
            last_view: ViewKind::Home,
            view_anim: Transition::start(t - 1.0, 0.01),
            tab_anim: Tween::new(0.0, t),
            raid_open: false,
            devices: Vec::new(),
            device_sel: None,
            session: None,
            pending_session: None,
            mode: 0,
            preferred: 0,
            scenario: None,
            containers: Vec::new(),
            has_scan: false,
            unsaved: false,
            in_results: false,
            mem_free,
            mem_budget: budget(mem_free, 0),
            next_mem: Instant::now(),
            mount_at: Instant::now(),
            speed_at: Instant::now(),
            speed_last_pos: 0,
            speed_now: 0.0,
            speed_hist: VecDeque::new(),
            speed_initial: 0,
            lookup_checked: true,
            list: ListState {
                dirty: true,
                ..Default::default()
            },
            tree: Tree::default(),
            preview: PreviewState::default(),
            wps_keys: Vec::new(),
            wps_groups: HashMap::new(),
            streams: false,
            search_focus_request: false,
            verify: VerifyState::default(),
            compare_busy: false,
            related_external: None,
            single_export: None,
            modal: None,
            modal_taken: false,
            modal_close_request: false,
            license_required: false,
            previous_modal: None,
            license_agreed: false,
            remember_consent: false,
            toasts: Vec::new(),
            next_toast: 0,
            directory_errors: mpsc::channel(),
            log_open: false,
            log_anim: Tween::new(0.0, t),
            log_level: 0,
            log_search: String::new(),
            log_focus: None,
            logs: VecDeque::new(),
            raw_errors: false,
            job: None,
            job_visible: false,
            results_frame: None,
            raid: RaidState::new(),
            update_auto: false,
            update_beta: false,
            update_available: None,
            update_msg: None,
            instance: opts.instance,
            want_quit: false,
            quit_started: None,
            pending_request: opts.request,
            startup_done: false,
            guide_after_license: false,
            guide_step: 0,
            demo: cfg!(debug_assertions) && opts.demo,
        };
        // 启动：协议与用户指引（演示/快照模式跳过）
        if !app.demo && (live || !core::accepted()) {
            app.guide_after_license = true;
            app.open_modal(ModalKind::License);
        }
        app.log(
            LogLevel::Info,
            "桌面启动",
            if live { "内存模式" } else { "安装模式" },
        );
        app
    }

    // ------------------------------------------------------------------
    // 基础辅助
    // ------------------------------------------------------------------

    pub fn cx(&self) -> Palette {
        self.pal
    }

    pub fn page_color(&self) -> Palette {
        self.pal
    }

    pub fn log(&mut self, level: LogLevel, event: &str, detail: &str) {
        if self.logs.len() == 1000 {
            self.logs.pop_front();
        }
        self.logs.push_back(LogEntry {
            time: core::date(core::now()),
            level,
            event: event.into(),
            detail: detail.into(),
        });
    }

    /// 弹窗、内嵌错误和日志共用同一明文开关。摘要只能来自程序内置文案。
    pub(crate) fn error_text(&self, summary: &str, raw: &str) -> String {
        if self.raw_errors && !raw.is_empty() {
            let original: String = core::clean(raw).chars().take(800).collect();
            return format!("{summary}｜原始异常：{original}");
        }
        summary.to_owned()
    }

    pub fn log_error(&mut self, event: &str, summary: &str, raw: &str) {
        self.log(LogLevel::Error, event, &self.error_text(summary, raw));
    }

    pub(crate) fn error_detail(&self, e: impl std::fmt::Display) -> String {
        let raw = e.to_string();
        let summary = if raw.contains("临时镜像清理失败") {
            "临时镜像清理失败。请检查本次选择的目标目录中是否残留 disk.img.partial 文件。"
        } else if raw.contains("Permission denied") || raw.contains("权限") {
            "当前账户无法访问所选位置。请检查来源的读取权限和目标目录的写入权限。"
        } else if raw.contains("内存") || raw.contains("Cannot allocate memory") {
            "可用内存不足或会话超出索引预算。请释放内存或缩小扫描范围后重试。"
        } else if raw.contains("变化") || raw.contains("不匹配") || raw.contains("来源不符")
        {
            "来源已变化或与原记录不符。请核对设备、镜像或会话后重新选择。"
        } else if raw.contains("签名") || raw.contains("摘要") {
            "签名或摘要校验未通过。请核对文件来源和完整性。"
        } else if raw.starts_with(core::luks::PBKDF2_TIME_ERROR) {
            core::luks::PBKDF2_TIME_ERROR
        } else if raw.starts_with(core::luks::PBKDF2_LIMIT_ERROR) {
            core::luks::PBKDF2_LIMIT_ERROR
        } else if raw.contains("口令") || raw.contains("密码") || raw.contains("解锁") {
            "解锁未完成。请核对所选卷、密钥槽和口令。"
        } else if raw.contains("No space left") || raw.contains("空间不足") {
            "目标位置空间不足。请选择容量足够的其他磁盘。"
        } else if raw.contains("已存在") || raw.contains("File exists") {
            "目标已存在。请使用新的名称或目录。"
        } else if raw.contains("No such file") || raw.contains("不存在") {
            "找不到所选文件或目录。请检查路径和设备连接。"
        } else if raw.contains("EIO")
            || raw.contains("Input/output error")
            || raw.contains("读取失败")
        {
            "读取数据时出现错误。请检查设备连接及介质状态。"
        } else if raw.contains("会话") {
            "会话处理失败。请核对文件版本、完整性和对应的来源。"
        } else {
            "请核对所选文件、设备和操作条件后重试。需要详细原因时，可在运行日志中开启原始异常信息。"
        };
        self.error_text(summary, &raw)
    }

    pub fn error_with_event(&mut self, event: &str, e: impl std::fmt::Display) {
        let detail = self.error_detail(e);
        self.log(LogLevel::Error, event, &detail);
        self.error_modal(event, &detail);
    }

    pub(crate) fn open_directory(&self, path: PathBuf) {
        let errors = self.directory_errors.0.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            if let Err(error) = ops::open_directory(&path) {
                let _ = errors.send(error.to_string());
                ctx.request_repaint();
            }
        });
    }

    pub fn toast(&mut self, tone: Tone, text: impl Into<String>) {
        let icon = match tone {
            Tone::Info => Icon::Info,
            Tone::Success => Icon::CheckCircle,
            Tone::Warning => Icon::AlertTriangle,
            Tone::Danger => Icon::XCircle,
        };
        self.next_toast += 1;
        self.toasts.push(Toast {
            id: self.next_toast,
            born: self.time,
            icon,
            tone,
            text: text.into(),
        });
        if self.toasts.len() > 5 {
            self.toasts.remove(0);
        }
        self.ctx.request_repaint();
    }

    pub fn error_modal(&mut self, title: &str, body: &str) {
        self.open_modal(ModalKind::Message(MessageDialog {
            title: title.into(),
            body: body.into(),
            tone: Tone::Danger,
            icon: Icon::AlertCircle,
            open_dir: None,
        }));
    }

    pub fn error(&mut self, e: impl std::fmt::Display) {
        self.error_with_event("操作未完成", e);
    }

    pub fn open_modal(&mut self, kind: ModalKind) {
        if self.license_required {
            return;
        }
        if matches!(kind, ModalKind::License) {
            self.license_required = true;
        }
        self.ctx.memory_mut(|m| {
            m.close_popup();
            m.stop_text_input();
        });
        if matches!(kind, ModalKind::Guide) {
            self.guide_step = 0;
        }
        let replaced = self.modal.replace(ModalState {
            kind,
            opened: self.time,
            closing: None,
        });
        if let Some(old) = replaced {
            self.on_modal_closed(&old.kind);
        }
        self.modal_taken = false;
        self.modal_close_request = false;
    }

    pub fn close_modal(&mut self) {
        if self.license_required {
            return;
        }
        if self.modal_taken {
            self.modal_close_request = true;
            return;
        }
        if let Some(m) = &mut self.modal {
            if m.closing.is_none() {
                m.closing = Some(self.time);
            }
        }
    }

    /// 立即替换/关闭（用于链式流程）。
    pub fn take_modal(&mut self) -> Option<ModalKind> {
        if self.license_required {
            return None;
        }
        self.modal.take().map(|m| m.kind)
    }

    pub fn view_kind(&self) -> ViewKind {
        if self.verify.active {
            ViewKind::Verify
        } else if self.raid_open {
            ViewKind::Raid
        } else if let Some(s) = &self.session {
            if self.in_results {
                if s.mode == "wps" {
                    ViewKind::Wps
                } else {
                    ViewKind::Results
                }
            } else {
                ViewKind::Home
            }
        } else {
            ViewKind::Home
        }
    }

    pub fn tab_for_view(&self, v: ViewKind) -> Tab {
        match v {
            ViewKind::Verify => Tab::Verify,
            ViewKind::Wps => Tab::Wps,
            _ => Tab::Disk,
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    pub fn modal_open(&self) -> bool {
        self.license_required || self.modal_taken || self.modal.is_some()
    }

    pub fn quit(&mut self, ctx: &Context) {
        self.want_quit = true;
        if let Some(job) = &self.job {
            self.quit_started = Some(Instant::now());
            job.stop_for_exit();
            ctx.request_repaint();
        } else {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn confirm_exit(&mut self, ctx: &Context) {
        if self.want_quit || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        let busy = self.busy() || self.verify.running;
        if !busy && !(self.unsaved && self.session.is_some()) {
            return;
        }
        ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        if self.confirming_exit() || self.license_required {
            return;
        }
        self.previous_modal = self.modal.take();
        self.open_modal(ModalKind::Confirm(ConfirmDialog {
            title: "退出辑佚数据恢复？".into(),
            body: if busy {
                "任务仍在运行。退出将停止任务，尚未保存的结果和断点会丢失。"
            } else {
                "当前结果尚未保存。退出将丢失内存中的结果、勾选和断点。"
            }
            .into(),
            confirm: if busy { "停止并退出" } else { "退出" }.into(),
            cancel: "返回".into(),
            tone: Tone::Danger,
            icon: Icon::AlertTriangle,
            require_check: None,
            checked: false,
            action: ConfirmAction::Exit,
        }));
    }

    fn confirming_exit(&self) -> bool {
        matches!(self.modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Confirm(d)) if matches!(d.action, ConfirmAction::Exit))
    }

    pub fn memory_text(&self) -> String {
        format!(
            "可用内存  {}     索引预算  {}",
            self.mem_free.map(human).unwrap_or_else(|| "未知".into()),
            human(self.mem_budget)
        )
    }

    pub fn refresh_devices(&mut self) -> bool {
        match core::devices() {
            Ok(list) => {
                self.devices = list;
                let n = self.devices.len();
                self.log(LogLevel::Info, "读取设备列表", &format!("{n} 个设备与分区"));
                true
            }
            Err(e) => {
                // 列表失效后，不能让旧行指向热插拔后复用同一路径的另一块盘。
                self.devices.clear();
                self.device_sel = None;
                self.log_error("读取设备列表", "失败", &e.to_string());
                self.toast(
                    Tone::Warning,
                    "无法读取设备列表，请刷新重试或打开镜像文件。",
                );
                false
            }
        }
    }

    // ------------------------------------------------------------------
    // 视图过滤与统计
    // ------------------------------------------------------------------

    pub fn wps_mode(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.mode == "wps")
    }

    pub fn result_scope(&self) -> usize {
        match self.tree.active {
            Branch::Present => SCOPE_PRESENT,
            Branch::Wps => SCOPE_WPS,
            _ => self.list.query.scope,
        }
    }

    pub fn set_result_scope(&mut self, scope: usize) {
        // 从独立入口切回常规结果时，解除该入口的专用筛选。
        match self.tree.active {
            Branch::Present => self.tree.directory(),
            Branch::Wps => self.tree.clear(),
            _ => {}
        }
        if self.tree.folders {
            match scope {
                SCOPE_PRESENT => self.tree.active = Branch::Present,
                4 => self.tree.active = Branch::Partial,
                5 => self.tree.active = Branch::Unknown,
                3 if !matches!(self.tree.active, Branch::Folder(_)) => self.tree.directory(),
                _ => {}
            }
        }
        self.tree.boundaries.clear();
        self.list.query.scope = scope;
        self.list.page = 0;
        self.list.dirty = true;
    }

    /// 工具栏和侧栏共同限定的结果。读取当前查询范围，弹窗无需先重建树。
    fn base_filter(&self) -> impl Fn(&(usize, &Hit)) -> bool + '_ {
        let wps = self.wps_mode();
        let q = &self.list.query;
        let search = core::live::SearchTerms::new(&q.search);
        let days = [0, 1, 7, 30][q.period];
        let after = now().saturating_sub(days * 86400);
        move |&(i, h): &(usize, &Hit)| {
            if q.only && h.selected == 0 || q.kind != 0 && group_of(&h.ext) != q.kind {
                return false;
            }
            if wps {
                let key = self.wps_keys.get(i);
                if days > 0 && u64::from(h.time) < after
                    || q.multiple
                        && self
                            .wps_groups
                            .get(key.map(String::as_str).unwrap_or(""))
                            .copied()
                            .unwrap_or(0)
                            < 2
                    || self
                        .list
                        .same
                        .as_ref()
                        .is_some_and(|same| key != Some(same))
                {
                    return false;
                }
            } else if !Tree::matches(q.scope, &self.tree.active, h) {
                return false;
            }
            search.matches(h, wps, &mut String::new())
        }
    }

    fn base_hits(&self) -> impl Iterator<Item = &Hit> {
        self.session
            .iter()
            .flat_map(|s| &s.index.rows)
            .enumerate()
            .filter(self.base_filter())
            .map(|(_, h)| h)
    }

    pub(crate) fn filter_preview(&self, filter: &Filter) -> (usize, usize) {
        let matches = filter.matcher();
        let mut total = 0;
        let mut matched = 0;
        for hit in self.base_hits() {
            total += 1;
            matched += usize::from(matches(hit));
        }
        (total, matched)
    }

    pub(crate) fn filter_extensions(&self) -> Vec<(String, usize)> {
        // 异常目录可能包含大量随机后缀。内置类型始终保留，其他类型限制选项数。
        const OTHER_LIMIT: usize = 512;
        let mut counts: HashMap<&str, usize> = HashMap::new();
        let mut other = 0;
        for hit in self.base_hits() {
            let ext = hit.ext.as_str();
            if ext.is_empty() {
                continue;
            }
            if let Some(count) = counts.get_mut(ext) {
                *count += 1;
                continue;
            }
            if group_of(ext) == OTHER_GROUP {
                if other >= OTHER_LIMIT
                    || ext.chars().count() > 16
                    || !ext
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '+'))
                {
                    continue;
                }
                other += 1;
            }
            counts.insert(ext, 1);
        }
        let mut options: Vec<_> = counts
            .into_iter()
            .map(|(ext, count)| (ext.to_owned(), count))
            .collect();
        options.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        options
    }

    pub fn recompute_list(&mut self) {
        let Some(s) = &self.session else {
            self.list.ids.clear();
            self.list.dirty = false;
            return;
        };
        let wps = s.mode == "wps";
        let q = &self.list.query;
        self.tree.scope = if wps { SCOPE_ALL } else { q.scope };
        let matches = self.list.filter.matcher();
        let mut ids = Vec::new();
        let (mut checked, mut office, mut bytes) = (0usize, 0usize, 0u64);
        let (mut present, mut checked_present) = (0, 0);
        // 勾选汇总包含当前筛选隐藏的文件，与结果匹配共用一次遍历。
        let rows = s.index.rows.iter().enumerate().inspect(|(_, h)| {
            if !wps && h.current == 1 {
                present += 1;
                checked_present += usize::from(h.selected == 1);
            }
            if h.selected == 1 {
                checked += 1;
                office += usize::from(is_office(&h.ext));
                bytes = bytes.saturating_add(h.size);
            }
        });
        for (i, h) in rows.filter(self.base_filter()) {
            if matches(h) {
                ids.push(i);
            }
        }
        let rows = &s.index.rows;
        match q.order {
            1 => ids.sort_by_key(|&i| std::cmp::Reverse(rows[i].size)),
            2 => ids.sort_by_key(|&i| std::cmp::Reverse(rows[i].time)),
            3 => ids.sort_by(|&i, &j| rows[i].name.cmp(&rows[j].name)),
            4 => ids.sort_by(|&i, &j| rows[i].grade.cmp(&rows[j].grade)),
            5 => ids.sort_by(|&i, &j| rows[i].mode.cmp(&rows[j].mode)),
            _ => {}
        }
        self.list.ids = ids;
        self.list.checked = checked;
        self.list.present = present;
        self.list.checked_present = checked_present;
        self.list.office = office;
        self.list.bytes = bytes;
        self.list.dirty = false;
        let total = self.list.ids.len();
        self.list.page = self.list.page.min(total.saturating_sub(1) / PAGE_SIZE);
        self.tree.rebuild(&s.index.rows);
        self.list.folder_extensions.clear();
        if self.tree.folders {
            let mut set = std::collections::BTreeSet::new();
            if !self.list.filter.ext.is_empty() {
                set.insert(self.list.filter.ext.to_lowercase());
            }
            for h in &s.index.rows {
                if !h.ext.is_empty() && self.tree.contains(&self.tree.active, h) {
                    set.insert(h.ext.clone());
                    if set.len() > 500 {
                        break;
                    }
                }
            }
            self.list.folder_extensions.push(String::new());
            self.list.folder_extensions.extend(set);
        }
    }

    pub fn max_page(&self) -> usize {
        self.list.ids.len().div_ceil(PAGE_SIZE).max(1)
    }

    pub fn filter_count(&self) -> usize {
        let f = &self.list.filter;
        [
            !f.ext.is_empty(),
            !f.folder.is_empty(),
            f.grade > 0,
            f.min > 0 || f.max > 0,
            f.assessment > 0,
        ]
        .into_iter()
        .filter(|v| *v)
        .count()
    }

    pub fn selection_changed(&mut self) {
        self.unsaved = true;
        self.list.dirty = true;
    }

    pub fn clear_preview(&mut self) {
        self.preview = PreviewState::default();
    }

    /// 单击一行：加载预览、恢复依据与十六进制。
    pub fn focus_hit(&mut self, row_index: usize) {
        if self.session.is_none() {
            return;
        }
        if self.busy() {
            return;
        }
        self.list.focus = Some(row_index);
        let h = {
            let s = self.session.as_ref().unwrap();
            match s.index.rows.get(row_index) {
                Some(h) => h.clone(),
                None => return,
            }
        };
        self.preview.hit = Some(row_index);
        self.preview.tab = 0;
        self.preview.title = h.name.rsplit('/').next().unwrap_or(&h.name).to_string();
        self.preview.has_preview = false;
        self.preview.is_image = false;
        let state = match h.path_state.as_str() {
            "full" => "已找到目录链",
            "partial" => "部分名称或路径",
            _ => "未找到原名",
        };
        let when = if h.time == 0 {
            "时间未知".to_string()
        } else {
            core::date(h.time.into())
        };
        let status = if h.current == 1 {
            "现存记录"
        } else {
            "删除或残留线索"
        };
        self.preview.summary = if h.backup.is_some() {
            format!("{when}   ·   {}", human(h.size))
        } else {
            format!("{}    {} 级   ·   {state}", human(h.size), h.grade)
        };
        self.preview.summary_tip = h.why.clone();
        let check_label = core::scan::checks()
            .get(&h.assessment)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        self.preview.basis = format!(
            "{}\n\n{} 级  ·  {}  ·  {status}\n{state}  ·  {when}\n\n检查结果\n    {}  {}\n\n恢复依据\n    {}\n\n其他名称\n{}\n\n数据范围（偏移与长度）\n    {:?}",
            h.name,
            h.grade,
            human(h.size),
            check_label,
            h.assessment_detail,
            h.why,
            h.alternates.join("\n    "),
            h.ranges
        );
        if !h.uncertain.is_empty() {
            self.preview.basis.push_str(&format!(
                "\n\n待核对区间（文件内偏移与长度，单位为字节）\n    {:?}",
                h.uncertain
            ));
        }
        self.preview.text = "正在读取预览…".into();
        self.preview.hex.clear();
        crate::actions::spawn_session(
            self,
            crate::actions::JobMeta::new("读取预览", "读取并解析文件内容", JobVisual::Generic)
                .cancel("停止"),
            move |s| {
                core::running()?;
                let p = files::preview(&mut s.src, &h)?;
                core::running()?;
                let image = ops::decode_preview_image(&p.data);
                core::running()?;
                let text = if h.backup.is_some() {
                    format!("{}\n\n{}", h.why, p.text)
                } else {
                    p.text
                };
                Ok(PreviewContent {
                    text,
                    hex: p.hex,
                    image,
                })
            },
            move |session, result| JobDone::Preview {
                session,
                index: row_index,
                result,
            },
        );
    }

    pub(crate) fn finish_preview(&mut self, index: usize, result: Result<PreviewContent>) {
        if self.preview.hit != Some(index) {
            return;
        }
        self.preview.image = None;
        match result {
            Ok(content) => {
                self.preview.text = content.text;
                self.preview.hex = content.hex;
                if let Some(img) = content.image {
                    let tex =
                        crate::assets::upload_rgba(&self.ctx, &format!("preview-{index}"), &img);
                    self.preview.image = Some(tex);
                    self.preview.is_image = true;
                }
            }
            Err(e) => {
                self.preview.text = self.error_detail(&e);
                self.log_error("读取预览", "无法读取文件预览", &e.to_string());
            }
        }
        self.preview.has_preview = true;
    }

    // ------------------------------------------------------------------
    // 单实例与定时轮询
    // ------------------------------------------------------------------

    pub fn poll_instance(&mut self, ctx: &Context) {
        let Some(channel) = &self.instance else {
            return;
        };
        ctx.request_repaint_after(Duration::from_secs(1));
        // 每帧限制处理量，避免密集重复启动拖住窗口。
        let mut msgs = Vec::new();
        for _ in 0..16 {
            match crate::instance::receive(channel) {
                Ok(Some(request)) => msgs.push(request),
                Ok(None) => continue,
                Err(_) => break,
            }
        }
        for (mode_byte, req) in msgs {
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
            if self.modal_open() || self.busy() || !self.startup_done {
                continue;
            }
            if (mode_byte == b'M') != self.live {
                self.open_modal(ModalKind::Message(MessageDialog {
                    title: "已有窗口正在运行".into(),
                    body: "如需切换内存模式，请先保存当前会话并退出后重新打开。".into(),
                    tone: Tone::Info,
                    icon: Icon::Info,
                    open_dir: None,
                }));
            } else if req == 3 && !self.wps_mode() {
                self.open_modal(ModalKind::Confirm(ConfirmDialog {
                    title: "打开 WPS 历史备份？".into(),
                    body: "另一个启动请求希望读取当前用户的 WPS 备份目录。继续会离开当前页面并释放内存中的扫描结果和断点。".into(),
                    confirm: "打开备份".into(), cancel: "取消".into(),
                    tone: Tone::Warning, icon: Icon::AlertTriangle, require_check: None,
                    checked: false, action: ConfirmAction::WpsDefault,
                }));
            } else if (2..=7).contains(&req) {
                crate::actions::handle_request(self, req);
            }
        }
    }

    pub(crate) fn interrupt_job(&mut self, session: Option<Session>, reason: &str) {
        self.job = None;
        self.job_visible = false;
        core::reset_control();
        if self.verify.running {
            self.verify.running = false;
            self.verify.started = false;
        }
        if let Some(session) = session {
            self.unsaved |= !session.index.rows.is_empty() || !session.points.is_empty();
            self.session = Some(session);
            self.list.dirty = true;
        }
        self.compare_busy = false;
        crate::actions::restore_single(self);
        self.log_error("后台任务", "任务异常中断", reason);
        self.error_modal(
            "操作未完成",
            &self.error_text("任务异常中断，请检查来源并重试。", reason),
        );
    }

    pub fn poll_job(&mut self, ctx: &Context) {
        let Some(job) = &self.job else {
            self.job_visible = false;
            return;
        };
        match job.rx.try_recv() {
            Ok(done) => {
                let cancelled = job.cancel
                    && core::stopped()
                    && matches!(
                        done,
                        JobDone::Open { .. }
                            | JobDone::Health { .. }
                            | JobDone::Containers { .. }
                            | JobDone::Preview { .. }
                            | JobDone::CompareRelated { .. }
                    );
                let duration = format!("耗时 {:.2} 秒", job.started.elapsed().as_secs_f64());
                let title = job.title.clone();
                self.log(LogLevel::Info, &title, &duration);
                self.job_visible = false;
                core::reset_control();
                if cancelled {
                    self.job = None;
                    match done {
                        // Independent read-only jobs may complete between Stop and this poll.
                        JobDone::Open { .. } | JobDone::Health { .. } => {
                            self.log(LogLevel::Info, &title, "已停止");
                            self.toast(Tone::Info, format!("{title}已停止"));
                        }
                        JobDone::Containers { session, .. } => self.session = Some(session),
                        JobDone::CompareRelated {
                            session, external, ..
                        } => {
                            self.session = Some(session);
                            self.related_external = external;
                        }
                        JobDone::Preview { session, .. } => {
                            self.session = Some(session);
                            self.preview.text = "已停止读取预览".into();
                            self.preview.has_preview = true;
                        }
                        _ => unreachable!(),
                    }
                    return;
                }
                self.finish_job(done, ctx);
            }
            Err(mpsc::TryRecvError::Empty) => {
                let elapsed = job.started.elapsed();
                let show_after = Duration::from_millis(220);
                self.job_visible = elapsed >= show_after;
                // 动画帧由绘制处单独调度，静态任务只需刷新计数，完成时工作线程会唤醒界面。
                ctx.request_repaint_after(if self.job_visible {
                    Duration::from_millis(250)
                } else {
                    show_after - elapsed
                });
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.interrupt_job(None, "工作线程连接已关闭");
            }
        }
    }

    pub fn tick_timers(&mut self) {
        if self.next_mem.elapsed() >= Duration::from_secs(1) {
            self.mem_free = available();
            self.mem_budget = budget(self.mem_free, 0);
            self.next_mem = Instant::now();
        }
        // 来源挂载状态轮询（探测到变化时提示一次）
        self.poll_mounts();
        // 提示自动过期
        let now = self.time;
        self.toasts.retain(|t| now - t.born < 4.2);
        self.poll_startup();
    }

    fn poll_mounts(&mut self) {
        if self.mount_at.elapsed() < Duration::from_secs(5) {
            return;
        }
        self.mount_at = Instant::now();
        if self.verify.active || self.job.is_some() {
            return;
        }
        let changed = match self.session.as_mut() {
            Some(s) if s.src.raw => s.src.refresh_mounts(),
            _ => return,
        };
        match changed {
            Ok(true) => {
                if let Some(s) = &self.session {
                    let w = s.src.warning();
                    if !w.is_empty() {
                        self.toast(Tone::Warning, w);
                    }
                }
            }
            Ok(false) => {}
            Err(_) => {
                self.toast(Tone::Warning, "无法获取来源挂载状态，请检查设备连接。");
            }
        }
    }

    fn poll_startup(&mut self) {
        if self.startup_done || self.modal_open() || self.busy() || self.want_quit {
            return;
        }
        self.startup_done = true;
        if self.demo {
            return;
        }
        self.refresh_devices();
        if let Some(req) = self.pending_request.take() {
            crate::actions::handle_request(self, req);
        } else if !self.live && update::automatic() {
            crate::actions::start_update_check(self, true);
        }
    }

    // ------------------------------------------------------------------
    // 主壳层
    // ------------------------------------------------------------------

    pub fn shell(&mut self, ui: &mut Ui, cx: &Cx) {
        // 背景和任务面板共用同一份进度，暂停或等待内存时一起停下。
        let live = self
            .job
            .as_ref()
            .and_then(|job| job.live.as_ref())
            .map(|h| h.snapshot());
        let active = (self.job_visible || self.verify.running)
            && live.as_ref().map_or_else(
                || !core::is_paused() && !core::stopped() && !core::low_memory(),
                |s| s.status == core::live::Status::Running && !s.memory_wait,
            );
        paint_backdrop(ui, cx, active);
        // 顶栏
        let (bar_rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 66.0), Sense::hover());
        let busy = self.job.is_some();
        self.topbar(ui, cx, bar_rect, busy);
        // 内容区域固定从顶栏底部开始，不依赖游标状态
        let content = Rect::from_min_max(
            Pos2::new(bar_rect.left(), bar_rect.bottom()),
            Pos2::new(bar_rect.right(), ui.max_rect().bottom()),
        );
        let inner = content.shrink2(Vec2::new(22.0, 12.0));
        ui.allocate_rect(content, Sense::hover());
        overlay_ui(ui, inner, Layout::top_down(Align::Min), |ui| {
            if self.job_visible {
                pages::task_page(self, ui, cx, live);
                return;
            }
            let vk = self.view_kind();
            if vk != self.last_view {
                self.last_view = vk;
                self.view_anim = Transition::start(self.time, 0.3);
            }
            self.view_anim.settle_if_reduced(ui.ctx());
            let p = self.view_anim.progress(self.time);
            if self.view_anim.active(self.time) {
                ui.ctx().request_repaint();
            }
            let shifted = inner.translate(Vec2::new(0.0, (1.0 - p) * 14.0));
            overlay_ui(ui, shifted, Layout::top_down(Align::Min), |ui| {
                ui.set_opacity(p.clamp(0.0, 1.0));
                match vk {
                    ViewKind::Home => pages::home_page(self, ui, cx),
                    ViewKind::Raid => pages::raid_page(self, ui, cx),
                    ViewKind::Results => pages::results_page(self, ui, cx),
                    ViewKind::Wps => pages::wps_page(self, ui, cx),
                    ViewKind::Verify => pages::verify_page(self, ui, cx),
                }
            });
        });
    }

    pub fn topbar(&mut self, ui: &mut Ui, cx: &Cx, rect: Rect, busy: bool) {
        let pal = cx.pal;
        let painter = ui.painter().clone();
        painter.rect_filled(rect, 0.0, pal.card);
        painter.line_segment(
            [
                Pos2::new(rect.left(), rect.bottom()),
                Pos2::new(rect.right(), rect.bottom()),
            ],
            Stroke::new(1.0_f32, pal.border.gamma_multiply(0.65)),
        );
        let left_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 24.0, rect.top()),
            Pos2::new(rect.left() + 24.0 + 760.0, rect.bottom()),
        );
        overlay_ui(ui, left_rect, Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            // 品牌
            let (logo_rect, _) = ui.allocate_exact_size(Vec2::splat(38.0), Sense::hover());
            ui.painter().image(
                self.assets.logo().id(),
                logo_rect,
                Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
                egui::Color32::WHITE,
            );
            ui.add_space(8.0);
            let brand_font = font_semi(21.0);
            let galley = ui
                .painter()
                .layout_no_wrap("辑佚数据恢复".into(), brand_font, pal.text);
            let (r, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
            ui.painter().galley(r.min, galley, pal.text);
            ui.add_space(10.0);
            let (div_rect, _) = ui.allocate_exact_size(Vec2::new(1.0, 20.0), Sense::hover());
            ui.painter().rect_filled(
                div_rect,
                CornerRadius::same(1),
                pal.border.gamma_multiply(0.8),
            );
            ui.add_space(10.0);

            // 主导航
            let cur_tab = self.tab_for_view(self.view_kind());
            let tabs = [
                (Icon::Drive, "磁盘恢复", Tab::Disk),
                (Icon::Wps, "WPS 历史备份", Tab::Wps),
                (Icon::Shield, "校验恢复结果", Tab::Verify),
            ];
            let current_index = match cur_tab {
                Tab::Disk => 0usize,
                Tab::Wps => 1,
                Tab::Verify => 2,
            };
            // 选中指示条滑动
            self.tab_anim.set(current_index as f32, self.time, 0.28);
            self.tab_anim.settle_if_reduced(ui.ctx());
            let t = self.tab_anim.value(self.time);
            if self.tab_anim.active(self.time) {
                ui.ctx().request_repaint();
            }
            // 先量宽度
            let widths: Vec<f32> = tabs
                .iter()
                .map(|(_, label, _)| {
                    let g = ui.painter().layout_no_wrap(
                        (*label).to_owned(),
                        font_medium(14.0),
                        pal.text,
                    );
                    g.size().x + 18.0 + 6.0 + 22.0
                })
                .collect();
            let total_w: f32 = widths.iter().sum::<f32>() + 4.0 * 2.0;
            let (nav_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, 42.0), Sense::hover());
            let nr = Rect::from_min_size(
                Pos2::new(nav_rect.left() + 2.0, nav_rect.top() + 3.0),
                Vec2::new(total_w - 4.0, 36.0),
            );
            // 按各标签宽度在目标索引之间插值指示条位置与宽度
            let pos_idx = t.clamp(0.0, 2.0);
            let (x, width_interp) = if pos_idx <= 1.0 {
                (
                    nr.left() + lerp(0.0, widths[0], pos_idx),
                    lerp(widths[0], widths[1], pos_idx),
                )
            } else {
                (
                    nr.left() + widths[0] + lerp(0.0, widths[1], pos_idx - 1.0),
                    lerp(widths[1], widths[2], pos_idx - 1.0),
                )
            };
            let ind =
                Rect::from_min_size(Pos2::new(x, nr.top()), Vec2::new(width_interp, nr.height()));
            ui.painter()
                .rect_filled(ind, CornerRadius::same(10), pal.primary_soft);
            let line = Rect::from_center_size(
                Pos2::new(ind.center().x, rect.bottom() - 1.5),
                Vec2::new(ind.width() - 24.0, 3.0),
            );
            ui.painter().rect_filled(line, 2.0, pal.primary);
            let mut clicked_tab = None;
            let mut x = nr.left();
            for (i, ((icon, label, tab), w)) in tabs.iter().zip(&widths).enumerate() {
                let tr = Rect::from_min_size(Pos2::new(x, nr.top()), Vec2::new(*w, nr.height()));
                let resp = ui.interact(tr, Id::new(("nav-tab", i)), Sense::click());
                let resp = if busy {
                    resp
                } else {
                    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                };
                resp.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        !busy,
                        cur_tab == *tab,
                        *label,
                    )
                });
                let active_t = (1.0 - (pos_idx - i as f32).abs()).clamp(0.0, 1.0);
                let hover_t = animate_bool(
                    ui.ctx(),
                    resp.id.with("h"),
                    !busy && resp.hovered() && cur_tab != *tab,
                    0.12,
                    ease_out_cubic,
                );
                if !busy && resp.clicked() {
                    clicked_tab = Some(*tab);
                }
                let tint = if active_t > 0.5 {
                    pal.primary
                } else {
                    gradient_mix(pal.text_muted, pal.text, hover_t)
                };
                let icon_size = 17.0;
                let text_font = if active_t > 0.5 {
                    font_semi(14.2)
                } else {
                    font_medium(14.2)
                };
                let g = ui
                    .painter()
                    .layout_no_wrap((*label).to_owned(), text_font, tint);
                let content_w = icon_size + 6.0 + g.size().x;
                let start_x = tr.center().x - content_w * 0.5;
                self.assets.paint(
                    &ui.painter().clone(),
                    *icon,
                    Pos2::new(start_x + icon_size * 0.5, tr.center().y),
                    icon_size,
                    tint,
                );
                ui.painter().galley(
                    Pos2::new(start_x + icon_size + 6.0, tr.center().y - g.size().y * 0.5),
                    g,
                    tint,
                );
                x += w;
            }
            if !busy {
                if let Some(tab) = clicked_tab {
                    crate::actions::switch_tab(self, tab);
                }
            }
        });

        if rect.width() >= if self.live { 1100.0 } else { 1020.0 } {
            let anchor = Pos2::new(
                rect.right() - if self.live { 400.0 } else { 316.0 },
                rect.center().y,
            );
            self.assets.paint(
                &painter,
                Icon::Shield,
                anchor - Vec2::new(60.0, 0.0),
                16.0,
                pal.accent,
            );
            painter.text(
                anchor,
                Align2::RIGHT_CENTER,
                "只读访问",
                font_medium(12.0),
                pal.accent,
            );
            let x = anchor.x + 18.0;
            painter.line_segment(
                [
                    Pos2::new(x, rect.center().y - 9.0),
                    Pos2::new(x, rect.center().y + 9.0),
                ],
                Stroke::new(1.0_f32, pal.border_strong),
            );
        }
        // 右侧工具按钮
        let right_w = if self.live { 352.0 } else { 264.0 };
        let right_rect = Rect::from_min_max(
            Pos2::new(rect.right() - 24.0 - right_w, rect.top()),
            Pos2::new(rect.right() - 24.0, rect.bottom()),
        );
        overlay_ui(ui, right_rect, Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let about = icon_btn(
                ui,
                cx,
                Icon::About,
                "设置 · 更新、反馈与自检",
                34.0,
                false,
                !busy,
            );
            let logs = icon_btn(ui, cx, Icon::Logs, "运行日志", 34.0, self.log_open, !busy);
            let guide = icon_btn(ui, cx, Icon::Book, "使用指引", 34.0, false, !busy);
            ui.add_space(8.0);
            self.theme_switch(ui, cx);
            if !busy && about.clicked() {
                crate::actions::open_about(self);
            }
            if !busy && logs.clicked() {
                self.log_open = !self.log_open;
                self.log_focus = None;
            }
            if !busy && guide.clicked() {
                self.open_modal(ModalKind::Guide);
            }
            if self.live {
                ui.add_space(6.0);
                let _ = chip(ui, pal, "内存模式", ChipKind::Warning);
            }
        });
    }

    fn theme_switch(&mut self, ui: &mut Ui, cx: &Cx) {
        let pal = cx.pal;
        let (track, _) = ui.allocate_exact_size(Vec2::new(134.0, 34.0), Sense::hover());
        ui.painter().rect_filled(track, 10, pal.bg_soft2);
        let width = track.width() * 0.5;
        let section = |position| {
            Rect::from_min_size(
                track.min + Vec2::new(position * width, 0.0),
                Vec2::new(width, track.height()),
            )
        };
        let pos = self.theme_t.value(cx.time);
        ui.painter()
            .rect_filled(section(pos).shrink(3.0), 8, pal.card);
        for (dark, icon, title) in [(false, Icon::Sun, "浅色"), (true, Icon::Moon, "深色")] {
            let rect = section(if dark { 1.0 } else { 0.0 });
            let response = ui
                .interact(rect, ui.id().with(("theme", dark)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(if dark {
                    "切换到深色主题"
                } else {
                    "切换到浅色主题"
                });
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::RadioButton,
                    true,
                    self.dark_target == dark,
                    title,
                )
            });
            let color = if self.dark_target == dark {
                pal.primary
            } else if response.hovered() {
                pal.text
            } else {
                pal.text_muted
            };
            cx.assets.paint(
                ui.painter(),
                icon,
                rect.center() - Vec2::new(15.0, 0.0),
                15.0,
                color,
            );
            ui.painter().text(
                rect.center() + Vec2::new(10.0, 0.0),
                Align2::CENTER_CENTER,
                title,
                font_medium(12.5),
                color,
            );
            if response.clicked() && self.dark_target != dark {
                self.dark_target = dark;
                self.theme_t
                    .set(if dark { 1.0 } else { 0.0 }, self.time, 0.35);
                ui.ctx().request_repaint();
            }
        }
    }

    // ------------------------------------------------------------------
    // 浮层：提示、日志抽屉
    // ------------------------------------------------------------------

    pub fn show_toasts(&mut self, ctx: &Context, cx: &Cx) {
        if self.toasts.is_empty() {
            return;
        }
        let pal = *cx.pal;
        let now = self.time;
        let screen = ctx.screen_rect();
        // 直接绘制到 Tooltip 图层：不创建 Area/控件，避免浮层矩形拦截底层界面的点击。
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            Id::new("jiyi-toasts"),
        ));
        let max_w = 420.0_f32.min(screen.width() - 48.0);
        let wrap_w = (max_w - 68.0).min(348.0);
        let mut y = screen.bottom() - 22.0;
        let exit_at = if enabled(ctx) { 3.75 } else { 4.2 };
        for t in self.toasts.iter().rev() {
            let age = now - t.born;
            let enter = ease_out_quint(progress(ctx, age, 0.28));
            let exit = 1.0 - progress(ctx, age - exit_at, 0.45);
            if enter < 1.0 || age >= exit_at {
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(Duration::from_secs_f64(exit_at - age));
            }
            let alpha = enter.min(exit);
            let slide = (1.0 - enter) * 24.0 + (1.0 - exit) * 16.0;
            let (tint, bg) = match t.tone {
                Tone::Info => (pal.primary, pal.card),
                Tone::Success => (pal.success, pal.card),
                Tone::Warning => (pal.warning, pal.card),
                Tone::Danger => (pal.danger, pal.card),
            };
            let g = painter.layout(t.text.clone(), font(12.8), pal.text, wrap_w);
            let w = (g.size().x + 68.0).max(184.0);
            let h = (g.size().y.max(18.0) + 20.0).max(46.0);
            y -= h;
            let rect = Rect::from_min_size(
                Pos2::new(screen.right() - 24.0 - w + slide, y),
                Vec2::new(w, h),
            );
            // 轻量提示：柔和浅阴影、圆角图标底，不再使用厚重的深色投影和左侧竖条。
            painter.add(
                theme::shadow(4, 14, theme::tint_alpha(pal.shadow, alpha * 0.26))
                    .as_shape(rect, CornerRadius::same(14)),
            );
            painter.rect_filled(rect, CornerRadius::same(14), Palette::alpha(bg, alpha));
            painter.rect_stroke(
                rect,
                CornerRadius::same(14),
                Stroke::new(
                    1.0_f32,
                    Palette::alpha(theme::tint_alpha(pal.border, 0.95), alpha),
                ),
                egui::StrokeKind::Inside,
            );
            let ib = Rect::from_center_size(
                Pos2::new(rect.left() + 26.0, rect.center().y),
                Vec2::splat(28.0),
            );
            painter.rect_filled(
                ib,
                CornerRadius::same(9),
                Palette::alpha(theme::tint_alpha(tint, 0.13), alpha),
            );
            cx.assets.paint(
                &painter,
                t.icon,
                ib.center(),
                16.0,
                Palette::alpha(tint, alpha),
            );
            painter.galley(
                Pos2::new(rect.left() + 48.0, rect.center().y - g.size().y * 0.5),
                g,
                Palette::alpha(pal.text, alpha),
            );
            y -= 8.0;
        }
    }

    pub fn show_logs_drawer(&mut self, ctx: &Context, cx: &Cx) {
        let target = if self.log_open { 1.0 } else { 0.0 };
        self.log_anim.set(target, self.time, 0.3);
        self.log_anim.settle_if_reduced(ctx);
        let t = self.log_anim.value(self.time);
        if self.log_anim.active(self.time) {
            ctx.request_repaint();
        }
        if t <= 0.002 {
            return;
        }
        let pal = *cx.pal;
        let screen = ctx.screen_rect();
        let w = 480.0_f32.min(screen.width() - 80.0);
        let x = screen.right() - w * t;
        // 遮罩
        egui::Area::new(Id::new("logs-backdrop"))
            .fade_in(false)
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .interactable(false)
            .show(ctx, |ui| {
                let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(
                    r,
                    CornerRadius::same(0),
                    theme::tint_alpha(pal.overlay, 0.55 * t),
                );
                if resp.clicked() && t > 0.9 {
                    self.log_open = false;
                }
            });
        let area = egui::Area::new(Id::new("logs-drawer"))
            .fade_in(false)
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(x, screen.top() + 10.0))
            .interactable(true);
        area.show(ctx, |ui| {
            let rect = Rect::from_min_size(
                Pos2::new(screen.right() - w, screen.top() + 10.0),
                Vec2::new(w - 12.0, screen.height() - 20.0),
            );
            ui.allocate_rect(rect, Sense::hover());
            ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
                ui.set_opacity(t.clamp(0.0, 1.0));
                let frame = Frame::NONE
                    .fill(pal.card)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(18))
                    .inner_margin(egui::Margin::same(18))
                    .shadow(theme::shadow(10, 36, pal.shadow));
                frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.set_height(ui.available_height());
                    self.logs_drawer_content(ui, cx);
                });
            });
        });
    }

    fn logs_drawer_content(&mut self, ui: &mut Ui, cx: &Cx) {
        let pal = cx.pal;
        col(ui, 12.0, |ui| {
            if crate::dialogs::modal_header(
                ui,
                cx,
                Some(Icon::Logs),
                "运行日志",
                Some("内存中保留最近 1000 条，退出后清除，不自动写入磁盘"),
                true,
            ) {
                self.log_open = false;
            }
            row(ui, 8.0, |ui| {
                let needle = self.log_search.clone();
                let resp = input(
                    ui,
                    cx,
                    "log-search",
                    &mut self.log_search,
                    "搜索日志…",
                    Some(Icon::Search),
                    0.0,
                    36.0,
                );
                let _ = needle;
                let _ = resp;
            });
            // 级别筛选
            row(ui, 6.0, |ui| {
                let levels = ["全部", "操作", "提醒", "错误"];
                for (i, label) in levels.iter().enumerate() {
                    let active = self.log_level == i;
                    let resp = Btn::new(
                        label,
                        if active {
                            BtnKind::Soft
                        } else {
                            BtnKind::Ghost
                        },
                    )
                    .height(28.0)
                    .size(12.5)
                    .pad(10.0)
                    .show(ui, cx);
                    if resp.clicked() {
                        self.log_level = i;
                        self.log_focus = None;
                    }
                }
                right_aligned(ui, |ui| {
                    text(
                        ui,
                        format!("{} 条", self.logs.len()),
                        12.0,
                        Weight::Regular,
                        pal.text_muted,
                    );
                });
            });
            // 列表
            let term = self.log_search.trim().to_lowercase();
            let indices: Vec<usize> = self
                .logs
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, e)| {
                    (self.log_level == 0
                        || matches!(
                            (self.log_level, e.level),
                            (1, LogLevel::Info) | (2, LogLevel::Warn) | (3, LogLevel::Error)
                        ))
                        && (term.is_empty() || e.line().to_lowercase().contains(&term))
                })
                .map(|(i, _)| i)
                .collect();
            if self.log_focus.is_some_and(|f| !indices.contains(&f)) {
                self.log_focus = indices.first().copied();
            }
            let list_h = (ui.available_height() - 108.0).max(120.0);
            let mut clicked_row = None;
            scroll(ui, "log-scroll", list_h, |ui| {
                if indices.is_empty() {
                    empty_state(ui, cx, Icon::Logs, "暂无日志", "操作与扫描事件会显示在这里");
                }
                for &idx in &indices {
                    let e = self.logs[idx].clone();
                    let focused = self.log_focus == Some(idx);
                    let (rect, resp) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 46.0), Sense::click());
                    let hover = animate_bool(
                        ui.ctx(),
                        resp.id.with("h"),
                        resp.hovered(),
                        0.1,
                        ease_out_cubic,
                    );
                    let bg = if focused {
                        pal.primary_soft
                    } else {
                        theme::tint_alpha(pal.bg_soft, hover)
                    };
                    ui.painter().rect_filled(rect, CornerRadius::same(9), bg);
                    let lc = e.level.color(pal);
                    ui.painter().circle_filled(
                        Pos2::new(rect.left() + 12.0, rect.center().y),
                        3.6,
                        lc,
                    );
                    paint_text_clipped(
                        ui.painter(),
                        ui,
                        Rect::from_min_max(
                            Pos2::new(rect.left() + 22.0, rect.top() + 2.0),
                            Pos2::new(rect.right() - 66.0, rect.top() + 25.0),
                        ),
                        &format!("{}  ·  {}", e.level.label(), e.event),
                        font_medium(12.8),
                        pal.text,
                        Align2::LEFT_CENTER,
                    );
                    ui.painter().text(
                        Pos2::new(rect.right() - 10.0, rect.top() + 14.0),
                        Align2::RIGHT_CENTER,
                        e.time.get(11..).unwrap_or(&e.time),
                        font(11.0),
                        pal.text_faint,
                    );
                    paint_text_clipped(
                        ui.painter(),
                        ui,
                        Rect::from_min_max(
                            Pos2::new(rect.left() + 22.0, rect.top() + 25.0),
                            Pos2::new(rect.right() - 10.0, rect.bottom() - 3.0),
                        ),
                        &e.detail,
                        font(11.8),
                        pal.text_muted,
                        Align2::LEFT_CENTER,
                    );
                    if resp.clicked() {
                        clicked_row = Some(idx);
                    }
                }
            });
            if let Some(i) = clicked_row {
                self.log_focus = Some(i);
            }
            // 原始异常记录开关：默认关闭，开启前要求确认风险。
            let raw_on = self.raw_errors;
            let (rr, rr_resp) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 54.0), Sense::click());
            let rr_resp = rr_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            let raw_hover = animate_bool(
                ui.ctx(),
                rr_resp.id.with("raw-hover"),
                rr_resp.hovered(),
                0.12,
                ease_out_cubic,
            );
            let raw_bg = if raw_on {
                gradient_mix(pal.warning_soft, pal.bg_soft, 0.0)
            } else {
                gradient_mix(pal.bg_soft, pal.bg_soft2, raw_hover * 0.55)
            };
            ui.painter().rect_filled(rr, CornerRadius::same(12), raw_bg);
            ui.painter().rect_stroke(
                rr,
                CornerRadius::same(12),
                Stroke::new(
                    1.0_f32,
                    if raw_on {
                        theme::tint_alpha(pal.warning, 0.36)
                    } else {
                        gradient_mix(pal.border, pal.warning, raw_hover * 0.30)
                    },
                ),
                egui::StrokeKind::Inside,
            );
            let raw_ib = Rect::from_center_size(
                Pos2::new(rr.left() + 27.0, rr.center().y),
                Vec2::splat(28.0),
            );
            ui.painter().rect_filled(
                raw_ib,
                CornerRadius::same(8),
                if raw_on {
                    theme::tint_alpha(pal.warning, 0.20)
                } else {
                    theme::tint_alpha(pal.warning, 0.11)
                },
            );
            cx.assets.paint(
                ui.painter(),
                Icon::AlertTriangle,
                raw_ib.center(),
                15.0,
                if raw_on { pal.warning } else { pal.text_muted },
            );
            let text_right = rr.right() - 58.0;
            paint_text_clipped(
                ui.painter(),
                ui,
                Rect::from_min_max(
                    Pos2::new(rr.left() + 48.0, rr.top() + 9.0),
                    Pos2::new(text_right, rr.top() + 29.0),
                ),
                if raw_on {
                    "原始异常记录已开启"
                } else {
                    "记录原始异常信息"
                },
                font_medium(12.3),
                if raw_on { pal.warning } else { pal.text },
                Align2::LEFT_CENTER,
            );
            paint_text_clipped(
                ui.painter(),
                ui,
                Rect::from_min_max(
                    Pos2::new(rr.left() + 48.0, rr.top() + 29.0),
                    Pos2::new(text_right, rr.bottom() - 8.0),
                ),
                if raw_on {
                    "可能含路径/文件名 · 仅本次运行 · 点击关闭"
                } else {
                    "默认关闭 · 开启前需确认风险 · 仅本次运行有效"
                },
                font(10.8),
                pal.text_muted,
                Align2::LEFT_CENTER,
            );
            // 自绘开关
            let track = Rect::from_center_size(
                Pos2::new(rr.right() - 30.0, rr.center().y),
                Vec2::new(38.0, 22.0),
            );
            let t = animate_bool(
                ui.ctx(),
                rr_resp.id.with("raw-toggle"),
                raw_on,
                0.2,
                ease_out_cubic,
            );
            ui.painter().rect_filled(
                track,
                CornerRadius::same(11),
                gradient_mix(pal.bg_soft2, pal.warning, t),
            );
            let knob_x = lerp(track.left() + 13.0, track.right() - 13.0, t);
            ui.painter()
                .circle_filled(Pos2::new(knob_x, track.center().y), 8.5, pal.shadow_soft);
            ui.painter().circle_filled(
                Pos2::new(knob_x, track.center().y),
                8.0,
                if raw_on {
                    egui::Color32::WHITE
                } else {
                    pal.text_faint
                },
            );
            if rr_resp.hovered() {
                let _ = rr_resp.clone().on_hover_text(
                    "开启后，错误提示和日志会显示原始异常文本，可能包含本地路径、文件名或设备标识。日志保留在内存中，导出时才会写入文件。",
                );
            }
            if rr_resp.clicked() {
                if raw_on {
                    self.raw_errors = false;
                    self.log(LogLevel::Info, "日志", "已关闭原始异常信息记录");
                    self.toast(Tone::Info, "已关闭原始异常记录");
                } else {
                    self.open_modal(ModalKind::Confirm(ConfirmDialog {
                        title: "记录原始异常信息？".into(),
                        body: "开启后，错误提示、运行日志和导出的日志文件可能显示本地路径、文件名、设备标识或系统错误详情。日志保留在内存中，导出或分享前请核对。".into(),
                        confirm: "开启记录".into(),
                        cancel: "取消".into(),
                        tone: Tone::Warning,
                        icon: Icon::AlertTriangle,
                        require_check: Some("我已知晓风险，并会妥善保管导出的日志".into()),
                        checked: false,
                        action: ConfirmAction::EnableRawErrors,
                    }));
                }
            }
            // 底部操作
            let chosen = self.log_focus.and_then(|i| self.logs.get(i).cloned());
            row(ui, 8.0, |ui| {
                let copy = Btn::soft("复制所选")
                    .icon(Icon::Copy)
                    .height(34.0)
                    .size(12.5)
                    .enabled(chosen.is_some())
                    .show(ui, cx);
                if copy.clicked() {
                    if let Some(e) = &chosen {
                        ui.ctx().copy_text(e.line());
                        self.toast(Tone::Success, "已复制日志");
                    }
                }
                let clear = Btn::ghost("清空")
                    .icon(Icon::Trash)
                    .height(34.0)
                    .size(12.5)
                    .enabled(!self.logs.is_empty())
                    .show(ui, cx);
                if clear.clicked() {
                    self.open_modal(ModalKind::Confirm(ConfirmDialog {
                        title: "清空运行日志".into(),
                        body: "将清除本次窗口中的全部日志。".into(),
                        confirm: "清空".into(),
                        cancel: "取消".into(),
                        tone: Tone::Danger,
                        icon: Icon::Trash,
                        require_check: None,
                        action: ConfirmAction::ClearLogs,
                        checked: false,
                    }));
                }
                right_aligned(ui, |ui| {
                    let export = Btn::secondary("导出全部")
                        .icon(Icon::Download)
                        .height(34.0)
                        .size(12.5)
                        .enabled(!self.logs.is_empty())
                        .show(ui, cx);
                    if export.clicked() {
                        crate::actions::export_logs(self);
                    }
                });
            });
        });
    }

    // ------------------------------------------------------------------
    // 框架入口
    // ------------------------------------------------------------------

    pub fn render(&mut self, ctx: &Context) {
        self.time = ctx.input(|i| i.time);
        self.confirm_exit(ctx);
        if self.want_quit {
            // 退出期间继续轮询，不阻塞窗口，也不触发任务完成后的链式操作。
            if self
                .job
                .as_ref()
                .is_some_and(|job| matches!(job.rx.try_recv(), Err(mpsc::TryRecvError::Empty)))
                && self
                    .quit_started
                    .is_some_and(|at| at.elapsed() < EXIT_GRACE)
            {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                ctx.request_repaint_after(Duration::from_millis(30));
            } else {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            return;
        }
        self.poll_instance(ctx);
        while let Ok(error) = self.directory_errors.1.try_recv() {
            let message = "无法打开目录，请在文件管理器中手动查看。";
            self.log_error("打开目录", message, &error);
            self.toast(Tone::Warning, message);
        }
        if !self.confirming_exit() {
            self.poll_job(ctx);
        }
        self.tick_timers();
        self.motion.begin_frame(ctx, self.mem_free);
        // 主题插值
        self.theme_t.settle_if_reduced(ctx);
        let t = self.theme_t.value(self.time);
        self.pal = Palette::lerp(&Palette::light(), &Palette::dark(), t);
        if self.theme_t.active(self.time) {
            ctx.request_repaint();
        }
        theme::apply_style(ctx, &self.pal);
        let pal = self.pal;
        let assets = self.assets.clone();
        let cx = Cx::new(&pal, &assets, self.time);
        // 全局快捷键
        let (esc, ctrl_f) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Escape),
                i.modifiers.command && i.key_pressed(egui::Key::F),
            )
        });
        if ctrl_f
            && matches!(self.view_kind(), ViewKind::Results)
            && !self.busy()
            && !self.modal_open()
        {
            self.search_focus_request = true;
        }
        if esc {
            if ctx.memory(|m| m.any_popup_open()) {
                ctx.memory_mut(|m| m.close_popup());
            } else if self.modal.is_some() {
                self.close_modal_by_user();
            } else if self.log_open {
                self.log_open = false;
            }
        }
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(pal.bg))
            .show(ctx, |ui| {
                let layer = ui.layer_id();
                let waiting = self.busy() && !self.job_visible;
                if waiting {
                    if let Some(held) = &self.results_frame {
                        ctx.graphics_mut(|g| g.entry(layer).clone_from(held));
                        return;
                    }
                } else {
                    self.results_frame = None;
                }
                if self.modal_open() || self.busy() && !self.job_visible {
                    ui.disable();
                    ui.set_opacity(1.0);
                }
                self.shell(ui, &cx);
                if !waiting
                    && self.busy()
                    && self.session.is_none()
                    && self.in_results
                    && !self.job_visible
                {
                    self.results_frame = ctx.graphics(|g| g.get(layer).cloned());
                }
            });
        // 任务开始的最初 0.22 秒内尚未显示进度页：用透明前景层吞掉输入，避免重复触发操作。
        if self.job.is_some() && !self.job_visible && self.modal.is_none() {
            let screen = ctx.screen_rect();
            egui::Area::new(Id::new("job-input-blocker"))
                .fade_in(false)
                .order(egui::Order::Foreground)
                .fixed_pos(screen.min)
                .show(ctx, |ui| {
                    ui.allocate_exact_size(screen.size(), Sense::click());
                });
        }
        self.show_toasts(ctx, &cx);
        self.show_logs_drawer(ctx, &cx);
        self.show_modal(ctx, &cx);
    }

    pub fn close_modal_by_user(&mut self) {
        if let Some(m) = &self.modal {
            // 协议窗口与执行中不可通过 Esc 关闭
            if matches!(m.kind, ModalKind::License) || m.closing.is_some() {
                return;
            }
        }
        self.close_modal();
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.render(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // 系统结束窗口时可能直接进入此回调。与正常退出共用等待时限，
        // 为工作线程留出清理时间，再由主程序释放工作区。
        if let Some(job) = self.job.take() {
            job.stop_for_exit();
            let elapsed = self.quit_started.map_or(Duration::ZERO, |at| at.elapsed());
            let _ = job.rx.recv_timeout(EXIT_GRACE.saturating_sub(elapsed));
        }
    }
}

fn is_office(ext: &str) -> bool {
    matches!(
        ext,
        "doc"
            | "ppt"
            | "xls"
            | "wps"
            | "dps"
            | "et"
            | "wpt"
            | "ett"
            | "dpt"
            | "ole"
            | "dot"
            | "xlt"
            | "pot"
    )
}

/// 背景：柔和光斑，任务页时缓慢流动。
pub fn paint_backdrop(ui: &mut Ui, cx: &Cx, animated: bool) {
    let pal = cx.pal;
    let screen = ui.max_rect();
    let painter = ui.painter().clone();
    let t = cx.time as f32;
    let (ox, oy) = if animated && enabled(ui.ctx()) {
        ((t * 0.22).sin(), (t * 0.17).cos())
    } else {
        (0.0, 0.0)
    };
    blob(
        &painter,
        Pos2::new(
            screen.right() - screen.width() * 0.12 + ox * 14.0,
            screen.top() - 40.0 + oy * 10.0,
        ),
        screen.width() * 0.42,
        pal.aurora1,
        pal.bg,
    );
    blob(
        &painter,
        Pos2::new(
            screen.left() + screen.width() * 0.06 - ox * 10.0,
            screen.bottom() + 60.0 - oy * 12.0,
        ),
        screen.width() * 0.36,
        pal.aurora2,
        pal.bg,
    );
    blob(
        &painter,
        Pos2::new(
            screen.left() + screen.width() * 0.52 + ox * 8.0,
            screen.bottom() + 120.0,
        ),
        screen.width() * 0.34,
        pal.aurora3,
        pal.bg,
    );
}

pub fn blob(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    color: egui::Color32,
    _bg: egui::Color32,
) {
    let mut mesh = egui::Mesh::default();
    let segs = 40;
    let center_color = color;
    let edge = egui::Color32::from_rgba_unmultiplied(
        center_color.r(),
        center_color.g(),
        center_color.b(),
        0,
    );
    mesh.vertices.push(egui::epaint::Vertex {
        pos: center,
        uv: egui::epaint::WHITE_UV,
        color: center_color,
    });
    for i in 0..=segs {
        let a = i as f32 / segs as f32 * std::f32::consts::TAU;
        mesh.vertices.push(egui::epaint::Vertex {
            pos: Pos2::new(center.x + radius * a.cos(), center.y + radius * a.sin()),
            uv: egui::epaint::WHITE_UV,
            color: edge,
        });
    }
    for i in 0..segs {
        mesh.indices.push(0);
        mesh.indices.push((i + 1) as u32);
        mesh.indices.push((i + 2) as u32);
    }
    painter.add(egui::Shape::mesh(mesh));
}

impl App {
    pub fn modal_time(&self) -> f64 {
        self.time
    }
}

pub fn _unused(_: &assets::Assets) {}
