//! Updates are explicitly opted in. Verify against the installed public key
//! before inspecting package metadata. Recheck in a private system directory before install.
use super::*;
#[path = "../../../packaging/deb.rs"]
mod deb;
use deb::{deb_filename, deb_version, Architecture};

pub const PROJECT: &str = env!("CARGO_PKG_REPOSITORY");
pub const RELEASES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases");
pub const ISSUES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/issues");
const API: &str = "https://api.github.com/repos/backkomtom/jiyi-recovery/releases";
pub const INSTALLED_KEY: &str = "/usr/lib/jiyi-recovery/release-public.pem";
const PACKAGE_LIMIT: u64 = 32 * MIB;

// pkexec forwards these helper exit codes to the desktop process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerificationError {
    Signature = 41,
    Digest = 42,
    // Metadata warning only. Never used as an installer exit code.
    KeyMismatch,
}

impl std::fmt::Display for VerificationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Signature => "发布签名验证失败，已停止更新。可能已换钥或文件有误、被篡改。请到官方仓库查看公告并下载新版。经独立渠道核实公钥指纹、验签和核对摘要后，保存会话并退出，再覆盖安装。",
            Self::KeyMismatch => "新版发布公钥与本机不符或无法读取，已停止更新。请到官方仓库查看换钥公告并下载新版。经独立渠道核实新公钥指纹、验签和核对摘要后，保存会话并退出，再覆盖安装。",
            Self::Digest => "安装包与已签名的清单不符，已停止更新。请从 GitHub 重新下载同一版本的安装包、清单和签名并核验。",
        })
    }
}
impl std::error::Error for VerificationError {}

fn verification_result<T>(result: Result<T>, fallback: &'static str) -> Result<T> {
    result.map_err(|e| {
        if e.is::<VerificationError>() {
            e
        } else {
            fallback.into()
        }
    })
}

fn host_package(arch: &str, little_endian: bool, dpkg_name: &str) -> Option<Architecture> {
    let machine = match (arch, little_endian) {
        ("x86_64" | "aarch64" | "loongarch64", true) => arch,
        ("mips64", true) => "mips64el",
        ("mips64", false) => "mips64",
        _ => return None,
    };
    Architecture::parse(dpkg_name).filter(|a| a.machine == machine && a.name == dpkg_name)
}

fn native_package() -> Result<Architecture> {
    let output = Command::new("/usr/bin/dpkg")
        .arg("--print-architecture")
        .output()?;
    if !output.status.success() {
        return Err("无法读取本机软件包架构".into());
    }
    host_package(
        env::consts::ARCH,
        cfg!(target_endian = "little"),
        std::str::from_utf8(&output.stdout)?.trim(),
    )
    .ok_or_else(|| "本机软件包架构与当前程序不匹配".into())
}

/// Only an explicit opt-in to this fixed channel may trigger a startup request.
fn opt_in() -> Value {
    json!({"schema": 1, "automatic": true})
}

pub fn automatic() -> bool {
    settings("updates.json") == opt_in()
}

pub fn store(automatic: bool) -> Result<()> {
    let dir = config()?;
    if !automatic {
        return remove_setting(&dir, "updates.json");
    }
    fs::create_dir_all(&dir)?;
    replace_json(&dir.join("updates.json"), &opt_in())
}

/// Accept the same spelling as the release tags and package builder. A package
/// from another tag must never become a candidate by its filename alone.
fn package_version(tag: &str, allow_prerelease: bool) -> Option<String> {
    let version = tag.strip_prefix('v')?;
    let decimal = |v: &str| v.parse::<u64>().is_ok_and(|n| n.to_string() == v);
    let (base, suffix) = match version.split_once("-Beta-") {
        Some((base, n)) if allow_prerelease && n != "0" && decimal(n) => {
            (base, format!("~beta{n}"))
        }
        Some(_) => return None,
        None => (version, String::new()),
    };
    if base.split('.').count() != 3 || !base.split('.').all(decimal) {
        return None;
    }
    Some(format!("{base}{suffix}-1"))
}

fn compare_versions(candidate: &str, operator: &str, reference: &str) -> Result<bool> {
    let status = Command::new("/usr/bin/dpkg")
        .args(["--compare-versions", candidate, operator, reference])
        .status()?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err("无法比较安装包版本，请检查发布附件及 dpkg".into()),
    }
}
fn capture(cmd: &mut Command, max: u64) -> Result<Vec<u8>> {
    let mut p = engine::Process::spawn(cmd.stdout(Stdio::piped()).stderr(Stdio::null()))?;
    let mut data = vec![];
    p.output().take(max + 1).read_to_end(&mut data)?;
    if data.len() as u64 > max {
        return Err("更新文件超过大小上限".into());
    }
    p.finish()?;
    Ok(data)
}
enum Request {
    Releases { include_beta: bool },
    Asset(u64),
}

