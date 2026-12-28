use super::*;

pub(crate) fn atom(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let size = (data.len() as u32 + 8).to_be_bytes();
    [size.as_slice(), name, data].concat()
}

pub(crate) fn words(values: &[usize]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|&n| (n as u32).to_be_bytes())
        .collect()
}

// Real sample tables with synthetic NAL payloads. Do not require a codec in CI.
fn movie(hevc: bool, width: usize, front: bool, fixed: bool) -> Vec<u8> {
    let brand = if hevc { b"3gp6" } else { b"isom" };
    let ftyp = atom(b"ftyp", &[brand.as_slice(), &[0; 4]].concat());
    let mut payload = Vec::new();
    let mut sizes = Vec::new();
    for i in 0..120 {
        let size = if fixed { 184 } else { 157 + (i * 13) % 71 };
        sizes.push(size);
        let first = 10 + i % 61;
        for (n, kind) in [
            (first, if hevc { 78 } else { 6 }),
            (size - first, if hevc { 38 } else { 0x65 }),
        ] {
            payload.extend_from_slice(&words(&[n - width])[4 - width..]);
            payload.extend([kind, 1]);
            payload.resize(payload.len() + n - width - 2, i as u8);
        }
    }
    let index = |offset| {
        let mut config = vec![0; if hevc { 23 } else { 7 }];
        config[0] = 1;
        config[if hevc { 21 } else { 4 }] = 0xfc | (width - 1) as u8;
        let extra = atom(if hevc { b"hvcC" } else { b"avcC" }, &config);
        let codec = atom(
            if hevc { b"hvc1" } else { b"avc1" },
            &[vec![0; 78], extra].concat(),
        );
        let n = sizes.len();
        let stsz = if fixed {
            words(&[0, sizes[0], n])
        } else {
            [words(&[0, 0, n]), words(&sizes)].concat()
        };
        let offsets = if hevc {
            atom(b"co64", &words(&[0, 1, 0, offset]))
        } else {
            atom(b"stco", &words(&[0, 1, offset]))
        };
        let stbl = atom(
            b"stbl",
            &[
                atom(b"stsd", &[words(&[0, 1]), codec].concat()),
                atom(b"stsz", &stsz),
                atom(b"stts", &words(&[0, 1, n, 1])),
                atom(b"stsc", &words(&[0, 1, 1, n, 1])),
                offsets,
            ]
            .concat(),
        );
        let handler = atom(b"hdlr", &[&[0; 8][..], b"vide"].concat());
        let media = atom(b"mdia", &[handler, atom(b"minf", &stbl)].concat());
        atom(
            b"moov",
            &[atom(b"trak", &media), atom(b"free", &[0; BLOCK])].concat(),
        )
    };
    let offset = ftyp.len() + 8;
    let mdat = atom(b"mdat", &payload);
    if front {
        [ftyp, index(offset + index(0).len()), mdat].concat()
    } else {
        [ftyp, mdat, index(offset)].concat()
    }
}

#[test]
fn multi_nal_two_gaps_round_trip() {
    for (hevc, width, front, fixed) in [
        (false, 4, false, false),
        (true, 2, true, true),
        (false, 1, false, true),
        (true, 4, false, false),
    ] {
        let original = movie(hevc, width, front, fixed);
        assert_eq!(check(&original), Some(true));
        assert!(recover(&original, &mut (64 * MIB)).is_none());
        let mut disk = original.clone();
        // Decoy with the correct first NAL header but a bad second header.
        let mut decoy = original[2 * BLOCK..3 * BLOCK].to_vec();
        decoy[256..].fill(0xff);
        disk.splice(4 * BLOCK..4 * BLOCK, vec![0; 2 * BLOCK]);
        disk.splice(2 * BLOCK..2 * BLOCK, decoy);
        let mut budget = 64 * MIB;
        let join = recover(&disk, &mut budget).unwrap();
        assert_eq!(join.grade, "C");
        assert_eq!(join.kind, if hevc { "3gp" } else { "mp4" });
        assert_eq!(join.ranges.len(), 3);
        let copy: Vec<u8> = join
            .ranges
            .iter()
            .flat_map(|&(p, n)| &disk[p..p + n])
            .copied()
            .collect();
        assert_eq!(copy, original);
        assert!(recover(&disk, &mut 32).is_none());
    }
}

