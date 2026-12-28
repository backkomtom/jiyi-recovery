//! 辑佚恢复引擎（jiyi-core）
//!
//! 纯 Rust、只读的离线文件恢复内核。包含：
//! - 只读来源抽象：原始镜像、虚拟磁盘（VHD/VHDX/VDI/VMDK）、RAID 0/1/5/6/10/linear 与 MD
//! - 文件系统解析：ext2/3/4、NTFS、FAT12/16/32、exFAT、XFS、Btrfs、F2FS、HFS+/HFSX、APFS
//! - 240 个扩展名的特征雕刻（carving）、碎片与视频重组、Office 复合文档检查
//! - .jiyi 会话流、结构化报告、镜像制作与容错读取、SMART 洞察
//!
//! 该 crate 不依赖任何图形界面库。桌面界面（`jiyi-ui`）与命令行（`jiyi-cli`）
//! 通过 `jiyi-app` 组合本内核，以独立的工作进程执行耗时任务，
//! 由父进程传入只读文件描述符，以标准输入/输出的 JSON 行协议通信。

mod apple;
mod assessment;
#[cfg(unix)]
mod backups;
pub mod bitlocker;
mod btrfs;
mod carve;
pub use carve::embedded_jpeg;
mod catalog;
pub mod codec;
pub mod crypt;
pub mod discover;
pub mod disk;
mod engine;
mod ext4;
mod f2fs;
mod fat;
pub mod formats;
mod fragments;
pub use fragments::{VideoIssue, VideoPhase, VideoProgress};
pub mod html;
#[cfg(unix)]
mod imaging;
#[cfg(unix)]
mod inherited;
#[cfg(unix)]
mod insights;
mod joins;
pub mod luks;
pub mod lvm;
pub mod memory;
mod ntfs;
mod office;
mod preview;
mod reassembly;
#[cfg(unix)]
mod report;
#[cfg(unix)]
mod rescue;
mod session;
pub mod trash;
mod video;
#[cfg(windows)]
mod windows;
mod xfs;

#[cfg(windows)]
use windows::FileExt;
// 与 `crate::memory` 的公开接口保持一致，供子模块通过 `use super::*` 使用。
#[cfg(unix)]
pub(crate) use engine::Source;
use serde_json::json;
use sha2::{Digest, Sha256};
#[cfg(unix)]
use sm3::Sm3;
#[cfg(unix)]
use std::collections::HashMap;
#[cfg(unix)]
use std::os::unix::{fs::FileExt, io::FromRawFd};
use std::{
    fs::File,
    io::{self, Read},
};

mod endian;
use endian::*;

/// 引擎统一错误类型：可直接从字符串、IO 错误与 JSON 错误转换。
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(crate) const MIB: usize = 1 << 20;
/// 磁盘上的会话格式版本独立于应用发行版本。
pub const SESSION_FORMAT: u64 = 1;
pub const SESSION_SCHEMA: &str = "org.jiyi.recovery.session";
pub const RESCUE_SCHEMA: &str = "org.jiyi.recovery.rescue";
pub const RESCUE_FORMAT: u8 = 1;
pub use session::validate_header as validate_session_header;
pub(crate) const MAX_HITS: usize = 4_000_000;

pub(crate) fn find(b: &[u8], s: &[u8]) -> Option<usize> {
    memchr::memmem::find(b, s)
}

/// 引擎的命令行入口（JSON 行协议），由 `jiyi-engine` 可执行文件调用。
pub fn run(args: Vec<String>) -> Result<()> {
    engine::run(args)
}

/// 重新导出：格式化目录清单（`jiyi-recover formats` 与界面共用同一份定义）。
pub fn formats_catalog() -> serde_json::Value {
    json!(formats::catalog())
}