fn fetch(request: Request, limit: u64) -> Result<Vec<u8>> {
    let suffix = match request {
        Request::Asset(id) => format!("/assets/{id}"),
        Request::Releases { include_beta: true } => "?per_page=10".to_owned(),
        Request::Releases {
            include_beta: false,
        } => "/latest".to_owned(),
    };
    let url = format!("{API}{suffix}");
    let asset = matches!(request, Request::Asset(_));
    let mime = if asset {
        "Accept: application/octet-stream"
    } else {
        "Accept: application/vnd.github+json"
    };
    capture(
        Command::new("/usr/bin/curl").args([
            "-q",
            "-fsSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "4",
            "--connect-timeout",
            "6",
            "--max-time",
            if asset { "120" } else { "12" },
            "-H",
            mime,
            "-A",
            concat!("jiyi-recovery/", env!("CARGO_PKG_VERSION")),
            &url,
        ]),
        limit,
    )
    .map_err(|_| match request {
        Request::Releases { .. } => {
            "无法读取 GitHub Releases。请检查网络连接、仓库是否可访问，或稍后重试。".into()
        }
        Request::Asset(_) => "下载未完成，请检查网络或重新检查更新。".into(),
    })
}
fn bytes(path: &Path, max: u64) -> Result<Vec<u8>> {
    let mut v = vec![];
    regular(path)?.take(max + 1).read_to_end(&mut v)?;
    if v.is_empty() || v.len() as u64 > max {
        return Err("更新文件大小无效".into());
    }
    Ok(v)
}
pub struct Stage {
    folder: PathBuf,
    deb: PathBuf,
    expected: String,
    pub version: String,
    beta: bool,
    single_package: bool,
}

#[derive(Debug)]
pub enum InstallOutcome {
    Installed,
    InstalledWithWarning(String),
}

#[derive(Debug)]
pub struct InstallFailure {
    pub summary: &'static str,
    pub detail: String,
}

impl std::fmt::Display for InstallFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.summary)
    }
}
impl std::error::Error for InstallFailure {}

// APT can fail in a post-install hook after dpkg has configured the package.
// Check the package database, since the running desktop still has its old version.
fn package_status() -> Result<String> {
    let output = capture(
        Command::new("/usr/bin/dpkg-query").args([
            "-W",
            "-f=${Status} ${Version} ${X-Jiyi-Channel} ${Architecture}",
            "jiyi-recovery",
        ]),
        4096,
    )?;
    Ok(String::from_utf8(output)?)
}

fn configured_package(status: &str) -> Option<(&str, &str)> {
    let fields: Vec<_> = status.split_ascii_whitespace().collect();
    match fields.as_slice() {
        ["install" | "hold", "ok", "installed", version, "1", target] => Some((version, target)),
        _ => None,
    }
}

fn installer(executable: &str) -> Command {
    let mut cmd = Command::new(executable);
    cmd.env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    cmd
}

// APT checks the entire installed set even for a local upgrade. Only recognize
// a pre-existing failure in other packages, never an error from an install attempt.
fn unrelated_dependencies(check: &std::process::Output) -> bool {
    let report = String::from_utf8_lossy(&check.stdout);
    let errors = String::from_utf8_lossy(&check.stderr);
    check.status.code() == Some(100)
        && errors.contains("E: Unmet dependencies")
        && report.contains("The following packages have unmet dependencies:")
        && report.contains(" : Depends: ")
        && !report.contains("jiyi-recovery")
        && !errors.contains("jiyi-recovery")
}

