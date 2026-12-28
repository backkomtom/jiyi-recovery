//! 交互回归：用真实指针/键盘事件驱动界面，断言状态变化。
//! 按快照布局用坐标点击，另用键盘交互验证模态焦点。

use egui::{Event, Modifiers, PointerButton, Pos2};
mod support;
use egui_kittest::Harness;
use jiyi_app::{Access, Hit, Session, Source};
use jiyi_ui::app::{App, AppOptions, ViewKind};
use jiyi_ui::dialogs::ModalKind;
use std::path::Path;
use std::path::PathBuf;

const W: f32 = 1400.0;
const H: f32 = 900.0;
const RESULT_ACTION_Y: f32 = H - 88.0 - 49.0;

struct Driver {
    h: Harness<'static, Option<App>>,
}

static INIT: std::sync::Once = std::sync::Once::new();
fn init_config() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("jiyi-interact-cfg-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    INIT.call_once(|| {
        std::env::set_var("XDG_CONFIG_HOME", &dir);
    });
    dir
}

impl Driver {
    fn new(configure: impl FnOnce(&mut App) + 'static) -> Self {
        Self::with_options(configure, true)
    }
    fn with_options(configure: impl FnOnce(&mut App) + 'static, demo: bool) -> Self {
        Self::with_size(configure, demo, W, H)
    }
    fn with_size(configure: impl FnOnce(&mut App) + 'static, demo: bool, w: f32, h: f32) -> Self {
        init_config();
        let mut configure = Some(configure);
        let mut h = support::builder()
            .with_size(egui::Vec2::new(w, h))
            .build_state(
                move |ctx, state: &mut Option<App>| {
                    if state.is_none() {
                        let mut app = App::new_with_ctx(
                            ctx.clone(),
                            AppOptions {
                                live: false,
                                instance: None,
                                request: None,
                                demo,
                            },
                        );
                        if let Some(f) = configure.take() {
                            f(&mut app);
                        }
                        *state = Some(app);
                        ctx.request_repaint();
                        return;
                    }
                    if let Some(app) = state.as_mut() {
                        app.render(ctx);
                    }
                },
                None,
            );
        // 初始化两帧（字体生效 + 首帧布局）
        h.step();
        h.step();
        let mut driver = Self { h };
        if driver.app().preview.hit.is_some() && driver.app().busy() {
            wait_until(&mut driver, "初始预览", |app| !app.busy());
        }
        driver
    }
    fn app(&self) -> &App {
        self.h.state().as_ref().unwrap()
    }
    fn app_mut(&mut self) -> &mut App {
        self.h.state_mut().as_mut().unwrap()
    }
    fn settle(&mut self, n: usize) {
        for _ in 0..n {
            self.h.step();
        }
    }
    fn hover(&mut self, x: f32, y: f32) {
        self.h
            .input_mut()
            .events
            .push(Event::PointerMoved(Pos2::new(x, y)));
        self.h.step();
        self.h.step();
    }
    fn click(&mut self, x: f32, y: f32) {
        self.click_frame(Pos2::new(x, y));
        self.h.step();
    }
    fn click_frame(&mut self, pos: Pos2) {
        self.h.input_mut().events.push(Event::PointerMoved(pos));
        self.h.step();
        self.h.input_mut().events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        self.h.step();
        self.h.input_mut().events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        self.h.step();
    }
    fn click_label(&mut self, label: &str) {
        let pos = self
            .h
            .output()
            .shapes
            .iter()
            .rev()
            .find_map(|item| match &item.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("未显示控件 {label}"));
        // 检查点击发生当帧的链接指令，避免后续重绘丢弃平台输出。
        self.click_frame(pos);
    }
    fn key(&mut self, key: egui::Key) {
        self.modified_key(key, Modifiers::NONE);
    }
    fn modified_key(&mut self, key: egui::Key, modifiers: Modifiers) {
        self.h.input_mut().modifiers = modifiers;
        self.h.input_mut().events.push(Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
        self.h.step();
        self.h.input_mut().events.push(Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers,
        });
        self.h.step();
        self.h.input_mut().modifiers = Modifiers::NONE;
    }
    fn type_text(&mut self, text: &str) {
        self.h.input_mut().events.push(Event::Text(text.into()));
        self.h.step();
    }
    fn snapshot(&mut self, name: &str) {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
        std::fs::create_dir_all(&dir).unwrap();
        let img = self.h.render().unwrap();
        img.save(dir.join(format!("interact-{name}.png"))).unwrap();
    }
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
            74,
            "B",
            "目录记录连续，时间与大小吻合",
            1024,
            74,
        ),
        hit(
            2,
            "PROJECT/客户资料.vcf",
            "vcf",
            51,
            "B",
            "联系人或日历记录版本、起止标记吻合",
            3072,
            51,
        ),
        hit(
            3,
            "PROJECT/采购明细.csv",
            "csv",
            62,
            "B",
            "目录记录连续，时间与大小吻合",
            2048,
            62,
        ),
        hit(
            4,
            "PROJECT/行程安排.ics",
            "ics",
            120,
            "B",
            "联系人或日历记录版本、起止标记吻合",
            4096,
            120,
        ),
        hit(
            5,
            "PROJECT/项目数据.json",
            "json",
            48,
            "B",
            "目录记录连续，时间与大小吻合",
            5120,
            48,
        ),
        hit(
            6,
            "PROJECT/会议纪要.txt",
            "txt",
            108,
            "B",
            "目录记录连续，时间与大小吻合",
            8192,
            108,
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

fn demo_devices() -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({"type":"disk","path":"/dev/vda","size":21474836480u64,"fstype":"","mountpoint":"/","model":"Kunpeng SSD 20G","log-sec":512,"children":[{"type":"part","name":"vda1","size":21474836480u64,"fstype":"ext4","mountpoint":"/"}]}),
        serde_json::json!({"type":"part","path":"/dev/vdb1","size":67108864u64,"fstype":"ext4","mountpoint":"","model":"Local Device","log-sec":512,"disc-max":1073741824u64}),
    ]
}

#[test]
fn home_device_row_click_selects() {
    let mut d = Driver::new(|_| {});
    d.app_mut().devices = demo_devices();
    d.settle(3);
    assert_eq!(d.app().device_sel, None);
    // 第二行设备中心（左卡片内）
    d.click(300.0, 530.0);
    println!("device_sel after click = {:?}", d.app().device_sel);
    d.snapshot("home-after-device-click");
    assert_eq!(d.app().device_sel, Some(1), "点击设备行应选中对应设备");
    // 点击开始扫描应弹出只读访问确认
    d.click(1190.0, 848.0);
    d.settle(18);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Confirm(_))
        ),
        "未打开来源点击开始扫描应先确认只读访问，当前={:?}",
        d.app().modal.as_ref().map(|m| m.kind.name())
    );
    d.snapshot("home-device-confirm");
    d.key(egui::Key::Escape);
    d.settle(16);
    assert!(d.app().modal.is_none(), "Esc 应取消确认");
    assert!(d.app().session.is_none(), "取消后不应打开来源");
}

#[test]
fn modal_buttons_clickable_and_inside_click_keeps_modal() {
    let mut d = Driver::new(|_| {});
    d.settle(3);
    // 打开“关于”：右上角最右图标按钮（x≈1352, y≈32）
    d.click(1352.0, 32.0);
    d.settle(20);
    println!(
        "modal after about click = {:?}",
        d.app()
            .modal
            .as_ref()
            .map(|m| std::mem::discriminant(&m.kind))
    );
    d.snapshot("modal-about-open");
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::About)
        ),
        "点击关于应打开关于弹层"
    );
    // 点击卡片空白处（标题下方空白）不应关闭
    d.click(700.0, 240.0);
    d.settle(10);
    assert!(d.app().modal.is_some(), "点击卡片内部不应关闭弹层");
    // 点击弹窗外遮罩应关闭
    d.click(60.0, 500.0);
    d.settle(20);
    assert!(d.app().modal.is_none(), "点击遮罩应关闭可关闭的弹层");
}

#[test]
fn license_modal_can_be_accepted() {
    let cfg = init_config();
    for name in ["consent.json", "updates.json"] {
        let _ = std::fs::remove_file(cfg.join("jiyi-recovery").join(name));
    }
    let mut d = Driver::new(|app| {
        app.open_modal(ModalKind::License);
    });
    d.settle(25);
    assert!(matches!(
        d.app().modal.as_ref().map(|m| &m.kind),
        Some(ModalKind::License)
    ));
    // 协议弹层不可通过 Esc 或点击遮罩关闭
    d.key(egui::Key::Escape);
    d.settle(16);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::License)
        ),
        "Esc 不应关闭协议弹层"
    );
    d.click(100.0, 450.0);
    d.settle(16);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::License)
        ),
        "点击遮罩不应关闭协议弹层"
    );
    d.snapshot("license-after-backdrop");
    // 勾选同意
    d.click(351.0, 687.0);
    d.settle(6);
    d.snapshot("license-checked");
    assert!(d.app().license_agreed, "点击复选框应勾选同意协议");
    // 点击“同意并继续”
    d.click(985.0, 735.0);
    d.settle(10);
    d.snapshot("license-accepted");
    assert!(
        !matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::License)
        ),
        "接受协议后应离开协议弹层，当前={:?}",
        d.app().modal.as_ref().map(|m| m.kind.name())
    );
    assert!(!cfg.join("jiyi-recovery/consent.json").exists());
    assert!(!cfg.join("jiyi-recovery/updates.json").exists());
    assert!(!jiyi_app::accepted());

    d.app_mut().open_modal(ModalKind::License);
    d.settle(25);
    d.click(351.0, 687.0);
    d.click(943.0, 694.0);
    d.settle(6);
    assert!(d.app().license_agreed && d.app().remember_consent);
    assert!(!jiyi_app::accepted(), "仅勾选时还没有提交同意");
    d.click(985.0, 735.0);
    d.settle(10);
    let consent = cfg.join("jiyi-recovery/consent.json");
    assert!(consent.is_file() && jiyi_app::accepted());
    std::fs::remove_file(consent).unwrap();
    let _ = std::fs::remove_dir(cfg.join("jiyi-recovery"));
}

#[test]
fn license_modal_traps_keyboard_focus() {
    let dir = init_config();
    let _ = std::fs::remove_file(dir.join("jiyi-recovery/consent.json"));
    let mut d = Driver::with_options(|_| {}, false);
    d.settle(20);
    let check = |app: &App| {
        assert!(matches!(
            app.modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::License)
        ));
        assert_eq!(app.view_kind(), ViewKind::Home);
        assert!(!app.startup_done && !app.busy() && !app.log_open);
        assert!(!app.dark_target && app.session.is_none());
        app.ctx.memory(|m| {
            assert_eq!(
                m.top_modal_layer().map(|l| l.id),
                Some(egui::Id::new("jiyi-modal-card"))
            )
        });
    };
    for modifiers in [Modifiers::NONE, Modifiers::SHIFT] {
        for _ in 0..40 {
            d.modified_key(egui::Key::Tab, modifiers);
            check(d.app());
            for key in [egui::Key::Space, egui::Key::Enter] {
                // 不提交同意。许可层内的“退出应用”是合法按钮，测试宿主不真正退出。
                d.app_mut().license_agreed = false;
                d.key(key);
                d.app_mut().want_quit = false;
                d.settle(1);
                check(d.app());
            }
        }
    }
    for x in [275.0, 395.0, 530.0, 1154.0, 1220.0, 1280.0, 1312.0, 1360.0] {
        d.click(x, 32.0);
        check(d.app());
    }
    jiyi_ui::workflows::open_about(d.app_mut());
    d.app_mut().open_modal(ModalKind::Guide);
    d.app_mut().close_modal();
    d.settle(8);
    check(d.app());
    d.app_mut().license_agreed = false;
    d.app_mut().remember_consent = false;
    d.click(351.0, 687.0);
    d.click(985.0, 735.0);
    d.settle(12);
    assert!(matches!(
        d.app().modal.as_ref().map(|m| &m.kind),
        Some(ModalKind::Guide)
    ));
}

#[test]
fn license_text_can_be_selected_and_copied_but_is_read_only() {
    let mut d = Driver::new(|app| app.open_modal(ModalKind::License));
    d.settle(20);
    d.click(480.0, 254.0);
    d.type_text("修改正文");
    d.modified_key(egui::Key::A, Modifiers::COMMAND);
    d.h.input_mut().events.push(Event::Copy);
    d.h.step();
    assert!(d
        .h
        .output()
        .platform_output
        .commands
        .iter()
        .any(|cmd| matches!(cmd,egui::OutputCommand::CopyText(s) if *s==jiyi_app::plain_terms())));
}

#[test]
fn picker_selects_file_and_cancels() {
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-pick-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("images")).unwrap();
    std::fs::write(tmp.join("disk.img"), b"sample").unwrap();
    std::fs::write(tmp.join("other.txt"), b"text").unwrap();
    let tmp2 = tmp.clone();
    let mut d = Driver::new(move |app| {
        let mut mode = jiyi_ui::filepick::PickMode::open_file("添加成员镜像", "选择阵列成员镜像");
        mode.exts = vec!["img".into()];
        mode.start = tmp2.clone();
        jiyi_ui::filepick::open_picker(app, mode, jiyi_ui::filepick::PickPurpose::RaidImage);
    });
    d.settle(24);
    d.snapshot("picker-open");
    assert!(matches!(
        d.app().modal.as_ref().map(|m| &m.kind),
        Some(ModalKind::Picker(_))
    ));
    let names = picker_texts(d.app());
    assert_eq!(
        names,
        vec!["images".to_string(), "disk.img".to_string()],
        "应排序目录在前并过滤非镜像文件"
    );
    // 点击 disk.img 行并确认
    d.click(550.0, 363.0);
    d.settle(6);
    d.click(1046.0, 664.0);
    d.settle(12);
    assert!(d.app().modal.is_none(), "确认后选择器应关闭");
    assert_eq!(
        d.app().raid.paths,
        vec![tmp.join("disk.img")],
        "选择的镜像应交给 RAID 成员回调"
    );
    // 重新打开，点击取消按钮
    {
        let app = d.app_mut();
        let mut mode = jiyi_ui::filepick::PickMode::open_file("添加成员镜像", "选择阵列成员镜像");
        mode.start = tmp.clone();
        jiyi_ui::filepick::open_picker(app, mode, jiyi_ui::filepick::PickPurpose::RaidImage);
    }
    d.settle(20);
    d.click(985.0, 664.0);
    d.settle(12);
    assert!(d.app().modal.is_none(), "取消应关闭选择器");
    assert_eq!(d.app().raid.paths.len(), 1, "取消不应添加成员");
    let _ = std::fs::remove_dir_all(&tmp);
}

fn picker_texts(app: &App) -> Vec<String> {
    match app.modal.as_ref().map(|m| &m.kind) {
        Some(ModalKind::Picker(st)) => st.entries.iter().map(|e| e.name.clone()).collect(),
        _ => Vec::new(),
    }
}

fn sample_image(tmp: &std::path::Path) -> PathBuf {
    let path = tmp.join("disk.img");
    let mut data = vec![0u8; 32768];
    let texts: [(usize, &str); 3] = [
        (
            1024,
            "项目工作进度\n1. 需求评审 已完成\n2. 原型设计 进行中\n",
        ),
        (
            2048,
            "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Offline\r\nEND:VCARD\r\n",
        ),
        (4096, "{\"project\":\"jiyi\",\"ok\":true}\n"),
    ];
    for (off, t) in texts {
        let b = t.as_bytes();
        data[off..off + b.len()].copy_from_slice(b);
    }
    std::fs::write(&path, &data).unwrap();
    path
}

