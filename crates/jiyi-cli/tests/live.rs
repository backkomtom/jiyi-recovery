//! LiveScan end-to-end: pages, preview, pause/resume and final session must
//! match the traditional scan path on the same synthetic image.

use jiyi_app::{
    live::{LiveScan, Status},
    Access, ScanStage, Session, Source,
};
use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
const CONTACT: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Offline\r\nEND:VCARD\r\n";

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "jiyi-live-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    dir
}
fn image(path: &PathBuf) {
    let mut data = vec![0u8; 1 << 20];
    for i in 0..64usize {
        let at = i * 16384 + 512;
        data[at..at + CONTACT.len()].copy_from_slice(CONTACT);
    }
    fs::write(path, &data).unwrap();
}
fn rows(session: &Session) -> Vec<Value> {
    session
        .index
        .rows
        .iter()
        .map(|h| serde_json::to_value(h).unwrap())
        .collect()
}

#[test]
fn live_scan_matches_direct_scan_and_serves_pages_and_preview() {
    // 测试进程本身没有桌面/命令行入口，使用真实 CLI 可执行文件的自调度引擎。
    std::env::set_var("JIYI_ENGINE", env!("CARGO_BIN_EXE_jiyi-recover"));
    let dir = temp_dir();
    let path = dir.join("disk.img");
    image(&path);

    let mut direct = Session::new(Source::open(&path, false, Access::Desktop).unwrap());
    direct.scan("deep").unwrap();
    assert_eq!(direct.index.rows.len(), 64);

    let session = Session::new(Source::open(&path, false, Access::Desktop).unwrap());
    let live = LiveScan::start(session, "deep".into(), false).unwrap();
    // 立即暂停再恢复，验证暂停期间分页/预览请求仍可被服务。
    live.control.pause();
    let paused = live.control.snapshot();
    assert!(
        matches!(paused.status, Status::Paused | Status::Done),
        "{:?}",
        paused.status
    );
    let during = live.page(0, 8).unwrap();
    assert!(during.len() <= 8);
    let _ = live.preview(1); // 可能尚无结果，只要求调用不阻塞、不退出
    live.control.resume();

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let snap = live.control.snapshot();
        if matches!(snap.status, Status::Done | Status::Limit | Status::Failed) {
            assert_eq!(snap.status, Status::Done, "{}", snap.reason);
            assert_eq!(snap.count, 64);
            assert!(snap.position >= 1 << 20);
            assert!(snap.revision > 0);
            break;
        }
        assert!(Instant::now() < deadline, "live scan timeout: {:?}", snap);
        std::thread::sleep(Duration::from_millis(10));
    }
    let page = live.page(0, 1000).unwrap();
    assert_eq!(page.len(), 64);
    assert!(live.page(1000, 10).unwrap().is_empty());
    let (found, total) = live.search("vcf", 0, 100).unwrap();
    assert_eq!(total, 64);
    assert_eq!(found.len(), 64);
    let (found, total) = live.search("VCF", 0, 5).unwrap();
    assert_eq!(total, 64);
    assert_eq!(found.len(), 5);
    let (found, total) = live.search("no-such-file", 0, 10).unwrap();
    assert_eq!(total, 0);
    assert!(found.is_empty());
    let preview = live.preview(1).unwrap();
    assert!(preview.text.contains("Offline"), "{}", preview.text);
    assert!(live.preview(9999).is_err());
    let (session, result) = live.finish().unwrap();
    result.unwrap();
    assert_eq!(rows(&session), rows(&direct));
    let _ = fs::remove_file(path);
    let _ = fs::remove_dir(dir);
}

