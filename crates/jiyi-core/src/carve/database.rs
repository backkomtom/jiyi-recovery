use super::*;

pub(crate) fn database(h: &[u8]) -> Option<usize> {
    if h.len() < 112 || !h.starts_with(b"SQLite format 3\0") {
        return None;
    }
    let page = be(h, 16) >> 16;
    let page = if page == 1 { 65536 } else { page };
    if page < 512
        || !page.is_power_of_two()
        || !matches!(h[18], 1 | 2)
        || !matches!(h[19], 1 | 2)
        || h[21..24] != [64, 32, 32]
        || be(h, 28) == 0
        || !matches!(h[100], 5 | 13)
        || h[107] > 60
    {
        return None;
    }
    let usable = page - h[20] as usize;
    let cells = be(h, 103) >> 16;
    let start = be(h, 105) >> 16;
    let start = if start == 0 { 65536 } else { start };
    let interior = h[100] == 5;
    let pointers = if interior { 112 } else { 108 };
    let empty = !interior && cells == 0;
    if usable < 480
        || start > usable
        || start < pointers + cells * 2
        || interior && !(2..=be(h, 28)).contains(&be(h, 108))
        || (!empty || be(h, 44) != 0) && !(1..=4).contains(&be(h, 44))
        || (!empty || be(h, 56) != 0) && !(1..=3).contains(&be(h, 56))
    {
        return None;
    }
    Some(page * be(h, 28))
}

// SQLite WAL checksums accumulate pairs of words. The low magic bit
// determines input word order; both stored sums are always big endian.
fn update(mut sums: [u32; 2], data: &[u8], big: bool) -> [u32; 2] {
    let read = if big { be } else { le };
    for pair in data.chunks_exact(8) {
        sums[0] = sums[0]
            .wrapping_add(read(pair, 0) as u32)
            .wrapping_add(sums[1]);
        sums[1] = sums[1]
            .wrapping_add(read(pair, 4) as u32)
            .wrapping_add(sums[0]);
    }
    sums
}

pub(crate) fn wal(data: &[u8], final_window: bool) -> Option<usize> {
    let h = data.get(..32)?;
    let big = match be(h, 0) {
        0x377f0682 => false,
        0x377f0683 => true,
        _ => return None,
    };
    let page = be(h, 8);
    if be(h, 4) != 3007000 || !(512..=65536).contains(&page) || !page.is_power_of_two() {
        return None;
    }
    let mut sums = update([0, 0], &h[..24], big);
    if sums != [be(h, 24) as u32, be(h, 28) as u32] {
        return None;
    }
    let mut commit = None;
    for (i, frame) in data[32..].chunks_exact(page + 24).enumerate() {
        if frame[8..16] != h[16..24] || be(frame, 0) == 0 {
            return commit;
        }
        sums = update(update(sums, &frame[..8], big), &frame[24..], big);
        if sums != [be(frame, 16) as u32, be(frame, 20) as u32] {
            return commit;
        }
        if be(frame, 4) != 0 {
            commit = Some(32 + (i + 1) * (page + 24));
        }
    }
    if final_window {
        commit
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_wal_orders_stop_at_last_verified_commit() {
        for big in [false, true] {
            let mut data = vec![0; 32];
            data[..4].copy_from_slice(&(0x377f0682u32 + u32::from(big)).to_be_bytes());
            data[4..8].copy_from_slice(&3007000u32.to_be_bytes());
            data[8..12].copy_from_slice(&512u32.to_be_bytes());
            let mut sums = update([0, 0], &data[..24], big);
            data[24..].copy_from_slice(&sums.map(u32::to_be_bytes).concat());
            for (i, size) in [0u32, 2, 0, 4].into_iter().enumerate() {
                let mut frame = vec![0; 536];
                frame[3] = i as u8 + 1;
                frame[4..8].copy_from_slice(&size.to_be_bytes());
                sums = update(update(sums, &frame[..8], big), &frame[24..], big);
                frame[16..24].copy_from_slice(&sums.map(u32::to_be_bytes).concat());
                data.extend(frame);
            }
            assert_eq!(wal(&data, true), Some(data.len()));
            assert_eq!(wal(&data[..568], true), None);
            assert_eq!(wal(&data[..data.len() - 1], true), Some(1104));
            *data.last_mut().unwrap() = 1;
            assert_eq!(wal(&data, true), Some(1104));
            data[40] ^= 1;
            assert_eq!(wal(&data, true), None);
        }
    }

    #[test]
    fn sqlite_requires_a_plausible_schema_tree() {
        let mut db = vec![0; 512];
        db[..16].copy_from_slice(b"SQLite format 3\0");
        db[16..24].copy_from_slice(&[2, 0, 1, 1, 0, 64, 32, 32]);
        db[31] = 1;
        db[100] = 13;
        db[105] = 2;
        assert_eq!(database(&db), Some(512));
        for offset in [47, 100, 103, 105, 107] {
            let mut bad = db.clone();
            bad[offset] = 0xff;
            assert_eq!(database(&bad), None);
        }
    }
}

// dBASE III has a version byte rather than a signature. Filter date and
// geometry before adding a header to the regular probe queue.
pub(super) fn dbase_header(h: &[u8]) -> bool {
    if h.len() < 32 || !(1..=12).contains(&h[2]) || !(1..=31).contains(&h[3]) || le(h, 4) == 0 {
        return false;
    }
    let n = u16le(h, 8);
    (65..=8193).contains(&n) && n % 32 == 1 && u16le(h, 10) > 1 && h[12..14] == [0, 0]
}

pub(super) fn dbase(src: &Probe, p: usize, max: usize, h: &[u8]) -> Option<Hit> {
    let header = u16le(h, 8);
    let size = u16le(h, 10);
    let end = header + size * le(h, 4);
    if end >= max {
        return None;
    }
    let fields = src.read(p, header + 1).ok()?;
    if fields[header - 1] != 13 || !matches!(fields[header], b' ' | b'*') {
        return None;
    }
    let mut stride = 1;
    for field in fields[32..header - 1].chunks_exact(32) {
        if field[0] == 0
            || !matches!(field[11], b'C' | b'N' | b'F' | b'D' | b'L' | b'M')
            || field[16] == 0
        {
            return None;
        }
        stride += field[16] as usize;
    }
    if stride != size || src.read(p + end, 1).ok()?[0] != 0x1a {
        return None;
    }
    hit("dbf", end + 1, "dBASE III 字段宽度、记录总长与结束标记吻合")
}
