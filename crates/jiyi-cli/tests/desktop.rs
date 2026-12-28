//! Exercise the regular CLI and its embedded worker. Inputs and outputs live in
//! a private directory. All session fixtures start with a fresh scan.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Case(PathBuf);
impl Case {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "jiyi-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn call(&self, args: &[&str], ok: bool) -> Vec<Value> {
        let output = Command::new(env!("CARGO_BIN_EXE_jiyi-recover"))
            .args(["--cli", "--live", "--agree"])
            .args(args)
            .current_dir(&self.0)
            .env("XDG_CONFIG_HOME", self.file("config"))
            .output()
            .unwrap();
        assert_eq!(
            output.status.success(),
            ok,
            "{args:?}  {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!self.file("config").exists());
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect()
    }
    fn scan(&self) {
        let mut image = vec![23; 512];
        image.extend_from_slice(CONTACT);
        image.resize(16384, 0);
        fs::write(self.file("disk.img"), &image).unwrap();
        let rows = self.call(
            &["scan", "disk.img", "--mode", "deep", "-s", "case.jiyi"],
            true,
        );
        assert_eq!(rows[0]["ext"], "vcf");
        assert_eq!(fs::read(self.file("disk.img")).unwrap(), image);
    }
}
impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
const CONTACT: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Offline\r\nEND:VCARD\r\n";

fn seal_session(mut text: String, count: usize) -> String {
    let footer = serde_json::json!({
        "end": true,
        "count": count,
        "sha256": format!("{:x}", Sha256::digest(text.as_bytes()))
    });
    text.push_str(&format!("{footer}\n"));
    text
}

// 目标 Linux 文件系统允许非 UTF-8 字节序列，开发机的 APFS 拒绝创建此类文件。
#[cfg(target_os = "linux")]
#[test]
fn cli_preserves_non_utf8_source_and_session_paths() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let d = Case::new();
    let source = OsStr::from_bytes(b"disk-\xfd.img");
    let session = OsStr::from_bytes(b"case-\xfc.jiyi");
    let mut data = CONTACT.to_vec();
    data.resize(8192, 0);
    fs::write(d.0.join(source), data).unwrap();
    let run = |action: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_jiyi-recover"))
            .current_dir(&d.0)
            .args(["--live", "--agree", action])
            .arg(source)
            .arg("-s")
            .arg(session)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    let scan = run("scan");
    assert!(d.0.join(session).is_file());
    assert_eq!(run("list"), scan);
}

#[test]
fn version_accepts_global_options_without_recording_consent() {
    let d = Case::new();
    let version = Command::new(env!("CARGO_BIN_EXE_jiyi-recover"))
        .env("XDG_CONFIG_HOME", d.file("config"))
        .args(["--agree", "--version"])
        .output()
        .unwrap();
    assert!(!d.file("config").exists());
    assert_eq!(
        String::from_utf8(version.stdout).unwrap().trim(),
        env!("CARGO_PKG_VERSION")
    );
}

#[test]
fn session_import_rejects_oversized_names_and_inconsistent_checkpoint() {
    let d = Case::new();
    d.scan();
    let data = fs::read_to_string(d.file("case.jiyi")).unwrap();
    let mut lines = data.lines();
    let mut meta: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    let entry: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    let check = |meta: &Value, n: usize, ok: bool| {
        let mut text = format!("{meta}\n");
        for i in 0..3 {
            let mut row = entry.clone();
            row["id"] = Value::from(i + 1);
            row["alternates"] = serde_json::json!(vec!["a".repeat(4096); n]);
            row["ranges"][0][0] = Value::from(512 + i * 128);
            text.push_str(&format!("{row}\n"));
        }
        fs::write(d.file("changed.jiyi"), seal_session(text, 3)).unwrap();
        d.call(&["list", "disk.img", "-s", "changed.jiyi"], ok)
    };
    assert_eq!(check(&meta, 15, true).len(), 3);
    assert!(check(&meta, 16, false).is_empty());
    meta["checkpoints"]["deep"]["restricted"] = Value::from(2);
    meta["checkpoints"]["deep"]["regions"] = serde_json::json!([[0, 512], [0, 512]]);
    assert!(check(&meta, 1, false).is_empty());
}

#[test]
fn only_marked_v1_sessions_import_and_resume() {
    let d = Case::new();
    d.scan();
    let original = fs::read_to_string(d.file("case.jiyi")).unwrap();
    let mut lines = original.lines();
    let header: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    assert_eq!(header["schema"], "org.jiyi.recovery.session");
    assert_eq!(header["session_format"], 1);
    assert_eq!(header["agreement"], jiyi_app::POLICY);
    let row = lines.next().unwrap();
    assert_eq!(seal_session(format!("{header}\n{row}\n"), 1), original);
    // A policy revision does not change the session format.
    let mut previous = header.clone();
    previous["agreement"] = "1".into();
    previous["version"] = "0.1.1".into();
    let stream = seal_session(format!("{previous}\n{row}\n"), 1);
    fs::write(d.file("previous.jiyi"), stream).unwrap();
    assert_eq!(
        d.call(&["list", "disk.img", "-s", "previous.jiyi"], true)
            .len(),
        1
    );
    for key in ["schema", "session_format", "checkpoints"] {
        let mut invalid = header.clone();
        invalid.as_object_mut().unwrap().remove(key);
        let stream = seal_session(format!("{invalid}\n{row}\n"), 1);
        fs::write(d.file("renamed.jiyi"), stream).unwrap();
        d.call(&["list", "disk.img", "-s", "renamed.jiyi"], false);
    }
    let mut invalid = header;
    invalid["session_format"] = 2.into();
    let stream = seal_session(format!("{invalid}\n{row}\n"), 1);
    fs::write(d.file("renamed.jiyi"), stream).unwrap();
    d.call(
        &[
            "scan",
            "disk.img",
            "--resume",
            "renamed.jiyi",
            "-s",
            "new.jiyi",
        ],
        false,
    );
    assert!(!d.file("new.jiyi").exists());
    fs::write(d.file("renamed.jsonl"), &original).unwrap();
    d.call(&["list", "disk.img", "-s", "renamed.jsonl"], false);
    let rejected = Command::new(env!("CARGO_BIN_EXE_jiyi-recover"))
        .current_dir(&d.0)
        .args([
            "--live",
            "--agree",
            "scan",
            "missing.img",
            "-s",
            "invalid.jsonl",
        ])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("扩展名为 .jiyi"));
    assert!(!d.file("invalid.jsonl").exists());
    let crlf = original.replace('\n', "\r\n");
    fs::write(d.file("input.JIYI"), &crlf).unwrap();
    let rows = d.call(
        &[
            "scan",
            "disk.img",
            "--resume",
            "input.JIYI",
            "-s",
            "new.jiyi",
        ],
        true,
    );
    assert_eq!(rows, d.call(&["list", "disk.img", "-s", "case.jiyi"], true));
    assert_eq!(fs::read_to_string(d.file("input.JIYI")).unwrap(), crlf);
    let new = fs::read_to_string(d.file("new.jiyi")).unwrap();
    let header: Value = serde_json::from_str(new.lines().next().unwrap()).unwrap();
    assert_eq!(header["version"], env!("CARGO_PKG_VERSION"));
    let preview = d.call(&["preview", "disk.img", "-s", "new.jiyi", "1"], true);
    assert_eq!(preview[0]["text"].as_str().unwrap().as_bytes(), CONTACT);
}

