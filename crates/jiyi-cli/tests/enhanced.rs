//! Enhanced backend CLI paths: LVM mapping, LUKS unlock through stdin and the
//! inherited key channel, MD assembly with a missing member, and BitLocker
//! metadata inspection. All fixtures are generated in a private directory.

use aes::{cipher::KeyInit, Aes128};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};
use xts_mode::Xts128;

static NEXT: AtomicUsize = AtomicUsize::new(0);
const VCARD: &[u8] = b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Offline\r\nEND:VCARD\r\n";

struct Case(PathBuf);
impl Case {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "jiyi-enhanced-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn run(&self, args: &[&str], stdin: Option<&[u8]>, ok: bool) -> Vec<Value> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_jiyi-recover"))
            .args(["--cli", "--live", "--agree"])
            .args(args)
            .current_dir(&self.0)
            .env("XDG_CONFIG_HOME", self.file("config"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(data) = stdin {
            child.stdin.take().unwrap().write_all(data).unwrap();
        } else {
            drop(child.stdin.take());
        }
        let output = child.wait_with_output().unwrap();
        assert_eq!(
            output.status.success(),
            ok,
            "{args:?}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!self.file("config").exists());
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|s| serde_json::from_str(s).unwrap())
            .collect()
    }
    fn call(&self, args: &[&str], ok: bool) -> Vec<Value> {
        self.run(args, None, ok)
    }
}
impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xffff_ffffu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xedb8_8320
            } else {
                c >> 1
            };
        }
    }
    !c
}

// ------------------------------- LVM ---------------------------------------
const PV_LEN: u64 = 1 << 20;
const META_POS: u64 = 4096;
const META_LEN: u64 = 4096;
const DATA: u64 = 8192;
const PV_ID: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const LVM_META: &str = "main { id = \"vg-id\" seqno = 4 extent_size = 8 physical_volumes { pv0 { id = \"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\" pe_start = 16 pe_count = 250 } } logical_volumes { lvlin { segment_count = 1 segment1 { start_extent = 0 extent_count = 100 type = \"striped\" stripe_count = 1 stripes = [ \"pv0\", 0 ] } } lvthin { segment_count = 1 segment1 { start_extent = 0 extent_count = 4 type = \"thin\" stripe_count = 1 stripes = [ \"pv0\", 0 ] } } } }";
fn lvm_image() -> Vec<u8> {
    let mut img = vec![0u8; PV_LEN as usize];
    let mut label = [0u8; 512];
    label[..8].copy_from_slice(b"LABELONE");
    label[24..32].copy_from_slice(b"LVM2 001");
    label[32..64].copy_from_slice(PV_ID.as_bytes());
    label[64..72].copy_from_slice(&PV_LEN.to_le_bytes());
    label[72..88].fill(0); // 无数据区描述
    label[88..96].copy_from_slice(&META_POS.to_le_bytes());
    label[96..104].copy_from_slice(&META_LEN.to_le_bytes());
    label[104..120].fill(0);
    label[20..24].copy_from_slice(&32u32.to_le_bytes());
    let sum = {
        let mut c = 0xf597a6cfu32;
        for &v in &label[20..512] {
            c ^= v as u32;
            for _ in 0..8 {
                c = (c >> 1) ^ if c & 1 == 1 { 0xedb88320 } else { 0 };
            }
        }
        c
    };
    label[16..20].copy_from_slice(&sum.to_le_bytes());
    img[..512].copy_from_slice(&label);
    let text = LVM_META.as_bytes();
    let mut h = vec![0u8; 512];
    h[4..20].copy_from_slice(b" LVM2 x[5A%r0N*>");
    h[20..24].copy_from_slice(&1u32.to_le_bytes());
    h[32..40].copy_from_slice(&META_LEN.to_le_bytes());
    h[40..48].copy_from_slice(&512u64.to_le_bytes());
    h[48..56].copy_from_slice(&(text.len() as u64).to_le_bytes());
    let msum = {
        let mut c = 0xf597a6cfu32;
        for &v in text {
            c ^= v as u32;
            for _ in 0..8 {
                c = (c >> 1) ^ if c & 1 == 1 { 0xedb88320 } else { 0 };
            }
        }
        c
    };
    h[56..60].copy_from_slice(&msum.to_le_bytes());
    let hsum = {
        let mut c = 0xf597a6cfu32;
        for &v in &h[4..] {
            c ^= v as u32;
            for _ in 0..8 {
                c = (c >> 1) ^ if c & 1 == 1 { 0xedb88320 } else { 0 };
            }
        }
        c
    };
    h[..4].copy_from_slice(&hsum.to_le_bytes());
    img[META_POS as usize..META_POS as usize + 512].copy_from_slice(&h);
    img[META_POS as usize + 512..META_POS as usize + 512 + text.len()].copy_from_slice(text);
    let at = (DATA + 100) as usize;
    img[at..at + VCARD.len()].copy_from_slice(VCARD);
    img
}

#[test]
fn lvm_list_and_scan_logical_volume() {
    let d = Case::new();
    fs::write(d.file("lvm.img"), lvm_image()).unwrap();
    let list = d.call(&["lvm-list", "lvm.img"], true);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["name"], "main/lvlin");
    assert_eq!(list[0]["size"], 100 * 4096);
    assert_eq!(list[0]["seqno"], 4);
    assert!(list[0]["unsupported"].is_null());
    assert_eq!(list[1]["name"], "main/lvthin");
    assert!(list[1]["unsupported"].as_str().unwrap().contains("thin"));

    let rows = d.call(
        &[
            "scan",
            "lvm.img",
            "--lv",
            "main/lvlin",
            "--mode",
            "deep",
            "-s",
            "lv.jiyi",
        ],
        true,
    );
    assert!(rows.iter().any(|r| r["ext"] == "vcf"), "{rows:?}");
    let preview = d.call(
        &[
            "preview",
            "lvm.img",
            "--lv",
            "main/lvlin",
            "-s",
            "lv.jiyi",
            "1",
        ],
        true,
    );
    assert!(preview[0]["text"].as_str().unwrap().contains("Offline"));
    fs::create_dir(d.file("out")).unwrap();
    let out = d.call(
        &[
            "recover",
            "lvm.img",
            "--lv",
            "main/lvlin",
            "-s",
            "lv.jiyi",
            "-o",
            "out",
            "--all",
        ],
        true,
    );
    let dir = Path::new(out[0]["directory"].as_str().unwrap());
    let manifest: Value =
        serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
    let copy = dir.join(manifest["results"][0]["path"].as_str().unwrap());
    assert_eq!(fs::read(copy).unwrap(), VCARD);
}

