//! 打包工具回归：使用带合法 ELF 头部的占位二进制生成 .deb 与便携包，
//! 校验目录结构、control 字段、polkit 策略、启动脚本与校验清单。

use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::Command;

fn write_bins(dir: &Path, machine: u16, big: bool, flags: u32) {
    fs::create_dir_all(dir).unwrap();
    let mut data = vec![0u8; 200];
    data[..5].copy_from_slice(b"\x7fELF\x02");
    data[5] = if big { 2 } else { 1 };
    data[6] = 1;
    data[if big { 17 } else { 16 }] = 3;
    let arch = if big {
        machine.to_be_bytes()
    } else {
        machine.to_le_bytes()
    };
    let flags = if big {
        flags.to_be_bytes()
    } else {
        flags.to_le_bytes()
    };
    data[18..20].copy_from_slice(&arch);
    data[48..52].copy_from_slice(&flags);
    for name in ["jiyi-recovery", "jiyi-recover", "jiyi-device"] {
        fs::write(dir.join(name), &data).unwrap();
    }
}

struct Ar<'a>(&'a [u8]);
impl<'a> Ar<'a> {
    fn get(&self, name: &str) -> Vec<u8> {
        let d = self.0;
        let mut pos = 8;
        while pos + 60 <= d.len() {
            let n = std::str::from_utf8(&d[pos..pos + 16]).unwrap().trim();
            let size: usize = std::str::from_utf8(&d[pos + 48..pos + 58])
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let body = &d[pos + 60..pos + 60 + size];
            if n == name {
                return body.to_vec();
            }
            pos += 60 + size + size % 2;
        }
        panic!("ar 中缺少 {name}");
    }
}

struct TarItem {
    name: String,
    kind: char,
    data: Vec<u8>,
}
fn untar_gz(gz: &[u8]) -> Vec<TarItem> {
    let mut tar = Vec::new();
    flate2::read::GzDecoder::new(gz)
        .read_to_end(&mut tar)
        .unwrap();
    let mut out = Vec::new();
    let mut pos = 0;
    while pos + 512 <= tar.len() {
        let h = &tar[pos..pos + 512];
        if h.iter().all(|&b| b == 0) {
            break;
        }
        let cstr = |b: &[u8]| {
            let end = b.iter().position(|&x| x == 0).unwrap_or(b.len());
            String::from_utf8_lossy(&b[..end]).to_string()
        };
        let name = cstr(&h[..100]);
        let prefix = cstr(&h[345..500]);
        let full = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let size = usize::from_str_radix(cstr(&h[124..136]).trim(), 8).unwrap_or(0);
        let kind = h[156] as char;
        let data = if kind == '0' {
            tar[pos + 512..pos + 512 + size].to_vec()
        } else if kind == '2' {
            cstr(&h[157..257]).into_bytes()
        } else {
            Vec::new()
        };
        out.push(TarItem {
            name: full,
            kind,
            data,
        });
        pos += 512 + size.div_ceil(512) * 512;
    }
    out
}

