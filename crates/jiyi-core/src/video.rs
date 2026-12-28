//! Use ISO BMFF sample tables and fragment indexes as
//! independent evidence for sector displacement, then recheck every NAL.
use super::*;
use fragments::{Join, VideoIssue, BLOCK};

pub const WINDOW: usize = 128 * MIB;
mod avi;
pub(crate) mod large;
pub(crate) mod rebuild;
pub(crate) mod scattered;
use large::Outcome;
mod matroska;
pub(crate) use matroska::valid as matroska_valid;
mod fragmented;
pub(crate) mod transport;

// The same anchor search works on a small in-memory window and on a
// bounded read cache backed by the recovery source.
pub(crate) trait VideoData {
    fn size(&self) -> usize;
    fn read(&mut self, start: usize, len: usize) -> Option<&[u8]>;
}

impl VideoData for &[u8] {
    fn size(&self) -> usize {
        self.len()
    }
    fn read(&mut self, start: usize, len: usize) -> Option<&[u8]> {
        self.get(start..start.checked_add(len)?)
    }
}
const MAX_GAP: usize = 32 * MIB;
const MAX_RUNS: usize = 64;
const MAX_SAMPLES: usize = 1_000_000;

struct Atom<'a> {
    name: &'a [u8],
    data: &'a [u8],
    length: usize,
}

fn atom(bytes: &[u8]) -> Option<Atom<'_>> {
    let name = bytes.get(4..8)?;
    let (header, length) = match be(bytes, 0) {
        1 => (16, (be(bytes, 8) << 32) | be(bytes, 12)),
        n => (8, n),
    };
    Some(Atom {
        name,
        data: bytes.get(header..length)?,
        length,
    })
}

fn child<'a>(mut bytes: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    for _ in 0..4096 {
        let next = atom(bytes)?;
        if next.name == name {
            return Some(next.data);
        }
        bytes = &bytes[next.length..];
    }
    None
}

fn table<'a>(bytes: &'a [u8], name: &[u8], width: usize) -> Option<&'a [u8]> {
    let data = child(bytes, name)?;
    let count = be(data, 4);
    if count == 0 || count > MAX_SAMPLES || 8 + count * width != data.len() {
        return None;
    }
    Some(&data[8..])
}

#[derive(PartialEq, Eq)]
pub(crate) struct Track {
    pub(crate) samples: Vec<(usize, usize)>,
    hevc: bool,
    pub(crate) prefix: usize,
}

impl Track {
    fn description(mut moov: &[u8]) -> Option<(Self, &[u8], &[u8])> {
        let mut video = None;
        for _ in 0..4096 {
            if moov.is_empty() {
                break;
            }
            let next = atom(moov)?;
            moov = &moov[next.length..];
            if next.name != b"trak" {
                continue;
            }
            let media = child(next.data, b"mdia")?;
            if child(media, b"hdlr")?.get(8..12)? == b"vide" {
                if video.is_some() {
                    return None;
                }
                video = Some((next.data, child(child(media, b"minf")?, b"stbl")?));
            }
        }
        if !moov.is_empty() {
            return None;
        }
        let (trak, stbl) = video?;
        let descriptions = child(stbl, b"stsd")?;
        if be(descriptions, 4) != 1 {
            return None;
        }
        let codec = atom(descriptions.get(8..)?)?;
        let extra = codec.data.get(78..)?;
        let (hevc, config) = match codec.name {
            b"avc1" | b"avc3" => (false, *child(extra, b"avcC")?.get(4)?),
            b"hvc1" | b"hev1" => (true, *child(extra, b"hvcC")?.get(21)?),
            _ => return None,
        };
        let prefix = usize::from(config & 3) + 1;
        if prefix == 3 {
            return None;
        }
        Some((
            Self {
                samples: Vec::new(),
                hevc,
                prefix,
            },
            trak,
            stbl,
        ))
    }

