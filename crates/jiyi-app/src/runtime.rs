use super::*;
pub fn live_boot() -> bool {
    fs::read_to_string("/proc/cmdline")
        .unwrap_or_default()
        .split_whitespace()
        .any(|v| {
            matches!(
                v,
                "boot=live" | "boot=casper" | "rd.live.image" | "rd.live.image=1"
            )
        })
}
#[cfg(target_os = "linux")]
pub fn disk_swap() -> Option<bool> {
    let swaps = fs::read_to_string("/proc/swaps").ok()?;
    Some(
        swaps
            .lines()
            .skip(1)
            .filter_map(|line| line.split_whitespace().next())
            .any(|path| !path.starts_with("/dev/zram")),
    )
}
// XDG 目录转入内存后，只有用户主动保存的同意记录和更新设置使用原目录。
static LOCAL_CONFIG: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();

fn config_path(xdg: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    let base = xdg
        .filter(|p| p.is_absolute())
        .or_else(|| home.filter(|p| p.is_absolute()).map(|p| p.join(".config")))?;
    Some(base.join("jiyi-recovery"))
}
fn user_config() -> Option<PathBuf> {
    config_path(
        env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        env::var_os("HOME").map(PathBuf::from),
    )
}
pub fn config() -> Result<PathBuf> {
    LOCAL_CONFIG
        .get()
        .cloned()
        .unwrap_or_else(user_config)
        .ok_or_else(|| "无法确定用户配置目录，请将 XDG_CONFIG_HOME 或 HOME 设为绝对路径。".into())
}
pub fn settings(file: &str) -> Value {
    config()
        .and_then(|dir| read_json(&dir.join(file), 65536))
        .unwrap_or_default()
}
const CONSENT_SCHEMA: &str = "org.jiyi.recovery.consent";

