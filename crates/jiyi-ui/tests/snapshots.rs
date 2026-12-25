//! 无头渲染快照：用 CPU 或 WGPU 离屏绘制各页面并导出 PNG，
//! 用于人工核对视觉与动效。运行：
//! `cargo test -p jiyi-ui --test snapshots -- --nocapture`

mod support;
use jiyi_app::files::verify::{Checked, Entry, Report, State as VState};
use jiyi_app::{Access, Hit, Session, Source};
use jiyi_ui::app::{App, AppOptions, Tone};
use jiyi_ui::dialogs::*;
use jiyi_ui::{actions, filepick, ops};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const W: f32 = 1400.0;
const H: f32 = 900.0;

fn out_dir() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn demo_devices() -> Vec<serde_json::Value> {
    let internal = serde_json::json!({"type":"part","path":"/dev/nvme0n1p2","size":511 * 1024u64.pow(3),"fstype":"ext4","mountpoint":"/","model":"NVMe SSD","log-sec":512,"disc-max":2147483648u64});
    let archive = serde_json::json!({"type":"part","path":"/dev/sda1","size":512 * 1024u64.pow(3),"fstype":"ext4","mountpoint":"","model":"Portable SSD","log-sec":512,"disc-max":1048576u64});
    vec![
        serde_json::json!({"type":"disk","path":"/dev/nvme0n1","size":512 * 1024u64.pow(3),"model":"NVMe SSD","log-sec":512,"children":[&internal]}),
        internal,
        serde_json::json!({"type":"disk","path":"/dev/sda","size":1024u64.pow(4),"model":"Portable SSD","log-sec":512,"children":[&archive]}),
        archive,
        serde_json::json!({"type":"part","path":"/dev/sda2","size":510 * 1024u64.pow(3),"fstype":"ntfs","model":"Portable SSD","log-sec":512}),
        serde_json::json!({"type":"part","path":"/dev/sdb1","size":32 * 1024u64.pow(3),"fstype":"exfat","model":"USB Flash Drive","log-sec":512}),
    ]
}

fn write_sample_file(dir: &Path) -> PathBuf {
    let path = dir.join("sample.img");
    let mut data = vec![0u8; 131072];
    let texts: [(usize, &str); 6] = [
        (1024, "项目工作进度\n1. 需求评审 已完成\n2. 原型设计 进行中\n3. 开发联调 待开始\n"),
        (2048, "客户编号,客户名称,合同金额\nC001,星河科技,128000\nC002,云帆制造,96000\n"),
        (3072, "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:李工作\r\nORG:项目组\r\nEND:VCARD\r\n"),
        (4096, "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nSUMMARY:项目评审会\r\nDTSTART:20261220T090000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"),
        (5120, "{\"project\":\"jiyi\",\"phase\":\"beta\",\"version\":\"0.1.0-Beta-1\"}\n"),
        (8192, "会议纪要\n时间：12 月 20 日 上午\n参会：项目组全体成员\n议题：预算审核与采购计划\n\n结论：按季度分批采购，预算汇总表由财务复核。\n"),
    ];
    for (off, text) in texts {
        let bytes = text.as_bytes();
        data[off..off + bytes.len()].copy_from_slice(bytes);
    }
    std::fs::write(&path, &data).unwrap();
    path
}

fn hit(
    id: usize,
    name: &str,
    ext: &str,
    size: u64,
    grade: &str,
    why: &str,
    off: u64,
    len: u64,
) -> Hit {
    Hit {
        id,
        name: name.into(),
        ext: ext.into(),
        size,
        grade: grade.into(),
        why: why.into(),
        time: 0,
        mode: "quick".into(),
        ranges: vec![(off, len)],
        encoded: vec![],
        selected: 0,
        sample: None,
        path_state: "full".into(),
        alternates: vec![],
        current: 0,
        chosen: 0,
        assessment: "ok".into(),
        assessment_detail: "目录项与数据范围一致".into(),
        ..Default::default()
    }
}