// ------------------------------- LUKS --------------------------------------
fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32, n: usize) -> Vec<u8> {
    let mut out = vec![0u8; n];
    pbkdf2::pbkdf2_hmac::<Sha256>(password, salt, iterations, &mut out);
    out
}
fn xts_encrypt(key: &[u8], data: &mut [u8], iv: u64) {
    let x = Xts128::new(
        Aes128::new_from_slice(&key[..16]).unwrap(),
        Aes128::new_from_slice(&key[16..32]).unwrap(),
    );
    for (i, chunk) in data.chunks_exact_mut(512).enumerate() {
        x.encrypt_sector(chunk, (iv as u128 + i as u128).to_le_bytes());
    }
}
fn luks1_image(password: &[u8], key: &[u8]) -> Vec<u8> {
    let mut img = vec![0u8; 16384];
    let mut h = vec![0u8; 4096];
    h[..6].copy_from_slice(b"LUKS\xba\xbe");
    h[6..8].copy_from_slice(&1u16.to_be_bytes());
    let put = |dst: &mut [u8], src: &[u8]| {
        dst.fill(0);
        dst[..src.len()].copy_from_slice(src);
    };
    put(&mut h[8..40], b"aes");
    put(&mut h[40..72], b"xts-plain64");
    put(&mut h[72..104], b"sha256");
    h[104..108].copy_from_slice(&8u32.to_be_bytes());
    h[108..112].copy_from_slice(&(key.len() as u32).to_be_bytes());
    let salt = [0x11u8; 32];
    let rounds = 5u32;
    let expected = pbkdf2_sha256(key, &salt, rounds, 20);
    h[112..132].copy_from_slice(&expected);
    h[132..164].copy_from_slice(&salt);
    h[164..168].copy_from_slice(&rounds.to_be_bytes());
    put(&mut h[168..208], b"00112233-4455-6677-8899-aabbccddeeff");
    let s = &mut h[208..256];
    s[0..4].copy_from_slice(&0x00ac71f3u32.to_be_bytes());
    s[4..8].copy_from_slice(&(rounds + 1).to_be_bytes());
    s[8..40].copy_from_slice(&[0x22u8; 32]);
    s[40..44].copy_from_slice(&2u32.to_be_bytes());
    s[44..48].copy_from_slice(&1u32.to_be_bytes());
    img[..4096].copy_from_slice(&h);
    let derived = pbkdf2_sha256(password, &[0x22u8; 32], rounds + 1, key.len());
    let mut area = vec![0u8; 512];
    area[..key.len()].copy_from_slice(key);
    xts_encrypt(&derived, &mut area, 0);
    img[1024..1536].copy_from_slice(&area);
    let mut payload = vec![0u8; 12288];
    payload[300..300 + VCARD.len()].copy_from_slice(VCARD);
    xts_encrypt(key, &mut payload, 0);
    img[4096..].copy_from_slice(&payload);
    img
}

#[test]
fn luks_info_unlock_scan_and_wrong_password() {
    let d = Case::new();
    let key = [0x5au8; 32];
    fs::write(d.file("luks.img"), luks1_image(b"pw-luks", &key)).unwrap();
    let info = d.call(&["luks-info", "luks.img"], true);
    assert_eq!(info[0]["version"], 1);
    assert_eq!(info[0]["uuid"], "00112233-4455-6677-8899-aabbccddeeff");
    assert_eq!(info[0]["slots"], serde_json::json!([0]));
    assert_eq!(info[0]["cipher"], "aes-xts-plain64");
    assert_eq!(info[0]["offset"], 4096);

    let rows = d.run(
        &[
            "scan",
            "luks.img",
            "--luks-slot",
            "0",
            "--mode",
            "deep",
            "-s",
            "luks.jiyi",
        ],
        Some(b"pw-luks"),
        true,
    );
    assert!(rows.iter().any(|r| r["ext"] == "vcf"), "{rows:?}");
    let preview = d.run(
        &[
            "preview",
            "luks.img",
            "--luks-slot",
            "0",
            "-s",
            "luks.jiyi",
            "1",
        ],
        Some(b"pw-luks"),
        true,
    );
    assert!(preview[0]["text"].as_str().unwrap().contains("Offline"));
    // 错误口令必须失败，且不产生会话。
    d.run(
        &[
            "scan",
            "luks.img",
            "--luks-slot",
            "0",
            "--mode",
            "deep",
            "-s",
            "bad.jiyi",
        ],
        Some(b"bad"),
        false,
    );
    assert!(!d.file("bad.jiyi").exists());
}