#[test]
fn duplicate_possible_blocks_and_truncation_are_rejected() {
    let original = movie(false, 4, false, false);
    let mut disk = original.clone();
    let mut duplicate = original[2 * BLOCK..3 * BLOCK].to_vec();
    duplicate[0] ^= 1;
    disk.splice(2 * BLOCK..2 * BLOCK, duplicate);
    let mut budget = 64 * MIB;
    assert!(recover(&disk, &mut budget).is_none());
    disk.pop();
    assert!(recover(&disk, &mut budget).is_none());
    assert!(!supported_header(b"\0\0\0\x18ftypheic"));
}

#[test]
fn invalid_index_before_real_tail_is_skipped() {
    let original = movie(false, 4, false, false);
    let mut disk = original.clone();
    let pos = layout(&disk).unwrap().plan.fixed.last().unwrap().0;
    let mut gap = vec![0; BLOCK];
    gap[pos % BLOCK..pos % BLOCK + 8].copy_from_slice(b"\0\0\0\x08moov");
    let start = pos / BLOCK * BLOCK;
    disk.splice(start..start, gap);
    let mut budget = 64 * MIB;
    assert_eq!(
        recover(&disk, &mut budget).unwrap().ranges,
        vec![(0, start), (start + BLOCK, original.len() - start)]
    );
}

#[test]
fn nal_inside_large_frame_anchors_an_otherwise_unknown_block() {
    // The first sample crosses two block boundaries. Its second NAL is in
    // the block with no sample start. The second sample starts in block 2.
    let mut movie = vec![0u8; 3 * BLOCK];
    let start = 32;
    let middle = BLOCK + 120;
    let next = 2 * BLOCK + 256;
    let track = Track {
        samples: vec![(start, next - start), (next, movie.len() - next)],
        hevc: false,
        prefix: 4,
    };
    for (pos, end) in [(start, middle), (middle, next), (next, movie.len())] {
        movie[pos..pos + 4].copy_from_slice(&words(&[end - pos - 4]));
        movie[pos + 4] = 0x65;
    }
    let mut disk = movie.clone();
    disk.splice(BLOCK..BLOCK, vec![0; BLOCK]);
    let mut budget = 8 * MIB;
    let locate = |track: &Track, data: &[u8], remaining: &mut usize| {
        track.locate(
            data,
            &Plan {
                size: movie.len(),
                fixed: vec![(0, start, 0)],
            },
            remaining,
        )
    };
    assert_eq!(
        locate(&track, &disk, &mut budget),
        Some(vec![(0, BLOCK), (2 * BLOCK, 2 * BLOCK)])
    );
    // One indivisible NAL supplies no evidence for where the gap belongs.
    disk[start..start + 4].copy_from_slice(&words(&[next - start - 4]));
    assert!(locate(&track, &disk, &mut budget).is_none());
}

fn two_runs(original: &[u8], block: usize) -> Vec<u8> {
    let mut disk = original.to_vec();
    disk.splice(block * BLOCK..block * BLOCK, vec![0xff; BLOCK]);
    disk
}

fn assert_exact(original: &[u8], disk: &[u8], kind: &str) {
    let join = recover(disk, &mut (64 * MIB)).unwrap();
    assert_eq!(join.grade, "C");
    assert_eq!(join.kind, kind);
    let bytes: Vec<_> = join
        .ranges
        .iter()
        .flat_map(|&(p, n)| &disk[p..p + n])
        .copied()
        .collect();
    assert_eq!(bytes.len(), original.len());
    assert!(bytes == original);
}

pub(crate) fn avc_description() -> Vec<u8> {
    let config = atom(b"avcC", &[1, 66, 0, 30, 0xff, 0, 0]);
    let visual = atom(b"avc1", &[vec![0; 78], config].concat());
    atom(b"stsd", &[words(&[0, 1]), visual].concat())
}