fn fat16_deleted_vcard() -> Vec<u8> {
    let total = 60000usize;
    let fat_sectors = 256usize;
    let root_sectors = 8usize;
    let data_start = 1 + fat_sectors + root_sectors; // 265
    let mut img = vec![0u8; total * 512];
    // 用伪随机非零数据填充大部分区域，让扫描有足够工作量以便测试“提前停止”。
    let mut x = 0x1234_5678u32;
    for b in &mut img {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *b = (x >> 24) as u8;
    }
    let mut boot = vec![0u8; 512];
    boot[..3].copy_from_slice(&[0xeb, 0x3c, 0x90]);
    boot[3..11].copy_from_slice(b"MSDOS5.0");
    boot[11..13].copy_from_slice(&512u16.to_le_bytes());
    boot[13] = 1;
    boot[14..16].copy_from_slice(&1u16.to_le_bytes());
    boot[16] = 1;
    boot[17..19].copy_from_slice(&128u16.to_le_bytes());
    boot[19..21].copy_from_slice(&(total as u16).to_le_bytes());
    boot[21] = 0xf8;
    boot[22..24].copy_from_slice(&(fat_sectors as u16).to_le_bytes());
    boot[510..512].copy_from_slice(&[0x55, 0xaa]);
    img[..512].copy_from_slice(&boot);
    // FAT 表清零，仅保留前两个保留项；簇 4 为删除文件的空闲簇。
    for b in &mut img[512..512 + fat_sectors * 512] {
        *b = 0;
    }
    img[512..516].copy_from_slice(&[0xf8, 0xff, 0xff, 0xff]);
    // 根目录：一个首字节为 0xE5 的已删除文件 NOTE.TXT -> 簇 4。
    let root = (1 + fat_sectors) * 512;
    for b in &mut img[root..root + root_sectors * 512] {
        *b = 0;
    }
    let e = &mut img[root..root + 32];
    e[0] = 0xe5;
    e[1..8].copy_from_slice(b"OTE    ");
    e[8..11].copy_from_slice(b"TXT");
    e[11] = 0x20;
    e[26..28].copy_from_slice(&4u16.to_le_bytes());
    e[28..32].copy_from_slice(&(CONTACT.len() as u32).to_le_bytes());
    let file_at = (data_start + 2) * 512; // 簇 4
    img[file_at..file_at + CONTACT.len()].copy_from_slice(CONTACT);
    img
}