#[test]
fn explicit_salvage_clears_choices_and_checkpoints_only_after_truncation() {
    use jiyi_app::{Access, Session, Source};
    std::env::set_var("JIYI_ENGINE", env!("CARGO_BIN_EXE_jiyi-recover"));
    let d = Case::new();
    d.scan();
    let data = fs::read_to_string(d.file("case.jiyi")).unwrap();
    let mut lines = data.lines();
    let header = lines.next().unwrap();
    let mut row: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    row["selected"] = 1.into();
    let saved = format!("{header}\n{row}\n");
    let path = d.file("copy.jiyi");
    fs::write(&path, seal_session(saved.clone(), 1)).unwrap();
    let mut session =
        Session::new(Source::open(&d.file("disk.img"), false, Access::Desktop).unwrap());
    session.load(&path, false).unwrap();
    assert_eq!(session.index.rows[0].selected, 1);
    assert!(session.points["deep"].complete);
    let mut invalid: Value = serde_json::from_str(header).unwrap();
    invalid.as_object_mut().unwrap().remove("schema");
    for rejected in [
        format!("{invalid}\n{row}\n"),
        format!("{saved}{{\"end\":true}}\n"),
        seal_session(saved.clone(), 2),
    ] {
        fs::write(&path, rejected).unwrap();
        assert!(session.load(&path, true).is_err());
        assert_eq!(session.index.rows[0].selected, 1);
        assert!(session.points["deep"].complete);
    }
    fs::write(&path, format!("{saved}{{\"end\":")).unwrap();
    assert!(session
        .load(&path, false)
        .unwrap_err()
        .to_string()
        .starts_with("partial:"));
    assert_eq!(session.index.rows[0].selected, 1);
    session.load(&path, true).unwrap();
    assert_eq!(session.index.rows[0].selected, 0);
    assert!(session.points.is_empty());
    assert!(session.notice.contains("截断"));
}

