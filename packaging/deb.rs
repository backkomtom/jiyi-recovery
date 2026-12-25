//! Debian package identity shared by the release tool and the update verifier.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Architecture {
    pub name: &'static str,
    pub machine: &'static str,
}

impl Architecture {
    pub fn parse(arch: &str) -> Option<Self> {
        let (name, machine) = match arch {
            "amd64" | "x86_64" => ("amd64", "x86_64"),
            "arm64" | "aarch64" => ("arm64", "aarch64"),
            "loong64" => ("loong64", "loongarch64"),
            // A different dpkg spelling for the same LP64D / object ABI v1 target.
            "loongarch64" => ("loongarch64", "loongarch64"),
            "mips64el" => ("mips64el", "mips64el"),
            "mips64" => ("mips64", "mips64"),
            _ => return None,
        };
        Some(Self { name, machine })
    }
}

/// The tilde orders prereleases before their stable release in dpkg.
pub fn deb_version() -> String {
    let mut version = format!(
        "{}.{}.{}",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH")
    );
    let pre = env!("CARGO_PKG_VERSION_PRE");
    if !pre.is_empty() {
        version.push('~');
        version.push_str(&pre.replace("Beta-", "beta"));
    }
    version.push_str("-1");
    version
}

/// Use a release-safe name before signing. GitHub can normalize a tilde to a
/// period in uploaded asset names. The control file retains dpkg's version.
pub fn deb_filename(version: &str, arch: &str) -> String {
    let asset_version = version.replace('~', ".");
    format!("jiyi-recovery_{asset_version}_{arch}.deb")
}
