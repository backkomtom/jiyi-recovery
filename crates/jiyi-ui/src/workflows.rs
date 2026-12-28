//! 任务完成回填与扩展流程：查找分区、相关版本、健康检查、关于与更新。

use crate::actions::{self, JobMeta};
use crate::app::*;
use crate::assets::Icon;
use crate::dialogs::*;
use crate::ops;
use egui::Context;
use jiyi_app as core;
use jiyi_app::files::verify::Report;
use jiyi_app::live::Status;
use jiyi_app::{cli, field, files, formats, imaging, number, update, wps, Result, Session};
use std::path::PathBuf;

impl App {
    pub fn finish_job(&mut self, done: JobDone, _ctx: &Context) {
        // 工作线程在归还会话前发布最终状态。主扫描断点可能已完成，补找原名却被用户停止。
        let scan_status = self
            .job
            .take()
            .and_then(|job| job.live)
            .map(|handle| handle.snapshot().status);
        match done {
            JobDone::Interrupted(session) => self.interrupt_job(session, "后台任务意外终止"),
            JobDone::Preview {
                session,
                index,
                result,
            } => {
                self.session = Some(session);
                self.finish_preview(index, result);
            }
            JobDone::Containers {
                session,
                entries,
                error,
            } => {
                self.session = Some(session);
                self.containers = entries.iter().map(|e| e.found.clone()).collect();
                self.open_modal(ModalKind::Container(Box::new(
                    crate::dialogs_extra::ContainerState {
                        entries,
                        selected: 0,
                        lvm_selected: 0,
                        slot: 0,
                        password: Default::default(),
                        error,
                    },
                )));
            }
            JobDone::CompareRelated {
                session,
                external,
                result,
            } => {
                self.session = Some(session);
                self.related_external = external;
                match result {
                    Ok(data) => self.open_modal(ModalKind::RelatedCompare(data)),
                    Err(e) => {
                        self.related_external = None;
                        self.error_with_event("版本对比未完成", e);
                    }
                }
            }
            JobDone::Session {
                session,
                op,
                result,
            } => {
                self.session = Some(session);
                if matches!(
                    self.modal.as_ref().map(|m| &m.kind),
                    Some(ModalKind::LiveResults(_))
                ) {
                    self.modal = None;
                }
                self.finish_session(op, result, scan_status);
            }
            JobDone::Open {
                result,
                after,
                device,
                containers,
            } => {
                let requested = self.mode.min(2);
                match result {
                    Err(e) => {
                        self.error_with_event("打开来源", e);
                    }
                    Ok(session) => {
                        if let Some((path, _)) = &device {
                            let target = path.display().to_string();
                            self.device_sel =
                                self.devices.iter().position(|v| field(v, "path") == target);
                        } else {
                            self.device_sel = None;
                        }
                        let mode_idx = core::MODES
                            .iter()
                            .position(|m| *m == session.mode)
                            .unwrap_or(0);
                        self.session = Some(session);
                        self.containers = containers;
                        self.in_results = false;
                        self.has_scan = false;
                        self.unsaved = false;
                        self.mode = mode_idx;
                        self.reset_session_view();
                        self.reset_filters();
                        self.log(LogLevel::Info, "打开来源", "只读打开完成");
                        let open_container = !self.containers.is_empty()
                            && matches!(after, OpenAfter::None | OpenAfter::StartScan { .. });
                        if open_container {
                            actions::open_container_modal(self);
                            return;
                        }
                        match after {
                            OpenAfter::None => {}
                            OpenAfter::LoadSession(path) => {
                                self.pending_session = Some(path.clone());
                                actions::start_session_op(
                                    self,
                                    SessionOp::Load {
                                        path,
                                        partial: false,
                                    },
                                );
                            }
                            OpenAfter::StartScan { mode } => {
                                let req = core::MODES.iter().position(|m| *m == mode).unwrap_or(2);
                                self.mode = req;
                                actions::after_open_continue(self, "scan", req);
                            }
                            OpenAfter::Continue(action) => {
                                self.mode = requested;
                                actions::after_open_continue(self, &action, requested);
                            }
                        }
                    }
                }
            }
            JobDone::UnlockFailed { session, error } => {
                if self.session.is_none() {
                    self.session = session;
                }
                if self.session.is_some() {
                    self.log_error("解锁卷", "解锁失败", &error);
                    actions::open_container_modal_error(self, self.error_detail(error));
                } else {
                    self.error_with_event("解锁未完成", error);
                }
            }
            JobDone::Wps { result } => match result {
                Err(e) => {
                    self.error_with_event("查找 WPS 备份", e);
                }
                Ok(session) => {
                    let n = session.index.rows.len();
                    let notice = session.notes();
                    let (keys, groups) = ops::wps_keys(&session.index.rows);
                    self.session = Some(session);
                    self.wps_keys = keys;
                    self.wps_groups = groups;
                    self.in_results = true;
                    self.has_scan = false;
                    self.unsaved = false;
                    self.verify.active = false;
                    self.raid_open = false;
                    self.mode = 0;
                    self.reset_session_view();
                    self.reset_filters();
                    self.log(LogLevel::Info, "查找 WPS 备份", &format!("{n} 份"));
                    if notice.is_empty() {
                        self.toast(Tone::Success, format!("找到 {n} 份 WPS 历史备份"));
                    } else {
                        self.toast(Tone::Warning, format!("找到 {n} 份 WPS 历史备份。{notice}"));
                    }
                }
            },
            JobDone::Rebuild { session, result } => {
                self.session = Some(session);
                match result {
                    Ok(info) => {
                        let dir = field(&info, "directory");
                        let rate = &info["rate"];
                        let source = if info["rate_assumed"] == true {
                            "（估计）"
                        } else {
                            ""
                        };
                        let title = if info["audio_status"] == "recovered" {
                            format!(
                                "已重建视频 · AAC {} Hz · {} 声道",
                                info["audio"]["sample_rate"], info["audio"]["channels"]
                            )
                        } else {
                            "已生成无声视频".into()
                        };
                        self.open_modal(ModalKind::Message(MessageDialog {
                            title,
                            body: format!(
                                "共 {} 帧，帧率 {}/{}{}。已回读核对副本。{}\n{}",
                                number(&info, "frames"),
                                rate[0],
                                rate[1],
                                source,
                                field(&info, "warning"),
                                core::clean(dir)
                            ),
                            tone: Tone::Info,
                            icon: Icon::CheckCircle,
                            open_dir: Some(PathBuf::from(dir)),
                        }));
                    }
                    Err(e) => self.error_with_event("重建视频", e),
                }
            }
            JobDone::Export {
                session,
                result,
                report_only,
                dest,
                streams,
            } => {
                let single = self.single_export.is_some();
                self.session = Some(session);
                actions::restore_single(self);
                match result {
                    Err(e) => {
                        if let Some(output) = e.downcast_ref::<files::OutputError>() {
                            self.log_error("恢复文件", output.message, &e.to_string());
                            self.open_modal(ModalKind::Message(MessageDialog {
                                title: "报告生成未完成".into(),
                                body: format!(
                                    "{}：{}",
                                    output.message,
                                    core::clean(&output.path.to_string_lossy())
                                ),
                                tone: Tone::Warning,
                                icon: Icon::AlertTriangle,
                                open_dir: Some(output.path.clone()),
                            }));
                        } else {
                            self.error_with_event("恢复文件", e);
                        }
                    }
                    Ok(v) => {
                        let cancelled = v["cancelled"] == true;
                        let written = number(&v, "written");
                        let failed = number(&v, "failed");
                        let event = if report_only {
                            "导出报告"
                        } else if self.wps_mode() {
                            "另存勾选版本"
                        } else {
                            "恢复文件"
                        };
                        let level = if cancelled || failed > 0 {
                            LogLevel::Warn
                        } else {
                            LogLevel::Info
                        };
                        self.log(
                            level,
                            event,
                            &format!(
                                "完成 {} 项 · 失败 {} 项 · 需复核 {} 项{}",
                                written,
                                failed,
                                number(&v, "review"),
                                if streams { " · 含修复材料" } else { "" }
                            ),
                        );
                        self.list.dirty = true;
                        let _ = dest;
                        self.open_modal(ModalKind::ExportResult(Box::new(ExportResultState {
                            summary: v,
                            report_only,
                            single,
                        })));
                    }
                }
            }
            JobDone::Image {
                session,
                result,
                rescue,
            } => {
                let warning = session.src.warning().to_string();
                self.session = Some(session);
                match result {
                    Ok(path) => {
                        self.log(LogLevel::Info, "制作镜像", "已完成全量回读校验");
                        self.open_modal(ModalKind::ImageResult { path, warning });
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        let output = e.downcast_ref::<files::OutputError>();
                        if core::is_stopped_error(e.as_ref()) {
                            self.log(LogLevel::Warn, "制作镜像", "已停止");
                            self.open_modal(ModalKind::Message(MessageDialog {
                                title: "镜像制作已停止".into(),
                                body: if let Some(output) = output {
                                    format!(
                                        "可选择“从记录续作”继续制作镜像。续作记录：{}",
                                        core::clean(&output.path.to_string_lossy())
                                    )
                                } else {
                                    "未生成完整镜像，原来源未被修改。".into()
                                },
                                tone: Tone::Info,
                                icon: Icon::Info,
                                open_dir: None,
                            }));
                        } else {
                            self.log_error("制作镜像", "未完成", &msg);
                            let detail = if let Some(output) = output {
                                format!(
                                    "{}。{}：{}",
                                    self.error_detail(&output.cause),
                                    output.message,
                                    core::clean(&output.path.to_string_lossy())
                                )
                            } else if rescue {
                                format!("{}\n\n容错镜像中断时会保留已读取部分与续作记录，可重新选择“从记录续作”。", self.error_detail(e))
                            } else {
                                self.error_detail(e)
                            };
                            self.error_modal("操作未完成", &detail);
                        }
                    }
                }
            }
            JobDone::Verify { result, path, plan } => {
                self.verify.running = false;
                match result {
                    Ok(report) => {
                        let issues = report.total() - report.passed;
                        self.verify.report = report;
                        self.verify.started = true;
                        self.verify.filter = usize::from(issues > 0);
                        self.verify.search.clear();
                        self.verify.page = 0;
                        self.verify.focus = None;
                        self.verify.dirty = true;
                        self.verify.path = Some(path);
                        self.verify.plan = Some(plan);
                        self.verify.message = None;
                        let (stopped_flag, total_items) = {
                            let r = &self.verify.report;
                            (r.stopped, r.total())
                        };
                        let level = if stopped_flag || issues > 0 {
                            LogLevel::Warn
                        } else {
                            LogLevel::Info
                        };
                        self.log(
                            level,
                            "校验恢复结果",
                            &format!("核对 {total_items} 项，异常 {issues} 项"),
                        );
                        if stopped_flag {
                            self.toast(Tone::Warning, "校验已停止，可点击重新校验检查全部记录");
                        } else if issues > 0 {
                            self.toast(
                                Tone::Warning,
                                format!("发现 {issues} 项异常，已切换为仅看异常"),
                            );
                        } else if plan.conflicts > 0 {
                            self.toast(
                                Tone::Warning,
                                format!(
                                    "副本摘要一致，{} 项存在数据区重叠，请核对原内容",
                                    plan.conflicts
                                ),
                            );
                        } else {
                            self.toast(Tone::Success, "副本摘要一致");
                        }
                    }
                    Err(e) => {
                        self.error_with_event("校验恢复结果", e);
                    }
                }
            }
            JobDone::VerifyLoad { result, path } => match result {
                Ok(plan) => {
                    self.verify.active = true;
                    self.verify.path = Some(path);
                    self.verify.plan = Some(plan);
                    self.verify.report = Report::default();
                    self.verify.started = false;
                    self.verify.running = false;
                    self.verify.message = None;
                    self.verify.ids.clear();
                    self.verify.focus = None;
                    self.verify.page = 0;
                    self.verify.dirty = true;
                    self.log(LogLevel::Info, "读取恢复清单", "完成");
                }
                Err(e) => {
                    self.verify.active = true;
                    self.verify.path = None;
                    self.verify.plan = None;
                    self.verify.started = false;
                    self.verify.running = false;
                    let message = if core::is_stopped_error(e.as_ref()) {
                        "已停止读取清单。".to_string()
                    } else if let Some(io) = e.downcast_ref::<std::io::Error>() {
                        match io.kind() {
                            std::io::ErrorKind::NotFound => {
                                "找不到 manifest.json。请选择直接包含清单和 files 文件夹的恢复目录。"
                                    .to_string()
                            }
                            std::io::ErrorKind::PermissionDenied => {
                                "当前账户无法读取清单，请选择可读的恢复目录。".to_string()
                            }
                            _ => self.error_detail(e),
                        }
                    } else if e.is::<serde_json::Error>() {
                        "清单格式无效或内容不完整，请选择恢复时生成的原始 manifest.json。"
                            .to_string()
                    } else {
                        self.error_detail(e)
                    };
                    self.verify.message = Some(message);
                    self.log(LogLevel::Warn, "读取恢复清单", "未完成");
                }
            },
            JobDone::Update { result, auto } => {
                match result {
                    Ok(Some(release)) => {
                        let msg = format!(
                            "发现新版本 {}，下载大小 {}。",
                            release.version,
                            core::human(release.size())
                        );
                        self.log(LogLevel::Info, "检查更新", &msg);
                        self.update_available = Some(release);
                        self.update_msg = Some(Ok(msg));
                        if auto {
                            self.toast(Tone::Info, "发现新版，可在设置中下载并验证");
                        }
                    }
                    Ok(None) => {
                        self.update_msg = Some(Ok("未发现适用于本机的更高版本。".into()));
                    }
                    Err(e) => {
                        if e.is::<update::VerificationError>() {
                            self.log(LogLevel::Warn, "检查更新", &e.to_string());
                            if auto {
                                self.toast(
                                    Tone::Warning,
                                    "新版公钥核对失败，请在设置中查看覆盖安装说明",
                                );
                            }
                        } else {
                            self.log_error("检查更新", "未完成", &e.to_string());
                        }
                        self.update_msg = Some(Err(e));
                    }
                }
                if !auto {
                    self.open_modal(ModalKind::About);
                }
            }
            JobDone::DownloadUpdate { result } => match result {
                Ok(stage) => self.open_modal(ModalKind::InstallConfirm { stage: Some(stage) }),
                Err(e) => {
                    self.log_error("下载更新", "未完成", &e.to_string());
                    self.update_msg = Some(Err(e));
                    self.open_modal(ModalKind::About);
                }
            },
            JobDone::Install { result } => match result {
                Ok(update::InstallOutcome::Installed) => {
                    self.log(LogLevel::Info, "安装更新", "完成");
                    self.open_modal(ModalKind::Message(MessageDialog {
                        title: "安装完成".into(),
                        body: "请退出并重新打开辑佚。".into(),
                        tone: Tone::Success,
                        icon: Icon::CheckCircle,
                        open_dir: None,
                    }));
                }
                Ok(update::InstallOutcome::InstalledWithWarning(raw)) => {
                    let body = self.error_text(
                        "已确认新版安装完成，但系统安装过程返回异常。请退出并重新打开辑佚，查看系统包管理器日志。",
                        &raw,
                    );
                    self.log(LogLevel::Warn, "安装更新", &body);
                    self.open_modal(ModalKind::Message(MessageDialog {
                        title: "新版已安装，系统有警告".into(),
                        body,
                        tone: Tone::Warning,
                        icon: Icon::AlertTriangle,
                        open_dir: None,
                    }));
                }
                Err(e) if e.is::<update::VerificationError>() => {
                    self.log(LogLevel::Error, "安装更新", &e.to_string());
                    self.update_msg = Some(Err(e));
                    self.open_modal(ModalKind::About);
                }
                Err(e) => {
                    let body = match e.downcast_ref::<update::InstallFailure>() {
                        Some(failure) => self.error_text(failure.summary, &failure.detail),
                        None => e.to_string(),
                    };
                    self.log(LogLevel::Error, "安装更新", &body);
                    self.error_modal("安装未完成", &body);
                }
            },
            JobDone::Health { result } => match result {
                Ok(v) => self.open_modal(ModalKind::Health(Box::new(HealthState {
                    phase: HealthPhase::Smart(v),
                    busy: false,
                }))),
                Err(e) => {
                    self.log(LogLevel::Warn, "读取 SMART", "未完成");
                    self.open_modal(ModalKind::Message(MessageDialog {
                        title: "无法读取磁盘健康信息".into(),
                        body: self.error_detail(e),
                        tone: Tone::Warning,
                        icon: Icon::AlertTriangle,
                        open_dir: None,
                    }));
                }
            },
            JobDone::GapMap { result, path: _ } => match result {
                Ok(v) => self.open_modal(ModalKind::Health(Box::new(HealthState {
                    phase: HealthPhase::Gaps(v),
                    busy: false,
                }))),
                Err(e) => self.error_with_event("读取缺口记录", e),
            },
            JobDone::Related {
                session,
                external,
                reference,
                result,
            } => {
                let has_external = external.is_some();
                self.session = Some(session);
                self.related_external = external;
                match result {
                    Err(e) => {
                        self.related_external = None;
                        self.error_with_event("查找相关版本", e);
                    }
                    Ok(rows) if rows.is_empty() => {
                        self.related_external = None;
                        self.open_modal(ModalKind::Message(MessageDialog {
                            title: "没有找到相关版本".into(),
                            body:
                                "未在其他记录中发现同名称、同类型、同 inode 线索或摘要一致的文件。"
                                    .into(),
                            tone: Tone::Info,
                            icon: Icon::History,
                            open_dir: None,
                        }));
                    }
                    Ok(rows) => {
                        self.open_modal(ModalKind::RelatedList(Box::new(RelatedListDialog {
                            reference,
                            rows,
                            external: has_external,
                            selected: None,
                        })));
                    }
                }
            }
            JobDone::Compare { session, result } => {
                self.session = Some(session);
                match result {
                    Ok(data) => self.open_modal(ModalKind::Compare(Box::new(data))),
                    Err(e) => self.error_with_event("版本对比", e),
                }
            }
            JobDone::Discover { session, result } => {
                self.session = Some(session);
                match result {
                    Ok(items) if items.is_empty() => {
                        self.open_modal(ModalKind::Message(MessageDialog {
                            title: "没有找到完整卷".into(),
                            body: "请扩大范围，或直接使用深扫选项按类型查找文件。".into(),
                            tone: Tone::Info,
                            icon: Icon::Info,
                            open_dir: None,
                        }));
                    }
                    Ok(items) => {
                        self.open_modal(ModalKind::Discover(Box::new(DiscoverDraft {
                            start: String::new(),
                            end: String::new(),
                            items: Some(items),
                            selected: 0,
                            error: None,
                        })));
                    }
                    Err(e) => self.error_with_event("查找完整卷", e),
                }
            }
            JobDone::SelfTest { result } => match result {
                Ok(v) => self.open_modal(ModalKind::SelfCheck(Box::new(v))),
                Err(e) => self.error_with_event("环境自检", e),
            },
            JobDone::PackageVersions { result } => match result {
                Ok(text) => self.open_modal(ModalKind::PackageVersions(Box::new(text))),
                Err(e) => self.error_with_event("读取软件包版本", e),
            },
        }
    }

