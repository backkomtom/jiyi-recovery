//! Classic indexed AVI. The idx1 rows independently predict each media
//! chunk's stream id, position and size, regardless of the video codec.
use super::*;

pub(super) fn media_start(data: &[u8], size: usize) -> Option<usize> {
    if !data.starts_with(b"RIFF") || data.get(8..12)? != b"AVI " {
        return None;
    }
    let mut pos = 12;
    let mut header = false;
    for _ in 0..256 {
        let chunk = data.get(pos..pos + 12)?;
        let len = le(chunk, 4);
        if pos + 8 + len > size {
            return None;
        }
        if &chunk[..4] == b"LIST" && len >= 4 {
            match &chunk[8..] {
                b"hdrl" if !header && len >= 68 && data.get(pos + 12..pos + 16)? == b"avih" => {
                    header = true
                }
                b"movi" if header => return Some(pos + 8),
                b"INFO" => (),
                _ => return None,
            }
        } else if &chunk[..4] != b"JUNK" {
            return None;
        }
        pos += 8 + len + (len & 1);
    }
    None
}

pub(super) fn rows(index: &[u8], base: usize, end: usize) -> Option<Vec<(usize, usize)>> {
    if !index.len().is_multiple_of(16) || index.len() / 16 > MAX_SAMPLES {
        return None;
    }
    let origin = match le(index, 8) {
        4 => base,
        first if first == base + 4 => 0,
        _ => return None,
    };
    let mut cursor = base + 4;
    let mut frames = 0;
    let mut entries = Vec::with_capacity(index.len() / 16);
    for (i, row) in index.chunks_exact(16).enumerate() {
        if !row[..2].iter().all(u8::is_ascii_digit) || origin + le(row, 8) != cursor {
            return None;
        }
        let len = le(row, 12);
        match &row[2..4] {
            b"dc" | b"db" if len > 0 => frames += 1,
            b"wb" | b"dc" | b"db" => (),
            _ => return None,
        }
        entries.push((cursor, i * 16));
        cursor += 8 + len + (len & 1);
        if cursor > end {
            return None;
        }
    }
    (cursor == end && frames >= 3).then_some(entries)
}

fn matches(header: &[u8], row: &[u8]) -> bool {
    header[..4] == row[..4] && le(header, 4) == le(row, 12)
}

pub(super) fn recover(mut data: &[u8], budget: &mut usize) -> Option<Join> {
    let size = 8 + le(data, 4);
    let base = media_start(data, size)?;
    let end = base + le(data, base - 4);
    let n = size.checked_sub(end + 8)?;
    if !(48..=16 * MAX_SAMPLES).contains(&n) || !n.is_multiple_of(16) {
        return None;
    }
    let mut found = None;
    for gap in (0..=MAX_GAP.min(data.len().checked_sub(size)?)).step_by(BLOCK) {
        let tail = &data[end + gap..size + gap];
        if !tail.starts_with(b"idx1") || le(tail, 4) != n {
            continue;
        }
        *budget = budget.saturating_sub(n);
        if *budget == 0 {
            return None;
        }
        let Some(entries) = rows(&tail[8..], base, end) else {
            continue;
        };
        if gap == 0 || found.is_some() {
            return None;
        }
        found = Some((gap, entries, &tail[8..]));
    }
    let (gap, entries, index) = found?;
    let plan = Plan {
        size,
        fixed: vec![(0, base + 4, 0), (end, size, gap)],
    };
    let shifts = plan.match_headers(&mut data, &entries, 8, budget, |block, headers, left| {
        *left = left.saturating_sub(headers.len() * 16);
        *left > 0
            && headers.iter().all(|&(pos, i)| {
                let off = pos % BLOCK;
                off + 8 > block.len() || matches(&block[off..], &index[i..])
            })
    })?;
    let ranges = plan.ranges(&shifts)?;
    let joined = assemble(data, size, &ranges, budget)?;
    if entries
        .iter()
        .any(|&(pos, i)| !matches(&joined[pos..], &index[i..]))
    {
        return None;
    }
    Some(Join {
        ranges,
        kind: "avi".into(),
        proof: "AVI 索引与各媒体块的标识、位置和长度吻合，需播放核对画面和声音",
        grade: "C",
        uncertain: Vec::new(),
    })
}