#[test]
fn session_preview_export_and_recheck() {
    let d = Case::new();
    d.scan();
    let before = fs::read(d.file("case.jiyi")).unwrap();
    let assessed = d.call(
        &[
            "list",
            "disk.img",
            "-s",
            "case.jiyi",
            "--type",
            "vcf",
            "--assess",
        ],
        true,
    );
    assert_eq!(assessed.len(), 1);
    assert_eq!(assessed[0]["selected"], 0);
    assert!(!assessed[0]["assessment"].as_str().unwrap().is_empty());
    assert_eq!(fs::read(d.file("case.jiyi")).unwrap(), before);
    let rows = d.call(&["preview", "disk.img", "-s", "case.jiyi", "1"], true);
    assert!(rows[0]["text"].as_str().unwrap().contains("Offline"));
    let report = d.call(
        &[
            "recover",
            "disk.img",
            "-s",
            "case.jiyi",
            "-o",
            ".",
            "--type",
            "vcf",
        ],
        true,
    );
    let dir = Path::new(report[0]["directory"].as_str().unwrap());
    let manifest = dir.join("manifest.json");
    let file = manifest.to_str().unwrap();
    assert_eq!(d.call(&["verify", file], true)[0]["verified"], 1);
    let info: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    assert_eq!(info["schema"], "org.jiyi.recovery.manifest");
    assert_eq!(info["manifest_format"], 1);
    let copy = dir.join(info["results"][0]["path"].as_str().unwrap());
    assert_eq!(fs::read(&copy).unwrap(), CONTACT);
    fs::write(copy, b"edited").unwrap();
    d.call(&["verify", file], false);
}
#[test]
fn source_change_bad_trailer_and_overwrite_are_rejected() {
    let d = Case::new();
    d.scan();
    let session = d.file("case.jiyi");
    let original = fs::read(&session).unwrap();
    d.call(
        &["scan", "disk.img", "--mode", "deep", "-s", "case.jiyi"],
        false,
    );
    assert_eq!(fs::read(&session).unwrap(), original);
    fs::write(d.file("truncated.jiyi"), &original[..original.len() - 13]).unwrap();
    d.call(&["list", "disk.img", "-s", "truncated.jiyi"], false);
    fs::write(d.file("disk.img"), vec![0; 16384]).unwrap();
    d.call(&["list", "disk.img", "-s", "case.jiyi"], false);
}
#[test]
fn wps_versions_keep_extensions_and_ignore_symlinks() {
    let d = Case::new();
    let folder = d.file("backup");
    fs::create_dir(&folder).unwrap();
    for ext in ["wps", "et", "dps"] {
        fs::write(folder.join(format!("会议.{ext}.bak")), b"example").unwrap()
    }
    std::os::unix::fs::symlink(folder.join("会议.et.bak"), folder.join("linked.et")).unwrap();
    let rows = d.call(&["wps", "backup"], true);
    assert_eq!(rows.len(), 3);
    let out = d.call(&["wps", "backup", "-o", ".", "--all"], true);
    assert_eq!(out[0]["duplicates"], 2);
}
#[test]
fn legacy_office_and_wps_streams_round_trip() {
    use std::io::{Cursor, Write};

    // Minimal CFB fixtures with one Word piece, a BIFF cell, or a PowerPoint text atom.
    let d = Case::new();
    let mut word = vec![0u8; 512];
    word[0..2].copy_from_slice(&0xa5ecu16.to_le_bytes());
    word[34..36].copy_from_slice(&22u16.to_le_bytes());
    word[48..52].copy_from_slice(&2u32.to_le_bytes());
    word[124..126].copy_from_slice(&34u16.to_le_bytes());
    word[394..398].copy_from_slice(&21u32.to_le_bytes());
    word.extend("正文".encode_utf16().flat_map(u16::to_le_bytes));
    let mut table = vec![0u8; 21];
    table[0] = 2;
    table[1..5].copy_from_slice(&16u32.to_le_bytes());
    table[9..13].copy_from_slice(&2u32.to_le_bytes());
    table[15..19].copy_from_slice(&512u32.to_le_bytes());
    let mut workbook = vec![9, 8, 4, 0, 0, 6, 5, 0, 3, 2, 14, 0, 1, 0, 1, 0, 0, 0];
    workbook.extend_from_slice(&68000f64.to_le_bytes());
    workbook.extend_from_slice(&[10, 0, 0, 0]); // BIFF EOF
    let mut slides = vec![15, 0, 232, 3, 12, 0, 0, 0, 0, 0, 160, 15, 4, 0, 0, 0];
    slides.extend("演示".encode_utf16().flat_map(u16::to_le_bytes));
    let cases = [
        ("doc", "WordDocument", &word, "正文"),
        ("xls", "Workbook", &workbook, "68000"),
        ("ppt", "PowerPoint Document", &slides, "演示"),
        ("wps", "WpsDocument", &word, "正文"),
        ("et", "EtDocument", &workbook, "68000"),
        ("dps", "DpsDocument", &slides, "演示"),
    ];
    let mut image = Vec::new();
    let mut originals = Vec::new();
    for (ext, stream, bytes, _) in cases {
        let mut doc = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        doc.create_stream(stream).unwrap().write_all(bytes).unwrap();
        if matches!(ext, "doc" | "wps") {
            doc.create_stream("0Table")
                .unwrap()
                .write_all(&table)
                .unwrap();
        }
        let data = doc.into_inner().into_inner();
        image.extend_from_slice(&data);
        image.extend_from_slice(&[0; 513]);
        originals.push(data);
    }
    fs::write(d.file("office.img"), image).unwrap();
    let rows = d.call(
        &["scan", "office.img", "--mode", "deep", "-s", "office.jiyi"],
        true,
    );
    assert_eq!(rows.len(), cases.len());
    for (row, (ext, _, _, expected)) in rows.iter().zip(cases) {
        assert_eq!(row["ext"], ext);
        let id = row["id"].to_string();
        let preview = d.call(&["preview", "office.img", "-s", "office.jiyi", &id], true);
        assert!(
            preview[0]["text"].as_str().unwrap().contains(expected),
            "{ext}"
        );
    }
    let result = d.call(
        &[
            "recover",
            "office.img",
            "-s",
            "office.jiyi",
            "-o",
            ".",
            "--all",
            "--streams",
        ],
        true,
    );
    assert_eq!(result[0]["written"], 6);
    assert_eq!(result[0]["streams"], 8);
    let dir = Path::new(result[0]["directory"].as_str().unwrap());
    let manifest = dir.join("manifest.json");
    let info: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    for (copy, bytes) in info["results"].as_array().unwrap().iter().zip(originals) {
        assert_eq!(
            fs::read(dir.join(copy["path"].as_str().unwrap())).unwrap(),
            bytes
        );
    }
    let verify = ["verify", manifest.to_str().unwrap()];
    assert_eq!(d.call(&verify, true)[0]["verified"], 14);
    fs::write(dir.join("salvage/1/WordDocument.bin"), b"changed").unwrap();
    d.call(&verify, false);
}

#[test]
fn both_imaging_modes_round_trip() {
    let d = Case::new();
    d.scan();
    for option in [None, Some("--rescue")] {
        let mut args = vec!["image", "disk.img", "-o", "."];
        args.extend(option);
        let out = d.call(&args, true);
        let result = out[0]["image"].as_str().unwrap();
        assert_eq!(
            fs::read(result).unwrap(),
            fs::read(d.file("disk.img")).unwrap()
        )
    }
}

#[test]
fn rescue_map_requires_v1_identity_before_creating_output() {
    use jiyi_app::{imaging::Map, Access, Source};
    let d = Case::new();
    d.scan();
    let source = Source::open(&d.file("disk.img"), false, Access::CommandLine).unwrap();
    let image = fs::read(d.file("disk.img")).unwrap();
    let prefix = &image[..4096];
    fs::write(d.file("rescue.img.partial"), prefix).unwrap();
    let mut data = serde_json::json!({
        "schema": "org.jiyi.recovery.rescue", "format": 1,
        "size": source.size, "source": source.identity,
        "offset": prefix.len(), "gaps": [], "modified": source.modified(),
        "sha256": format!("{:x}", Sha256::digest(prefix))
    });
    let record: Map = serde_json::from_value(data.clone()).unwrap();
    data["checksum"] = record.seal().unwrap().into();
    let map = d.file("rescue.map.json");
    let mut unmarked = data.clone();
    unmarked.as_object_mut().unwrap().remove("schema");
    fs::write(&map, unmarked.to_string()).unwrap();
    fs::create_dir(d.file("output")).unwrap();
    let resume = [
        "image",
        "disk.img",
        "-o",
        "output",
        "--resume-map",
        "rescue.map.json",
    ];
    let gaps = ["gap-map", "rescue.map.json"];
    d.call(&gaps, false);
    d.call(&resume, false);
    assert_eq!(fs::read_dir(d.file("output")).unwrap().count(), 0);
    fs::write(&map, data.to_string()).unwrap();
    assert_eq!(d.call(&gaps, true)[0]["read"], prefix.len());
    let result = d.call(&resume, true);
    assert_eq!(
        fs::read(result[0]["image"].as_str().unwrap()).unwrap(),
        image
    );
    assert_eq!(fs::read(d.file("rescue.img.partial")).unwrap(), prefix);
}

