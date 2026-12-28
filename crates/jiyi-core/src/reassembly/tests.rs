//! Whole scans over synthetic disks. Every accepted result is compared with the
//! original bytes, and every damaged variant must not produce one.
use super::*;
use std::io::Write;
use video::tests::{atom, avc_description, video_track, words};

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    /// No zero bytes, so the data can be used as an escaped NAL payload.
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| (self.next() >> 24) as u8 | 1).collect()
    }
}

fn movie(seed: u64, count: usize, largest: usize) -> Vec<u8> {
    let mut random = Random(seed);
    let sizes: Vec<_> = (0..count).map(|_| 64 + random.below(largest)).collect();
    let mut payload = Vec::new();
    for (i, &n) in sizes.iter().enumerate() {
        payload.extend(words(&[n - 4]));
        payload.push(if i == 0 { 0x65 } else { 0x41 });
        payload.extend(random.bytes(n - 5));
    }
    let head = [atom(b"ftyp", b"isom\0\0\0\0"), atom(b"mdat", &payload)].concat();
    let table = [
        avc_description(),
        atom(b"stsz", &[words(&[0, 0, count]), words(&sizes)].concat()),
        atom(b"stts", &words(&[0, 1, count, 1])),
        atom(b"stsc", &words(&[0, 1, 1, count, 1])),
        atom(b"stco", &words(&[0, 1, 24])),
    ]
    .concat();
    [head, atom(b"moov", &video_track(&table))].concat()
}

/// Cut `file` at `cuts` (in units) and place the parts in the given order, with
/// unrelated data between them.
fn place(disk: &mut Vec<u8>, file: &[u8], cuts: &[usize], order: &[usize], unit: usize) {
    let mut edges = vec![0];
    edges.extend(cuts.iter().map(|c| c * unit));
    edges.push(file.len());
    for &i in order {
        disk.extend(&file[edges[i]..edges[i + 1]]);
        disk.resize(disk.len().next_multiple_of(unit), 0);
        disk.extend(b"unrelated text ".repeat(unit).iter().take(unit));
    }
}

fn scan(disk: &[u8]) -> Vec<serde_json::Value> {
    let mut src = Source::fixture(disk);
    fragments::scan(&mut src, 0).unwrap();
    src.output.take()
}

fn joined(disk: &[u8], row: &serde_json::Value) -> Option<Vec<u8>> {
    let ranges: Vec<Span> = serde_json::from_value(row.get("ranges")?.clone()).unwrap();
    Some(
        ranges
            .iter()
            .flat_map(|&(at, n)| disk[at..at + n].iter().copied())
            .collect(),
    )
}

/// Grade of the result equal to `file`. No other result may claim certainty.
fn grade(disk: &[u8], files: &[&[u8]]) -> Vec<Option<String>> {
    let mut found = vec![None; files.len()];
    for row in scan(disk) {
        let Some(bytes) = joined(disk, &row) else {
            continue;
        };
        let grade = row["grade"].as_str().unwrap();
        match files.iter().position(|f| *f == bytes) {
            Some(i) => found[i] = Some(grade.to_owned()),
            None => assert_eq!(grade, "D", "{row}"),
        }
    }
    found
}

#[test]
fn several_movies_with_runs_of_any_length_and_order_share_one_sweep() {
    let files: Vec<_> = (1..5).map(|i| movie(i * 77, 400, 900)).collect();
    let mut disk = vec![0; BLOCK];
    for (i, file) in files.iter().enumerate() {
        let cuts = [3 + i, 7 + 2 * i, 20, 31 + i];
        place(&mut disk, file, &cuts, &[4, 1, 3, 0, 2], BLOCK);
    }
    let files: Vec<_> = files.iter().map(|f| &f[..]).collect();
    assert_eq!(grade(&disk, &files), vec![Some("C".to_owned()); 4]);
    let sweeps = scan(&disk)
        .iter()
        .filter(|r| r["video_progress"]["phase"] == "Locate")
        .filter(|r| r["video_progress"]["processed"] == r["video_progress"]["total"])
        .count();
    assert_eq!(sweeps, 1);
}