fn wait_until(d: &mut Driver, what: &str, mut pred: impl FnMut(&App) -> bool) {
    for _ in 0..600 {
        d.h.step();
        if pred(d.app()) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    d.snapshot("wait-timeout");
    panic!("等待超时：{what}");
}

#[test]
fn full_scan_preview_export_verify_flow() {
    let engine = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/jiyi-recover");
    if !engine.exists() {
        eprintln!("跳过：未找到 target/debug/jiyi-recover，先执行 cargo build -p jiyi-cli");
        return;
    }
    std::env::set_var("JIYI_ENGINE", &engine);
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-flow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    sample_image(&tmp);
    let tmp2 = tmp.clone();
    let mut d = Driver::new(move |app| {
        let mut mode = jiyi_ui::filepick::PickMode::open_image();
        mode.start = tmp2.clone();
        jiyi_ui::filepick::open_picker(app, mode, jiyi_ui::filepick::PickPurpose::OpenImage);
    });
    d.settle(24);
    // 点击 disk.img 行（单文件首行）
    d.click(550.0, 333.0);
    d.settle(4);
    d.click(1038.0, 664.0); // 打开
    wait_until(&mut d, "打开镜像生成会话", |a| {
        a.session.is_some() && a.modal.is_none() && a.job.is_none()
    });
    assert!(!d.app().in_results);
    d.settle(10);
    d.snapshot("flow-home-with-source");
    std::fs::create_dir_all(tmp.join("out")).unwrap();

    // 选择深度扫描模式（第三个模式卡）
    d.click(1160.0, 435.0);
    d.settle(6);
    assert_eq!(d.app().mode, 2, "点击第三个模式卡应选择全部区域深扫");
    // 开始扫描
    d.click(1190.0, 848.0);
    d.settle(3);
    d.snapshot("flow-scan-start");
    assert!(d.app().job.is_some(), "点击开始扫描应启动任务");
    wait_until(&mut d, "深度扫描完成进入结果页", |a| {
        a.job.is_none()
            && a.in_results
            && a.session.as_ref().is_some_and(|s| !s.index.rows.is_empty())
    });
    d.settle(20);
    d.snapshot("flow-results");
    let n = d.app().session.as_ref().unwrap().index.rows.len();
    println!("scan hits = {n}");
    assert!(n >= 1, "深度扫描应至少找到 vcf");
    assert!(matches!(d.app().modal.as_ref().map(|m| &m.kind),
        Some(ModalKind::Confirm(dialog)) if dialog.confirm == "查找碎片与视频"));
    d.click_label("查看结果");
    d.settle(12);
    assert!(d.app().modal.is_none() && d.app().job.is_none());

    // 点击第一行预览
    d.click(600.0, 285.0);
    wait_until(&mut d, "首行预览完成", |app| {
        !app.busy() && app.preview.has_preview
    });
    d.settle(12);
    println!(
        "focus={:?} preview.hit={:?} has_data={} title={}",
        d.app().list.focus,
        d.app().preview.hit,
        d.app().preview.has_preview,
        d.app().preview.title
    );
    d.snapshot("flow-preview");
    assert!(d.app().preview.hit.is_some(), "单击行应加载预览");
    assert!(d.app().preview.has_preview, "预览应读取到内容");
    assert!(
        d.app().preview.text.contains("VCARD"),
        "预览应显示 vcf 正文: {:?}",
        d.app().preview.text
    );
    // 切换预览标签到“恢复依据”
    d.click(1196.0, 282.0);
    d.settle(8);
    assert_eq!(d.app().preview.tab, 1, "点击“恢复依据”应切换预览标签");
    // 切回文件预览
    d.click(1077.0, 282.0);
    d.settle(6);

    // 勾选第一行
    let checked0 = d.app().list.checked;
    d.click(329.0, 285.0);
    d.settle(8);
    println!("checked {} -> {}", checked0, d.app().list.checked);
    d.snapshot("flow-checked");
    assert_eq!(d.app().list.checked, checked0 + 1, "点击行复选框应勾选该行");

    // 全选筛选结果
    d.click(347.0, RESULT_ACTION_Y);
    d.settle(8);
    assert_eq!(d.app().list.checked, n, "全选筛选结果应勾选所有匹配项");

    // 恢复前检查（结构检查）
    d.click(1038.0, 866.0);
    wait_until(&mut d, "结构检查完成", |a| {
        a.job.is_none()
            && matches!(
                a.modal.as_ref().map(|m| &m.kind),
                Some(ModalKind::Message(_))
            )
    });
    d.settle(12);
    d.snapshot("flow-assess-done");
    d.key(egui::Key::Escape);
    d.settle(14);
    assert!(d.app().modal.is_none(), "关闭检查结果提示");
    assert!(d.app().unsaved, "结构检查后应标记会话未保存");

    // 恢复所选文件 → 选择输出目录
    d.click(1285.0, 866.0);
    d.settle(20);
    match d.app().modal.as_ref().map(|m| &m.kind) {
        Some(ModalKind::Picker(_)) => {}
        other => panic!("应打开输出目录选择器，当前={:?}", other.map(|k| k.name())),
    }
    // 直接切换选择器目录到 out，再点击“选择此文件夹”
    {
        let app = d.app_mut();
        if let Some(m) = app.modal.as_mut() {
            if let ModalKind::Picker(st) = &mut m.kind {
                st.navigate(tmp.join("out"));
            }
        }
    }
    d.settle(8);
    d.snapshot("flow-export-dir-picker");
    // 按可见文字点击，避免卡片高度随路径显示变化导致固定坐标失效
    d.click_label("选择此文件夹");
    // 小文件可能在下一帧就已导出，直接等待选择器被恢复结果替换。
    wait_until(&mut d, "恢复导出完成", |a| {
        a.modal
            .as_ref()
            .is_some_and(|m| matches!(m.kind, ModalKind::ExportResult(_)))
    });
    d.settle(16);
    d.snapshot("flow-export-result");
    {
        let app = d.app();
        if let Some(m) = app.modal.as_ref() {
            if let ModalKind::ExportResult(st) = &m.kind {
                println!("export summary: {}", st.summary);
                assert!(
                    st.summary["written"].as_u64().unwrap_or(0) >= 1,
                    "应至少写出 1 个文件"
                );
            }
        }
    }
    // 点击“校验副本”进入校验页
    d.click(732.0, 573.0);
    wait_until(&mut d, "校验页载入清单", |a| {
        a.verify.active && a.verify.plan.is_some() && a.modal.is_none() && a.job.is_none()
    });
    d.settle(18);
    d.snapshot("flow-verify-loaded");
    // 开始校验
    d.click(1308.0, 175.0);
    wait_until(&mut d, "校验完成", |a| {
        a.verify.started && !a.verify.running && a.job.is_none()
    });
    d.settle(24);
    d.snapshot("flow-verify-done");
    println!(
        "verify: total={} passed={} changed={} missing={} failed={}",
        d.app().verify.report.total(),
        d.app().verify.report.passed,
        d.app().verify.report.changed,
        d.app().verify.report.missing,
        d.app().verify.report.failed
    );
    assert_eq!(d.app().verify.report.total(), 1, "校验应核对 1 项");
    assert_eq!(d.app().verify.report.passed, 1, "恢复副本应校验通过");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn results_interactions() {
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-res-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let tmp2 = tmp.clone();
    let mut d = Driver::new(move |app| {
        let s = demo_session(&tmp2);
        app.session = Some(s);
        app.in_results = true;
        app.has_scan = true;
        app.unsaved = true;
        app.mode = 0;
        app.list.dirty = true;
        app.focus_hit(0);
        assert!(app.busy(), "预览操作应交给后台任务");
        assert_eq!(app.preview.text, "正在读取预览…");
    });
    d.settle(34);
    d.snapshot("res-initial");
    assert_eq!(d.app().list.checked, 2, "demo 初始应勾选 2 项");
    // 悬停分类行：左侧展开箭头与勾选框不能被悬停底色盖住（快照人工复核）。
    d.hover(112.0, 315.0);
    d.settle(10);
    d.snapshot("res-tree-hover");

    // 1) 点击侧栏“文档”分类（Group 1）
    d.click(112.0, 315.0);
    d.settle(10);
    println!(
        "tree active={:?} matched={}",
        d.app().tree.active,
        d.app().list.ids.len()
    );
    assert_eq!(
        d.app().tree.active,
        jiyi_ui::app::Branch::Group(1),
        "点击“文档”应筛选该分类"
    );
    assert_eq!(d.app().list.ids.len(), 2, "文档分类应剩 2 项");
    // 回到“全部文件”
    d.click(112.0, 279.0);
    d.settle(10);
    assert_eq!(d.app().list.ids.len(), 7, "回到全部文件应显示 7 项");

    // 2) 树节点“全部文件”复选框：全选 / 清空
    d.click(57.0, 279.0);
    d.settle(8);
    println!("after tree check all: checked={}", d.app().list.checked);
    assert_eq!(d.app().list.checked, 7, "树节点勾选应全选所有行");
    d.click(57.0, 279.0);
    d.settle(8);
    assert_eq!(d.app().list.checked, 0, "再次点击应清空勾选");

    // 3) 点击第二行预览
    d.click(600.0, 333.0);
    wait_until(&mut d, "第二行预览完成", |app| {
        !app.busy() && app.preview.hit == Some(1)
    });
    d.settle(10);
    println!(
        "preview title={} hit={:?}",
        d.app().preview.title,
        d.app().preview.hit
    );
    assert_eq!(d.app().preview.hit, Some(1), "单击第二行应聚焦第二项");
    assert!(
        d.app().preview.text.contains("VCARD"),
        "第二项预览应显示 vcf 文本"
    );
    // 恢复依据标签
    d.click(1196.0, 282.0);
    d.settle(6);
    assert_eq!(d.app().preview.tab, 1);
    assert!(d.app().preview.basis.contains("恢复依据"));

    // 4) 搜索输入
    d.click(250.0, 158.0);
    d.settle(4);
    d.type_text("会议");
    d.settle(8);
    println!(
        "query search={:?} matched={}",
        d.app().list.query.search,
        d.app().list.ids.len()
    );
    d.snapshot("res-search");
    assert_eq!(d.app().list.query.search, "会议", "输入应写入搜索框");
    assert_eq!(d.app().list.ids.len(), 1, "搜索“会议”应过滤为 1 项");
    // 清空搜索：点击重置
    d.click(1135.0, 158.0);
    d.settle(8);
    assert_eq!(d.app().list.query.search, "", "重置应清空搜索");
    assert_eq!(d.app().list.ids.len(), 7);

    // 5) 范围下拉：选择“现存文件”（scope=2）
    d.click(820.0, 158.0);
    d.settle(6);
    d.snapshot("res-scope-open");
    d.click(820.0, 252.0);
    d.settle(8);
    println!(
        "scope={} matched={}",
        d.app().list.query.scope,
        d.app().list.ids.len()
    );
    d.snapshot("res-scope-picked");
    assert_eq!(d.app().list.query.scope, 2, "下拉应选中“现存文件”");
    assert_eq!(d.app().list.ids.len(), 0, "demo 数据无现存文件");

    // 6) 重置后测试“只看已选”
    d.click(1135.0, 158.0);
    d.settle(10);
    assert_eq!(d.app().list.ids.len(), 7);
    d.click(329.0, 285.0);
    d.settle(8);
    assert_eq!(d.app().list.checked, 1, "勾选第一行");
    d.click(1018.0, 158.0);
    d.settle(8);
    assert!(d.app().list.query.only, "勾选只看已选");
    assert_eq!(d.app().list.ids.len(), 1, "只看已选应显示 1 项");
    d.click(1018.0, 158.0);
    d.settle(8);
    assert_eq!(d.app().list.ids.len(), 7);

    // 7) 排序下拉：大小降序
    d.click(940.0, 158.0);
    d.settle(6);
    d.snapshot("res-order-open");
    d.click(940.0, 220.0);
    d.settle(8);
    assert_eq!(d.app().list.query.order, 1, "排序应切换为大小降序");
    assert_eq!(
        d.app().list.ids.first().copied(),
        Some(6),
        "最大文件应排在首位"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn tools_logs_theme_guide_interactions() {
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-tools-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let tmp2 = tmp.clone();
    let mut d = Driver::new(move |app| {
        let s = demo_session(&tmp2);
        app.session = Some(s);
        app.in_results = true;
        app.has_scan = true;
        app.unsaved = true;
        app.mode = 0;
        app.list.dirty = true;
        app.focus_hit(0);
        app.log(jiyi_ui::app::LogLevel::Info, "桌面启动", "安装模式");
    });
    d.settle(30);

    // 恢复工具 → 浏览原目录
    d.click(612.0, 150.0);
    d.settle(18);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Tools)
        ),
        "应打开恢复工具"
    );
    d.click(855.0, 616.0);
    d.settle(14);
    assert!(d.app().modal.is_none(), "点击浏览原目录应关闭工具弹层");
    assert!(d.app().tree.folders, "应切换到原目录树");
    // 回到文件类型
    d.click(95.0, 222.0);
    d.settle(10);
    assert!(!d.app().tree.folders, "切回文件类型");

    // 恢复工具 → 校验恢复结果
    d.click(612.0, 150.0);
    d.settle(16);
    d.click(855.0, 569.0);
    d.settle(16);
    assert!(d.app().verify.active, "点击校验恢复结果应进入校验页");
    assert!(d.app().modal.is_none());
    // 点击 WPS 标签且会话未保存：应弹出离开确认，Esc 取消后留在结果页
    d.click(395.0, 32.0);
    d.settle(16);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Confirm(_))
        ),
        "存在未保存会话时切换 WPS 标签应先确认"
    );
    d.key(egui::Key::Escape);
    d.settle(16);
    assert!(d.app().modal.is_none());
    d.click(275.0, 32.0); // 回到磁盘恢复标签
    d.settle(16);
    assert!(!d.app().verify.active, "点击磁盘恢复标签应返回结果页");

    // 日志抽屉
    d.settle(30);
    let fallback = jiyi_app::date(u64::MAX);
    assert!(!fallback.is_empty());
    d.app_mut().logs.back_mut().unwrap().time = "时间未知".into();
    d.click(1321.0, 32.0); // 日志图标
    d.settle(14);
    println!("log_open={}", d.app().log_open);
    d.snapshot("tools-log-drawer");
    assert!(d.app().log_open, "点击日志图标应打开日志抽屉");
    d.key(egui::Key::Escape);
    d.settle(16);
    assert!(!d.app().log_open, "Esc 应关闭日志抽屉");
    // 点击遮罩也应关闭日志抽屉
    d.click(1321.0, 32.0);
    d.settle(14);
    assert!(d.app().log_open);
    d.click(100.0, 500.0);
    d.settle(16);
    assert!(!d.app().log_open, "点击遮罩应关闭日志抽屉");

    // 首次启动为浅色，切换可往返。
    assert!(!d.app().dark_target);
    d.click(1220.0, 32.0);
    d.settle(30);
    assert!(d.app().dark_target && d.app().pal.dark);
    d.click(1154.0, 32.0);
    d.settle(30);
    assert!(!d.app().dark_target && !d.app().pal.dark);

    // 使用指引
    d.click(1282.0, 32.0);
    d.settle(18);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Guide)
        ),
        "应打开使用指引"
    );
    d.key(egui::Key::Escape);
    d.settle(18);
    assert!(d.app().modal.is_none(), "Esc 应关闭使用指引");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn filters_and_alias_modals() {
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-fa-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let tmp2 = tmp.clone();
    let mut d = Driver::new(move |app| {
        let s = demo_session(&tmp2);
        app.session = Some(s);
        app.in_results = true;
        app.has_scan = true;
        app.unsaved = true;
        app.mode = 0;
        app.list.dirty = true;
        app.focus_hit(0);
    });
    d.settle(30);
    // 打开筛选
    d.click(730.0, 150.0);
    d.settle(18);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Filters(_))
        ),
        "应打开更多筛选"
    );
    d.snapshot("filters-open");
    // 输入扩展名 vcf 并应用
    d.click(700.0, 434.0);
    d.settle(4);
    d.type_text("vcf");
    d.settle(4);
    d.click(1045.0, 734.0);
    d.settle(12);
    println!(
        "filter ext={:?} ids={}",
        d.app().list.filter.ext,
        d.app().list.ids.len()
    );
    assert!(d.app().modal.is_none(), "应用筛选后应关闭弹层");
    assert_eq!(d.app().list.filter.ext, "vcf", "扩展名应写入筛选");
    assert_eq!(d.app().list.ids.len(), 1, "按 vcf 筛选应剩 1 项");
    // 再次打开并重置
    d.click(730.0, 150.0);
    d.settle(16);
    d.click(350.0, 734.0);
    d.settle(12);
    assert!(d.app().list.filter.ext.is_empty(), "重置应清空筛选");
    assert_eq!(d.app().list.ids.len(), 7, "重置后应显示全部");

    // 打开历史名称并选择第二项
    d.click(700.0, 285.0); // 先聚焦第 1 行（有历史名称）
    wait_until(&mut d, "历史名称预览", |app| {
        !app.busy() && app.preview.hit == Some(0)
    });
    d.settle(10);
    d.click(1100.0, RESULT_ACTION_Y);
    d.settle(18);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Alias(_))
        ),
        "应打开历史名称选择"
    );
    d.snapshot("alias-open");
    d.click(550.0, 469.0);
    d.settle(6);
    d.click(892.0, 540.0);
    wait_until(&mut d, "历史名称变更后的预览", |app| {
        !app.busy() && app.preview.hit == Some(0)
    });
    d.settle(12);
    let name = d.app().session.as_ref().unwrap().index.rows[0].name.clone();
    println!("alias chosen name={name}");
    assert!(name.contains("旧版"), "应使用所选历史名称: {name}");
    assert_eq!(
        d.app().preview.title,
        name.rsplit('/').next().unwrap(),
        "预览标题应刷新"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn result_filters_combine_types_paths_grades_and_size_without_losing_selection() {
    fn draft(d: &Driver) -> &jiyi_ui::dialogs::FilterDraft {
        match d.app().modal.as_ref().map(|m| &m.kind) {
            Some(ModalKind::Filters(draft)) => draft,
            _ => panic!("结果筛选应保持打开"),
        }
    }
    fn filter_card(d: &Driver) -> egui::Rect {
        painted_rects(d)
            .find(|r| {
                r.fill == d.app().pal.card
                    && (r.rect.width() - 838.0).abs() < 1.0
                    && r.rect.height() > 500.0
            })
            .expect("筛选面板应完整显示")
            .rect
    }

    for (w, h, dark) in [(W, H, false), (1120.0, 720.0, true)] {
        let dir = jiyi_app::private_dir(&std::env::temp_dir(), "jiyi-results-filter").unwrap();
        let session = demo_session(&dir);
        let mut d = Driver::with_size(
            move |app| {
                app.session = Some(session);
                app.dark_target = dark;
                app.theme_t = jiyi_ui::motion::Tween::new(if dark { 1.0 } else { 0.0 }, 0.0);
                app.in_results = true;
                app.has_scan = true;
                app.list.dirty = true;
            },
            true,
            w,
            h,
        );
        d.settle(18);
        let button_x = w - 674.0;
        d.click(button_x, 150.0);
        d.settle(16);
        let card = filter_card(&d);
        assert!(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(w, h)).contains_rect(card));
        let inner = card.shrink(23.0);
        let click = |d: &mut Driver, x, y| d.click(inner.left() + x, inner.top() + y);
        let height = inner.height();
        assert_eq!(draft(&d).preview, (7, 7));
        click(&mut d, 244.0, 128.0); // .txt
        assert_eq!(draft(&d).preview, (7, 2));
        click(&mut d, 65.0, 185.0); // 表格
        assert_eq!(draft(&d).group, 2);
        click(&mut d, 658.0, 81.0); // 全选本类，保留其他类别
        assert_eq!(draft(&d).preview, (7, 4));
        click(&mut d, 394.0, 128.0); // 去掉 .xlsx
        click(&mut d, 65.0, 114.0); // 返回全部类型
        assert_eq!(draft(&d).ext, "txt csv");
        click(&mut d, 152.0, height - 228.0);
        d.type_text("PROJECT");
        click(&mut d, 470.0, height - 228.0);
        d.type_text("60 B");
        click(&mut d, 690.0, height - 228.0);
        d.type_text("5 B");
        click(&mut d, 740.0, height - 20.0);
        assert!(draft(&d).error.is_some());
        assert_eq!(d.app().filter_count(), 0);
        assert_eq!(filter_card(&d), card);
        click(&mut d, 765.0, height - 228.0);
        for _ in 0..3 {
            d.key(egui::Key::Backspace);
        }
        d.type_text("80 B");
        click(&mut d, 440.0, height - 175.0); // 等级 B
        click(&mut d, 341.0, height - 125.0); // 结构通过
        d.settle(20);
        assert_eq!((draft(&d).grade, draft(&d).assessment), (2, 2));
        assert_eq!(draft(&d).preview, (7, 2));
        assert_eq!(filter_card(&d), card);
        d.snapshot(if dark {
            "filters-small-dark"
        } else {
            "filters-ready"
        });
        click(&mut d, 740.0, height - 20.0);
        d.settle(15);
        assert!(d.app().modal.is_none());
        assert_eq!(d.app().list.ids, vec![0, 2]);
        assert_eq!(d.app().list.checked, 2);
        assert_eq!(d.app().filter_count(), 5);
        // egui 根据最近几帧的速度识别悬停。这里按 60 Hz 移动鼠标。
        for dx in [-20.0, -12.0, -4.0, 0.0] {
            d.h.input_mut().time = Some(d.app().time + 1.0 / 60.0);
            d.h.input_mut()
                .events
                .push(Event::PointerMoved(Pos2::new(button_x + dx, 150.0)));
            d.h.step();
        }
        d.h.input_mut().time = None;
        d.settle(10);
        assert!(
            d.h.output().shapes.iter().any(|s| matches!(
                &s.shape, egui::Shape::Text(t) if t.galley.text() == "最小值"
            )),
            "悬停应显示当前生效的筛选条件"
        );
        d.snapshot(if dark {
            "filters-summary-dark"
        } else {
            "filters-summary"
        });
        d.click(button_x, 150.0);
        d.settle(16);
        assert_eq!(draft(&d).min, "60 B");
        assert_eq!(draft(&d).max, "80 B");
        click(&mut d, 749.0, 81.0); // 清空已选扩展名
        assert!(draft(&d).ext.is_empty());
        click(&mut d, 640.0, height - 20.0); // 取消后条件、勾选保持
        d.settle(14);
        assert_eq!(d.app().list.filter.ext, "txt csv");
        assert_eq!(d.app().list.checked, 2);
        assert_eq!(d.app().list.ids, vec![0, 2]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn deep_scope_small_light_interactions() {
    fn draft(driver: &Driver) -> &jiyi_ui::dialogs::ScopeDraft {
        match driver.app().modal.as_ref().map(|m| &m.kind) {
            Some(ModalKind::Scope(scope)) => scope,
            _ => panic!("深扫选项应保持打开"),
        }
    }

    fn scope_card(driver: &Driver) -> egui::Rect {
        painted_rects(driver)
            .find(|r| {
                r.fill == driver.app().pal.card && r.rect.width() > 800.0 && r.rect.height() > 500.0
            })
            .expect("应绘制深扫选项弹层")
            .rect
    }

    let dir = jiyi_app::private_dir(&std::env::temp_dir(), "jiyi-scope").unwrap();
    let mut session = demo_session(&dir);
    session.src.path = PathBuf::from("/media/sample.img");
    let mut d = Driver::with_size(
        move |app| {
            app.session = Some(session);
            app.has_scan = true;
            app.mode = 2;
        },
        true,
        1120.0,
        720.0,
    );
    d.settle(24);
    d.click(876.0, 32.0);
    d.settle(26);
    assert!(!d.app().pal.dark);
    d.click(1040.0, 111.0);
    d.settle(22);
    assert_eq!(draft(&d).group, 1);
    let card = scope_card(&d);
    let screen = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(1120.0, 720.0));
    assert!(screen.contains_rect(card), "弹层越出窗口 {card:?}");
    let inner = card.shrink(23.0);
    let click = |d: &mut Driver, x, y| d.click(inner.left() + x, inner.top() + y);
    let h = inner.height();
    d.snapshot("scope-small-light");

    // 跨类选择，清空表格格式后仍保留单独勾选的文档。
    click(&mut d, 336.0, 165.0);
    assert!(draft(&d).selected.contains("docx"));
    click(&mut d, 45.0, 130.0);
    assert_eq!(draft(&d).group, 2);
    click(&mut d, 660.0, 80.0);
    d.settle(10);
    let catalog = jiyi_app::formats::catalog();
    let tables: Vec<_> = jiyi_app::formats::GROUPS[2]
        .1
        .split_whitespace()
        .filter(|ext| catalog.contains(ext) || jiyi_app::formats::directory_only(ext))
        .collect();
    assert!(draft(&d).selected.contains("csv") && draft(&d).selected.contains("tsv"));
    assert_eq!(draft(&d).selected.len(), tables.len() + 1);
    assert!(tables.iter().all(|ext| draft(&d).selected.contains(*ext)));
    assert_eq!(scope_card(&d), card);
    d.snapshot("scope-small-light-selected");
    click(&mut d, 745.0, 80.0);
    assert_eq!(draft(&d).selected.len(), 1);
    assert!(draft(&d).selected.contains("docx"));
    click(&mut d, 45.0, 108.0);
    assert_eq!(draft(&d).group, 1);

    click(&mut d, 365.0, 119.0);
    d.type_text(".xyz");
    d.settle(10);
    assert_eq!(draft(&d).query, ".xyz");
    assert_eq!(scope_card(&d), card);
    d.snapshot("scope-small-light-empty");
    for _ in 0..4 {
        d.key(egui::Key::Backspace);
    }
    assert!(draft(&d).query.is_empty());

    // 超长数字既会溢出 u64，也会超过输入框的可视宽度。
    click(&mut d, 245.0, h - 195.0);
    d.type_text(&"9".repeat(72));
    click(&mut d, 610.0, h - 195.0);
    d.type_text("64KiB");
    click(&mut d, 444.0, h - 142.0);
    assert_eq!(draft(&d).align, 1);
    click(&mut d, 750.0, h - 20.0);
    d.settle(14);
    assert!(draft(&d).error.as_deref().unwrap().starts_with("起始偏移"));
    let session = d.app().session.as_ref().unwrap();
    assert!(!session.points.contains_key("deep"));
    assert_eq!(scope_card(&d), card, "错误消息应在弹层内显示");
    d.snapshot("scope-small-light-invalid");

    click(&mut d, 65.0, h - 20.0);
    let reset = draft(&d);
    assert!(reset.selected.is_empty() && reset.error.is_none());
    assert!(reset.start.is_empty() && reset.end.is_empty());
    assert_eq!(reset.align, 0);
    click(&mut d, 239.0, 165.0);
    click(&mut d, 336.0, 165.0);
    click(&mut d, 245.0, h - 195.0);
    d.type_text("4KiB");
    click(&mut d, 610.0, h - 195.0);
    d.type_text("64KiB");
    click(&mut d, 444.0, h - 142.0);
    d.hover(110.0, 260.0);
    d.settle(20);
    d.snapshot("scope-small-light-ready");
    click(&mut d, 750.0, h - 20.0);
    d.settle(18);
    assert!(d.app().modal.is_none());
    let point = &d.app().session.as_ref().unwrap().points["deep"];
    assert_eq!(point.position, 4096);
    assert_eq!(point.scope.start, 4096);
    assert_eq!(point.scope.end, Some(65536));
    assert_eq!(point.scope.align, 512);
    assert_eq!(
        point.scope.types,
        std::collections::BTreeSet::from(["doc".to_owned(), "docx".to_owned()])
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn home_settings_scope_raid_health() {
    let mut d = Driver::new(|app| {
        app.devices = demo_devices();
        app.device_sel = Some(1);
    });
    d.settle(10);
    // 模式卡片选择
    d.click(1100.0, 335.0);
    d.settle(6);
    assert_eq!(d.app().mode, 1, "点击空闲块卡片应选择 mode=1");
    d.click(1100.0, 435.0);
    d.settle(6);
    assert_eq!(d.app().mode, 2, "点击全部区域卡片应选择 mode=2");

    // 挂载一个已有会话（保持首页设置模式），测试深扫选项弹层
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-hs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    {
        let s = demo_session(&tmp);
        let app = d.app_mut();
        app.session = Some(s);
        app.in_results = false;
        app.has_scan = true;
        app.mode = 2;
        app.list.dirty = true;
    }
    d.settle(14);
    d.snapshot("home-with-session-settings");

    // 深扫选项
    d.click(1320.0, 111.0);
    d.settle(20);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Scope(_))
        ),
        "应打开深扫选项"
    );
    d.snapshot("home-scope-open");
    // 精确选择具体格式 .docx 并应用
    d.click(640.0, 265.0);
    d.settle(6);
    d.click(1050.0, 780.0);
    d.settle(14);
    let types = {
        let s = d.app().session.as_ref().unwrap();
        s.points
            .get("deep")
            .map(|p| p.scope.types.clone())
            .unwrap_or_default()
    };
    println!(
        "scope types: {:?}",
        types.iter().take(4).collect::<Vec<_>>()
    );
    assert!(d.app().modal.is_none(), "应用深度选项后应关闭弹层");
    assert_eq!(
        types.iter().cloned().collect::<Vec<_>>(),
        vec!["docx".to_string()],
        "应只应用单独选择的 docx 格式"
    );

    // 查找分区弹层
    d.snapshot("home-before-discover");
    d.click(1108.0, 695.0);
    d.settle(16);
    d.snapshot("home-after-discover-click");
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Discover(_))
        ),
        "应打开查找分区"
    );
    d.snapshot("home-discover-open");
    d.key(egui::Key::Escape);
    d.settle(14);

    // 磁盘健康
    d.click(811.0, 364.0);
    d.settle(16);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Health(_))
        ),
        "应打开磁盘健康"
    );
    d.snapshot("home-health-choice");
    // 选择续作记录 → 文件选择器
    d.click(700.0, 513.0);
    d.settle(14);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Picker(_))
        ),
        "点击“选择续作记录”应打开选择器"
    );
    d.key(egui::Key::Escape);
    d.settle(14);
    assert!(d.app().modal.is_none(), "Esc 应取消选择器");
    // 重新打开，选择检查 SMART → 设备选择
    d.click(811.0, 364.0);
    d.settle(16);
    d.click(700.0, 436.0);
    d.settle(14);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::DevicePick(_))
        ),
        "点击“检查设备 SMART”应打开设备选择"
    );
    d.snapshot("health-device-pick");
    d.key(egui::Key::Escape);
    d.settle(14);

    // RAID 页面
    d.click(1279.0, 695.0);
    d.settle(18);
    assert!(d.app().raid_open, "应进入 RAID 组合页");
    d.snapshot("home-raid");
    // 级别下拉选择 RAID 5
    d.click(410.0, 195.0);
    d.settle(8);
    d.snapshot("home-raid-level-open");
    d.click(410.0, 297.0);
    d.settle(10);
    assert_eq!(d.app().raid.level, 2, "下拉选择 RAID 5");
    // 添加两个成员镜像（内置文件选择器）
    let member2 = tmp.join("member2.img");
    std::fs::copy(tmp.join("sample.img"), &member2).unwrap();
    for (row_y, expect) in [(333.0_f32, 1usize), (363.0, 2)] {
        d.click(1032.0, 253.0);
        d.settle(14);
        assert!(
            matches!(
                d.app().modal.as_ref().map(|m| &m.kind),
                Some(ModalKind::Picker(_))
            ),
            "添加镜像应打开选择器"
        );
        {
            let app = d.app_mut();
            if let Some(m) = app.modal.as_mut() {
                if let ModalKind::Picker(st) = &mut m.kind {
                    st.navigate(tmp.clone());
                }
            }
        }
        d.settle(8);
        d.click(550.0, row_y);
        d.settle(4);
        d.click(1038.0, 664.0);
        d.settle(12);
        assert_eq!(d.app().raid.paths.len(), expect, "选择镜像后应加入成员");
    }
    // 插入缺盘
    d.click(810.0, 253.0);
    d.settle(8);
    assert_eq!(d.app().raid.paths.len(), 3, "插入缺盘应新增一个位置");
    assert_eq!(d.app().raid.missing(), 1, "应有一个缺盘占位");
    d.snapshot("home-raid-members");
    // 第 3 行上移 → 缺盘移到第 2 位
    d.click(941.0, 407.0);
    d.settle(6);
    assert_eq!(
        d.app().raid.paths[1],
        PathBuf::from("-"),
        "上移应交换成员顺序"
    );
    // 移除第 1 行
    d.click(1047.0, 303.0);
    d.settle(6);
    assert_eq!(d.app().raid.paths.len(), 2, "移除应删除成员");
    // 添加设备弹层
    d.click(923.0, 253.0);
    d.settle(12);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::DevicePick(_))
        ),
        "添加设备应打开设备选择"
    );
    d.snapshot("raid-device-pick");
    d.key(egui::Key::Escape);
    d.settle(14);
    // 返回首页
    d.click(340.0, 99.0);
    d.settle(12);
    assert!(!d.app().raid_open, "返回应离开 RAID 页面");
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
fn wps_interactions() {
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-wps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let tmp2 = tmp.clone();
    let mut d = Driver::new(move |app| {
        let s = demo_wps_session(&tmp2);
        let (keys, groups) = jiyi_ui::ops::wps_keys(&s.index.rows);
        app.session = Some(s);
        app.wps_keys = keys;
        app.wps_groups = groups;
        app.in_results = true;
        app.list.dirty = true;
        app.focus_hit(0);
    });
    d.settle(30);
    assert_eq!(d.app().list.ids.len(), 6, "WPS 列表应显示 6 项");

    // “仅多版本”筛选
    d.click(902.0, 238.0);
    d.settle(10);
    assert!(d.app().list.query.multiple, "勾选仅多版本应生效");
    assert_eq!(d.app().list.ids.len(), 4, "仅多版本应保留 4 项");
    d.click(902.0, 238.0);
    d.settle(8);
    assert_eq!(d.app().list.ids.len(), 6, "取消仅多版本恢复 6 项");

    // 每组勾选最新
    d.click(1210.0, 238.0);
    d.settle(8);
    assert_eq!(d.app().list.checked, 4, "4 个同名组应各勾选 1 项");
    assert!(d.app().unsaved, "WPS 勾选需要离开保护");

    // 搜索过滤
    d.click(300.0, 238.0);
    d.settle(4);
    d.type_text("会议");
    d.settle(10);
    assert_eq!(d.app().list.ids.len(), 2, "搜索“会议”应匹配 2 项");
    d.snapshot("wps-search");
    {
        let app = d.app_mut();
        app.list.query.search.clear();
        app.list.checked = 0;
        if let Some(s) = app.session.as_mut() {
            for h in &mut s.index.rows {
                h.selected = 0;
            }
        }
        app.list.dirty = true;
    }
    d.settle(8);
    assert_eq!(d.app().list.ids.len(), 6);

    // 勾选第 2、3 行（同名组两版）进行对比
    d.click(63.0, 420.0);
    d.settle(6);
    d.click(63.0, 472.0);
    d.settle(6);
    assert_eq!(d.app().list.checked, 2, "应勾选两行");
    d.click(1328.0, 238.0);
    wait_until(&mut d, "对比弹层", |a| {
        a.job.is_none()
            && a.modal
                .as_ref()
                .is_some_and(|m| matches!(m.kind, ModalKind::Compare(_)))
    });
    d.settle(10);
    d.snapshot("wps-compare");
    d.click(590.0, 288.0);
    d.settle(5);
    assert!(
        matches!(d.app().modal.as_ref().map(|m| &m.kind), Some(ModalKind::Compare(data)) if data.tabs == [1, 0])
    );
    d.key(egui::Key::Escape);
    d.settle(14);
    assert!(d.app().modal.is_none(), "Esc 应关闭对比弹层");
    d.click(1328.0, 238.0);
    wait_until(
        &mut d,
        "重新打开对比弹层",
        |a| matches!(a.modal.as_ref().map(|m| &m.kind), Some(ModalKind::Compare(data)) if data.tabs == [0, 0]),
    );
    d.settle(10);
    d.key(egui::Key::Escape);
    d.settle(14);

    // 另存勾选版本 → 目录选择器，Esc 取消
    d.click(1273.0, 867.0);
    d.settle(16);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Picker(_))
        ),
        "另存应打开目录选择器"
    );
    d.key(egui::Key::Escape);
    d.settle(16);
    assert!(d.app().modal.is_none(), "Esc 应取消选择器");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn save_session_flow() {
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-save-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("out")).unwrap();
    let tmp2 = tmp.clone();
    let mut d = Driver::new(move |app| {
        let s = demo_session(&tmp2);
        app.session = Some(s);
        app.in_results = true;
        app.has_scan = true;
        app.unsaved = true;
        app.mode = 0;
        app.list.dirty = true;
        app.focus_hit(0);
    });
    d.settle(30);
    // 点击“保存会话”
    d.click(1222.0, 101.0);
    d.settle(18);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Picker(_))
        ),
        "保存会话应打开文件选择器"
    );
    {
        let app = d.app_mut();
        if let Some(m) = app.modal.as_mut() {
            if let ModalKind::Picker(st) = &mut m.kind {
                st.navigate(tmp.join("out"));
                st.filename = "saved.jiyi".into();
            }
        }
    }
    d.settle(10);
    d.snapshot("save-session-picker");
    // 点击主按钮（保存）
    d.click(1047.0, 686.0);
    wait_until(&mut d, "保存会话完成", |a| {
        a.job.is_none()
            && matches!(
                a.modal.as_ref().map(|m| &m.kind),
                Some(ModalKind::Message(_))
            )
    });
    d.settle(16);
    d.snapshot("save-session-done");
    let file = tmp.join("out/saved.jiyi");
    assert!(file.is_file(), "会话文件应写入磁盘: {}", file.display());
    assert!(!d.app().unsaved, "保存后应清除未保存标记");
    assert!(d.app().session.is_some());
    // 关闭“会话已保存”提示
    d.key(egui::Key::Escape);
    d.settle(14);
    assert!(d.app().modal.is_none(), "Esc 应关闭提示弹层");
    let _ = std::fs::remove_dir_all(&tmp);
}

