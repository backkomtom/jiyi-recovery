//! Non-fragmented ISO BMFF with a single mdat. Use the sample table as
//! independent evidence for sector displacement, then recheck every NAL.
use super::*;
use fragments::{Join, BLOCK};

pub const WINDOW: usize = 128 * MIB;
const MAX_GAP: usize = 16 * MIB;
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

struct Track {
    samples: Vec<(usize, usize)>,
    hevc: bool,
}

impl Track {
    fn parse(mut moov: &[u8], start: usize, end: usize) -> Option<Self> {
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
                video = Some(child(child(media, b"minf")?, b"stbl")?);
            }
        }
        if !moov.is_empty() {
            return None;
        }
        let stbl = video?;
        let descriptions = child(stbl, b"stsd")?;
        if be(descriptions, 4) != 1 {
            return None;
        }
        let codec = atom(descriptions.get(8..)?)?;
        let extra = codec.data.get(78..)?;
        let hevc = match codec.name {
            b"avc1" | b"avc3" if child(extra, b"avcC")?.get(4)? & 3 == 3 => false,
            b"hvc1" | b"hev1" if child(extra, b"hvcC")?.get(21)? & 3 == 3 => true,
            _ => return None,
        };
        let sizes = child(stbl, b"stsz")?;
        let count = be(sizes, 8);
        if !(3..=MAX_SAMPLES).contains(&count) || be(sizes, 4) != 0 || sizes.len() != 12 + count * 4
        {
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
        let mut previous = start;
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
            if off < previous || off >= end {
                return None;
            }
            for _ in 0..n {
                let len = be(sizes, 12 + 4 * samples.len());
                if len < 6 || len > end - off {
                    return None;
                }
                samples.push((off, len));
                off += len;
            }
            previous = off;
        }
        (map + 12 == mapping.len() && samples.len() == count).then_some(Self { samples, hevc })
    }

    fn header(&self, bytes: &[u8], remaining: usize) -> Option<(usize, bool, bool)> {
        let n = be(bytes, 0);
        if n < 2 || n + 4 > remaining || bytes.get(4)? & 128 != 0 {
            return None;
        }
        let (picture, key) = if self.hevc {
            let kind = (bytes[4] >> 1) & 63;
            if kind > 40 || bytes.get(5)? & 7 == 0 {
                return None;
            }
            (kind <= 31, (16..=21).contains(&kind))
        } else {
            let kind = bytes[4] & 31;
            if !(1..=12).contains(&kind) {
                return None;
            }
            (kind <= 5, kind == 5)
        };
        Some((n + 4, picture, key))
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

    fn locate(
        &self,
        bytes: &[u8],
        size: usize,
        final_gap: Option<usize>,
        budget: &mut usize,
    ) -> Option<Vec<(usize, usize)>> {
        let max_gap = final_gap
            .unwrap_or(MAX_GAP)
            .min(bytes.len().checked_sub(size)?);
        let mut shifts = vec![None; size.div_ceil(BLOCK)];
        shifts[0] = Some(0);
        if let Some(last) = final_gap {
            *shifts.last_mut()? = Some(last);
        }
        let mut previous = 0;
        for &(pos, len) in &self.samples {
            if pos % BLOCK > BLOCK - 6 {
                continue;
            }
            let slot = &mut shifts[pos / BLOCK];
            if slot.is_some() {
                continue;
            }
            if self
                .header(&bytes[pos + previous..], len)
                .is_some_and(|(n, _, _)| n == len)
            {
                *slot = Some(previous);
                continue;
            }
            let mut matched = None;
            for gap in (previous..=max_gap).step_by(BLOCK) {
                *budget = budget.saturating_sub(32);
                if *budget == 0 {
                    return None;
                }
                if self.header(&bytes[pos + gap..], len).is_none() {
                    continue;
                }
                if matched.is_some() {
                    matched = None;
                    break;
                }
                matched = Some(gap);
            }
            if let Some(gap) = matched {
                previous = gap;
            }
            *slot = matched;
        }
        // A run with no observable sample start is safe to bridge only if the
        // displacement is identical on both sides. Never guess a split point.
        let mut ranges = Vec::new();
        let mut shift = 0;
        let mut start = 0;
        let mut last_anchor = 0;
        for (i, gap) in shifts.iter().enumerate() {
            let Some(gap) = *gap else { continue };
            if gap != shift {
                if gap < shift || last_anchor + 1 != i || ranges.len() >= 15 {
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
        ranges.push((start + shift, size - start));
        Some(ranges)
    }
}

struct Movie<'a> {
    track: Track,
    extension: &'a str,
    size: usize,
    final_gap: Option<usize>,
}

fn layout(bytes: &[u8]) -> Option<Movie<'_>> {
    let first = atom(bytes)?;
    if first.name != b"ftyp" {
        return None;
    }
    let extension = match first.data.get(..4)? {
        b"qt  " => "mov",
        b"M4V " => "m4v",
        b"isom" | b"iso2" | b"mp41" | b"mp42" | b"avc1" | b"iso6" => "mp4",
        _ => return None,
    };
    let mut index = None;
    let mut pos = first.length;
    for _ in 0..64 {
        let next = atom(bytes.get(pos..)?)?;
        pos += next.length;
        match next.name {
            b"free" | b"wide" | b"skip" => (),
            b"moov" if index.is_none() => index = Some(next.data),
            b"mdat" => {
                let start = pos - next.data.len();
                if let Some(moov) = index {
                    let track = Track::parse(moov, start, pos)?;
                    return Some(Movie {
                        track,
                        extension,
                        size: pos,
                        final_gap: None,
                    });
                }
                for gap in (0..=MAX_GAP).step_by(BLOCK) {
                    let tail = bytes.get(pos + gap..)?;
                    if tail.get(4..8)? != b"moov" {
                        continue;
                    }
                    let moov = atom(tail)?;
                    let track = Track::parse(moov.data, start, pos)?;
                    return Some(Movie {
                        track,
                        extension,
                        size: pos + moov.length,
                        final_gap: Some(gap),
                    });
                }
                return None;
            }
            _ => return None,
        }
    }
    None
}

pub fn check(bytes: &[u8]) -> Option<bool> {
    let movie = layout(bytes)?;
    Some(movie.final_gap.unwrap_or(0) == 0 && movie.track.valid(bytes))
}

pub fn recover(data: &[u8], budget: &mut usize) -> Option<Join> {
    let movie = layout(data)?;
    if movie.final_gap == Some(0) || (movie.final_gap.is_none() && movie.track.valid(data)) {
        return None;
    }
    let ranges = movie
        .track
        .locate(data, movie.size, movie.final_gap, budget)?;
    *budget = budget.saturating_sub(movie.size);
    if *budget == 0 {
        return None;
    }
    let mut joined = Vec::with_capacity(movie.size);
    for &(pos, n) in &ranges {
        joined.extend_from_slice(&data[pos..pos + n]);
    }
    if check(&joined) != Some(true) {
        return None;
    }
    Some(Join {
        ranges,
        kind: movie.extension.to_owned(),
        proof: "视频索引、样本长度、NAL 边界与关键帧标记通过，需播放核对画面和声音",
        grade: "C",
    })
}