    fn parse(moov: &[u8], start: usize, end: usize) -> Option<Self> {
        let (mut track, _, stbl) = Self::description(moov)?;
        let sizes = child(stbl, b"stsz")?;
        let count = be(sizes, 8);
        let fixed = be(sizes, 4);
        let entries = if fixed == 0 { count } else { 0 };
        if !(3..=MAX_SAMPLES).contains(&count) || sizes.len() != 12 + entries * 4 {
            return None;
        }
        let times = table(stbl, b"stts", 8)?;
        if times
            .chunks_exact(8)
            .map(|entry| be(entry, 0))
            .sum::<usize>()
            != count
        {
            return None;
        }
        let mapping = table(stbl, b"stsc", 12)?;
        if be(mapping, 0) != 1 {
            return None;
        }
        let (offsets, width) = if let Some(entries) = table(stbl, b"stco", 4) {
            (entries, 4)
        } else {
            (table(stbl, b"co64", 8)?, 8)
        };
        let mut samples = Vec::with_capacity(count);
        let mut map = 0;
        for (i, chunk) in offsets.chunks_exact(width).enumerate() {
            if map + 12 < mapping.len() && be(mapping, map + 12) == i + 1 {
                map += 12;
            }
            let n = be(mapping, map + 4);
            if n == 0 || samples.len() + n > count || be(mapping, map + 8) != 1 {
                return None;
            }
            let mut off = if width == 4 {
                be(chunk, 0)
            } else {
                (be(chunk, 0) << 32) | be(chunk, 4)
            };
            if off < start || off >= end {
                return None;
            }
            for _ in 0..n {
                let len = if fixed == 0 {
                    be(sizes, 12 + 4 * samples.len())
                } else {
                    fixed
                };
                if len < track.prefix + 2 || len > end - off {
                    return None;
                }
                samples.push((off, len));
                off += len;
            }
        }
        // Chunk offsets are listed in decode order. Search in file order
        // without changing the actual index or allowing overlapping samples.
        if map + 12 != mapping.len() || samples.len() != count {
            return None;
        }
        samples.sort_unstable_by_key(|s| s.0);
        if samples
            .windows(2)
            .any(|pair| pair[0].0 + pair[0].1 > pair[1].0)
        {
            return None;
        }
        track.samples = samples;
        Some(track)
    }

    pub(crate) fn header(&self, bytes: &[u8], remaining: usize) -> Option<(usize, bool, bool)> {
        let (length, payload) = bytes.split_at_checked(self.prefix)?;
        let n = length
            .iter()
            .fold(0usize, |value, &b| (value << 8) | usize::from(b));
        if n < 2 || n + self.prefix > remaining || payload.first()? & 128 != 0 {
            return None;
        }
        let (picture, key) = if self.hevc {
            let kind = (payload[0] >> 1) & 63;
            if kind > 40 || payload.get(1)? & 7 == 0 {
                return None;
            }
            (kind <= 31, (16..=21).contains(&kind))
        } else {
            let kind = payload[0] & 31;
            if !(1..=12).contains(&kind) {
                return None;
            }
            (kind <= 5, kind == 5)
        };
        Some((n + self.prefix, picture, key))
    }

    fn valid(&self, data: &[u8]) -> bool {
        let mut key_frame = false;
        for &(pos, len) in &self.samples {
            let Some(mut bytes) = data.get(pos..pos + len) else {
                return false;
            };
            let mut frame = false;
            while !bytes.is_empty() {
                let Some((n, picture, key)) = self.header(bytes, bytes.len()) else {
                    return false;
                };
                frame |= picture;
                key_frame |= key;
                bytes = &bytes[n..];
            }
            if !frame {
                return false;
            }
        }
        key_frame
    }

    // Each test is local to one physical block. A continuation may be in a
    // different run, so only inspect headers that fit entirely in this block.
    fn matches_block(
        &self,
        data: &[u8],
        samples: &[(usize, usize)],
        prior_picture: bool,
        budget: &mut usize,
    ) -> bool {
        for &(pos, len) in samples {
            let mut offset = pos % BLOCK;
            let end = offset + len;
            let mut picture = prior_picture;
            while offset < end && offset + self.prefix + 2 <= data.len() {
                *budget = budget.saturating_sub(32);
                if *budget == 0 {
                    return false;
                }
                let Some((n, frame, _)) = self.header(&data[offset..], end - offset) else {
                    return false;
                };
                picture |= frame;
                offset += n;
            }
            if end <= data.len() && (offset != end || !picture) {
                return false;
            }
        }
        true
    }