// -------------------------------- MD ---------------------------------------
fn md_sb(dev: usize, disks: usize) -> Vec<u8> {
    let mut b = [0u8; 4096];
    b[..4].copy_from_slice(&0xa92b4efcu32.to_le_bytes());
    b[4..8].copy_from_slice(&1u32.to_le_bytes());
    b[16..32].copy_from_slice(&[0x44u8; 16]);
    b[72..76].copy_from_slice(&5i32.to_le_bytes());
    b[76..80].copy_from_slice(&2u32.to_le_bytes());
    b[80..88].copy_from_slice(&8u64.to_le_bytes()); // length sectors
    b[88..92].copy_from_slice(&1u32.to_le_bytes()); // stripe 512 B
    b[92..96].copy_from_slice(&(disks as u32).to_le_bytes());
    b[128..136].copy_from_slice(&16u64.to_le_bytes()); // data offset 8192
    b[136..144].copy_from_slice(&32u64.to_le_bytes()); // available
    b[144..152].copy_from_slice(&8u64.to_le_bytes()); // at 4096 => sector 8
    b[160..164].copy_from_slice(&(dev as u32).to_le_bytes());
    b[200..208].copy_from_slice(&3u64.to_le_bytes());
    b[208..216].copy_from_slice(&u64::MAX.to_le_bytes());
    b[220..224].copy_from_slice(&(disks as u32).to_le_bytes());
    for i in 0..disks {
        b[256 + 2 * i..258 + 2 * i].copy_from_slice(&(i as u16).to_le_bytes());
    }
    // 与 mdadm::checksum 相同的累加校验。
    let sum = |data: &[u8], skip: usize| -> u32 {
        let mut sum = 0u64;
        for (i, v) in data.chunks(4).enumerate() {
            if i * 4 != skip {
                sum += if v.len() == 4 {
                    u32::from_le_bytes(v.try_into().unwrap()) as u64
                } else {
                    u16::from_le_bytes(v.try_into().unwrap()) as u64
                };
            }
        }
        (sum as u32).wrapping_add((sum >> 32) as u32)
    };
    let s = sum(&b[..256 + 2 * disks], 216);
    b[216..220].copy_from_slice(&s.to_le_bytes());
    b.to_vec()
}
fn md_disks() -> Vec<Vec<u8>> {
    let size = 32768usize;
    let disks = 4usize;
    let data_offset = 8192usize;
    let mut imgs: Vec<Vec<u8>> = (0..disks).map(|_| vec![0u8; size]).collect();
    // 第 0 行：数据盘 0/1/2，校验盘 3（left-symmetric），只写入含 vCard 的盘 0。
    let mut chunk0 = vec![0u8; 512];
    chunk0[100..100 + VCARD.len()].copy_from_slice(VCARD);
    imgs[0][data_offset..data_offset + 512].copy_from_slice(&chunk0);
    for dev in 0..disks {
        let sb = md_sb(dev, disks);
        imgs[dev][4096..8192].copy_from_slice(&sb);
    }
    // P 校验为三块数据 XOR，因此等于 chunk0。
    imgs[3][data_offset..data_offset + 512].copy_from_slice(&chunk0);
    imgs
}

#[test]
fn md_info_and_degraded_array_scan() {
    let d = Case::new();
    let disks = md_disks();
    for (i, img) in disks.iter().enumerate() {
        fs::write(d.file(&format!("md{i}.img")), img).unwrap();
    }
    let info = d.call(&["md-info", "md1.img"], true);
    assert_eq!(info[0]["version"], "1.2");
    assert_eq!(info[0]["level"], "5");
    assert_eq!(info[0]["role"], 1);
    assert_eq!(info[0]["disks"], 4);
    assert_eq!(info[0]["stripe"], 512);
    assert_eq!(info[0]["data_offset"], 8192);
    assert_eq!(info[0]["length"], 4096);
    assert_eq!(info[0]["layout"], 2);
    assert_eq!(info[0]["clean"], true);

    // 首个成员 md1 存在，槽位 0 缺失（用 - 占位），由 RAID5 校验重建出 vCard。
    let rows = d.call(
        &[
            "scan", "md1.img", "--raid", "md", "--member", "-", "--member", "md2.img", "--member",
            "md3.img", "--mode", "deep", "-s", "md.jiyi",
        ],
        true,
    );
    assert!(rows.iter().any(|r| r["ext"] == "vcf"), "{rows:?}");
}

// ----------------------------- BitLocker -----------------------------------
fn bitlocker_image() -> Vec<u8> {
    let mut img = vec![0u8; 32768];
    let mut boot = [0u8; 512];
    boot[3..11].copy_from_slice(b"-FVE-FS-");
    boot[11..13].copy_from_slice(&512u16.to_le_bytes());
    for off in [176, 184, 192] {
        boot[off..off + 8].copy_from_slice(&8192u64.to_le_bytes());
    }
    img[..512].copy_from_slice(&boot);
    let mut block = vec![0u8; 1024 + 8];
    block[..8].copy_from_slice(b"-FVE-FS-");
    block[8..10].copy_from_slice(&64u16.to_le_bytes());
    block[10..12].copy_from_slice(&2u16.to_le_bytes());
    block[12..14].copy_from_slice(&4u16.to_le_bytes());
    block[14..16].copy_from_slice(&4u16.to_le_bytes());
    block[16..24].copy_from_slice(&32768u64.to_le_bytes());
    block[28..32].copy_from_slice(&1u32.to_le_bytes());
    block[32..56].copy_from_slice(&boot[176..200]);
    block[56..64].copy_from_slice(&4096u64.to_le_bytes());
    let mut dataset = vec![0u8; 36];
    dataset[..2].copy_from_slice(&36u16.to_le_bytes());
    dataset[2..4].copy_from_slice(&2u16.to_le_bytes());
    dataset[4..6].copy_from_slice(&8u16.to_le_bytes());
    dataset[34..36].copy_from_slice(&0x2000u16.to_le_bytes());
    block[64..68].copy_from_slice(&(48 + dataset.len() as u32).to_le_bytes());
    block[72..76].copy_from_slice(&48u32.to_le_bytes());
    block[96..100].copy_from_slice(&1u32.to_le_bytes());
    block[100..102].copy_from_slice(&0x8004u16.to_le_bytes());
    block[112..112 + dataset.len()].copy_from_slice(&dataset);
    let c = crc32(&block[..1024]);
    block[1028..1032].copy_from_slice(&c.to_le_bytes());
    img[8192..8192 + block.len()].copy_from_slice(&block);
    img
}