fn demo_session(dir: &Path) -> Session {
    let path = write_sample_file(dir);
    let src = Source::open(&path, false, Access::Desktop).expect("open sample");
    let mut s = Session::new(src);
    s.mode = "quick".into();
    let mut rows = vec![
        hit(
            1,
            "PROJECT/工作进度.txt",
            "txt",
            97,
            "B",
            "目录记录连续，时间与大小吻合",
            1024,
            97,
        ),
        hit(
            2,
            "PROJECT/客户资料.vcf",
            "vcf",
            66,
            "B",
            "联系人或日历记录版本、起止标记吻合",
            3072,
            66,
        ),
        hit(
            3,
            "PROJECT/采购明细.csv",
            "csv",
            88,
            "B",
            "目录记录连续，时间与大小吻合",
            2048,
            88,
        ),
        hit(
            4,
            "PROJECT/行程安排.ics",
            "ics",
            121,
            "B",
            "联系人或日历记录版本、起止标记吻合",
            4096,
            121,
        ),
        hit(
            5,
            "PROJECT/项目数据.json",
            "json",
            59,
            "B",
            "目录记录连续，时间与大小吻合",
            5120,
            59,
        ),
        hit(
            6,
            "PROJECT/会议纪要.txt",
            "txt",
            179,
            "B",
            "目录记录连续，时间与大小吻合",
            8192,
            179,
        ),
        hit(
            7,
            "PROJECT/项目预算汇总.xlsx",
            "xlsx",
            1536,
            "C",
            "ZIP 中央目录与内容特征吻合",
            16384,
            1536,
        ),
    ];
    rows[0].selected = 1;
    rows[6].selected = 1;
    rows[0].alternates = vec![
        "PROJECT/工作进度.txt".into(),
        "备份/PROJECT/工作进度-旧版.txt".into(),
    ];
    s.index.rows = rows;
    s.points.insert(
        "quick".into(),
        jiyi_app::scan::Point {
            position: 131072,
            complete: true,
            ..Default::default()
        },
    );
    s
}

fn snapshot(name: &str, steps: usize, configure: impl FnOnce(&mut App) + 'static) {
    let mut configure = Some(configure);
    let mut harness = support::builder()
        .with_size(egui::Vec2::new(W, H))
        .build_state(
            move |ctx, state: &mut Option<App>| {
                if state.is_none() {
                    let mut app = App::new_with_ctx(
                        ctx.clone(),
                        AppOptions {
                            live: false,
                            instance: None,
                            request: None,
                            demo: true,
                        },
                    );
                    if let Some(f) = configure.take() {
                        f(&mut app);
                    }
                    *state = Some(app);
                    // 字体在下一帧生效后再开始绘制
                    ctx.request_repaint();
                    return;
                }
                if let Some(app) = state.as_mut() {
                    app.render(ctx);
                }
            },
            None,
        );
    for _ in 0..steps {
        harness.step();
    }
    let img = harness.render().expect("render");
    let path = out_dir().join(format!("{name}.png"));
    img.save(&path).expect("save png");
    println!("snapshot -> {}", path.display());
}