    fn finish_session(&mut self, op: SessionOp, result: Result<()>, scan_status: Option<Status>) {
        match op {
            SessionOp::Scan { mode, .. } => {
                self.list.focus = None;
                self.clear_preview();
                self.list.page = 0;
                let has_rows = self
                    .session
                    .as_ref()
                    .is_some_and(|s| !s.index.rows.is_empty());
                self.in_results = result.is_ok() || has_rows;
                self.has_scan |= self.in_results;
                self.unsaved |=
                    self.in_results || self.session.as_ref().is_some_and(|s| !s.points.is_empty());
                self.list.dirty = true;
                if let Err(e) = &result {
                    self.error_with_event("扫描未完成", e);
                    return;
                }
                let Some(session) = self.session.as_ref() else {
                    return;
                };
                let status = scan_status.unwrap_or_else(|| match session.points.get(&mode) {
                    Some(point) if !point.limit_reached.is_empty() => Status::Limit,
                    Some(point) if !point.complete => Status::Stopped,
                    _ => Status::Done,
                });
                let count = session.index.rows.len();
                let notes = session.notes();
                let fragment_action = session.fragment_action();
                if status == Status::Stopped {
                    self.log(LogLevel::Warn, "扫描", "已停止");
                } else if status == Status::Limit {
                    self.log(LogLevel::Warn, "扫描", &format!("扫描受限 · {count} 项"));
                } else {
                    self.log(LogLevel::Info, "扫描", &format!("完成 · {count} 项"));
                }
                let action = fragment_action.filter(|_| mode == "deep" && status != Status::Limit);
                if let Some(label) = action {
                    let title = if status == Status::Stopped {
                        "扫描已停止"
                    } else {
                        "扫描已完成"
                    };
                    let mut body = format!("已找到 {count} 项候选。视频打不开，或图片、文档不完整时，可以尝试查找碎片。\n将单独检查整个来源，保留深扫断点，可能耗时较长。也可以稍后从“恢复工具”启动。");
                    if !notes.is_empty() {
                        body.push_str("\n\n");
                        body.push_str(&notes);
                    }
                    self.open_modal(ModalKind::Confirm(ConfirmDialog {
                        title: title.into(),
                        body,
                        confirm: label.into(),
                        cancel: "查看结果".into(),
                        tone: Tone::Info,
                        icon: Icon::Layers,
                        checked: false,
                        require_check: None,
                        action: ConfirmAction::Fragments,
                    }));
                } else if notes.is_empty() && mode != "deep" && status != Status::Limit {
                    self.toast(
                        Tone::Info,
                        if fragment_action.is_some() {
                            "文件不完整？可在恢复工具中查找碎片与视频"
                        } else {
                            "文件不完整？全区域深扫后可查找碎片与视频"
                        },
                    );
                } else if !notes.is_empty() || status != Status::Limit {
                    let mut notes = notes;
                    if status != Status::Limit {
                        if !notes.is_empty() {
                            notes.push('\n');
                        }
                        notes.push_str(if fragment_action.is_some() {
                            "视频打不开或文件不完整时，可在“恢复工具”中选择“查找碎片与视频”。"
                        } else {
                            "视频打不开或文件不完整时，可追加“深度扫描 · 全部区域”，保持全部类型、完整范围和不限对齐，再选择“查找碎片与视频”。"
                        });
                    }
                    self.open_modal(ModalKind::Message(MessageDialog {
                        title: "扫描提示".into(),
                        body: notes,
                        tone: Tone::Info,
                        icon: Icon::Info,
                        open_dir: None,
                    }));
                }
            }
            SessionOp::Names { manual: _, auto } => {
                self.unsaved = true;
                self.list.focus = None;
                self.clear_preview();
                self.list.dirty = true;
                match result {
                    Err(e) => {
                        if auto {
                            if let Some(s) = self.session.as_mut() {
                                s.notice = "原名核对未完成。可在原目录中补找原名。".into();
                            }
                            self.log(LogLevel::Warn, "补找原名", "未完成");
                        } else if core::is_stopped_error(e.as_ref()) {
                            self.log(LogLevel::Info, "补找原名", "已停止");
                            self.toast(Tone::Info, "已停止核对原名，可查看已有结果");
                        } else {
                            self.log_error("补找原名", "失败", &e.to_string());
                            self.error_modal("操作未完成", &self.error_detail(e));
                        }
                    }
                    Ok(()) => {
                        if auto {
                            if let Some(s) = self.session.as_mut() {
                                s.notice = "已核对目录记录，仍可继续扫描。".into();
                            }
                            self.log(LogLevel::Info, "补找原名", "完成");
                        } else {
                            self.log(LogLevel::Info, "补找原名", "完成");
                            self.toast(Tone::Success, "已核对目录记录");
                        }
                    }
                }
            }
            SessionOp::Review => {
                self.unsaved = true;
                self.list.focus = None;
                self.clear_preview();
                self.list.dirty = true;
                match result {
                    Err(e) if e.is::<core::ReviewLookupError>() => {
                        self.log(LogLevel::Info, "补扫受限区域", "完成");
                        if core::is_stopped_error(e.as_ref()) {
                            self.log(LogLevel::Info, "补找原名", "已停止");
                            self.toast(
                                Tone::Info,
                                "补扫已完成，已停止核对原名。可在“原目录”中补找原名。",
                            );
                        } else {
                            self.log_error("补找原名", "未完成", &e.to_string());
                            self.error_modal(
                                "补扫已完成，原名核对未完成",
                                &format!("{}\n可在“原目录”中补找原名。", self.error_detail(e)),
                            );
                        }
                    }
                    Err(e) => {
                        if core::is_stopped_error(e.as_ref()) {
                            self.log(LogLevel::Info, "补扫受限区域", "已停止");
                            self.toast(Tone::Info, "已停止补扫，可稍后继续");
                        } else {
                            self.log_error("补扫受限区域", "未完成", &e.to_string());
                            self.error_modal("操作未完成", &self.error_detail(e));
                        }
                    }
                    Ok(()) => {
                        self.log(LogLevel::Info, "补扫受限区域", "完成");
                        self.toast(Tone::Success, "补扫完成，可查看新增结果");
                    }
                }
            }
            SessionOp::Fragments => {
                self.list.focus = None;
                self.clear_preview();
                self.unsaved = true;
                self.list.dirty = true;
                match result {
                    Err(e) => {
                        if core::is_stopped_error(e.as_ref()) {
                            self.log(LogLevel::Info, "查找碎片与视频", "已停止");
                            self.toast(Tone::Info, "已停止碎片查找，可稍后继续");
                        } else {
                            self.log_error("查找碎片与视频", "未完成", &e.to_string());
                            self.error_modal("操作未完成", &self.error_detail(e));
                        }
                    }
                    Ok(()) => {
                        let note = self
                            .session
                            .as_ref()
                            .and_then(|s| s.points.get("deep"))
                            .map(|p| p.fragment_note())
                            .unwrap_or_default();
                        if note.is_empty() {
                            self.log(LogLevel::Info, "查找碎片与视频", "完成");
                            self.toast(Tone::Success, "碎片查找完成");
                        } else {
                            self.log(LogLevel::Info, "查找碎片与视频", &note);
                            self.toast(Tone::Info, format!("碎片查找完成，{note}"));
                        }
                    }
                }
            }
            SessionOp::NextBatch => {
                self.list.dirty = true;
            }
            SessionOp::Assess => {
                self.unsaved = true;
                self.list.focus = None;
                self.clear_preview();
                self.list.dirty = true;
                match result {
                    Err(e) => {
                        if core::is_stopped_error(e.as_ref()) {
                            self.log(LogLevel::Info, "检查文件结构", "已停止");
                            self.toast(Tone::Info, "已停止结构检查");
                        } else {
                            self.log_error("检查文件结构", "未完成", &e.to_string());
                            self.error_modal("操作未完成", &self.error_detail(e));
                        }
                    }
                    Ok(()) => {
                        let checks = core::scan::checks();
                        let mut totals: std::collections::BTreeMap<String, usize> =
                            std::collections::BTreeMap::new();
                        if let Some(s) = &self.session {
                            for h in s.index.rows.iter().filter(|h| h.selected != 0) {
                                let label = checks
                                    .get(&h.assessment)
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("未检查")
                                    .to_string();
                                *totals.entry(label).or_insert(0) += 1;
                            }
                        }
                        let body = totals
                            .iter()
                            .map(|(k, v)| format!("{k}　{v} 项"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        self.log(LogLevel::Info, "检查文件结构", "完成");
                        self.open_modal(ModalKind::Message(MessageDialog {
                            title: "结构检查完成".into(),
                            body,
                            tone: Tone::Info,
                            icon: Icon::CheckCircle,
                            open_dir: None,
                        }));
                    }
                }
            }
            SessionOp::Save {
                path,
                then_next_batch,
            } => match result {
                Err(e) if core::is_stopped_error(e.as_ref()) => {
                    self.toast(Tone::Info, "已停止保存会话");
                }
                Err(e) => {
                    self.log_error("保存会话", "失败", &e.to_string());
                    self.error_modal("操作未完成", &self.error_detail(e));
                }
                Ok(()) => {
                    self.unsaved = false;
                    self.log(LogLevel::Info, "保存会话", "完成");
                    if then_next_batch {
                        actions::begin_next_batch(self, path, core::available());
                    } else {
                        self.open_modal(ModalKind::Message(MessageDialog {
                            title: "会话已保存".into(),
                            body: path.display().to_string(),
                            tone: Tone::Success,
                            icon: Icon::CheckCircle,
                            open_dir: path.parent().map(|p| p.to_path_buf()),
                        }));
                    }
                }
            },
            SessionOp::Load { path, partial } => match result {
                Err(e) if core::is_stopped_error(e.as_ref()) => {
                    self.pending_session = None;
                    self.toast(Tone::Info, "已停止载入会话");
                }
                Err(e) => {
                    let msg = e.to_string();
                    if !partial && msg.starts_with("partial:") {
                        self.open_modal(ModalKind::Confirm(ConfirmDialog {
                            title: "会话不完整".into(),
                            body: "仅载入完整候选，清空选择和扫描断点。是否继续？".into(),
                            confirm: "载入完整记录".into(),
                            cancel: "取消".into(),
                            tone: Tone::Warning,
                            icon: Icon::AlertTriangle,
                            require_check: None,
                            checked: false,
                            action: ConfirmAction::LoadPartial { path },
                        }));
                    } else {
                        self.pending_session = None;
                        self.log_error("校验并载入会话", "失败", &msg);
                        self.error_modal("操作未完成", &self.error_detail(msg));
                    }
                }
                Ok(()) => {
                    self.pending_session = None;
                    self.scenario = None;
                    self.in_results = true;
                    self.has_scan = true;
                    self.unsaved = partial;
                    let mode = self
                        .session
                        .as_ref()
                        .map(|s| s.mode.clone())
                        .unwrap_or_default();
                    self.mode = core::MODES.iter().position(|m| *m == mode).unwrap_or(2);
                    let is_wps = mode == "wps";
                    if is_wps {
                        if let Some(s) = &self.session {
                            let (keys, groups) = ops::wps_keys(&s.index.rows);
                            self.wps_keys = keys;
                            self.wps_groups = groups;
                        }
                    }
                    self.reset_session_view();
                    self.reset_filters();
                    let n = self
                        .session
                        .as_ref()
                        .map(|s| s.index.rows.len())
                        .unwrap_or(0);
                    self.log(LogLevel::Info, "校验并载入会话", &format!("完成 · {n} 项"));
                    self.toast(Tone::Success, "会话已载入");
                }
            },
        }
    }
}

#[test]
fn scan_status_distinguishes_stopped_lookup_from_limit_and_completion() {
    let mut app = App::new_with_ctx(
        Context::default(),
        AppOptions {
            live: true,
            instance: None,
            request: None,
            demo: true,
        },
    );
    let mut session = Session::new(core::Source::folder(&std::env::temp_dir()).unwrap());
    session.index.rows.push(core::Hit::default());
    let op = SessionOp::Scan {
        mode: "deep".into(),
        restart: false,
    };
    let notice = "已停止原名核对，当前结果可预览、保存和恢复。";
    session.notice = notice.into();
    session.points.entry("deep".into()).or_default().complete = true;
    app.session = Some(session);

    app.finish_session(op.clone(), Ok(()), Some(Status::Stopped));
    assert_eq!(app.logs.back().unwrap().detail, "已停止");
    assert!(
        matches!(app.take_modal(), Some(ModalKind::Confirm(message)) if message.body.contains(notice) && matches!(message.action, ConfirmAction::Fragments))
    );
    assert!(app.unsaved && app.in_results);
    assert!(app.session.as_ref().unwrap().points["deep"].complete);

    app.session.as_mut().unwrap().notice.clear();
    app.finish_session(op.clone(), Ok(()), Some(Status::Done));
    assert_eq!(app.logs.back().unwrap().detail, "完成 · 1 项");
    assert!(
        matches!(app.take_modal(), Some(ModalKind::Confirm(d)) if d.confirm == "查找碎片与视频")
    );

    app.session
        .as_mut()
        .unwrap()
        .points
        .get_mut("deep")
        .unwrap()
        .scope
        .align = 4096;
    app.finish_session(op.clone(), Ok(()), Some(Status::Done));
    assert!(matches!(app.take_modal(), Some(ModalKind::Message(d)) if d.body.contains("不限对齐")));
    let session = app.session.as_mut().unwrap();
    let point = session.points.get_mut("deep").unwrap();
    point.scope.align = 0;
    point.complete = false;
    point.limit_reached = "batch".into();
    app.finish_session(op, Ok(()), Some(Status::Limit));
    assert_eq!(app.logs.back().unwrap().detail, "扫描受限 · 1 项");
    assert!(matches!(
        app.modal.as_ref().map(|m| &m.kind),
        Some(ModalKind::Message(message)) if message.body.contains("本批结果已满")
    ));
}

// ---------------------------------------------------------------------------
// 对话框打开辅助
// ---------------------------------------------------------------------------

pub fn open_tools(app: &mut App) {
    if app.session.is_none() {
        return;
    }
    app.open_modal(ModalKind::Tools);
}

pub fn open_filters(app: &mut App) {
    app.open_modal(ModalKind::Filters(Box::new(FilterDraft::new(app))));
}

pub fn open_scope_modal(app: &mut App) {
    let Some(s) = app.session.as_ref() else {
        return;
    };
    if app.mode == 0 {
        return;
    }
    let mode = core::MODES[app.mode.min(2)].to_string();
    let prior = s
        .points
        .get(&mode)
        .map(|p| p.scope.clone())
        .unwrap_or_default();
    let group = prior
        .types
        .iter()
        .next()
        .and_then(|ext| {
            formats::GROUPS
                .iter()
                .enumerate()
                .skip(1)
                .find(|(_, (_, values))| values.split_whitespace().any(|v| v == ext))
                .map(|(i, _)| i)
        })
        .unwrap_or(1);
    let draft = ScopeDraft {
        confirm_scope: None,
        mode,
        selected: prior.types.clone(),
        group,
        query: String::new(),
        start: if prior.start > 0 {
            prior.start.to_string()
        } else {
            String::new()
        },
        end: prior.end.map(|n| n.to_string()).unwrap_or_default(),
        align: match prior.align {
            512 => 1,
            4096 => 2,
            _ => 0,
        },
        error: None,
    };
    app.open_modal(ModalKind::Scope(Box::new(draft)));
}

pub fn open_discover_modal(app: &mut App) {
    if app.session.is_none() {
        return;
    }
    app.open_modal(ModalKind::Discover(Box::new(DiscoverDraft {
        start: String::new(),
        end: String::new(),
        items: None,
        selected: 0,
        error: None,
    })));
}

pub fn open_health(app: &mut App) {
    app.open_modal(ModalKind::Health(Box::new(HealthState {
        phase: HealthPhase::Choice,
        busy: false,
    })));
}

pub fn start_gap_map(app: &mut App, path: PathBuf) {
    let detail = path.display().to_string();
    let p2 = path.clone();
    actions::spawn(
        app,
        JobMeta::new("读取读错分布", detail, JobVisual::Generic),
        move || JobDone::GapMap {
            result: imaging::gaps(&p2),
            path: p2,
        },
    );
}

pub fn open_related_choice(app: &mut App, reference: usize) {
    if app.session.is_none() {
        return;
    }
    if app
        .session
        .as_ref()
        .is_none_or(|s| reference >= s.index.rows.len())
    {
        return;
    }
    app.open_modal(ModalKind::RelatedChoice { reference });
}

pub fn start_related_current(app: &mut App, reference: usize) {
    app.close_modal();
    actions::spawn_session(
        app,
        JobMeta::new(
            "比对文件版本",
            "查找当前会话中的相关文件",
            JobVisual::Generic,
        )
        .cancel("停止"),
        move |s| ops::related_versions(s, reference, s, Some(reference)),
        move |session, result| JobDone::Related {
            session,
            external: None,
            reference,
            result,
        },
    );
}

pub fn start_related_external(app: &mut App, reference: usize, path: PathBuf) {
    let detail = path.display().to_string();
    actions::spawn_session(
        app,
        JobMeta::new("比对文件版本", detail, JobVisual::Generic).cancel("停止"),
        move |s| {
            let mut external = None;
            let result = wps::inventory(&path).and_then(|ext| {
                let rows = ops::related_versions(s, reference, &ext, None)?;
                external = Some(ext);
                Ok(rows)
            });
            (external, result)
        },
        move |session, (external, result)| JobDone::Related {
            session,
            external,
            reference,
            result,
        },
    );
}

pub fn related_compare(app: &mut App, reference: usize, cand: usize, external: bool) {
    if app.busy() || app.session.is_none() {
        return;
    }
    let mut other = app.related_external.take();
    app.close_modal();
    actions::spawn_session(
        app,
        JobMeta::new(
            "对比相关版本",
            "读取所选文件并计算文字差异",
            JobVisual::Generic,
        )
        .cancel("停止"),
        move |main| {
            let result = compare_related(main, other.as_mut(), reference, cand, external);
            (other, result)
        },
        move |session, (external, result)| JobDone::CompareRelated {
            session,
            external,
            result,
        },
    );
}

fn compare_related(
    main: &mut Session,
    other: Option<&mut Session>,
    reference: usize,
    cand: usize,
    external: bool,
) -> Result<Box<RelatedCompareData>> {
    let reference_hit = main.index.rows.get(reference).ok_or("当前版本不存在")?;
    if !ops::is_document_ext(&reference_hit.ext) {
        return Err("仅文档类文件支持版本文字对比".into());
    }
    let ref_name = reference_hit.name.clone();
    let a_text = files::preview(&mut main.src, reference_hit)?.text;
    core::running()?;
    let candidate = if external {
        other.ok_or("外部备份已关闭，请重新查找")?
    } else {
        main
    };
    let candidate_hit = candidate.index.rows.get(cand).ok_or("相关版本不存在")?;
    if !ops::is_document_ext(&candidate_hit.ext) {
        return Err("仅文档类文件支持版本文字对比".into());
    }
    let b_text = files::preview(&mut candidate.src, candidate_hit)?.text;
    core::running()?;
    let (left, right, count) = ops::changed_lines(&a_text, &b_text);
    Ok(Box::new(RelatedCompareData {
        reference,
        cand_index: cand,
        external,
        ref_name,
        cand_name: candidate_hit.name.clone(),
        a_text,
        b_text,
        left,
        right,
        count,
        tab_a: 0,
        tab_b: 0,
    }))
}

// ---------------------------------------------------------------------------
// 关于 / 更新 / 自检
// ---------------------------------------------------------------------------

pub fn open_about(app: &mut App) {
    if app.license_required || app.busy() {
        return;
    }
    app.update_auto = !app.live && update::automatic();
    app.open_modal(ModalKind::About);
}

pub fn start_update_check(app: &mut App, auto: bool) {
    if app.live || app.license_required || app.busy() {
        return;
    }
    app.update_available = None;
    app.update_msg = None;
    let include_beta = !auto && app.update_beta;
    actions::spawn(
        app,
        JobMeta::new("检查更新", update::RELEASES, JobVisual::Generic),
        move || JobDone::Update {
            result: update::online(include_beta),
            auto,
        },
    );
}

pub fn start_update_download(app: &mut App) {
    if app.live || app.license_required || app.busy() {
        return;
    }
    let Some(release) = app.update_available.take() else {
        return;
    };
    app.update_msg = None;
    actions::spawn(
        app,
        JobMeta::new(
            "下载并验证更新",
            format!("版本 {}", release.version),
            JobVisual::Generic,
        ),
        move || JobDone::DownloadUpdate {
            result: release.download(),
        },
    );
}

pub fn start_package_versions(app: &mut App) {
    actions::spawn(
        app,
        JobMeta::new("读取本机软件包版本", "dpkg-query", JobVisual::Generic),
        move || JobDone::PackageVersions {
            result: ops::package_versions(),
        },
    );
}

pub fn start_self_test(app: &mut App) {
    actions::spawn(
        app,
        JobMeta::new("环境自检", "离线引擎与应用层检查", JobVisual::Generic),
        move || JobDone::SelfTest {
            result: Ok(cli::self_test()),
        },
    );
}

pub fn spawn_install(app: &mut App, detail: String, stage: update::Stage) {
    actions::spawn(
        app,
        JobMeta::new("系统安装中", detail, JobVisual::Generic),
        move || JobDone::Install {
            result: stage.install(),
        },
    );
}

pub fn spawn_discover(app: &mut App, meta: JobMeta, scope: formats::Scope) {
    actions::spawn_session(
        app,
        meta,
        move |s| s.discover(&scope),
        |session, result| JobDone::Discover { session, result },
    );
}