#[test]
fn differing_copies_are_all_listed_and_none_is_called_certain() {
    let file = movie(5, 400, 900);
    let mut disk = Vec::new();
    place(&mut disk, &file, &[8, 20], &[2, 0, 1], BLOCK);
    // Same headers and lengths, one different byte inside a frame.
    let mut copy = file[8 * BLOCK..20 * BLOCK].to_vec();
    let at = 5 * BLOCK + 100;
    copy[at] = if copy[at] == 0x33 { 0x35 } else { 0x33 };
    disk.extend(&copy);
    let rows = scan(&disk);
    let results: Vec<_> = rows.iter().filter(|r| r.get("ranges").is_some()).collect();
    assert_eq!(results.len(), 2);
    assert!(results
        .iter()
        .all(|r| r["grade"] == "D" && r["video_alternative"] == true));
    let mut contents: Vec<_> = results.iter().map(|r| joined(&disk, r).unwrap()).collect();
    assert!(contents.contains(&file));
    contents.dedup();
    assert_eq!(contents.len(), 2);
    // An identical copy adds nothing to decide.
    let start = disk.len() - copy.len();
    disk[start..].copy_from_slice(&file[8 * BLOCK..20 * BLOCK]);
    assert_eq!(grade(&disk, &[&file]), [Some("C".to_owned())]);
}

#[test]
fn a_cut_inside_a_long_frame_is_reported_as_uncertain() {
    // Frames span about 25 blocks, so nothing marks the position of the cut.
    let file = movie(9, 40, 100_000);
    let mut disk = Vec::new();
    place(&mut disk, &file, &[100, 200], &[2, 0, 1], BLOCK);
    let rows = scan(&disk);
    let results: Vec<_> = rows.iter().filter(|r| r.get("ranges").is_some()).collect();
    assert!(!results.is_empty());
    for row in results {
        assert_eq!(row["grade"], "D");
        let doubt: Vec<Span> = serde_json::from_value(row["uncertain"].clone()).unwrap();
        // Outside the stated spans every byte must be right.
        let bytes = joined(&disk, row).unwrap();
        assert_eq!(bytes.len(), file.len());
        for (i, (a, b)) in bytes.iter().zip(&file).enumerate() {
            assert!(a == b || doubt.iter().any(|d| (d.0..d.0 + d.1).contains(&i)));
        }
    }
}

#[test]
fn missing_and_damaged_runs_yield_no_file() {
    let file = movie(13, 400, 900);
    let mut disk = Vec::new();
    place(&mut disk, &file, &[8, 20], &[2, 0], BLOCK);
    let rows = scan(&disk);
    assert!(rows.iter().all(|r| r.get("ranges").is_none()));
    let issue = rows
        .iter()
        .find(|r| r.get("video_issue").is_some())
        .unwrap();
    assert_eq!(issue["video_issue"], "missing_unit");
    let part = |key: &str| issue[key].as_u64().unwrap();
    assert!(part("video_located") > 0 && part("video_located") < part("video_total"));
}

#[test]
fn volumes_with_shifted_data_areas_use_their_own_grid() {
    let file = movie(21, 300, 900);
    // 35 reserved sectors and two tables put the data at 2048 bytes mod 4096.
    let mut disk = vec![0; 512 * (35 + 2 * 1000 + 1)];
    disk[11..13].copy_from_slice(&512u16.to_le_bytes());
    disk[13] = 8;
    disk[14..16].copy_from_slice(&36u16.to_le_bytes());
    disk[16] = 2;
    disk[36..40].copy_from_slice(&1000u32.to_le_bytes());
    disk[82..90].copy_from_slice(b"FAT32   ");
    disk[510..512].copy_from_slice(&[0x55, 0xaa]);
    let mut data = Vec::new();
    place(&mut data, &file, &[6, 15], &[1, 2, 0], BLOCK);
    assert_eq!(disk.len() % BLOCK, 2048);
    disk.extend(&data);
    assert_eq!(grade(&disk, &[&file]), [Some("C".to_owned())]);
    let rows = scan(&disk);
    assert_eq!(rows.last().unwrap()["position"], disk.len());
}

#[test]
fn unreadable_sectors_are_skipped_and_never_exported() {
    let (good, bad) = (movie(31, 300, 900), movie(32, 300, 900));
    let mut disk = Vec::new();
    place(&mut disk, &good, &[6, 15], &[1, 2, 0], BLOCK);
    let second = disk.len();
    place(&mut disk, &bad, &[6, 15], &[1, 2, 0], BLOCK);
    let mut src = Source::fixture(&disk);
    let hole = second + 3 * BLOCK;
    src.faults.borrow_mut().push(hole..hole + 512);
    fragments::scan(&mut src, 0).unwrap();
    let rows = src.output.take();
    let results: Vec<_> = rows.iter().filter_map(|r| joined(&disk, r)).collect();
    assert_eq!(results, [good]);
    assert_eq!(rows.last().unwrap()["unreadable_blocks"], 1);
    // Ordinary reads still fail loudly.
    assert!(src.read_data(hole, 16).is_err());
}