    // Large samples can span several blocks. A length read at a confirmed
    // position gives the exact logical address of the next NAL, even when no
    // new sample starts there. Never infer a boundary inside a NAL payload.
    fn continuations(
        &self,
        bytes: &mut impl VideoData,
        shifts: &mut [Option<usize>],
        max_gap: usize,
        budget: &mut usize,
    ) -> Option<()> {
        let mut upper = vec![max_gap; shifts.len()];
        let mut next = max_gap;
        for (bound, shift) in upper.iter_mut().zip(shifts.iter()).rev() {
            next = shift.unwrap_or(next);
            *bound = next;
        }
        let header = self.prefix + 2;
        for &(start, len) in &self.samples {
            let end = start + len;
            let first = start / BLOCK;
            let last = (end - 1) / BLOCK;
            if first == last || !shifts[first..=last].contains(&None) {
                continue;
            }
            let Some(mut gap) = shifts[first] else {
                continue;
            };
            let mut pos = start;
            let mut picture = false;
            while pos < end && pos % BLOCK + header <= BLOCK {
                let block = pos / BLOCK;
                if let Some(known) = shifts[block] {
                    gap = known;
                } else {
                    let from = block * BLOCK;
                    let to = (from + BLOCK).min(end);
                    let mut found = None;
                    for skip in (gap..=upper[block]).step_by(BLOCK) {
                        if self.matches_block(
                            bytes.read(from + skip, to - from)?,
                            &[(pos, end - pos)],
                            picture,
                            budget,
                        ) && found.replace(skip).is_some()
                        {
                            return None;
                        }
                        if *budget == 0 {
                            return None;
                        }
                    }
                    gap = found?;
                    shifts[block] = Some(gap);
                }
                *budget = budget.saturating_sub(32);
                if *budget == 0 {
                    return None;
                }
                let (length, frame, _) = self.header(bytes.read(pos + gap, header)?, end - pos)?;
                picture |= frame;
                pos += length;
            }
        }
        Some(())
    }

    fn locate(
        &self,
        mut bytes: &[u8],
        plan: &Plan,
        budget: &mut usize,
    ) -> Option<Vec<(usize, usize)>> {
        let shifts = self.shifts(&mut bytes, plan, budget)?;
        plan.ranges(&shifts)
    }

    fn shifts(
        &self,
        bytes: &mut impl VideoData,
        plan: &Plan,
        budget: &mut usize,
    ) -> Option<Vec<Option<usize>>> {
        let mut shifts = plan.match_headers(
            bytes,
            &self.samples,
            self.prefix + 2,
            budget,
            |block, samples, budget| self.matches_block(block, samples, false, budget),
        )?;
        if shifts.contains(&None) {
            let max_gap = plan.max_gap(bytes.size())?;
            self.continuations(bytes, &mut shifts, max_gap, budget)?;
        }
        Some(shifts)
    }
}

// Known, contiguous metadata spans: logical start, exclusive end, displacement.
struct Plan {
    size: usize,
    fixed: Vec<(usize, usize, usize)>,
}

impl Plan {
    fn tail_gap(&self) -> Option<usize> {
        self.fixed
            .last()
            .filter(|&&(_, end, _)| end == self.size)
            .map(|&(_, _, gap)| gap)
    }

    fn max_gap(&self, available: usize) -> Option<usize> {
        Some(
            self.tail_gap()
                .unwrap_or(MAX_GAP)
                .min(available.checked_sub(self.size)?),
        )
    }

