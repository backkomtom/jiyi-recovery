//! Files whose fragments lie anywhere on the source, in any order and length.
//! All indexes found by the marker pass are searched for in one shared sweep.
use super::*;
use fragments::tails::Tails;
use reassembly::catalog::Catalog;
use reassembly::records::{Chunks, Records};
use reassembly::solve::{self, Goal, Solution, Task};
use reassembly::volume::Region;
use reassembly::{occupancy, Reader};
use std::collections::HashMap;

pub(crate) const MAX_INDEX: usize = 16 * MIB;
pub(crate) const MAX_MOVIE: usize = 64 * 1024 * MIB;
const WORK: usize = 4096 * MIB;
const PROOF: &str =
    "按索引在整个来源中定位片段，核对了全部视频样本和 NAL 边界，请播放检查画面、声音和时长";
const AVI_PROOF: &str =
    "按 AVI 索引在整个来源中定位片段，核对了全部媒体块的标识、位置和长度，请播放核对";

/// The outer layout, read from the header alone.
#[derive(Clone, Debug)]
pub(crate) struct Outline {
    pub kind: &'static str,
    /// First payload byte and the logical position right after the payload.
    pub start: usize,
    pub end: usize,
    /// Logical position and length of an index stored before the payload.
    pub front: Option<Span>,
}

type Span = (usize, usize);

/// The box size is authoritative for complete files. An interrupted recording
/// leaves it at zero or shorter than its own header, reported as `Err(start)`.
pub(crate) fn outline(
    reader: &mut Reader,
    base: usize,
) -> Option<std::result::Result<Outline, usize>> {
    let head = reader.read(base, 16)?.to_vec();
    if &head[4..8] != b"ftyp" {
        return None;
    }
    let mut kind = "";
    let mut pos = 0;
    let mut front = None;
    for _ in 0..64 {
        if base + pos + 16 > reader.size() {
            return None;
        }
        let head = reader.read(base + pos, 16)?.to_vec();
        let name: [u8; 4] = head[4..8].try_into().ok()?;
        let (header, len) = match be(&head, 0) {
            1 => (16, (be(&head, 8) << 32) | be(&head, 12)),
            n => (8, n),
        };
        if &name == b"mdat" {
            return Some(if len <= header {
                Err(pos + header)
            } else {
                Ok(Outline {
                    kind,
                    start: pos + header,
                    end: pos.checked_add(len)?,
                    front,
                })
            });
        }
        if len < header || len > MAX_INDEX {
            return None;
        }
        match &name {
            b"ftyp" if pos == 0 => kind = extension(&head[8..12])?,
            b"free" | b"skip" | b"wide" | b"uuid" => (),
            b"moov" if front.is_none() => front = Some((pos, len)),
            _ => return None,
        }
        pos += len;
    }
    None
}

fn index(reader: &mut Reader, at: usize) -> Option<Track> {
    if at + 16 > reader.size() {
        return None;
    }
    let size = reader.size();
    let head = reader.read(at, 16)?;
    let len = be(head, 0);
    if &head[4..8] != b"moov"
        || !(64..=MAX_INDEX).contains(&len)
        || len > size - at
        || be(head, 8) < 8
        || be(head, 8) > len - 8
    {
        return None;
    }
    let bytes = reader.read(at, len)?;
    Track::parse(atom(bytes)?.data, 0, usize::MAX / 2)
}

fn inside(records: &Records, start: usize, end: usize) -> bool {
    let spans = records.spans();
    spans.first().is_some_and(|s| s.0 >= start) && spans.last().is_some_and(|s| s.0 + s.1 <= end)
}

/// Slack added to a file's declared size when looking for a short forward gap.
pub(crate) const NEAR: usize = MAX_GAP;

/// What the header and a walk over the samples in place say about a file.
pub(crate) enum State {
    Intact,
    /// Complete, but with a codec or layout that can't be checked.
    Unsupported,
    /// Fragmented MP4 and several payloads are handled in a bounded window.
    Other,
    /// The payload never got its final size. Holds its logical start.
    Interrupted(usize),
    /// Damaged. Holds the logical end of the payload.
    Broken(usize),
}