#[test]
fn failed_session_import_does_not_publish_a_new_file() {
    let d = Case::new();
    d.scan();
    let mut rows = fs::read_to_string(d.file("case.jiyi")).unwrap();
    rows = rows.replace(".vcf", ".exe");
    fs::write(d.file("changed.jiyi"), rows).unwrap();
    d.call(
        &[
            "scan",
            "disk.img",
            "--resume",
            "changed.jiyi",
            "-s",
            "new.jiyi",
        ],
        false,
    );
    assert!(!d.file("new.jiyi").exists())
}

#[test]
fn targeting_respects_exact_boundaries_and_restores_settings() {
    let d = Case::new();
    let mut bytes = vec![0u8; 4096];
    for pos in [512, 1024, 1539, 2048] {
        bytes[pos..pos + CONTACT.len()].copy_from_slice(CONTACT);
    }
    let kml = b"<kml><Document/></kml>";
    bytes[1152..1152 + kml.len()].copy_from_slice(kml);
    fs::write(d.file("disk.img"), &bytes).unwrap();
    let rows = d.call(
        &[
            "scan",
            "disk.img",
            "--types",
            ".VCF",
            "--range",
            "1KiB:2KiB",
            "--align",
            "512",
            "-s",
            "scope.jiyi",
        ],
        true,
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["ranges"][0][0], 1024);
    let again = d.call(
        &[
            "scan",
            "disk.img",
            "--resume",
            "scope.jiyi",
            "-s",
            "again.jiyi",
        ],
        true,
    );
    assert_eq!(rows, again);
    let header = fs::read_to_string(d.file("again.jiyi")).unwrap();
    let meta: Value = serde_json::from_str(header.lines().next().unwrap()).unwrap();
    assert_eq!(meta["position"], 2048);
    assert_eq!(meta["checkpoints"]["deep"]["scope"]["align"], 512);
    let report = d.call(&["report", "disk.img", "-s", "again.jiyi", "-o", "."], true);
    let path = Path::new(report[0]["directory"].as_str().unwrap());
    assert!(fs::read_to_string(path.join("directory.html"))
        .unwrap()
        .contains(".vcf"));
    assert!(fs::read_to_string(path.join("report.html"))
        .unwrap()
        .contains("定向扫描"));
    let more = d.call(
        &[
            "scan",
            "disk.img",
            "--resume",
            "scope.jiyi",
            "--types",
            "kml",
        ],
        true,
    );
    assert_eq!(more.len(), 2);
    let clipped = d.call(
        &["scan", "disk.img", "--range", "1024:1040", "--types", "vcf"],
        true,
    );
    assert!(clipped.is_empty());
    for (key, value) in [
        ("--align", "4"),
        ("--range", "3:3"),
        ("--range", "0:5KiB"),
        ("--types", "unknown"),
        ("--volume", "513"),
    ] {
        d.call(&["scan", "disk.img", key, value, "-s", "bad.jiyi"], false);
        assert!(!d.file("bad.jiyi").exists());
    }
    assert_eq!(fs::read(d.file("disk.img")).unwrap(), bytes);
}

#[test]
fn candidate_selection_and_no_overwrite() {
    let d = Case::new();
    let xml = b"<kml><Document/></kml>";
    let bytes = [CONTACT, xml].concat();
    fs::write(d.file("disk.img"), &bytes).unwrap();
    let rows = d.call(
        &["scan", "disk.img", "--mode", "deep", "-s", "case.jiyi"],
        true,
    );
    assert_eq!(rows.len(), 2);
    let xml_id = rows.iter().find(|r| r["ext"] == "kml").unwrap()["id"].to_string();
    let out = d.call(
        &[
            "recover",
            "disk.img",
            "-s",
            "case.jiyi",
            "-o",
            ".",
            "--ids",
            &xml_id,
        ],
        true,
    );
    assert_eq!(out[0]["written"], 1);
    let dir = Path::new(out[0]["directory"].as_str().unwrap());
    let copy = std::fs::read_dir(dir.join("files"))
        .unwrap()
        .flat_map(|e| std::fs::read_dir(e.unwrap().path()).unwrap())
        .map(|e| e.unwrap().path())
        .next()
        .unwrap();
    assert_eq!(fs::read(&copy).unwrap(), xml);
    assert_eq!(fs::read(d.file("disk.img")).unwrap(), bytes);
}

#[test]
fn volume_search_crosses_window_and_rejects_unconfirmed_boot_sector() {
    let d = Case::new();
    let base = (4 << 20) - 512;
    let mut data = vec![0u8; base + 65536];
    let b = &mut data[base..];
    b[3..11].copy_from_slice(b"NTFS    ");
    b[11..13].copy_from_slice(&512u16.to_le_bytes());
    b[13] = 1;
    b[64] = (-10i8) as u8;
    b[40..48].copy_from_slice(&128u64.to_le_bytes());
    b[48..56].copy_from_slice(&8u64.to_le_bytes());
    b[510..512].copy_from_slice(&[85, 170]);
    fs::write(d.file("disk.img"), &data).unwrap();
    assert!(d.call(&["partitions", "disk.img"], true).is_empty());
    data[base + 4096..base + 4104].copy_from_slice(b"FILE\x30\0\x03\0");
    fs::write(d.file("disk.img"), &data).unwrap();
    let list = d.call(&["partitions", "disk.img"], true);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["base"], base);
    assert_eq!(list[0]["fs"], "NTFS");
    assert!(d
        .call(&["partitions", "disk.img", "--range", "0:4MiB"], true)
        .is_empty());
}