    fn match_headers(
        &self,
        bytes: &mut impl VideoData,
        entries: &[(usize, usize)],
        header: usize,
        budget: &mut usize,
        matches: impl Fn(&[u8], &[(usize, usize)], &mut usize) -> bool,
    ) -> Option<Vec<Option<usize>>> {
        let size = self.size;
        let max_gap = self.max_gap(bytes.size())?;
        let mut shifts = vec![None; size.div_ceil(BLOCK)];
        for &(start, end, gap) in &self.fixed {
            if gap > max_gap || start >= end || end > size {
                return None;
            }
            let slots = &mut shifts[start / BLOCK..end.div_ceil(BLOCK)];
            if slots.iter().flatten().any(|&old| old != gap) {
                return None;
            }
            slots.fill(Some(gap));
        }
        let mut anchors = Vec::new();
        let mut remaining = entries;
        let mut previous = 0;
        let mut fixed = self.fixed.iter().peekable();
        while let Some(&(pos, _)) = remaining.first() {
            let block = pos / BLOCK;
            let start = block * BLOCK;
            let n = remaining.partition_point(|&(p, _)| p / BLOCK == block);
            let (samples, rest) = remaining.split_at(n);
            remaining = rest;
            while fixed.peek().is_some_and(|&&(_, end, _)| end <= start) {
                let &(_, _, gap) = fixed.next()?;
                if gap < previous {
                    return None;
                }
                previous = gap;
            }
            if let Some(known) = shifts[block] {
                if known < previous {
                    return None;
                }
                previous = known;
                continue;
            }
            if pos % BLOCK + header > BLOCK {
                continue;
            }
            let end = (start + BLOCK).min(size);
            let ceiling = fixed.peek().map_or(max_gap, |&&(_, _, gap)| gap);
            let mut gap = previous;
            while gap <= ceiling && !matches(bytes.read(start + gap, end - start)?, samples, budget)
            {
                if *budget == 0 {
                    return None;
                }
                gap += BLOCK;
            }
            if gap > ceiling {
                return None;
            }
            previous = gap;
            shifts[block] = Some(gap);
            anchors.push((block, samples, ceiling));
        }
        // Forward greedy matching gives the earliest possible monotone path.
        // Work backwards to exclude later matches, including a convincing
        // duplicate at the old position. Never choose between two paths.
        let mut upper = max_gap / BLOCK * BLOCK;
        for (block, samples, ceiling) in anchors.into_iter().rev() {
            upper = upper.min(ceiling);
            let gap = shifts[block]?;
            let start = block * BLOCK;
            let end = (start + BLOCK).min(size);
            while upper > gap {
                if matches(bytes.read(start + upper, end - start)?, samples, budget) || *budget == 0
                {
                    return None;
                }
                upper -= BLOCK;
            }
        }
        Some(shifts)
    }

    fn ranges(&self, shifts: &[Option<usize>]) -> Option<Vec<(usize, usize)>> {
        // A run with no observable header is safe to bridge only if the
        // displacement is identical on both sides. Never guess a split point.
        let mut ranges = Vec::new();
        let mut shift = 0;
        let mut start = 0;
        let mut last_anchor = 0;
        for (i, gap) in shifts.iter().enumerate() {
            let Some(gap) = *gap else { continue };
            if gap != shift {
                if gap < shift || last_anchor + 1 != i || ranges.len() >= MAX_RUNS - 1 {
                    return None;
                }
                ranges.push((start + shift, i * BLOCK - start));
                start = i * BLOCK;
                shift = gap;
            }
            last_anchor = i;
        }
        if shift == 0 || last_anchor + 1 != shifts.len() {
            return None;
        }
        ranges.push((start + shift, self.size - start));
        Some(ranges)
    }
}

struct Movie {
    track: Track,
    extension: &'static str,
    plan: Plan,
}

fn extension(brand: &[u8]) -> Option<&'static str> {
    Some(match brand {
        b"qt  " => "mov",
        b"M4V " => "m4v",
        b"3gp4" | b"3gp5" | b"3gp6" | b"3gp7" => "3gp",
        b"3g2a" | b"3g2b" => "3g2",
        b"F4V " => "f4v",
        b"isom" | b"iso2" | b"iso3" | b"iso4" | b"iso5" | b"iso6" | b"iso7" | b"iso8" | b"mp41"
        | b"mp42" | b"dash" | b"msdh" | b"cmfc" | b"avc1" | b"hvc1" | b"hev1" => "mp4",
        _ => return None,
    })
}

pub fn supported_header(block: &[u8]) -> bool {
    if transport::header(block) || block.starts_with(b"\x1a\x45\xdf\xa3") {
        return true;
    }
    if block.starts_with(b"RIFF") {
        return block.get(8..12) == Some(b"AVI ");
    }
    let offset = if be(block, 0) == 1 { 16 } else { 8 };
    block.get(4..8) == Some(b"ftyp") && block.get(offset..offset + 4).and_then(extension).is_some()
}

