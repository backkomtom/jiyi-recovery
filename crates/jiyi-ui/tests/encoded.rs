//! 关联版本散列必须按解码后的逻辑内容计算（Btrfs 等压缩候选）。

use jiyi_app::{Access, Hit, Session, Source};
use std::path::PathBuf;

fn unhex(s: &str) -> Vec<u8> {
    s.as_bytes()
        .chunks(2)
        .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
        .collect()
}

#[test]
fn related_hash_uses_decoded_plan_for_encoded_hits() {
    let engine = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/jiyi-recover");
    if !engine.exists() {
        eprintln!("跳过：未找到 target/debug/jiyi-recover，先执行 cargo build -p jiyi-cli");
        return;
    }
    std::env::set_var("JIYI_ENGINE", &engine);
    let text = unhex("4f66666c696e6520656e636f6465642072656c6174656420636f6e74656e740a");
    let frame =
        unhex("789cf34f4bcbc9cc4b5548cd4bce4f494d51284acd492c01d2c9f97925a979255c00c5e80bdc");
    let dir = std::env::temp_dir().join(format!("jiyi-encoded-hash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("frame.img");
    let mut image = frame.clone();
    image.resize(4096, 0);
    std::fs::write(&path, image).unwrap();
    let mut session = Session::new(Source::open(&path, false, Access::Desktop).unwrap());
    session.mode = "quick".into();
    session.index.rows.push(Hit {
        id: 1,
        name: "note.txt".into(),
        ext: "txt".into(),
        size: text.len() as u64,
        grade: "B".into(),
        why: "压缩区段".into(),
        time: 0,
        mode: "quick".into(),
        ranges: vec![(0, frame.len() as u64)],
        encoded: vec![jiyi_core::codec::Part(
            1,
            text.len() as u64,
            0,
            text.len() as u64,
            4096,
            None,
        )],
        selected: 0,
        sample: None,
        path_state: "full".into(),
        alternates: vec![],
        current: 1,
        chosen: 0,
        assessment: String::new(),
        assessment_detail: String::new(),
        ..Default::default()
    });
    let hit = &session.index.rows[0];
    let digest = jiyi_ui::ops::hash_hit(&session, hit).unwrap();
    assert_eq!(
        digest,
        "2f5f4804db760333455607437ccbfd2979b6e253c65f88cffd768aaef9bc5e1b"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