#[test]
fn review_resumes_in_the_saved_scope_and_preserves_the_main_checkpoint() {
    std::env::set_var("JIYI_ENGINE", env!("CARGO_BIN_EXE_jiyi-recover"));
    let dir = temp_dir();
    let path = dir.join("review.img");
    let mut data = vec![0u8; 4096];
    // 游标之前、未对齐及类型不符的文件都要跳过。
    for offset in [512, 1024, 1539, 2048] {
        data[offset..offset + CONTACT.len()].copy_from_slice(CONTACT);
    }
    let kml = b"<kml><Document/></kml>";
    data[2560..2560 + kml.len()].copy_from_slice(kml);
    fs::write(&path, &data).unwrap();
    for (desktop, broken_lookup) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut session = Session::new(Source::open(&path, false, Access::Desktop).unwrap());
        let scope = jiyi_app::formats::Scope::parse("vcf", "512:3584", "512", 4096).unwrap();
        session.configure("deep", scope.clone()).unwrap();
        let point = session.points.get_mut("deep").unwrap();
        point.position = 3584;
        point.complete = true;
        point.regions = vec![(512, 3072)];
        point.review_cursor = Some(1024);
        if broken_lookup {
            // 模拟已辨认但目录结构不可用的卷，核对原名失败不能丢掉补扫完成的断点。
            session.src.parts.push(jiyi_app::Volume {
                part: 1,
                base: 1024,
                len: 512,
                free: false,
            });
        }
        let result = if desktop {
            session.review_for_ui()
        } else {
            session.review()
        };
        if broken_lookup {
            let err = result.unwrap_err();
            assert_eq!(err.is::<jiyi_app::ReviewLookupError>(), desktop);
        } else {
            result.unwrap();
        }
        let positions: Vec<_> = session.index.rows.iter().map(|h| h.ranges[0].0).collect();
        assert_eq!(positions, [1024, 2048]);
        let point = &session.points["deep"];
        assert_eq!(point.scope, scope);
        assert!(point.complete);
        assert_eq!(point.position, 3584);
        assert_eq!(point.reviewed, 1);
        assert_eq!(point.review_cursor, None);
    }
    assert_eq!(fs::read(&path).unwrap(), data);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cli_interrupt_after_resume_retains_exit_code_and_saves_session() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};
    let dir = temp_dir();
    let exe = env!("CARGO_BIN_EXE_jiyi-recover");
    fs::write(dir.join("fat.img"), fat16_deleted_vcard()).unwrap();
    let run = |action: &str| {
        let mut cmd = Command::new(exe);
        cmd.current_dir(&dir)
            .args(["--live", "--agree", action, "fat.img"]);
        cmd
    };
    let quick = run("scan")
        .args(["--mode", "quick", "-s", "quick.jiyi"])
        .output()
        .unwrap();
    assert!(quick.status.success() && !quick.stdout.is_empty());
    // 等恢复的会话已载入、深扫开始再发信号，避免依赖计算机速度。
    let launcher = dir.join("test-engine");
    fs::write(
        &launcher,
        r#"#!/bin/sh
if [ "$2" = deep ]
then
    : > started
fi
exec "$TEST_RECOVERY_ENGINE" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
    let mut child = run("scan")
        .env("JIYI_ENGINE", &launcher)
        .env("TEST_RECOVERY_ENGINE", exe)
        .args([
            "--resume",
            "quick.jiyi",
            "--mode",
            "deep",
            "-s",
            "interrupted.jiyi",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !dir.join("started").exists() {
        assert!(child.try_wait().unwrap().is_none());
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(130),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    let reopened = run("list")
        .args(["-s", "interrupted.jiyi"])
        .output()
        .unwrap();
    assert!(reopened.status.success() && !reopened.stdout.is_empty());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn early_stop_automatically_recovers_names() {
    std::env::set_var("JIYI_ENGINE", env!("CARGO_BIN_EXE_jiyi-recover"));
    let dir = temp_dir();
    let path = dir.join("fat.img");
    // 同时保留可直接关联的 vCard，另设一个无文件签名、只能从目录找回的文件。
    let mut image = fat16_deleted_vcard();
    let folder = 257 * 512 + 32;
    image[folder..folder + 11].copy_from_slice(b"REPORTS    ");
    image[folder + 11] = 0x10;
    image[folder + 26..folder + 28].copy_from_slice(&2u16.to_le_bytes());
    image[516..518].copy_from_slice(&0xffffu16.to_le_bytes());
    let directory = 265 * 512;
    image[directory..directory + 512].fill(0);
    image[directory..directory + 11].copy_from_slice(b"\xe5LAN    TXT");
    image[directory + 11] = 0x20;
    image[directory + 26..directory + 28].copy_from_slice(&3u16.to_le_bytes());
    image[directory + 28..directory + 32].copy_from_slice(&4u32.to_le_bytes());
    image[directory + 512..directory + 516].copy_from_slice(b"plan");
    fs::write(&path, image).unwrap();
    let session = Session::new(Source::open(&path, false, Access::Desktop).unwrap());
    assert!(!session.volumes().is_empty(), "应识别为 FAT16 卷");
    // Pause before the directory worker runs, then cancel and resume the same session.
    let first = LiveScan::start(session, "deep".into(), false).unwrap();
    first.control.pause();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !matches!(first.control.snapshot().stage, ScanStage::Directories(_)) {
        assert!(Instant::now() < deadline, "等待目录阶段超时");
        std::thread::sleep(Duration::from_millis(1));
    }
    first.control.stop();
    let (session, result) = first.finish().unwrap();
    result.unwrap();
    assert!(session.notice.contains("停止目录快扫"));
    assert!(!session.points["deep"].directories_done);
    let live = LiveScan::start(session, "deep".into(), false).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut stopped = false;
    loop {
        let snap = live.control.snapshot();
        if snap.count > 0 && snap.status == Status::Running && matches!(snap.stage, ScanStage::Main)
        {
            live.control.stop();
            stopped = true;
            break;
        }
        if matches!(snap.status, Status::Done | Status::Failed | Status::Limit) {
            break;
        }
        if Instant::now() > deadline {
            panic!("等待实时候选超时: {:?}", snap);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let control = live.control.clone();
    let (mut session, result) = live.finish().unwrap();
    result.unwrap();
    assert!(stopped, "测试应在扫描完成前停止，才能覆盖提前停止分支");
    assert_eq!(control.snapshot().status, Status::Stopped);
    assert!(!session.points["deep"].complete);
    assert!(session
        .index
        .rows
        .iter()
        .any(|h| h.name.starts_with("REPORTS/") && h.name.ends_with("LAN.TXT")));
    assert!(session.points["deep"].directories_done);
    assert!(session.notice.contains("部分路径"));
    let names = |s: &Session| {
        s.index
            .rows
            .iter()
            .map(|h| h.name.clone())
            .collect::<Vec<_>>()
    };
    let auto = names(&session);
    session.names(true).unwrap();
    assert_eq!(names(&session), auto, "手动补找不应再补出遗漏的目录");
    assert!(
        session.notice.contains("自动补找原名"),
        "提前停止后应自动补找原名: {:?}",
        session.notice
    );
    assert!(
        session
            .index
            .rows
            .iter()
            .any(|h| h.name.contains("OTE.TXT") && h.path_state != "unknown"),
        "应恢复 FAT 删除文件的历史名称: {:?}",
        session
            .index
            .rows
            .iter()
            .map(|h| (&h.name, &h.path_state))
            .collect::<Vec<_>>()
    );
    let _ = fs::remove_file(path);
    let _ = fs::remove_dir(dir);
}