fn layout(bytes: &[u8]) -> Option<Movie> {
    let first = atom(bytes)?;
    if first.name != b"ftyp" {
        return None;
    }
    let extension = extension(first.data.get(..4)?)?;
    let mut index = None;
    let mut pos = first.length;
    for _ in 0..64 {
        let next = atom(bytes.get(pos..)?)?;
        pos += next.length;
        match next.name {
            b"free" | b"wide" | b"skip" => (),
            b"moov" if index.is_none() => index = Some(next.data),
            b"moof" => return fragmented::parse(bytes, index?, extension, pos - next.length),
            b"mdat" => {
                let start = pos - next.data.len();
                let mut fixed = vec![(0, start, 0)];
                let mut gap = 0;
                let mut payloads = vec![(start, pos)];
                let mut attempts = 16usize;
                let mut front_track = match index {
                    Some(moov) => Some(Track::parse(moov, start, bytes.len())?),
                    None => None,
                };
                // Each additional mdat must have an intact header and each
                // indexed sample must fit wholly in one of the payloads.
                for _ in 0..256 {
                    if let Some(track) = &front_track {
                        let &(last, n) = track.samples.last()?;
                        if last + n <= pos {
                            return classic(
                                front_track.take()?,
                                extension,
                                Plan { size: pos, fixed },
                                &payloads,
                            );
                        }
                    }
                    loop {
                        if gap > MAX_GAP {
                            return None;
                        }
                        let tail = bytes.get(pos + gap..)?;
                        match tail.get(4..8)? {
                            b"moov" if index.is_none() => {
                                attempts = attempts.checked_sub(1)?;
                                if let Some(moov) = atom(tail) {
                                    if let Some(track) = Track::parse(moov.data, start, pos) {
                                        let size = pos + moov.length;
                                        fixed.push((pos, size, gap));
                                        return classic(
                                            track,
                                            extension,
                                            Plan { size, fixed },
                                            &payloads,
                                        );
                                    }
                                }
                            }
                            b"mdat" => {
                                if let Some(mdat) = atom(tail) {
                                    let payload = pos + mdat.length - mdat.data.len();
                                    fixed.push((pos, payload, gap));
                                    pos += mdat.length;
                                    payloads.push((payload, pos));
                                    break;
                                }
                            }
                            _ => (),
                        }
                        gap += BLOCK;
                    }
                }
                return None;
            }
            _ => return None,
        }
    }
    None
}

fn classic(
    track: Track,
    extension: &'static str,
    plan: Plan,
    payloads: &[(usize, usize)],
) -> Option<Movie> {
    let mut rest = track.samples.as_slice();
    for &(start, end) in payloads {
        let n = rest.partition_point(|&(pos, _)| pos < end);
        if n == 0 || rest[0].0 < start || rest[n - 1].0 + rest[n - 1].1 > end {
            return None;
        }
        rest = &rest[n..];
    }
    rest.is_empty().then_some(Movie {
        track,
        extension,
        plan,
    })
}

fn assemble(
    data: &[u8],
    size: usize,
    ranges: &[(usize, usize)],
    budget: &mut usize,
) -> Option<Vec<u8>> {
    *budget = budget.saturating_sub(size);
    if *budget == 0 {
        return None;
    }
    let mut joined = Vec::with_capacity(size);
    for &(pos, n) in ranges {
        joined.extend_from_slice(data.get(pos..pos + n)?);
    }
    Some(joined)
}

pub fn check(bytes: &[u8]) -> Option<bool> {
    let movie = layout(bytes)?;
    Some(movie.plan.fixed.iter().all(|&(_, _, gap)| gap == 0) && movie.track.valid(bytes))
}

pub fn recover(data: &[u8], budget: &mut usize) -> Option<Join> {
    if transport::header(data) {
        return transport::recover(data, budget);
    }
    if data.starts_with(b"\x1a\x45\xdf\xa3") {
        return matroska::recover(data, budget);
    }
    if data.starts_with(b"RIFF") {
        return avi::recover(data, budget);
    }
    let movie = layout(data)?;
    if movie.plan.tail_gap() == Some(0)
        || (movie.plan.tail_gap().is_none()
            && movie.plan.fixed.iter().all(|&(_, _, gap)| gap == 0)
            && movie.track.valid(data))
    {
        return None;
    }
    let ranges = movie.track.locate(data, &movie.plan, budget)?;
    let joined = assemble(data, movie.plan.size, &ranges, budget)?;
    if check(&joined) != Some(true) {
        return None;
    }
    Some(Join {
        ranges,
        kind: movie.extension.to_owned(),
        proof: "视频索引、样本长度、NAL 边界与关键帧标记通过，需播放核对画面和声音",
        grade: "C",
        uncertain: Vec::new(),
    })
}

#[cfg(test)]
pub(crate) mod tests;
