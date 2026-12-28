//! One pass over the source locates the records of every indexed file at once.
//!
//! The previous engine tested each block against one anchor per 8 MiB unit and
//! repeated the pass for every movie. Here a record is found by its offset in
//! the block and its exact length, so the cost of a block doesn't depend on
//! how many files or records are being searched.
use super::records::Records;
use super::*;
use std::collections::HashMap;

pub(crate) const WINDOW: usize = 8 * MIB;
const LOOKAHEAD: usize = 512 * 1024;
/// Bounds on memory: 16 bytes per key plus the sample tables themselves.
const MAX_RECORDS: usize = 6_000_000;
const MAX_ENTRIES: usize = 4096;
const MAX_RUNS: usize = 1 << 20;
/// Records sharing one key can't tell positions apart. Runs still grow over
/// them when the solver extends each run in both directions.
const MAX_SHARED: usize = 32;
// Bound transient storage before merging thread-local matches into runs.
const MAX_WINDOW_HITS: usize = 128 * 1024;
const FILTER_BITS: usize = 26;

/// Consecutive records `lo..hi` verified at one displacement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub lo: usize,
    pub hi: usize,
    pub shift: isize,
}

pub(crate) struct Entry {
    pub records: Records,
    /// Physical positions of byte-valid copies of the index itself.
    pub places: Vec<usize>,
    /// Stored length of the index at each of those positions.
    lengths: Vec<usize>,
    pub runs: Vec<Run>,
    longest: usize,
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub entries: Vec<Entry>,
    keys: Vec<(u64, u32, u32)>,
    filter: Vec<u64>,
    prefixes: [bool; 5],
    chunks: bool,
    longest: usize,
    total: usize,
    runs: usize,
    pub swept: bool,
    pub truncated: bool,
    pub claims: Claims,
}

/// Physical spans verified as part of a particular file at a particular
/// displacement. A block has one content, so another file can't extend over it
/// without evidence of its own.
#[derive(Default)]
pub(crate) struct Claims {
    spans: Vec<(usize, usize, u32, isize)>,
    reach: Vec<usize>,
    /// Block-aligned headers of any container, sorted.
    pub heads: Vec<usize>,
}

impl Claims {
    fn build(mut spans: Vec<(usize, usize, u32, isize)>, heads: &[usize]) -> Self {
        spans.extend(heads.iter().map(|&at| (at, at + BLOCK, u32::MAX, 0)));
        spans.sort_unstable();
        let mut end = 0;
        let reach = spans
            .iter()
            .map(|s| {
                end = end.max(s.1);
                end
            })
            .collect();
        Self {
            spans,
            reach,
            heads: heads.to_vec(),
        }
    }

    pub fn foreign(&self, start: usize, end: usize, entry: u32, shift: isize) -> bool {
        let mut i = self.spans.partition_point(|s| s.0 < end);
        while i > 0 && self.reach[i - 1] > start {
            i -= 1;
            let s = self.spans[i];
            if s.1 > start && (s.2, s.3) != (entry, shift) {
                return true;
            }
        }
        false
    }
}

fn nal_key(phase: usize, len: usize) -> u64 {
    (phase as u64) << 40 | len as u64
}

fn chunk_key(phase: usize, tag: &[u8], len: usize) -> u64 {
    let tag = be(tag, 0) as u64;
    1 << 63 | (phase as u64) << 48 ^ tag.wrapping_mul(0x9e37_79b9) << 8 ^ len as u64
}

fn slot(key: u64) -> usize {
    (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (64 - FILTER_BITS)) as usize
}

struct Hit {
    entry: u32,
    record: u32,
    at: usize,
}