fn single_package_allowed(deb: &Path) -> Result<bool> {
    let check = engine::Process::spawn(
        installer("/usr/bin/apt-get")
            .args(["-s", "check"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?
    .wait_helper()?;
    if !unrelated_dependencies(&check) {
        return Ok(false);
    }
    let status = package_status()?;
    if !status.starts_with("install ")
        || !configured_package(&status).is_some_and(|(installed, _)| installed == deb_version())
    {
        return Ok(false);
    }
    // Compare both records using dpkg's field formatter, including architecture
    // and negative relationships. A changed dependency set needs APT's resolver.
    const FORMAT: &str = concat!(
        "--showformat=${Architecture}\n${Depends}\n${Pre-Depends}\n${Recommends}\n",
        "${Conflicts}\n${Breaks}\n${Replaces}\n${Provides}\n${Multi-Arch}\n${Essential}",
    );
    let installed = capture(
        Command::new("/usr/bin/dpkg-query").args(["--show", FORMAT, "jiyi-recovery"]),
        65536,
    )?;
    let candidate = capture(
        Command::new("/usr/bin/dpkg-deb")
            .args(["--show", FORMAT])
            .arg(deb),
        65536,
    )?;
    Ok(!installed.is_empty() && candidate == installed)
}

// Drain while writing the package to stdin. Retain only the final diagnostics,
// even if the system installer emits more than a pipe buffer of warnings.
fn diagnostic_tail(mut reader: impl Read) -> io::Result<String> {
    let mut tail = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        tail.extend_from_slice(&chunk[..n]);
        tail.drain(..tail.len().saturating_sub(chunk.len()));
    }
    let text = String::from_utf8_lossy(&tail);
    let lines = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>();
    let message = lines.join(" · ");
    let start = message
        .char_indices()
        .rev()
        .nth(699)
        .map_or(0, |(offset, _)| offset);
    Ok(message[start..].to_owned())
}

fn install_result(
    status: std::process::ExitStatus,
    sent: io::Result<()>,
    diagnostic: String,
    installed: bool,
) -> Result<InstallOutcome> {
    match status.code() {
        Some(code) if code == VerificationError::Signature as i32 => {
            return Err(VerificationError::Signature.into())
        }
        Some(code) if code == VerificationError::Digest as i32 => {
            return Err(VerificationError::Digest.into())
        }
        Some(126) => return Err("已取消安装授权。".into()),
        Some(127) => return Err("系统未授予安装权限，请检查桌面认证代理。".into()),
        _ => {}
    }
    let raw = match &sent {
        Ok(()) => format!("{status} {diagnostic}"),
        Err(error) => format!("{status} {error} {diagnostic}"),
    };
    if installed && sent.is_ok() {
        return Ok(if status.success() {
            InstallOutcome::Installed
        } else {
            InstallOutcome::InstalledWithWarning(raw)
        });
    }
    let summary = if sent.is_err() {
        "安装助手未完整接收更新文件，请重新检查更新。"
    } else if status.success() {
        "安装程序已退出，但未能确认目标版本已配置完成。请用 dpkg-query 核对安装状态。"
    } else if diagnostic.contains("Could not get lock") || diagnostic.contains("is locked by") {
        "系统包管理器正忙，请等待其他安装或更新完成后重试。"
    } else if diagnostic.contains("No space left") || diagnostic.contains("enough free space") {
        "系统安装空间不足，请检查系统分区和 /run 的剩余空间。"
    } else if diagnostic
        .to_ascii_lowercase()
        .contains("unmet dependencies")
        || diagnostic.contains("not installable")
        || diagnostic.contains("dependency problems")
    {
        "系统有未满足的软件包依赖。请运行 apt-get -s check 查看涉及的软件包，或开启原始异常信息后重试。"
    } else if diagnostic.contains("单包更新条件已变化") {
        "单包更新条件已变化，请重新检查更新。"
    } else {
        "未能确认新版安装完成。请查看系统包管理器日志，或开启原始异常信息后重试。"
    };
    Err(InstallFailure {
        summary,
        detail: raw,
    }
    .into())
}
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}
fn verify_package(meta: &str, name: &str, arch: &str, expected: &str) -> Result<()> {
    let fields: HashMap<_, _> = meta.lines().filter_map(|s| s.split_once(": ")).collect();
    let target = fields.get("Architecture").copied().unwrap_or_default();
    let supported = target == arch
        || target == "all"
            && fields
                .get("X-Jiyi-Architectures")
                .is_some_and(|v| v.split_whitespace().any(|a| a == arch));
    if fields.get("Package") != Some(&"jiyi-recovery")
        || fields.get("X-Jiyi-Channel") != Some(&"1")
        || !supported
        || fields.get("Version") != Some(&expected)
        || name != deb_filename(expected, target)
    {
        return Err("安装包与当前发布通道、版本或本机架构不匹配。".into());
    }
    Ok(())
}

impl Stage {
    pub fn single_package(&self) -> bool {
        self.single_package
    }

    fn new(
        name: &str,
        display_version: &str,
        beta: bool,
        data: Vec<u8>,
        sums: Vec<u8>,
        sig: Vec<u8>,
    ) -> Result<Self> {
        let mut stage = Self::verify_in(name, display_version, beta, data, sums, sig, update_dir)?;
        stage.single_package = single_package_allowed(&stage.deb).unwrap_or(false);
        Ok(stage)
    }
    fn verify_in(
        name: &str,
        display_version: &str,
        beta: bool,
        data: Vec<u8>,
        sums: Vec<u8>,
        sig: Vec<u8>,
        directory: impl FnOnce() -> Result<PathBuf>,
    ) -> Result<Self> {
        if !name.starts_with("jiyi-recovery_")
            || !name.ends_with(".deb")
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err("安装包名称无效".into());
        }
        // Derive the exact DEB version from the selected tag at every verification stage.
        let expected = package_version(&format!("v{display_version}"), beta)
            .ok_or("发布版本无效或未选择 Beta 版本")?;
        let folder = directory()?;
        let stage = Self {
            deb: folder.join(name),
            expected,
            folder,
            version: display_version.to_owned(),
            beta,
            single_package: false,
        };
        let list = stage.folder.join("SHA256SUMS");
        let signature = stage.folder.join("SHA256SUMS.sig");
        fs::write(&list, &sums)?;
        fs::write(&signature, sig)?;
        let key = Path::new(INSTALLED_KEY);
        let valid = Command::new("/usr/bin/openssl")
            .args(["dgst", "-sha256", "-verify"])
            .arg(key)
            .arg("-signature")
            .arg(signature)
            .arg(list)
            .output()?;
        if !valid.status.success() {
            return Err(VerificationError::Signature.into());
        }
        let mut records = HashMap::new();
        for line in std::str::from_utf8(&sums)?.lines() {
            let (d, n) = line.split_once("  ").ok_or("更新清单格式错误")?;
            if !valid_hash(d) || records.insert(n, d).is_some() {
                return Err("清单中存在无效或重复条目".into());
            }
        }
        let sha = hex(&data);
        if records.get(name).copied() != Some(sha.as_str()) {
            return Err(VerificationError::Digest.into());
        }
        fs::write(&stage.deb, data)?;
        if hex(bytes(&stage.deb, PACKAGE_LIMIT)?) != sha {
            return Err(VerificationError::Digest.into());
        }
        let meta = String::from_utf8(capture(
            Command::new("/usr/bin/dpkg-deb")
                .arg("--field")
                .arg(&stage.deb)
                .args([
                    "Package",
                    "Version",
                    "Architecture",
                    "X-Jiyi-Channel",
                    "X-Jiyi-Architectures",
                ]),
            65536,
        )?)?;
        verify_package(&meta, name, native_package()?.name, &stage.expected)?;
        if !compare_versions(&stage.expected, "gt", &deb_version())? {
            return Err("安装包版本须高于当前版本。".into());
        }
        Ok(stage)
    }
    /// Installation only accepts a stage created by Release::download. Rebuild a
    /// fresh verified copy before handing the package to the system installer.
    fn reverify(&self) -> Result<Self> {
        Self::verify_in(
            self.deb
                .file_name()
                .and_then(|v| v.to_str())
                .ok_or("安装包名称无效")?,
            &self.version,
            self.beta,
            bytes(&self.deb, PACKAGE_LIMIT)?,
            bytes(&self.folder.join("SHA256SUMS"), MIB)?,
            bytes(&self.folder.join("SHA256SUMS.sig"), 8192)?,
            update_dir,
        )
    }
    pub fn install(self) -> Result<InstallOutcome> {
        let single_package = self.single_package;
        let fresh = verification_result(self.reverify(), "更新副本复核失败，请重新检查更新。")?;
        drop(self);
        // pkexec inherits stdin. Pass bounded bytes, never a user-owned
        // pathname that APT would need to reopen after authorization.
        let name = fresh
            .deb
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("安装包名称无效")?;
        let data = bytes(&fresh.deb, PACKAGE_LIMIT)?;
        let sums = bytes(&fresh.folder.join("SHA256SUMS"), MIB)?;
        let sig = bytes(&fresh.folder.join("SHA256SUMS.sig"), 8192)?;
        let mut command = Command::new("/usr/bin/pkexec");
        command.args([
            "--disable-internal-agent",
            "/usr/lib/jiyi-recovery/jiyi-recover",
            if fresh.beta {
                "--install-beta-update"
            } else {
                "--install-update"
            },
        ]);
        if single_package {
            command.arg("--single-package");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| "无法启动系统安装授权，请检查 pkexec 及其执行权限。")?;
        let mut pipe = child.stdin.take().ok_or("无法向安装助手发送更新包。")?;
        let stderr = child.stderr.take().ok_or("无法读取安装助手的错误信息。")?;
        let (sent, diagnostic) = std::thread::scope(|scope| {
            let reader = scope.spawn(move || diagnostic_tail(stderr));
            let sent = [
                name.as_bytes(),
                fresh.version.as_bytes(),
                &data,
                &sums,
                &sig,
            ]
            .into_iter()
            .try_for_each(|field| {
                pipe.write_all(&(field.len() as u64).to_le_bytes())?;
                pipe.write_all(field)
            });
            drop(pipe);
            (
                sent,
                reader
                    .join()
                    .ok()
                    .and_then(io::Result::ok)
                    .unwrap_or_default(),
            )
        });
        let status = child.wait()?;
        let installed = package_status().is_ok_and(|record| {
            configured_package(&record).is_some_and(|(version, arch)| {
                version == fresh.expected && deb_filename(version, arch) == name
            })
        });
        install_result(status, sent, diagnostic, installed)
    }
}

