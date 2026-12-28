//! The process boundary: inherited descriptors, exit status and JSON lines.
#![cfg(unix)]
use std::{
    fs,
    io::Write,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("engine-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// The shell opens descriptors exactly as described by `redirect`.
fn engine(folder: &Path, args: &str, redirect: &str, input: &str) -> Output {
    let program = env!("CARGO_BIN_EXE_jiyi-engine");
    let mut child = Command::new("sh")
        .args(["-c", &format!("exec \"$0\" {args} {redirect}"), program])
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The engine may refuse the request before it reads any input.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap()
}

fn sample() -> Vec<u8> {
    (0..70_000u32).map(|i| (i * 31 % 253) as u8).collect()
}

#[test]
fn scans_and_exports_leave_the_source_untouched() {
    let folder = Folder::new("read-only");
    let image = folder.0.join("image");
    fs::write(&image, sample()).unwrap();
    let before = fs::metadata(&image).unwrap();
    let out = engine(&folder.0, "fragments 70000 0 0", "< image", "");
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.lines().last().unwrap().contains("\"position\":70000"));
    let ranges = "[[4096,5000],[100,300]]";
    let out = engine(
        &folder.0,
        "copy-ranges 70000 3 4",
        "3< image 4<> copy",
        ranges,
    );
    assert!(out.status.success(), "{out:?}");
    let data = sample();
    let expected = [&data[4096..9096], &data[100..400]].concat();
    assert_eq!(fs::read(folder.0.join("copy")).unwrap(), expected);
    let after = fs::metadata(&image).unwrap();
    assert_eq!(fs::read(&image).unwrap(), data);
    assert_eq!(before.mtime_nsec(), after.mtime_nsec());
}

#[test]
fn writable_sources_and_existing_outputs_are_refused() {
    let folder = Folder::new("refuse");
    fs::write(folder.0.join("image"), sample()).unwrap();
    fs::write(folder.0.join("full"), b"existing").unwrap();
    let request = "{\"ranges\":[[0,70000]]}";
    for (action, input) in [("copy-ranges", "[[0,100]]"), ("rebuild-video", request)] {
        let args = format!("{action} 70000 3 4");
        for redirect in [
            "3<> image 4<> new",
            "3< image 4<> full",
            "3< image 4<> image",
        ] {
            let out = engine(&folder.0, &args, redirect, input);
            assert!(!out.status.success(), "{action} {redirect}");
        }
    }
    assert_eq!(fs::read(folder.0.join("full")).unwrap(), b"existing");
    assert_eq!(fs::read(folder.0.join("image")).unwrap(), sample());
}

#[test]
fn a_refused_rebuild_writes_nothing() {
    let folder = Folder::new("rebuild");
    fs::write(folder.0.join("image"), sample()).unwrap();
    let request = "{\"ranges\":[[0,70000]]}";
    let redirect = "3< image 4<> new";
    let out = engine(&folder.0, "rebuild-video 70000 3 4", redirect, request);
    assert!(!out.status.success() && !out.stderr.is_empty() && out.stdout.is_empty());
    assert_eq!(fs::metadata(folder.0.join("new")).unwrap().len(), 0);
}