// 带投影的 egui Frame 会将阴影和背景打包为 Shape::Vec。检查实际绘制的背景，
// 这样即使主栏内容撑大了卡片，也能发现它与固定底栏发生重叠。
fn painted_rects(d: &Driver) -> impl Iterator<Item = &egui::epaint::RectShape> {
    d.h.output()
        .shapes
        .iter()
        .flat_map(|item| match &item.shape {
            egui::Shape::Vec(items) => items.as_slice(),
            shape => std::slice::from_ref(shape),
        })
        .filter_map(|shape| match shape {
            egui::Shape::Rect(r) if r.blur_width == 0.0 && r.fill.a() > 0 => Some(r),
            _ => None,
        })
}

#[test]
fn home_theme_switch_changes_artwork_only_for_this_session() {
    let config = init_config().join("jiyi-recovery");
    assert!(!config.join("ui.json").exists());
    let mut driver = Driver::new(|app| {
        app.startup_done = true;
        app.demo = false;
    });
    let platter = |driver: &Driver| {
        let mut textures = painted_rects(driver)
            .filter(|r| r.rect.width() > 500.0 && r.brush.is_some())
            .map(|r| r.fill_texture_id());
        let texture = textures.next().expect("首页应有盘片图");
        assert_eq!(textures.next(), None, "静止时只绘制当前主题的盘片图");
        texture
    };
    driver.settle(30);
    assert!(!driver.app().pal.dark);
    let daylight = platter(&driver);
    driver.click(1220.0, 32.0);
    driver.settle(30);
    assert!(driver.app().pal.dark);
    assert_ne!(daylight, platter(&driver));
    assert!(!config.join("ui.json").exists());
    let restart = |live| {
        App::new_with_ctx(
            egui::Context::default(),
            AppOptions {
                live,
                instance: None,
                request: None,
                demo: false,
            },
        )
    };
    assert!(!restart(false).dark_target);
    assert!(!restart(true).dark_target);
    driver.click(1154.0, 32.0);
    driver.settle(30);
    assert_eq!(daylight, platter(&driver));
    let mut live = Driver::with_size(
        |app| {
            app.live = true;
            app.demo = false;
            app.startup_done = true;
        },
        true,
        1120.0,
        720.0,
    );
    live.settle(10);
    live.click(940.0, 32.0);
    live.settle(25);
    assert!(live.app().pal.dark);
    assert!(!restart(true).dark_target);
    assert!(!config.join("ui.json").exists());
}