#[test]
fn render_pages() {
    let tmp = std::env::temp_dir().join(format!("jiyi-snap-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();

    snapshot("01-home", 26, move |app| {
        app.dark_target = true;
        app.theme_t = jiyi_ui::motion::Tween::new(1.0, 0.0);
        app.devices = demo_devices();
        app.device_sel = Some(3);
        app.mem_free = Some(6 * 1024u64.pow(3));
        app.mem_budget = jiyi_app::budget(app.mem_free, 0);
    });

    for (name, dark) in [("02-results", true), ("20-light-results", false)] {
        let tmp2 = tmp.clone();
        snapshot(name, 34, move |app| {
            app.dark_target = dark;
            app.theme_t = jiyi_ui::motion::Tween::new(if dark { 1.0 } else { 0.0 }, 0.0);
            let s = demo_session(&tmp2);
            app.session = Some(s);
            app.in_results = true;
            app.has_scan = true;
            app.unsaved = true;
            app.mode = 0;
            app.list.dirty = true;
            app.focus_hit(0);
        });
    }

    {
        let tmp3 = tmp.clone();
        snapshot("03-verify", 26, move |app| {
            let s = demo_session(&tmp3);
            app.session = Some(s);
            app.in_results = true;
            app.has_scan = true;
            app.verify.active = true;
            app.verify.path = Some(PathBuf::from("/home/user/backup/辑佚_AbC123/manifest.json"));
            let mut plan = jiyi_app::files::verify::Plan::default();
            plan.total = 5;
            app.verify.plan = Some(plan);
            let mut report = Report::default();
            report.passed = 3;
            report.changed = 1;
            report.missing = 1;
            report.items = vec![
                Checked {
                    expected: Entry {
                        path: "files/PROJECT/项目预算汇总.xlsx".into(),
                        sha256: "a".repeat(64),
                        sm3: "b".repeat(64),
                    },
                    state: VState::Passed,
                    size: Some(1536),
                    sha256: "a".repeat(64),
                    sm3: "b".repeat(64),
                },
                Checked {
                    expected: Entry {
                        path: "files/PROJECT/会议纪要.txt".into(),
                        sha256: "c".repeat(64),
                        sm3: "d".repeat(64),
                    },
                    state: VState::Changed,
                    size: Some(108),
                    sha256: "e".repeat(64),
                    sm3: "d".repeat(64),
                },
                Checked {
                    expected: Entry {
                        path: "files/PROJECT/工作进度.txt".into(),
                        sha256: "f".repeat(64),
                        sm3: "0".repeat(64),
                    },
                    state: VState::Missing,
                    size: None,
                    sha256: String::new(),
                    sm3: String::new(),
                },
                Checked {
                    expected: Entry {
                        path: "files/PROJECT/客户资料.vcf".into(),
                        sha256: "1".repeat(64),
                        sm3: "2".repeat(64),
                    },
                    state: VState::Passed,
                    size: Some(51),
                    sha256: "1".repeat(64),
                    sm3: "2".repeat(64),
                },
                Checked {
                    expected: Entry {
                        path: "salvage/PROJECT/客户资料.bin".into(),
                        sha256: "3".repeat(64),
                        sm3: "4".repeat(64),
                    },
                    state: VState::Passed,
                    size: Some(4096),
                    sha256: "3".repeat(64),
                    sm3: "4".repeat(64),
                },
            ];
            app.verify.report = report;
            app.verify.started = true;
            app.verify.filter = 1;
            app.verify.dirty = true;
            app.verify.focus = Some(1);
            app.verify.recompute();
        });
    }

    snapshot("04-license", 20, move |app| {
        app.open_modal(ModalKind::License);
    });
    snapshot("05-about", 24, move |app| {
        app.open_modal(ModalKind::About);
    });

    let _ = std::fs::remove_dir_all(&tmp);
}

fn demo_wps_session(dir: &Path) -> Session {
    let path = write_sample_file(dir);
    let src = Source::open(&path, false, Access::Desktop).expect("open sample");
    let mut s = Session::new(src);
    s.mode = "wps".into();
    let now = jiyi_app::now();
    let mut a = hit(
        1,
        "工作进度.txt",
        "txt",
        74,
        "A",
        "WPS 历史备份 · 项目/工作进度.txt",
        1024,
        74,
    );
    a.time = (now - 3600) as u32;
    let mut b = hit(
        2,
        "项目预算汇总.xlsx",
        "xlsx",
        25100,
        "A",
        "WPS 历史备份 · 财务/项目预算汇总.xlsx",
        16384,
        1536,
    );
    b.time = (now - 5400) as u32;
    let mut c = hit(
        3,
        "项目预算汇总.xlsx",
        "xlsx",
        22800,
        "A",
        "WPS 历史备份 · 财务/项目预算汇总(1).xlsx",
        16384,
        1536,
    );
    c.time = (now - 86400) as u32;
    let mut d = hit(
        4,
        "会议纪要.docx",
        "docx",
        18600,
        "A",
        "WPS 历史备份 · 项目/会议纪要.docx",
        16384,
        1536,
    );
    d.time = (now - 172800) as u32;
    let mut e = hit(
        5,
        "会议纪要.docx",
        "docx",
        17200,
        "A",
        "WPS 历史备份 · 项目/会议纪要(1).docx",
        16384,
        1536,
    );
    e.time = (now - 259200) as u32;
    let mut f = hit(
        6,
        "客户资料.csv",
        "csv",
        62,
        "A",
        "WPS 历史备份 · 项目/客户资料.csv",
        2048,
        62,
    );
    f.time = (now - 600) as u32;
    s.index.rows = vec![a, b, c, d, e, f];
    s.index.rows[0].selected = 1;
    s
}

#[test]
fn render_wps_and_more() {
    let tmp = std::env::temp_dir().join(format!("jiyi-snap2-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let tmp2 = tmp.clone();
    snapshot("06-wps", 30, move |app| {
        let s = demo_wps_session(&tmp2);
        let (keys, groups) = ops::wps_keys(&s.index.rows);
        app.session = Some(s);
        app.wps_keys = keys;
        app.wps_groups = groups;
        app.in_results = true;
        app.list.dirty = true;
        app.focus_hit(0);
    });

    snapshot("07-task", 34, move |app| {
        app.devices = demo_devices();
        app.device_sel = Some(3);
        app.mem_free = Some(6 * 1024u64.pow(3));
        app.mem_budget = jiyi_app::budget(app.mem_free, 0);
        let pos = 216 * 1024u64.pow(3);
        jiyi_app::set_progress(pos, 1832, 512 * 1024u64.pow(3));
        app.speed_last_pos = pos;
        app.speed_initial = 1024 * 1024;
        app.speed_hist = [
            188, 221, 174, 195, 200, 267, 301, 236, 212, 191, 255, 246, 176, 204, 268, 250, 296,
            310, 208, 219, 160, 201, 256, 249, 279, 271, 229, 218, 247, 284,
        ]
        .into_iter()
        .map(|mib| (mib * 1024 * 1024) as f32)
        .collect();
        app.speed_now = *app.speed_hist.back().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::mem::forget(tx);
        app.job = Some(jiyi_ui::app::ActiveJob {
            title: "深度扫描 · 全部区域".into(),
            detail: "/dev/sda1    ·    Portable SSD".into(),
            visual: jiyi_ui::app::JobVisual::Scan,
            pause: true,
            cancel: true,
            cancel_label: "停止并查看结果".into(),
            started: Instant::now() - Duration::from_secs(943),
            started_at: 0.0,
            paused_at: None,
            paused_total: std::time::Duration::ZERO,
            rx,
            initial_pos: 0,
            stopping: false,
            lookup_allowed: true,
            live: None,
        });
    });
    jiyi_app::reset_control();

    snapshot("08-light-home", 26, move |app| {
        app.dark_target = false;
        app.theme_t = jiyi_ui::motion::Tween::new(0.0, 0.0);
        app.devices = demo_devices();
        app.device_sel = Some(3);
        app.mem_free = Some(6 * 1024u64.pow(3));
        app.mem_budget = jiyi_app::budget(app.mem_free, 0);
    });

    {
        let tmp3 = tmp.clone();
        snapshot("09-raid", 26, move |app| {
            let p = write_sample_file(&tmp3);
            app.raid_open = true;
            app.raid.level = 2;
            app.raid.paths = vec![p.clone(), PathBuf::from("-"), p];
        });
    }

    {
        let tmp4 = tmp.clone();
        snapshot("10-picker", 26, move |app| {
            for name in ["disk.img", "backup.jiyi", "office.vdi"] {
                std::fs::write(tmp4.join(name), b"sample").unwrap();
            }
            std::fs::create_dir_all(tmp4.join("images")).unwrap();
            let mut mode = filepick::PickMode::open_image();
            mode.start = tmp4.clone();
            filepick::open_picker(app, mode, filepick::PickPurpose::OpenImage);
        });
    }

    snapshot("11-guide", 24, move |app| {
        app.open_modal(ModalKind::Guide);
    });

    {
        let tmp5 = tmp.clone();
        snapshot("12-tools", 26, move |app| {
            let s = demo_session(&tmp5);
            app.session = Some(s);
            app.in_results = true;
            app.has_scan = true;
            app.list.dirty = true;
            app.focus_hit(0);
            actions::open_tools(app);
        });
    }

    {
        let tmp6 = tmp.clone();
        snapshot("13-scope", 28, move |app| {
            app.dark_target = true;
            app.theme_t = jiyi_ui::motion::Tween::new(1.0, 0.0);
            let s = demo_session(&tmp6);
            app.session = Some(s);
            app.in_results = true;
            app.has_scan = true;
            app.mode = 2;
            app.list.dirty = true;
            actions::open_scope_modal(app);
        });
    }

    snapshot("14-compare", 26, move |app| {
        let a = "工作表 1\nA1 项目\nB1 预算金额（元）\nA2 设备采购\nB2 68000\nA3 测试服务\nB3 6200\nA4 材料费\nB4 13800\nA5 合计\nB5 88000\n";
        let b = "工作表 1\nA1 项目\nB1 预算金额（元）\nA2 设备采购\nB2 72000\nA3 测试服务\nB3 6200\nA4 材料费\nB4 13800\nA5 合计\nB5 92000\nA6 交通费\nB6 1500\n";
        let (left, right, count) = ops::changed_lines(a, b);
        app.open_modal(ModalKind::Compare(Box::new(ops::CompareData {
            tabs: [0; 2],
            a_name: "项目预算汇总.xlsx".into(),
            a_time: 1766300000,
            b_name: "项目预算汇总.xlsx".into(),
            b_time: 1766400000,
            a_text: a.into(),
            b_text: b.into(),
            left,
            right,
            count,
        })));
    });

    snapshot("15-related", 26, move |app| {
        app.open_modal(ModalKind::RelatedCompare(Box::new(RelatedCompareData {
            reference: 0,
            cand_index: 1,
            external: false,
            ref_name: "PROJECT/项目预算汇总.xlsx".into(),
            cand_name: "备份/PROJECT/项目预算汇总-旧版.xlsx".into(),
            a_text: "工作表 1\nA1 项目\nB1 预算金额（元）\nA2 设备采购\nB2 68000\n".into(),
            b_text: "工作表 1\nA1 项目\nB1 预算金额（元）\nA2 设备采购\nB2 65000\n".into(),
            left: "第 5 行    B2 68000\n".into(),
            right: "第 5 行    B2 65000\n".into(),
            count: 1,
            tab_a: 0,
            tab_b: 0,
        })));
    });

    snapshot("16-health", 24, move |app| {
        let mut cells = Vec::new();
        let seg = 4096u64;
        for i in 0..48u64 {
            let kind = match i {
                0..=29 => "read",
                30..=33 => "gap",
                34..=36 => "partial",
                _ => "pending",
            };
            cells.push(serde_json::json!([i * seg, (i + 1) * seg, kind]));
        }
        app.open_modal(ModalKind::Health(Box::new(HealthState {
            phase: HealthPhase::Gaps(serde_json::json!({
                "read": 30 * seg, "missing": 4 * seg, "pending": 14 * seg, "cells": cells
            })),
            busy: false,
        })));
    });

    snapshot("17-export-result", 26, move |app| {
        app.open_modal(ModalKind::ExportResult(Box::new(ExportResultState {
            summary: serde_json::json!({
                "cancelled": false, "directory": "/home/user/backup/辑佚_AbC123",
                "written": 5, "failed": 0, "review": 1, "limited": 1, "duplicates": 0,
                "streams": 2, "warnings": 0, "failed_ids": []
            }),
            report_only: false,
            single: false,
        })));
    });

    snapshot("18-image-choice", 24, move |app| {
        app.open_modal(ModalKind::ImageChoice);
    });

    snapshot("19-selfcheck", 24, move |app| {
        app.open_modal(ModalKind::SelfCheck(Box::new(serde_json::json!({
            "version": jiyi_app::VERSION, "arch": "x86_64", "os": "linux", "passed": true,
            "engine_hash": true, "device_list": true,
            "memory_available": 1610612736u64, "index_budget": 402653184u64, "session_format": 1
        }))));
    });

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn render_toast() {
    snapshot("23-toast", 14, move |app| {
        app.toast(Tone::Success, "已恢复 5 个文件到所选目录");
        app.toast(Tone::Warning, "当前来源所在磁盘可用空间偏低");
    });
}
