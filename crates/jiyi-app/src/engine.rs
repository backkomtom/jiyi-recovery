//! Keep descriptor inheritance local to the child even while the UI is active.
use super::*;
use std::{
    process::{Child, ChildStdin, ChildStdout},
    time::{Duration, Instant},
};
/// 构造引擎子进程。所有可执行文件都内嵌同一恢复内核：
/// 以 `__engine <action> ...` 重新启动自身，既避免部署额外的伴随二进制，
/// 也保证已安装版、便携版与测试环境行为一致。
pub fn command(action: &str) -> Result<Command> {
    #[cfg(not(debug_assertions))]
    let exe = env::current_exe()?;
    #[cfg(debug_assertions)]
    let exe = match env::var_os("JIYI_ENGINE") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => env::current_exe()?,
    };
    let mut c = Command::new(exe);
    #[cfg(target_os = "linux")]
    unsafe {
        let parent = libc::getpid();
        c.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(())
        });
    }
    c.arg("__engine").arg(action).stderr(Stdio::piped());
    Ok(c)
}

/// 若当前进程以 `__engine` 启动，则把参数转交核心引擎并返回退出码。
/// 桌面端与命令行的 `main` 都应在最开头调用本函数。
pub fn engine_dispatch() -> Option<i32> {
    let mut argv = env::args_os().skip(1);
    if argv.next().as_deref()? != "__engine" {
        return None;
    }
    let mut args = vec!["jiyi-engine".to_owned()];
    for arg in argv {
        let Ok(value) = arg.into_string() else {
            eprintln!("引擎参数必须使用 UTF-8 编码。");
            return Some(2);
        };
        args.push(value);
    }
    Some(match jiyi_core::run(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    })
}
pub fn pass(cmd: &mut Command, file: &File) {
    cmd.arg(file.as_raw_fd().to_string());
    inherit(cmd, file);
}
// A scan reads its source from stdin. During name lookup, assessment or
// export, stdin carries the request stream, so pass the primary FD separately.
pub trait Input: discover::Reader {
    fn attach(&self, cmd: &mut Command, stdin: bool) -> Result<()>;
}
impl Input for File {
    fn attach(&self, cmd: &mut Command, stdin: bool) -> Result<()> {
        if stdin {
            cmd.stdin(self.try_clone()?);
        } else {
            pass(cmd, self)
        }
        Ok(())
    }
}
impl Input for disk::Disk {
    fn attach(&self, cmd: &mut Command, stdin: bool) -> Result<()> {
        if let Some(file) = self.plain() {
            return file.attach(cmd, stdin);
        }
        let files = self.files();
        files[0].attach(cmd, stdin)?;
        for f in &files[1..] {
            inherit(cmd, f)
        }
        let slot = |m: &disk::Member| disk::Slot {
            format: m.format().into(),
            fd: m.file.as_raw_fd(),
            size: m.size,
            native: m.native,
        };
        let mut layers = vec![];
        let mut inner = self;
        let mut parent_size = 0;
        while let Self::Mapped(parent, map, len) = inner {
            if layers.len() >= 8 {
                return Err("卷嵌套层数过多".into());
            }
            layers.push(match map {
                disk::Mapping::Crypt(volume) => {
                    let (rx, mut tx) = std::os::unix::net::UnixStream::pair()?;
                    tx.write_all(volume.key())?;
                    drop(tx);
                    let key_fd = rx.as_raw_fd();
                    unsafe {
                        cmd.pre_exec(move || {
                            if rx.as_raw_fd() < 3
                                || libc::fcntl(rx.as_raw_fd(), libc::F_SETFD, 0) < 0
                            {
                                Err(io::Error::last_os_error())
                            } else {
                                Ok(())
                            }
                        });
                    }
                    disk::Layer::Crypt {
                        layout: volume.layout.clone(),
                        key_fd,
                    }
                }
                disk::Mapping::Lvm(m) => disk::Layer::Lvm(m.selection.clone()),
            });
            inner = parent;
            parent_size = *len;
        }
        layers.reverse();
        let view = match inner {
            Self::Volume(m) => disk::View {
                options: Default::default(),
                slots: vec![Some(slot(m))],
                layers,
            },
            Self::Array(a) => disk::View {
                options: if a.metadata.is_empty() {
                    a.options.clone()
                } else {
                    disk::Options {
                        raid: "md".into(),
                        ..Default::default()
                    }
                },
                slots: a.members.iter().map(|m| m.as_ref().map(slot)).collect(),
                layers,
            },
            Self::Raw(f) => disk::View {
                options: Default::default(),
                layers,
                slots: vec![Some(disk::Slot {
                    fd: f.as_raw_fd(),
                    size: usize::try_from(parent_size)?,
                    native: {
                        #[cfg(target_os = "linux")]
                        {
                            source::linux::sector_size(f)?
                        }
                        #[cfg(not(target_os = "linux"))]
                        {
                            512
                        }
                    },
                    format: "原始镜像".into(),
                })],
            },
            Self::Mapped(..) => return Err("逻辑卷层次无效".into()),
        };
        cmd.arg(format!("view={}", serde_json::to_string(&view)?));
        Ok(())
    }
}
fn inherit(cmd: &mut Command, file: &File) {
    let fd = file.as_raw_fd();
    unsafe {
        cmd.pre_exec(move || {
            if fd < 3 || libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
}
pub struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Process {
    pub fn spawn(cmd: &mut Command) -> Result<Self> {
        Ok(Self(cmd.spawn()?))
    }
    // Wait for a system helper without blocking cancellation. The Process guard
    // kills and reaps on all early returns, before scoped pipe readers join.
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn wait_helper(mut self) -> Result<std::process::Output> {
        fn read_pipe(pipe: Option<impl Read>) -> Result<Vec<u8>> {
            let mut bytes = Vec::new();
            if let Some(reader) = pipe {
                reader.take(8 * MIB + 1).read_to_end(&mut bytes)?;
                if bytes.len() > (8 * MIB) as usize {
                    return Err("系统工具输出超过 8 MiB".into());
                }
            }
            Ok(bytes)
        }
        std::thread::scope(move |scope| {
            let stdout = self.0.stdout.take();
            let stderr = self.0.stderr.take();
            let out = scope.spawn(move || read_pipe(stdout));
            let err = scope.spawn(move || read_pipe(stderr));
            let start = Instant::now();
            let status = loop {
                running()?;
                if let Some(status) = self.0.try_wait()? {
                    break status;
                }
                if start.elapsed() >= Duration::from_secs(120) {
                    return Err("等待系统工具超时，请检查授权和设备连接".into());
                }
                std::thread::sleep(Duration::from_millis(80));
            };
            Ok(std::process::Output {
                status,
                stdout: out.join().map_err(|_| "读取系统工具输出失败")??,
                stderr: err.join().map_err(|_| "读取系统工具错误信息失败")??,
            })
        })
    }

    pub fn output(&mut self) -> BufReader<ChildStdout> {
        BufReader::new(self.0.stdout.take().expect("stdout pipe"))
    }
    pub fn input(&mut self) -> ChildStdin {
        self.0.stdin.take().expect("stdin pipe")
    }
    pub fn finish(mut self) -> Result<()> {
        let status = self.0.wait()?;
        if !status.success() {
            let mut detail = String::new();
            if let Some(log) = self.0.stderr.take() {
                log.take(8192).read_to_string(&mut detail)?;
            }
            if detail.trim().is_empty() {
                detail = format!("引擎异常退出 {status}");
            }
            return Err(detail.trim().to_owned().into());
        }
        Ok(())
    }
    // Do not reap the PID until the monitoring thread has finished sending signals.
    pub fn monitor<T>(&mut self, work: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.monitor_with(None, work)
    }
    pub fn monitor_with<T>(
        &mut self,
        control: Option<&live::Control>,
        work: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        if available().is_some_and(|v| v < 128 * MIB) {
            return Err("可用内存不足 128 MiB，请释放内存后重试".into());
        }
        let pid = self.0.id() as i32;
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let (result, pressure) = std::thread::scope(|scope| {
            let watcher = scope.spawn(move || {
                let mut waiting = None;
                let mut paused = false;
                while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                    rx.recv_timeout(Duration::from_millis(220))
                {
                    let free = available().unwrap_or(u64::MAX);
                    if free < 128 * MIB {
                        waiting.get_or_insert_with(Instant::now);
                    } else if free >= 192 * MIB {
                        waiting = None;
                    }
                    if let Some(control) = control {
                        control.set_memory_wait(waiting.is_some());
                    } else {
                        LOW.store(waiting.is_some(), Relaxed);
                    }
                    let pressure = free < 64 * MIB
                        || waiting.is_some_and(|start| start.elapsed().as_secs() >= 15);
                    if control.map_or_else(stopped, live::Control::stopping) || pressure {
                        unsafe {
                            libc::kill(pid, libc::SIGKILL);
                        }
                        return pressure;
                    }
                    let pause = control.map_or_else(
                        || PAUSE.load(Relaxed),
                        |c| c.snapshot().status == live::Status::Paused,
                    ) || waiting.is_some();
                    if paused != pause {
                        unsafe {
                            libc::kill(pid, if pause { libc::SIGSTOP } else { libc::SIGCONT });
                        }
                        paused = pause;
                    }
                }
                if paused {
                    unsafe {
                        libc::kill(pid, libc::SIGCONT);
                    }
                }
                false
            });
            let result = work(self);
            drop(tx);
            (result, watcher.join().unwrap_or(true))
        });
        if let Some(control) = control {
            control.set_memory_wait(false);
        } else {
            LOW.store(false, Relaxed);
        }
        if pressure {
            return Err("memory".into());
        }
        if let Some(c) = control {
            if c.stopping() {
                return Err(TaskStopped.into());
            }
        } else {
            running()?
        }
        result
    }
}
pub fn send(out: &mut impl Write, v: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut *out, v)?;
    out.write_all(b"\n")?;
    Ok(())
}
pub fn json_file(action: &str, mut file: &File) -> Result<Value> {
    use std::io::Seek;
    file.rewind()?;
    let out = command(action)?.stdin(file.try_clone()?).output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}
pub fn json_input(action: &str, data: &[u8]) -> Result<Value> {
    let mut proc = Process::spawn(
        command(action)?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped()),
    )?;
    let sent = proc.input().write_all(data);
    let mut buf = vec![];
    proc.output().take(8 * MIB + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > 8 * MIB {
        // Drop kills and reaps the writer before it can block on the pipe.
        return Err("引擎返回的数据过长".into());
    }
    proc.finish()?;
    sent?;
    Ok(serde_json::from_slice(&buf)?)
}

#[test]
fn helper_wait_drains_output_and_reaps_on_stop() -> Result<()> {
    let echo = Process::spawn(Command::new("/bin/echo").arg("ok").stdout(Stdio::piped()))?;
    assert_eq!(echo.wait_helper()?.stdout, b"ok\n");
    let sleep = Process::spawn(Command::new("/bin/sleep").arg("5").stdout(Stdio::piped()))?;
    let started = Instant::now();
    request_stop();
    let result = sleep.wait_helper();
    reset_control();
    assert!(is_stopped_error(result.unwrap_err().as_ref()));
    assert!(started.elapsed() < Duration::from_secs(3));
    Ok(())
}