#[test]
fn fragmented_conflicts_survive_selection_export_and_verification() {
    let d = Case::new();
    d.scan();
    let original = fs::read_to_string(d.file("case.jiyi")).unwrap();
    let header = original.lines().next().unwrap();
    let mut text = format!("{header}\n");
    for (id, ranges) in [
        (1, vec![(800, 64), (512, 64)]),
        (2, vec![(540, 12)]),
        (3, vec![(820, 80)]),
        (4, vec![(900, 4)]),
    ] {
        let row = serde_json::json!({"id":id,"name":format!("f{id}.bin"),"ranges":ranges,
            "mode":"quick","grade":if id==2 {"D"}else{"B"},"time":0,"why":"inode"});
        text.push_str(&format!("{row}\n"));
    }
    fs::write(d.file("overlap.jiyi"), seal_session(text, 4)).unwrap();
    let rows = d.call(&["list", "disk.img", "-s", "overlap.jiyi"], true);
    for row in &rows[..3] {
        assert_eq!(row["conflict_group"], 1);
        assert!(row["why"].as_str().unwrap().contains("共用数据块"));
    }
    assert_eq!(rows[0]["grade"], "C");
    assert_eq!(rows[1]["grade"], "D");
    assert_eq!(rows[2]["overlap_with"], 1);
    assert_eq!(rows[3]["grade"], "B");
    let result = d.call(
        &[
            "recover",
            "disk.img",
            "-s",
            "overlap.jiyi",
            "-o",
            ".",
            "--ids",
            "2",
        ],
        true,
    );
    let root = Path::new(result[0]["directory"].as_str().unwrap());
    let manifest = root.join("manifest.json");
    let data: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    assert_eq!(data["warnings"], 1);
    assert_eq!(data["results"][0]["overlap_with"], 1);
    let page = fs::read_to_string(root.join("report.html")).unwrap();
    assert!(page.contains("冲突组 1") && page.contains("#1 #2 #3"));
    let verified = d.call(&["verify", manifest.to_str().unwrap()], true);
    assert_eq!(verified[0]["conflicts"], 1);
}

#[test]
fn session_rejects_duplicate_ids_and_unsafe_names_before_export() {
    let d = Case::new();
    d.scan();
    let data = fs::read_to_string(d.file("case.jiyi")).unwrap();
    let mut lines = data.lines();
    let header = lines.next().unwrap();
    let row = lines.next().unwrap();
    for (id, name, alt) in [
        (1, "doc.txt", "old"),
        (2, "../../etc/passwd", "old"),
        (2, "/tmp/evil", "old"),
        (2, "ok", "a/../b"),
        (2, r"..\temp\evil", "old"),
    ] {
        let other = serde_json::json!({"id":id,"name":name,"alternates":[alt],"ranges":[[200,8]],"mode":"quick","grade":"B","why":"test","time":0});
        fs::write(
            d.file("bad.jiyi"),
            seal_session(format!("{header}\n{row}\n{other}\n"), 2),
        )
        .unwrap();
        d.call(&["list", "disk.img", "-s", "bad.jiyi"], false);
    }
}

#[test]
fn targeted_deep_scan_uses_structural_bounds_for_new_types() {
    let d = Case::new();
    let xml = b"<?xml version=\"1.0\"?><graphml><graph/></graphml>";
    let rss = b"<rss><channel><title>test</title></channel></rss>";
    let pal = b"RIFF\x14\0\0\0PAL data\x08\0\0\0\0\x03\x01\0\x44\x22\x11\0";
    let mut img = [xml.as_slice(), rss, pal, b"<graphml>truncated"].concat();
    img.resize(4096, 0x41);
    img.extend_from_slice(&pal[..24]);
    fs::write(d.file("forms.img"), img).unwrap();
    let hits = d.call(
        &[
            "scan",
            "forms.img",
            "--mode",
            "deep",
            "--types",
            "graphml,pal",
        ],
        true,
    );
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0]["size"], xml.len());
    assert_eq!(hits[1]["ext"], "pal");
    assert_eq!(hits[1]["size"], pal.len());
}

#[test]
fn deep_scan_follows_pdf_revisions_without_absorbing_neighbors() {
    let d = Case::new();
    let body = "%PDF-1.7\n1 0 obj\n<</Type/Catalog>>\nendobj\n2 0 obj\n<</Length 6>>\nstream\n%%EOF\nendstream\nendobj\n";
    let offset = body.len();
    let first = format!("{body}xref\n0 1\n0000000000 65535 f \ntrailer\n<</Size 3 /Root 1 0 R>>\nstartxref\n{offset}\n%%EOF\r\n");
    let second = format!("{first}3 0 obj\n({})\nendobj\n", "x".repeat(9000));
    let updated = format!("{second}xref\n3 1\n{:010} 00000 n \ntrailer\n<</Size 4 /Prev {offset}>>\nstartxref\n{}\n%%EOF\n",first.len(),second.len());
    let broken = updated.replace(&format!("/Prev {offset}"), "/Prev 0");
    let mut image = b"%PDF-1.7\nplain text\n%%EOF\n{\\rtfake}".to_vec();
    image.extend(updated.as_bytes());
    image.extend(first.as_bytes());
    image.extend(broken.as_bytes());
    image.extend(b"{\\rtf1\\bin3 }}} abc}");
    image.resize(32768, 0);
    fs::write(d.file("docs.img"), image).unwrap();
    let rows = d.call(
        &["scan", "docs.img", "--mode", "deep", "--types", "pdf,rtf"],
        true,
    );
    let sizes: Vec<_> = rows
        .iter()
        .map(|r| r["size"].as_u64().unwrap() as usize)
        .collect();
    assert_eq!(
        sizes,
        [
            updated.len(),
            first.len(),
            first.len(),
            br"{\rtf1\bin3 }}} abc}".len()
        ]
    );
    assert_eq!(rows[0]["grade"], "B");
    assert_eq!(rows[1]["grade"], "B");
    assert_eq!(rows[2]["grade"], "C");
    assert_eq!(rows[3]["grade"], "B");
}