impl Catalog {
    /// Add an index, or another copy of one that is already known.
    pub fn add(&mut self, records: Records, place: usize, length: usize) -> bool {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.records == records) {
            if !entry.places.contains(&place) {
                entry.places.push(place);
                entry.lengths.push(length);
            }
            return true;
        }
        if self.entries.len() >= MAX_ENTRIES || self.total + records.len() > MAX_RECORDS {
            self.truncated = true;
            return false;
        }
        self.total += records.len();
        self.entries.push(Entry {
            longest: records.spans().iter().map(|s| s.1).max().unwrap_or(0),
            records,
            places: vec![place],
            lengths: vec![length],
            runs: Vec::new(),
        });
        true
    }

    fn prepare(&mut self) {
        self.keys.reserve_exact(self.total);
        for (id, entry) in self.entries.iter().enumerate() {
            match &entry.records {
                Records::Nal(track) => {
                    self.prefixes[track.prefix] = true;
                    self.longest = self.longest.max(entry.longest);
                    self.keys.extend(
                        track.samples.iter().enumerate().map(|(i, &(pos, len))| {
                            (nal_key(pos % BLOCK, len), id as u32, i as u32)
                        }),
                    );
                }
                Records::Avi(chunks) => {
                    self.chunks = true;
                    self.keys
                        .extend(chunks.spans.iter().zip(&chunks.tags).enumerate().map(
                            |(i, (&(pos, len), tag))| {
                                (chunk_key(pos % BLOCK, tag, len - 8), id as u32, i as u32)
                            },
                        ));
                }
            }
        }
        self.keys.sort_unstable();
        self.filter = vec![0; 1 << (FILTER_BITS - 6)];
        for &(key, ..) in &self.keys {
            let bit = slot(key);
            self.filter[bit / 64] |= 1 << (bit % 64);
        }
    }

    fn lookup(&self, key: u64, mut found: impl FnMut(&(u64, u32, u32))) {
        let bit = slot(key);
        if self.filter[bit / 64] & 1 << (bit % 64) == 0 {
            return;
        }
        let first = self.keys.partition_point(|k| k.0 < key);
        let shared = self.keys[first..]
            .iter()
            .take(MAX_SHARED + 1)
            .take_while(|k| k.0 == key)
            .count();
        if shared <= MAX_SHARED {
            self.keys[first..first + shared].iter().for_each(&mut found);
        }
    }

    // The sum of the NAL lengths from a sample's start must reach its exact
    // end. Follow the chain and look up every partial sum.
    fn chain(
        &self,
        bytes: &[u8],
        from: usize,
        phase: usize,
        prefix: usize,
        at: usize,
        out: &mut Vec<Hit>,
    ) {
        let mut pos = from;
        for _ in 0..32 {
            let Some(head) = bytes.get(pos..pos + prefix + 2) else {
                return;
            };
            let n = head[..prefix]
                .iter()
                .fold(0usize, |v, &b| v << 8 | usize::from(b));
            pos += n + prefix;
            if n < 2 || head[prefix] & 128 != 0 || pos - from > self.longest {
                return;
            }
            self.lookup(nal_key(phase, pos - from), |&(_, entry, record)| {
                let Records::Nal(track) = &self.entries[entry as usize].records else {
                    return;
                };
                if track.prefix != prefix {
                    return;
                }
                let mut rest = &bytes[from..];
                let mut left = pos - from;
                let mut picture = false;
                while left > 0 {
                    let Some((n, frame, _)) = track.header(rest, left) else {
                        return;
                    };
                    picture |= frame;
                    left -= n;
                    rest = rest.get(n..).unwrap_or_default();
                }
                if picture {
                    out.push(Hit { entry, record, at });
                }
            });
        }
    }

    fn scan(&self, bytes: &[u8], range: std::ops::Range<usize>, base: usize) -> Vec<Hit> {
        let mut out = Vec::new();
        for start in range.step_by(BLOCK) {
            let block = &bytes[start..bytes.len().min(start + BLOCK)];
            if uniform(block) {
                continue;
            }
            if self.prefixes[4] {
                // Samples are shorter than 16 MiB, so their length starts with
                // zero. That byte is rare in coded data.
                for i in memchr::memchr_iter(0, block) {
                    if out.len() >= MAX_WINDOW_HITS {
                        return out;
                    }
                    let pos = start + i;
                    let n = be(bytes, pos);
                    if n >= 2 && n + 4 <= self.longest {
                        self.chain(bytes, pos, i, 4, base + pos, &mut out);
                    }
                }
            }
            for prefix in [1, 2] {
                if self.prefixes[prefix] {
                    for i in 0..block.len() {
                        if out.len() >= MAX_WINDOW_HITS {
                            return out;
                        }
                        self.chain(bytes, start + i, i, prefix, base + start + i, &mut out);
                    }
                }
            }
            if self.chunks {
                for i in memchr::memchr2_iter(b'c', b'b', block) {
                    if out.len() >= MAX_WINDOW_HITS {
                        return out;
                    }
                    let Some(pos) = (start + i).checked_sub(3).filter(|_| i >= 3) else {
                        continue;
                    };
                    let Some(head) = bytes.get(pos..pos + 8) else {
                        continue;
                    };
                    if head[0].is_ascii_digit() && head[1].is_ascii_digit() {
                        let phase = pos - start;
                        let len = le(head, 4);
                        self.lookup(chunk_key(phase, head, len), |&(_, entry, record)| {
                            let Records::Avi(c) = &self.entries[entry as usize].records else {
                                return;
                            };
                            let i = record as usize;
                            if c.tags[i] == head[..4] && c.spans[i].1 == len + 8 {
                                out.push(Hit {
                                    entry,
                                    record,
                                    at: base + pos,
                                });
                            }
                        });
                    }
                }
            }
        }
        out
    }

    /// Read the source once, front to back. Matching uses a few threads, but
    /// device access stays sequential.
    pub fn sweep(&mut self, src: &Source, heads: &[usize], sparse: bool) -> io::Result<()> {
        self.prepare();
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .clamp(1, 4);
        let mut open: Vec<HashMap<isize, usize>> = Vec::new();
        open.resize_with(self.entries.len(), HashMap::new);
        let mut buffer = Vec::new();
        let mut pos = 0;
        while pos < src.size && !self.keys.is_empty() {
            if sparse {
                let next = carve::next_data(src, pos, src.size);
                if next == src.size {
                    VideoPhase::Locate.report(src, src.size, src.size)?;
                    break;
                }
                pos = next / BLOCK * BLOCK;
            }
            let len = WINDOW.min(src.size - pos);
            src.salvage_into(pos, (len + LOOKAHEAD).min(src.size - pos), &mut buffer)?;
            let (this, bytes) = (&*self, &buffer[..]);
            let part = len.div_ceil(threads).next_multiple_of(BLOCK);
            let hits: Vec<_> = std::thread::scope(|scope| {
                let jobs: Vec<_> = (0..len)
                    .step_by(part)
                    .map(|a| scope.spawn(move || this.scan(bytes, a..(a + part).min(len), pos)))
                    .collect();
                jobs.into_iter().map(|j| j.join()).collect()
            });
            for part in hits {
                let hits = part.map_err(|_| io::Error::other("片段定位线程异常"))?;
                self.truncated |= hits.len() >= MAX_WINDOW_HITS;
                for hit in hits {
                    self.insert(&mut open, hit);
                }
            }
            pos += len;
            VideoPhase::Locate.report(src, pos, src.size)?;
        }
        self.keys = Vec::new();
        self.filter = Vec::new();
        self.settle(heads);
        self.swept = true;
        Ok(())
    }

    fn insert(&mut self, open: &mut [HashMap<isize, usize>], hit: Hit) {
        let entry = &mut self.entries[hit.entry as usize];
        let record = hit.record as usize;
        let shift = hit.at as isize - entry.records.spans()[record].0 as isize;
        let last = open[hit.entry as usize].get(&shift).copied();
        if let Some(run) = last.map(|i| &mut entry.runs[i]) {
            if record < run.hi && record >= run.lo {
                return;
            }
            if record == run.hi {
                run.hi += 1;
                return;
            }
        }
        if self.runs >= MAX_RUNS {
            self.truncated = true;
            return;
        }
        self.runs += 1;
        open[hit.entry as usize].insert(shift, entry.runs.len());
        entry.runs.push(Run {
            lo: record,
            hi: record + 1,
            shift,
        });
    }

    // Periodic records can match a displaced copy of themselves. Physical
    // bytes have one logical position, so keep the longest explanation.
    fn settle(&mut self, heads: &[usize]) {
        let mut claims = Vec::new();
        for (id, entry) in self.entries.iter_mut().enumerate() {
            let spans = entry.records.spans();
            let place = |r: &Run| {
                (
                    spans[r.lo].0.wrapping_add_signed(r.shift),
                    (spans[r.hi - 1].0 + 8).wrapping_add_signed(r.shift),
                )
            };
            entry
                .runs
                .sort_unstable_by_key(|r| (r.lo as isize - r.hi as isize, r.lo, r.shift));
            let mut kept: std::collections::BTreeMap<usize, (usize, usize)> = Default::default();
            entry.runs.retain(|run| {
                let (start, end) = place(run);
                let size = run.hi - run.lo;
                let clash = kept
                    .range(..end)
                    .next_back()
                    .is_some_and(|(_, &(stop, longer))| stop > start && longer > size);
                if !clash {
                    let slot = kept.entry(start).or_insert((end, size));
                    slot.0 = slot.0.max(end);
                }
                !clash
            });
            // An index belongs to no run that merely passes over it.
            let index = entry.places.iter().zip(&entry.lengths);
            claims.extend(index.map(|(&at, n)| (at, at + n, u32::MAX, 0)));
            for run in &entry.runs {
                let (start, end) = place(run);
                claims.push((start, end, id as u32, run.shift));
            }
        }
        self.claims = Claims::build(claims, heads);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_find_long_spans_hidden_behind_short_ones() {
        let claims = Claims::build(vec![(0, 100, 0, 1), (10, 20, 1, 2), (40, 50, 1, 3)], &[]);
        assert!(claims.foreign(60, 70, 1, 2));
        assert!(!claims.foreign(60, 70, 0, 1));
        assert!(!claims.foreign(100, 120, 1, 2));
        assert!(claims.foreign(45, 46, 1, 2));
    }

    #[test]
    fn budgets_stop_the_catalog_from_growing() {
        let chunks = |seed: usize| {
            Records::Avi(super::super::records::Chunks {
                spans: vec![(seed * 16, 16); 3],
                tags: vec![*b"00dc"; 3],
            })
        };
        let mut catalog = Catalog::default();
        for i in 0..MAX_ENTRIES {
            assert!(catalog.add(chunks(i), i, 8));
        }
        assert!(catalog.add(chunks(0), 99_999, 8));
        assert_eq!(catalog.entries[0].places, [0, 99_999]);
        assert!(!catalog.truncated && !catalog.add(chunks(MAX_ENTRIES), 1, 8));
        assert!(catalog.truncated);
    }
}