fn current_consent(v: &Value) -> bool {
    v["schema"] == CONSENT_SCHEMA
        && v["version"] == POLICY
        && v["sha256"] == hex(TERMS)
        && !field(v, "accepted").is_empty()
}
pub fn accepted() -> bool {
    current_consent(&settings("consent.json"))
}
pub fn accept(guided: bool) -> Result<()> {
    let dir = config()?;
    fs::create_dir_all(&dir)?;
    let previous = settings("consent.json");
    let old = current_consent(&previous) && previous["guided"] == true;
    replace_json(
        &dir.join("consent.json"),
        &json!({
            "schema": CONSENT_SCHEMA,
            "version": POLICY,
            "sha256": hex(TERMS),
            "guided": guided || old,
            "accepted": date(now())
        }),
    )
}
pub(crate) fn remove_setting(dir: &Path, name: &str) -> Result<()> {
    match fs::remove_file(dir.join(name)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("无法删除 {name}，请检查配置目录和文件权限。{e}").into()),
    }
}
pub fn clear_settings() -> Result<()> {
    let dir = config()?;
    for name in ["updates.json", "consent.json"] {
        remove_setting(&dir, name)?;
    }
    match fs::remove_dir(dir) {
        Err(e)
            if !matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Err(e.into())
        }
        _ => Ok(()),
    }
}
static VOLATILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
/// 桌面退出时即使核验线程还在运行，也能随工作区一起清理暂存包。
pub(crate) fn update_dir() -> Result<PathBuf> {
    VOLATILE
        .get()
        .map_or_else(ram_dir, |base| private_dir(base, "update"))
}
pub fn persistent(dir: &Path) -> Result<()> {
    if VOLATILE.get().is_some_and(|base| dir.starts_with(base)) {
        return Err("临时工作区退出时将被清理，请选择其他位置。".into());
    }
    Ok(())
}
pub struct Workspace(Option<PathBuf>);
impl Workspace {
    /// 在图形后端和工作线程启动前安装临时目录，退出时由所有者清理。
    pub fn new(live: bool) -> Result<Self> {
        #[cfg(target_os = "linux")]
        {
            let path = ram_dir()?;
            let workspace = Self(Some(path.clone()));
            let _ = VOLATILE.set(path.canonicalize()?);
            if !live {
                LOCAL_CONFIG.get_or_init(user_config);
            }
            for key in ["CONFIG", "CACHE", "DATA", "STATE"] {
                let dir = path.join(key.to_lowercase());
                fs::create_dir(&dir)?;
                env::set_var(format!("XDG_{key}_HOME"), dir);
            }
            for key in ["TMPDIR", "TMP", "TEMP"] {
                env::set_var(key, &path)
            }
            env::set_var("XCOMPOSECACHE", path.join("cache"));
            env::set_var("GSETTINGS_BACKEND", "memory");
            env::set_var("GIO_USE_VFS", "local");
            env::set_var("MESA_SHADER_CACHE_DISABLE", "true");
            env::set_var("__GL_SHADER_DISK_CACHE", "0");
            Ok(workspace)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = live;
            Ok(Self(None))
        }
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = fs::remove_dir_all(p);
        }
    }
}
#[cfg(not(target_os = "linux"))]
pub fn disk_swap() -> Option<bool> {
    None
}
#[cfg(not(target_os = "linux"))]
pub fn ram_dir() -> Result<PathBuf> {
    Err("内存模式需要 Linux 的 tmpfs 或 ramfs 工作区".into())
}
#[cfg(target_os = "linux")]
pub fn ram_bases() -> impl Iterator<Item = PathBuf> {
    let uid = unsafe { libc::getuid() };
    let user = PathBuf::from(format!("/run/user/{uid}"));
    [user, PathBuf::from("/dev/shm"), PathBuf::from("/tmp")]
        .into_iter()
        .filter(move |base| {
            use std::os::unix::ffi::OsStrExt;
            let Ok(metadata) = base.symlink_metadata() else {
                return false;
            };
            let trusted = metadata.uid() == uid && metadata.mode() & 0o022 == 0;
            let shared = metadata.uid() == 0 && metadata.mode() & 0o1000 != 0;
            if !metadata.is_dir() || !(trusted || shared) {
                return false;
            }
            let Ok(path) = std::ffi::CString::new(base.as_os_str().as_bytes()) else {
                return false;
            };
            let mut info: libc::statfs = unsafe { std::mem::zeroed() };
            (unsafe { libc::statfs(path.as_ptr(), &mut info) == 0 })
                && matches!(info.f_type as u64, 0x01021994 | 0x858458f6)
        })
}
#[cfg(target_os = "linux")]
pub fn ram_dir() -> Result<PathBuf> {
    for base in ram_bases() {
        if let Ok(dir) = private_dir(&base, "jiyi") {
            return Ok(dir);
        }
    }
    Err("需要可写的 tmpfs 或 ramfs 内存工作区".into())
}
pub use jiyi_core::memory::{available, budget};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consent_requires_current_terms_and_an_acceptance_date() {
        let mut v = json!({"version": POLICY, "sha256": hex(TERMS), "accepted": date(now())});
        assert!(!current_consent(&v));
        v["schema"] = json!(CONSENT_SCHEMA);
        assert!(current_consent(&v));
        for old in ["1", "2"] {
            v["version"] = json!(old);
            assert!(!current_consent(&v));
        }
        v["version"] = json!(POLICY);
        v["sha256"] = json!(hex("old"));
        assert!(!current_consent(&v));
        v["sha256"] = json!(hex(TERMS));
        v["accepted"] = json!(false);
        assert!(!current_consent(&v));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn desktop_workspace_is_volatile() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        // 每次启动只创建一次工作区。分进程验证两种启动方式，避免更改其他测试的环境。
        let Ok(mode) = env::var("JIYI_TEST_WORKSPACE_MODE") else {
            let base = ram_dir()?;
            for mode in ["installed", "live"] {
                let result = Command::new(env::current_exe()?)
                    .args(["--exact", "runtime::tests::desktop_workspace_is_volatile"])
                    .env("JIYI_TEST_WORKSPACE_MODE", mode)
                    .env("XDG_CONFIG_HOME", &base)
                    .status()?;
                assert!(result.success(), "{mode}");
            }
            assert_eq!(fs::read_dir(&base)?.count(), 0);
            fs::remove_dir(base)?;
            return Ok(());
        };
        let live = mode == "live";
        let original = config()?;
        let workspace = Workspace::new(live)?;
        let dir = workspace.0.as_ref().unwrap().clone();
        assert_eq!(fs::metadata(&dir)?.permissions().mode() & 0o777, 0o700);
        assert_eq!(env::temp_dir(), dir);
        for key in [
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "XCOMPOSECACHE",
        ] {
            let redirected = PathBuf::from(env::var_os(key).unwrap());
            assert!(redirected.is_dir() && redirected.starts_with(&dir), "{key}");
        }
        assert_eq!(config()?.starts_with(&dir), live);
        assert!(!accepted());
        assert!(settings("updates.json").is_null());
        assert!(update_dir()?.starts_with(&dir));
        assert!(persistent(&dir.canonicalize()?).is_err());
        drop(workspace);
        assert!(!dir.exists());
        assert!(!original.exists());
        if !live {
            assert!(!update::automatic());
            let file = original.join("updates.json");
            fs::create_dir(&original)?;
            for record in [
                json!({"repo":"other/project", "automatic":true}),
                json!({"schema":1, "repo":"other/project", "automatic":true}),
                json!({"schema":2, "automatic":true}),
            ] {
                replace_json(&file, &record)?;
                assert!(!update::automatic());
                assert_eq!(settings("updates.json"), record);
            }
            update::store(true)?;
            assert!(update::automatic());
            assert_eq!(
                settings("updates.json"),
                json!({"schema":1,"automatic":true})
            );
            update::store(false)?;
            assert!(!update::automatic() && !file.exists());
            fs::remove_dir(original)?;
        }
        Ok(())
    }

    #[test]
    fn config_requires_an_absolute_base() {
        assert_eq!(
            config_path(Some("/config".into()), None),
            Some(PathBuf::from("/config/jiyi-recovery"))
        );
        for xdg in [None, Some(PathBuf::new()), Some("relative".into())] {
            assert_eq!(
                config_path(xdg.clone(), Some("/user".into())),
                Some(PathBuf::from("/user/.config/jiyi-recovery"))
            );
            for home in [None, Some(PathBuf::new()), Some("relative".into())] {
                assert!(config_path(xdg.clone(), home).is_none());
            }
        }
    }

    #[test]
    fn clearing_a_setting_only_ignores_missing_files() -> Result<()> {
        let dir = private_dir(&env::temp_dir(), "jiyi-settings-test")?;
        let name = "updates.json";
        fs::write(dir.join(name), b"{}")?;
        remove_setting(&dir, name)?;
        remove_setting(&dir, name)?;
        fs::create_dir(dir.join(name))?;
        assert!(remove_setting(&dir, name).is_err());
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
