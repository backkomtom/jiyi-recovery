//! Indexed fMP4. Require consecutive sequence numbers, continuous decode
//! times, exact payload coverage and a matching terminal random-access index.
use super::*;
use std::collections::BTreeMap;

// Accept exactly one run per track fragment. Picking only the first of
// several runs would silently drop part of the index.
fn run_boxes(mut data: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let (mut header, mut decode, mut run) = (None, None, None);
    for _ in 0..256 {
        if data.is_empty() {
            return Some((header?, decode?, run?));
        }
        let entry = atom(data)?;
        data = &data[entry.length..];
        let field = match entry.name {
            b"tfhd" => &mut header,
            b"tfdt" => &mut decode,
            b"trun" => &mut run,
            _ => continue,
        };
        if field.replace(entry.data).is_some() {
            return None;
        }
    }
    None
}

fn word(data: &mut &[u8]) -> Option<usize> {
    let (value, rest) = data.split_at_checked(4)?;
    *data = rest;
    Some(be(value, 0))
}

fn integer(data: &mut &[u8], wide: bool) -> Option<usize> {
    let high = if wide { word(data)? << 32 } else { 0 };
    Some(high | word(data)?)
}

struct Defaults {
    duration: usize,
    size: usize,
    next_time: Option<usize>,
}

fn defaults(mut mvex: &[u8]) -> Option<BTreeMap<usize, Defaults>> {
    let mut tracks = BTreeMap::new();
    while !mvex.is_empty() {
        let entry = atom(mvex)?;
        mvex = &mvex[entry.length..];
        if entry.name != b"trex" {
            continue;
        }
        let id = be(entry.data, 4);
        if entry.data.len() != 24
            || id == 0
            || be(entry.data, 8) != 1
            || tracks.len() >= 32
            || tracks.contains_key(&id)
        {
            return None;
        }
        tracks.insert(
            id,
            Defaults {
                duration: be(entry.data, 12),
                size: be(entry.data, 16),
                next_time: None,
            },
        );
    }
    Some(tracks)
}

struct Index {
    video: usize,
    track: Track,
    tracks: BTreeMap<usize, Defaults>,
    positions: Vec<usize>,
    samples_left: usize,
}

impl Index {
    fn run(&mut self, traf: &[u8], pos: usize, end: usize) -> Option<(usize, usize)> {
        let (mut header, mut decode, mut run) = run_boxes(traf)?;
        let flags = word(&mut header)?;
        let id = word(&mut header)?;
        let defaults = self.tracks.get_mut(&id)?;
        // Only absolute bases at this moof and default-base-is-moof are supported.
        if flags & !0x2003b != 0 || !matches!(flags & 0x20001, 1 | 0x20000) {
            return None;
        }
        if flags & 1 != 0 && integer(&mut header, true)? != pos {
            return None;
        }
        if flags & 2 != 0 && word(&mut header)? != 1 {
            return None;
        }
        let duration = if flags & 8 != 0 {
            word(&mut header)?
        } else {
            defaults.duration
        };
        let size = if flags & 16 != 0 {
            word(&mut header)?
        } else {
            defaults.size
        };
        if flags & 32 != 0 {
            word(&mut header)?;
        }
        if !header.is_empty() {
            return None;
        }
        let version = word(&mut decode)?;
        let mut time = integer(&mut decode, version == 1 << 24)?;
        if !matches!(version, 0 | 0x01000000)
            || !decode.is_empty()
            || defaults.next_time.is_some_and(|t| time != t)
        {
            return None;
        }
        let flags = word(&mut run)?;
        if flags & !0x01000f05 != 0 || flags & 1 == 0 {
            return None;
        }
        let count = word(&mut run)?;
        if count == 0 {
            return None;
        }
        self.samples_left = self.samples_left.checked_sub(count)?;
        let start = pos.checked_add(word(&mut run)?)?;
        if flags & 4 != 0 {
            word(&mut run)?;
        }
        let mut offset = start;
        for _ in 0..count {
            let delta = if flags & 0x100 != 0 {
                word(&mut run)?
            } else {
                duration
            };
            let length = if flags & 0x200 != 0 {
                word(&mut run)?
            } else {
                size
            };
            if flags & 0x400 != 0 {
                word(&mut run)?;
            }
            if flags & 0x800 != 0 {
                word(&mut run)?;
            }
            if delta == 0 || length == 0 || length > end.checked_sub(offset)? {
                return None;
            }
            time = time.checked_add(delta)?;
            if id == self.video {
                self.track.samples.push((offset, length));
            }
            offset += length;
        }
        if !run.is_empty() {
            return None;
        }
        if id == self.video {
            self.positions.push(pos);
        }
        defaults.next_time = Some(time);
        Some((start, offset))
    }