#[test]
fn mail_and_database_scopes_return_only_whole_records_or_marked_prefixes() {
    use std::io::{Cursor, Write};
    let d = Case::new();
    let message=b"From: test@example.org\r\nDate: Sat, 12 Dec 2026 11:45:00 +0000\r\nSubject: test\r\n\r\nHello\r\n";
    let mailbox = [
        b"From test@example.org Sat Dec 12 11:45:00 2026\n".as_slice(),
        message,
    ]
    .concat()
    .repeat(2);
    let mut msg = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    msg.create_stream("__properties_version1.0")
        .unwrap()
        .write_all(&[0; 48])
        .unwrap();
    msg.create_stream("__substg1.0_0037001F")
        .unwrap()
        .write_all(b"A\0")
        .unwrap();
    let mut files = vec![
        ("eml", message.to_vec()),
        ("mbox", mailbox),
        ("msg", msg.into_inner().into_inner()),
    ];
    for (name, engine, version) in [("mdb", b"Jet", 1), ("accdb", b"ACE", 2)] {
        let mut data = vec![0u8; 3 * 4096];
        data[..20].copy_from_slice(b"\0\x01\0\0Standard Jet DB\0");
        data[13..16].copy_from_slice(engine);
        data[20] = version;
        data[4096..4098].copy_from_slice(&[1, 1]);
        data[4100] = 2;
        data[8192..8194].copy_from_slice(&[2, 1]);
        files.push((name, data));
    }
    for (ext, client) in [("pst", b"SM"), ("ost", b"SO")] {
        let mut data = vec![0; 4096];
        data[..4].copy_from_slice(b"!BDN");
        data[8..10].copy_from_slice(client);
        data[10] = 23;
        data[14..16].fill(1);
        data[184..192].copy_from_slice(&4096u64.to_le_bytes());
        data[224..232].copy_from_slice(&1024u64.to_le_bytes());
        data[240..248].copy_from_slice(&2048u64.to_le_bytes());
        files.push((ext, data));
    }
    let mut disk = vec![0; 4096];
    for (_, data) in &files {
        disk.extend(data);
        disk.resize(disk.len() + 4096, 0);
    }
    disk.extend(b"From: header only\r\n\r\n!BDN\0\x01\0\0Standard Jet DB\0");
    fs::write(d.file("mail.img"), disk).unwrap();
    let rows = d.call(
        &[
            "scan",
            "mail.img",
            "--mode",
            "deep",
            "--types",
            "mdb,accdb,pst,ost,eml,mbox,msg",
        ],
        true,
    );
    assert_eq!(rows.len(), files.len(), "{rows:?}");
    for (row, (ext, data)) in rows.iter().zip(files) {
        assert_eq!(row["ext"], ext);
        assert_eq!(row["size"], data.len(), "{ext}");
        if matches!(ext, "eml" | "mbox" | "mdb" | "accdb") {
            assert_eq!(row["grade"], "C");
        }
    }
}

#[test]
fn drawing_sections_package_lengths_and_raw_subtypes_reach_deep_scan() {
    let d = Case::new();
    let mut drawing = vec![0; 1024];
    drawing[..6].copy_from_slice(b"AC1015");
    drawing[21] = 3;
    for i in 0..3 {
        let at = 25 + 9 * i;
        drawing[at] = i as u8;
        drawing[at + 1..at + 5].copy_from_slice(&(256 + 256 * i as u32).to_le_bytes());
        drawing[at + 5..at + 9].copy_from_slice(&256u32.to_le_bytes());
    }
    drawing[54..70]
        .copy_from_slice(b"\x95\xa0\x4e\x28\x99\x82\x1a\xe5\x5e\x41\xe0\x5f\x9d\x3a\x4d\0");
    let mut rpm = vec![0; 96];
    rpm[..5].copy_from_slice(b"\xed\xab\xee\xdb\x03");
    rpm[79] = 5;
    for ty in [4u32, 6] {
        rpm.extend(b"\x8e\xad\xe8\x01\0\0\0\0");
        for value in [1, 4, 1000, ty, 0, 1] {
            rpm.extend(value.to_be_bytes());
        }
        if ty == 4 {
            rpm.extend(40u32.to_be_bytes());
            rpm.extend([0; 4]);
        } else {
            rpm.extend(b"abc\0test");
        }
    }
    let mut disk = [drawing, rpm].concat();
    for make in [b"NIKON\0", b"SONY\0\0", b"OTHER\0"] {
        let mut data = b"II*\0\x08\0\0\0\x04\0".to_vec();
        for (tag, ty, count, value) in [
            (262u16, 3u16, 1u32, 32803u32),
            (271, 2, 6, 62),
            (273, 4, 1, 68),
            (279, 4, 1, 64),
        ] {
            data.extend(tag.to_le_bytes());
            data.extend(ty.to_le_bytes());
            data.extend(count.to_le_bytes());
            data.extend(value.to_le_bytes());
        }
        data.extend([0; 4]);
        data.extend(make);
        data.resize(132, 0x31);
        disk.extend(data);
    }
    fs::write(d.file("docs.img"), disk).unwrap();
    let rows = d.call(
        &[
            "scan",
            "docs.img",
            "--mode",
            "deep",
            "--types",
            "dwg,rpm,raw",
        ],
        true,
    );
    let extensions: Vec<_> = rows.iter().map(|r| r["ext"].as_str().unwrap()).collect();
    assert_eq!(extensions, ["dwg", "rpm", "nef", "arw", "raw"]);
}

