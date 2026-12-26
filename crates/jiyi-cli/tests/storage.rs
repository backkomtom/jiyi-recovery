//! 存储格式回归：FAT12/16 + 备份 GPT、VHD/VHDX/VDI/VMDK、只读 RAID 0/1/5/10/线性。
//! 全部使用合成媒体，通过公开 CLI 驱动，不访问真实设备。

use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);
const MIB: usize = 1 << 20;
const PAYLOAD: &[u8] = b"<gpx version=\"1.1\"><wpt lat=\"20\" lon=\"90\"/></gpx>";

struct Case(PathBuf);
impl Case {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "jiyi-storage-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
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
    fn recover_all(&self, args: &[&str], session: &str) -> Vec<u8> {
        let outdir = format!("out-{session}");
        fs::create_dir_all(self.file(&outdir)).unwrap();
        let mut a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        a.extend(["-o".into(), outdir.clone(), "--all".into()]);
        let refs: Vec<&str> = a.iter().map(String::as_str).collect();
        let out = self.call(&refs, true);
        let dir = PathBuf::from(out[0]["directory"].as_str().unwrap());
        let manifest: Value =
            serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
        let first = manifest["results"][0]["path"].as_str().unwrap();
        fs::read(dir.join(first)).unwrap()
    }
}
impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn hex_uuid(s: &str) -> [u8; 16] {
    let hex: Vec<u8> = s
        .bytes()
        .filter(|b| *b != b'-')
        .collect::<Vec<_>>()
        .chunks(2)
        .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
        .collect();
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = hex[i];
    }
    let mut le = [0u8; 16];
    le[0] = out[3];
    le[1] = out[2];
    le[2] = out[1];
    le[3] = out[0];
    le[4] = out[5];
    le[5] = out[4];
    le[6] = out[7];
    le[7] = out[6];
    le[8..].copy_from_slice(&out[8..]);
    le
}