#[test]
fn bitlocker_info_reports_public_protector() {
    let d = Case::new();
    fs::write(d.file("bl.img"), bitlocker_image()).unwrap();
    let info = d.call(&["bitlocker-info", "bl.img"], true);
    assert_eq!(info[0]["sector_size"], 512);
    assert_eq!(info[0]["size"], 32768);
    assert_eq!(info[0]["method"], 0x8004);
    assert_eq!(info[0]["protectors"], serde_json::json!([[0, "password"]]));
}

// ------------------------ Btrfs encoded export ------------------------------
#[test]
fn encoded_session_preview_and_export_decode_logical_content() {
    let d = Case::new();
    let text = b"Offline encoded note preview\n";
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(text).unwrap();
    let frame = enc.finish().unwrap();
    let mut image = frame.clone();
    image.resize(frame.len() + 512, 0);
    fs::write(d.file("enc.img"), &image).unwrap();
    // 先用常规扫描生成与镜像指纹匹配的会话头。
    d.call(
        &["scan", "enc.img", "--mode", "deep", "-s", "base.jiyi"],
        true,
    );
    let base = fs::read_to_string(d.file("base.jiyi")).unwrap();
    let header_line = base.lines().next().unwrap();
    let mut header: Value = serde_json::from_str(header_line).unwrap();
    header["mode"] = "quick".into();
    header["checkpoints"]["quick"] = header["checkpoints"]["deep"].clone();
    let header_line = serde_json::to_string(&header).unwrap();
    let row = serde_json::json!({
        "name": "note.txt", "ext": "txt", "size": text.len(), "grade": "B",
        "why": "Btrfs 压缩数据区段，恢复时解压", "time": 0, "mode": "quick",
        "ranges": [[0, frame.len()]], "encoded": [[1, text.len(), 0, text.len(), 4096]],
        "selected": 0, "path_state": "full", "alternates": [], "current": 1, "chosen": 0
    });
    let row_line = serde_json::to_string(&row).unwrap();
    let mut digest = Sha256::new();
    digest.update(header_line.as_bytes());
    digest.update(b"\n");
    digest.update(row_line.as_bytes());
    digest.update(b"\n");
    let footer = serde_json::json!({
        "end": true, "count": 1, "sha256": format!("{:x}", digest.finalize())
    });
    fs::write(
        d.file("enc.jiyi"),
        format!("{header_line}\n{row_line}\n\n{footer}\n"),
    )
    .unwrap();
    let preview = d.call(&["preview", "enc.img", "-s", "enc.jiyi", "1"], true);
    assert!(preview[0]["text"]
        .as_str()
        .unwrap()
        .contains("Offline encoded note"));
    fs::create_dir(d.file("out")).unwrap();
    let out = d.call(
        &["recover", "enc.img", "-s", "enc.jiyi", "-o", "out", "--all"],
        true,
    );
    let dir = Path::new(out[0]["directory"].as_str().unwrap());
    let manifest: Value =
        serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
    let copy = dir.join(manifest["results"][0]["path"].as_str().unwrap());
    assert_eq!(fs::read(copy).unwrap(), text);
    assert_eq!(
        d.call(
            &["verify", dir.join("manifest.json").to_str().unwrap()],
            true
        )[0]["verified"],
        1
    );
}

// ------------------------- Btrfs quick scan --------------------------------
fn crc32c_raw(mut c: u32, data: &[u8]) -> u32 {
    for &v in data {
        c ^= v as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0x82f6_3b78
            } else {
                c >> 1
            };
        }
    }
    c
}
fn btrfs_sum(data: &[u8]) -> u32 {
    !crc32c_raw(!0, data)
}
const BFS_NODE: usize = 16384;
const BFS_CHUNK_ROOT: u64 = 0x4000;
const BFS_ROOT_TREE: u64 = 0x8000;
const BFS_FS_TREE: u64 = 0xC000;
const BFS_SUPER: u64 = 0x10000;
const BFS_DATA: u64 = 0x20000;
const BFS_SIZE: usize = 0x30000;
const FSID: [u8; 16] = [0x11; 16];