#[test]
fn rebuild_is_an_explicit_verified_derivative_after_session_reload() {
    // From an x264 stream: 640x360, one reference order, no B frames.
    const SPS: &[u8] = &[
        0x67, 0x42, 0xc0, 0x1e, 0xda, 0x02, 0x80, 0xbf, 0xe5, 0xc0, 0x44, 0x00, 0x00, 0x03, 0x00,
        0x04, 0x00, 0x00, 0x03, 0x00, 0xc8, 0x3c, 0x58, 0xba, 0x80,
    ];
    const PPS: &[u8] = &[0x68, 0xce, 0x0f, 0xc8];

    fn payload(sets: bool, frames: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut nal = |bytes: &[u8]| {
            out.extend((bytes.len() as u32).to_be_bytes());
            out.extend(bytes);
        };
        if sets {
            nal(SPS);
            nal(PPS);
        }
        for i in 0..frames {
            // first_mb 0, slice type 7 or 5, parameter set 0.
            let (kind, head) = if i == 0 { (0x65, 0x88) } else { (0x41, 0x9a) };
            let mut slice = vec![kind, head, 0x81];
            slice.extend((0..3000).map(|n| (n * 7 + i * 13) as u8 | 1));
            nal(&slice);
        }
        out
    }

    let d = Case::new();
    let mut data = b"\0\0\0\x10ftypisom\0\0\0\0\0\0\0\0mdat".to_vec();
    let frames = payload(true, 12);
    data.extend(&frames);
    fs::write(d.file("movie.img"), &data).unwrap();
    d.call(
        &["scan", "movie.img", "--mode", "deep", "-s", "first.jiyi"],
        true,
    );
    d.call(
        &[
            "scan",
            "movie.img",
            "--resume",
            "first.jiyi",
            "--fragments",
            "-s",
            "second.jiyi",
        ],
        true,
    );
    let list = d.call(&["rebuild-video", "movie.img", "-s", "second.jiyi"], true);
    assert_eq!(list[0]["video"]["frames"], 12);
    assert_eq!(list[0]["needs_reference"], false);
    assert_eq!(fs::read_dir(&d.0).unwrap().count(), 3);
    let args = [
        "rebuild-video",
        "movie.img",
        "-s",
        "second.jiyi",
        "1",
        "-o",
        ".",
        "--fps",
        "25/1",
    ];
    let mut invalid = args;
    invalid[8] = "1/0";
    d.call(&invalid, false);
    assert_eq!(fs::read_dir(&d.0).unwrap().count(), 3);
    let info = d.call(&args, true).remove(0);
    assert_eq!(info["derived"], true);
    assert_eq!(info["rate"], serde_json::json!([25, 1]));
    let root = Path::new(info["directory"].as_str().unwrap());
    let movie = fs::read(root.join(info["path"].as_str().unwrap())).unwrap();
    assert!(movie.ends_with(&frames));
    d.call(
        &["verify", root.join("manifest.json").to_str().unwrap()],
        true,
    );
    assert_eq!(fs::read(d.file("movie.img")).unwrap(), data);
}

#[test]
fn uncertain_ranges_and_scan_digest_are_enforced_before_publication() {
    let d = Case::new();
    d.scan();
    let session = fs::read_to_string(d.file("case.jiyi")).unwrap();
    let header = session.lines().next().unwrap();
    let data = fs::read(d.file("disk.img")).unwrap();
    let hash = format!(
        "{:x}",
        Sha256::digest([&data[512..544], &data[64..96]].concat())
    );
    let write = |offset, digest: &str| {
        let row = serde_json::json!({"id":1,"name":"recovered.bin","mode":"deep","ranges":[[512,32],[64,32]],"grade":"D","why":"碎片重组","time":0,"uncertain":[[offset,12]],"scan_sha256":digest});
        fs::write(
            d.file("review.jiyi"),
            seal_session(format!("{header}\n{row}\n"), 1),
        )
        .unwrap();
    };
    write(60, &hash);
    d.call(&["list", "disk.img", "-s", "review.jiyi"], false);
    let export = [
        "recover",
        "disk.img",
        "-s",
        "review.jiyi",
        "-o",
        ".",
        "--all",
    ];
    write(20, &"0".repeat(64));
    let failed = d.call(&export, false);
    assert_eq!(failed[0]["failed"], 1);
    assert_eq!(failed[0]["written"], 0);
    write(20, &hash);
    let result = d.call(&export, true);
    let root = Path::new(result[0]["directory"].as_str().unwrap());
    let report = fs::read_to_string(root.join("report.html")).unwrap();
    assert!(report.contains("20+12"));
    assert_eq!(result[0]["warnings"], 1);
}

#[test]
fn fragment_search_keeps_an_interrupted_deep_checkpoint() {
    let d = Case::new();
    d.scan();
    let saved = fs::read_to_string(d.file("case.jiyi")).unwrap();
    let mut header: Value = serde_json::from_str(saved.lines().next().unwrap()).unwrap();
    header["position"] = 4096.into();
    header["complete"] = false.into();
    header["checkpoints"]["deep"]["position"] = 4096.into();
    header["checkpoints"]["deep"]["complete"] = false.into();
    let row = saved.lines().nth(1).unwrap();
    fs::write(
        d.file("stopped.jiyi"),
        seal_session(format!("{header}\n{row}\n"), 1),
    )
    .unwrap();
    d.call(
        &[
            "scan",
            "disk.img",
            "--resume",
            "stopped.jiyi",
            "--fragments",
            "-s",
            "joined.jiyi",
        ],
        true,
    );
    let saved = fs::read_to_string(d.file("joined.jiyi")).unwrap();
    let header: Value = serde_json::from_str(saved.lines().next().unwrap()).unwrap();
    let deep = &header["checkpoints"]["deep"];
    assert_eq!(deep["position"], 4096);
    assert_eq!(deep["complete"], false);
    assert!(deep.get("fragment_position").is_none());
    assert_eq!(
        d.call(&["scan", "disk.img", "--resume", "joined.jiyi"], true)
            .len(),
        1
    );
}