fn read_field(input: &mut impl Read, max: u64) -> Result<Vec<u8>> {
    let mut header = [0; 8];
    input.read_exact(&mut header)?;
    let len = u64::from_le_bytes(header);
    if len == 0 || len > max {
        return Err("更新数据长度无效".into());
    }
    let mut data = vec![0; len as usize];
    input.read_exact(&mut data)?;
    Ok(data)
}

/// The installed CLI runs this action only after system authorization.
/// Repeat every check on a root-owned, private snapshot, including the
/// signed manifest and the installed version, before starting the installer.
pub fn install_authorized(beta: bool, single_package: bool) -> Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        return Err("安装更新需要系统授权".into());
    }
    let mut input = io::stdin().lock();
    let name = String::from_utf8(read_field(&mut input, 255)?)?;
    let version = String::from_utf8(read_field(&mut input, 128)?)?;
    let stage = Stage::verify_in(
        &name,
        &version,
        beta,
        read_field(&mut input, PACKAGE_LIMIT)?,
        read_field(&mut input, MIB)?,
        read_field(&mut input, 8192)?,
        || private_dir(Path::new("/run"), "jiyi-update"),
    )?;
    if single_package {
        if !single_package_allowed(&stage.deb)? {
            return Err("单包更新条件已变化，请重新检查更新。".into());
        }
        for simulate in [true, false] {
            let mut dpkg = installer("/usr/bin/dpkg");
            if simulate {
                dpkg.arg("--no-act");
            }
            let status = dpkg
                .args(["--refuse-downgrade", "--refuse-hold", "--install"])
                .arg(&stage.deb)
                .stdout(io::stderr())
                .status()?;
            if !status.success() {
                return Err(format!("dpkg 返回 {status}").into());
            }
        }
        return Ok(());
    }
    // APT writes the names of broken packages to stdout and the summary to stderr.
    let status = installer("/usr/bin/apt-get")
        .args([
            "install",
            "--no-remove",
            "-y",
            "-o",
            "DPkg::Lock::Timeout=15",
        ])
        .arg(&stage.deb)
        .stdout(io::stderr())
        .status()?;
    if !status.success() {
        return Err(format!("APT 安装进程返回 {status}").into());
    }
    Ok(())
}

