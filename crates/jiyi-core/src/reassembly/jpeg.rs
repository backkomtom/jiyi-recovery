//! Baseline JPEG with its scan data in several places. There is no index, so
//! the evidence is the entropy-coded data itself: every byte after 0xff is
//! constrained, every Huffman code must exist, and the declared number of MCUs
//! must end exactly at the end marker. The brightness along the seam is also
//! compared, since another photo from the same camera can decode without error.
use super::*;

pub(crate) const WINDOW: usize = 32 * MIB;
const MAX_CUTS: usize = 5;
const BACKTRACK: usize = 8;
const MAX_MCUS: usize = 1 << 22;

struct Table {
    /// Indexed by the next 16 bits: code length and symbol, zero if unused.
    codes: Vec<u16>,
}

impl Table {
    fn new(counts: &[u8], symbols: &[u8]) -> Option<Self> {
        let mut codes = vec![0u16; 1 << 16];
        let mut code = 0usize;
        let mut next = symbols.iter();
        for (i, &n) in counts.iter().enumerate() {
            let len = i + 1;
            for _ in 0..n {
                let symbol = *next.next()?;
                let from = code << (16 - len);
                let to = from + (1 << (16 - len));
                codes
                    .get_mut(from..to)?
                    .fill((len as u16) << 8 | u16::from(symbol));
                code += 1;
            }
            code <<= 1;
        }
        Some(Self { codes })
    }
}

struct Frame {
    /// Component, DC table and AC table of each block of an MCU.
    blocks: Vec<(usize, usize, usize)>,
    dc: Vec<Option<Table>>,
    ac: Vec<Option<Table>>,
    /// Quantizer of the DC coefficient per component.
    step: Vec<i32>,
    columns: usize,
    mcus: usize,
    restart: usize,
    start: usize,
}