fn check_result_layout(d: &Driver, icon_click: Pos2, height: f32, wps: bool) -> (f32, Pos2) {
    let rects: Vec<_> = painted_rects(d).collect();
    let pal = d.app().pal;
    let footer = rects
        .iter()
        .find(|r| r.fill == pal.card && r.rect.width() > 1000.0 && r.rect.height() == 64.0)
        .expect("缺少底部操作栏")
        .rect;
    assert!((footer.top() - (height - 88.0)).abs() < 1.0);
    let cards: Vec<_> = rects
        .iter()
        .filter(|r| r.fill == pal.card && r.rect.top() > 100.0 && r.rect.height() > 200.0)
        .collect();
    assert_eq!(cards.len(), if wps { 2 } else { 3 });
    for card in cards {
        let gap = footer.top() - card.rect.bottom();
        assert!(
            (12.0..=16.0).contains(&gap),
            "主栏 {:?} 与底栏间距 {gap}",
            card.rect
        );
    }

    let row = rects
        .iter()
        .find(|r| r.fill == pal.card_active && r.rect.contains(icon_click))
        .expect("点击图标后首行应绘制焦点框")
        .rect;
    let square = |size| {
        rects
            .iter()
            .find(|r| r.rect.size() == egui::Vec2::splat(size) && row.contains_rect(r.rect))
            .expect("首行缺少勾选框或文件图标")
            .rect
    };
    let check = square(18.0);
    let icon = square(30.0);
    assert!(icon.contains(icon_click));
    assert!((12.0..=14.0).contains(&(check.left() - row.left())));
    assert!((12.0..=18.0).contains(&(icon.left() - check.right())));
    (footer.top(), check.center())
}

#[test]
fn result_panels_selection_and_wps_paging() {
    let dir = jiyi_app::private_dir(&std::env::temp_dir(), "jiyi-result-layout").unwrap();
    for (width, height) in [(1120.0, 720.0), (W, H)] {
        for wps in [false, true] {
            let tmp = dir.clone();
            let mut d = Driver::with_size(
                move |app| {
                    let mut s = if wps {
                        demo_wps_session(&tmp)
                    } else {
                        demo_session(&tmp)
                    };
                    if wps {
                        for id in s.index.rows.len() + 1..=41 {
                            let mut row = s.index.rows[0].clone();
                            row.id = id;
                            row.name = format!("第{id}份备份.txt");
                            row.selected = 0;
                            s.index.rows.push(row);
                        }
                        (app.wps_keys, app.wps_groups) = jiyi_ui::ops::wps_keys(&s.index.rows);
                    }
                    app.session = Some(s);
                    app.in_results = true;
                    app.list.dirty = true;
                },
                true,
                width,
                height,
            );
            d.settle(34);
            let checked = d.app().list.checked;
            let icon_x = if wps { 102.0 } else { 368.0 };
            let icon = painted_rects(&d)
                .map(|r| r.rect)
                .find(|rect| {
                    rect.size() == egui::Vec2::splat(30.0)
                        && (rect.center().x - icon_x).abs() < 1.0
                        && rect.top() > 230.0
                })
                .expect("缺少首行文件图标")
                .center();
            d.click(icon.x, icon.y);
            wait_until(&mut d, "文件预览", |app| {
                !app.busy() && app.preview.has_preview
            });
            assert_eq!(d.app().preview.hit, Some(0));
            assert_eq!(d.app().list.checked, checked, "点击文件图标只打开预览");
            let (footer_top, check) = check_result_layout(&d, icon, height, wps);
            if wps {
                let page_y = footer_top - 49.0;
                d.click(width - 429.0, page_y);
                assert_eq!(d.app().list.page, 1);
                d.click(check.x, check.y);
                assert_eq!(d.app().list.checked, checked + 1);
                d.click(width - 465.0, page_y);
                assert_eq!(d.app().list.page, 0);
                assert_eq!(d.app().session.as_ref().unwrap().index.rows[40].selected, 1);
                if width == W {
                    d.click(width - 429.0, page_y);
                    assert_eq!(d.app().list.page, 1);
                    d.click(902.0, 238.0);
                    assert!(d.app().list.query.multiple);
                    assert_eq!(d.app().list.page, 0);
                }
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn small_window_pages() {
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-small-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let tmp2 = tmp.clone();
    let mut d = Driver::with_size(
        move |app| {
            app.devices = demo_devices();
            app.device_sel = Some(1);
            app.mode = 2;
            let s = demo_session(&tmp2);
            app.session = Some(s);
            app.in_results = false;
            app.has_scan = true;
            app.list.dirty = true;
        },
        true,
        1120.0,
        720.0,
    );
    d.settle(16);
    d.snapshot("small-home");
    d.app_mut().in_results = true;
    d.settle(16);
    d.snapshot("small-results");
    d.app_mut().verify.active = true;
    d.settle(16);
    d.snapshot("small-verify-empty");
    d.app_mut().verify.active = false;
    d.app_mut().raid_open = true;
    d.app_mut().raid.level = 2;
    let p = tmp.join("sample.img");
    d.app_mut().raid.paths = vec![p.clone(), PathBuf::from("-"), p];
    d.settle(16);
    d.snapshot("small-raid");
    d.app_mut().raid_open = false;

    let tmp3 = tmp.clone();
    let mut w = Driver::with_size(
        move |app| {
            let s = demo_wps_session(&tmp3);
            let (keys, groups) = jiyi_ui::ops::wps_keys(&s.index.rows);
            app.session = Some(s);
            app.wps_keys = keys;
            app.wps_groups = groups;
            app.in_results = true;
            app.list.dirty = true;
            app.focus_hit(0);
        },
        true,
        1120.0,
        720.0,
    );
    w.settle(24);
    w.snapshot("small-wps");

    // 小窗口下的主要弹层
    let mut license = Driver::with_size(
        |app| app.open_modal(ModalKind::License),
        true,
        1120.0,
        720.0,
    );
    license.settle(20);
    license.snapshot("small-license");
    d.app_mut().open_modal(ModalKind::Guide);
    d.settle(20);
    d.snapshot("small-guide");
    d.app_mut().modal = None;
    d.settle(4);
    d.app_mut().open_modal(ModalKind::Terms);
    d.settle(20);
    d.snapshot("small-terms");
    d.app_mut().modal = None;
    d.settle(4);
    d.app_mut().open_modal(ModalKind::About);
    d.settle(20);
    d.snapshot("small-about");
    d.app_mut().modal = None;
    d.settle(4);
    {
        let app = d.app_mut();
        let mut mode = jiyi_ui::filepick::PickMode::open_image();
        mode.start = tmp.clone();
        jiyi_ui::filepick::open_picker(app, mode, jiyi_ui::filepick::PickPurpose::OpenImage);
    }
    d.settle(20);
    d.snapshot("small-picker");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn related_versions_modal_flow() {
    let engine = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/jiyi-recover");
    if !engine.exists() {
        eprintln!("跳过：未找到 target/debug/jiyi-recover，先执行 cargo build -p jiyi-cli");
        return;
    }
    std::env::set_var("JIYI_ENGINE", &engine);
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-rel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let tmp2 = tmp.clone();
    let mut d = Driver::new(move |app| {
        let mut s = demo_session(&tmp2);
        assert!(jiyi_ui::ops::related_versions(&s, s.index.rows.len(), &s, None).is_err());
        s.index.rows.push(hit(
            8,
            "BACKUP/工作进度.txt",
            "txt",
            74,
            "B",
            "目录记录连续，时间与大小吻合",
            1024,
            74,
        ));
        app.session = Some(s);
        app.in_results = true;
        app.has_scan = true;
        app.mode = 0;
        app.list.dirty = true;
        app.focus_hit(0);
    });
    d.settle(30);
    d.click(1208.0, RESULT_ACTION_Y);
    d.settle(18);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::RelatedChoice { .. })
        ),
        "点击相关版本应打开来源选择弹层，当前={:?}",
        d.app().modal.as_ref().map(|m| m.kind.name())
    );
    d.snapshot("related-choice");
    d.click(822.0, 493.0);
    wait_until(&mut d, "相关版本列表", |a| {
        a.job.is_none()
            && matches!(
                a.modal.as_ref().map(|m| &m.kind),
                Some(ModalKind::RelatedList(_))
            )
    });
    d.settle(12);
    d.snapshot("related-list");
    // 选择候选版本并排对比
    d.click(700.0, 290.0);
    d.settle(8);
    d.click(920.0, 666.0);
    wait_until(&mut d, "对比相关版本", |a| a.job.is_none());
    d.settle(16);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::RelatedCompare(_))
        ),
        "点击并排对比应打开对比弹层，当前={:?}",
        d.app().modal.as_ref().map(|m| m.kind.name())
    );
    d.snapshot("related-compare");
    d.key(egui::Key::Escape);
    d.settle(14);
    assert!(d.app().modal.is_none(), "Esc 应关闭对比弹层");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn external_backup_single_export_restores_selection() {
    std::env::set_var("JIYI_ENGINE", env!("CARGO_BIN_EXE_jiyi-recovery"));
    jiyi_app::reset_control();
    let tmp = jiyi_app::private_dir(&std::env::temp_dir(), "jiyi-related-save").unwrap();
    let backups = tmp.join("backups");
    let out = tmp.join("out");
    std::fs::create_dir(&backups).unwrap();
    std::fs::create_dir(&out).unwrap();
    std::fs::write(backups.join("first.txt"), b"First version of the text.").unwrap();
    std::fs::write(backups.join("second.txt"), b"A newer revision of the text.").unwrap();
    let mut external = jiyi_app::wps::inventory(&backups).unwrap();
    assert_eq!(external.index.rows.len(), 2);
    let expected = std::fs::read(backups.join(&external.index.rows[1].name)).unwrap();
    external.index.rows[0].selected = 1;
    let main = demo_session(&tmp);
    let mut d = Driver::new(move |app| {
        app.session = Some(main);
        app.related_external = Some(external);
        app.in_results = true;
        app.has_scan = true;
        app.unsaved = true;
        app.list.dirty = true;
    });
    let assert_restored = |app: &App| {
        assert!(app.single_export.is_none() && app.unsaved);
        let main = &app.session.as_ref().unwrap().index.rows;
        assert_eq!(main.len(), 7);
        assert_eq!((main[0].selected, main[6].selected), (1, 1));
        let other = &app.related_external.as_ref().unwrap().index.rows;
        assert_eq!((other[0].selected, other[1].selected), (1, 0));
    };
    jiyi_ui::actions::save_single(d.app_mut(), true, usize::MAX);
    assert_restored(d.app());
    jiyi_ui::actions::save_single(d.app_mut(), true, 1);
    d.settle(16);
    assert_eq!(d.app().view_kind(), ViewKind::Results);
    d.key(egui::Key::Escape);
    d.settle(16);
    assert_restored(d.app());

    // 保存到原备份目录应被拦截，原扫描结果和备份勾选都要保留。
    jiyi_ui::actions::save_single(d.app_mut(), true, 1);
    let Some(ModalKind::Picker(picker)) = d.app_mut().take_modal() else {
        panic!("应打开另存目录选择器");
    };
    jiyi_ui::actions::finish_pick(d.app_mut(), picker.purpose, Some(backups));
    assert!(!d.app().busy());
    assert_restored(d.app());
    d.app_mut().take_modal();

    jiyi_ui::workflows::related_compare(d.app_mut(), 0, 1, true);
    wait_until(&mut d, "对比外部备份", |app| !app.busy());
    d.settle(16);
    d.click_label("另存右侧版本");
    let Some(ModalKind::Picker(picker)) = d.app_mut().modal.as_mut().map(|m| &mut m.kind) else {
        panic!("应打开另存目录选择器");
    };
    // Direct confirmation must honor typed paths even without Enter.
    picker.path_input = out.join("missing").display().to_string();
    assert!(picker.confirm_path().is_none());
    picker.path_input = out.display().to_string();
    d.settle(16);
    d.click_label("选择此文件夹");
    wait_until(&mut d, "另存外部备份", |app| !app.busy());
    assert_restored(d.app());
    let Some(ModalKind::ExportResult(result)) = d.app_mut().take_modal() else {
        panic!("另存后应显示导出结果");
    };
    assert!(result.single);
    assert_eq!(result.summary["written"], 1);
    assert_eq!(result.summary["failed"], 0);
    let root = Path::new(result.summary["directory"].as_str().unwrap());
    let manifest = jiyi_app::read_json(&root.join("manifest.json"), jiyi_app::MIB).unwrap();
    assert_eq!(manifest["results"].as_array().unwrap().len(), 1);
    let saved = root.join(manifest["results"][0]["path"].as_str().unwrap());
    assert_eq!(std::fs::read(saved).unwrap(), expected);
    std::fs::remove_dir_all(tmp).unwrap();
}

