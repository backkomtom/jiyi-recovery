//! 界面使用的纯逻辑辅助：版本关联、文字差异对比、WPS 备份操作等。
//! 这些逻辑与具体控件无关，便于单独测试。

use jiyi_app::{
    engine, field, files, human, preview, running, wps, Hit, Result, Session, Source, Target,
};
use serde_json::{json, Value};
use std::path::Path;
use std::process::{Command, Stdio};

/// 相关版本匹配结果行。
#[derive(Clone)]
pub struct RelatedRow {
    /// 该版本在对照会话（当前会话或外部 WPS 会话）中的行下标
    pub index: usize,
    /// 展示文案
    pub label: String,
    /// 匹配原因（用于摘要对比等）
    pub reason: String,
}

fn version(h: &Hit) -> Value {
    let mut names = vec![];
    for file in std::iter::once(&h.name).chain(h.alternates.iter()) {
        let stem = Path::new(file)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let ext = Path::new(file)
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        names.push((stem, ext));
    }
    let inode = h
        .why
        .split("inode ")
        .nth(1)
        .and_then(|s| s.split_whitespace().next()?.parse::<u64>().ok())
        .map(|n| (0, n));
    json!({"names":names,"inode":inode,"size":h.size})
}

/// 读取候选文件的全文 SHA-256（用于判断两个版本内容是否一致）。
pub fn hash_hit(s: &Session, h: &Hit) -> Result<String> {
    if let Some(b) = &h.backup {
        let f = b.open()?;
        let value = engine::json_file("hash", &f)?;
        b.validate(&f)?;
        Ok(field(&value, "sha256").into())
    } else if h.encoded.is_empty() {
        s.src.check_hit(h)?;
        files::transfer(&s.src.file, s.src.size, &h.ranges, None)
    } else {
        s.src.check_hit(h)?;
        files::transfer_plan(&s.src.file, s.src.size, &h.ranges, None, &h.encoded)
    }
}

/// 是否为可做 WPS 备份关联 / 文字对比的文档类型。
pub fn is_document_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "wps"
            | "wpt"
            | "et"
            | "ett"
            | "dps"
            | "dpt"
            | "uot"
            | "uos"
            | "uop"
            | "uof"
            | "doc"
            | "docx"
            | "docm"
            | "dot"
            | "dotx"
            | "dotm"
            | "xls"
            | "xlsx"
            | "xlsm"
            | "xlsb"
            | "xlt"
            | "xltx"
            | "xltm"
            | "ppt"
            | "pptx"
            | "pptm"
            | "pps"
            | "ppsx"
            | "ppsm"
            | "potx"
            | "potm"
            | "odt"
            | "ods"
            | "odp"
            | "ott"
            | "ots"
            | "otp"
            | "rtf"
            | "pdf"
            | "ofd"
            | "txt"
            | "csv"
            | "md"
            | "epub"
            | "xps"
            | "oxps"
    )
}

/// 在 `other` 会话中查找与 `reference_session` 第 `id` 行相关的版本（名称、类型、inode、摘要）。
/// 最多返回 500 项。
pub fn related_versions(
    reference_session: &Session,
    id: usize,
    other: &Session,
    skip_index: Option<usize>,
) -> Result<Vec<RelatedRow>> {
    let reference = reference_session
        .index
        .rows
        .get(id)
        .ok_or("当前文件已不在结果中，请重新选择。")?;
    let mut list = Vec::new();
    let mut digest: Option<String> = None;
    for (batch, rows) in other.index.rows.chunks(512).enumerate() {
        running()?;
        let choices = rows.iter().map(version).collect::<Vec<_>>();
        let v = engine::json_input(
            "related",
            &serde_json::to_vec(&(version(reference), choices))?,
        )?;
        for (i, h) in rows.iter().enumerate() {
            let index = batch * 512 + i;
            if skip_index == Some(index) {
                continue;
            }
            let mut reason = v[i].as_str().unwrap_or("").to_string();
            if reason.is_empty() {
                continue;
            }
            if h.size == reference.size {
                if digest.is_none() {
                    digest = Some(hash_hit(reference_session, reference)?);
                }
                if digest.as_ref() == Some(&hash_hit(other, h)?) {
                    reason = "全文摘要一致".into();
                }
            }
            if reason != "digest" {
                list.push(RelatedRow {
                    index,
                    label: format!("{}　{}　{}", reason, h.name, human(h.size)),
                    reason,
                });
            }
            if list.len() >= 500 {
                return Ok(list);
            }
        }
    }
    Ok(list)
}