// Is there a well-formed index, whether or not its codec is supported?
fn indexed(reader: &mut Reader, at: usize) -> Option<bool> {
    if at + 16 > reader.size() {
        return Some(false);
    }
    let size = reader.size();
    let head = reader.read(at, 8)?;
    let len = be(head, 0);
    if &head[4..8] != b"moov" || !(64..=MAX_INDEX).contains(&len) || len > size - at {
        return Some(false);
    }
    let mut rest = &reader.read(at, len)?[8..];
    let mut tracks = false;
    while !rest.is_empty() {
        let Some(next) = atom(rest) else {
            return Some(false);
        };
        tracks |= next.name == b"trak";
        rest = &rest[next.length..];
    }
    Some(tracks)
}

pub(crate) fn inspect(reader: &mut Reader, base: usize) -> Option<State> {
    let mut work = WORK;
    if reader.read(base, 4)? == b"RIFF" {
        let Some(movie) = avi_outline(reader, base) else {
            return (*reader.remaining > 0).then_some(State::Unsupported);
        };
        let mut pos = movie.start + 4;
        // The chunk chain alone shows whether the payload is contiguous.
        while pos < movie.end {
            work = work.checked_sub(32)?;
            if base + pos + 8 > reader.size() {
                break;
            }
            let head = reader.read(base + pos, 8)?;
            if !head[..4].iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
                break;
            }
            let n = le(head, 4);
            pos += 8 + n + (n & 1);
        }
        return Some(if pos == movie.end {
            State::Intact
        } else {
            State::Broken(movie.end)
        });
    }
    let movie = match outline(reader, base) {
        Some(Ok(movie)) => movie,
        Some(Err(start)) => return Some(State::Interrupted(start)),
        None => return (*reader.remaining > 0).then_some(State::Other),
    };
    // Unknown boxes may lie between the payload and its index.
    if movie.end > MAX_MOVIE {
        return Some(State::Broken(movie.end));
    }
    let mut at = movie.front.map_or(movie.end, |f| f.0);
    if movie.front.is_none() {
        for _ in 0..16 {
            if base + at + 16 > reader.size() {
                break;
            }
            let head = reader.read(base + at, 8)?;
            let len = be(head, 0);
            match &head[4..8] {
                b"mdat" | b"moof" => return Some(State::Other),
                b"free" | b"skip" | b"wide" | b"uuid" | b"udta" if len >= 8 => at += len,
                _ => break,
            }
        }
    }
    if indexed(reader, base + at)? {
        let track = index(reader, base + at);
        if *reader.remaining == 0 {
            return None;
        }
        let Some(track) = track else {
            return Some(State::Unsupported);
        };
        if !inside(&Records::Nal(track), movie.start, movie.end) {
            return Some(State::Other);
        }
        if contiguous(reader, base, base + at, &mut work)? {
            return Some(State::Intact);
        }
    }
    Some(State::Broken(movie.end))
}

/// Logical payload span of a file whose index is missing.
pub(crate) fn payload(src: &Source, base: usize, budget: &mut usize) -> io::Result<Option<Span>> {
    let mut reader = Reader::new(src, 0, budget);
    let movie = outline(&mut reader, base).and_then(|r| r.ok());
    match reader.error {
        Some(error) => Err(error),
        None => Ok(movie.map(|m| (m.start, m.end))),
    }
}

/// Check a whole file in place without loading it. `None` if undecided.
fn contiguous(reader: &mut Reader, base: usize, at: usize, work: &mut usize) -> Option<bool> {
    let records = Records::Nal(index(reader, at)?);
    let mut key = false;
    let mut last = 0;
    let total = records.spans().last()?.0;
    for i in 0..records.len() {
        let pos = records.spans()[i].0;
        if pos - last >= 8 * MIB {
            reader.progress(VideoPhase::Compare, pos, total)?;
            last = pos;
        }
        let walk = records.walk(reader, &[(0, base as isize)], i, work)?;
        if !walk.ok {
            return Some(false);
        }
        key |= walk.key;
    }
    Some(key)
}

fn avi_outline(reader: &mut Reader, base: usize) -> Option<Outline> {
    let n = (256 * 1024).min(reader.size() - base);
    let head = reader.read(base, n)?;
    let size = 8 + le(head, 4);
    let start = avi::media_start(head, size)?;
    Some(Outline {
        kind: "avi",
        start,
        end: start + le(head, start - 4),
        front: None,
    })
}