#[test]
fn about_links_and_selfcheck() {
    let mut d = Driver::new(|_| {});
    d.settle(10);
    // 打开关于
    d.click(1358.0, 32.0);
    d.settle(18);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::About)
        ),
        "应打开关于"
    );
    for (caption, url) in [
        (
            "GitHub Issues",
            "https://github.com/backkomtom/jiyi-recovery/issues",
        ),
        (
            "发布记录",
            "https://github.com/backkomtom/jiyi-recovery/releases",
        ),
        ("项目主页", "https://github.com/backkomtom/jiyi-recovery"),
        ("backkomtom", "https://github.com/backkomtom"),
    ] {
        d.click_label(caption);
        assert_eq!(
            d.h.output().platform_output.commands,
            [egui::OutputCommand::OpenUrl(egui::OpenUrl::new_tab(url))]
        );
    }
    // 第三方声明
    d.click_label("许可与第三方声明");
    d.settle(16);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::ThirdParty)
        ),
        "应打开第三方声明"
    );
    d.snapshot("about-third-party");
    d.key(egui::Key::Escape);
    d.settle(16);
    assert!(d.app().modal.is_none(), "Esc 应关闭第三方声明");
    // 协议与隐私
    d.click(1358.0, 32.0);
    d.settle(16);
    d.click_label("协议与隐私");
    d.settle(16);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Terms)
        ),
        "应打开协议与隐私"
    );
    d.snapshot("about-terms");
    d.key(egui::Key::Escape);
    d.settle(16);
    assert!(d.app().modal.is_none());
    // 环境详情与自检
    d.click(1358.0, 32.0);
    d.settle(16);
    d.click_label("环境详情与自检");
    wait_until(&mut d, "自检完成", |a| {
        a.job.is_none()
            && a.modal
                .as_ref()
                .is_some_and(|m| matches!(m.kind, ModalKind::SelfCheck(_)))
    });
    d.settle(12);
    d.snapshot("about-selfcheck");
    // 本机软件包版本（Linux 列出软件包；其他平台以提示弹层反馈）
    d.click_label("本机软件包版本");
    wait_until(&mut d, "包版本结果", |a| {
        a.job.is_none()
            && a.modal
                .as_ref()
                .is_some_and(|m| !matches!(m.kind, ModalKind::SelfCheck(_)))
    });
    d.settle(12);
    d.snapshot("about-package-versions");
    d.key(egui::Key::Escape);
    d.settle(16);
    assert!(d.app().modal.is_none(), "Esc 应关闭包版本结果");
    // 关于 → 清除本地设置确认（取消）
    d.click(1358.0, 32.0);
    d.settle(16);
    d.click_label("清除本地设置");
    d.settle(14);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Confirm(_))
        ),
        "清除本地设置应先确认"
    );
    d.key(egui::Key::Escape);
    d.settle(16);
    assert!(d.app().modal.is_none(), "Esc 应取消");
}

#[test]
fn about_beta_opt_in_and_verification_recovery() {
    use jiyi_app::update::{VerificationError, RELEASES};
    use jiyi_ui::app::JobDone;
    let mut d = Driver::new(jiyi_ui::actions::open_about);
    d.settle(18);
    let beta = "手动检查时包含 Beta 测试版（仅本次运行）";
    assert!(!d.app().update_beta);
    d.click_label(beta);
    assert!(d.app().update_beta && !d.app().busy());
    let ctx = d.app().ctx.clone();
    d.app_mut().finish_job(
        JobDone::Update {
            auto: true,
            result: Err(VerificationError::KeyMismatch.into()),
        },
        &ctx,
    );
    assert!(d.app().toasts.last().unwrap().text.contains("覆盖安装"));
    for done in [
        JobDone::Update {
            auto: false,
            result: Err(VerificationError::KeyMismatch.into()),
        },
        JobDone::DownloadUpdate {
            result: Err(VerificationError::Signature.into()),
        },
        JobDone::Install {
            result: Err(VerificationError::Digest.into()),
        },
    ] {
        let ctx = d.app().ctx.clone();
        d.app_mut().finish_job(done, &ctx);
        d.settle(18);
        assert!(d.app().update_available.is_none());
        d.click_label("前往 GitHub 重新下载");
        assert_eq!(
            d.h.output().platform_output.commands,
            [egui::OutputCommand::OpenUrl(egui::OpenUrl::new_tab(
                RELEASES
            ))]
        );
    }
    d.click_label(beta);
    assert!(!d.app().update_beta && d.app().update_msg.is_none());
}

#[test]
fn installed_update_warning_respects_raw_error_preference() {
    use jiyi_app::update::InstallOutcome;
    use jiyi_ui::app::{JobDone, LogLevel, Tone};
    for enabled in [false, true] {
        let mut d = Driver::new(move |app| app.raw_errors = enabled);
        let ctx = d.app().ctx.clone();
        let result = Ok(InstallOutcome::InstalledWithWarning("/private/test".into()));
        d.app_mut().finish_job(JobDone::Install { result }, &ctx);
        let Some(ModalKind::Message(dialog)) = d.app().modal.as_ref().map(|m| &m.kind) else {
            panic!("missing installation warning");
        };
        assert!(matches!(dialog.tone, Tone::Warning));
        assert!(dialog.title.contains("已安装"));
        assert_eq!(dialog.body.contains("/private/test"), enabled);
        let log = d.app().logs.back().unwrap();
        assert!(matches!(log.level, LogLevel::Warn));
        assert_eq!(log.detail, dialog.body);
    }
}

#[test]
fn about_live_mode_leaves_online_actions_and_settings_inactive() {
    let mut d = Driver::new(|app| {
        app.live = true;
        jiyi_ui::actions::open_about(app);
    });
    d.settle(18);
    for caption in [
        "GitHub Issues",
        "发布记录",
        "项目主页",
        "backkomtom",
        "检查更新",
        "手动检查时包含 Beta 测试版（仅本次运行）",
        "启动时自动检查更新",
        "保存设置",
        "清除本地设置",
    ] {
        d.click_label(caption);
        assert!(
            d.h.output().platform_output.commands.is_empty(),
            "{caption}"
        );
        assert!(!d.app().update_auto && !d.app().update_beta && !d.app().busy());
        assert!(matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::About)
        ));
    }
}

