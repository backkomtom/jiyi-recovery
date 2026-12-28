//! Reconstruction of block-aligned, non-overlapping runs. Never fill
//! an unknown run with synthetic bytes. Bound both search work and expansion.
use super::*;
use reassembly::chain::{self, Chained, Kind};
use reassembly::jpeg::{self, Photo};
use reassembly::{package, volume, Reader};
use std::collections::BTreeMap;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use video::large::Outcome;
use video::scattered::{self, Library};
mod reverse;
pub(crate) mod tails;
pub const BLOCK: usize = 4096;
const WINDOW: usize = 8 * MIB;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const END: &[u8] = b"\x00\x00\x00\x00IEND\xaeB\x60\x82";

pub struct Join {
    pub ranges: Vec<(usize, usize)>,
    pub kind: String,
    pub proof: &'static str,
    pub grade: &'static str,
    /// Logical spans whose cut position could not be established.
    pub uncertain: Vec<(usize, usize)>,
}

struct Search<'a> {
    data: &'a [u8],
    image: bool,
    ranges: Vec<(usize, usize)>,
    joined: Vec<u8>,
    budget: &'a mut usize,
}

impl Search<'_> {
    fn verify(&mut self, start: usize, end: usize) -> Option<Join> {
        let size = self.ranges.iter().map(|r| r.1).sum::<usize>() + end - start;
        *self.budget = self.budget.saturating_sub(size);
        if *self.budget == 0 {
            return None;
        }
        self.joined.clear();
        for &(offset, n) in &self.ranges {
            self.joined
                .extend_from_slice(&self.data[offset..offset + n]);
        }
        self.joined.extend_from_slice(&self.data[start..end]);
        let (kind, proof) = if self.image {
            if assessment::png(&self.joined, self.budget).0 != "ok" {
                return None;
            }
            ("png".to_owned(), "PNG 区块 CRC 和像素解压通过")
        } else {
            (
                assessment::archive(&self.joined, "", self.budget).ok()?,
                "ZIP 条目解压和 CRC 通过",
            )
        };
        let mut ranges = self.ranges.clone();
        ranges.push((start, end - start));
        Some(Join {
            ranges,
            kind,
            proof,
            grade: "B",
            uncertain: Vec::new(),
        })
    }

    // Enumerate strictly positive runs and gaps in physical sector order.
    // At most three recursive steps. The final run may end mid-block.
    fn splits(&mut self, start: usize, end: usize, gap: usize, remaining: usize) -> Option<Join> {
        if remaining == 0 {
            return self.verify(start, end);
        }
        let reserve = (remaining - 1) * BLOCK;
        if gap < reserve + BLOCK || end - start <= gap + reserve + BLOCK {
            return None;
        }
        let smallest = if remaining == 1 { gap } else { BLOCK };
        for skip in (smallest..=gap - reserve).step_by(BLOCK) {
            for split in (start + BLOCK..end - gap - reserve).step_by(BLOCK) {
                self.ranges.push((start, split - start));
                let found = self.splits(split + skip, end, gap - skip, remaining - 1);
                self.ranges.pop();
                if found.is_some() || *self.budget == 0 {
                    return found;
                }
            }
        }
        None
    }
}

fn search(data: &[u8], image: bool, budget: &mut usize) -> Option<Join> {
    if data.len() <= 2 * BLOCK || (image && carve::png(data).is_some()) {
        return None;
    }
    let marker = if image { END } else { b"PK\x05\x06" };
    let mut search = Search {
        data,
        image,
        budget,
        ranges: Vec::with_capacity(4),
        joined: Vec::new(),
    };
    for (index, at) in memchr::memmem::find_iter(data, marker).enumerate() {
        if index == 256 {
            *search.budget = 0;
            break;
        }
        let end = if image {
            at + END.len()
        } else {
            at + 22 + u16le(data, at + 20)
        };
        if end > data.len() || end <= 2 * BLOCK {
            continue;
        }
        let (first, last) = if image {
            (BLOCK, (end - BLOCK - 1).min(MIB))
        } else {
            let expected = le(data, at + 12) + le(data, at + 16);
            if expected == at {
                *search.budget = search.budget.saturating_sub(end);
                if *search.budget == 0 || carve::zip(&data[..end]).is_some() {
                    return None;
                }
            }
            if expected >= at || expected < BLOCK || !(at - expected).is_multiple_of(BLOCK) {
                continue;
            }
            (at - expected, at - expected)
        };
        for gaps in 1..=3 {
            for gap in (first..=last).step_by(BLOCK) {
                let result = search.splits(0, end, gap, gaps);
                if result.is_some() || *search.budget == 0 {
                    return result;
                }
            }
        }
    }
    None
}