#[test]
fn a_resumed_scan_finds_the_same_files() {
    let files: Vec<_> = (1..4).map(|i| movie(i * 1234, 300, 900)).collect();
    let mut disk = Vec::new();
    for file in &files {
        place(&mut disk, file, &[5, 12], &[2, 0, 1], BLOCK);
        disk.resize(disk.len().next_multiple_of(4 * MIB), 0);
    }
    let names = |start: usize| -> Vec<String> {
        let mut src = Source::fixture(&disk);
        fragments::scan(&mut src, start).unwrap();
        let rows = src.output.take();
        rows.iter()
            .filter(|r| r.get("ranges").is_some())
            .map(|r| format!("{} {}", r["ranges"], r["grade"]))
            .collect()
    };
    let all = names(0);
    assert_eq!(all.len(), 3);
    assert_eq!(names(4 * MIB), all[1..]);
    assert_eq!(names(8 * MIB), all[2..]);
    assert!(names(disk.len()).is_empty());
    assert!(fragments::scan(&mut Source::fixture(&disk), 100).is_err());
}

fn archive(seed: u64) -> Vec<u8> {
    let mut random = Random(seed);
    let (mut data, mut directory) = (Vec::new(), Vec::new());
    for i in 0..5usize {
        let name = format!("part{i}.bin");
        let body = random.bytes(9000 + 5000 * i);
        let packed = if i % 2 == 0 {
            body.clone()
        } else {
            let level = flate2::Compression::default();
            let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), level);
            encoder.write_all(&body).unwrap();
            encoder.finish().unwrap()
        };
        let mut common = vec![20, 0, 0, 0, if i % 2 == 0 { 0 } else { 8 }, 0, 0, 0, 0, 0];
        common.extend(crc32fast::hash(&body).to_le_bytes());
        common.extend((packed.len() as u32).to_le_bytes());
        common.extend((body.len() as u32).to_le_bytes());
        common.extend((name.len() as u32).to_le_bytes());
        directory.extend(b"PK\x01\x02\x14\0");
        directory.extend(&common);
        directory.extend([0; 10]);
        directory.extend((data.len() as u32).to_le_bytes());
        directory.extend(name.as_bytes());
        data.extend(b"PK\x03\x04");
        data.extend(&common);
        data.extend(name.as_bytes());
        data.extend(packed);
    }
    let start = data.len() as u32;
    data.extend(&directory);
    data.extend(b"PK\x05\x06\0\0\0\0\x05\0\x05\0");
    data.extend((directory.len() as u32).to_le_bytes());
    data.extend(start.to_le_bytes());
    data.extend([0, 0]);
    data
}

#[test]
fn archives_are_joined_in_any_order_and_rejected_when_damaged() {
    let file = archive(3);
    let mut disk = Vec::new();
    place(&mut disk, &file, &[4, 9, 15], &[3, 1, 0, 2], BLOCK);
    assert_eq!(grade(&disk, &[&file]), [Some("B".to_owned())]);
    // One wrong byte inside a member fails its CRC wherever the cuts are.
    let at = find(&disk, &file[6 * BLOCK..6 * BLOCK + 64]).unwrap();
    disk[at + 40] ^= 0x10;
    assert_eq!(grade(&disk, &[&file]), [None]);
}

fn ogg(seed: u64, pages: usize) -> Vec<u8> {
    let mut random = Random(seed);
    let mut data = Vec::new();
    for i in 0..pages {
        let lacing = 1 + random.below(20);
        let flags = if i == 0 {
            2
        } else {
            4 * u8::from(i + 1 == pages)
        };
        let mut page = [
            &b"OggS\0"[..],
            &[flags],
            &[0; 8],
            &(seed as u32).to_le_bytes(),
        ]
        .concat();
        page.extend((i as u32).to_le_bytes());
        page.extend([0; 4]);
        page.push(lacing as u8);
        page.extend(vec![250; lacing]);
        page.extend(random.bytes(250 * lacing));
        let crc = chain::ogg_crc(&page).to_le_bytes();
        page[22..26].copy_from_slice(&crc);
        data.extend(page);
    }
    data
}