#[test]
fn trashinfo_without_a_directory_remains_a_separate_searchable_clue() {
    let d = Case::new();
    let record = b"[Trash Info]\nPath=/home/user/%E6%A1%8C%E9%9D%A2/clip%201.mp4\nDeletionDate=2026-12-28T16:34:24\n";
    let mut image = vec![0; 1024 * 1024 - 6];
    image.extend(record);
    image.resize(image.len() + 512, 0);
    fs::write(d.file("disk.img"), image).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_jiyi-recover"))
        .args([
            "--live",
            "--agree",
            "scan",
            "disk.img",
            "--mode",
            "deep",
            "-s",
            "full.jiyi",
        ])
        .current_dir(&d.0)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--fragments"));
    let row: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(row["ext"], "trashinfo");
    assert_eq!(row["size"], record.len());
    assert_eq!(row["path_state"], "unknown");
    assert!(row["why"].as_str().unwrap().contains("桌面/clip 1.mp4"));
    let preview = d.call(&["preview", "disk.img", "-s", "full.jiyi", "1"], true);
    assert!(preview[0]["text"]
        .as_str()
        .unwrap()
        .contains("桌面/clip 1.mp4"));
    let rows = d.call(&["scan", "disk.img", "--types", "trashinfo"], true);
    assert_eq!(rows.len(), 1);
    assert!(d
        .call(&["scan", "disk.img", "--types", "mp4"], true)
        .is_empty());
}

#[test]
fn cleared_trash_uses_the_sidecar_in_quick_and_filtered_name_lookup() {
    // Small ext4 volume. Inodes 14 and 15 are free. The deleted sidecar's
    // i_size and extent count were cleared, but its first extent remains.
    const BS: usize = 1024;
    let mut image = vec![0u8; BS * 65];
    let sb = &mut image[BS..2 * BS];
    sb[4] = 65;
    sb[20] = 1;
    sb[32] = 64;
    sb[40] = 32;
    sb[96] = 64;
    sb[56..58].copy_from_slice(&0xef53u16.to_le_bytes());
    let desc = &mut image[2 * BS..];
    desc[0] = 3;
    desc[4] = 4;
    desc[8] = 5;
    image[3 * BS..3 * BS + 2].copy_from_slice(&0x1fffu16.to_le_bytes());
    image[4 * BS..4 * BS + 2].copy_from_slice(&0x1fffu16.to_le_bytes());
    let record = b"[Trash Info]\nPath=/home/user/%E6%A1%8C%E9%9D%A2/report.vcf\nDeletionDate=2026-12-28T16:34:24\n";
    for (id, block) in [(2, 10), (11, 11), (12, 12), (13, 13), (14, 14), (15, 15)] {
        let at = 5 * BS + (id - 1) * 128;
        let node = &mut image[at..at + 128];
        if id < 14 {
            node[1] = 0x40;
            node[5] = 4;
            node[26] = 2;
            node[40] = block;
        } else {
            node[1] = 0x80;
            node[20] = 1;
            node[34] = 8;
            node[40..42].copy_from_slice(&0xf30au16.to_le_bytes());
            node[44] = 4;
            node[56] = 1;
            node[60] = block;
            if id == 14 {
                node[4] = CONTACT.len() as u8;
                node[42] = 1;
            }
        }
    }
    fn entry(b: &mut [u8], id: u8, name: &str, kind: u8) {
        let n = b.len() as u16;
        b[0] = id;
        b[4..6].copy_from_slice(&n.to_le_bytes());
        b[6] = name.len() as u8;
        b[7] = kind;
        b[8..8 + name.len()].copy_from_slice(name.as_bytes());
    }
    entry(&mut image[10 * BS..11 * BS], 11, ".Trash-1000", 2);
    entry(&mut image[11 * BS..11 * BS + 16], 12, "info", 2);
    entry(&mut image[11 * BS + 16..12 * BS], 13, "files", 2);
    entry(
        &mut image[12 * BS..13 * BS],
        15,
        "report.1.vcf.trashinfo",
        1,
    );
    entry(&mut image[13 * BS..14 * BS], 14, "report.1.vcf", 1);
    image[14 * BS..14 * BS + CONTACT.len()].copy_from_slice(CONTACT);
    image[15 * BS..15 * BS + record.len()].copy_from_slice(record);
    let d = Case::new();
    fs::write(d.file("trash.img"), &image).unwrap();
    for args in [
        vec!["--mode", "quick"],
        vec!["--mode", "free", "--types", "vcf"],
        vec!["--mode", "deep", "--types", "vcf"],
    ] {
        let mut cmd = vec!["scan", "trash.img"];
        cmd.extend(args);
        let rows = d.call(&cmd, true);
        assert_eq!(rows.len(), 1, "{cmd:?}: {rows:?}");
        assert_eq!(
            rows[0]["name"], "home/user/桌面/report.vcf",
            "{cmd:?}: {rows:?}"
        );
        assert_eq!(rows[0]["alternates"][0], ".Trash-1000/files/report.1.vcf");
        assert_eq!(rows[0]["grade"], "C");
        assert!(rows[0]["why"].as_str().unwrap().contains("原名待核对"));
        assert!(rows[0]["why"]
            .as_str()
            .unwrap()
            .contains("2026-12-28T16:34:24"));
    }
    // Reallocated metadata must not relabel the original data.
    image[3 * BS + 1] |= 1 << 6;
    fs::write(d.file("trash.img"), &image).unwrap();
    let rows = d.call(&["scan", "trash.img", "--mode", "quick"], true);
    assert_eq!(rows[0]["name"], ".Trash-1000/files/report.1.vcf");
}