fn btrfs_node(bytenr: u64, gen: u64, level: u8, items: &[(u64, u8, u64, Vec<u8>)]) -> Vec<u8> {
    let mut b = vec![0u8; BFS_NODE];
    b[32..48].copy_from_slice(&FSID);
    b[48..56].copy_from_slice(&bytenr.to_le_bytes());
    b[80..88].copy_from_slice(&gen.to_le_bytes());
    b[96..100].copy_from_slice(&(items.len() as u32).to_le_bytes());
    b[100] = level;
    let mut end = BFS_NODE;
    for (i, (id, kind, offset, data)) in items.iter().enumerate() {
        end -= data.len();
        b[end..end + data.len()].copy_from_slice(data);
        let e = &mut b[101 + i * 25..101 + (i + 1) * 25];
        e[0..8].copy_from_slice(&id.to_le_bytes());
        e[8] = *kind;
        e[9..17].copy_from_slice(&offset.to_le_bytes());
        e[17..21].copy_from_slice(&((end - 101) as u32).to_le_bytes());
        e[21..25].copy_from_slice(&(data.len() as u32).to_le_bytes());
    }
    let sum = btrfs_sum(&b[32..]);
    b[0..4].copy_from_slice(&sum.to_le_bytes());
    b
}
fn dir_item(id: u64, name: &[u8]) -> Vec<u8> {
    let mut d = vec![0u8; 30 + name.len()];
    d[0..8].copy_from_slice(&id.to_le_bytes());
    d[8] = 1; // INODE_ITEM
    d[9..17].copy_from_slice(&0u64.to_le_bytes());
    d[17..25].copy_from_slice(&1u64.to_le_bytes());
    d[25..27].copy_from_slice(&0u16.to_le_bytes());
    d[27..29].copy_from_slice(&(name.len() as u16).to_le_bytes());
    d[29] = 1;
    d[30..].copy_from_slice(name);
    d
}
fn inode_item(size: u64, time: u64) -> Vec<u8> {
    let mut d = vec![0u8; 160];
    d[16..24].copy_from_slice(&size.to_le_bytes());
    d[52..56].copy_from_slice(&0x81a4u32.to_le_bytes());
    d[136..144].copy_from_slice(&time.to_le_bytes());
    d
}
fn extent_item(ram: u64, stored: u64, compression: u8) -> Vec<u8> {
    let mut d = vec![0u8; 53];
    d[8..16].copy_from_slice(&ram.to_le_bytes());
    d[16] = compression;
    d[20] = 1; // 常规 extent
    d[21..29].copy_from_slice(&BFS_DATA.to_le_bytes());
    d[29..37].copy_from_slice(&stored.to_le_bytes());
    d[37..45].copy_from_slice(&0u64.to_le_bytes());
    d[45..53].copy_from_slice(&ram.to_le_bytes());
    d
}
fn btrfs_image(text: &[u8]) -> Vec<u8> {
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(text).unwrap();
    let frame = enc.finish().unwrap();
    let mut img = vec![0u8; BFS_SIZE];
    // 超级块
    let mut sb = vec![0u8; 4096];
    sb[32..48].copy_from_slice(&FSID);
    sb[64..72].copy_from_slice(&[0x5f, 0x42, 0x48, 0x52, 0x66, 0x53, 0x5f, 0x4d]);
    sb[48..56].copy_from_slice(&BFS_SUPER.to_le_bytes());
    sb[72..80].copy_from_slice(&7u64.to_le_bytes());
    sb[80..88].copy_from_slice(&BFS_ROOT_TREE.to_le_bytes());
    sb[88..96].copy_from_slice(&BFS_CHUNK_ROOT.to_le_bytes());
    sb[112..120].copy_from_slice(&(BFS_SIZE as u64).to_le_bytes());
    sb[136..144].copy_from_slice(&1u64.to_le_bytes());
    sb[144..148].copy_from_slice(&4096u32.to_le_bytes());
    sb[148..152].copy_from_slice(&(BFS_NODE as u32).to_le_bytes());
    sb[160..164].copy_from_slice(&97u32.to_le_bytes());
    sb[201..209].copy_from_slice(&1u64.to_le_bytes());
    let sys = &mut sb[811..811 + 97];
    sys[8] = 228;
    sys[9..17].copy_from_slice(&0u64.to_le_bytes());
    sys[17..25].copy_from_slice(&(BFS_SIZE as u64).to_le_bytes()); // length
    sys[24 + 17..32 + 17].copy_from_slice(&0u64.to_le_bytes()); // flags SINGLE
    sys[40 + 17..44 + 17].copy_from_slice(&4096u32.to_le_bytes());
    sys[44 + 17..46 + 17].copy_from_slice(&1u16.to_le_bytes());
    sys[48 + 17..56 + 17].copy_from_slice(&1u64.to_le_bytes());
    sys[56 + 17..64 + 17].copy_from_slice(&0u64.to_le_bytes());
    let sum = btrfs_sum(&sb[32..]);
    sb[0..4].copy_from_slice(&sum.to_le_bytes());
    img[BFS_SUPER as usize..BFS_SUPER as usize + 4096].copy_from_slice(&sb);

    let chunk_leaf = btrfs_node(BFS_CHUNK_ROOT, 7, 0, &[]);
    img[BFS_CHUNK_ROOT as usize..BFS_CHUNK_ROOT as usize + BFS_NODE].copy_from_slice(&chunk_leaf);
    let mut root_item = vec![0u8; 239];
    root_item[176..184].copy_from_slice(&BFS_FS_TREE.to_le_bytes());
    root_item[216..220].copy_from_slice(&1u32.to_le_bytes());
    let root_leaf = btrfs_node(BFS_ROOT_TREE, 7, 0, &[(5, 132, 0, root_item)]);
    img[BFS_ROOT_TREE as usize..BFS_ROOT_TREE as usize + BFS_NODE].copy_from_slice(&root_leaf);
    let fs_leaf = btrfs_node(
        BFS_FS_TREE,
        7,
        0,
        &[
            (256, 84, 1, dir_item(257, b"hello.txt")),
            (257, 1, 0, inode_item(text.len() as u64, 123)),
            (
                257,
                108,
                0,
                extent_item(text.len() as u64, frame.len() as u64, 1),
            ),
        ],
    );
    img[BFS_FS_TREE as usize..BFS_FS_TREE as usize + BFS_NODE].copy_from_slice(&fs_leaf);
    img[BFS_DATA as usize..BFS_DATA as usize + frame.len()].copy_from_slice(&frame);
    img
}

#[test]
fn btrfs_quick_encoded_scan_previews_and_exports_zlib_content() {
    check_btrfs_copy(false);
}

#[test]
fn btrfs_dup_retries_corrupt_tree_and_data_after_session_load() {
    check_btrfs_copy(true);
}