#[test]
fn ogg_pages_continue_across_runs_only_with_valid_numbers_and_checksums() {
    let (first, second) = (ogg(7, 40), ogg(8, 40));
    let mut disk = Vec::new();
    place(&mut disk, &first, &[3, 11, 17], &[2, 0, 3, 1], BLOCK);
    place(&mut disk, &second, &[5, 9], &[2, 1, 0], BLOCK);
    let b = Some("B".to_owned());
    assert_eq!(grade(&disk, &[&first, &second]), [b.clone(), b.clone()]);
    let at = find(&disk, &first[13 * BLOCK..13 * BLOCK + 64]).unwrap();
    disk[at + 9] ^= 1;
    assert_eq!(grade(&disk, &[&first, &second]), [None, b]);
}

#[test]
fn png_chunks_are_joined_in_any_order() {
    let mut random = Random(99);
    let (width, height) = (300usize, 200usize);
    let mut rows = Vec::new();
    for _ in 0..height {
        rows.push(0);
        rows.extend(random.bytes(width));
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(&rows).unwrap();
    let packed = encoder.finish().unwrap();
    let chunk = |name: &[u8], body: &[u8]| {
        let data = [name, body].concat();
        let crc = crc32fast::hash(&data).to_be_bytes();
        [&(body.len() as u32).to_be_bytes()[..], &data, &crc].concat()
    };
    let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
    let header = [words(&[width, height]), vec![8, 0, 0, 0, 0]].concat();
    file.extend(chunk(b"IHDR", &header));
    for part in packed.chunks(8192) {
        file.extend(chunk(b"IDAT", part));
    }
    file.extend(chunk(b"IEND", b""));
    let mut disk = Vec::new();
    place(&mut disk, &file, &[2, 7, 10], &[1, 3, 0, 2], BLOCK);
    assert_eq!(grade(&disk, &[&file]), [Some("B".to_owned())]);
    let at = find(&disk, &file[8 * BLOCK..8 * BLOCK + 64]).unwrap();
    disk[at + 5] ^= 2;
    assert_eq!(grade(&disk, &[&file]), [None]);
}

struct Bits(Vec<u8>, u32, u32);

impl Bits {
    fn put(&mut self, value: u32, n: u32) {
        for i in (0..n).rev() {
            self.1 = self.1 << 1 | (value >> i & 1);
            self.2 += 1;
            if self.2 == 8 {
                self.0.push(self.1 as u8);
                if self.1 as u8 == 255 {
                    self.0.push(0);
                }
                (self.1, self.2) = (0, 0);
            }
        }
    }
    fn value(&mut self, code: u32, v: i32) {
        let size = 32 - v.unsigned_abs().leading_zeros();
        self.put(code + size, 4);
        let raw = if v < 0 { v + (1 << size) - 1 } else { v };
        self.put(raw as u32, size);
    }
}

// Grey picture with a smooth gradient and noise. Four-bit codes for both tables.
fn photo(seed: u64, columns: usize, rows: usize) -> Vec<u8> {
    let mut random = Random(seed);
    let mut file = b"\xff\xd8\xff\xdb\0\x43\0".to_vec();
    file.extend([4; 64]);
    file.extend(b"\xff\xc0\0\x0b\x08");
    for n in [rows * 8, columns * 8] {
        file.extend((n as u16).to_be_bytes());
    }
    file.extend(b"\x01\x01\x11\0");
    for class in [0u8, 0x10] {
        file.extend([
            0xff, 0xc4, 0, 31, class, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ]);
        file.extend(0..12);
    }
    file.extend(b"\xff\xda\0\x08\x01\x01\0\0\x3f\0");
    let mut bits = Bits(Vec::new(), 0, 0);
    let mut last = 0;
    for i in 0..columns * rows {
        let (x, y) = (i % columns, i / columns);
        let level = (x + y * 2 + (seed as usize % 5) * 20) as i32 % 160 - 80;
        bits.value(0, level - last);
        last = level;
        for _ in 0..63 {
            let sign = if random.below(2) == 0 { 1 } else { -1 };
            bits.value(0, sign * (1 + random.below(7) as i32));
        }
    }
    while bits.2 != 0 {
        bits.put(1, 1);
    }
    file.extend(bits.0);
    file.extend([0xff, 0xd9]);
    file
}

#[test]
fn photos_continue_after_a_gap_when_every_code_still_decodes() {
    let file = photo(3, 60, 24);
    assert_eq!(jpeg::probe(&file), jpeg::Probe::Complete(file.len()));
    assert_ne!(
        jpeg::probe(&file[..file.len() - 2]),
        jpeg::Probe::Complete(file.len())
    );
    let mut disk = file[..5 * BLOCK].to_vec();
    disk.extend(photo(4, 30, 10));
    disk.resize(disk.len().next_multiple_of(BLOCK), 0);
    disk.extend(Random(6).bytes(3 * BLOCK));
    disk.extend(&file[5 * BLOCK..]);
    let found = grade(&disk, &[&file]);
    assert!(found[0].is_some(), "{found:?}");
    // Without its second half there is nothing to offer.
    disk.truncate(disk.len() - (file.len() - 5 * BLOCK));
    assert_eq!(grade(&disk, &[&file]), [None]);
}

#[test]
fn results_never_reuse_or_leave_the_source() {
    assert_eq!(
        ranges(&[(0, 10), (8, 20)], 16, 100),
        Some(vec![(10, 8), (28, 8)])
    );
    assert_eq!(ranges(&[(0, 10), (8, 4)], 16, 100), None);
    assert_eq!(ranges(&[(0, 10), (8, 90)], 16, 100), None);
    assert_eq!(ranges(&[(0, 10), (8, -20)], 16, 100), None);
}

#[test]
fn budgets_end_a_search_without_a_result() {
    let disk = vec![7; 4 * MIB];
    let src = Source::fixture(&disk);
    let mut budget = 3 * LINE;
    let mut reader = Reader::new(&src, 0, &mut budget);
    assert!(reader.read(0, 16).is_some() && reader.read(LINE, 16).is_some());
    assert!(reader.read(0, 16).is_some());
    assert!(reader.read(3 * LINE, 16).is_none());
    assert!(reader.error.is_none() && *reader.remaining == 0);
}

#[test]
fn conflicting_tails_are_combined_with_conflicting_runs_up_to_a_limit() {
    let file = movie(41, 400, 900);
    let mut disk = Vec::new();
    place(&mut disk, &file, &[8, 20, 30], &[3, 2, 0, 1], BLOCK);
    let change = |data: &[u8], at: usize, value: u8| {
        let mut copy = data.to_vec();
        copy[at] = if copy[at] == value { value + 2 } else { value };
        copy.resize(copy.len().next_multiple_of(BLOCK), 0);
        copy
    };
    // Two bodies and two tails, the latter with equal sample tables.
    disk.extend(change(&file[8 * BLOCK..20 * BLOCK], 5 * BLOCK + 99, 0x33));
    disk.extend(change(&file[30 * BLOCK..], 2 * BLOCK + 99, 0x33));
    let count = |disk: &[u8]| {
        let rows = scan(disk);
        let list: Vec<_> = rows.iter().filter_map(|r| joined(disk, r)).collect();
        assert!(rows
            .iter()
            .all(|r| r.get("ranges").is_none() || r["grade"] == "D"));
        let limited = rows.iter().any(|r| r["video_issue"] == "variant_limit");
        (list.len(), list.contains(&file), limited)
    };
    assert_eq!(count(&disk), (4, true, false));
    // Twelve combinations exceed the limit. A partial list would hide some.
    for value in [0x43, 0x53, 0x63, 0x73] {
        disk.extend(change(&file[20 * BLOCK..30 * BLOCK], 3 * BLOCK + 99, value));
    }
    assert_eq!(count(&disk), (0, false, true));
}

#[test]
fn conflicting_ogg_copies_with_valid_page_crcs_are_not_chosen_by_distance() {
    let file = ogg(7, 40);
    let mut other = file.clone();
    let at = memchr::memmem::find_iter(&other, b"OggS").last().unwrap();
    *other.last_mut().unwrap() ^= 1;
    other[at + 22..at + 26].fill(0);
    let crc = chain::ogg_crc(&other[at..]);
    other[at + 22..at + 26].copy_from_slice(&crc.to_le_bytes());
    let mut disk = Vec::new();
    place(&mut disk, &file, &[5], &[1, 0], BLOCK);
    let mut copies = disk.clone();
    place(&mut copies, &file, &[5], &[1], BLOCK);
    assert_eq!(grade(&copies, &[&file]), [Some("B".into())]);
    place(&mut disk, &other, &[5], &[1], BLOCK);
    assert!(scan(&disk).iter().all(|row| row.get("ranges").is_none()));
}

#[test]
fn png_markers_across_windows_are_collected_once() {
    for i in 0..4 {
        let mut bytes = vec![0; BLOCK * 2];
        let at = BLOCK + i;
        bytes[at..at + 4].copy_from_slice(b"IDAT");
        let mut tails = fragments::tails::Tails::default();
        tails.record(0, &bytes, BLOCK);
        tails.record(BLOCK, &bytes[BLOCK..], BLOCK);
        assert_eq!(tails.marks.chunks.len(), 1);
        assert_eq!(tails.marks.chunks[0].at, at - 4);
    }
}
