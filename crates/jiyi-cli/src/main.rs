//! `jiyi-recover`：辑佚数据恢复的命令行入口。
//! 桌面版与命令行共用 `jiyi-app` 的只读来源、恢复与校验规则；
//! 引擎协议通过 `__engine` 自调度子进程运行（见 `jiyi_app::engine`）。

use jiyi_app::{cli, engine, live_boot, update};
use std::process::exit;

fn main() {
    if let Some(code) = engine::engine_dispatch() {
        exit(code);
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
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    let single_package = args.len() == 2 && args[1] == "--single-package";
    if (args.len() == 1 || single_package)
        && (args[0] == "--install-update" || args[0] == "--install-beta-update")
    {
        if let Err(error) =
            update::install_authorized(args[0] == "--install-beta-update", single_package)
        {
            eprintln!("辑佚  {error}");
            exit(
                error
                    .downcast_ref::<update::VerificationError>()
                    .map_or(1, |kind| *kind as i32),
            );
        }
        return;
    }
    if args.first().is_some_and(|s| s == "--cli") {
        args.remove(0);
        if args.is_empty() {
            args.push("--help".into());
        }
    }
    let live = args.iter().any(|s| s == "--live") || live_boot();
    let code = cli::run_os(args, live).unwrap_or_else(|err| {
        eprintln!("辑佚  {err}");
        1
    });
    exit(code);
}