pub(crate) fn video_track(table: &[u8]) -> Vec<u8> {
    let header = atom(b"tkhd", &words(&[0, 0, 0, 1]));
    let handler = atom(b"hdlr", &[&[0; 8][..], b"vide"].concat());
    let media = atom(
        b"mdia",
        &[handler, atom(b"minf", &atom(b"stbl", table))].concat(),
    );
    atom(b"trak", &[header, media].concat())
}

fn payload(seed: usize) -> Vec<u8> {
    let mut data = Vec::new();
    for i in 0..24 {
        data.extend(words(&[508]));
        data.push(0x65);
        data.resize(data.len() + 507, (seed + i) as u8);
    }
    atom(b"mdat", &data)
}

#[test]
fn multiple_mdats_keep_nonmonotone_chunk_offsets_and_reject_overlap() {
    let first = atom(b"ftyp", b"isom\0\0\0\0");
    let second = first.len() + payload(0).len() + 8;
    let make = |offset| {
        let stbl = [
            avc_description(),
            atom(b"stsz", &words(&[0, 512, 48])),
            atom(b"stts", &words(&[0, 1, 48, 1])),
            atom(b"stsc", &words(&[0, 1, 1, 24, 1])),
            atom(b"stco", &words(&[0, 2, second, offset])),
        ]
        .concat();
        [
            first.clone(),
            payload(0),
            payload(24),
            atom(b"moov", &video_track(&stbl)),
        ]
        .concat()
    };
    let original = make(first.len() + 8);
    assert_eq!(check(&original), Some(true));
    assert_exact(&original, &two_runs(&original, 2), "mp4");
    assert!(recover(&two_runs(&make(second), 2), &mut (32 * MIB)).is_none());
}

fn fmp4() -> Vec<u8> {
    let stbl = [avc_description(), atom(b"stsz", &words(&[0, 0, 0]))].concat();
    let defaults = atom(b"trex", &words(&[0, 1, 1, 1, 512, 0]));
    let init = atom(
        b"moov",
        &[video_track(&stbl), atom(b"mvex", &defaults)].concat(),
    );
    let mut bytes = [atom(b"ftyp", b"iso5\0\0\0\0"), init].concat();
    let mut table = words(&[0, 1, 0, 2]);
    for i in 0..2 {
        table.extend(words(&[i * 24, bytes.len()]));
        table.extend([1, 1, 1]);
        let fragment = |offset| {
            let traf = atom(
                b"traf",
                &[
                    atom(b"tfhd", &words(&[0x20000, 1])),
                    atom(b"tfdt", &words(&[0, i * 24])),
                    atom(b"trun", &words(&[1, 24, offset])),
                ]
                .concat(),
            );
            atom(
                b"moof",
                &[atom(b"mfhd", &words(&[0, i + 1])), traf].concat(),
            )
        };
        bytes.extend(fragment(fragment(0).len() + 8));
        bytes.extend(payload(i * 24));
    }
    let tfra = atom(b"tfra", &table);
    let mfro = atom(b"mfro", &words(&[0, tfra.len() + 24]));
    bytes.extend(atom(b"mfra", &[tfra, mfro].concat()));
    bytes
}

#[test]
fn fragmented_movie_requires_matching_time_sequence_offsets_and_end() {
    let file = fmp4();
    assert_eq!(check(&file), Some(true));
    let short = &file[..memchr::memmem::rfind(&file, b"mfra").unwrap() - 4];
    assert_eq!(assessment::assess(short, "mp4").0, "limited");
    assert!(recover(&two_runs(short, 2), &mut (32 * MIB)).is_none());
    let disk = two_runs(&two_runs(&file, 5), 2);
    assert_exact(&file, &disk, "mp4");
    for (name, offset) in [
        (b"mfhd", 11),
        (b"tfdt", 11),
        (b"trun", 15),
        (b"tfra", 27),
        (b"mfro", 11),
    ] {
        let mut bad = disk.clone();
        let pos = memchr::memmem::rfind(&bad, name).unwrap();
        bad[pos + offset] ^= 1;
        assert!(recover(&bad, &mut (32 * MIB)).is_none(), "{name:?}");
    }
    assert!(recover(&disk[..disk.len() - 1], &mut (32 * MIB)).is_none());
}

fn chunk(name: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    [
        name.as_slice(),
        &(payload.len() as u32).to_le_bytes(),
        payload,
    ]
    .concat()
}

