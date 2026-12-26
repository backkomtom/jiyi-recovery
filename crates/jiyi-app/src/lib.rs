//! 辑佚应用层（jiyi-app）
//!
//! 组合 `jiyi-core` 的恢复内核，提供桌面界面与命令行共用的只读来源、扫描调度、
//! 会话/候选索引、预览、恢复导出、校验、WPS 历史备份与更新逻辑。
//! 本 crate 不依赖图形界面库；`jiyi-cli` 与 `jiyi-ui` 均构建于其上。

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt},
        io::{AsRawFd, FromRawFd},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    time::{SystemTime, UNIX_EPOCH},
};

pub mod cli;
pub mod engine;
pub mod files;
#[cfg(target_os = "linux")]
mod image_access;
pub mod imaging;
pub mod live;
pub mod runtime;
pub mod scan;
pub mod scenarios;
pub mod source;
pub mod tree;
pub mod update;
pub mod wps;

// 核心模块重新导出到 crate 根，子模块通过 `use super::*` 直接使用。
pub use files::*;
pub use jiyi_core::{bitlocker, codec, crypt, discover, disk, formats, html, luks, lvm};
pub use runtime::*;
pub use scan::*;
pub use source::*;

/// 应用统一错误类型。
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// 当前版本号（同时用于桌面界面、命令行、报告与会话）。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// 用户协议版本：条款实质变更时递增。
pub const POLICY: &str = "1";
/// 用户协议与隐私政策全文（界面与命令行共用同一份文本）。
/// 原文中的 `**重点**` 标记供桌面端渲染加黑；命令行与纯文本显示使用 [`plain_terms`]。
pub const TERMS: &str = concat!(
    include_str!("../../../assets/legal/agreement.txt"),
    "\n",
    include_str!("../../../assets/legal/privacy.txt")
);
/// 去除 `**` 标记后的协议纯文本，供命令行和纯文本输出使用。
pub fn plain_terms() -> String {
    TERMS.replace("**", "")
}
pub const MIB: u64 = 1024 * 1024;

static STOP: AtomicBool = AtomicBool::new(false);
static PAUSE: AtomicBool = AtomicBool::new(false);
static LOW: AtomicBool = AtomicBool::new(false);
static POSITION: AtomicU64 = AtomicU64::new(0);
static COUNT: AtomicU64 = AtomicU64::new(0);
static TOTAL: AtomicU64 = AtomicU64::new(0);

pub fn stopped() -> bool {
    STOP.load(Relaxed)
}
#[derive(Debug)]
pub struct TaskStopped;

impl std::fmt::Display for TaskStopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("任务已停止")
    }
}
impl std::error::Error for TaskStopped {}

pub fn is_stopped_error(mut error: &(dyn std::error::Error + 'static)) -> bool {
    loop {
        if error.is::<TaskStopped>() {
            return true;
        }
        // io::Error::source skips the wrapped error itself.
        if let Some(inner) = error
            .downcast_ref::<io::Error>()
            .and_then(io::Error::get_ref)
        {
            error = inner;
        } else if let Some(source) = error.source() {
            error = source;
        } else {
            return false;
        }
    }
}

#[test]
fn cancellation_is_typed_even_through_error_context() {
    assert!(is_stopped_error(&TaskStopped));
    assert!(is_stopped_error(&ReviewLookupError(
        io::Error::other(TaskStopped).into()
    )));
    assert!(!is_stopped_error(&io::Error::other("任务已停止")));
    assert!(!is_stopped_error(&io::Error::other("已停止.img 读取失败")));
}

pub fn running() -> Result<()> {
    if stopped() {
        Err(TaskStopped.into())
    } else {
        Ok(())
    }
}
/// 请求停止当前任务（界面“停止”按钮与信号处理共用）。
pub fn request_stop() {
    STOP.store(true, Relaxed)
}
/// 暂停/继续当前任务。
pub fn set_paused(paused: bool) {
    PAUSE.store(paused, Relaxed)
}
pub fn is_paused() -> bool {
    PAUSE.load(Relaxed)
}
/// 内存压力保护是否已触发（可用内存偏低，引擎被临时暂停）。
pub fn low_memory() -> bool {
    LOW.load(Relaxed)
}
/// 新一轮任务开始前重置停止、暂停与进度计数。
pub fn reset_control() {
    STOP.store(false, Relaxed);
    PAUSE.store(false, Relaxed);
    LOW.store(false, Relaxed);
    POSITION.store(0, Relaxed);
    COUNT.store(0, Relaxed);
    TOTAL.store(0, Relaxed);
    set_scan_stage(ScanStage::Main);
}
/// 仅用于界面演示/快照渲染：写入进度三元组，不参与真实任务。
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub fn set_progress(pos: u64, count: u64, total: u64) {
    set_scan_stage(ScanStage::Main);
    POSITION.store(pos, Relaxed);
    COUNT.store(count, Relaxed);
    TOTAL.store(total, Relaxed);
}
/// 引擎上报的进度三元组：（当前读写位置，已接收记录数，总字节数）。
pub fn progress() -> (u64, u64, u64) {
    (
        POSITION.load(Relaxed),
        COUNT.load(Relaxed),
        TOTAL.load(Relaxed),
    )
}

pub fn hex(data: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(data))
}
pub fn field<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
pub fn number(v: &Value, key: &str) -> u64 {
    v[key].as_u64().unwrap_or_default()
}
pub fn human(n: u64) -> String {
    let mut size = n as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB", "PiB"] {
        if size < 1024. {
            return if unit == "B" {
                format!("{n} B")
            } else {
                format!("{size:.1} {unit}")
            };
        }
        size /= 1024.;
    }
    format!("{n} B")
}
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn date(t: u64) -> String {
    unsafe {
        let mut tm = std::mem::zeroed();
        if libc::localtime_r(&(t as i64), &mut tm).is_null() {
            return t.to_string();
        }
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }
}