// Only single-scan sequential Huffman images. Others are left alone.
fn parse(b: &[u8]) -> Option<Frame> {
    if !b.starts_with(b"\xff\xd8\xff") {
        return None;
    }
    let mut quant = [0i32; 4];
    let mut dc: Vec<Option<Table>> = (0..4).map(|_| None).collect();
    let mut ac: Vec<Option<Table>> = (0..4).map(|_| None).collect();
    let mut parts: Vec<(u8, usize, usize, usize)> = Vec::new();
    let (mut width, mut height, mut restart) = (0, 0, 0);
    let mut pos = 2;
    loop {
        if *b.get(pos)? != 0xff {
            return None;
        }
        while *b.get(pos)? == 0xff {
            pos += 1;
        }
        let marker = b[pos];
        pos += 1;
        let n = usize::from(u16::from_be_bytes(b.get(pos..pos + 2)?.try_into().ok()?));
        let segment = b.get(pos + 2..pos + n)?;
        pos += n;
        match marker {
            0xdb => {
                let mut s = segment;
                while !s.is_empty() {
                    let wide = usize::from(s[0] >> 4);
                    let id = usize::from(s[0] & 15);
                    let len = 1 + 64 * (wide + 1);
                    if wide > 1 || id > 3 || s.len() < len {
                        return None;
                    }
                    quant[id] = if wide == 1 {
                        i32::from(s[1]) << 8 | i32::from(s[2])
                    } else {
                        i32::from(s[1])
                    };
                    s = &s[len..];
                }
            }
            0xc4 => {
                let mut s = segment;
                while !s.is_empty() {
                    let counts = s.get(1..17)?;
                    let total: usize = counts.iter().map(|&x| usize::from(x)).sum();
                    let table = Table::new(counts, s.get(17..17 + total)?)?;
                    let list = if s[0] >> 4 == 0 { &mut dc } else { &mut ac };
                    *list.get_mut(usize::from(s[0] & 15))? = Some(table);
                    s = &s[17 + total..];
                }
            }
            0xc0 | 0xc1 => {
                if segment.len() < 6 || segment[0] != 8 || !parts.is_empty() {
                    return None;
                }
                height = usize::from(u16::from_be_bytes([segment[1], segment[2]]));
                width = usize::from(u16::from_be_bytes([segment[3], segment[4]]));
                for c in segment[6..].chunks_exact(3) {
                    let (h, v) = (usize::from(c[1] >> 4), usize::from(c[1] & 15));
                    if !(1..=4).contains(&h) || !(1..=4).contains(&v) || c[2] > 3 {
                        return None;
                    }
                    parts.push((c[0], h, v, usize::from(c[2])));
                }
                if parts.len() != usize::from(segment[5]) {
                    return None;
                }
            }
            0xdd => restart = usize::from(u16::from_be_bytes(segment.get(..2)?.try_into().ok()?)),
            0xda => {
                let count = usize::from(*segment.first()?);
                if count != parts.len()
                    || !(1..=4).contains(&count)
                    || segment.len() < 1 + 2 * count
                {
                    return None;
                }
                let single = count == 1;
                let (mut h, mut v) = (1, 1);
                if !single {
                    h = parts.iter().map(|p| p.1).max()?;
                    v = parts.iter().map(|p| p.2).max()?;
                }
                let columns = width.div_ceil(8 * h);
                let mcus = columns * height.div_ceil(8 * v);
                if mcus == 0 || mcus > MAX_MCUS {
                    return None;
                }
                let mut blocks = Vec::new();
                for (i, part) in parts.iter().enumerate() {
                    let selector = &segment[1 + 2 * i..3 + 2 * i];
                    let (d, a) = (usize::from(selector[1] >> 4), usize::from(selector[1] & 15));
                    if selector[0] != part.0 || dc.get(d)?.is_none() || ac.get(a)?.is_none() {
                        return None;
                    }
                    let n = if single { 1 } else { part.1 * part.2 };
                    blocks.extend(std::iter::repeat_n((i, d, a), n));
                }
                return Some(Frame {
                    blocks,
                    dc,
                    ac,
                    step: parts.iter().map(|p| quant[p.3]).collect(),
                    columns,
                    mcus,
                    restart,
                    start: pos,
                });
            }
            0x01 | 0xc2..=0xcf | 0xd0..=0xd9 => return None,
            _ => (),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    None,
    Restart(u8),
    End,
}

#[derive(Clone, Debug)]
struct State {
    bits: u64,
    count: u32,
    escape: bool,
    mark: Mark,
    mcu: usize,
    block: usize,
    /// Next coefficient of the block, zero before its DC code.
    index: usize,
    dc: [i32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    More,
    End(usize),
    Bad,
}

impl State {
    fn new() -> Self {
        Self {
            bits: 0,
            count: 0,
            escape: false,
            mark: Mark::None,
            mcu: 0,
            block: 0,
            index: 0,
            dc: [0; 4],
        }
    }

    fn take(&mut self, n: u32) -> i32 {
        self.count -= n;
        ((self.bits >> self.count) & ((1 << n) - 1)) as i32
    }

    // Decode until the input is used up. The state can be suspended between any
    // two symbols, so a copy per block boundary allows a cheap retry there.
    fn feed(&mut self, frame: &Frame, input: &[u8], rows: &mut [i16]) -> Status {
        let mut pos = 0;
        loop {
            while self.count <= 48 && self.mark == Mark::None && pos < input.len() {
                let byte = input[pos];
                pos += 1;
                if self.escape {
                    self.escape = byte == 0xff;
                    match byte {
                        0 => {
                            self.bits = self.bits << 8 | 0xff;
                            self.count += 8;
                        }
                        0xd0..=0xd7 => self.mark = Mark::Restart(byte - 0xd0),
                        0xd9 => self.mark = Mark::End,
                        0xff => (),
                        _ => return Status::Bad,
                    }
                } else if byte == 0xff {
                    self.escape = true;
                } else {
                    self.bits = self.bits << 8 | u64::from(byte);
                    self.count += 8;
                }
            }
            if self.block == 0 && self.index == 0 {
                let done = self.mcu == frame.mcus;
                let due = frame.restart > 0
                    && self.mcu > 0
                    && self.mcu.is_multiple_of(frame.restart)
                    && !done;
                if done || due {
                    // Fewer than eight padding bits, then the right marker.
                    if self.count >= 8 {
                        // A restart clears the count, so it can't be repeated.
                        return Status::Bad;
                    }
                    match self.mark {
                        Mark::End if done => return Status::End(pos),
                        Mark::Restart(n)
                            if due && usize::from(n) == (self.mcu / frame.restart - 1) % 8 =>
                        {
                            self.mark = Mark::None;
                            self.count = 0;
                            self.dc = [0; 4];
                            // Continue with this MCU without testing it again.
                            self.index = usize::MAX;
                            continue;
                        }
                        Mark::None if pos == input.len() => return Status::More,
                        _ => return Status::Bad,
                    }
                }
            }
            if self.count < 32 && self.mark == Mark::None {
                if pos == input.len() {
                    return Status::More;
                }
                continue;
            }
            let (part, dc, ac) = frame.blocks[self.block];
            let first = self.index == 0 || self.index == usize::MAX;
            let table = if first { &frame.dc[dc] } else { &frame.ac[ac] };
            let Some(table) = table else {
                return Status::Bad;
            };
            let peek = if self.count >= 16 {
                self.bits >> (self.count - 16)
            } else {
                self.bits << (16 - self.count)
            } as u16;
            let code = table.codes[usize::from(peek)];
            let (len, symbol) = (u32::from(code >> 8), u32::from(code & 255));
            let extra = symbol & 15;
            if len == 0 || len + extra > self.count {
                return Status::Bad;
            }
            self.count -= len;
            if first {
                if symbol > 11 {
                    return Status::Bad;
                }
                let raw = self.take(symbol);
                let value = if symbol > 0 && raw < 1 << (symbol - 1) {
                    raw - (1 << symbol) + 1
                } else {
                    raw
                };
                self.dc[part] += value;
                // The DC term is eight times the mean of level-shifted samples.
                let level = self.dc[part] * frame.step[part].max(1);
                if level.abs() > 1024 + 2 * frame.step[part].max(1) + 128 {
                    return Status::Bad;
                }
                if self.block == 0 {
                    rows[self.mcu] = level as i16;
                }
                self.index = 1;
            } else {
                let run = (symbol >> 4) as usize;
                if extra == 0 {
                    self.index = match run {
                        0 => 64,
                        15 => self.index + 16,
                        _ => return Status::Bad,
                    };
                    if run == 15 && self.index > 63 {
                        return Status::Bad;
                    }
                } else {
                    if extra > 10 {
                        return Status::Bad;
                    }
                    self.index += run + 1;
                    if self.index > 64 {
                        return Status::Bad;
                    }
                    self.count -= extra;
                }
            }
            if self.index >= 64 && self.index != usize::MAX {
                self.index = 0;
                self.block += 1;
                if self.block == frame.blocks.len() {
                    self.block = 0;
                    self.mcu += 1;
                }
            }
        }
    }
}

/// A block of scan data has no 0xff except before 00 or a marker that may
/// occur in a scan. Unrelated coded data breaks this within a few hundred bytes.
fn coded(block: &[u8]) -> bool {
    !implausible(block)
        && memchr::memchr_iter(0xff, block).all(|i| {
            block
                .get(i + 1)
                .is_none_or(|b| matches!(b, 0 | 0xd0..=0xd7 | 0xd9 | 0xff))
        })
}

struct Solver<'a> {
    data: &'a [u8],
    frame: Frame,
    coded: Vec<bool>,
    rows: Vec<i16>,
    /// Positions where each continued run starts, as MCU numbers.
    work: &'a mut usize,
    found: Vec<Found>,
}

struct Found {
    ranges: Vec<Span>,
    smooth: bool,
}

impl Solver<'_> {
    // Decode blocks from `at`, keeping the state at the start of each.
    fn follow(&mut self, state: &State, at: usize, states: &mut Vec<State>) -> Option<Status> {
        let mut state = state.clone();
        let mut pos = at;
        while pos < self.data.len() {
            let end = self.data.len().min((pos / BLOCK + 1) * BLOCK);
            *self.work = self.work.checked_sub(end - pos)?;
            states.push(state.clone());
            match state.feed(&self.frame, &self.data[pos..end], &mut self.rows) {
                Status::More => pos = end,
                Status::End(n) => return Some(Status::End(pos + n)),
                Status::Bad => return Some(Status::Bad),
            }
        }
        Some(Status::Bad)
    }

    // Compare the step between the two MCU rows at each seam with the steps
    // elsewhere in the image. A wrong run shifts or replaces the picture.
    fn smooth(&self, seams: &[usize]) -> bool {
        let w = self.frame.columns;
        let cost = |from: usize| -> Option<i64> {
            let end = (from + w).min(self.frame.mcus);
            (from >= w && end > from).then(|| {
                (from..end)
                    .map(|i| i64::from(self.rows[i]).abs_diff(i64::from(self.rows[i - w])) as i64)
                    .sum::<i64>()
                    / (end - from) as i64
            })
        };
        let mut usual: Vec<_> = (w..self.frame.mcus).step_by(w).filter_map(cost).collect();
        usual.sort_unstable();
        let Some(&typical) = usual.get(usual.len() * 3 / 4) else {
            return false;
        };
        seams
            .iter()
            .all(|&m| cost(m).is_some_and(|c| c <= typical * 2 + 16))
    }

    fn extend(
        &mut self,
        ranges: &[Span],
        from: usize,
        states: &[State],
        first: usize,
        seams: &[usize],
    ) -> Option<()> {
        // `states[i]` is the state at block `first + i`. The last one failed.
        let Some(last) = states.len().checked_sub(1).map(|n| first + n) else {
            return Some(());
        };
        let least = (from / BLOCK + 1).max((last + 1).saturating_sub(BACKTRACK));
        for cut in (least..=last).rev() {
            let state = &states[cut - first];
            for next in cut + 1..self.data.len().div_ceil(BLOCK) {
                if !self.coded[next] {
                    continue;
                }
                let mut more = Vec::new();
                let status = self.follow(state, next * BLOCK, &mut more)?;
                let mut ranges = ranges.to_vec();
                ranges.push((from, cut * BLOCK - from));
                let mut seams = seams.to_vec();
                seams.push(state.mcu);
                match status {
                    Status::End(end) => {
                        ranges.push((next * BLOCK, end - next * BLOCK));
                        // Coefficients of the first run may have been
                        // overwritten by another attempt. Decode it all again.
                        if self.replay(&ranges)? {
                            let smooth = self.smooth(&seams);
                            self.found.push(Found { ranges, smooth });
                            if self.found.len() > solve::MAX_VARIANTS {
                                return None;
                            }
                        }
                    }
                    // Another cut follows only after a convincing stretch.
                    _ if more.len() > 8 && ranges.len() < MAX_CUTS => {
                        self.extend(&ranges, next * BLOCK, &more, next, &seams)?;
                    }
                    _ => (),
                }
            }
            if !self.found.is_empty() {
                break;
            }
        }
        Some(())
    }

    fn replay(&mut self, ranges: &[Span]) -> Option<bool> {
        let mut state = State::new();
        for (i, &(at, n)) in ranges.iter().enumerate() {
            let at_scan = if i == 0 { at + self.frame.start } else { at };
            let end = at + n;
            *self.work = self.work.checked_sub(n)?;
            match state.feed(&self.frame, &self.data[at_scan..end], &mut self.rows) {
                Status::More if i + 1 < ranges.len() => (),
                Status::End(m) => return Some(i + 1 == ranges.len() && at_scan + m == end),
                _ => return Some(false),
            }
        }
        Some(false)
    }
}

pub(crate) enum Photo {
    Unsupported,
    Intact,
    Found(Vec<Join>),
    Missing,
    Limited,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Probe {
    Unsupported,
    Complete(usize),
    /// The data ended before the picture did.
    More,
    Broken,
}

/// Decode in place. Used to skip intact photos and to verify exported ones.
pub(crate) fn probe(data: &[u8]) -> Probe {
    let Some(frame) = parse(data) else {
        return Probe::Unsupported;
    };
    let mut rows = vec![0; frame.mcus];
    match State::new().feed(&frame, &data[frame.start..], &mut rows) {
        Status::End(n) => Probe::Complete(frame.start + n),
        Status::More => Probe::More,
        Status::Bad => Probe::Broken,
    }
}

/// `taken` marks blocks of other photos that decode completely in place.
pub(crate) fn recover(data: &[u8], taken: impl Fn(usize) -> bool, work: &mut usize) -> Photo {
    let Some(frame) = parse(data) else {
        return Photo::Unsupported;
    };
    let start = frame.start;
    let rows = vec![0; frame.mcus];
    let coded = data
        .chunks(BLOCK)
        .enumerate()
        .map(|(i, b)| coded(b) && !b.starts_with(b"\xff\xd8\xff") && !taken(i))
        .collect();
    let mut solver = Solver {
        data,
        frame,
        coded,
        rows,
        work,
        found: Vec::new(),
    };
    let mut states = Vec::new();
    match solver.follow(&State::new(), start, &mut states) {
        Some(Status::End(_)) => return Photo::Intact,
        None => return Photo::Limited,
        _ => (),
    }
    if solver.extend(&[], 0, &states, start / BLOCK, &[]).is_none() {
        return Photo::Limited;
    }
    let mut found = solver.found;
    if found.is_empty() {
        return Photo::Missing;
    }
    // A matching seam separates the right continuation from other photos.
    let competing = found.len() > 1;
    if found.iter().any(|f| f.smooth) {
        found.retain(|f| f.smooth);
    }
    let mut hashes = std::collections::HashSet::new();
    let mut unique = Vec::new();
    for f in found {
        let mut sha = Sha256::new();
        for &(at, n) in &f.ranges {
            sha.update(&data[at..at + n]);
        }
        if hashes.insert(sha.finalize()) {
            unique.push(f);
        }
    }
    let certain = !competing && unique.len() == 1 && unique[0].smooth;
    Photo::Found(
        unique
            .into_iter()
            .map(|f| Join {
                ranges: f.ranges,
                kind: "jpg".into(),
                proof: if certain {
                    "JPEG 熵编码完整解码，MCU 数量、结束标记与拼接处画面连续性吻合"
                } else {
                    "JPEG 熵编码可完整解码，但拼接处画面不连续或有多种接法，归属待核对"
                },
                grade: if certain { "C" } else { "D" },
                uncertain: Vec::new(),
            })
            .collect(),
    )
}
