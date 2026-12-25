//! 辑佚构建工具（纯 Rust）：打包 Debian 安装包、便携包与校验清单。
//!
//! 用法（在工作区根目录）：
//!   cargo xtask package --arch all --output-dir dist      # 四架构独立安装包
//!   cargo xtask package --arch arm64 --output-dir dist
//!   cargo xtask portable --arch all --output-dir dist
//!   cargo xtask checksums --dir dist
//!   cargo xtask inspect dist/jiyi-recovery_0.1.0.beta2-1_amd64.deb
//!
//! 不依赖 Python、dpkg-deb 或系统 tar；ar/tar/gzip/MD5/SHA-256 全部由 Rust 实现。

#[path = "../../packaging/deb.rs"]
mod deb;
mod notices;
mod target;

use deb::{deb_version, Architecture};
use flate2::Compression;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

const EPOCH: u64 = 1_797_955_200;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

// ---------------------------------------------------------------------------
// 极简 GNU ar 写入
// ---------------------------------------------------------------------------

fn ar_archive(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = b"!<arch>\n".to_vec();
    for (name, body) in entries {
        let header = format!(
            "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
            name,
            EPOCH,
            0,
            0,
            "100644",
            body.len()
        );
        assert_eq!(header.len(), 60);
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(body);
        if body.len() % 2 == 1 {
            out.push(b'\n');
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 极简 ustar 写入（支持目录、普通文件、符号链接）
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum EntryKind {
    File,
    Symlink(String),
}

#[derive(Clone)]
struct Entry {
    data: Vec<u8>,
    mode: u32,
    kind: EntryKind,
}

#[derive(Default)]
struct TarFiles {
    files: BTreeMap<String, Entry>,
}

impl TarFiles {
    fn file(&mut self, path: &str, data: Vec<u8>, mode: u32) {
        self.files.insert(
            path.trim_start_matches('/').to_string(),
            Entry {
                data,
                mode,
                kind: EntryKind::File,
            },
        );
    }
    fn symlink(&mut self, path: &str, target: &str) {
        self.files.insert(
            path.trim_start_matches('/').to_string(),
            Entry {
                data: Vec::new(),
                mode: 0o777,
                kind: EntryKind::Symlink(target.to_string()),
            },
        );
    }

    fn tar(&self, dot_prefix: bool) -> Vec<u8> {
        // 收集目录
        let mut dirs: BTreeMap<String, ()> = BTreeMap::new();
        for name in self.files.keys() {
            let parts: Vec<&str> = name.split('/').collect();
            for i in 1..parts.len() {
                dirs.insert(parts[..i].join("/"), ());
            }
        }
        let mut out = Vec::new();
        let prefix = if dot_prefix { "./" } else { "" };
        for dir in dirs.keys() {
            let name = format!("{prefix}{dir}/");
            out.extend_from_slice(&tar_header(&name, 0o755, 0, b'5', "", &[]));
        }
        for (name, entry) in &self.files {
            let full = if dot_prefix {
                format!("./{name}")
            } else {
                name.clone()
            };
            match &entry.kind {
                EntryKind::File => {
                    out.extend_from_slice(&tar_header(
                        &full,
                        entry.mode,
                        entry.data.len() as u64,
                        b'0',
                        "",
                        &entry.data,
                    ));
                }
                EntryKind::Symlink(target) => {
                    out.extend_from_slice(&tar_header(&full, 0o777, 0, b'2', target, &[]));
                }
            }
        }
        // 结束块
        out.extend_from_slice(&[0u8; 1024]);
        out
    }
}

fn tar_header(name: &str, mode: u32, size: u64, kind: u8, link: &str, data: &[u8]) -> Vec<u8> {
    // 拆分 prefix / name 以支持长路径（ustar 格式）
    let (prefix, short_name) = if name.len() > 100 {
        let split = name
            .match_indices('/')
            .map(|(i, _)| i)
            .find(|&i| i <= 155 && (1..=100).contains(&(name.len() - i - 1)))
            .unwrap_or_else(|| panic!("无法拆分 ustar 路径：{name}"));
        (name[..split].to_string(), name[split + 1..].to_string())
    } else {
        (String::new(), name.to_string())
    };
    assert!(
        short_name.len() <= 100 && prefix.len() <= 155,
        "路径过长：{name}"
    );
    assert!(link.len() <= 100, "链接目标过长：{link}");
    let mut h = [0u8; 512];
    let put = |h: &mut [u8; 512], offset: usize, bytes: &[u8]| {
        h[offset..offset + bytes.len()].copy_from_slice(bytes);
    };
    put(&mut h, 0, short_name.as_bytes());
    put(&mut h, 100, format!("{:07o}\0", mode).as_bytes());
    put(&mut h, 108, b"0000000\0");
    put(&mut h, 116, b"0000000\0");
    put(&mut h, 124, format!("{:011o}\0", size).as_bytes());
    put(&mut h, 136, format!("{:011o}\0", EPOCH).as_bytes());
    h[148..156].fill(b' ');
    h[156] = kind;
    put(&mut h, 157, link.as_bytes());
    put(&mut h, 257, b"ustar\0");
    put(&mut h, 263, b"00");
    put(&mut h, 265, b"root");
    put(&mut h, 297, b"root");
    put(&mut h, 345, prefix.as_bytes());
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    let chk = format!("{:06o}\0 ", sum);
    put(&mut h, 148, chk.as_bytes());
    let mut out = h.to_vec();
    if kind == b'0' {
        out.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            out.extend(std::iter::repeat_n(0u8, 512 - rem));
        }
    }
    out
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut enc = flate2::GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), Compression::new(6));
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

// ---------------------------------------------------------------------------
// MD5（用于 DEBIAN/md5sums）
// ---------------------------------------------------------------------------

fn md5(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_le_bytes());
    let (mut a0, mut b0, mut c0, mut d0) =
        (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, w) in m.iter_mut().enumerate() {
            *w = u32::from_le_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = String::new();
    for w in [a0, b0, c0, d0] {
        for byte in w.to_le_bytes() {
            let _ = write!(&mut out, "{byte:02x}");
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 文件收集
// ---------------------------------------------------------------------------

fn read(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

fn read_text(path: &Path) -> String {
    String::from_utf8(read(path)).expect("utf8")
}

fn docs_files(files: &mut TarFiles, lib_prefix: &str, doc_prefix: &str) {
    let r = root();
    // 协议、政策与许可
    for name in ["agreement.txt", "privacy.txt"] {
        files.file(
            &format!("{lib_prefix}legal/{name}"),
            read(&r.join("assets/legal").join(name)),
            0o644,
        );
    }
    files.file(
        &format!("{doc_prefix}THIRD-PARTY-NOTICES.txt"),
        read(&r.join("assets/legal/third-party.txt")),
        0o644,
    );
    for name in [
        "LICENSE",
        "NOTICE",
        "Cargo.lock",
        "SECURITY.md",
        "CHANGELOG.md",
    ] {
        files.file(&format!("{doc_prefix}{name}"), read(&r.join(name)), 0o644);
    }
    files.file(
        &format!("{doc_prefix}THIRD-PARTY-LICENSES.txt"),
        read(&r.join("assets/legal/third-party-full.txt")),
        0o644,
    );
    for name in [
        "OFL-Inter.txt",
        "OFL-NotoSansSC.txt",
        "OFL-JetBrainsMono.txt",
    ] {
        files.file(
            &format!("{doc_prefix}fonts/{name}"),
            read(&r.join("crates/jiyi-ui/assets/fonts").join(name)),
            0o644,
        );
    }
    let extra_legal = [
        (
            "assets/legal/THIRD-PARTY-APACHE-2.0.txt",
            "THIRD-PARTY-APACHE-2.0.txt",
        ),
        (
            "assets/legal/encoding_rs-WHATWG-BSD.txt",
            "encoding_rs-WHATWG-BSD.txt",
        ),
        ("assets/legal/Unicode-3.0.txt", "Unicode-3.0.txt"),
        (
            "assets/legal/egui-fonts/Hack-LICENSE.txt",
            "fonts/Hack-LICENSE.txt",
        ),
        (
            "assets/legal/egui-fonts/Ubuntu-UFL.txt",
            "fonts/Ubuntu-UFL.txt",
        ),
        (
            "assets/legal/egui-fonts/NotoEmoji-OFL.txt",
            "fonts/NotoEmoji-OFL.txt",
        ),
        (
            "assets/legal/egui-fonts/emoji-icon-font-mit-license.txt",
            "fonts/emoji-icon-font-mit-license.txt",
        ),
    ];
    for (src, dst) in extra_legal {
        files.file(&format!("{doc_prefix}{dst}"), read(&r.join(src)), 0o644);
    }
    if r.join("README.md").exists() {
        files.file(
            &format!("{doc_prefix}README.md"),
            read(&r.join("README.md")),
            0o644,
        );
    }
    // copyright 汇总
    let mut copyright = String::new();
    copyright.push_str(&read_text(&r.join("NOTICE")));
    copyright.push('\n');
    copyright.push_str("第三方版权和许可全文见同一目录下的 THIRD-PARTY-LICENSES.txt，精确依赖版本见 Cargo.lock。\n\n");
    copyright.push_str(&read_text(&r.join("assets/legal/third-party.txt")));
    copyright.push_str("\n\n==== PolyForm Noncommercial License 1.0.0 ====\n\n");
    copyright.push_str(&read_text(&r.join("LICENSE")));
    copyright.push_str("\n\n==== Third parties / Apache License 2.0 ====\n\n");
    copyright.push_str(&read_text(
        &r.join("assets/legal/THIRD-PARTY-APACHE-2.0.txt"),
    ));
    for name in [
        "OFL-Inter.txt",
        "OFL-NotoSansSC.txt",
        "OFL-JetBrainsMono.txt",
    ] {
        copyright.push_str(&format!("\n\n==== {name} ====\n\n"));
        copyright.push_str(&read_text(
            &r.join("crates/jiyi-ui/assets/fonts").join(name),
        ));
    }
    for (src, name) in [
        (
            "assets/legal/encoding_rs-WHATWG-BSD.txt",
            "encoding_rs-WHATWG-BSD.txt",
        ),
        ("assets/legal/Unicode-3.0.txt", "Unicode-3.0.txt"),
        (
            "assets/legal/egui-fonts/Hack-LICENSE.txt",
            "Hack-LICENSE.txt",
        ),
        ("assets/legal/egui-fonts/Ubuntu-UFL.txt", "Ubuntu-UFL.txt"),
        (
            "assets/legal/egui-fonts/NotoEmoji-OFL.txt",
            "NotoEmoji-OFL.txt",
        ),
        (
            "assets/legal/egui-fonts/emoji-icon-font-mit-license.txt",
            "emoji-icon-font-mit-license.txt",
        ),
    ] {
        copyright.push_str(&format!("\n\n==== {name} ====\n\n"));
        copyright.push_str(&read_text(&r.join(src)));
    }
    files.file(
        &format!("{doc_prefix}copyright"),
        copyright.into_bytes(),
        0o644,
    );
}

fn desktop_files(files: &mut TarFiles) {
    let r = root();
    files.file(
        "usr/share/applications/jiyi-recovery.desktop",
        read(&r.join("packaging/debian/jiyi-recovery.desktop")),
        0o644,
    );
    files.file(
        "usr/share/metainfo/org.jiyi.Recovery.metainfo.xml",
        read(&r.join("packaging/debian/jiyi-recovery.metainfo.xml")),
        0o644,
    );
    files.file(
        "usr/share/icons/hicolor/scalable/apps/jiyi-recovery.svg",
        read(&r.join("crates/jiyi-ui/assets/icons/appicon.svg")),
        0o644,
    );
    let icon = image::load_from_memory(&read(&r.join("crates/jiyi-ui/assets/brand/appicon.png")))
        .expect("appicon")
        .to_rgba8();
    for size in [48u32, 64, 128, 256, 512] {
        let resized =
            image::imageops::resize(&icon, size, size, image::imageops::FilterType::Lanczos3);
        let mut png = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut png);
        image::DynamicImage::ImageRgba8(resized)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode png");
        files.file(
            &format!("usr/share/icons/hicolor/{size}x{size}/apps/jiyi-recovery.png"),
            png,
            0o644,
        );
    }
}

fn installed_size(files: &TarFiles) -> u64 {
    files
        .files
        .values()
        .map(|e| (e.data.len() as u64).div_ceil(1024))
        .sum::<u64>()
        .max(1)
}

fn control_text(arch: Architecture, files: &TarFiles) -> String {
    let maintainer = std::env::var("JIYI_MAINTAINER").unwrap_or_else(|_| {
        "backkomtom <40912902+backkomtom@users.noreply.github.com>".to_string()
    });
    let control = read_text(&root().join("packaging/debian/control"));
    let binaries = target::PROGRAMS.iter().map(|name| {
        files.files[&format!("usr/lib/jiyi-recovery/{name}")]
            .data
            .as_slice()
    });
    control
        .replace("{version}", &deb_version())
        .replace("{arch}", arch.name)
        .replace("{glibc_min}", &arch.glibc_min(binaries))
        .replace("{maintainer}", &maintainer)
        .replace("{installed_size}", &installed_size(files).to_string())
}

fn build_deb(files: &TarFiles, arch: Architecture) -> Vec<u8> {
    let mut md5sums = String::new();
    for (name, entry) in &files.files {
        if matches!(entry.kind, EntryKind::File) {
            let _ = writeln!(md5sums, "{}  {}", md5(&entry.data), name);
        }
    }
    let mut control = TarFiles::default();
    control.file("control", control_text(arch, files).into_bytes(), 0o644);
    control.file("md5sums", md5sums.into_bytes(), 0o644);
    for script in ["preinst", "postinst", "postrm"] {
        control.file(
            script,
            read(&root().join("packaging/debian").join(script)),
            0o755,
        );
    }
    let control_tar = gzip(&control.tar(true));
    let data_tar = gzip(&files.tar(true));
    ar_archive(&[
        ("debian-binary", b"2.0\n".to_vec()),
        ("control.tar.gz", control_tar),
        ("data.tar.gz", data_tar),
    ])
}

// ---------------------------------------------------------------------------
// 打包流程
// ---------------------------------------------------------------------------

fn package_one(arch: Architecture, output: &Path) -> PathBuf {
    let mut files = TarFiles::default();
    let lib = "usr/lib/jiyi-recovery/";
    let doc = "usr/share/doc/jiyi-recovery/";
    for (name, data) in arch.binaries() {
        files.file(&format!("{lib}{name}"), data, 0o755);
    }
    files.symlink(
        "usr/bin/jiyi-recovery",
        "../lib/jiyi-recovery/jiyi-recovery",
    );
    files.symlink("usr/bin/jiyi-recover", "../lib/jiyi-recovery/jiyi-recover");
    files.file(
        "usr/share/polkit-1/actions/org.jiyi.recovery.policy",
        read(&root().join("packaging/debian/org.jiyi.recovery.policy")),
        0o644,
    );
    files.file(
        "usr/lib/jiyi-recovery/release-public.pem",
        read(&root().join("packaging/release-public.pem")),
        0o644,
    );
    files.file(
        "usr/share/man/man1/jiyi-recover.1.gz",
        gzip(&read(&root().join("packaging/debian/jiyi-recover.1"))),
        0o644,
    );
    files.symlink(
        "usr/share/doc/jiyi-recovery/jiyi-recover.1.gz",
        "../../man/man1/jiyi-recover.1.gz",
    );
    desktop_files(&mut files);
    docs_files(&mut files, lib, doc);
    let deb = build_deb(&files, arch);
    let name = deb::deb_filename(&deb_version(), arch.name);
    let path = output.join(&name);
    fs::write(&path, &deb).unwrap();
    println!("{}  ({} 字节)", path.display(), deb.len());
    path
}

fn portable(arches: &[Architecture], output: &Path) -> PathBuf {
    let mut files = TarFiles::default();
    for arch in arches {
        for (name, data) in arch.binaries() {
            let path = format!("jiyi-live/engines/{}/{name}", arch.machine);
            files.file(&path, data, 0o755);
        }
    }
    files.file(
        "jiyi-live/start.sh",
        read(&root().join("packaging/start.sh")),
        0o755,
    );
    files.file(
        "jiyi-live/使用说明.txt",
        read(&root().join("packaging/live.txt")),
        0o644,
    );
    docs_files(&mut files, "jiyi-live/", "jiyi-live/");
    let tar = files.tar(false);
    let gz = gzip(&tar);
    let suffix = arches.iter().map(|a| a.name).collect::<Vec<_>>().join("-");
    let name = format!("jiyi-live_{}_{suffix}.tar.gz", env!("CARGO_PKG_VERSION"));
    let path = output.join(&name);
    fs::write(&path, &gz).unwrap();
    println!("{}  ({} 字节)", path.display(), gz.len());
    path
}

fn checksums(dir: &Path) -> PathBuf {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| !matches!(n.as_str(), "SHA256SUMS" | "SHA256SUMS.sig"))
        .collect();
    names.sort();
    let mut text = String::new();
    for name in &names {
        let data = fs::read(dir.join(name)).unwrap();
        let _ = writeln!(&mut text, "{}  {}", hex(&Sha256::digest(&data)), name);
    }
    let path = dir.join("SHA256SUMS");
    fs::write(&path, text).unwrap();
    println!("{}", path.display());
    path
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// 检查生成的 DEB（macOS / CI 上也可用，不依赖 dpkg-deb）
// ---------------------------------------------------------------------------

fn inspect_deb(path: &Path) {
    let data = read(path);
    assert!(data.starts_with(b"!<arch>\n"), "不是 ar 归档");
    let mut pos = 8usize;
    let mut members: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    while pos + 60 <= data.len() {
        let header = &data[pos..pos + 60];
        let name = std::str::from_utf8(&header[..16])
            .unwrap()
            .trim()
            .to_string();
        let size: usize = std::str::from_utf8(&header[48..58])
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let body = &data[pos + 60..pos + 60 + size];
        assert!(
            members.insert(name, body.to_vec()).is_none(),
            "重复的 ar 条目"
        );
        pos += 60 + size + (size % 2);
    }
    assert!(members.contains_key("debian-binary"), "缺少 debian-binary");
    assert_eq!(members["debian-binary"], b"2.0\n");
    let unpack = |name: &str| {
        let mut dec = flate2::read::GzDecoder::new(&members[name][..]);
        let mut tar = Vec::new();
        std::io::Read::read_to_end(&mut dec, &mut tar).unwrap();
        let entries = tar_entries(&tar);
        println!("{name}: {} 个条目", entries.len());
        entries
    };
    let control = unpack("control.tar.gz");
    let (_, _, fields) = control
        .iter()
        .find(|(name, _, _)| name == "./control")
        .expect("缺少 control");
    let fields = std::str::from_utf8(fields).unwrap();
    let name = fields
        .lines()
        .find_map(|line| line.strip_prefix("Architecture: "))
        .expect("缺少 Architecture");
    let arch = Architecture::parse(name).expect("无法识别软件包架构");
    assert_eq!(arch.name, name, "Architecture 必须使用 dpkg 架构名");
    assert!(
        fields.lines().any(|line| line == "Package: jiyi-recovery"),
        "软件包名错误"
    );
    let entries = unpack("data.tar.gz");
    for program in target::PROGRAMS {
        let file = format!("./usr/lib/jiyi-recovery/{program}");
        let (_, _, data) = entries
            .iter()
            .find(|(n, t, _)| *t == '0' && *n == file)
            .unwrap_or_else(|| panic!("缺少 {file}"));
        arch.verify(Path::new(&file), data);
        println!("  {file}: ELF {name}");
    }
    println!("ok：{} 个 tar 条目", control.len() + entries.len());
}

/// 读取 ustar 条目：(路径, 类型, 数据或链接目标)
fn tar_entries(tar: &[u8]) -> Vec<(String, char, Vec<u8>)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 512 <= tar.len() {
        let h = &tar[pos..pos + 512];
        if h.iter().all(|&b| b == 0) {
            break;
        }
        let name = cstr(&h[..100]);
        let prefix = cstr(&h[345..500]);
        let full = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let size = usize::from_str_radix(cstr(&h[124..136]).trim(), 8).unwrap_or(0);
        let kind = h[156] as char;
        let link = cstr(&h[157..257]);
        let payload = if kind == '0' {
            tar[pos + 512..pos + 512 + size].to_vec()
        } else if kind == '2' {
            link.into_bytes()
        } else {
            Vec::new()
        };
        out.push((full, kind, payload));
        pos += 512 + size.div_ceil(512) * 512;
    }
    out
}

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&x| x == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).to_string()
}

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("");
    let mut arch = "all".to_string();
    let mut output = root().join("dist");
    let mut dir: Option<PathBuf> = None;
    let mut target: Option<PathBuf> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--arch" => {
                i += 1;
                arch = args.get(i).cloned().unwrap_or_default();
            }
            "--output-dir" => {
                i += 1;
                output = PathBuf::from(args.get(i).cloned().unwrap_or_default());
            }
            "--dir" => {
                i += 1;
                dir = Some(PathBuf::from(args.get(i).cloned().unwrap_or_default()));
            }
            a if !a.starts_with('-') => {
                if target.is_none() {
                    target = Some(PathBuf::from(a));
                }
            }
            other => panic!("未知选项 {other}"),
        }
        i += 1;
    }
    match cmd {
        "notices" => notices::generate(),
        "package" | "portable" | "all" => {
            let arches = target::selected(&arch);
            fs::create_dir_all(&output).unwrap();
            if cmd != "portable" {
                for &target in &arches {
                    package_one(target, &output);
                }
            }
            if cmd != "package" {
                portable(&arches, &output);
            }
            if cmd == "all" {
                checksums(&output);
            }
        }
        "checksums" => {
            let d = dir.unwrap_or(output);
            checksums(&d);
        }
        "inspect" => {
            let p = target.expect("用法：cargo xtask inspect <file.deb>");
            inspect_deb(&p);
        }
        _ => {
            eprintln!(
                "用法：cargo xtask <package|portable|checksums|inspect|notices|all> [--arch amd64,arm64,loong64,mips64el,mips64|all] [--output-dir dist] [--dir dist]"
            );
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn md5_known_vectors() {
        assert_eq!(md5(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(md5(b"message digest"), "f96b697d7cb7938d525a2f31aaf161d0");
    }
    #[test]
    fn tar_roundtrip_handles_symlink_and_file() {
        let mut f = TarFiles::default();
        f.file("a/b.txt", b"hello".to_vec(), 0o644);
        f.symlink("link", "a/b.txt");
        let tar = f.tar(true);
        let entries = tar_entries(&tar);
        assert!(entries
            .iter()
            .any(|(n, t, d)| n == "./a/b.txt" && *t == '0' && d == b"hello"));
        assert!(entries
            .iter()
            .any(|(n, t, d)| n == "./link" && *t == '2' && d == b"a/b.txt"));
        assert!(entries.iter().any(|(n, t, _)| n == "./a/" && *t == '5'));
    }
}
