//! Files made of self-checking records: Ogg pages and PNG chunks. Each record
//! states its length and carries a CRC, so a cut is accepted only if the record
//! lying across it passes that CRC.
use super::*;

const MAX_MARKS: usize = 1 << 20;
const MAX_TRIES: usize = 4096;
const MAX_IMAGE: usize = 64 * MIB;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Ogg,
    Png,
}

/// A record header seen by the marker pass. `id` is the Ogg serial and page
/// number, or zero for PNG, whose chunks aren't numbered.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Mark {
    pub at: usize,
    pub id: u64,
}

#[derive(Default)]
pub(crate) struct Marks {
    pub pages: Vec<Mark>,
    pub chunks: Vec<Mark>,
}

impl Marks {
    /// `bytes` starts at a possible page. Remember it if the header is legal.
    pub fn page(&mut self, at: usize, bytes: &[u8]) {
        if bytes.len() >= 27 && bytes[4] == 0 && bytes[5] < 8 && self.pages.len() < MAX_MARKS {
            let id = (le(bytes, 14) as u64) << 32 | le(bytes, 18) as u64;
            self.pages.push(Mark { at, id });
        }
    }

    /// `bytes` starts at the length field of an IDAT or IEND chunk.
    pub fn chunk(&mut self, at: usize, bytes: &[u8]) {
        if bytes.len() >= 8 && be(bytes, 0) <= MAX_IMAGE && self.chunks.len() < MAX_MARKS {
            self.chunks.push(Mark { at, id: 0 });
        }
    }

    pub fn full(&self, kind: Kind) -> bool {
        match kind {
            Kind::Ogg => self.pages.len() == MAX_MARKS,
            Kind::Png => self.chunks.len() == MAX_MARKS,
        }
    }
}

pub(crate) fn ogg_crc(bytes: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        std::array::from_fn(|i| {
            (0..8).fold((i as u32) << 24, |v, _| {
                v << 1 ^ if v >> 31 == 1 { 0x04c1_1db7 } else { 0 }
            })
        })
    });
    bytes.iter().fold(0, |v, &b| {
        v << 8 ^ table[(v >> 24) as usize ^ usize::from(b)]
    })
}

pub(crate) fn ogg_kind(packet: &[u8]) -> &'static str {
    if packet.starts_with(b"OpusHead") {
        "opus"
    } else if packet.starts_with(b"Speex   ") {
        "spx"
    } else if packet.starts_with(b"\x80theora") {
        "ogv"
    } else {
        "ogg"
    }
}

struct Head {
    len: usize,
    id: u64,
    last: bool,
    first: bool,
}

impl Kind {
    fn longest_header(self) -> usize {
        match self {
            Self::Ogg => 282,
            Self::Png => 8,
        }
    }

    fn head(self, b: &[u8]) -> Option<Head> {
        match self {
            Self::Ogg => {
                if b.len() < 27 || !b.starts_with(b"OggS\0") || b[5] > 7 {
                    return None;
                }
                let n = usize::from(b[26]);
                let body: usize = b.get(27..27 + n)?.iter().map(|&x| usize::from(x)).sum();
                Some(Head {
                    len: 27 + n + body,
                    id: (le(b, 14) as u64) << 32 | le(b, 18) as u64,
                    last: b[5] & 4 != 0,
                    first: b[5] & 2 != 0,
                })
            }
            Self::Png => {
                let name = b.get(4..8)?;
                let len = be(b, 0);
                (name.iter().all(u8::is_ascii_alphabetic) && len <= MAX_IMAGE).then_some(Head {
                    len: len + 12,
                    id: 0,
                    last: name == b"IEND",
                    first: name == b"IHDR",
                })
            }
        }
    }

    fn intact(self, record: &[u8]) -> bool {
        match self {
            Self::Ogg => {
                let mut page = record.to_vec();
                let stored = le(&page, 22) as u32;
                page[22..26].fill(0);
                ogg_crc(&page) == stored
            }
            Self::Png => {
                let end = record.len() - 4;
                crc32fast::hash(&record[4..end]) as usize == be(record, end)
            }
        }
    }
}

/// Progress of one attempt. Cloned at each cut so another candidate can be
/// tried if the chain fails later.
#[derive(Clone)]
struct State {
    pieces: Vec<Piece>,
    pos: usize,
    /// Next page number per Ogg stream, or None after its last page.
    streams: Vec<(u64, Option<u64>)>,
}

impl State {
    // Page numbers must continue without a gap in every stream.
    fn accept(&mut self, kind: Kind, head: &Head) -> Option<bool> {
        self.pos += head.len;
        if kind == Kind::Png {
            return Some(head.last);
        }
        let (serial, page) = (head.id >> 32, head.id & 0xffff_ffff);
        let next = (!head.last).then_some(page + 1);
        let room = self.streams.len() < 16;
        match self.streams.iter_mut().find(|s| s.0 == serial) {
            Some(stream) if stream.1 == Some(page) && !head.first => stream.1 = next,
            None if head.first && page == 0 && room => self.streams.push((serial, next)),
            _ => return None,
        }
        Some(self.streams.iter().all(|s| s.1.is_none()))
    }