struct Asset {
    id: u64,
    size: u64,
}

impl Asset {
    fn lookup(assets: &[Value], name: &str, cap: u64) -> Result<Self> {
        let mut matches = assets.iter().filter(|row| row["name"] == name);
        let row = matches
            .next()
            .ok_or("发布中缺少签名清单或安装包，请稍后重试。")?;
        let id = number(row, "id");
        let size = number(row, "size");
        if matches.next().is_some() || id == 0 || size == 0 || size > cap {
            return Err("发布附件重复、无效或超出大小限制。".into());
        }
        Ok(Self { id, size })
    }

    fn fetch(&self) -> Result<Vec<u8>> {
        let data = fetch(Request::Asset(self.id), self.size)?;
        if data.len() as u64 != self.size {
            return Err("下载的附件长度与发布记录不符，请重新检查更新。".into());
        }
        Ok(data)
    }
}

pub struct Release {
    pub version: String,
    beta: bool,
    name: String,
    package: Asset,
    sums: Asset,
    signature: Asset,
}

impl Release {
    pub fn size(&self) -> u64 {
        self.package.size
    }

    pub fn download(&self) -> Result<Stage> {
        let sums = self.sums.fetch()?;
        let signature = self.signature.fetch()?;
        let package = self.package.fetch()?;
        verification_result(
            Stage::new(
                &self.name,
                &self.version,
                self.beta,
                package,
                sums,
                signature,
            ),
            "更新核验未通过，请检查发布文件及系统环境。",
        )
    }
}

/// The check requests only metadata. Downloading the matched assets requires
/// a separate action, even when automatic startup checks are enabled.
pub fn online(include_beta: bool) -> Result<Option<Release>> {
    let arch = native_package()
        .map_err(|_| "无法识别本机软件包架构，请检查 dpkg。")?
        .name;
    let running = deb_version();
    if let Ok(record) = package_status() {
        if let Some((installed, _)) = configured_package(&record) {
            if compare_versions(installed, "gt", &running)? {
                return Err("本机已安装更高版本，请退出并重新打开辑佚。".into());
            }
        }
    }
    let v: Value = serde_json::from_slice(&fetch(Request::Releases { include_beta }, 4 * MIB)?)
        .map_err(|_| "无法解析 GitHub 发布记录，请稍后重试。")?;
    best_release(
        release_records(&v, include_beta)?,
        arch,
        &running,
        include_beta,
        compare_versions,
    )
}

fn release_records(response: &Value, allow_prerelease: bool) -> Result<&[Value]> {
    let invalid = "GitHub 返回的发布记录无效，请稍后重试。";
    let records = if allow_prerelease {
        response.as_array().ok_or(invalid)?.as_slice()
    } else {
        std::slice::from_ref(response)
    };
    if records.is_empty() {
        return Err("仓库尚未发布可用版本，请稍后重试。".into());
    }
    if records.iter().any(|r| {
        field(r, "tag_name").is_empty()
            || !r["assets"].is_array()
            || !r["draft"].is_boolean()
            || !r["prerelease"].is_boolean()
    }) {
        return Err(invalid.into());
    }
    Ok(records)
}

// The GitHub digest can warn about a rotation, never authorize a key.
// Older releases without this metadata still require the installed key at verification.
fn check_published_key(assets: &[Value], installed: Option<&str>) -> Result<()> {
    for key in assets
        .iter()
        .filter(|asset| asset["name"] == "release-public.pem")
    {
        if let Some(digest) = field(key, "digest").strip_prefix("sha256:") {
            if valid_hash(digest) && installed != Some(digest) {
                return Err(VerificationError::KeyMismatch.into());
            }
        }
    }
    Ok(())
}