/// 逐行比较两段文本：返回（仅左侧出现的行，仅右侧出现的行，差异行数）。
/// 最多比较前 1000 行、显示前 100 行差异。
pub fn changed_lines(a: &str, b: &str) -> (String, String, usize) {
    let first = a.lines().take(1000).collect::<Vec<_>>();
    let second = b.lines().take(1000).collect::<Vec<_>>();
    let mut common = vec![vec![0u16; second.len() + 1]; first.len() + 1];
    for i in (0..first.len()).rev() {
        for j in (0..second.len()).rev() {
            common[i][j] = if first[i] == second[j] {
                1 + common[i + 1][j + 1]
            } else {
                common[i + 1][j].max(common[i][j + 1])
            };
        }
    }
    let (mut left, mut right) = (String::new(), String::new());
    let (mut i, mut j, mut count) = (0, 0, 0);
    while (i < first.len() || j < second.len()) && count < 100 {
        if i < first.len() && j < second.len() && first[i] == second[j] {
            i += 1;
            j += 1;
            continue;
        }
        if j == second.len() || i < first.len() && common[i + 1][j] >= common[i][j + 1] {
            left += &format!("第 {} 行    {}\n", i + 1, first[i]);
            i += 1;
        } else {
            right += &format!("第 {} 行    {}\n", j + 1, second[j]);
            j += 1;
        }
        count += 1;
    }
    (left, right, count)
}

/// 对比两份 WPS 备份的文字差异。
pub struct CompareData {
    pub tabs: [usize; 2],
    pub a_name: String,
    pub a_time: u32,
    pub b_name: String,
    pub b_time: u32,
    pub a_text: String,
    pub b_text: String,
    pub left: String,
    pub right: String,
    pub count: usize,
}

pub fn compare_backups(session: &mut Session, a: usize, b: usize) -> Result<CompareData> {
    let (ha, hb) = {
        let rows = &session.index.rows;
        if a >= rows.len() || b >= rows.len() {
            return Err("请选择两份备份".into());
        }
        (rows[a].clone(), rows[b].clone())
    };
    let (first, second) = if ha.time <= hb.time {
        (ha, hb)
    } else {
        (hb, ha)
    };
    let a_text = preview(&mut session.src, &first)?.text;
    let b_text = preview(&mut session.src, &second)?.text;
    let (left, right, count) = changed_lines(&a_text, &b_text);
    Ok(CompareData {
        tabs: [0; 2],
        a_name: first.name.clone(),
        a_time: first.time,
        b_name: second.name.clone(),
        b_time: second.time,
        b_text,
        a_text,
        left,
        right,
        count,
    })
}

/// 为导出/镜像/会话保存准备目标并校验来源。
pub fn prepare_target(src: &Source, dir: &Path, image: bool) -> Result<Target> {
    src.output(dir, image)
}

/// WPS 备份组键（与界面分组一致）。
pub fn wps_keys(rows: &[Hit]) -> (Vec<String>, std::collections::HashMap<String, usize>) {
    let mut keys = Vec::with_capacity(rows.len());
    let mut groups = std::collections::HashMap::new();
    for h in rows {
        let key = wps::group_name(h);
        *groups.entry(key.clone()).or_insert(0) += 1;
        keys.push(key);
    }
    (keys, groups)
}

/// 将焦点行包装为“原始字节 -> 预览图”的解码结果。
pub fn decode_preview_image(data: &[u8]) -> Option<image::RgbaImage> {
    if data.len() < 12 {
        return None;
    }
    let data = jiyi_core::embedded_jpeg(data).unwrap_or(data);
    let format = image::guess_format(data).ok()?;
    if !matches!(
        format,
        image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::Bmp
    ) {
        return None;
    }
    let reader = || {
        let mut reader = image::ImageReader::with_format(std::io::Cursor::new(data), format);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(16384);
        limits.max_image_height = Some(16384);
        limits.max_alloc = Some(64 * jiyi_app::MIB);
        reader.limits(limits);
        reader
    };
    let (width, height) = reader().into_dimensions().ok()?;
    if width == 0 || height == 0 || width.checked_mul(height)? > 4096 * 4096 {
        return None;
    }
    let img = reader().decode().ok()?;
    // 生成不超过 720 像素的缩略图，避免超大图像拖慢界面。
    let max = 720u32;
    let img = if img.width() > max || img.height() > max {
        let scale = max as f32 / img.width().max(img.height()) as f32;
        let w = ((img.width() as f32 * scale) as u32).max(1);
        let h = ((img.height() as f32 * scale) as u32).max(1);
        img.thumbnail_exact(w, h)
    } else {
        img
    };
    Some(img.to_rgba8())
}