#[test]
fn stopped_scan_prompt_runs_fragment_search_on_request() {
    use jiyi_ui::app::{JobDone, SessionOp};
    let engine = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/jiyi-recover");
    if !engine.exists() {
        eprintln!("跳过：请先构建 jiyi-cli");
        return;
    }
    std::env::set_var("JIYI_ENGINE", &engine);
    let tmp = std::env::temp_dir().join(format!("jiyi-fragment-prompt-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let src = Source::open(&sample_image(&tmp), false, Access::Desktop).unwrap();
    let mut session = Session::new(src);
    session.mode = "deep".into();
    session.points.entry("deep".into()).or_default().position = 4096;
    let mut d = Driver::new(move |app| {
        app.finish_job(
            JobDone::Session {
                session,
                op: SessionOp::Scan {
                    mode: "deep".into(),
                    restart: false,
                },
                result: Ok(()),
            },
            &app.ctx.clone(),
        );
    });
    d.settle(14);
    assert!(d.app().job.is_none());
    d.click_label("查找碎片与视频");
    wait_until(&mut d, "确认后运行碎片查找", |app| {
        app.job.is_none()
            && app
                .logs
                .iter()
                .any(|l| l.event == "查找碎片与视频" && l.detail == "完成")
    });
    let point = &d.app().session.as_ref().unwrap().points["deep"];
    assert_eq!(point.position, 4096);
    assert!(!point.complete);
    std::fs::remove_dir_all(tmp).unwrap();
}

#[test]
fn interrupted_scan_keeps_the_workers_lookup_result_without_restarting() {
    use jiyi_ui::app::{JobDone, SessionOp};

    let tmp = std::env::temp_dir().join(format!("jiyi-lookup-return-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let mut d = Driver::new(|_| {});
    let app = d.app_mut();
    let ctx = app.ctx.clone();
    for (checked, notice) in [
        (true, "已停止，已自动补找原名与路径。"),
        (true, "已停止，原名核对未完成。"),
        (false, "已停止，当前结果可预览、保存和恢复。"),
    ] {
        let mut session = demo_session(&tmp);
        session.mode = "deep".into();
        session.notice = notice.into();
        session.index.rows[0].path_state = "unknown".into();
        session
            .points
            .insert("deep".into(), jiyi_app::Point::default());
        session.src.parts.push(jiyi_app::Volume {
            part: 0,
            base: 0,
            len: session.src.size,
            free: false,
        });
        app.lookup_checked = checked;
        app.finish_job(
            JobDone::Session {
                session,
                op: SessionOp::Scan {
                    mode: "deep".into(),
                    restart: false,
                },
                result: Ok(()),
            },
            &ctx,
        );
        assert!(app.job.is_none(), "回填结果不得开启第二轮核对");
        assert_eq!(app.view_kind(), ViewKind::Results);
        assert_eq!(app.session.as_ref().unwrap().notice, notice);
        assert!(
            matches!(app.take_modal(), Some(ModalKind::Confirm(message)) if message.body.contains(notice) && message.confirm == "查找碎片与视频" && message.cancel == "查看结果")
        );
    }
    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn interrupted_results_are_protected_when_opening_an_image_or_exiting() {
    use jiyi_ui::app::{JobDone, SessionOp};
    use jiyi_ui::dialogs::ConfirmAction;
    let tmp = jiyi_app::private_dir(&std::env::temp_dir(), "jiyi-unsaved").unwrap();
    let mut d = Driver::new(|_| {});
    let ctx = d.app().ctx.clone();
    let session = demo_session(&tmp);
    let image = session.src.path.clone();
    d.app_mut().finish_job(
        JobDone::Session {
            session,
            op: SessionOp::Scan {
                mode: "quick".into(),
                restart: false,
            },
            result: Err("EIO".into()),
        },
        &ctx,
    );
    assert!(d.app().unsaved && d.app().in_results);
    d.app_mut().close_modal();
    d.settle(14);
    jiyi_ui::actions::finish_pick(
        d.app_mut(),
        jiyi_ui::filepick::PickPurpose::OpenImage,
        Some(image),
    );
    d.settle(18);
    assert!(
        matches!(d.app().modal.as_ref().map(|m| &m.kind),Some(ModalKind::Confirm(d)) if matches!(d.action,ConfirmAction::OpenImage{..}))
    );
    assert!(!d.app().busy());
    d.key(egui::Key::Escape);
    d.settle(14);
    assert!(d.app().modal.is_none() && d.app().unsaved);
    assert_eq!(d.app().session.as_ref().unwrap().index.rows.len(), 7);

    d.h.input_mut()
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .events
        .push(egui::ViewportEvent::Close);
    d.h.step();
    assert!(d.h.output().viewport_output[&egui::ViewportId::ROOT]
        .commands
        .iter()
        .any(|c| matches!(c, egui::ViewportCommand::CancelClose)));
    assert!(
        matches!(d.app().modal.as_ref().map(|m| &m.kind),Some(ModalKind::Confirm(d)) if matches!(d.action,ConfirmAction::Exit))
    );
    assert!(!d.app().want_quit);
    d.key(egui::Key::Escape);
    d.settle(14);
    assert!(d.app().modal.is_none() && !d.app().want_quit);
    assert!(d.app().session.is_some() && d.app().unsaved);
    let path = tmp.join("partial.jiyi");
    d.app_mut().pending_session = Some(path.clone());
    let session = d.app_mut().session.take().unwrap();
    d.app_mut().finish_job(
        JobDone::Session {
            session,
            op: SessionOp::Load {
                path,
                partial: false,
            },
            result: Err("partial: incomplete".into()),
        },
        &ctx,
    );
    d.settle(14);
    assert!(
        matches!(d.app().modal.as_ref().map(|m| &m.kind),Some(ModalKind::Confirm(d)) if matches!(d.action,ConfirmAction::LoadPartial{..}))
    );
    d.key(egui::Key::Escape);
    d.settle(14);
    assert!(d.app().pending_session.is_none());
    assert!(d.app().session.is_some() && d.app().unsaved);
    std::fs::remove_dir_all(tmp).unwrap();
}

#[test]
fn long_modal_keeps_actions_visible_and_closes_only_the_active_popup() {
    let mut d = Driver::with_size(
        |app| app.error_modal("长提示", &"很长的提示。".repeat(1400)),
        true,
        1120.0,
        720.0,
    );
    d.settle(18);
    let close =
        d.h.output()
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "关闭" => Some(t.pos),
                _ => None,
            })
            .expect("底部关闭按钮应始终可见");
    assert!(close.y > 350.0 && close.y < 700.0);
    d.app()
        .ctx
        .memory_mut(|m| m.open_popup(egui::Id::new("test-dropdown")));
    d.key(egui::Key::Escape);
    d.settle(16);
    assert!(!d.app().ctx.memory(|m| m.any_popup_open()));
    assert!(matches!(
        d.app().modal.as_ref().map(|m| &m.kind),
        Some(ModalKind::Message(_))
    ));
    d.click(close.x + 4.0, close.y + 5.0);
    d.settle(14);
    assert!(d.app().modal.is_none());
}

#[test]
fn completed_review_reports_lookup_stop_and_error_separately() {
    use jiyi_ui::app::{JobDone, SessionOp};

    let tmp = std::env::temp_dir().join(format!("jiyi-review-return-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let mut d = Driver::new(|_| {});
    let app = d.app_mut();
    let ctx = app.ctx.clone();
    app.in_results = true;
    for stopped in [true, false] {
        let error = if stopped {
            jiyi_app::ReviewLookupError(jiyi_app::TaskStopped.into())
        } else {
            jiyi_app::ReviewLookupError("已停止.img 目录读取失败".into())
        };
        let mut session = demo_session(&tmp);
        session.points.insert(
            "deep".into(),
            jiyi_app::Point {
                regions: vec![(0, 4096)],
                reviewed: 1,
                ..Default::default()
            },
        );
        app.finish_job(
            JobDone::Session {
                session,
                op: SessionOp::Review,
                result: Err(error.into()),
            },
            &ctx,
        );
        assert_eq!(app.session.as_ref().unwrap().points["deep"].reviewed, 1);
        assert_eq!(app.logs.back().unwrap().event, "补找原名");
        assert!(app.unsaved && app.list.dirty);
        if stopped {
            assert!(app.modal.is_none());
            assert!(app.toasts.last().unwrap().text.contains("补扫已完成"));
        } else {
            let Some(ModalKind::Message(message)) = app.modal.as_ref().map(|m| &m.kind) else {
                panic!("应单独提示原名核对失败");
            };
            assert!(message.title.contains("补扫已完成"));
            assert!(message.body.contains("读取") && message.body.contains("补找原名"));
        }
    }
    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn task_page_pause_and_stop() {
    let mut d = Driver::new(|app| {
        app.devices = demo_devices();
        app.mem_free = Some(1610612736);
        jiyi_app::set_progress(10 * 1024 * 1024, 2, 194 * 1024 * 1024);
        let (tx, rx) = std::sync::mpsc::channel();
        std::mem::forget(tx);
        app.job = Some(jiyi_ui::app::ActiveJob {
            title: "深度扫描 · 全部区域".into(),
            detail: "/large.img".into(),
            visual: jiyi_ui::app::JobVisual::Scan,
            pause: true,
            cancel: true,
            cancel_label: "停止并查看结果".into(),
            started: std::time::Instant::now() - std::time::Duration::from_secs(7),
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
    d.settle(14);
    d.snapshot("task-running");
    assert!(d.app().job_visible, "任务页应显示");
    assert!(!d.app().job.as_ref().unwrap().stopping);
    // 暂停 / 继续
    d.click(864.0, 631.0);
    d.settle(8);
    assert!(jiyi_app::is_paused(), "点击暂停应暂停任务");
    assert!(
        d.app().job.as_ref().unwrap().paused_at.is_some(),
        "暂停应记录暂停时刻"
    );
    d.snapshot("task-paused");
    d.click(1220.0, 32.0);
    d.settle(25);
    assert!(d.app().pal.dark && jiyi_app::is_paused());
    assert!(d.app().job.as_ref().unwrap().paused_at.is_some());
    // 暂停期间推进 300ms 并推进进度，速率曲线不应继续增长或衰减。
    let hist_len = d.app().speed_hist.len();
    jiyi_app::set_progress(12 * 1024 * 1024, 2, 194 * 1024 * 1024);
    std::thread::sleep(std::time::Duration::from_millis(300));
    d.settle(8);
    assert_eq!(
        d.app().speed_hist.len(),
        hist_len,
        "暂停期间不应追加速率采样"
    );
    d.click(864.0, 631.0);
    d.settle(8);
    assert!(!jiyi_app::is_paused(), "再次点击应继续任务");
    assert!(
        d.app().job.as_ref().unwrap().paused_at.is_none(),
        "继续后应清除暂停时刻"
    );
    // 停止
    d.click(986.0, 631.0);
    d.settle(8);
    assert!(jiyi_app::stopped(), "点击停止应请求停止");
    assert!(d.app().job.as_ref().unwrap().stopping, "任务应显示停止中");
    d.snapshot("task-stopping");
    jiyi_app::reset_control();
    d.h.input_mut()
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .events
        .push(egui::ViewportEvent::Close);
    d.h.step();
    assert!(d.h.output().viewport_output[&egui::ViewportId::ROOT]
        .commands
        .iter()
        .any(|c| matches!(c, egui::ViewportCommand::CancelClose)));
    use jiyi_ui::dialogs::ConfirmAction;
    assert!(
        matches!(d.app().modal.as_ref().map(|m| &m.kind), Some(ModalKind::Confirm(d)) if matches!(d.action,ConfirmAction::Exit))
    );
    jiyi_ui::actions::confirm_action(d.app_mut(), ConfirmAction::Exit);
    assert!(d.app().want_quit && jiyi_app::stopped());
    jiyi_app::reset_control();
}

#[test]
fn verify_empty_state_actions() {
    let mut d = Driver::new(|app| {
        app.verify.active = true;
    });
    d.settle(30);
    d.snapshot("verify-empty");
    // 选择恢复目录（按钮组居中显示）
    d.click(616.0, 576.0);
    d.settle(14);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Picker(_))
        ),
        "选择恢复目录应打开选择器"
    );
    d.key(egui::Key::Escape);
    d.settle(14);
    assert!(d.app().modal.is_none());
    // 选择清单文件
    d.click(795.0, 576.0);
    d.settle(14);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Picker(_))
        ),
        "选择清单文件应打开选择器"
    );
    d.key(egui::Key::Escape);
    d.settle(14);
    assert!(d.app().modal.is_none());
    // 返回磁盘恢复
    d.click(1295.0, 95.0);
    d.settle(12);
    assert!(!d.app().verify.active, "返回按钮应离开校验页");
}

#[test]
fn home_resumable_cta_layout() {
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-resume-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let tmp2 = tmp.clone();
    let mut d = Driver::with_size(
        move |app| {
            let mut s = demo_session(&tmp2);
            s.mode = "deep".into();
            let mut point = jiyi_app::scan::Point::default();
            point.position = 4096;
            s.points.insert("deep".into(), point);
            app.session = Some(s);
            app.in_results = false;
            app.has_scan = true;
            app.mode = 2;
            app.list.dirty = true;
            app.devices = demo_devices();
            app.device_sel = Some(1);
        },
        true,
        1120.0,
        720.0,
    );
    d.settle(22);
    d.snapshot("small-home-resumable");
    // 有断点时应同时显示“从头重扫”与“继续扫描”，且不越出卡片
    d.click(800.0, 666.0);
    d.settle(18);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::Confirm(_))
        ),
        "点击从头重扫应弹出确认，当前={:?}",
        d.app().modal.as_ref().map(|m| m.kind.name())
    );
    d.key(egui::Key::Escape);
    d.settle(16);
    assert!(d.app().modal.is_none());
    let _ = std::fs::remove_dir_all(&tmp);
}

// ---------------------------------------------------------------------------
// 场景预设、实时结果、容器/加密卷
// ---------------------------------------------------------------------------

fn lvm_fixture() -> Vec<u8> {
    const PV_LEN: u64 = 1 << 20;
    const META_POS: u64 = 4096;
    const META_LEN: u64 = 4096;
    const DATA: u64 = 8192;
    const PV_ID: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let meta = "main { id = \"vg-id\" seqno = 4 extent_size = 8 physical_volumes { pv0 { id = \"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\" pe_start = 16 pe_count = 250 } } logical_volumes { lvlin { segment_count = 1 segment1 { start_extent = 0 extent_count = 100 type = \"striped\" stripe_count = 1 stripes = [ \"pv0\", 0 ] } } } }";
    let crc = |data: &[u8]| {
        let mut c = 0xf597a6cfu32;
        for &v in data {
            c ^= v as u32;
            for _ in 0..8 {
                c = (c >> 1) ^ if c & 1 == 1 { 0xedb88320 } else { 0 };
            }
        }
        c
    };
    let mut img = vec![0u8; PV_LEN as usize];
    let mut label = [0u8; 512];
    label[..8].copy_from_slice(b"LABELONE");
    label[24..32].copy_from_slice(b"LVM2 001");
    label[32..64].copy_from_slice(PV_ID.as_bytes());
    label[64..72].copy_from_slice(&PV_LEN.to_le_bytes());
    label[88..96].copy_from_slice(&META_POS.to_le_bytes());
    label[96..104].copy_from_slice(&META_LEN.to_le_bytes());
    label[20..24].copy_from_slice(&32u32.to_le_bytes());
    let sum = crc(&label[20..512]);
    label[16..20].copy_from_slice(&sum.to_le_bytes());
    img[..512].copy_from_slice(&label);
    let text = meta.as_bytes();
    let mut h = vec![0u8; 512];
    h[4..20].copy_from_slice(b" LVM2 x[5A%r0N*>");
    h[20..24].copy_from_slice(&1u32.to_le_bytes());
    h[32..40].copy_from_slice(&META_LEN.to_le_bytes());
    h[40..48].copy_from_slice(&512u64.to_le_bytes());
    h[48..56].copy_from_slice(&(text.len() as u64).to_le_bytes());
    h[56..60].copy_from_slice(&crc(text).to_le_bytes());
    let hsum = crc(&h[4..]);
    h[..4].copy_from_slice(&hsum.to_le_bytes());
    img[META_POS as usize..META_POS as usize + 512].copy_from_slice(&h);
    img[META_POS as usize + 512..META_POS as usize + 512 + text.len()].copy_from_slice(text);
    let at = (DATA + 100) as usize;
    img[at..at + 50].copy_from_slice(&[0x5a; 50]);
    img
}

fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32, n: usize) -> Vec<u8> {
    let mut out = vec![0u8; n];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password, salt, iterations, &mut out);
    out
}
fn xts_encrypt(key: &[u8], data: &mut [u8]) {
    use aes::{cipher::KeyInit, Aes128};
    let x = xts_mode::Xts128::new(
        Aes128::new_from_slice(&key[..16]).unwrap(),
        Aes128::new_from_slice(&key[16..32]).unwrap(),
    );
    for (i, chunk) in data.chunks_exact_mut(512).enumerate() {
        x.encrypt_sector(chunk, (i as u128).to_le_bytes());
    }
}
fn luks_fixture(password: &[u8], key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut img = vec![0u8; 8192 + data.len().div_ceil(4096) * 4096];
    let mut h = vec![0u8; 4096];
    h[..6].copy_from_slice(b"LUKS\xba\xbe");
    h[6..8].copy_from_slice(&1u16.to_be_bytes());
    let put = |dst: &mut [u8], src: &[u8]| {
        dst.fill(0);
        dst[..src.len()].copy_from_slice(src);
    };
    put(&mut h[8..40], b"aes");
    put(&mut h[40..72], b"xts-plain64");
    put(&mut h[72..104], b"sha256");
    h[104..108].copy_from_slice(&8u32.to_be_bytes());
    h[108..112].copy_from_slice(&(key.len() as u32).to_be_bytes());
    let salt = [0x11u8; 32];
    let rounds = 5u32;
    let expected = pbkdf2_sha256(key, &salt, rounds, 20);
    h[112..132].copy_from_slice(&expected);
    h[132..164].copy_from_slice(&salt);
    h[164..168].copy_from_slice(&rounds.to_be_bytes());
    put(&mut h[168..208], b"00112233-4455-6677-8899-aabbccddeeff");
    let s = &mut h[208..256];
    s[0..4].copy_from_slice(&0x00ac71f3u32.to_be_bytes());
    s[4..8].copy_from_slice(&(rounds + 1).to_be_bytes());
    s[8..40].copy_from_slice(&[0x22u8; 32]);
    s[40..44].copy_from_slice(&2u32.to_be_bytes());
    s[44..48].copy_from_slice(&1u32.to_be_bytes());
    img[..4096].copy_from_slice(&h);
    let derived = pbkdf2_sha256(password, &[0x22u8; 32], rounds + 1, key.len());
    let mut area = vec![0u8; 512];
    area[..key.len()].copy_from_slice(key);
    xts_encrypt(&derived, &mut area);
    img[1024..1536].copy_from_slice(&area);
    let mut payload = vec![0u8; img.len() - 4096];
    payload[300..300 + data.len()].copy_from_slice(data);
    xts_encrypt(key, &mut payload);
    img[4096..].copy_from_slice(&payload);
    img
}

#[test]
fn scenario_select_applies_preset_and_md_raid_state() {
    let mut d = Driver::new(|app| {
        app.devices = demo_devices();
        app.device_sel = Some(1);
    });
    d.settle(10);
    // 打开首页的场景下拉
    d.click(1190.0, 162.0);
    d.settle(10);
    d.snapshot("home-scenario-open");
    // 选择“格式化分区”（第 5 项，索引 4；索引 0 为自定义）
    d.click(1190.0, 162.0 + 54.0 + 4.0 * 32.0 + 16.0);
    d.settle(10);
    assert_eq!(d.app().scenario, Some(4), "应选中格式化分区场景");
    assert_eq!(d.app().mode, 2, "格式化场景应切换为全部区域深扫");
    // 手动点击模式卡后清除场景
    d.click(1100.0, 335.0);
    d.settle(6);
    assert!(d.app().scenario.is_none(), "手动修改模式后应回到自定义");
    // MD RAID 级别
    let mut raid = jiyi_ui::app::RaidState::new();
    raid.level = 5;
    raid.paths = vec![PathBuf::from("member.img")];
    assert!(raid.valid(), "单个 MD 成员即可组装");
    let opts = raid.options().unwrap();
    assert_eq!(opts.raid, "md");
}