fn avi_index(reader: &mut Reader, at: usize, movie: &Outline) -> Option<(Records, usize)> {
    let size = reader.size();
    let head = reader.read(at, 8)?;
    let n = le(head, 4);
    if &head[..4] != b"idx1"
        || !n.is_multiple_of(16)
        || !(48..=16 * MAX_SAMPLES).contains(&n)
        || n > size - at - 8
    {
        return None;
    }
    let index = reader.read(at + 8, n)?;
    let rows = avi::rows(index, movie.start, movie.end)?;
    let (spans, tags) = rows
        .iter()
        .map(|&(pos, i)| {
            (
                (pos, 8 + le(index, i + 12)),
                [index[i], index[i + 1], index[i + 2], index[i + 3]],
            )
        })
        .unzip();
    Some((Records::Avi(Chunks { spans, tags }), 8 + n))
}

/// Shared by every header of one scan.
#[derive(Default)]
pub(crate) struct Library {
    catalog: Catalog,
    regions: Vec<Region>,
    bounds: HashMap<(usize, u32), Vec<occupancy::Bound>>,
}

impl Library {
    pub fn new(regions: Vec<Region>) -> Self {
        Self {
            regions,
            ..Self::default()
        }
    }

    /// Parse each candidate index once, then sweep once for all of them.
    pub fn prepare(
        &mut self,
        src: &Source,
        tails: &Tails,
        sparse: bool,
        budget: &mut usize,
    ) -> io::Result<()> {
        if self.catalog.swept {
            return Ok(());
        }
        let mut reader = Reader::new(src, 0, &mut *budget);
        for &at in &tails.movies {
            if let Some(track) = index(&mut reader, at) {
                let length = be(reader.read(at, 4).unwrap_or_default(), 0);
                self.catalog.add(Records::Nal(track), at, length);
            }
        }
        // Equivalent AVI layouts share all index lookups. Bound the number
        // of header/index pairs even when both tables are very dense.
        let mut layouts = std::collections::HashSet::new();
        let mut pairs = 65536usize;
        for &base in tails.riffs.iter().take(1024) {
            let Some(movie) = avi_outline(&mut reader, base) else {
                continue;
            };
            if !layouts.insert((movie.start, movie.end)) {
                continue;
            }
            for &at in &tails.indexes {
                if at % BLOCK == movie.end % BLOCK && at + 8 < src.size {
                    if pairs == 0 {
                        self.catalog.truncated = true;
                        break;
                    }
                    pairs -= 1;
                    if let Some((records, length)) = avi_index(&mut reader, at, &movie) {
                        self.catalog.add(records, at, length);
                    }
                }
            }
        }
        if let Some(error) = reader.error {
            return Err(error);
        }
        if *budget == 0 {
            self.catalog.truncated = true;
        }
        self.catalog.sweep(src, &tails.heads, sparse)?;
        let mut reader = Reader::new(src, 0, budget);
        self.occupy(&tails.heads, &mut reader);
        match reader.error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    pub fn recover(
        &self,
        src: &Source,
        base: usize,
        budget: &mut usize,
    ) -> io::Result<(Outcome, Option<Span>)> {
        let mut reader = Reader::new(src, 0, budget);
        let mut work = WORK;
        let mut located = None;
        let outcome = self.search(&mut reader, base, &mut located, &mut work);
        let error = reader.error.take();
        if let Some(error) = error {
            return Err(error);
        }
        Ok((
            outcome.unwrap_or(Outcome::Limited(if *budget == 0 {
                VideoIssue::ReadLimit
            } else {
                VideoIssue::ProbeLimit
            })),
            located,
        ))
    }

    // Every index that fits the header at `base`.
    fn tasks(
        &self,
        reader: &mut Reader,
        base: usize,
    ) -> Option<std::result::Result<(Outline, Vec<Task<'_>>), Outcome>> {
        let avi = reader.read(base, 4)? == b"RIFF";
        let movie = if avi {
            avi_outline(reader, base)
        } else {
            outline(reader, base).and_then(|r| r.ok())
        };
        if reader.error.is_some() || *reader.remaining == 0 {
            return None;
        }
        let Some(movie) = movie else {
            return Some(Err(Outcome::MissingIndex));
        };
        if movie.end > MAX_MOVIE {
            return Some(Err(Outcome::Limited(VideoIssue::SizeLimit)));
        }
        let mut tasks = Vec::new();
        for (id, entry) in self.catalog.entries.iter().enumerate() {
            if matches!(entry.records, Records::Avi(_)) != avi
                || !inside(&entry.records, movie.start, movie.end)
            {
                continue;
            }
            let mut goals = Vec::new();
            if let Some((at, _)) = movie.front {
                if !entry.places.contains(&(base + at)) {
                    continue;
                }
            } else {
                for &at in &entry.places {
                    if at % BLOCK != movie.end % BLOCK {
                        continue;
                    }
                    let head = reader.read(at, 8)?;
                    let len = if avi { 8 + le(head, 4) } else { be(head, 0) };
                    goals.push(Goal {
                        start: movie.end,
                        size: movie.end + len,
                        shift: at as isize - movie.end as isize,
                    });
                }
                if goals.is_empty() {
                    continue;
                }
            }
            if goals.len() > solve::MAX_VARIANTS {
                return Some(Err(Outcome::Limited(VideoIssue::VariantLimit)));
            }
            let id = id as u32;
            tasks.push(Task {
                base,
                head: movie.start,
                size: movie.end,
                goals,
                entry,
                id,
                claims: &self.catalog.claims,
                region: self
                    .regions
                    .iter()
                    .copied()
                    .find(|r| (r.start..r.end).contains(&base))
                    // A header off the grid means that the volume was
                    // formatted differently when the file was written.
                    .filter(|r| (base + r.unit - r.phase).is_multiple_of(r.unit)),
                bounds: self.bounds.get(&(base, id)).map_or(&[], |b| b),
            });
        }
        Some(Ok((movie, tasks)))
    }

    // Work out the runs of every file first, so each can limit its neighbours.
    // Stopping early only means fewer limits.
    fn occupy(&mut self, heads: &[usize], reader: &mut Reader) {
        let mut layouts = Vec::new();
        let mut work = WORK;
        for &base in heads.iter().take(4096) {
            let Some(Ok((_, tasks))) = self.tasks(reader, base) else {
                if *reader.remaining == 0 || reader.error.is_some() {
                    break;
                }
                continue;
            };
            // Two matching indexes leave the file itself ambiguous.
            if let [task] = &tasks[..] {
                match solve::layout(task, reader, &mut work) {
                    Some(layout) => layouts.extend(layout),
                    None => break,
                }
            }
        }
        self.bounds = occupancy::narrow(layouts);
    }

    fn search(
        &self,
        reader: &mut Reader,
        base: usize,
        located: &mut Option<Span>,
        work: &mut usize,
    ) -> Option<Outcome> {
        let (movie, tasks) = match self.tasks(reader, base)? {
            Ok(found) => found,
            Err(outcome) => return Some(outcome),
        };
        let avi = movie.kind == "avi";
        let mut solved = Vec::new();
        let mut incomplete = false;
        for task in &tasks {
            match solve::solve(task, reader, work)? {
                Solution::Variants(list) => {
                    if list.iter().any(|v| v.pieces.len() < 2) {
                        return Some(Outcome::Contiguous);
                    }
                    solved.push((task, list));
                }
                Solution::Incomplete(found, total) => {
                    incomplete = true;
                    if located.is_none_or(|l| found > l.0) {
                        *located = Some((found, total));
                    }
                }
                Solution::TooMany => return Some(Outcome::Limited(VideoIssue::VariantLimit)),
                Solution::TooManyRuns => return Some(Outcome::Limited(VideoIssue::LocationLimit)),
            }
        }
        if solved.is_empty() {
            return Some(if self.catalog.truncated {
                Outcome::Limited(VideoIssue::IndexLimit)
            } else if incomplete {
                Outcome::MissingUnit
            } else {
                Outcome::MissingIndex
            });
        }
        let several = self.catalog.truncated || solved.len() > 1;
        let mut results = Vec::new();
        for (task, list) in solved {
            let proof = if avi { AVI_PROOF } else { PROOF };
            results.extend(solve::verify(
                task, reader, list, several, movie.kind, proof, work,
            )?);
        }
        if results.is_empty() {
            return Some(Outcome::Uncertain);
        }
        if results.len() > solve::MAX_VARIANTS {
            return Some(Outcome::Limited(VideoIssue::VariantLimit));
        }
        if results.len() == 1 && results[0].0.grade != "D" {
            return Some(Outcome::Found(results.remove(0).0));
        }
        Some(Outcome::Alternatives(results))
    }
}