/// 在后台线程调用，等待文件管理器应答时不阻塞界面。
pub fn open_directory(path: &Path) -> Result<()> {
    let path = std::path::absolute(path)?;
    if !path.metadata()?.is_dir() {
        return Err("目标不是目录".into());
    }
    #[cfg(target_os = "macos")]
    return run_opener(Command::new("open").arg(path));
    #[cfg(not(target_os = "macos"))]
    {
        let ukui = [
            "XDG_CURRENT_DESKTOP",
            "XDG_SESSION_DESKTOP",
            "DESKTOP_SESSION",
        ]
        .iter()
        .filter_map(|key| std::env::var(key).ok())
        .any(|session| is_ukui(&session));
        open_linux_directory(&path, ukui, run_opener)
    }
}

fn run_opener(cmd: &mut Command) -> Result<()> {
    let status = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(format!("{} {status}", cmd.get_program().to_string_lossy()).into());
    }
    Ok(())
}

#[cfg(any(not(target_os = "macos"), test))]
fn is_ukui(session: &str) -> bool {
    session
        .split([':', '/', '-', '.'])
        .any(|part| part.eq_ignore_ascii_case("ukui") || part.eq_ignore_ascii_case("kylin"))
}

#[cfg(any(not(target_os = "macos"), test))]
fn open_linux_directory(
    path: &Path,
    ukui: bool,
    mut run: impl FnMut(&mut Command) -> Result<()>,
) -> Result<()> {
    use percent_encoding::{percent_encode, NON_ALPHANUMERIC};
    use std::os::unix::ffi::OsStrExt;

    // 部分麒麟桌面把 inode/directory 关联到了磁盘占用分析器。
    if ukui && run(Command::new("peony").arg(path)).is_ok() {
        return Ok(());
    }

    // ShowFolders 接受 URI 数组。保留路径分隔符，编码逗号等 dbus-send 分隔符。
    const ESCAPES: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC.remove(b'/');
    let encoded = percent_encode(path.as_os_str().as_bytes(), ESCAPES);
    let mut request = Command::new("dbus-send");
    request.args([
        "--session",
        "--print-reply",
        "--reply-timeout=3000",
        "--dest=org.freedesktop.FileManager1",
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1.ShowFolders",
        &format!("array:string:file://{encoded}"),
        "string:",
    ]);
    if run(&mut request).is_ok() {
        return Ok(());
    }
    // 旧版麒麟使用 Caja，避免再次经过有问题的目录关联。
    let fallback = if ukui { "caja" } else { "xdg-open" };
    run(Command::new(fallback).arg(path))
}

/// 用内核平台标识构建目标，架构由调用方另列。
pub fn os_name() -> &'static str {
    match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "macOS",
        other => other,
    }
}