fn crc32c(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0x82f6_3b78
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn fat(bits: u32, name: &str, content: &[u8]) -> Vec<u8> {
    let (total, fat_size) = if bits == 12 {
        (2880usize, 9usize)
    } else {
        (16384, 64)
    };
    let mut img = vec![0u8; total * 512];
    img[..11].copy_from_slice(b"\xeb\x3c\x90MSDOS5.0");
    img[11..13].copy_from_slice(&512u16.to_le_bytes());
    img[13] = 1;
    img[14..16].copy_from_slice(&1u16.to_le_bytes());
    img[16] = 1;
    img[17..19].copy_from_slice(&128u16.to_le_bytes());
    img[19..21].copy_from_slice(&(total as u16).to_le_bytes());
    img[21] = 248;
    img[22..24].copy_from_slice(&(fat_size as u16).to_le_bytes());
    img[510..512].copy_from_slice(&[0x55, 0xaa]);
    let fat_bytes: &[u8] = if bits == 12 {
        &[0xf8, 0xff, 0xff, 0xff, 0x0f, 0x00]
    } else {
        &[0xf8, 0xff, 0xff, 0xff, 0xff, 0xff]
    };
    img[512..512 + fat_bytes.len()].copy_from_slice(fat_bytes);
    let root = (1 + fat_size) * 512;
    let data = root + 4096;
    img[root..root + 11].copy_from_slice(b"PROJECT    ");
    img[root + 11] = 0x10;
    img[root + 26..root + 28].copy_from_slice(&2u16.to_le_bytes());
    let mut pos = data;
    let mut cluster = 4usize;
    let files = [(name.to_string(), content.to_vec())];
    for (i, (name, content)) in files.iter().enumerate() {
        let short = format!("REPORT{i:02}DAT").into_bytes();
        let mut check = 0u8;
        for &byte in &short {
            check = ((check >> 1) | (check << 7)).wrapping_add(byte);
        }
        let mut long: Vec<u8> = name.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        long.extend_from_slice(&[0, 0]);
        while long.len() % 26 != 0 {
            long.push(0xff);
        }
        let mut starts: Vec<usize> = (0..long.len()).step_by(26).collect();
        starts.reverse();
        for start in starts {
            let seg = &long[start..start + 26];
            img[pos] = 0xe5;
            img[pos + 1..pos + 11].copy_from_slice(&seg[..10]);
            img[pos + 11] = 15;
            img[pos + 12] = 0;
            img[pos + 13] = check;
            img[pos + 14..pos + 26].copy_from_slice(&seg[10..22]);
            img[pos + 26] = 0;
            img[pos + 27] = 0;
            img[pos + 28..pos + 32].copy_from_slice(&seg[22..26]);
            pos += 32;
        }
        img[pos] = 0xe5;
        img[pos + 1..pos + 11].copy_from_slice(&short[1..]);
        img[pos + 11] = b' ';
        img[pos + 26..pos + 28].copy_from_slice(&(cluster as u16).to_le_bytes());
        img[pos + 28..pos + 32].copy_from_slice(&(content.len() as u32).to_le_bytes());
        pos += 32;
        let offset = data + (cluster - 2) * 512;
        img[offset..offset + content.len()].copy_from_slice(content);
        cluster += (content.len() + 511) / 512;
    }
    img
}

fn gpt(volume: &[u8], sector: usize) -> Vec<u8> {
    let total = volume.len() / sector + 128;
    let mut img = vec![0u8; total * sector];
    img[64 * sector..64 * sector + volume.len()].copy_from_slice(volume);
    let mut table = vec![0u8; 16384];
    for i in 0..32 {
        table[i] = i as u8;
    }
    table[32..40].copy_from_slice(&64u64.to_le_bytes());
    table[40..48].copy_from_slice(&((total as u64) - 65).to_le_bytes());
    let index = total - 1 - table.len() / sector;
    img[index * sector..index * sector + table.len()].copy_from_slice(&table);
    let mut hdr = vec![0u8; sector];
    hdr[..8].copy_from_slice(b"EFI PART");
    hdr[8..12].copy_from_slice(&0x10000u32.to_le_bytes());
    hdr[12..16].copy_from_slice(&92u32.to_le_bytes());
    hdr[24..32].copy_from_slice(&((total as u64) - 1).to_le_bytes());
    hdr[32..40].copy_from_slice(&1u64.to_le_bytes());
    hdr[40..48].copy_from_slice(&40u64.to_le_bytes());
    hdr[48..56].copy_from_slice(&((total as u64) - 40).to_le_bytes());
    for i in 0..16 {
        hdr[56 + i] = i as u8;
    }
    hdr[72..80].copy_from_slice(&(index as u64).to_le_bytes());
    hdr[80..84].copy_from_slice(&128u32.to_le_bytes());
    hdr[84..88].copy_from_slice(&128u32.to_le_bytes());
    hdr[88..92].copy_from_slice(&crc32(&table).to_le_bytes());
    let hcrc = crc32(&hdr[..92]);
    hdr[16..20].copy_from_slice(&hcrc.to_le_bytes());
    let img_len = img.len();
    img[img_len - sector..].copy_from_slice(&hdr);
    img
}

fn vhd(data: &[u8], dynamic: bool) -> Vec<u8> {
    let mut footer = vec![0u8; 512];
    footer[..8].copy_from_slice(b"conectix");
    footer[8..12].copy_from_slice(&2u32.to_be_bytes());
    footer[12..16].copy_from_slice(&65536u32.to_be_bytes());
    footer[16..24].copy_from_slice(&(if dynamic { 512u64 } else { u64::MAX }).to_be_bytes());
    footer[40..48].copy_from_slice(&(data.len() as u64).to_be_bytes());
    footer[48..56].copy_from_slice(&(data.len() as u64).to_be_bytes());
    footer[56..60].copy_from_slice(&0u32.to_be_bytes());
    footer[60..64].copy_from_slice(&(if dynamic { 3u32 } else { 2 }).to_be_bytes());
    // 校验和按校验字段为零时计算
    let sum = !footer.iter().fold(0u32, |a, &b| a.wrapping_add(b as u32));
    footer[64..68].copy_from_slice(&sum.to_be_bytes());
    if !dynamic {
        let mut out = data.to_vec();
        out.extend_from_slice(&footer);
        return out;
    }
    let mut header = vec![0u8; 1024];
    header[..8].copy_from_slice(b"cxsparse");
    header[8..16].copy_from_slice(&u64::MAX.to_be_bytes());
    header[16..24].copy_from_slice(&1536u64.to_be_bytes());
    header[24..28].copy_from_slice(&65536u32.to_be_bytes());
    header[28..32].copy_from_slice(&2u32.to_be_bytes());
    header[32..36].copy_from_slice(&(MIB as u32).to_be_bytes());
    let hsum = !header.iter().fold(0u32, |a, &b| a.wrapping_add(b as u32));
    header[36..40].copy_from_slice(&hsum.to_be_bytes());
    let mut table = Vec::new();
    table.extend_from_slice(&2053u32.to_be_bytes());
    table.extend_from_slice(&4u32.to_be_bytes());
    table.resize(512, 0xff);
    let mut bitmap = vec![0xffu8; 256];
    bitmap.resize(512, 0);
    let mut out = footer.clone();
    out.extend_from_slice(&header);
    out.extend_from_slice(&table);
    out.extend_from_slice(&bitmap);
    out.extend_from_slice(&data[MIB..]);
    out.extend_from_slice(&bitmap);
    out.extend_from_slice(&data[..MIB]);
    out.extend_from_slice(&footer);
    out
}

fn vdi(data: &[u8]) -> Vec<u8> {
    let mut h = vec![0u8; 1024];
    h[64..68].copy_from_slice(&0xbeda107fu32.to_le_bytes());
    h[68..72].copy_from_slice(&0x10001u32.to_le_bytes());
    h[72..76].copy_from_slice(&400u32.to_le_bytes());
    h[76..80].copy_from_slice(&1u32.to_le_bytes());
    h[340..344].copy_from_slice(&512u32.to_le_bytes());
    h[344..348].copy_from_slice(&1024u32.to_le_bytes());
    h[368..376].copy_from_slice(&(data.len() as u64).to_le_bytes());
    h[376..380].copy_from_slice(&(MIB as u32).to_le_bytes());
    h[380..384].copy_from_slice(&0u32.to_le_bytes());
    h[384..388].copy_from_slice(&2u32.to_le_bytes());
    h[388..392].copy_from_slice(&2u32.to_le_bytes());
    h[512..516].copy_from_slice(&1u32.to_le_bytes());
    h[516..520].copy_from_slice(&0u32.to_le_bytes());
    let mut out = h;
    out.extend_from_slice(&data[MIB..]);
    out.extend_from_slice(&data[..MIB]);
    out
}

fn vmdk(data: &[u8]) -> Vec<u8> {
    let mut h = vec![0u8; 65536];
    let mut w = Vec::new();
    w.extend_from_slice(b"KDMV");
    w.extend_from_slice(&1u32.to_le_bytes());
    w.extend_from_slice(&1u32.to_le_bytes());
    w.extend_from_slice(&((data.len() / 512) as u64).to_le_bytes());
    w.extend_from_slice(&128u64.to_le_bytes());
    w.extend_from_slice(&1u64.to_le_bytes());
    w.extend_from_slice(&1u64.to_le_bytes());
    w.extend_from_slice(&512u32.to_le_bytes());
    w.extend_from_slice(&0u64.to_le_bytes());
    w.extend_from_slice(&2u64.to_le_bytes());
    w.extend_from_slice(&128u64.to_le_bytes());
    h[..w.len()].copy_from_slice(&w);
    let desc = b"# Disk DescriptorFile\nparentCID=ffffffff\nRW 4096 SPARSE \"media.vmdk\"\n";
    h[512..512 + desc.len()].copy_from_slice(desc);
    h[1024..1028].copy_from_slice(&3u32.to_le_bytes());
    let grains: Vec<&[u8]> = data.chunks(65536).collect();
    for i in 0..grains.len() {
        h[1536 + i * 4..1540 + i * 4]
            .copy_from_slice(&(128 * (grains.len() - i) as u32).to_le_bytes());
    }
    let mut out = h;
    for g in grains.iter().rev() {
        out.extend_from_slice(g);
    }
    out
}

fn vhdx(data: &[u8]) -> Vec<u8> {
    let mut h = vec![0u8; 3 * MIB];
    h[..8].copy_from_slice(b"vhdxfile");
    let pos = 2 * 65536;
    h[pos..pos + 4].copy_from_slice(b"head");
    h[pos + 66..pos + 68].copy_from_slice(&1u16.to_le_bytes());
    let crc = crc32c(&h[pos..pos + 4096]);
    h[pos + 4..pos + 8].copy_from_slice(&crc.to_le_bytes());
    let pos = 4 * 65536;
    h[pos..pos + 4].copy_from_slice(b"regi");
    h[pos + 8..pos + 12].copy_from_slice(&2u32.to_le_bytes());
    for (i, key) in [
        "2dc27766-f623-4200-9d64-115e9bfd4a08",
        "8b7ca206-4790-4b9a-b8fe-575f050f886e",
    ]
    .iter()
    .enumerate()
    {
        let off = pos + 16 + i * 32;
        h[off..off + 16].copy_from_slice(&hex_uuid(key));
        h[off + 16..off + 24].copy_from_slice(&(((i + 1) * MIB) as u64).to_le_bytes());
        h[off + 24..off + 28].copy_from_slice(&(MIB as u32).to_le_bytes());
        h[off + 28..off + 32].copy_from_slice(&1u32.to_le_bytes());
    }
    let crc = crc32c(&h[pos..pos + 65536]);
    h[pos + 4..pos + 8].copy_from_slice(&crc.to_le_bytes());
    h[MIB..MIB + 8].copy_from_slice(&((4 * MIB + 6) as u64).to_le_bytes());
    h[MIB + 8..MIB + 16].copy_from_slice(&((3 * MIB + 6) as u64).to_le_bytes());
    h[2 * MIB..2 * MIB + 8].copy_from_slice(b"metadata");
    h[2 * MIB + 10..2 * MIB + 12].copy_from_slice(&3u16.to_le_bytes());
    let mut field = |i: usize, key: &str, off: u32, bytes: &[u8]| {
        let e = 2 * MIB + 32 * (i + 1);
        h[e..e + 16].copy_from_slice(&hex_uuid(key));
        h[e + 16..e + 20].copy_from_slice(&off.to_le_bytes());
        h[e + 20..e + 24].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        h[e + 24..e + 28].copy_from_slice(&4u32.to_le_bytes());
        let d = 2 * MIB + off as usize;
        h[d..d + bytes.len()].copy_from_slice(bytes);
    };
    let mut b1 = Vec::new();
    b1.extend_from_slice(&(MIB as u32).to_le_bytes());
    b1.extend_from_slice(&0u32.to_le_bytes());
    field(0, "caa16737-fa36-4d43-b3b6-33f0aa44e76b", 65536, &b1);
    field(
        1,
        "2fa54224-cd1b-4876-b211-5dbed83bf4b8",
        65568,
        &(data.len() as u64).to_le_bytes(),
    );
    field(
        2,
        "8141bf1d-a96f-4709-ba47-f233a8faab5f",
        65584,
        &512u32.to_le_bytes(),
    );
    let mut out = h;
    out.extend_from_slice(&data[MIB..]);
    out.extend_from_slice(&data[..MIB]);
    out
}

fn raid_array(data: &[u8], kind: &str, layout: &str, unit: usize) -> Vec<Vec<u8>> {
    let mut data = data.to_vec();
    while data.len() % (2 * unit) != 0 {
        data.push(0);
    }
    let mut parts = [vec![], vec![], vec![]];
    let mut i = 0;
    while i < data.len() {
        let a = data[i..i + unit].to_vec();
        let b = data[i + unit..i + unit * 2].to_vec();
        if kind != "5" {
            parts[0].extend_from_slice(&a);
            parts[1].extend_from_slice(&b);
        } else {
            let mut parity = (i / (2 * unit)) % 3;
            if layout.starts_with("left") {
                parity = 2 - parity;
            }
            let first = if layout.ends_with("-symmetric") {
                (parity + 1) % 3
            } else {
                usize::from(parity == 0)
            };
            parts[first].extend_from_slice(&a);
            parts[3 - first - parity].extend_from_slice(&b);
            let mut p = vec![0u8; unit];
            for k in 0..unit {
                p[k] = a[k] ^ b[k];
            }
            parts[parity].extend_from_slice(&p);
        }
        i += unit * 2;
    }
    match kind {
        "0" => vec![parts[0].clone(), parts[1].clone()],
        "1" => vec![data.clone(), data.clone()],
        "10" => vec![
            parts[0].clone(),
            parts[0].clone(),
            parts[1].clone(),
            parts[1].clone(),
        ],
        "linear" => vec![data[..unit].to_vec(), data[unit..].to_vec()],
        _ => vec![parts[0].clone(), parts[1].clone(), parts[2].clone()],
    }
}

#[test]
fn fat_gpt_quick_scan_restores_named_file() {
    let d = Case::new();
    let img_path = d.file("test.img");
    let name = "项目会议记录.gpx";
    let content = PAYLOAD.repeat(24);
    for bits in [12u32, 16] {
        let volume = fat(bits, name, &content);
        for sector in [512usize, 4096] {
            let disk = gpt(&volume, sector);
            fs::write(&img_path, &disk).unwrap();
            let sess = format!("fat-{bits}-{sector}.jiyi");
            let rows = d.call(&["scan", "test.img", "--mode", "quick", "-s", &sess], true);
            let hit = rows.iter().find(|r| r["ext"] == "gpx").unwrap();
            assert_eq!(hit["path_state"], "partial");
            assert_eq!(hit["grade"], "C");
            let got = hit["name"].as_str().unwrap();
            assert!(
                got.ends_with(&format!("PROJECT/{name}")),
                "bits={bits} sector={sector}: {got}"
            );
            let copy = d.recover_all(
                &["recover", "test.img", "-s", &sess],
                &format!("fat-{bits}-{sector}"),
            );
            assert_eq!(copy, content);
            assert_eq!(fs::read(&img_path).unwrap(), disk);
            // 破坏备份 GPT 校验后应拒绝识别
            for (k, bad) in [disk.len() - sector + 16, disk.len() - sector - 16384 + 45]
                .into_iter()
                .enumerate()
            {
                let mut corrupt = disk.clone();
                corrupt[bad] ^= 1;
                fs::write(&img_path, &corrupt).unwrap();
                d.call(
                    &[
                        "scan",
                        "test.img",
                        "--mode",
                        "quick",
                        "-s",
                        &format!("bad-{bits}-{sector}-{k}.jiyi"),
                    ],
                    false,
                );
            }
        }
    }
}

#[test]
fn virtual_disks_deep_scan_and_recover() {
    let d = Case::new();
    let mut data = vec![0u8; 2 * MIB];
    data[MIB - 12..MIB - 12 + PAYLOAD.len()].copy_from_slice(PAYLOAD);
    let images: [(&str, Vec<u8>); 5] = [
        ("fixed.vhd", vhd(&data, false)),
        ("dynamic.vhd", vhd(&data, true)),
        ("disk.vdi", vdi(&data)),
        ("disk.vmdk", vmdk(&data)),
        ("disk.vhdx", vhdx(&data)),
    ];
    for (name, bytes) in &images {
        let img = d.file(name);
        fs::write(&img, bytes).unwrap();
        let rows = d.call(
            &[
                "scan",
                name,
                "--types",
                "gpx",
                "-s",
                &format!("{name}.jiyi"),
            ],
            true,
        );
        assert_eq!(rows.len(), 1, "{name}");
        assert_eq!(
            rows[0]["ranges"],
            serde_json::json!([[MIB - 12, PAYLOAD.len()]]),
            "{name}"
        );
        let copy = d.recover_all(&["recover", name, "-s", &format!("{name}.jiyi")], name);
        assert_eq!(copy, PAYLOAD, "{name}");
        assert_eq!(fs::read(&img).unwrap(), *bytes, "{name}");
    }
}

#[test]
fn raid_levels_reconstruct_payload_read_only() {
    let d = Case::new();
    let mut data = vec![0u8; 32768];
    let mut p = 4080;
    while p < data.len() - 100 {
        data[p..p + PAYLOAD.len()].copy_from_slice(PAYLOAD);
        p += 4096;
    }
    for kind in ["0", "1", "10", "linear", "5"] {
        let layouts: Vec<&str> = if kind == "5" {
            vec![
                "left-symmetric",
                "right-symmetric",
                "left-asymmetric",
                "right-asymmetric",
            ]
        } else {
            vec!["left-symmetric"]
        };
        for layout in layouts {
            let members = raid_array(&data, kind, layout, 4096);
            let mut paths: Vec<String> = Vec::new();
            for (i, m) in members.iter().enumerate() {
                let name = format!("{kind}-{layout}-disk{i}");
                let mut raw = vec![0u8; 512];
                raw.extend_from_slice(m);
                fs::write(d.file(&name), &raw).unwrap();
                paths.push(name);
            }
            let missing_options: Vec<i32> = if kind == "5" {
                vec![-1, 0, 1, 2]
            } else {
                vec![-1]
            };
            for missing in missing_options {
                let mut use_paths = paths.clone();
                if missing >= 0 {
                    use_paths[missing as usize] = "-".into();
                }
                let sess = format!("raid-{kind}-{layout}-{missing}.jiyi");
                let mut args: Vec<String> = vec![
                    "scan".into(),
                    use_paths[0].clone(),
                    "--types".into(),
                    "gpx".into(),
                    "--raid".into(),
                    kind.into(),
                    "--layout".into(),
                    layout.into(),
                    "--stripe".into(),
                    "4096".into(),
                    "--offset".into(),
                    "512".into(),
                ];
                for u in &use_paths[1..] {
                    args.push("--member".into());
                    args.push(u.clone());
                }
                args.push("-s".into());
                args.push(sess.clone());
                let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let rows = d.call(&refs, true);
                assert_eq!(
                    rows.len(),
                    7,
                    "kind={kind} layout={layout} missing={missing}"
                );
                let outdir = format!("out-{sess}");
                fs::create_dir_all(d.file(&outdir)).unwrap();
                let mut rec: Vec<&str> = vec![
                    "recover",
                    &use_paths[0],
                    "--raid",
                    kind,
                    "--layout",
                    layout,
                    "--stripe",
                    "4096",
                    "--offset",
                    "512",
                ];
                let mut owned: Vec<String> = Vec::new();
                for u in &use_paths[1..] {
                    owned.push("--member".into());
                    owned.push(u.clone());
                }
                rec.extend(owned.iter().map(String::as_str));
                rec.extend(["-s", &sess, "-o", &outdir, "--all"]);
                let out = d.call(&rec, true);
                let dir = PathBuf::from(out[0]["directory"].as_str().unwrap());
                let manifest: Value =
                    serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
                assert_eq!(manifest["results"].as_array().unwrap().len(), 7);
                for item in manifest["results"].as_array().unwrap() {
                    let copy = fs::read(dir.join(item["path"].as_str().unwrap())).unwrap();
                    assert_eq!(
                        copy, PAYLOAD,
                        "kind={kind} layout={layout} missing={missing}"
                    );
                }
            }
        }
    }
}
