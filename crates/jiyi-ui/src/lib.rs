//! 辑佚数据恢复 · 桌面界面（纯 Rust，egui / eframe）。
//!
//! 视觉语言：深浅双主题，来源摘要和扫描设置共用同一恢复状态，按资源预算开启动效。

#![allow(dead_code)]

pub mod actions;
pub mod workflows;
pub use workflows as actions2;
pub mod app;
pub mod assets;
pub mod dialogs;
pub mod dialogs_extra;
pub mod filepick;
pub mod instance;
pub mod motion;
pub mod ops;
pub mod pages;
pub mod theme;
pub mod widgets;
