//! Deterministic input compatibility checks. Uses only synthetic source bytes.
use super::*;

#[test]
fn session_round_trip_for_line_endings_and_all_truncation_points() {
    let header = json!({"schema":SESSION_SCHEMA,"session_format":SESSION_FORMAT});
    let row = json!({"ranges":[[512,9]], "why":"已删除", "name":"目录/文件.txt"});
    let records = format!("{header}\n{row}\n");
    let hash = format!("{:x}", Sha256::digest(records.as_bytes()));
    let footer = json!({"end":true,"count":1,"sha256":hash});
    for prefix in ["", "\u{feff}"] {
        for newline in ["\n", "\r\n"] {
            let stream = format!("{prefix}{header}{newline}{row}{newline}{footer}");
            let mut seen = Vec::new();
            session::read(stream.as_bytes(), 3, |_, _, value| {
                seen.push(value);
                Ok(())
            })
            .unwrap();
            assert_eq!(seen, [header.clone(), row.clone()]);
            for end in 0..stream.len() {
                assert!(session::read(&stream.as_bytes()[..end], 3, |_, _, _| Ok(())).is_err());
            }
            assert!(session::read(stream.as_bytes(), 2, |_, _, _| Ok(())).is_err());
        }
    }
}

#[test]
fn scan_scopes_preserve_alignment_and_window_boundaries() {
    let payload = br#"<gpx version="1.1"><wpt lat="20" lon="90"/></gpx>"#;
    for offset in [0, 1, 511, 512, 4095, 4096, MIB - 1, MIB] {
        let mut data = vec![0; offset];
        data.extend_from_slice(payload);
        let src = Source::fixture(&data);
        for alignment in [0, 512, 4096] {
            let scope = formats::Scope::parse(".GPX", ":", &alignment.to_string(), src.size as u64)
                .unwrap();
            for reuse in [false, true] {
                carve::scan_windows(&src, 0, [Ok((0, src.size))], None, &scope, reuse).unwrap();
                let rows = src.output.take();
                assert_eq!(rows.last().unwrap()["position"], src.size);
                let found: Vec<_> = rows.iter().filter_map(|v| v.get("ranges")).collect();
                if alignment == 0 || offset.is_multiple_of(alignment) {
                    assert_eq!(found, [&json!([[offset, payload.len()]])]);
                } else {
                    assert!(found.is_empty());
                }
            }
        }
    }
}

#[test]
fn missing_metadata_never_creates_a_recovery_candidate() {
    let empty = [0u8; 8192];
    let targets = HashMap::new();
    for size in [
        0, 1, 511, 512, 513, 1023, 1024, 2047, 2048, 4095, 4096, 8192,
    ] {
        let src = Source::fixture(&empty[..size]);
        let boot = &empty[..512];
        assert!(src.quick("quick", &targets).is_err());
        assert!(fat::recover(&src, boot, "quick", &targets).is_err());
        assert!(ntfs::recover(&src, boot, "quick", &targets).is_err());
        assert!(ext4::recover(&src, "quick", &targets).is_err());
        assert!(xfs::recover(&src, "quick", &targets).is_err());
        assert!(f2fs::recover(&src, "quick", &targets).is_err());
        assert!(btrfs::recover(&src, &empty[..size.min(4096)], "quick", &targets).is_err());
        assert!(apple::hfs(&src, "quick", &targets).is_err());
        assert!(apple::apfs(&src, "quick", &targets).is_err());
        assert!(office::inspect(&empty[..size], false).is_none());
        assert!(src.output.take().is_empty());
    }
}

#[test]
fn physical_ranges_and_decoded_lengths_agree_at_edges() {
    for size in [1u64, 512, 4096, 65536, u64::MAX] {
        for start in [0, size / 2, size - 1, size] {
            for length in [0, 1, size - start, size, u64::MAX] {
                let ranges = [(start, length)];
                let valid = length > 0 && length <= size - start;
                assert_eq!(imaging::validate(&ranges, size).is_ok(), valid);
                if valid {
                    let raw = [codec::Part(0, length, 0, length, 0, None)];
                    assert_eq!(codec::size(&ranges, &raw).unwrap(), length);
                }
            }
        }
    }
}

#[test]
fn declaration_and_root_are_one_candidate_even_in_review() {
    for doc in [
        "<?xml version=\"1.0\"?> <kml><Document/></kml>",
        "<!DOCTYPE html>\n<html><body>text</body></html>",
    ] {
        let src = Source::fixture(doc.as_bytes());
        carve::scan_windows(
            &src,
            0,
            [Ok((0, doc.len()))],
            Some(doc.len()),
            &formats::Scope::default(),
            false,
        )
        .unwrap();
        let rows = src.output.borrow();
        let mut ranges = rows.iter().filter_map(|r| r.get("ranges"));
        assert_eq!(ranges.next(), Some(&json!([[0, doc.len()]])));
        assert!(ranges.next().is_none());
    }
}