    fn fragment(&mut self, mut data: &[u8], pos: usize, start: usize, end: usize) -> Option<()> {
        let mut spans = Vec::new();
        let mut seen = Vec::new();
        while !data.is_empty() {
            let entry = atom(data)?;
            data = &data[entry.length..];
            if entry.name != b"traf" {
                continue;
            }
            let id = be(child(entry.data, b"tfhd")?, 4);
            if seen.contains(&id) {
                return None;
            }
            seen.push(id);
            spans.push(self.run(entry.data, pos, end)?);
        }
        spans.sort_unstable();
        let mut cursor = start;
        for (from, to) in spans {
            if from != cursor {
                return None;
            }
            cursor = to;
        }
        (cursor == end && start < end).then_some(())
    }

    fn verify_tail(&self, tail: &Atom<'_>) -> Option<()> {
        let mut data = tail.data;
        let mut verified = false;
        while !data.is_empty() {
            let entry = atom(data)?;
            data = &data[entry.length..];
            let mut table = entry.data;
            if entry.name == b"mfro" {
                return (verified
                    && data.is_empty()
                    && table.len() == 8
                    && be(table, 4) == tail.length)
                    .then_some(());
            }
            if entry.name != b"tfra" || !matches!(word(&mut table)?, 0 | 0x01000000) {
                return None;
            }
            if word(&mut table)? != self.video {
                continue;
            }
            let wide = entry.data[0] == 1;
            let lengths = word(&mut table)?;
            if lengths > 63 {
                return None;
            }
            if verified || word(&mut table)? != self.positions.len() || self.positions.is_empty() {
                return None;
            }
            let mut last = None;
            for &pos in &self.positions {
                let time = integer(&mut table, wide)?;
                if last.is_some_and(|t| time <= t) || integer(&mut table, wide)? != pos {
                    return None;
                }
                // traf, trun and sample numbers are one-based.
                for shift in [4, 2, 0] {
                    let width = 1 + ((lengths >> shift) & 3);
                    let (field, rest) = table.split_at_checked(width)?;
                    if field.iter().all(|&b| b == 0) {
                        return None;
                    }
                    table = rest;
                }
                last = Some(time);
            }
            if !table.is_empty() {
                return None;
            }
            verified = true;
        }
        None
    }
}

pub(super) fn parse(
    bytes: &[u8],
    moov: &[u8],
    extension: &'static str,
    mut pos: usize,
) -> Option<Movie> {
    let (track, trak, stbl) = Track::description(moov)?;
    if be(child(stbl, b"stsz")?, 8) != 0 {
        return None;
    }
    let tkhd = child(trak, b"tkhd")?;
    let video = be(
        tkhd,
        match tkhd.first()? {
            0 => 12,
            1 => 20,
            _ => return None,
        },
    );
    let mut index = Index {
        video,
        track,
        tracks: defaults(child(moov, b"mvex")?)?,
        positions: Vec::new(),
        samples_left: MAX_SAMPLES,
    };
    let mut fixed = vec![(0, pos, 0)];
    let mut gap = 0;
    let mut sequence = None;
    for _ in 0..4096 {
        while gap <= MAX_GAP
            && !matches!(bytes.get(pos + gap + 4..pos + gap + 8)?, b"moof" | b"mfra")
        {
            gap += BLOCK;
        }
        if gap > MAX_GAP {
            return None;
        }
        let entry = atom(bytes.get(pos + gap..)?)?;
        if entry.name == b"mfra" {
            index.verify_tail(&entry)?;
            if index.track.samples.len() < 3 {
                return None;
            }
            let size = pos + entry.length;
            fixed.push((pos, size, gap));
            return Some(Movie {
                track: index.track,
                extension,
                plan: Plan { size, fixed },
            });
        }
        let mfhd = child(entry.data, b"mfhd")?;
        let number = be(mfhd, 4);
        if mfhd.len() != 8 || sequence.is_some_and(|expected| expected != number) {
            return None;
        }
        sequence = Some(number.checked_add(1)?);
        let mdat = atom(bytes.get(pos + gap + entry.length..)?)?;
        if mdat.name != b"mdat" {
            return None;
        }
        let end = pos + entry.length + mdat.length;
        let start = end - mdat.data.len();
        index.fragment(entry.data, pos, start, end)?;
        fixed.push((pos, start, gap));
        pos = end;
    }
    None
}