    fn expects(&self, kind: Kind, id: u64) -> bool {
        kind == Kind::Png
            || self
                .streams
                .iter()
                .any(|s| s.0 == id >> 32 && s.1 == Some(id & 0xffff_ffff))
            || id & 0xffff_ffff == 0
    }
}

struct Search<'a, 'b> {
    kind: Kind,
    reader: &'a mut Reader<'b>,
    marks: &'a [Mark],
    tries: usize,
}

impl Search<'_, '_> {
    fn bytes(&mut self, pieces: &[Piece], pos: usize, len: usize) -> Option<Option<Vec<u8>>> {
        self.reader.collect(pieces, pos, len)
    }

    // Header under a mapping, cut short at the end of the source.
    fn head(&mut self, pieces: &[Piece], pos: usize) -> Option<Option<Head>> {
        let shift = pieces.last()?.1;
        let left = pos
            .checked_add_signed(shift)
            .and_then(|p| self.reader.size().checked_sub(p));
        let Some(left) = left else {
            return Some(None);
        };
        let n = left.min(self.kind.longest_header());
        Some(
            self.bytes(pieces, pos, n)?
                .and_then(|bytes| self.kind.head(&bytes)),
        )
    }

    // Follow the current run until the end or the first record that fails.
    fn advance(&mut self, state: &mut State) -> Option<bool> {
        loop {
            let run = [*state.pieces.last()?];
            let Some(head) = self.head(&run, state.pos)? else {
                return Some(false);
            };
            let Some(record) = self.bytes(&run, state.pos, head.len)? else {
                return Some(false);
            };
            if !self.kind.intact(&record) {
                return Some(false);
            }
            let mut next = state.clone();
            let Some(done) = next.accept(self.kind, &head) else {
                return Some(false);
            };
            *state = next;
            if done {
                return Some(true);
            }
        }
    }

    // Continuations of a record that fails in the current run. The mark is the
    // record after it, or the record itself if the cut is right at its start.
    fn continuations(&mut self, state: &State) -> Option<Vec<State>> {
        let mut found: Vec<State> = Vec::new();
        let (pos, shift) = (state.pos, state.pieces.last()?.1);
        let here = [(0, shift)];
        let known = self.head(&here, pos)?;
        let limit = MIB.max(known.as_ref().map_or(0, |h| h.len));
        let whole = match &known {
            Some(head) => Some(self.reader.padded(shift, pos, head.len)?),
            None => None,
        };
        let edge = pos.next_multiple_of(BLOCK);
        let split_header = edge > pos && edge - pos < self.kind.longest_header();
        *self.reader.remaining = self.reader.remaining.saturating_sub(self.marks.len() * 16);
        if *self.reader.remaining == 0 {
            return None;
        }
        for i in 0..self.marks.len() {
            let mark = self.marks[i];
            if pos.is_multiple_of(BLOCK)
                && mark.at.is_multiple_of(BLOCK)
                && state.expects(self.kind, mark.id)
                && mark.at as isize != pos as isize + shift
            {
                let mut next = state.clone();
                next.pieces.push((pos, mark.at as isize - pos as isize));
                found.push(next);
            }
            if let (Some(head), Some(whole)) = (&known, &whole) {
                let end = pos + head.len;
                if mark.at % BLOCK == end % BLOCK && !head.last {
                    let mut after = state.clone();
                    if after.accept(self.kind, head).is_some() && after.expects(self.kind, mark.id)
                    {
                        let to = mark.at as isize - end as isize;
                        if to != shift {
                            if let Some(cut) = self.cut(whole, pos, to)? {
                                after.pieces.push((cut, to));
                                found.push(after);
                            }
                        }
                    }
                }
            }
            // The header itself is cut: its length must agree with the mark.
            if split_header && (self.kind == Kind::Png || mark.id & 0xffff_ffff != 0) {
                let least = pos + 8;
                let first = least + (mark.at + BLOCK - least % BLOCK) % BLOCK;
                for end in (first..=pos + limit.min(65536 + 12)).step_by(BLOCK) {
                    let to = mark.at as isize - end as isize;
                    if to == shift || edge.checked_add_signed(to).is_none() {
                        continue;
                    }
                    let pieces = [(0, shift), (edge, to)];
                    let Some(head) = self.head(&pieces, pos)? else {
                        continue;
                    };
                    let mut after = state.clone();
                    if head.len != end - pos
                        || head.last
                        || after.accept(self.kind, &head).is_none()
                        || !after.expects(self.kind, mark.id)
                    {
                        continue;
                    }
                    if self
                        .bytes(&pieces, pos, head.len)?
                        .is_some_and(|r| self.kind.intact(&r))
                    {
                        after.pieces.push((edge, to));
                        found.push(after);
                    }
                }
            }
            if found.len() >= 64 {
                return None;
            }
        }
        // Prefer the nearest continuation. All of them passed the same checks.
        let here = pos as isize + shift;
        found.sort_by_key(|s| {
            let &(cut, to) = s.pieces.last().unwrap_or(&(0, 0));
            (cut as isize + to - here).unsigned_abs()
        });
        Some(found)
    }