fn best_release(
    releases: &[Value],
    arch: &str,
    installed: &str,
    allow_prerelease: bool,
    compare: impl Fn(&str, &str, &str) -> Result<bool>,
) -> Result<Option<Release>> {
    let mut best = None;
    let mut version = installed.to_owned();
    let mut generic = false;
    for release in releases {
        if release["draft"] == true {
            continue;
        }
        let tag = field(release, "tag_name");
        let Some(candidate) = package_version(tag, allow_prerelease) else {
            continue;
        };
        // A prerelease with a stable-looking tag is not a recognized Beta.
        if release["prerelease"] == true && !candidate.contains('~') {
            continue;
        }
        let Some(assets) = release["assets"].as_array() else {
            continue;
        };
        let native_name = deb_filename(&candidate, arch);
        let generic_name = deb_filename(&candidate, "all");
        let native = assets.iter().any(|asset| asset["name"] == native_name);
        let name = if native {
            native_name
        } else if assets.iter().any(|asset| asset["name"] == generic_name) {
            generic_name
        } else {
            continue;
        };
        // Prefer the native build only over an already-selected generic build of
        // the same version; never upgrade to the installed version itself.
        let operator = if generic && native { "ge" } else { "gt" };
        if compare(&candidate, operator, &version)? {
            version = candidate;
            best = Some((assets.as_slice(), name, tag));
            generic = !native;
        }
    }
    let Some((assets, name, tag)) = best else {
        return Ok(None);
    };
    let installed_key = fs::read(INSTALLED_KEY).ok().map(hex);
    check_published_key(assets, installed_key.as_deref())?;
    Ok(Some(Release {
        version: tag.trim_start_matches('v').to_owned(),
        beta: version.contains('~'),
        package: Asset::lookup(assets, &name, PACKAGE_LIMIT)?,
        sums: Asset::lookup(assets, "SHA256SUMS", MIB)?,
        signature: Asset::lookup(assets, "SHA256SUMS.sig", 8192)?,
        name,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, package: &str) -> Value {
        json!({"tag_name":tag,"assets":[
            {"id":1,"size":64,"name":package},
            {"id":2,"size":128,"name":"SHA256SUMS"},
            {"id":3,"size":256,"name":"SHA256SUMS.sig"}
        ]})
    }

    #[test]
    fn key_change_stops_only_the_selected_update() -> Result<()> {
        let fingerprint = hex(b"test key");
        let mut key = json!({"name": "release-public.pem"});
        check_published_key(std::slice::from_ref(&key), None)?;
        key["digest"] = json!(format!("sha256:{fingerprint}"));
        check_published_key(std::slice::from_ref(&key), Some(&fingerprint))?;
        let err = check_published_key(std::slice::from_ref(&key), Some(&hex(b"old"))).unwrap_err();
        assert_eq!(err.downcast_ref(), Some(&VerificationError::KeyMismatch));
        let mut old = release("v1.0.0", "jiyi-recovery_1.0.0-1_amd64.deb");
        old["assets"].as_array_mut().unwrap().push(key);
        let mut releases = [old, release("v2.0.0", "jiyi-recovery_2.0.0-1_amd64.deb")];
        let select =
            |rows: &[Value]| best_release(rows, "amd64", "0.1.0-1", false, |a, _, b| Ok(a > b));
        assert_eq!(select(&releases)?.unwrap().version, "2.0.0");
        releases[1]["assets"] = json!([{"name":"jiyi-recovery_2.0.0-1_arm64.deb"}]);
        let error = select(&releases).err().unwrap();
        assert_eq!(error.downcast_ref(), Some(&VerificationError::KeyMismatch));
        Ok(())
    }

    #[test]
    fn update_chooses_highest_compatible_version_and_native_tiebreaker() -> Result<()> {
        let mut releases = [
            release("v1.2.0", "jiyi-recovery_1.2.0-1_amd64.deb"),
            release("v1.10.0", "jiyi-recovery_1.10.0-1_all.deb"),
            release("v1.10.0", "jiyi-recovery_1.10.0-1_amd64.deb"),
            release("v2.0.0-Beta-2", "jiyi-recovery_2.0.0.beta2-1_amd64.deb"),
            release("v3.0.0", "jiyi-recovery_3.0.0-1_amd64.deb"),
            release("v9.0.0", "jiyi-recovery_9.0.0-1_arm64.deb"),
            release("v9.0.0", "jiyi-recovery_9.0.0-1_amd64.deb"),
        ];
        releases[3]["prerelease"] = json!(true);
        releases[4]["prerelease"] = json!(true);
        releases[6]["draft"] = json!(true);
        // 即使构建主机没有 dpkg，也按 Debian 的已知版本顺序验证选择逻辑。
        let ranks = ["1.2.0-1", "1.10.0-1", "2.0.0~beta2-1", "3.0.0-1"];
        let cmp = |a: &str, op: &str, b: &str| {
            let rank = |v: &str| ranks.iter().position(|&item| item == v).unwrap();
            Ok(match op {
                "gt" => rank(a) > rank(b),
                "ge" => rank(a) >= rank(b),
                _ => unreachable!(),
            })
        };
        let chosen = best_release(&releases, "amd64", ranks[0], false, cmp)?.unwrap();
        assert!(!chosen.beta);
        assert_eq!(chosen.name, "jiyi-recovery_1.10.0-1_amd64.deb");
        assert!(best_release(&releases, "amd64", ranks[1], false, cmp)?.is_none());
        // A release containing both native and `_all` assets of the installed
        // version must not be offered as an update.
        assert!(best_release(&releases[..3], "amd64", ranks[1], false, cmp)?.is_none());
        let beta = best_release(&releases, "amd64", ranks[0], true, cmp)?.unwrap();
        assert!(beta.beta);
        assert!(best_release(&releases, "amd64", ranks[2], true, cmp)?.is_none());
        assert_eq!(beta.name, "jiyi-recovery_2.0.0.beta2-1_amd64.deb");
        assert_eq!(beta.version, "2.0.0-Beta-2");
        assert_eq!(beta.size(), 64);
        let generic = best_release(&releases[..2], "amd64", ranks[0], false, cmp)?.unwrap();
        assert_eq!(generic.name, "jiyi-recovery_1.10.0-1_all.deb");
        Ok(())
    }

    #[test]
    fn beta_stage_requires_opt_in_and_preserves_signature_failure() -> Result<()> {
        let name = "jiyi-recovery_2.0.0.beta2-1_amd64.deb";
        let verify = |beta, dir: &Path| {
            Stage::verify_in(
                name,
                "2.0.0-Beta-2",
                beta,
                vec![1],
                vec![2],
                vec![3],
                || {
                    assert!(beta, "a stable check must reject the tag before staging");
                    private_dir(dir, "test-update")
                },
            )
        };
        let dir = private_dir(&env::temp_dir(), "jiyi-test")?;
        assert!(verify(false, &dir).is_err());
        let Err(error) = verification_result(verify(true, &dir), "fallback") else {
            panic!("accepted invalid signature");
        };
        assert_eq!(error.downcast_ref(), Some(&VerificationError::Signature));
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn release_tag_and_assets_must_agree() -> Result<()> {
        let name = "jiyi-recovery_2.3.4.beta4-1_amd64.deb";
        for tag in [
            "v2.3.4-beta.4",
            "v2.3.4-Beta-1",
            "v2.3.4-Beta-04",
            "v2.3.4",
            "",
        ] {
            let result = best_release(
                &[release(tag, name)],
                "amd64",
                "0.1.0~beta1-1",
                true,
                |_, _, _| panic!("invalid release reached comparator"),
            )?;
            assert!(result.is_none());
        }
        let mut record = release("v0.2.0", "jiyi-recovery_0.2.0-1_amd64.deb");
        let valid = |item: &Value| {
            best_release(
                std::slice::from_ref(item),
                "amd64",
                "0.1.0-1",
                true,
                |_, _, _| Ok(true),
            )
        };
        let unnormalized = release("v2.3.4-Beta-4", &name.replace(".beta", "~beta"));
        assert!(valid(&unnormalized)?.is_none());
        record["assets"][2]["id"] = json!(0);
        assert!(valid(&record).is_err());
        record["assets"].as_array_mut().unwrap().pop();
        assert!(valid(&record).is_err());
        Ok(())
    }

    #[test]
    fn api_errors_and_empty_lists_do_not_count_as_success() {
        for bad in [
            json!(null),
            json!({"message":"Not Found"}),
            json!([]),
            json!([{}]),
        ] {
            assert!(release_records(&bad, false).is_err());
            assert!(release_records(&bad, true).is_err());
        }
        let valid = json!({"tag_name":"v1.0.0", "assets":[], "draft":false, "prerelease":false});
        assert!(release_records(&valid, false).is_ok());
        assert!(release_records(&json!([valid]), true).is_ok());
    }

    #[test]
    fn package_must_match_the_new_channel_and_release() {
        let name = "jiyi-recovery_2.3.4.beta4-1_amd64.deb";
        let metadata = "Package: jiyi-recovery\nVersion: 2.3.4~beta4-1\nArchitecture: amd64\n";
        let current = format!("{metadata}X-Jiyi-Channel: 1\n");
        let check = |meta: &str, asset: &str, arch: &str| {
            verify_package(meta, asset, arch, "2.3.4~beta4-1")
        };
        assert!(check(metadata, name, "amd64").is_err());
        assert!(check(&current.replace("Channel: 1", "Channel: 2"), name, "amd64").is_err());
        assert!(check(&current.replace("~beta", ".beta"), name, "amd64").is_err());
        assert!(check(&current, name, "arm64").is_err());
        assert!(check(&current, &name.replace("beta4", "beta5"), "amd64").is_err());
        assert!(check(&current, &name.replace(".beta", "~beta"), "amd64").is_err());
        assert!(check(&current, name, "amd64").is_ok());
    }

    #[test]
    fn installed_package_requires_configured_state_and_channel() {
        assert_eq!(
            configured_package("install ok installed 0.1.2-1 1 amd64"),
            Some(("0.1.2-1", "amd64"))
        );
        for status in [
            "install ok unpacked 0.1.2-1 1 amd64",
            "install ok half-configured 0.1.2-1 1 amd64",
            "install reinstreq installed 0.1.2-1 1 amd64",
            "install ok installed 0.1.2-1 2 amd64",
            "install ok installed 0.1.2-1  amd64",
        ] {
            assert_eq!(configured_package(status), None);
        }
    }

    #[test]
    fn single_package_requires_an_unrelated_apt_check_failure() {
        use std::os::unix::process::ExitStatusExt;
        let mut check = std::process::Output {
            status: std::process::ExitStatus::from_raw(100 << 8),
            stdout: b"The following packages have unmet dependencies:\n huibiao : Depends: libgcc-s1 but it is not installable\n".to_vec(),
            stderr: b"E: Unmet dependencies. Try 'apt --fix-broken install'".to_vec(),
        };
        assert!(unrelated_dependencies(&check));
        check
            .stdout
            .extend_from_slice(b" jiyi-recovery : Depends: libgl1\n");
        assert!(!unrelated_dependencies(&check));
        check.stdout.clear();
        assert!(!unrelated_dependencies(&check));
        let error = install_result(
            check.status,
            Ok(()),
            String::from_utf8(check.stderr).unwrap(),
            false,
        )
        .unwrap_err();
        assert!(error.to_string().contains("apt-get -s check"));
    }

    #[test]
    fn install_checks_dpkg_even_after_helper_exit() {
        use std::os::unix::process::ExitStatusExt;
        let exit = |code| std::process::ExitStatus::from_raw(code << 8);
        let result =
            |code, installed| install_result(exit(code), Ok(()), "post-install".into(), installed);
        assert!(matches!(result(0, true), Ok(InstallOutcome::Installed)));
        assert!(
            matches!(result(1, true), Ok(InstallOutcome::InstalledWithWarning(raw)) if raw.contains("post-install"))
        );
        assert!(result(0, false).is_err());
        assert!(result(1, false).is_err());
        for code in [126, 127] {
            assert!(result(code, true).is_err());
        }
        for error in [VerificationError::Signature, VerificationError::Digest] {
            assert_eq!(
                result(error as i32, true).unwrap_err().downcast_ref(),
                Some(&error)
            );
        }
    }

    #[test]
    fn installer_diagnostics_are_bounded_and_private() -> Result<()> {
        use std::os::unix::process::ExitStatusExt;
        let text = format!("{}Could not get lock /private/test", "x".repeat(100_000));
        let tail = diagnostic_tail(text.as_bytes())?;
        assert!(tail.len() <= 700);
        let error = install_result(std::process::ExitStatus::from_raw(256), Ok(()), tail, false)
            .unwrap_err();
        assert!(error.to_string().contains("正忙"));
        assert!(!error.to_string().contains("/private/test"));
        assert!(error
            .downcast_ref::<InstallFailure>()
            .unwrap()
            .detail
            .contains("/private/test"));
        Ok(())
    }

    #[test]
    fn update_stream_rejects_truncated_or_oversized_fields() {
        let mut data = Vec::from(3u64.to_le_bytes());
        data.extend_from_slice(b"abc");
        assert_eq!(read_field(&mut data.as_slice(), 3).unwrap(), b"abc");
        assert!(read_field(&mut data.as_slice(), 2).is_err());
        assert!(read_field(&mut &data[..10], 3).is_err());
        assert!(read_field(&mut &0u64.to_le_bytes()[..], 3).is_err());
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn previous_installations_accept_stable_upgrades() -> Result<()> {
        let records = [release("v0.1.0", "jiyi-recovery_0.1.0-1_amd64.deb")];
        for old in ["0.1.0~beta1-1", "0.1.0~beta2-1"] {
            let chosen = best_release(&records, "amd64", old, true, compare_versions)?.unwrap();
            assert_eq!(chosen.version, "0.1.0");
        }
        assert!(best_release(&records, "amd64", "0.1.0-1", false, compare_versions)?.is_none());
        let patch = [release("v0.1.4", "jiyi-recovery_0.1.4-1_amd64.deb")];
        for old in [
            "0.1.0~beta1-1",
            "0.1.0~beta2-1",
            "0.1.0-1",
            "0.1.1-1",
            "0.1.2-1",
            "0.1.3-1",
            "0.1.4~beta1-1",
        ] {
            let chosen =
                best_release(&patch, "amd64", old, old.contains('~'), compare_versions)?.unwrap();
            assert_eq!(chosen.version, "0.1.4");
        }
        assert!(best_release(&patch, "amd64", "0.1.4-1", false, compare_versions)?.is_none());
        Ok(())
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn beta_upgrade_requires_opt_in_and_precedes_the_stable_package() -> Result<()> {
        let mut beta = release("v0.1.5-Beta-1", "jiyi-recovery_0.1.5.beta1-1_amd64.deb");
        beta["prerelease"] = json!(true);
        let records = [beta, release("v0.1.4", "jiyi-recovery_0.1.4-1_amd64.deb")];
        assert!(best_release(&records, "amd64", "0.1.4-1", false, compare_versions)?.is_none());
        let chosen = best_release(&records, "amd64", "0.1.4-1", true, compare_versions)?.unwrap();
        assert!(chosen.beta);
        assert_eq!(chosen.version, "0.1.5-Beta-1");
        let stable = [release("v0.1.5", "jiyi-recovery_0.1.5-1_amd64.deb")];
        let next =
            best_release(&stable, "amd64", "0.1.5~beta1-1", false, compare_versions)?.unwrap();
        assert_eq!(next.version, "0.1.5");
        Ok(())
    }

    #[test]
    fn release_tag_matches_the_package_builder() {
        let tag = format!("v{VERSION}");
        assert_eq!(package_version(&tag, true), Some(deb_version()));
    }

    #[test]
    fn update_selection_matches_the_host_and_package_manager() {
        for (arch, little, name) in [
            ("x86_64", true, "amd64"),
            ("aarch64", true, "arm64"),
            ("loongarch64", true, "loong64"),
            ("loongarch64", true, "loongarch64"),
            ("mips64", true, "mips64el"),
            ("mips64", false, "mips64"),
        ] {
            assert_eq!(host_package(arch, little, name).unwrap().name, name);
        }
        assert!(host_package("loongarch64", true, "arm64").is_none());
        assert!(host_package("mips64", true, "mips64").is_none());
        assert!(host_package("mips64", false, "mips64el").is_none());
        assert!(host_package("riscv64", true, "arm64").is_none());
    }
}
