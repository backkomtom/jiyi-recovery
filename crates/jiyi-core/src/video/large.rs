//! Seek directly to a large classic MP4's index. Only metadata and small
//! windows of the payload ever reside in memory. The export uses the original
//! physical ranges, including the audio and the original cover image.
use super::*;
use reassembly::Reader;

const MAX_MOVIE: usize = 8 * 1024 * MIB;
const MAX_INDEX: usize = 16 * MIB;

pub(crate) enum Outcome {
    Standard,
    Contiguous,
    /// Only a search of the whole source can answer this.
    Search,
    MissingIndex,
    MissingUnit,
    Uncertain,
    Limited(VideoIssue),
    Found(Join),
    /// Digests are present if there are several results to tell apart.
    Alternatives(Vec<(Join, Option<String>)>),
}

// A box may declare a multi-gigabyte payload. Inspect just the header.
fn box_header(bytes: &[u8]) -> Option<([u8; 4], usize, usize)> {
    let name = bytes.get(4..8)?.try_into().ok()?;
    let (header, len) = match be(bytes, 0) {
        1 if bytes.len() >= 16 => (16, (be(bytes, 8) << 32) | be(bytes, 12)),
        n => (8, n),
    };
    (len >= header).then_some((name, header, len))
}

// An intact tail is at the declared end of mdat plus a whole number of
// missing blocks. Two compatible indexes leave the ownership ambiguous.
fn tail_index(
    reader: &mut Reader,
    start: usize,
    plan: &mut Plan,
) -> std::result::Result<Track, Outcome> {
    let end = plan.size;
    let mut found = None;
    let mut attempts = 0;
    for gap in (0..=MAX_GAP.min(reader.size() - end)).step_by(BLOCK) {
        if reader.size() - end - gap < 16 {
            break;
        }
        let head = reader.read(end + gap, 16).ok_or(Outcome::MissingIndex)?;
        if &head[4..8] == b"mdat" && gap == 0 {
            return Err(Outcome::Standard);
        }
        if &head[4..8] != b"moov" {
            continue;
        }
        let Some((_, _, len)) = box_header(head) else {
            continue;
        };
        if len > reader.size() - end - gap {
            continue;
        }
        attempts += 1;
        if attempts > 16 || len > MAX_INDEX {
            return Err(Outcome::Limited(VideoIssue::IndexLimit));
        }
        let index = reader
            .read(end + gap, len)
            .and_then(atom)
            .ok_or(Outcome::MissingIndex)?;
        if let Some(track) = Track::parse(index.data, start, end) {
            if gap == 0 {
                return Err(Outcome::Contiguous);
            }
            if found.is_some() {
                return Err(Outcome::Uncertain);
            }
            plan.size = end + len;
            plan.fixed.push((end, plan.size, gap));
            found = Some(track);
        }
    }
    found.ok_or(Outcome::MissingIndex)
}

fn inspect(reader: &mut Reader, first: &[u8], work: &mut usize) -> Option<Outcome> {
    let brand = atom(first)?;
    let ext = extension(brand.data.get(..4)?)?;
    let mut pos = brand.length;
    let mut front = None;
    for _ in 0..64 {
        let head = match first.get(pos..pos + 16) {
            Some(h) => h,
            None => reader.read(pos, 16)?,
        };
        let (name, header, length) = box_header(head)?;
        let end = pos.checked_add(length)?;
        match &name {
            b"free" | b"skip" | b"wide" => (),
            b"moov" if front.is_none() => front = Some((pos, length)),
            b"mdat" if end > WINDOW - MAX_GAP - MAX_INDEX => {
                return movie(reader, ext, pos + header, end, front, work);
            }
            _ => return Some(Outcome::Standard),
        }
        if end > reader.size() || end > WINDOW {
            return Some(Outcome::Standard);
        }
        pos = end;
    }
    Some(Outcome::Standard)
}

fn movie(
    reader: &mut Reader,
    ext: &'static str,
    start: usize,
    end: usize,
    front: Option<(usize, usize)>,
    work: &mut usize,
) -> Option<Outcome> {
    if end > MAX_MOVIE {
        return Some(Outcome::Search);
    }
    if end > reader.size() {
        return Some(Outcome::Search);
    }
    let mut plan = Plan {
        size: end,
        fixed: vec![(0, start, 0)],
    };
    let track = if let Some((offset, len)) = front {
        if len > MAX_INDEX {
            return Some(Outcome::Limited(VideoIssue::IndexLimit));
        }
        let index = atom(reader.read(offset, len)?)?;
        let Some(track) = Track::parse(index.data, start, end) else {
            return Some(Outcome::Standard);
        };
        if valid(&track, reader, &[(0, end)], work)? {
            return Some(Outcome::Contiguous);
        }
        track
    } else {
        match tail_index(reader, start, &mut plan) {
            Ok(track) => track,
            Err(Outcome::MissingIndex) => return Some(Outcome::Search),
            Err(outcome) => return Some(outcome),
        }
    };
    // Charge the block table as well: a forged sparse file can have very few
    // sample headers but still request millions of block displacements.
    let table_bytes = plan.size.div_ceil(BLOCK) * std::mem::size_of::<Option<usize>>();
    *reader.remaining = reader.remaining.saturating_sub(table_bytes);
    if *reader.remaining == 0 {
        return Some(Outcome::Limited(VideoIssue::ReadLimit));
    }
    let mut shifts = track.shifts(reader, &plan, work)?;
    refine(&track, reader, &mut shifts, work)?;
    let ranges = plan.ranges(&shifts)?;
    if !valid(&track, reader, &ranges, work)? {
        return Some(Outcome::Uncertain);
    }
    Some(Outcome::Found(Join {
        ranges,
        kind: ext.into(),
        proof: "大视频分段核对了索引、样本长度和 NAL 边界，请播放检查画面、声音和时长",
        grade: "C",
        uncertain: Vec::new(),
    }))
}