#[test]
fn live_results_modal_pages_and_previews() {
    let engine = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/jiyi-recover");
    if !engine.exists() {
        eprintln!("跳过：未找到 target/debug/jiyi-recover");
        return;
    }
    std::env::set_var("JIYI_ENGINE", &engine);
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let path = sample_image(&tmp);
    let mut session = Session::new(Source::open(&path, false, Access::Desktop).unwrap());
    // 预置一整页现存文件，确保过滤发生在分页之前，预览仍使用原始候选编号。
    for id in 1..=10 {
        let mut h = hit(id, "current-only.txt", "txt", 32, "A", "目录记录", 1024, 32);
        h.current = 1;
        // 保证单页会先达到字节预算，下一页必须按实际显示条数推进。
        h.ranges = vec![(0, 1); 9800];
        session.index.rows.push(h);
    }
    session
        .configure(
            "deep",
            jiyi_app::formats::Scope {
                start: 1024,
                end: Some(16384),
                ..Default::default()
            },
        )
        .unwrap();
    let live = jiyi_app::live::LiveScan::start(session, "deep".into(), false).unwrap();
    let handle = live.handle();
    let mut d = Driver::new(move |app| {
        app.devices = demo_devices();
        jiyi_ui::actions::open_live_results(app, handle);
    });
    d.settle(8);
    assert!(matches!(
        d.app().modal.as_ref().map(|m| &m.kind),
        Some(ModalKind::LiveResults(_))
    ));
    // 等待扫描线程写出候选（线程完成后仍会等待请求，直到 finish）。
    let mut tries = 0;
    loop {
        std::thread::sleep(std::time::Duration::from_millis(80));
        d.settle(4);
        let ready = match d.app().modal.as_ref().map(|m| &m.kind) {
            Some(ModalKind::LiveResults(st)) => !st.rows.is_empty(),
            _ => false,
        };
        if ready || tries > 60 {
            break;
        }
        tries += 1;
    }
    d.snapshot("live-results");
    let now = d.app().time;
    let id = match d.app_mut().modal.as_mut().map(|m| &mut m.kind) {
        Some(ModalKind::LiveResults(st)) => {
            st.refresh(now);
            assert!(!st.rows.is_empty(), "实时页应返回候选");
            assert_eq!(st.total, 16384 - 1024);
            assert!(st.position <= st.total);
            assert!(st.rows.iter().all(|h| h.current == 0));
            assert_eq!(st.matched + 10, st.count);
            let id = st.rows[0].id;
            assert!(id > 10);
            st.select(id);
            id
        }
        _ => panic!("实时结果弹层已关闭"),
    };
    wait_until(
        &mut d,
        "异步预览",
        |app| matches!(app.modal.as_ref().map(|m| &m.kind), Some(ModalKind::LiveResults(st)) if !st.pending()),
    );
    match d.app().modal.as_ref().map(|m| &m.kind) {
        Some(ModalKind::LiveResults(st)) => {
            assert_eq!(st.selected, Some(id));
            assert!(
                st.preview_text.contains("VCARD"),
                "实时预览: {}",
                st.preview_text
            );
        }
        _ => panic!("实时结果弹层已关闭"),
    }
    d.snapshot("live-results-preview");
    // 先发出一个查询，再在旧结果返回前改变条件。只应用最后一次请求。
    fn query<'a>(
        d: &'a mut Driver,
        key: &str,
        start: usize,
        include_present: bool,
    ) -> &'a jiyi_ui::dialogs_extra::LiveResultsState {
        let now = d.app().time;
        let Some(ModalKind::LiveResults(st)) = d.app_mut().modal.as_mut().map(|m| &mut m.kind)
        else {
            panic!("实时弹窗已关闭");
        };
        st.query = "正在输入".into();
        st.refresh(now);
        st.query = key.into();
        st.start = start;
        st.include_present = include_present;
        st.refresh(now);
        wait_until(
            d,
            "实时搜索",
            |app| matches!(app.modal.as_ref().map(|m| &m.kind), Some(ModalKind::LiveResults(st)) if !st.pending()),
        );
        let Some(ModalKind::LiveResults(st)) = d.app().modal.as_ref().map(|m| &m.kind) else {
            panic!("实时弹窗已关闭");
        };
        st
    }
    let st = query(&mut d, "no-such-live-file", 0, false);
    assert_eq!(st.matched, 0);
    assert!(st.rows.is_empty() && st.selected.is_none());
    assert!(query(&mut d, "vcf", 0, false).matched >= 1);
    assert_eq!(query(&mut d, "current-only", 0, false).matched, 0);
    let st = query(&mut d, "current-only", 0, true);
    assert_eq!(st.matched, 10);
    assert_eq!(st.rows[0].id, 1);
    let next = st.next_start;
    assert!(next > 0 && next < 10);
    assert_eq!(next, st.rows.len());
    for (label, expected) in [("下一页", next), ("上一页", 0)] {
        d.settle(3);
        let pos =
            d.h.output()
                .shapes
                .iter()
                .find_map(|item| match &item.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .expect("翻页按钮应可见");
        d.click(pos.x, pos.y);
        wait_until(
            &mut d,
            "实时结果翻页",
            |app| matches!(app.modal.as_ref().map(|m| &m.kind),Some(ModalKind::LiveResults(st)) if !st.pending() && st.start==expected),
        );
        let Some(ModalKind::LiveResults(st)) = d.app().modal.as_ref().map(|m| &m.kind) else {
            panic!("实时弹窗已关闭");
        };
        assert_eq!(st.rows[0].id, expected + 1);
    }
    let st = query(&mut d, "", 10, true);
    assert_eq!(st.rows[0].id, id);
    let st = query(&mut d, "", 10, false);
    assert_eq!(st.start, 0, "隐藏现存后应退回有效页");
    assert_eq!(st.rows[0].id, id);
    assert_eq!(live.page(0, 1).unwrap()[0].current, 1);
    assert_eq!(live.search("current-only", 2, 3).unwrap().1, 10);
    let _ = live.finish().unwrap();
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn container_modal_lists_lvm_and_unlocks_luks_in_place() {
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-cont-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // LVM 容器：自动打开容器弹层并显示逻辑卷。
    let lvm_path = tmp.join("lvm.img");
    std::fs::write(&lvm_path, lvm_fixture()).unwrap();
    let session = Session::new(Source::open(&lvm_path, false, Access::Desktop).unwrap());
    let lvm_session = session;
    let mut d = Driver::new(move |app| {
        app.containers = lvm_session.src.containers();
        app.session = Some(lvm_session);
        jiyi_ui::actions::open_container_modal(app);
    });
    wait_until(&mut d, "读取容器", |a| !a.busy());
    d.settle(12);
    match d.app().modal.as_ref().map(|m| &m.kind) {
        Some(ModalKind::Container(st)) => {
            assert_eq!(st.entries.len(), 1);
            match &st.entries[0].detail {
                Ok(jiyi_ui::dialogs_extra::ContainerDetail::Lvm(list)) => {
                    assert_eq!(list.len(), 1);
                    assert_eq!(list[0].name, "main/lvlin");
                    assert!(list[0].unsupported.is_none());
                }
                _ => panic!("应识别为 LVM 容器"),
            }
        }
        _ => panic!("应打开容器弹层"),
    }
    d.snapshot("container-lvm");
    // 打开逻辑卷映射来源
    jiyi_ui::actions::open_logical_volume(d.app_mut(), 0, 1 << 20, "main/lvlin".into());
    let mut tries = 0;
    while d.app().job.is_some() && tries < 100 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        d.settle(2);
        tries += 1;
    }
    assert!(d.app().session.is_some());
    assert!(
        d.app()
            .session
            .as_ref()
            .unwrap()
            .src
            .description()
            .contains("LVM"),
        "应打开 LVM 逻辑卷来源: {}",
        d.app().session.as_ref().unwrap().src.description()
    );

    // LUKS：错误口令保留原来源并重开弹层，正确口令解锁后可扫描。
    let key = [0x5au8; 32];
    let data = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:LuksUi\r\nEND:VCARD\r\n";
    let luks_path = tmp.join("luks.img");
    std::fs::write(&luks_path, luks_fixture(b"pw-ui", &key, data)).unwrap();
    let luks_session = Session::new(Source::open(&luks_path, false, Access::Desktop).unwrap());
    let mut l = Driver::new(move |app| {
        app.containers = luks_session.src.containers();
        app.session = Some(luks_session);
        jiyi_ui::actions::open_container_modal(app);
    });
    wait_until(&mut l, "读取容器", |a| !a.busy());
    l.settle(10);
    match l.app().modal.as_ref().map(|m| &m.kind) {
        Some(ModalKind::Container(st)) => match st.entries.first().map(|e| &e.detail) {
            Some(Ok(jiyi_ui::dialogs_extra::ContainerDetail::Luks(info))) => {
                assert_eq!(info.version, 1);
                assert_eq!(info.slots, vec![0]);
            }
            _ => panic!("应识别为 LUKS 容器"),
        },
        _ => panic!("应打开容器弹层"),
    }
    l.snapshot("container-luks");
    if let Some(ModalKind::Container(dialog)) = l.app_mut().modal.as_mut().map(|m| &mut m.kind) {
        dialog.password.push_str("test-only-password");
    }
    l.key(egui::Key::Escape);
    l.settle(18);
    assert!(l.app().modal.is_none());
    jiyi_ui::actions::open_container_modal(l.app_mut());
    wait_until(&mut l, "重新打开容器", |app| !app.busy());
    assert!(
        matches!(l.app().modal.as_ref().map(|m|&m.kind),Some(ModalKind::Container(dialog)) if dialog.password.is_empty())
    );
    jiyi_ui::actions::unlock_luks_volume(l.app_mut(), 0, 8192 + 4096, 0, "bad".into());
    let mut tries = 0;
    while l.app().job.is_some() && tries < 100 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        l.settle(2);
        tries += 1;
    }
    assert!(l.app().session.is_some(), "错误口令后应保留原来源");
    assert!(matches!(
        l.app().modal.as_ref().map(|m| &m.kind),
        Some(ModalKind::Container(dialog)) if dialog.password.is_empty() && dialog.error.is_some()
    ));
    l.settle(8);
    l.snapshot("container-luks-error");
    l.key(egui::Key::Escape);
    l.settle(10);
    jiyi_ui::actions::unlock_luks_volume(l.app_mut(), 0, 8192 + 4096, 0, "pw-ui".into());
    let mut tries = 0;
    while l.app().job.is_some() && tries < 100 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        l.settle(2);
        tries += 1;
    }
    let session = l.app().session.as_ref().expect("解锁后应保留会话");
    assert_eq!(session.src.description(), "LUKS");
    assert!(session.src.containers().is_empty());
    let _ = std::fs::remove_dir_all(&tmp);
}

fn bitlocker_inspect_fixture() -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    (c >> 1) ^ 0xedb8_8320
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    let mut img = vec![0u8; 32768];
    let mut boot = [0u8; 512];
    boot[3..11].copy_from_slice(b"-FVE-FS-");
    boot[11..13].copy_from_slice(&512u16.to_le_bytes());
    for off in [176, 184, 192] {
        boot[off..off + 8].copy_from_slice(&8192u64.to_le_bytes());
    }
    img[..512].copy_from_slice(&boot);
    let mut block = vec![0u8; 1024 + 8];
    block[..8].copy_from_slice(b"-FVE-FS-");
    block[8..10].copy_from_slice(&64u16.to_le_bytes());
    block[10..12].copy_from_slice(&2u16.to_le_bytes());
    block[12..14].copy_from_slice(&4u16.to_le_bytes());
    block[14..16].copy_from_slice(&4u16.to_le_bytes());
    block[16..24].copy_from_slice(&32768u64.to_le_bytes());
    block[28..32].copy_from_slice(&1u32.to_le_bytes());
    block[32..56].copy_from_slice(&boot[176..200]);
    block[56..64].copy_from_slice(&4096u64.to_le_bytes());
    let mut dataset = vec![0u8; 36];
    dataset[..2].copy_from_slice(&36u16.to_le_bytes());
    dataset[2..4].copy_from_slice(&2u16.to_le_bytes());
    dataset[4..6].copy_from_slice(&8u16.to_le_bytes());
    dataset[34..36].copy_from_slice(&0x2000u16.to_le_bytes());
    block[64..68].copy_from_slice(&(48 + dataset.len() as u32).to_le_bytes());
    block[72..76].copy_from_slice(&48u32.to_le_bytes());
    block[96..100].copy_from_slice(&1u32.to_le_bytes());
    block[100..102].copy_from_slice(&0x8004u16.to_le_bytes());
    block[112..112 + dataset.len()].copy_from_slice(&dataset);
    let c = crc32(&block[..1024]);
    block[1028..1032].copy_from_slice(&c.to_le_bytes());
    img[8192..8192 + block.len()].copy_from_slice(&block);
    img
}