fn run_xtask(args: &[&str], envs: &[(&str, String)]) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_xtask"));
    cmd.args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "xtask 失败：\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn builds_arch_debs_and_portable() {
    let tmp = std::env::temp_dir().join(format!("xtask-pkg-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let out = tmp.join("dist");
    let binaries = [
        ("JIYI_BIN_DIR_AMD64", 62, false, 0),
        ("JIYI_BIN_DIR_ARM64", 183, false, 0),
        ("JIYI_BIN_DIR_LOONG64", 258, false, 0x43),
        ("JIYI_BIN_DIR_MIPS64EL", 8, false, 0x80000007),
        ("JIYI_BIN_DIR_MIPS64", 8, true, 0x80000007),
    ];
    let envs = binaries.map(|(key, machine, big, flags)| {
        let dir = tmp.join(key);
        write_bins(&dir, machine, big, flags);
        (key, dir.display().to_string())
    });
    run_xtask(
        &[
            "package",
            "--arch",
            "all",
            "--output-dir",
            out.to_str().unwrap(),
        ],
        &envs,
    );
    run_xtask(
        &[
            "portable",
            "--arch",
            "all",
            "--output-dir",
            out.to_str().unwrap(),
        ],
        &envs,
    );
    run_xtask(
        &[
            "all",
            "--arch",
            "mips64",
            "--output-dir",
            out.to_str().unwrap(),
        ],
        &envs,
    );
    let sums = fs::read_to_string(out.join("SHA256SUMS")).unwrap();
    let version = env!("CARGO_PKG_VERSION");
    let package_version = format!("{}-1", version.replace("-Beta-", "~beta"));
    let asset_version = package_version.replace('~', ".");
    assert!(!sums.contains("_all.deb"));
    assert!(!sums.contains('~'), "附件名应在签名前规范化");
    assert!(sums.contains("amd64-arm64-loong64-mips64el-mips64.tar.gz"));
    assert!(sums.contains("_mips64.tar.gz"));
    for arch in ["amd64", "arm64", "loong64", "mips64el", "mips64"] {
        let filename = format!("jiyi-recovery_{asset_version}_{arch}.deb");
        assert!(sums.contains(&filename));
        let deb = out.join(&filename);
        let inspected = run_xtask(&["inspect", deb.to_str().unwrap()], &[]);
        assert_eq!(inspected.matches(&format!("ELF {arch}")).count(), 3);
        let bytes = fs::read(deb).unwrap();
        let ctrl = untar_gz(&Ar(&bytes).get("control.tar.gz"));
        let preinst = ctrl.iter().find(|i| i.name == "./preinst").unwrap();
        assert_eq!(
            preinst.data,
            include_bytes!("../../packaging/debian/preinst")
        );
        let control =
            String::from_utf8_lossy(&ctrl.iter().find(|i| i.name == "./control").unwrap().data);
        assert!(control.contains(&format!("Architecture: {arch}\n")));
        assert!(control.contains(&format!("Version: {package_version}\n")));
        assert!(control.contains("X-Jiyi-Channel: 1\n"));
        assert!(control.contains("Homepage: https://github.com/backkomtom/jiyi-recovery\n"));
        let glibc = if arch == "loong64" { "2.36" } else { "2.28" };
        assert!(control.contains(&format!("libc6 (>= {glibc})")));
    }
    // 每个文件都在清单中且摘要长度正确
    for line in sums.lines() {
        let (hash, name) = line.split_once("  ").unwrap();
        assert_eq!(hash.len(), 64);
        assert!(out.join(name).is_file(), "{name}");
    }

    // 架构包检查：/usr/bin 为符号链接，/usr/lib 直接放置二进制
    let amd64_deb = fs::read(out.join(format!("jiyi-recovery_{asset_version}_amd64.deb"))).unwrap();
    let ar = Ar(&amd64_deb);
    let ctrl = untar_gz(&ar.get("control.tar.gz"));
    let ctrl = String::from_utf8_lossy(&ctrl.iter().find(|i| i.name == "./control").unwrap().data)
        .into_owned();
    assert!(ctrl.contains("Architecture: amd64"));
    assert!(!ctrl.contains("X-Jiyi-Architectures"));
    for dep in [
        "libgl1",
        "libegl1",
        "libgl1-mesa-dri",
        "libx11-6",
        "libx11-xcb1",
        "libxkbcommon-x11-0",
        "libxcursor1",
        "libxi6",
    ] {
        assert!(ctrl.contains(dep), "control 缺少运行依赖 {dep}");
    }
    let data = untar_gz(&ar.get("data.tar.gz"));
    let link = data
        .iter()
        .find(|i| i.name == "./usr/bin/jiyi-recovery")
        .unwrap();
    assert_eq!(link.kind, '2');
    assert_eq!(link.data, b"../lib/jiyi-recovery/jiyi-recovery");
    assert!(data
        .iter()
        .any(|i| i.name == "./usr/lib/jiyi-recovery/jiyi-recovery"));
    for need in [
        "./usr/share/applications/jiyi-recovery.desktop",
        "./usr/share/polkit-1/actions/org.jiyi.recovery.policy",
        "./usr/share/metainfo/org.jiyi.Recovery.metainfo.xml",
        "./usr/share/icons/hicolor/256x256/apps/jiyi-recovery.png",
        "./usr/share/icons/hicolor/scalable/apps/jiyi-recovery.svg",
        "./usr/share/doc/jiyi-recovery/copyright",
        "./usr/share/doc/jiyi-recovery/Cargo.lock",
        "./usr/share/doc/jiyi-recovery/THIRD-PARTY-LICENSES.txt",
        "./usr/share/doc/jiyi-recovery/jiyi-recover.1.gz",
        "./usr/share/man/man1/jiyi-recover.1.gz",
        "./usr/share/doc/jiyi-recovery/fonts/OFL-NotoSansSC.txt",
        "./usr/lib/jiyi-recovery/legal/agreement.txt",
        "./usr/lib/jiyi-recovery/release-public.pem",
    ] {
        assert!(data.iter().any(|i| i.name == need), "缺少 {need}");
    }
    let policy = String::from_utf8_lossy(
        &data
            .iter()
            .find(|i| i.name.ends_with("org.jiyi.recovery.policy"))
            .unwrap()
            .data,
    )
    .into_owned();
    assert!(policy.contains("/usr/lib/jiyi-recovery/jiyi-device"));
    let ctrl_items = untar_gz(&ar.get("control.tar.gz"));
    let md5s = String::from_utf8_lossy(
        &ctrl_items
            .iter()
            .find(|i| i.name == "./md5sums")
            .unwrap()
            .data,
    )
    .into_owned();
    assert!(md5s.contains("  usr/lib/jiyi-recovery/jiyi-recovery"));
    // 便携包应包含全部程序和字体许可。
    let portable = out.join(format!(
        "jiyi-live_{version}_amd64-arm64-loong64-mips64el-mips64.tar.gz"
    ));
    let items = untar_gz(&fs::read(&portable).unwrap());
    let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
    for need in [
        "jiyi-live/start.sh",
        "jiyi-live/使用说明.txt",
        "jiyi-live/engines/x86_64/jiyi-recovery",
        "jiyi-live/engines/aarch64/jiyi-recovery",
        "jiyi-live/engines/aarch64/jiyi-device",
        "jiyi-live/engines/loongarch64/jiyi-recovery",
        "jiyi-live/engines/mips64el/jiyi-recover",
        "jiyi-live/engines/mips64/jiyi-recover",
        "jiyi-live/LICENSE",
        "jiyi-live/NOTICE",
        "jiyi-live/Cargo.lock",
        "jiyi-live/THIRD-PARTY-LICENSES.txt",
        "jiyi-live/fonts/OFL-NotoSansSC.txt",
    ] {
        assert!(names.contains(&need), "便携包缺少 {need}");
    }
    for (suffix, original) in [
        ("/Cargo.lock", include_str!("../../Cargo.lock")),
        ("/LICENSE", include_str!("../../LICENSE")),
        ("/NOTICE", include_str!("../../NOTICE")),
        (
            "/THIRD-PARTY-APACHE-2.0.txt",
            include_str!("../../assets/legal/THIRD-PARTY-APACHE-2.0.txt"),
        ),
        (
            "/THIRD-PARTY-LICENSES.txt",
            include_str!("../../assets/legal/third-party-full.txt"),
        ),
    ] {
        for package in [&items, &data] {
            let entry = package.iter().find(|i| i.name.ends_with(suffix)).unwrap();
            assert_eq!(entry.data, original.as_bytes());
        }
    }
    let start = &items
        .iter()
        .find(|i| i.name == "jiyi-live/start.sh")
        .unwrap()
        .data;
    assert!(String::from_utf8_lossy(start).contains("--cli"));
    assert!(String::from_utf8_lossy(start).contains("--live"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn rejects_mismatched_cpu_byte_order_and_abi_even_with_native_builds_available() {
    let tmp = std::env::temp_dir().join(format!("jiyi-bad-elf-{}", std::process::id()));
    for (arch, machine, big, flags) in [
        ("arm64", 62, false, 0),
        ("loong64", 258, false, 0x03),
        ("loong64", 258, false, 0x41),
        ("mips64el", 8, true, 0x80000007),
        ("mips64", 8, false, 0x80000007),
        ("mips64el", 8, false, 0x80000027),
    ] {
        write_bins(&tmp, machine, big, flags);
        let result = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .args(["package", "--arch", arch, "--output-dir"])
            .arg(&tmp)
            .env(format!("JIYI_BIN_DIR_{}", arch.to_uppercase()), &tmp)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("ABI"));
    }
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn live_launcher_selects_the_right_program_and_keeps_arguments() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = std::env::temp_dir().join(format!("jiyi launcher {}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    let launch = tmp.join("start.sh");
    fs::write(&launch, include_str!("../../packaging/start.sh")).unwrap();
    let script = |path: &Path, body: &str| {
        fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    script(&tmp.join("uname"), r#"echo "$JIYI_TEST_MACHINE""#);
    script(&tmp.join("od"), r#"echo "$JIYI_TEST_OD""#);
    let path =
        std::env::join_paths([tmp.as_path(), Path::new("/usr/bin"), Path::new("/bin")]).unwrap();
    for (machine, od, expected) in [
        ("x86_64", "", "x86_64"),
        ("aarch64", "", "aarch64"),
        ("loongarch64", " 67", "loongarch64"),
        ("mips64", "    1", "mips64el"),
        ("mips64", "  256", "mips64"),
    ] {
        let bin = tmp.join("engines").join(expected);
        fs::create_dir_all(&bin).unwrap();
        for name in ["jiyi-recover", "jiyi-recovery"] {
            let program = bin.join(name);
            script(&program, r#"printf '%s\n' "$0" "$@""#);
            let mut cmd = Command::new("sh");
            cmd.env("PATH", &path)
                .env("JIYI_TEST_MACHINE", machine)
                .env("JIYI_TEST_OD", od)
                .arg(&launch);
            if name == "jiyi-recover" {
                cmd.arg("--cli");
            }
            let output = cmd.arg("disk image.img").output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                format!("{}\n--live\ndisk image.img\n", program.display())
            );
        }
    }
    let _ = fs::remove_dir_all(&tmp);
}