    // Bytes of the record before the cut come from this run, the rest from the
    // other one. Test every block boundary inside the record.
    fn cut(&mut self, whole: &[u8], pos: usize, to: isize) -> Option<Option<usize>> {
        let end = pos + whole.len();
        let first = pos.next_multiple_of(BLOCK);
        let other = self.reader.padded(to, first, end.saturating_sub(first))?;
        let mut record = whole.to_vec();
        for cut in (first..end + 1).step_by(BLOCK).rev() {
            // Move one more block to the other run on each step.
            let stop = end.min(cut + BLOCK);
            if cut < end {
                record[cut - pos..stop - pos].copy_from_slice(&other[cut - first..stop - first]);
            }
            self.tries += 1;
            *self.reader.remaining = self.reader.remaining.saturating_sub(record.len() / 8);
            if *self.reader.remaining == 0 {
                return None;
            }
            if cut > pos && self.kind.intact(&record) {
                return Some(Some(cut));
            }
        }
        Some(None)
    }

    fn run(&mut self, base: usize) -> Option<Option<State>> {
        let mut stack = vec![State {
            pieces: vec![(0, base as isize)],
            pos: if self.kind == Kind::Png { 8 } else { 0 },
            streams: Vec::new(),
        }];
        let mut steps = 0;
        let mut queued_pieces = 1;
        let mut result: Option<State> = None;
        while let Some(mut state) = stack.pop() {
            queued_pieces -= state.pieces.len();
            if self.advance(&mut state)? {
                if let Some(other) = &result {
                    // A valid page CRC does not identify the recording. Compare
                    // complete alternatives instead of preferring the nearest.
                    if state.pos != other.pos {
                        return Some(None);
                    }
                    for pos in (0..state.pos).step_by(MIB) {
                        let n = MIB.min(state.pos - pos);
                        let left = self.bytes(&state.pieces, pos, n)??;
                        if left != self.bytes(&other.pieces, pos, n)?? {
                            return Some(None);
                        }
                    }
                } else {
                    result = Some(state);
                }
                continue;
            }
            steps += 1;
            if steps > MAX_TRIES {
                return None;
            }
            if state.pieces.len() >= MAX_FRAGMENTS || state.pos < 28 {
                continue;
            }
            let mut next = self.continuations(&state)?;
            queued_pieces += next.iter().map(|s| s.pieces.len()).sum::<usize>();
            if queued_pieces > 262144 || stack.len() + next.len() > MAX_TRIES {
                return None;
            }
            next.reverse();
            stack.append(&mut next);
        }
        Some(result)
    }
}

pub(crate) enum Chained {
    Intact,
    Found(Join),
    Missing,
    Limited,
}

pub(crate) fn recover(
    src: &Source,
    base: usize,
    kind: Kind,
    marks: &Marks,
    budget: &mut usize,
) -> io::Result<Chained> {
    let mut reader = Reader::new(src, 0, budget);
    let list = match kind {
        Kind::Ogg => &marks.pages,
        Kind::Png => &marks.chunks,
    };
    let mut search = Search {
        kind,
        reader: &mut reader,
        marks: list,
        tries: 0,
    };
    let state = search.run(base);
    let error = reader.error.take();
    if let Some(error) = error {
        return Err(error);
    }
    let Some(state) = state else {
        return Ok(Chained::Limited);
    };
    let Some(state) = state else {
        return Ok(if marks.full(kind) {
            Chained::Limited
        } else {
            Chained::Missing
        });
    };
    if state.pieces.len() == 1 {
        return Ok(Chained::Intact);
    }
    let Some(ranges) = ranges(&state.pieces, state.pos, src.size) else {
        return Ok(Chained::Missing);
    };
    let mut join = Join {
        ranges,
        kind: "png".into(),
        proof: "PNG 各区块 CRC 和像素解压通过",
        grade: "B",
        uncertain: Vec::new(),
    };
    match kind {
        Kind::Png => {
            if state.pos > MAX_IMAGE {
                return Ok(Chained::Limited);
            }
            let mut bytes = Vec::with_capacity(state.pos);
            for &(at, n) in &join.ranges {
                bytes.extend(src.salvage(at, n)?);
            }
            match assessment::png(&bytes, budget).0 {
                "ok" => (),
                "limited" => {
                    join.grade = "C";
                    join.proof = "PNG 各区块 CRC 通过，像素未解码";
                }
                _ => return Ok(Chained::Missing),
            }
        }
        Kind::Ogg => {
            let head = src.salvage(base, 512.min(src.size - base))?;
            let packet = head.get(27 + usize::from(head[26])..).unwrap_or_default();
            join.kind = ogg_kind(packet).into();
            join.proof = "Ogg 全部页 CRC、流标识和页序连续，起止标记完整";
        }
    }
    Ok(Chained::Found(join))
}