// Only resolve an unanchored interval wholly inside a single coded slice.
// H.264/HEVC escape 00 00 00/01/02 in the bitstream. If exactly the gap's
// worth of physical blocks violate this rule, every such block must be
// excluded. Otherwise there is no unique choice, even for a one-block gap.
fn refine(
    track: &Track,
    data: &mut impl VideoData,
    shifts: &mut [Option<usize>],
    work: &mut usize,
) -> Option<()> {
    let mut previous = 0;
    let mut shift = 0;
    for block in 1..shifts.len() {
        let Some(next) = shifts[block] else { continue };
        if next > shift && block > previous + 1 {
            let left = (previous + 1) * BLOCK;
            let right = block * BLOCK;
            let i = track.samples.partition_point(|&(pos, _)| pos < left);
            let &(start, len) = track.samples.get(i.checked_sub(1)?)?;
            if start / BLOCK != previous || start + len < right {
                return None;
            }
            let mut pos = start;
            while pos < left {
                *work = work.saturating_sub(32);
                if *work == 0 || left - pos < track.prefix + 2 {
                    return None;
                }
                let (n, picture, _) =
                    track.header(data.read(pos + shift, track.prefix + 2)?, start + len - pos)?;
                pos += n;
                if pos >= left && (!picture || pos < right) {
                    return None;
                }
            }
            let mut offset = shift;
            let mut logical = previous + 1;
            for physical in (left + shift..right + next).step_by(BLOCK) {
                *work = work.saturating_sub(BLOCK);
                if *work == 0 {
                    return None;
                }
                let bytes = data.read(physical, BLOCK)?;
                if memchr::memmem::find_iter(bytes, &[0, 0])
                    .any(|p| bytes.get(p + 2).is_some_and(|&b| b < 3))
                {
                    offset += BLOCK;
                    if offset > next {
                        return None;
                    }
                } else {
                    if logical >= block {
                        return None;
                    }
                    shifts[logical] = Some(offset);
                    logical += 1;
                }
            }
            if logical != block || offset != next {
                return None;
            }
        }
        previous = block;
        shift = next;
    }
    Some(())
}

// Visit the NAL headers in logical file order. A length field itself can
// straddle a discontinuity, so even these few bytes must follow the ranges.
fn valid(
    track: &Track,
    data: &mut impl VideoData,
    ranges: &[(usize, usize)],
    work: &mut usize,
) -> Option<bool> {
    let mut key = false;
    let ok = check_samples(track, data, ranges, work, 0, &track.samples, &mut key)?;
    Some(ok && key)
}

// For competing runs only inspect complete samples contained in the run.
// The final whole-file check also covers split samples and requires an IDR.
fn check_samples(
    track: &Track,
    data: &mut impl VideoData,
    ranges: &[(usize, usize)],
    work: &mut usize,
    mut base: usize,
    samples: &[(usize, usize)],
    key: &mut bool,
) -> Option<bool> {
    let mut runs = ranges.iter();
    let mut run = runs.next()?;
    let mut head = [0; 6];
    for &(start, len) in samples {
        let mut pos = start;
        let end = start + len;
        let mut picture = false;
        while pos < end {
            *work = work.saturating_sub(32);
            if *work == 0 {
                return None;
            }
            let mut copied = 0;
            while copied < track.prefix + 2 {
                let at = pos + copied;
                while at >= base + run.1 {
                    base += run.1;
                    run = runs.next()?;
                }
                let count = (track.prefix + 2 - copied).min(base + run.1 - at);
                head[copied..copied + count].copy_from_slice(data.read(run.0 + at - base, count)?);
                copied += count;
            }
            let Some((n, frame, idr)) = track.header(&head, end - pos) else {
                return Some(false);
            };
            pos += n;
            picture |= frame;
            *key |= idr;
        }
        if !picture {
            return Some(false);
        }
    }
    Some(!samples.is_empty())
}

pub(crate) fn recover(
    src: &Source,
    base: usize,
    first: &[u8],
    remaining: &mut usize,
) -> io::Result<Outcome> {
    if first.get(4..8) != Some(b"ftyp") || src.size <= WINDOW {
        return Ok(Outcome::Standard);
    }
    let mut reader = Reader::new(src, base, remaining);
    let mut work = 256 * MIB;
    let outcome = inspect(&mut reader, first, &mut work);
    if let Some(error) = reader.error {
        return Err(error);
    }
    if work == 0 || *remaining == 0 {
        return Ok(Outcome::Limited(if work == 0 {
            VideoIssue::ProbeLimit
        } else {
            VideoIssue::ReadLimit
        }));
    }
    Ok(outcome.unwrap_or(Outcome::Uncertain))
}