fn emit(src: &Source, start: usize, join: Join) -> Result<()> {
    emit_candidate(src, start, join, None)
}

// Extra fields describe doubt in a form callers can use. Existing callers read
// the same facts from the grade and the explanation.
fn emit_candidate(src: &Source, start: usize, mut join: Join, digest: Option<&str>) -> Result<()> {
    // Clip the uncertainty envelope to the file and count each logical byte once.
    let size = join.ranges.iter().map(|r| r.1).sum::<usize>();
    join.uncertain.sort_unstable();
    let mut covered = 0;
    join.uncertain.retain_mut(|(at, len)| {
        let end = at.saturating_add(*len).min(size);
        *at = (*at).max(covered);
        *len = end.saturating_sub(*at);
        covered = covered.max(end);
        *len != 0
    });
    // Unreadable sectors were scanned as zeros. Never offer them as content.
    if join.ranges.iter().any(|&(at, n)| src.unreadable(at, n)) {
        return Ok(());
    }
    let runs = join.ranges.len();
    let backwards = join
        .ranges
        .windows(2)
        .filter(|pair| pair[1].0 < pair[0].0)
        .count();
    let detail = if backwards > 0 {
        format!("{backwards} 处反向跳转")
    } else {
        let gap: usize = join
            .ranges
            .windows(2)
            .map(|p| p[1].0 - (p[0].0 + p[0].1))
            .sum();
        format!("跳过 {gap} 字节")
    };
    let suffix = digest
        .map(|s| format!("_待核对_{}", &s[..12]))
        .unwrap_or_default();
    let mut checksum = digest
        .map(|s| format!(" · 扫描时 SHA-256 {s}"))
        .unwrap_or_default();
    if !join.uncertain.is_empty() {
        let total: usize = join.uncertain.iter().map(|s| s.1).sum();
        checksum.push_str(&format!(
            " · {} 处共 {total} 字节断点范围待核对",
            join.uncertain.len()
        ));
    }
    let start = start + src.origin;
    let ranges: Vec<_> = join
        .ranges
        .iter()
        .map(|&(at, n)| (at + src.origin, n))
        .collect();
    let mut row = json!({"name":format!("重组_{start:016X}{suffix}.{}",join.kind),
                "video_alternative":digest.is_some(),
                "ranges":ranges,"time":0,"grade":join.grade,"path_state":"unknown",
                "why":format!("{runs}段碎片重组 · {detail} · {}{checksum} · 请核对内容",join.proof)});
    if let Some(hash) = digest {
        row["scan_sha256"] = json!(hash);
    }
    if !join.uncertain.is_empty() {
        row["uncertain"] = json!(join.uncertain);
    }
    src.emit(row)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum VideoPhase {
    Index,
    Locate,
    Compare,
    Validate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VideoProgress {
    pub phase: VideoPhase,
    pub processed: u64,
    pub total: u64,
}

impl VideoPhase {
    pub(crate) fn report(self, src: &Source, processed: usize, total: usize) -> io::Result<()> {
        let progress = VideoProgress {
            phase: self,
            processed: processed as u64,
            total: total as u64,
        };
        src.emit(json!({"video_progress":progress}))
            .map_err(io::Error::other)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoIssue {
    SizeLimit,
    IndexLimit,
    ReadLimit,
    ProbeLimit,
    LocationLimit,
    MissingIndex,
    Uncertain,
    ConflictingCopies,
    Alternatives,
    VariantLimit,
    MissingUnit,
}

impl VideoIssue {
    pub fn description(self) -> &'static str {
        match self {
            Self::SizeLimit => "数据区长度超过上限",
            Self::IndexLimit => "候选索引数量或大小超过上限",
            Self::ReadLimit => "读取量达到上限",
            Self::ProbeLimit => "帧定位检查量达到上限",
            Self::LocationLimit => "待复核片段位置过多",
            Self::MissingIndex => "缺少可用索引或数据不全",
            Self::Uncertain => "无法确认断点或帧结构",
            Self::ConflictingCopies => "多个尾部索引的视频样本表不一致",
            Self::Alternatives => "存在不同副本，已列为待核对候选，请比对原件摘要",
            Self::VariantLimit => "可行组合超出上限，已停止重组",
            Self::MissingUnit => "未定位到全部片段",
        }
    }
}

#[derive(Default)]
struct Counts {
    limited: usize,
    missing: usize,
    uncertain: usize,
    conflicting: usize,
    incomplete: usize,
    recorded: usize,
}

impl Counts {
    // `details` are optional facts for one header, such as how much was found.
    fn record(
        &mut self,
        src: &Source,
        start: usize,
        issue: VideoIssue,
        details: serde_json::Value,
    ) -> Result<()> {
        match issue {
            VideoIssue::MissingIndex => self.missing += 1,
            VideoIssue::Uncertain => self.uncertain += 1,
            VideoIssue::ConflictingCopies => self.conflicting += 1,
            VideoIssue::Alternatives => (),
            VideoIssue::MissingUnit => self.incomplete += 1,
            _ => self.limited += 1,
        }
        if self.recorded < 128 {
            let mut row = json!({"video_start":start,"video_issue":issue});
            if let (Some(row), serde_json::Value::Object(details)) = (row.as_object_mut(), details)
            {
                row.extend(details);
            }
            src.emit(row)?;
            self.recorded += 1;
        }
        Ok(())
    }

    fn progress(&self, src: &Source, position: usize) -> Result<()> {
        src.emit(json!({
            "position": position,
            "fragment_grid": src.origin,
            "fragment_limited": self.limited,
            "video_missing": self.missing,
            "video_uncertain": self.uncertain,
            "video_conflicting": self.conflicting,
            "video_incomplete": self.incomplete,
            "unreadable_blocks": src.unreadable_blocks(),
        }))
    }
}

// Reads are charged to the kind of work that needs them, so forged headers of
// one format can't use up the allowance of another.
struct Scan<'a> {
    src: &'a Source,
    sparse: bool,
    counts: Counts,
    tails: tails::Tails,
    library: Library,
    /// Bounded windows held in memory.
    windows: usize,
    /// Random access while checking and joining videos.
    video: usize,
    /// The marker pass and the shared sweep read the source at most once each.
    passes: usize,
    reverse: usize,
    records: usize,
    packages: usize,
    /// Trying every cut in a window, shared by at most a few files each.
    trials: usize,
    surveys: usize,
    decode: usize,
    /// End of each photo that decodes in place, by start offset.
    photos: BTreeMap<usize, Option<usize>>,
    transport: usize,
}

impl<'a> Scan<'a> {
    fn new(src: &'a Source, sparse: bool, regions: Vec<volume::Region>) -> Self {
        let size = src.size;
        Self {
            src,
            sparse,
            counts: Counts::default(),
            tails: tails::Tails::default(),
            library: Library::new(regions),
            windows: size.clamp(1024 * MIB, 64 * 1024 * MIB),
            video: size.saturating_mul(6).clamp(256 * MIB, 512 * 1024 * MIB),
            passes: size.saturating_add(MIB),
            reverse: (size / 2).clamp(256 * MIB, 4 * 1024 * MIB),
            records: size.clamp(1024 * MIB, 16 * 1024 * MIB),
            packages: size.clamp(1024 * MIB, 16 * 1024 * MIB),
            surveys: size.clamp(256 * MIB, 16 * 1024 * MIB),
            trials: size.clamp(2048 * MIB, 16 * 1024 * MIB),
            decode: size.saturating_mul(4).clamp(1024 * MIB, 64 * 1024 * MIB),
            photos: BTreeMap::new(),
            transport: 0,
        }
    }

    // Read the rest of the source once, as soon as any format needs it.
    fn index(&mut self) -> io::Result<bool> {
        self.tails
            .extend(self.src, self.src.size, self.sparse, &mut self.passes)
    }

    fn window(&mut self, start: usize, limit: usize) -> io::Result<Option<Vec<u8>>> {
        let count = (self.src.size - start).min(limit);
        if self.windows < count {
            self.counts.limited += 1;
            return Ok(None);
        }
        self.windows -= count;
        let mut bytes = Vec::new();
        self.src.salvage_into(start, count, &mut bytes)?;
        Ok(Some(bytes))
    }

    fn issue(&mut self, start: usize, issue: VideoIssue, details: serde_json::Value) -> Result<()> {
        self.counts.record(self.src, start, issue, details)
    }

    fn found(&mut self, start: usize, mut join: Join) -> Result<()> {
        for (offset, _) in &mut join.ranges {
            *offset += start;
        }
        emit(self.src, start, join)
    }

    // Large or unusual containers keep to the bounded in-memory search.
    fn local(&mut self, start: usize, limit: usize) -> Result<Option<Join>> {
        let Some(bytes) = self.window(start, limit)? else {
            return Ok(None);
        };
        if video::transport::header(&bytes) {
            // The tables of a stream repeat. Don't restart at each of them.
            if let Some(n) = video::transport::length(&bytes) {
                self.transport = start + n;
            }
        }
        let allowance = self.trials.min(640 * MIB);
        let mut left = allowance;
        let join = video::recover(&bytes, &mut left);
        self.trials -= allowance - left;
        if join.is_none() && left == 0 {
            self.counts.limited += 1;
        }
        Ok(join)
    }

    fn movie(&mut self, start: usize, block: &[u8]) -> Result<()> {
        if start < self.transport && video::transport::header(block) {
            return Ok(());
        }
        let avi = block.starts_with(b"RIFF");
        if !avi && block.get(4..8) != Some(b"ftyp") {
            if let Some(join) = self.local(start, video::WINDOW)? {
                self.found(start, join)?;
            }
            return Ok(());
        }
        let mut reader = Reader::new(self.src, 0, &mut self.video);
        let state = scattered::inspect(&mut reader, start);
        if let Some(error) = reader.error {
            return Err(error.into());
        }
        let limit = match state {
            None => return self.issue(start, VideoIssue::ReadLimit, json!({})),
            Some(scattered::State::Intact | scattered::State::Unsupported) => return Ok(()),
            Some(scattered::State::Other) => {
                if let Some(join) = self.local(start, video::WINDOW)? {
                    self.found(start, join)?;
                }
                return Ok(());
            }
            Some(scattered::State::Interrupted(payload)) => {
                let details = self.rebuild(start, payload, self.src.size)?;
                return self.issue(start, VideoIssue::MissingIndex, details);
            }
            Some(scattered::State::Broken(end)) if end > scattered::MAX_MOVIE => {
                return self.issue(start, VideoIssue::SizeLimit, json!({}));
            }
            Some(scattered::State::Broken(end)) => end,
        };
        // A short forward gap needs no search of the whole source.
        if limit <= video::WINDOW - scattered::NEAR {
            if let Some(join) = self.local(start, limit + scattered::NEAR)? {
                return self.found(start, join);
            }
        } else if !avi {
            if let Outcome::Found(join) =
                video::large::recover(self.src, start, block, &mut self.video)?
            {
                return self.found(start, join);
            }
        }
        if !self.index()? {
            return self.issue(start, VideoIssue::ReadLimit, json!({}));
        }
        if self.tails.movies_truncated() {
            return self.issue(start, VideoIssue::IndexLimit, json!({}));
        }
        self.library
            .prepare(self.src, &self.tails, self.sparse, &mut self.video)?;
        let (outcome, located) = self.library.recover(self.src, start, &mut self.video)?;
        let issue = match outcome {
            Outcome::Found(join) => return emit(self.src, start, join),
            Outcome::Alternatives(list) => {
                let several = list.len() > 1;
                for (join, digest) in list {
                    emit_candidate(self.src, start, join, digest.as_deref())?;
                }
                if several {
                    VideoIssue::Alternatives
                } else {
                    VideoIssue::Uncertain
                }
            }
            Outcome::Contiguous => return Ok(()),
            Outcome::Limited(issue) => issue,
            Outcome::MissingUnit => VideoIssue::MissingUnit,
            Outcome::Uncertain => VideoIssue::Uncertain,
            Outcome::Standard | Outcome::Search | Outcome::MissingIndex => VideoIssue::MissingIndex,
        };
        let details = match located {
            Some((found, total)) => json!({"video_located":found,"video_total":total}),
            None if issue == VideoIssue::MissingIndex && !avi => {
                let payload = scattered::payload(self.src, start, &mut self.video)?;
                match payload {
                    Some((from, end)) => self.rebuild(start, from, start + end)?,
                    None => json!({}),
                }
            }
            None => json!({}),
        };
        self.issue(start, issue, details)
    }

    // An index can sometimes be derived from the frames themselves. Report the
    // possibility. Creating the derived file is a separate, explicit action.
    fn rebuild(&mut self, start: usize, payload: usize, end: usize) -> Result<serde_json::Value> {
        // One damaged recording must not use up what the others need.
        let allowance = self
            .surveys
            .min(end.min(self.src.size).saturating_sub(start) * 3 + 64 * MIB);
        let mut left = allowance;
        let mut reader = Reader::new(self.src, 0, &mut left);
        let found = video::rebuild::survey(&mut reader, start + payload, end.min(self.src.size));
        if let Some(error) = reader.error {
            return Err(error.into());
        }
        self.surveys -= allowance - left;
        Ok(match found {
            Some(s) if !self.src.unreadable(start + payload, s.len) => json!({"rebuild":{
                "ranges":[[start + payload + self.src.origin, s.len]],
                "frames":s.frames,"width":s.width,"height":s.height}}),
            _ => json!({}),
        })
    }

    fn chained(&mut self, start: usize, kind: Kind) -> Result<bool> {
        // The first attempt has no marks and only recognizes intact files.
        let none = chain::Marks::default();
        match chain::recover(self.src, start, kind, &none, &mut self.records)? {
            Chained::Intact => return Ok(true),
            Chained::Limited if self.records == 0 => {
                self.counts.limited += 1;
                return Ok(false);
            }
            _ => (),
        }
        if !self.index()? {
            self.counts.limited += 1;
            return Ok(false);
        }
        match chain::recover(self.src, start, kind, &self.tails.marks, &mut self.records)? {
            Chained::Found(join) => {
                emit(self.src, start, join)?;
                Ok(true)
            }
            Chained::Intact => Ok(true),
            Chained::Limited => {
                self.counts.limited += 1;
                Ok(false)
            }
            Chained::Missing => Ok(false),
        }
    }

    fn image(&mut self, start: usize, block: &[u8]) -> Result<()> {
        if self.chained(start, Kind::Png)? {
            return Ok(());
        }
        let limited = self.tails.truncated(true) || self.reverse == 0;
        if !limited {
            if let Some(join) =
                reverse::recover(self.src, start, block, &self.tails, &mut self.reverse)?
            {
                return emit(self.src, start, join);
            }
        }
        self.exhaustive(start, true, limited)
    }

    // Every cut and gap in a small window, for files without inner landmarks.
    fn exhaustive(&mut self, start: usize, image: bool, limited: bool) -> Result<()> {
        let Some(window) = self.window(start, WINDOW)? else {
            return Ok(());
        };
        let allowance = self.trials.min(256 * MIB);
        let mut left = allowance;
        let found = search(&window, image, &mut left);
        self.trials -= allowance - left;
        match found {
            Some(join) => self.found(start, join),
            None => {
                self.counts.limited += usize::from(left == 0 || limited);
                Ok(())
            }
        }
    }

    fn archive(&mut self, start: usize, block: &[u8]) -> Result<()> {
        // Most archives are small and intact. Only read as far as needed.
        let mut near = None;
        for limit in [MIB, WINDOW, 96 * MIB] {
            let Some(window) = self.window(start, limit)? else {
                return Ok(());
            };
            let allowance = self.trials.min(640 * MIB);
            let mut left = allowance;
            let whole = whole_archive(&window, &mut left);
            if whole == Some(true) {
                self.trials -= allowance - left;
                return Ok(());
            }
            let end = window.len() < limit || start + window.len() == self.src.size;
            if whole.is_none() {
                near = joins::archive(&window, &mut left);
            }
            self.trials -= allowance - left;
            if near.is_some() || whole.is_some() || end {
                break;
            }
        }
        if let Some(join) = near {
            return self.found(start, join);
        }
        if !self.index()? {
            self.counts.limited += 1;
            return Ok(());
        }
        let result = package::recover(
            self.src,
            start,
            &self.tails.archives,
            &self.tails.locals,
            &mut self.packages,
        )?;
        if let Ok(Some(join)) = result {
            return emit(self.src, start, join);
        }
        let limited = result.is_err() || self.tails.truncated(false) || self.reverse == 0;
        if !limited {
            if let Some(join) =
                reverse::recover(self.src, start, block, &self.tails, &mut self.reverse)?
            {
                return emit(self.src, start, join);
            }
        }
        self.exhaustive(start, false, limited)
    }

    fn photo(&mut self, start: usize) -> Result<()> {
        // Read only as far as the picture still decodes.
        for size in [MIB, 8 * MIB, jpeg::WINDOW] {
            let Some(window) = self.window(start, size)? else {
                return Ok(());
            };
            match jpeg::probe(&window) {
                jpeg::Probe::Complete(_) => {
                    return Ok(());
                }
                jpeg::Probe::Unsupported => return Ok(()),
                jpeg::Probe::Broken => break,
                jpeg::Probe::More => (),
            }
        }
        let Some(window) = self.window(start, jpeg::WINDOW)? else {
            return Ok(());
        };
        // Blocks of photos that are complete in place belong to those photos.
        let mut taken = vec![false; window.len().div_ceil(BLOCK)];
        for i in 1..taken.len() {
            let at = start + i * BLOCK;
            if window[i * BLOCK..].starts_with(b"\xff\xd8\xff") {
                let end = match self.photos.get(&at) {
                    Some(&known) => known,
                    None => {
                        let data = &window[i * BLOCK..];
                        let end = match jpeg::probe(&data[..data.len().min(16 * MIB)]) {
                            jpeg::Probe::Complete(n) => Some(at + n),
                            _ => None,
                        };
                        self.photos.insert(at, end);
                        end
                    }
                };
                if let Some(end) = end {
                    let last = (end - start).div_ceil(BLOCK).min(taken.len());
                    taken[i..last].fill(true);
                }
            }
        }
        let mut work = self.decode.min(1024 * MIB);
        let allowance = work;
        let photo = jpeg::recover(&window, |i| taken[i], &mut work);
        self.decode -= allowance - work;
        // Photos before the scan position are no longer needed.
        self.photos = self.photos.split_off(&start);
        match photo {
            Photo::Found(mut list) if list.len() == 1 && list[0].grade != "D" => {
                self.found(start, list.remove(0))
            }
            Photo::Found(list) => {
                for mut join in list {
                    let mut sha = Sha256::new();
                    for (at, n) in &mut join.ranges {
                        sha.update(&window[*at..*at + *n]);
                        *at += start;
                    }
                    let digest = format!("{:x}", sha.finalize());
                    emit_candidate(self.src, start, join, Some(&digest))?;
                }
                Ok(())
            }
            Photo::Limited => {
                self.counts.limited += 1;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn run(&mut self, mut pos: usize, total: usize) -> Result<()> {
        let src = self.src;
        let mut part = Vec::new();
        while pos < src.size {
            if self.sparse {
                let next = carve::next_data(src, pos, src.size);
                if next == src.size {
                    break;
                }
                pos = next / BLOCK * BLOCK;
            }
            let length = (src.size - pos).min(4 * MIB);
            let count = (length + tails::LOOKAHEAD).min(src.size - pos);
            src.salvage_into(pos, count, &mut part)?;
            self.tails.record(pos, &part, length);
            for (i, block) in part[..length].chunks(BLOCK).enumerate() {
                let start = pos + i * BLOCK;
                let before = self.counts.limited;
                if video::supported_header(block) {
                    self.movie(start, block)?;
                } else if block.starts_with(PNG) {
                    self.image(start, block)?;
                } else if block.starts_with(b"PK\x03\x04") {
                    self.archive(start, block)?;
                } else if block.starts_with(b"\xff\xd8\xff") {
                    self.photo(start)?;
                } else if block.starts_with(b"OggS\0\x02") {
                    self.chained(start, Kind::Ogg)?;
                }
                // Multiple fallbacks can exhaust their budgets at the same header.
                self.counts.limited = self.counts.limited.min(before + 1);
            }
            pos += length;
            let done = if pos == src.size { total } else { pos };
            self.counts.progress(src, done)?;
        }
        if pos < src.size {
            self.counts.progress(src, total)?;
        }
        Ok(())
    }
}

/// Checkpoints are relative to the block grid, which may start a few sectors
/// into the volume. They stay multiples of 4 KiB and never pass unseen data.
pub fn scan(src: &mut Source, pos: usize) -> Result<()> {
    let total = src.size;
    if pos > total || (pos != total && !pos.is_multiple_of(BLOCK)) {
        return Err("碎片查找断点无效".into());
    }
    if pos == total {
        return Ok(());
    }
    let mut regions = volume::regions(src);
    let shift = volume::grid(&regions);
    if shift > 0 && shift < total {
        src.base += shift;
        src.size -= shift;
        src.origin = shift;
        for r in &mut regions {
            r.start = r.start.saturating_sub(shift);
            r.end = r.end.saturating_sub(shift);
            r.phase = (r.phase + r.unit - shift % r.unit) % r.unit;
        }
    }
    #[cfg(unix)]
    let sparse = src
        .file
        .plain()
        .and_then(|f| f.metadata().ok())
        .is_some_and(|m| m.is_file() && m.blocks().saturating_mul(512) < m.len());
    #[cfg(windows)]
    let sparse = false;
    let src = &*src;
    Scan::new(src, sparse, regions).run(pos.min(src.size), total)
}

// None if no end record fits, Some(false) if the archive is damaged in place.
fn whole_archive(window: &[u8], budget: &mut usize) -> Option<bool> {
    let end = memchr::memmem::find_iter(window, b"PK\x05\x06")
        .take(128)
        .find(|&i| le(window, i + 16) + le(window, i + 12) == i && u16le(window, i + 10) > 0)?;
    let n = end + 22 + u16le(window, end + 20);
    let bytes = window.get(..n)?;
    Some(match assessment::archive(bytes, "", budget) {
        Ok(_) => true,
        // Encrypted, very large or unusual archives can't be decided here.
        Err((status, _)) => status != "review",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_end_checks_debit_the_whole_scan_window() {
        let mut data = vec![0; 3 * BLOCK];
        for pos in [2 * BLOCK, 2 * BLOCK + 32] {
            data[pos..pos + 4].copy_from_slice(b"PK\x05\x06");
            data[pos + 16..pos + 20].copy_from_slice(&(pos as u32).to_le_bytes());
        }
        let mut budget = data.len();
        assert!(search(&data, false, &mut budget).is_none());
        assert_eq!(budget, 0);
    }
}
