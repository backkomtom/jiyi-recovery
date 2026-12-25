//! `jiyi-engine`：由桌面端/命令行以子进程方式启动的只读恢复引擎。
//! 来源句柄由父进程传入（只读打开的文件描述符），引擎本身不打开任何路径。
fn main() {
    let mut args = vec!["jiyi-engine".to_owned()];
    for arg in std::env::args_os().skip(1) {
        let Ok(arg) = arg.into_string() else {
            eprintln!("引擎参数必须使用 UTF-8 编码");
            std::process::exit(1);
        };
        args.push(arg);
    }
    // JIYI_ENGINE uses the same dispatch prefix as the embedded worker.
    if args.get(1).is_some_and(|s| s == "__engine") {
        args.remove(1);
    }
    if args.get(1).is_some_and(|s| s == "--version") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if let Err(e) = jiyi_core::run(args) {
        eprintln!("{e}");
        std::process::exit(1)
    }
}