#[test]
fn container_modal_renders_bitlocker_protectors() {
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-bl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let path = tmp.join("bl.img");
    std::fs::write(&path, bitlocker_inspect_fixture()).unwrap();
    let session = Session::new(Source::open(&path, false, Access::Desktop).unwrap());
    let mut d = Driver::new(move |app| {
        app.containers = session.src.containers();
        app.session = Some(session);
        jiyi_ui::actions::open_container_modal(app);
    });
    wait_until(&mut d, "读取容器", |a| !a.busy());
    d.settle(10);
    match d.app().modal.as_ref().map(|m| &m.kind) {
        Some(ModalKind::Container(st)) => match st.entries.first().map(|e| &e.detail) {
            Some(Ok(jiyi_ui::dialogs_extra::ContainerDetail::BitLocker(info))) => {
                assert_eq!(info.sector_size, 512);
                assert_eq!(info.size, 32768);
                assert_eq!(info.method, 0x8004);
                assert_eq!(info.protectors, vec![(0, "password")]);
            }
            _ => panic!("应识别为 BitLocker 容器"),
        },
        _ => panic!("应打开容器弹层"),
    }
    d.snapshot("container-bitlocker");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn results_original_directory_tree_groups_all_full_paths() {
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-tree-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let tmp2 = tmp.clone();
    let mut d = Driver::new(move |app| {
        let s = demo_session(&tmp2);
        app.session = Some(s);
        app.in_results = true;
        app.has_scan = true;
        app.tree.directory();
        app.list.dirty = true;
    });
    d.settle(24);
    let (project_count, idx, duplicate) = {
        let nodes = &d.app().tree.nodes;
        let project = nodes
            .iter()
            .find(|n| n.title == "PROJECT")
            .expect("应出现 PROJECT 目录");
        (
            project.totals.count,
            nodes.iter().position(|n| n.title == "PROJECT").unwrap(),
            nodes.iter().any(|n| n.title.starts_with("PROJECT/")),
        )
    };
    assert_eq!(project_count, 7, "原目录应包含完整路径的全部 7 项");
    // 当前目录节点不再作为重复的列表行出现，改为面包屑展示。
    assert!(!duplicate, "不应重复列出当前路径行");
    d.snapshot("res-tree-root");
    // 进入 PROJECT 目录
    d.app_mut().tree.choose(idx);
    d.app_mut().list.dirty = true;
    d.settle(16);
    assert_eq!(d.app().tree.folder_path, "PROJECT/");
    assert!(d.app().tree.can_parent);
    assert_eq!(
        d.app().list.ids.len(),
        7,
        "进入目录后仍筛选出目录内全部候选"
    );
    d.snapshot("res-tree-project");
    // 深路径面包屑：可点击根路径直接返回根目录
    {
        let s = d.app_mut().session.as_mut().unwrap();
        s.index.rows.push(hit(
            8,
            "PROJECT/SUB/DEEP/深层.txt",
            "txt",
            32,
            "B",
            "目录记录连续，时间与大小吻合",
            6144,
            32,
        ));
        d.app_mut().tree.go_to("PROJECT/SUB/");
        d.app_mut().list.dirty = true;
    }
    d.settle(16);
    assert_eq!(d.app().tree.folder_path, "PROJECT/SUB/");
    d.snapshot("res-tree-deep");
    d.click(96.0, 270.0);
    d.settle(14);
    assert_eq!(
        d.app().tree.folder_path,
        "",
        "点击面包屑根节点应直接回到根目录"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn raw_error_logging_is_opt_in_with_warning() {
    let mut d = Driver::new(|app| {
        app.logs.push_back(jiyi_ui::app::LogEntry {
            time: "2026-12-24 12:00:00".into(),
            level: jiyi_ui::app::LogLevel::Info,
            event: "桌面启动".into(),
            detail: "安装模式".into(),
        });
    });
    d.settle(8);
    // 默认关闭：错误日志只保留脱敏摘要，不包含原始异常路径。
    d.app_mut()
        .error_with_event("扫描", "raw /home/user/secret/disk.img error");
    let last = d.app().logs.back().unwrap().detail.clone();
    assert!(!last.contains("secret"), "默认日志不应包含原始异常: {last}");
    for error in [
        "open /home/alice/secret/disk.img: Permission denied",
        "read /mnt/case/客户合同.docx failed (EIO)",
    ] {
        d.app_mut().error_with_event("扫描", error);
        let Some(ModalKind::Message(message)) = d.app().modal.as_ref().map(|m| &m.kind) else {
            panic!("缺少错误提示");
        };
        for detail in [&message.body, &d.app().logs.back().unwrap().detail] {
            assert!(
                !detail.contains('/')
                    && !detail.contains("客户合同")
                    && !detail.contains("disk.img")
            );
        }
    }
    d.app_mut().close_modal();
    // 开启需要显式确认；确认后才会记录原始异常文本。
    jiyi_ui::actions::confirm_action(
        d.app_mut(),
        jiyi_ui::dialogs::ConfirmAction::EnableRawErrors,
    );
    assert!(d.app().raw_errors);
    d.app_mut()
        .error_with_event("扫描", "read /mnt/case/客户合同.docx failed (EIO)");
    let Some(ModalKind::Message(message)) = d.app().modal.as_ref().map(|m| &m.kind) else {
        panic!("缺少错误提示");
    };
    assert!(message.body.contains("原始异常") && message.body.contains("/mnt/case/客户合同.docx"));
    d.app_mut().close_modal();
    d.app_mut()
        .log_error("扫描", "未完成", "raw /home/user/secret/disk.img error");
    let last = d.app().logs.back().unwrap().detail.clone();
    assert!(last.contains("原始异常"), "开启后应追加原始异常: {last}");
    assert!(last.contains("secret"), "开启后应包含原始异常内容: {last}");
    // 打开日志抽屉查看开关与提示
    d.app_mut().log_open = true;
    d.settle(16);
    d.snapshot("logs-raw-errors-on");
    // 再次点击开关应直接关闭，不再记录原始异常。
    d.app_mut().raw_errors = false;
    d.app_mut()
        .log_error("扫描", "未完成", "raw /home/user/secret/disk.img error");
    let last = d.app().logs.back().unwrap().detail.clone();
    assert!(!last.contains("secret"), "关闭后不应记录原始异常: {last}");
}

#[test]
fn disk_tab_from_verify_returns_home_after_wps() {
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-nav-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let tmp2 = tmp.clone();
    let mut d = Driver::new(move |app| {
        let mut s = demo_session(&tmp2);
        s.mode = "wps".into();
        app.session = Some(s);
        app.in_results = true;
        app.has_scan = true;
        app.unsaved = false;
    });
    d.settle(16);
    assert_eq!(d.app().view_kind(), ViewKind::Wps, "初始应处于 WPS 视图");
    // 点击顶部“校验恢复结果”
    d.click(530.0, 28.0);
    d.settle(16);
    assert_eq!(d.app().view_kind(), ViewKind::Verify, "应进入校验视图");
    // 再点击顶部“磁盘恢复”
    d.click(275.0, 28.0);
    d.settle(16);
    assert_eq!(
        d.app().view_kind(),
        ViewKind::Home,
        "从校验页点击磁盘恢复应回到首页，而不是跳回 WPS"
    );
    assert!(d.app().session.is_none(), "离开 WPS 应释放旧会话");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn non_document_related_choice_omits_wps_actions() {
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-nondoc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let tmp2 = tmp.clone();
    let mut d = Driver::new(move |app| {
        let mut s = demo_session(&tmp2);
        s.index.rows.push(hit(
            8,
            "photo.png",
            "png",
            64,
            "B",
            "PNG 签名吻合",
            32768,
            64,
        ));
        app.session = Some(s);
        app.in_results = true;
        app.has_scan = true;
        app.mode = 0;
        app.list.dirty = true;
        app.focus_hit(7);
    });
    d.settle(20);
    d.click(1208.0, RESULT_ACTION_Y);
    d.settle(16);
    assert!(
        matches!(
            d.app().modal.as_ref().map(|m| &m.kind),
            Some(ModalKind::RelatedChoice { .. })
        ),
        "点击相关版本应打开来源选择弹层，当前={:?}",
        d.app().modal.as_ref().map(|m| m.kind.name())
    );
    d.snapshot("related-choice-nondoc");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn results_other_types_and_path_scopes_survive_tree_switches() {
    use jiyi_ui::actions::{list_action, tree_choose, tree_toggle};
    use jiyi_ui::app::{Branch, SCOPE_PRESENT};
    use jiyi_ui::pages::ListAct;

    fn node(d: &Driver, title: &str) -> usize {
        d.app()
            .tree
            .nodes
            .iter()
            .position(|n| n.title == title)
            .unwrap_or_else(|| panic!("缺少结果树节点 {title}"))
    }

    let dir = jiyi_app::private_dir(&std::env::temp_dir(), "jiyi-tree-groups").unwrap();
    let source = dir.clone();
    let mut d = Driver::new(move |app| {
        let mut session = demo_session(&source);
        for (name, ext, state, current) in [
            ("data.bin", "bin", "partial", 0),
            ("inode_9", "", "unknown", 0),
            ("current.bin", "bin", "partial", 1),
        ] {
            let id = session.index.rows.len() + 1;
            let offset = 9000 + id as u64 * 32;
            let mut h = hit(id, name, ext, 32, "C", "目录记录", offset, 32);
            h.path_state = state.into();
            h.current = current;
            session.index.rows.push(h);
        }
        app.session = Some(session);
        app.in_results = true;
        app.has_scan = true;
        app.reset_session_view();
    });
    d.settle(3);
    let web = node(&d, "网页与代码");
    tree_choose(d.app_mut(), web);
    d.settle(2);
    assert_eq!(d.app().list.ids, vec![4], "仅 JSON 属于网页与代码");
    let other = node(&d, "其他类型");
    tree_choose(d.app_mut(), other);
    d.settle(2);
    assert_eq!(d.app().list.ids, vec![7, 8]);
    let other = node(&d, "其他类型");
    tree_toggle(d.app_mut(), other);
    d.settle(2);
    assert_eq!(d.app().tree.nodes[other].totals.checked, 2);
    assert_eq!(d.app().list.checked_present, 0);
    for (title, row) in [("BIN", 7), ("无扩展名", 8)] {
        let child = node(&d, title);
        tree_choose(d.app_mut(), child);
        d.settle(2);
        assert_eq!(d.app().list.ids, vec![row]);
    }

    d.app_mut().reset_filters();
    for (scope, branch, row) in [
        (4, Branch::Partial, 7),
        (5, Branch::Unknown, 8),
        (SCOPE_PRESENT, Branch::Present, 9),
    ] {
        d.app_mut().set_result_scope(scope);
        d.settle(2);
        assert_eq!(d.app().list.ids, vec![row]);
        list_action(d.app_mut(), ListAct::TreeMode(1));
        d.settle(2);
        assert_eq!(d.app().tree.active, branch);
        assert_eq!(d.app().list.ids, vec![row]);
        list_action(d.app_mut(), ListAct::TreeMode(0));
        d.settle(2);
        assert_eq!(d.app().result_scope(), scope);
        assert_eq!(d.app().list.ids, vec![row]);
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn results_filter_present_before_group_selection_and_keep_saved_choices() {
    use jiyi_ui::actions::{list_action, tree_choose, tree_toggle};
    use jiyi_ui::app::{Branch, SCOPE_ALL, SCOPE_PRESENT, SCOPE_RECOVERY};
    use jiyi_ui::pages::ListAct;

    let tmp = std::env::temp_dir().join(format!("jiyi-interact-present-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let src = tmp.clone();
    let mut d = Driver::new(move |app| {
        let mut s = demo_session(&src);
        let mut signature = hit(8, "file_8.txt", "txt", 32, "C", "仅文件特征", 9000, 32);
        signature.mode = "deep".into();
        signature.path_state = "unknown".into();
        s.index.rows.push(signature);
        for state in ["full", "partial", "unknown"] {
            let id = s.index.rows.len() + 1;
            let name = if state == "full" {
                format!("{}backup.txt", jiyi_app::WPS)
            } else {
                format!("current_{id}.txt")
            };
            let mut h = hit(
                id,
                &name,
                "txt",
                32,
                "A",
                "目录记录",
                9100 + 32 * id as u64,
                32,
            );
            h.current = 1;
            h.path_state = state.into();
            s.index.rows.push(h);
        }
        app.session = Some(s);
        app.in_results = true;
        app.has_scan = true;
        app.reset_session_view();
    });
    d.settle(3);
    assert_eq!(d.app().result_scope(), SCOPE_RECOVERY);
    assert_eq!(d.app().list.ids, (0..8).collect::<Vec<_>>());
    assert_eq!(d.app().list.present, 3);
    assert_eq!(d.app().tree.nodes[0].totals.count, 8);
    tree_toggle(d.app_mut(), 0);
    d.settle(2);
    assert_eq!(d.app().list.checked, 8);
    assert_eq!(d.app().list.checked_present, 0);

    let wps = d
        .app()
        .tree
        .nodes
        .iter()
        .position(|n| n.branch == Branch::Wps)
        .unwrap();
    tree_choose(d.app_mut(), wps);
    d.settle(2);
    assert_eq!(d.app().list.ids, vec![8]);
    d.app_mut().set_result_scope(SCOPE_PRESENT);
    d.settle(2);
    assert_eq!(d.app().list.ids, vec![8, 9, 10]);
    assert_eq!(d.app().tree.nodes[0].totals.count, 3);
    list_action(d.app_mut(), ListAct::SelectAllFiltered);
    d.settle(2);
    assert_eq!(d.app().list.checked_present, 3);
    d.app_mut().reset_filters();
    d.settle(2);
    assert_eq!(d.app().list.ids.len(), 8);
    assert_eq!(d.app().list.checked, 11, "筛选切换保留明确勾选的文件");
    assert_eq!(d.app().list.checked_present, 3);

    list_action(d.app_mut(), ListAct::TreeMode(1));
    d.settle(2);
    let nodes = &d.app().tree.nodes;
    assert_eq!(nodes[0].totals.count, 7);
    assert!(!nodes.iter().any(|n| n.branch == Branch::Partial));
    assert_eq!(
        nodes
            .iter()
            .find(|n| n.branch == Branch::Unknown)
            .unwrap()
            .totals
            .count,
        1
    );
    d.app_mut().set_result_scope(SCOPE_ALL);
    d.settle(2);
    assert_eq!(d.app().list.ids.len(), 8, "原目录只列出完整路径");
    list_action(d.app_mut(), ListAct::TreeMode(0));
    d.settle(2);
    assert_eq!(d.app().list.ids.len(), 11, "切换树保留明确选择的范围");

    let app = d.app_mut();
    app.reset_session_view();
    app.recompute_list();
    assert_eq!(app.list.ids.len(), 8);
    assert_eq!(app.list.checked_present, 3);
    let session = app.session.as_mut().unwrap();
    session.mode = "wps".into();
    for h in &mut session.index.rows {
        h.current = 1;
    }
    app.recompute_list();
    assert_eq!(app.list.ids.len(), 11, "WPS 历史备份全部可见");
    assert_eq!(app.list.checked_present, 0);
    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn original_directory_shows_recovered_files_and_can_include_present() {
    let tmp = std::env::temp_dir().join(format!("jiyi-interact-tree2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let tmp2 = tmp.clone();
    let mut d = Driver::new(move |app| {
        let mut s = demo_session(&tmp2);
        let mut present = hit(
            9,
            "PROJECT/现存资料.txt",
            "txt",
            40,
            "A",
            "目录记录连续",
            6144,
            40,
        );
        present.current = 1;
        s.index.rows.push(present);
        app.session = Some(s);
        app.in_results = true;
        app.has_scan = true;
        app.tree.directory();
        app.list.dirty = true;
    });
    d.settle(20);
    {
        let nodes = &d.app().tree.nodes;
        assert!(
            nodes.iter().all(|n| n.title != "全部文件"),
            "原目录模式不应再混杂“全部文件”入口"
        );
        let root = nodes
            .iter()
            .find(|n| n.title == "恢复目录")
            .expect("应显示恢复目录根节点");
        assert_eq!(root.totals.count, 7, "默认只统计已删除/可恢复文件");
        let present = nodes
            .iter()
            .find(|n| n.title == "现存文件")
            .expect("应显示现存文件分类");
        assert_eq!(present.totals.count, 1);
    }
    assert_eq!(d.app().list.ids.len(), 7, "默认列表中不包含现存文件");
    d.snapshot("res-tree-recovered-only");
    let present = d
        .app()
        .tree
        .nodes
        .iter()
        .position(|n| n.title == "现存文件")
        .unwrap();
    jiyi_ui::actions::tree_choose(d.app_mut(), present);
    d.settle(2);
    assert_eq!(d.app().list.ids, vec![7], "点击现存文件分类可直接查看");
    assert_eq!(d.app().result_scope(), jiyi_ui::app::SCOPE_PRESENT);
    d.app_mut().set_result_scope(jiyi_ui::app::SCOPE_ALL);
    d.settle(14);
    let root_count = d
        .app()
        .tree
        .nodes
        .iter()
        .find(|n| n.title == "恢复目录")
        .map(|n| n.totals.count)
        .unwrap_or(0);
    assert_eq!(root_count, 8, "开启包含现存文件后目录计数应包含现存文件");
    assert_eq!(d.app().list.ids.len(), 8, "开启后列表应包含现存文件");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn guide_wizard_supports_next_and_skip() {
    let guide_card = |d: &Driver| {
        painted_rects(d)
            .find(|r| {
                r.fill == d.app().pal.card
                    && (r.rect.width() - 762.0).abs() < 1.0
                    && r.rect.height() > 300.0
            })
            .expect("新手指引应完整显示")
            .rect
    };
    for (width, height) in [(W, H), (1120.0, 720.0)] {
        for dark in [false, true] {
            let mut d = Driver::with_size(
                move |app| {
                    app.dark_target = dark;
                    app.theme_t = jiyi_ui::motion::Tween::new(if dark { 1.0 } else { 0.0 }, 0.0);
                    app.open_modal(ModalKind::Guide);
                },
                true,
                width,
                height,
            );
            d.settle(18);
            assert!(matches!(
                d.app().modal.as_ref().map(|m| &m.kind),
                Some(ModalKind::Guide)
            ));
            assert_eq!(d.app().pal.dark, dark);
            let card = guide_card(&d);
            let screen = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(width, height));
            assert!(screen.contains_rect(card));
            let button_y = card.bottom() - 43.0;
            let next_x = card.right() - 78.0;
            for step in 0..4 {
                assert_eq!(d.app().guide_step, step, "下一步应按顺序切换指引内容");
                assert_eq!(guide_card(&d), card, "各步骤切换时操作栏应保持原位");
                if width == W && !dark {
                    d.snapshot(&format!("guide-step-{}", step + 1));
                } else if width < W && dark {
                    d.snapshot(&format!("guide-small-dark-step-{}", step + 1));
                }
                d.click(next_x, button_y);
                d.settle(18);
            }
            assert!(d.app().modal.is_none(), "点击开始使用应关闭新手指引");
            assert_eq!(d.app().guide_step, 0);

            d.app_mut().open_modal(ModalKind::Guide);
            d.settle(18);
            d.click(card.center().x + 90.0, card.top() + 177.0);
            d.settle(18);
            assert_eq!(d.app().guide_step, 2, "导航应能直接跳到第三步");
            d.click(next_x - 111.0, button_y);
            d.settle(18);
            assert_eq!(d.app().guide_step, 1, "点击上一步应返回第二步");
            d.click(card.left() + 62.0, button_y);
            assert!(
                d.app()
                    .toasts
                    .iter()
                    .any(|t| t.text.contains("已跳过新手指引")),
                "跳过新手指引后应给出提示"
            );
            d.settle(18);
            assert!(d.app().modal.is_none(), "点击跳过指引应关闭新手指引");
            assert_eq!(d.app().guide_step, 0);
        }
    }
}

#[test]
fn filter_preview_respects_search_selection_and_present_scope() {
    init_config();
    let tmp = std::env::temp_dir().join(format!("jiyi-filter-counts-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let mut app = App::new_with_ctx(
        egui::Context::default(),
        AppOptions {
            live: false,
            instance: None,
            request: None,
            demo: true,
        },
    );
    let mut session = demo_session(&tmp);
    let rows = &mut session.index.rows;
    for row in &mut rows[..6] {
        row.current = 1;
        row.selected = 1;
    }
    rows[0].name = "备份/工作进度.txt".into(); // 仅曾用名匹配搜索
    rows[2].selected = 0;
    rows[3].name = "其他/行程安排.ics".into();
    // 第七项已勾选，属于已删或未知范围。
    app.session = Some(session);
    app.list.query.search = "project".into();
    app.list.query.only = true;
    app.set_result_scope(jiyi_ui::app::SCOPE_PRESENT);
    app.list.filter.ext = ".TXT；.VcF".into();

    jiyi_ui::workflows::open_filters(&mut app);
    let Some(ModalKind::Filters(draft)) = app.modal.take().map(|m| m.kind) else {
        panic!("应打开更多筛选");
    };
    assert_eq!(draft.preview, (4, 3));
    assert_eq!(
        draft.choices,
        vec![("txt".into(), 2), ("json".into(), 1), ("vcf".into(), 1)]
    );
    app.recompute_list();
    assert_eq!(app.list.ids.len(), draft.preview.1);
    assert_eq!(app.list.ids, vec![0, 1, 5]);
    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn rebuild_picker_preserves_the_recovery_selection() {
    use jiyi_ui::filepick::PickPurpose;
    let tmp = jiyi_app::private_dir(&std::env::temp_dir(), "jiyi-rebuild-tools").unwrap();
    let root = tmp.clone();
    let mut d = Driver::new(move |app| {
        let mut s = demo_session(&root);
        s.mode = "deep".into();
        let point = s.points.entry("deep".into()).or_default();
        point.complete = true;
        point.position = s.src.size;
        point.rebuilds.push(jiyi_app::RebuildVideo {
            ranges: [(48, 10240)],
            frames: 75,
            width: 320,
            height: 240,
        });
        app.session = Some(s);
        app.in_results = true;
        app.has_scan = true;
        app.list.dirty = true;
        app.open_modal(ModalKind::Tools);
    });
    d.settle(24);
    d.click_label("重建 #1 · 320×240 · 75 帧 · 偏移 48");
    d.settle(16);
    let Some(ModalKind::Picker(picker)) = d.app_mut().take_modal() else {
        panic!("应打开重建视频保存目录选择器");
    };
    assert!(matches!(picker.purpose, PickPurpose::RebuildDir(0)));
    jiyi_ui::actions::finish_pick(d.app_mut(), picker.purpose, None);
    let session = d.app().session.as_ref().unwrap();
    assert_eq!(
        session
            .index
            .rows
            .iter()
            .filter(|h| h.selected == 1)
            .count(),
        2
    );
    assert!(!d.app().busy());
    std::fs::remove_dir_all(tmp).unwrap();
}