fn check_btrfs_copy(dup: bool) {
    let d = Case::new();
    let text = b"<gpx>Offline Btrfs compressed content</gpx>";
    let mut img = btrfs_image(text);
    if dup {
        img.extend_from_within(..);
        let sb = &mut img[BFS_SUPER as usize..BFS_SUPER as usize + 4096];
        sb[112..120].copy_from_slice(&(2 * BFS_SIZE as u64).to_le_bytes());
        sb[160..164].copy_from_slice(&129u32.to_le_bytes());
        let chunk = &mut sb[811 + 17..];
        chunk[24..32].copy_from_slice(&32u64.to_le_bytes());
        chunk[44..46].copy_from_slice(&2u16.to_le_bytes());
        chunk[80..88].copy_from_slice(&1u64.to_le_bytes());
        chunk[88..96].copy_from_slice(&(BFS_SIZE as u64).to_le_bytes());
        let sum = btrfs_sum(&sb[32..]);
        sb[..4].copy_from_slice(&sum.to_le_bytes());
        img[BFS_FS_TREE as usize] ^= 1;
        img[BFS_DATA as usize] = 0;
    }
    fs::write(d.file("btrfs.img"), img).unwrap();
    let rows = d.call(
        &["scan", "btrfs.img", "--mode", "quick", "-s", "b.jiyi"],
        true,
    );
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["name"], "hello.txt");
    assert_eq!(rows[0]["path_state"], "full");
    assert_eq!(rows[0]["size"], text.len());
    assert_eq!(rows[0]["encoded"][0][0], 1);
    if dup {
        assert_eq!(rows[0]["encoded"][0][5], BFS_SIZE as u64 + BFS_DATA);
    }
    let preview = d.call(&["preview", "btrfs.img", "-s", "b.jiyi", "1"], true);
    assert!(preview[0]["text"]
        .as_str()
        .unwrap()
        .contains("Offline Btrfs compressed content"));
    fs::create_dir(d.file("out")).unwrap();
    let out = d.call(
        &["recover", "btrfs.img", "-s", "b.jiyi", "-o", "out", "--all"],
        true,
    );
    let dir = Path::new(out[0]["directory"].as_str().unwrap());
    let manifest: Value =
        serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
    let copy = dir.join(manifest["results"][0]["path"].as_str().unwrap());
    assert_eq!(fs::read(copy).unwrap(), text);
}

// --------------------------- XFS quick scan --------------------------------
fn xfs_be16(b: &mut [u8], p: usize, v: u16) {
    b[p..p + 2].copy_from_slice(&v.to_be_bytes());
}
fn xfs_be32(b: &mut [u8], p: usize, v: u32) {
    b[p..p + 4].copy_from_slice(&v.to_be_bytes());
}
fn xfs_be64(b: &mut [u8], p: usize, v: u64) {
    b[p..p + 8].copy_from_slice(&v.to_be_bytes());
}
fn xfs_image(text: &[u8]) -> Vec<u8> {
    let bs = 4096usize;
    let ag_blocks = 512usize;
    let total = ag_blocks * bs;
    let mut img = vec![0u8; total];
    // 超级块
    let mut sb = vec![0u8; 512];
    sb[..4].copy_from_slice(b"XFSB");
    xfs_be32(&mut sb, 4, bs as u32);
    xfs_be64(&mut sb, 8, ag_blocks as u64);
    xfs_be64(&mut sb, 56, 64); // root inode
    xfs_be32(&mut sb, 84, ag_blocks as u32);
    xfs_be32(&mut sb, 88, 1); // 1 个分配组
    xfs_be16(&mut sb, 100, 4); // v4
    xfs_be16(&mut sb, 102, 512);
    xfs_be16(&mut sb, 104, 512);
    xfs_be16(&mut sb, 106, 8);
    sb[123] = 3; // inopblog
    sb[124] = 9; // agblklog: 512 blocks
    sb[192] = 0;
    img[..512].copy_from_slice(&sb);
    // AGF / AGI
    let mut agf = vec![0u8; 512];
    agf[..4].copy_from_slice(b"XAGF");
    xfs_be32(&mut agf, 8, 0);
    xfs_be32(&mut agf, 12, ag_blocks as u32);
    img[512..1024].copy_from_slice(&agf);
    let mut agi = vec![0u8; 512];
    agi[..4].copy_from_slice(b"XAGI");
    xfs_be32(&mut agi, 8, 0);
    xfs_be32(&mut agi, 12, ag_blocks as u32);
    xfs_be32(&mut agi, 20, 16); // INOBT 根块
    xfs_be32(&mut agi, 24, 1); // 高度 1
    img[1024..1536].copy_from_slice(&agi);
    // INOBT 根叶块，指向首 inode 块 64。
    let mut inobt = vec![0u8; bs];
    inobt[..4].copy_from_slice(b"IABT");
    xfs_be16(&mut inobt, 4, 0);
    xfs_be16(&mut inobt, 6, 1);
    xfs_be32(&mut inobt, 16, 64);
    xfs_be64(&mut inobt, 24, 0); // 全部已分配
    img[16 * bs..17 * bs].copy_from_slice(&inobt);
    // 根目录 inode 64：短目录格式，包含 note.txt -> inode 66。
    let root_at = 64 * 512;
    let mut root = vec![0u8; 512];
    root[..2].copy_from_slice(b"IN");
    xfs_be16(&mut root, 2, 0x41ed); // 目录模式
    root[4] = 2;
    root[5] = 1; // local/shortform
    let f = &mut root[100..];
    f[0] = 1;
    f[1] = 0;
    xfs_be32(f, 2, 64);
    f[6] = 8;
    f[7..9].copy_from_slice(&0u16.to_be_bytes());
    f[9..17].copy_from_slice(b"note.txt");
    xfs_be32(f, 17, 66);
    img[root_at..root_at + 512].copy_from_slice(&root);
    // 文件 inode 66：extent 格式，映射逻辑块 0 到物理块 20。
    let file_at = 66 * 512;
    let mut file = vec![0u8; 512];
    file[..2].copy_from_slice(b"IN");
    xfs_be16(&mut file, 2, 0x81a4);
    file[4] = 2;
    file[5] = 2; // extents
    xfs_be32(&mut file, 40, 1234);
    xfs_be64(&mut file, 56, text.len() as u64);
    xfs_be32(&mut file, 76, 1);
    let a = 0u64;
    let b = 1u64 | (20u64 << 21);
    xfs_be64(&mut file, 100, a);
    xfs_be64(&mut file, 108, b);
    img[file_at..file_at + 512].copy_from_slice(&file);
    img[20 * bs..20 * bs + text.len()].copy_from_slice(text);
    img
}

