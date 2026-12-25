//! `jiyi-recovery`：辑佚数据恢复桌面程序入口。
//!
//! 使用纯 Rust 的 egui/eframe 绘制界面；恢复内核通过 `__engine` 自调度子进程运行
//! （见 `jiyi_app::engine`），因此单个可执行文件即可完成界面与引擎任务。

use jiyi_app::{engine, live_boot, runtime, VERSION};
use jiyi_ui::app::{App, AppOptions};
use jiyi_ui::assets;
#[cfg(target_os = "linux")]
fn read_tail(mut pipe: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut chunk = [0u8; 4096];
        let limit = 64 * 1024;
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if kept.len() < limit {
                        let take = n.min(limit - kept.len());
                        kept.extend_from_slice(&chunk[..take]);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&kept).into_owned()
    })
}

#[cfg(target_os = "linux")]
fn tail_chars(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        text.to_string()
    } else {
        text.chars().skip(count - limit).collect()
    }
}

#[cfg(target_os = "linux")]
fn notify_failure(detail: &str, diagnostics: &str) {
    let mut body = detail.to_string();
    let tail = tail_chars(diagnostics.trim(), 700);
    if !tail.is_empty() {
        body.push('\n');
        body.push_str(&tail);
    }
    let _ = std::process::Command::new("notify-send")
        .args([
            "-u",
            "critical",
            "-a",
            "辑佚数据恢复",
            "辑佚数据恢复启动失败",
            &body,
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// Linux 启动器：在独立子进程中尝试默认后端、软件渲染以及可用的备用显示后端。
/// 子进程标准错误仅在本进程内存中保留尾部摘要用于失败提示，不写入磁盘。
#[cfg(target_os = "linux")]
fn linux_launch(args: &[std::ffi::OsString]) -> i32 {
    use std::process::{Command, Stdio};
    use std::time::Instant;

    let non_empty = |key: &str| {
        std::env::var_os(key)
            .map(|v| !v.to_string_lossy().trim().is_empty())
            .unwrap_or(false)
    };
    let has_display = non_empty("DISPLAY");
    let has_wayland = non_empty("WAYLAND_DISPLAY") || non_empty("WAYLAND_SOCKET");
    let explicit = std::env::var("JIYI_BACKEND")
        .ok()
        .filter(|v| v == "x11" || v == "wayland");
    let mut backends: Vec<Option<&'static str>> = Vec::new();
    if let Some(b) = explicit.as_deref() {
        backends.push(Some(if b == "wayland" { "wayland" } else { "x11" }));
    } else {
        // 同时存在 Wayland 与会话 XWayland 时优先 X11，
        // 可通过 JIYI_BACKEND=wayland 指定原生 Wayland。
        if has_display {
            backends.push(Some("x11"));
        }
        if has_wayland {
            backends.push(Some("wayland"));
        }
        if backends.is_empty() {
            eprintln!("辑佚  未检测到图形桌面环境（DISPLAY / WAYLAND_DISPLAY 均未设置）。");
            return 2;
        }
    }

    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => std::path::PathBuf::from("jiyi-recovery"),
    };
    let mut last_error = String::from("未知错误");
    let mut diagnostics = String::new();
    let preferred_api = std::env::var("JIYI_GL_API").ok();
    let mut attempts = Vec::new();
    for backend in backends {
        let apis: &[&str] = if backend == Some("wayland") {
            &["egl"]
        } else if preferred_api.as_deref() == Some("glx") {
            &["glx", "egl"]
        } else {
            &["egl", "glx"]
        };
        for &api in apis {
            attempts.push((backend, false, api));
            attempts.push((backend, true, api));
        }
    }
    for (backend, software, gl_api) in attempts {
        let label = format!(
            "backend={} software={} gl_api={}",
            backend.unwrap_or("auto"),
            software,
            gl_api
        );
        let mut cmd = Command::new(&exe);
        cmd.args(args);
        cmd.env("JIYI_CHILD", "1");
        if let Some(b) = backend {
            cmd.env("JIYI_BACKEND", b);
        } else {
            cmd.env_remove("JIYI_BACKEND");
        }
        cmd.env("JIYI_GL_API", gl_api);
        if backend != Some("wayland") && gl_api == "egl" {
            cmd.env("EGL_PLATFORM", "x11");
        } else {
            cmd.env_remove("EGL_PLATFORM");
        }
        // 常规尝试继承用户的渲染配置；回退时显式选用软件驱动以触发静态界面。
        if software {
            cmd.env("LIBGL_ALWAYS_SOFTWARE", "1");
            cmd.env("GALLIUM_DRIVER", "llvmpipe");
            if gl_api == "glx" {
                // 优先让 GLVND 选择 Mesa GLX 实现（虚拟化/旧驱动场景）。
                cmd.env("__GLX_VENDOR_LIBRARY_NAME", "mesa");
            } else {
                cmd.env_remove("__GLX_VENDOR_LIBRARY_NAME");
            }
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let started = Instant::now();
        match cmd.spawn() {
            Ok(mut child) => {
                let reader = child.stderr.take().map(read_tail);
                let status = child.wait();
                let stderr = reader.and_then(|h| h.join().ok()).unwrap_or_default();
                match status {
                    Ok(status) if status.success() => return 0,
                    Ok(status) => {
                        let elapsed = started.elapsed();
                        last_error = format!("{label} 退出：{status:?}");
                        let tail = tail_chars(stderr.trim(), 4096);
                        diagnostics
                            .push_str(&format!("=== 尝试 {label} ===\n退出状态：{status:?}\n"));
                        if !tail.is_empty() {
                            diagnostics.push_str(&tail);
                            diagnostics.push('\n');
                        }
                        // 已正常停留运行一段时间后退出/崩溃：不再重复拉起，避免循环。
                        if elapsed.as_secs() >= 8 {
                            return status.code().unwrap_or(1);
                        }
                        // 退出码 2 表示配置/权限等非启动环境错误，重试无意义。
                        if status.code() == Some(2) {
                            eprintln!("辑佚  启动失败：{last_error}");
                            if !diagnostics.trim().is_empty() {
                                eprintln!("{}", diagnostics.trim());
                            }
                            notify_failure(&last_error, &diagnostics);
                            return 2;
                        }
                    }
                    Err(e) => {
                        last_error = format!("{label} 无法等待子进程：{e}");
                        diagnostics.push_str(&format!("=== 尝试 {label} ===\n{last_error}\n"));
                    }
                }
            }
            Err(e) => {
                last_error = format!("{label} 无法启动子进程：{e}");
                diagnostics.push_str(&format!("=== 尝试 {label} ===\n{last_error}\n"));
            }
        }
    }
    eprintln!("辑佚  启动失败：{last_error}");
    if !diagnostics.trim().is_empty() {
        eprintln!("{}", diagnostics.trim());
    }
    notify_failure(&last_error, &diagnostics);
    1
}

#[cfg(target_os = "linux")]
fn configure_linux_backend(options: &mut eframe::NativeOptions) {
    let requested = std::env::var("JIYI_BACKEND").unwrap_or_default();
    let non_empty = |key: &str| {
        std::env::var_os(key)
            .map(|v| !v.to_string_lossy().trim().is_empty())
            .unwrap_or(false)
    };
    let use_x11 = match requested.as_str() {
        "x11" => true,
        "wayland" => false,
        _ => non_empty("DISPLAY") || !non_empty("WAYLAND_DISPLAY"),
    };
    if use_x11 {
        options.event_loop_builder = Some(Box::new(
            |builder: &mut winit::event_loop::EventLoopBuilder<eframe::UserEvent>| {
                use winit::platform::x11::EventLoopBuilderExtX11 as _;
                builder.with_x11();
            },
        ));
    } else {
        options.event_loop_builder = Some(Box::new(
            |builder: &mut winit::event_loop::EventLoopBuilder<eframe::UserEvent>| {
                use winit::platform::wayland::EventLoopBuilderExtWayland as _;
                builder.with_wayland();
            },
        ));
    }
}

fn main() {
    if let Some(code) = engine::engine_dispatch() {
        std::process::exit(code);
    }
    unsafe {
        libc::umask(0o077);
        libc::setrlimit(
            libc::RLIMIT_CORE,
            &libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            },
        );
    }
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args == ["--version"] || args == ["--live", "--version"] {
        println!("{VERSION}");
        return;
    }
    if args.iter().any(|a| a == "--cli") {
        // 桌面可执行文件也支持 `--cli` 转发到命令行。
        let mut a: Vec<_> = args.into_iter().filter(|s| s != "--cli").collect();
        if a.is_empty() {
            a.push("--help".into());
        }
        let live = a.iter().any(|s| s == "--live") || live_boot();
        match jiyi_app::cli::run_os(a, live) {
            Ok(code) => std::process::exit(code),
            Err(e) => {
                eprintln!("辑佚  {e}");
                std::process::exit(1);
            }
        }
    }
    #[cfg(target_os = "linux")]
    if std::env::var("JIYI_CHILD").as_deref() != Ok("1") {
        std::process::exit(linux_launch(&args));
    }
    #[cfg(target_os = "linux")]
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("辑佚  请用普通桌面用户启动，设备授权由系统单独处理。");
        std::process::exit(2);
    }
    let live = args.iter().any(|s| s == "--live") || live_boot();
    let request = match args
        .iter()
        .find(|s| *s != "--live")
        .and_then(|s| s.to_str())
    {
        Some("--about") => 2,
        Some("--backups") => 3,
        Some("--verify") => 4,
        Some("--health") => 5,
        Some("--image") => 6,
        Some("--disk") => 7,
        _ => 0,
    };
    let (channel, _binding) = match jiyi_ui::instance::connect(live, request) {
        Ok(Some(ch)) => ch,
        Ok(None) => return,
        Err(e) => {
            eprintln!("辑佚  无法创建单实例通道：{e}");
            std::process::exit(2);
        }
    };
    let workspace = match runtime::Workspace::new(live) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("辑佚  {e}");
            std::process::exit(2);
        }
    };
    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("辑佚数据恢复")
            .with_app_id("jiyi-recovery")
            .with_inner_size([1400.0, 900.0])
            .with_min_inner_size([1120.0, 720.0])
            .with_icon(assets::window_icon()),
        vsync: true,
        ..Default::default()
    };
    #[cfg(target_os = "linux")]
    configure_linux_backend(&mut options);
    let req = if request > 0 { Some(request) } else { None };
    let result = eframe::run_native(
        "jiyi-recovery",
        options,
        Box::new(move |cc| {
            Ok(Box::new(App::new(
                cc,
                AppOptions {
                    live,
                    instance: Some(channel),
                    request: req,
                    demo: false,
                },
            )))
        }),
    );
    drop(workspace);
    if let Err(e) = result {
        eprintln!("辑佚  界面未能启动：{e}");
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            eprintln!("辑佚  未检测到图形桌面环境（DISPLAY / WAYLAND_DISPLAY）。");
        }
        std::process::exit(1);
    }
}