/// 本机软件包版本清单（仅 Linux，读取 dpkg-query）。
pub fn package_versions() -> Result<String> {
    #[cfg(target_os = "linux")]
    {
        let packages = [
            "libc6",
            "libgcc-s1",
            "libgcc1",
            "libgl1",
            "libegl1",
            "libgl1-mesa-dri",
            "libx11-6",
            "libxkbcommon0",
            "libxkbcommon-x11-0",
            "libwayland-client0",
            "fonts-noto-cjk",
            "curl",
            "openssl",
            "pkexec",
            "policykit-1",
            "dpkg",
            "jiyi-recovery",
        ];
        let output = std::process::Command::new("/usr/bin/dpkg-query")
            .args([
                "-W",
                "-f=${db:Status-Abbrev} ${binary:Package}    ${Version}\n",
            ])
            .args(packages)
            .output()?;
        let text = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| line.as_bytes().get(1) == Some(&b'i'))
            .filter_map(|line| line.get(4..))
            .collect::<Vec<_>>()
            .join("\n");
        if text.is_empty() {
            return Err("无法读取本机软件包版本，请检查 dpkg-query。".into());
        }
        Ok(text)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err("软件包版本查询仅在 Linux 桌面版可用".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ukui_opens_the_directory_directly_in_peony() {
        for session in [
            "UKUI",
            "X-UKUI:GNOME",
            "/usr/share/xsessions/ukui.desktop",
            "kylin",
        ] {
            assert!(is_ukui(session));
        }
        assert!(!is_ukui("GNOME:GNOME-Classic"));
        let path = Path::new("/tmp/恢复 #1, 100%");
        let mut calls = vec![];
        open_linux_directory(path, true, |cmd| {
            calls.push(cmd.get_program().to_owned());
            assert!(cmd.get_args().eq([path.as_os_str()]));
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, ["peony"]);
    }

    #[test]
    fn directory_fallback_requests_one_folder_and_avoids_ukui_mime_association() {
        let path = Path::new("/tmp/中 #1, 100%");
        for (ukui, expected) in [
            (true, vec!["peony", "dbus-send", "caja"]),
            (false, vec!["dbus-send", "xdg-open"]),
        ] {
            let mut calls = vec![];
            let result = open_linux_directory(path, ukui, |cmd| {
                calls.push(cmd.get_program().to_owned());
                if cmd.get_program() == "dbus-send" {
                    assert!(cmd.get_args().skip(5).eq([
                        "org.freedesktop.FileManager1.ShowFolders",
                        "array:string:file:///tmp/%E4%B8%AD%20%231%2C%20100%25",
                        "string:",
                    ]));
                }
                Err("模拟启动失败".into())
            });
            assert!(result.is_err());
            assert_eq!(calls, expected);
        }
    }

    #[test]
    fn preview_accepts_supported_images_and_bounds_untrusted_dimensions() {
        let mut bmp = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(24, 24)
            .write_to(&mut bmp, image::ImageFormat::Bmp)
            .unwrap();
        let mut data = bmp.into_inner();
        assert_eq!(decode_preview_image(&data).unwrap().dimensions(), (24, 24));
        for (w, h) in [(0u32, 1u32), (20000, 20000), (16385, 1), (5000, 5000)] {
            data[18..22].copy_from_slice(&w.to_le_bytes());
            data[22..26].copy_from_slice(&h.to_le_bytes());
            assert!(decode_preview_image(&data).is_none());
        }
    }

    #[test]
    fn document_ext_classification() {
        for ext in [
            "doc", "DOCX", "wps", "et", "dps", "pdf", "rtf", "txt", "csv", "xlsx", "pptx", "odt",
        ] {
            assert!(is_document_ext(ext), "{ext} 应视为文档类");
        }
        for ext in ["png", "jpg", "mp4", "zip", "rs", "json", "sqlite", ""] {
            assert!(!is_document_ext(ext), "{ext} 不应视为文档类");
        }
    }

    #[test]
    fn changed_lines_reports_both_sides() {
        let a = "a\nb\nc\nd\n";
        let b = "a\nB\nc\nD\nE\n";
        let (left, right, count) = changed_lines(a, b);
        assert_eq!(count, 5);
        assert!(left.contains("第 2 行    b"));
        assert!(left.contains("第 4 行    d"));
        assert!(right.contains("第 2 行    B"));
        assert!(right.contains("第 4 行    D"));
        assert!(right.contains("第 5 行    E"));
    }

    #[test]
    fn changed_lines_caps_output() {
        let a: String = (0..200).map(|i| format!("old-{i}\n")).collect();
        let b: String = (0..200).map(|i| format!("new-{i}\n")).collect();
        let (_, _, count) = changed_lines(&a, &b);
        assert_eq!(count, 100);
    }

    #[test]
    fn wps_keys_group_same_stem_and_ext() {
        let mk = |id: usize, name: &str, time: u32| Hit {
            id,
            name: name.into(),
            ext: Path::new(name)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .into(),
            size: 10,
            grade: "A".into(),
            why: String::new(),
            time,
            mode: "wps".into(),
            ranges: vec![(0, 10)],
            encoded: vec![],
            selected: 0,
            sample: None,
            path_state: String::new(),
            alternates: vec![],
            current: 0,
            chosen: 0,
            assessment: String::new(),
            assessment_detail: String::new(),
            ..Default::default()
        };
        let rows = vec![
            mk(1, "会议纪要202612200930.docx", 3),
            mk(2, "会议纪要202612200931.docx", 2),
            mk(3, "预算.xlsx", 1),
        ];
        let (keys, groups) = wps_keys(&rows);
        assert_eq!(keys[0], keys[1]);
        assert_ne!(keys[0], keys[2]);
        assert_eq!(groups[&keys[0]], 2);
        assert_eq!(groups[&keys[2]], 1);
    }
}