#[test]
fn avi_idx1_recovers_many_runs_but_rejects_changed_chunk_id() {
    let hdrl = chunk(
        b"LIST",
        &[b"hdrl".as_slice(), &chunk(b"avih", &[0; 56])].concat(),
    );
    let mut movi = b"movi".to_vec();
    let mut index = Vec::new();
    for i in 0..480 {
        let n = 160 + i % 61 * 2;
        index.extend(b"00dc");
        index.extend(16u32.to_le_bytes());
        index.extend((movi.len() as u32).to_le_bytes());
        index.extend((n as u32).to_le_bytes());
        movi.extend(chunk(b"00dc", &vec![i as u8; n]));
    }
    let file = chunk(
        b"RIFF",
        &[
            b"AVI ".to_vec(),
            hdrl,
            chunk(b"LIST", &movi),
            chunk(b"idx1", &index),
        ]
        .concat(),
    );
    let mut disk = file.clone();
    for block in (1..=18).rev() {
        disk = two_runs(&disk, block);
    }
    assert!(supported_header(&disk));
    assert_exact(&file, &disk, "avi");
    assert!(recover(&file, &mut (32 * MIB)).is_none());
    let pos = find(&disk, b"idx1").unwrap();
    disk[pos + 8] = b'2';
    assert!(recover(&disk, &mut (32 * MIB)).is_none());
}

#[test]
fn large_mp4_locates_a_gap_inside_a_slice_without_reading_a_gigabyte() {
    // A sparse file keeps this regression small. The first two samples have
    // normal index entries but are separated by a large span of other data.
    let base = 3 * BLOCK;
    let second = 1024 * MIB + 128;
    let split = 1024 * MIB + 2 * BLOCK;
    let third = second + 4 * BLOCK;
    let end = third + BLOCK;
    let brand = atom(b"ftyp", &[b'i', b's', b'o', b'm', 0, 0, 0, 0]);
    let first = brand.len() + 8;
    let table = [
        avc_description(),
        atom(b"stsz", &words(&[0, 0, 3, 256, 4 * BLOCK, BLOCK])),
        atom(b"stts", &words(&[0, 1, 3, 1])),
        atom(b"stsc", &words(&[0, 1, 1, 1, 1])),
        atom(b"stco", &words(&[0, 3, first, second, third])),
    ]
    .concat();
    let moov = atom(b"moov", &video_track(&table));
    let mut source = Source::fixture(&[]);
    source.size = base + end + BLOCK + moov.len();
    let file = source.file.plain().unwrap();
    let put = |pos: usize, data: &[u8]| file.write_all_at(data, (base + pos) as u64).unwrap();
    put(0, &brand);
    put(brand.len(), &words(&[end - brand.len()]));
    put(brand.len() + 4, b"mdat");
    for (pos, n) in [(first, 256), (second, 4 * BLOCK), (third + BLOCK, BLOCK)] {
        put(pos, &vec![0x55; n + if pos == second { BLOCK } else { 0 }]);
        put(pos, &words(&[n - 4]));
        put(pos + 4, &[0x65]);
    }
    put(end + BLOCK, &moov);
    let head = source.read_data(base, BLOCK).unwrap();
    let run = |mut budget| large::recover(&source, base, &head, &mut budget).unwrap();
    // All possible placements look legal. Do not pick one arbitrarily.
    assert!(matches!(run(8 * MIB), large::Outcome::Uncertain));
    put(split, &[0; BLOCK]);
    let large::Outcome::Found(join) = run(8 * MIB) else {
        panic!("missing large MP4")
    };
    assert_eq!(join.grade, "C");
    assert_eq!(
        join.ranges,
        [(0, split), (split + BLOCK, end + moov.len() - split)]
    );
    assert!(matches!(
        run(100),
        large::Outcome::Limited(VideoIssue::ReadLimit)
    ));
    put(split + BLOCK, &[0; BLOCK]);
    assert!(matches!(run(8 * MIB), large::Outcome::Uncertain));
    put(end + BLOCK + 4, b"gone");
    assert!(matches!(run(8 * MIB), large::Outcome::Search));
}