#[test]
fn xfs_quick_scan_previews_and_exports_named_file() {
    let d = Case::new();
    let text = b"Offline XFS file content\n";
    fs::write(d.file("xfs.img"), xfs_image(text)).unwrap();
    let rows = d.call(
        &["scan", "xfs.img", "--mode", "quick", "-s", "x.jiyi"],
        true,
    );
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["name"], "note.txt");
    assert_eq!(rows[0]["path_state"], "full");
    assert_eq!(rows[0]["size"], text.len());
    assert_eq!(rows[0]["mode"], "quick");
    let preview = d.call(&["preview", "xfs.img", "-s", "x.jiyi", "1"], true);
    assert!(preview[0]["text"]
        .as_str()
        .unwrap()
        .contains("Offline XFS file content"));
    fs::create_dir(d.file("out")).unwrap();
    let out = d.call(
        &["recover", "xfs.img", "-s", "x.jiyi", "-o", "out", "--all"],
        true,
    );
    let dir = Path::new(out[0]["directory"].as_str().unwrap());
    let manifest: Value =
        serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
    let copy = dir.join(manifest["results"][0]["path"].as_str().unwrap());
    assert_eq!(fs::read(copy).unwrap(), text);
}

// --------------------------- F2FS quick scan -------------------------------
fn f2_le32(b: &mut [u8], p: usize, v: u32) {
    b[p..p + 4].copy_from_slice(&v.to_le_bytes());
}
fn f2_le64(b: &mut [u8], p: usize, v: u64) {
    b[p..p + 8].copy_from_slice(&v.to_le_bytes());
}
fn f2_set_bit(sit: &mut [u8], n: usize) {
    sit[2 + n / 8] |= 128 >> (n % 8);
}
fn f2fs_image(text: &[u8]) -> Vec<u8> {
    const BS: usize = 4096;
    const MAIN: usize = 2562;
    const BLOCKS: usize = 2562 + 512 * 2;
    let mut img = vec![0u8; BLOCKS * BS];
    // 超级块
    let mut sb = vec![0u8; 3072];
    f2_le32(&mut sb, 0, 0xf2f52010);
    f2_le32(&mut sb, 16, 12);
    f2_le32(&mut sb, 20, 9);
    f2_le64(&mut sb, 36, BLOCKS as u64);
    f2_le32(&mut sb, 52, 2);
    f2_le32(&mut sb, 56, 1);
    f2_le32(&mut sb, 60, 1);
    f2_le32(&mut sb, 64, 1);
    f2_le32(&mut sb, 68, 2);
    f2_le32(&mut sb, 76, 2);
    f2_le32(&mut sb, 80, 1026);
    f2_le32(&mut sb, 84, 1538);
    f2_le32(&mut sb, 88, 2050);
    f2_le32(&mut sb, 92, MAIN as u32);
    f2_le32(&mut sb, 96, 3);
    img[1024..1024 + 3072].copy_from_slice(&sb);
    // 检查点头（块 2，共 5 块，校验字段位于 256）。
    let mut cp = vec![0u8; BS];
    f2_le64(&mut cp, 0, 1);
    f2_le32(&mut cp, 132, 0); // flags
    f2_le32(&mut cp, 136, 5); // total block count
    f2_le32(&mut cp, 140, 1); // start summary
    f2_le32(&mut cp, 156, 32); // SIT bitmap bytes
    f2_le32(&mut cp, 160, 32); // NAT bitmap bytes
    f2_le32(&mut cp, 164, 256); // 校验偏移/位图前缀长度
    let mut h = crc32fast::Hasher::new_with_initial(!0xf2f52010u32);
    h.update(&cp[..256]);
    h.update(&cp[260..]);
    let c = !h.finalize();
    cp[256..260].copy_from_slice(&c.to_le_bytes());
    img[2 * BS..3 * BS].copy_from_slice(&cp);
    img[6 * BS..6 * BS + 260].copy_from_slice(&cp[..260]);
    // 热日志（块 3 偏移 3584）：NAT 项 nid -> (owner, block)。
    let mut hot = vec![0u8; BS];
    hot[3584..3586].copy_from_slice(&2u16.to_le_bytes());
    for (i, (nid, owner, addr)) in [(3u32, 3u32, (MAIN + 0) as u32), (4, 4, (MAIN + 1) as u32)]
        .into_iter()
        .enumerate()
    {
        let e = &mut hot[3586 + i * 13..3586 + (i + 1) * 13];
        f2_le32(e, 0, nid);
        e[4] = 0;
        f2_le32(e, 5, owner);
        e[9..13].copy_from_slice(&addr.to_le_bytes());
    }
    img[3 * BS..4 * BS].copy_from_slice(&hot);
    // 冷日志（块 5 偏移 3584）：SIT 项，段 0 为节点段，段 1 为数据段。
    let mut cold = vec![0u8; BS];
    cold[3584..3586].copy_from_slice(&2u16.to_le_bytes());
    for (i, (seg, kind, bits)) in [(0u32, 4u16, 0b11u8), (1, 1, 0b11)].into_iter().enumerate() {
        let mut sit = vec![0u8; 74];
        sit[0..2].copy_from_slice(&(kind << 10).to_le_bytes());
        for j in 0..8 {
            if bits & (1 << j) != 0 {
                f2_set_bit(&mut sit, j);
            }
        }
        let e = &mut cold[3586 + i * 78..3586 + (i + 1) * 78];
        f2_le32(e, 0, seg);
        e[4..78].copy_from_slice(&sit);
    }
    img[5 * BS..6 * BS].copy_from_slice(&cold);
    // 根目录 inode（块 MAIN，nid/ino 3）。
    let mut root = vec![0u8; BS];
    root[0..2].copy_from_slice(&0x41edu16.to_le_bytes());
    f2_le64(&mut root, 16, 4096);
    f2_le32(&mut root, 84, 3);
    f2_le32(&mut root, 88, 0);
    f2_le32(&mut root, 360, (MAIN + 512) as u32); // 段 1 第 0 块
    f2_le32(&mut root, 4072, 3);
    f2_le32(&mut root, 4076, 3);
    img[MAIN * BS..(MAIN + 1) * BS].copy_from_slice(&root);
    // 文件 inode（块 MAIN+1，nid/ino 4）。
    let mut file = vec![0u8; BS];
    file[0..2].copy_from_slice(&0x81a4u16.to_le_bytes());
    f2_le64(&mut file, 16, text.len() as u64);
    f2_le64(&mut file, 48, 123);
    f2_le32(&mut file, 360, (MAIN + 513) as u32); // 段 1 第 1 块
    f2_le32(&mut file, 4072, 4);
    f2_le32(&mut file, 4076, 4);
    img[(MAIN + 1) * BS..(MAIN + 2) * BS].copy_from_slice(&file);
    // 目录数据块（段 1 第 0 块）。
    let mut dir = vec![0u8; BS];
    let slots = dir.len() * 8 / 153;
    let start = dir.len() - slots * 19;
    let names = start + 11 * slots;
    dir[0] |= 1;
    f2_le32(&mut dir, start + 4, 4);
    dir[start + 8..start + 10].copy_from_slice(&8u16.to_le_bytes());
    dir[start + 10] = 1;
    dir[names..names + 8].copy_from_slice(b"note.txt");
    img[(MAIN + 512) * BS..(MAIN + 513) * BS].copy_from_slice(&dir);
    // 文件数据块（段 1 第 1 块）。
    img[(MAIN + 513) * BS..(MAIN + 513) * BS + text.len()].copy_from_slice(text);
    img
}

