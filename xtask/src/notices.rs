//! 从五种 Linux 目标实际使用的普通依赖和构建依赖汇总版权及许可原文。
use super::{read_text, root, target};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn cargo(args: &[&str]) -> String {
    let output = Command::new("cargo")
        .args(args)
        .arg("--locked")
        .current_dir(root())
        .output()
        .expect("无法调用 Cargo");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("Cargo 输出不是 UTF-8")
}

fn dependencies() -> BTreeSet<String> {
    let mut used = BTreeSet::new();
    for arch in target::selected("all") {
        let tree = cargo(&[
            "tree",
            "--prefix",
            "none",
            "--target",
            &arch.triple("gnu"),
            "-e",
            "normal,build",
            "-p",
            "jiyi-ui",
            "-p",
            "jiyi-cli",
            "-p",
            "jiyi-device",
        ]);
        for line in tree.lines() {
            let mut parts = line.split_whitespace();
            if let (Some(name), Some(version)) = (parts.next(), parts.next()) {
                if version.starts_with('v') && !name.starts_with("jiyi-") {
                    used.insert(format!("{name} {version}"));
                }
            }
        }
    }
    used
}

fn license_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            let dir_name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !matches!(dir_name.as_str(), "tests" | "test" | "benches" | "examples") {
                files.extend(license_files(&entry.path()));
            }
        } else if kind.is_file() {
            let name = entry.file_name().to_string_lossy().to_ascii_uppercase();
            let license_token = name.split(['-', '.', '_', ' ']).any(|part| {
                matches!(
                    part,
                    "LICENSE"
                        | "LICENCE"
                        | "COPYING"
                        | "NOTICE"
                        | "NOTICES"
                        | "COPYRIGHT"
                        | "UNLICENSE"
                        | "AUTHORS"
                        | "OFL"
                        | "UFL"
                )
            });
            if license_token || (name.starts_with("HACK-") && name.ends_with(".TXT")) {
                files.push(entry.path());
            }
        }
    }
    files.sort();
    files
}

pub fn generate() {
    let metadata: Value =
        serde_json::from_str(&cargo(&["metadata", "--format-version", "1"])).unwrap();
    let mut packages = BTreeMap::new();
    for pkg in metadata["packages"].as_array().unwrap() {
        let name = pkg["name"].as_str().unwrap();
        let version = pkg["version"].as_str().unwrap();
        packages.insert(format!("{name} v{version}"), pkg);
    }
    let mut texts = Vec::new();
    let mut index = String::from("辑佚数据恢复 · Linux 依赖许可与版权\n\n由 cargo xtask notices 根据 Cargo.lock 及五个目标的依赖树生成。包括构建时依赖。\n相同的文件内容合并一次，按编号查阅文末原文。作者信息取自各组件的 Cargo 元数据。\n字体的独立许可在安装包内见同目录 fonts/（源码树见 crates/jiyi-ui/assets/fonts/ 与 assets/legal/egui-fonts/）。\n");
    let used = dependencies();
    assert!(!used.is_empty());
    for key in &used {
        let pkg = packages[key];
        let license = pkg["license"].as_str().expect("依赖缺少许可表达式");
        let authors = pkg["authors"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        writeln!(index, "\n{key}  ({license})").unwrap();
        if !authors.is_empty() {
            writeln!(index, "  {}", authors.join(", ")).unwrap();
        }
        let dir = Path::new(pkg["manifest_path"].as_str().unwrap())
            .parent()
            .unwrap();
        let files = license_files(dir);
        if files.is_empty() {
            // 部分工作区发布的 crate 只在顶层仓库附带许可。此处选择 Apache-2.0。
            assert!(
                license.contains("Apache-2.0") && !authors.is_empty(),
                "需为 {key} 补充许可原文"
            );
            writeln!(index, "  Apache-2.0 → THIRD-PARTY-APACHE-2.0.txt").unwrap();
        }
        for file in files {
            let text = read_text(&file).replace("\r\n", "\n");
            let id = match texts.iter().position(|prev| prev == &text) {
                Some(i) => i + 1,
                None => {
                    texts.push(text);
                    texts.len()
                }
            };
            writeln!(
                index,
                "  {} → [{id}]",
                file.strip_prefix(dir).unwrap().display()
            )
            .unwrap();
        }
    }
    for (id, text) in texts.iter().enumerate() {
        writeln!(index, "\n========== [{}] ==========\n{text}", id + 1).unwrap();
    }
    fs::write(root().join("assets/legal/third-party-full.txt"), index).unwrap();
    println!("{} 个依赖版本，{} 份独立文本", used.len(), texts.len());
}