#[test]
fn deep_scans_directories_within_scope_and_merges_identical_content() {
    let d = Case::new();
    fs::write(d.file("disk.img"), f2fs_image(VCARD)).unwrap();
    let scan = |extra: &[&str]| {
        let mut args = vec!["scan", "disk.img", "--mode", "deep"];
        args.extend_from_slice(extra);
        d.call(&args, true)
    };
    for args in [
        &["--types", "txt"][..],
        &["--types", "txt,vcf", "-s", "mixed.jiyi"],
        &["--resume", "mixed.jiyi"],
        &[],
    ] {
        let rows = scan(args);
        assert_eq!(rows.len(), 1, "{args:?}: {rows:?}");
        assert_eq!(rows[0]["name"], "note.txt");
        assert_eq!(rows[0]["mode"], "quick");
    }
    let session = fs::read_to_string(d.file("mixed.jiyi")).unwrap();
    let meta: Value = serde_json::from_str(session.lines().next().unwrap()).unwrap();
    assert_eq!(meta["checkpoints"]["deep"]["directories_done"], true);
    assert!(meta["checkpoints"].get("quick").is_none());
    assert!(scan(&["--types", "pdf"]).is_empty());
    assert!(scan(&["--types", "txt,vcf", "--range", "0:4096"]).is_empty());
    fs::write(d.file("bare.img"), [VCARD, &[0; 4096]].concat()).unwrap();
    d.call(&["scan", "bare.img", "--types", "txt"], false);
    let rows = d.call(&["scan", "bare.img", "--types", "txt,vcf"], true);
    assert_eq!(rows[0]["ext"], "vcf");
}

#[test]
fn f2fs_quick_scan_previews_and_exports_named_file() {
    let d = Case::new();
    let text = b"Offline F2FS file content\n";
    fs::write(d.file("f2fs.img"), f2fs_image(text)).unwrap();
    let rows = d.call(
        &["scan", "f2fs.img", "--mode", "quick", "-s", "f.jiyi"],
        true,
    );
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["name"], "note.txt");
    assert_eq!(rows[0]["path_state"], "full");
    assert_eq!(rows[0]["size"], text.len());
    assert_eq!(rows[0]["time"], 123);
    let preview = d.call(&["preview", "f2fs.img", "-s", "f.jiyi", "1"], true);
    assert!(preview[0]["text"]
        .as_str()
        .unwrap()
        .contains("Offline F2FS file content"));
    fs::create_dir(d.file("out")).unwrap();
    let out = d.call(
        &["recover", "f2fs.img", "-s", "f.jiyi", "-o", "out", "--all"],
        true,
    );
    let dir = Path::new(out[0]["directory"].as_str().unwrap());
    let manifest: Value =
        serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
    let copy = dir.join(manifest["results"][0]["path"].as_str().unwrap());
    assert_eq!(fs::read(copy).unwrap(), text);
}

#[test]
fn gbk_path_round_trips_and_allows_escaped_export() {
    let d = Case::new();
    let mut image = xfs_image(b"legacy");
    let at = image.windows(8).position(|s| s == b"note.txt").unwrap();
    image[at..at + 8].copy_from_slice(b"\xd6\xd0\xce\xc4.txt");
    fs::write(d.file("gbk.img"), image).unwrap();
    let rows = d.call(
        &["scan", "gbk.img", "--mode", "quick", "-s", "gbk.jiyi"],
        true,
    );
    assert_eq!(rows[0]["name"], "中文.txt");
    assert_eq!(rows[0]["raw_names"]["中文.txt"], "d6d0cec42e747874");
    for (encoding, name) in [("auto", "中文.txt"), ("hex", "%D6%D0%CE%C4.txt")] {
        let result = d.call(
            &[
                "recover",
                "gbk.img",
                "-s",
                "gbk.jiyi",
                "-o",
                ".",
                "--all",
                "--name-encoding",
                encoding,
            ],
            true,
        );
        let dir = Path::new(result[0]["directory"].as_str().unwrap());
        assert_eq!(fs::read(dir.join("files").join(name)).unwrap(), b"legacy");
    }
}
