//! Physical positions of indexes, end markers and self-describing records.
//! One pass over the source collects all of them. The main scan contributes
//! the windows it reads anyway, so the source is never read twice for this.
use super::*;
use aho_corasick::{AhoCorasick, MatchKind};
use reassembly::chain::Marks;

const MAX_MARKERS: usize = 65536;
const MAX_LOCALS: usize = 1 << 20;
const MAX_ARCHIVE: usize = 128 * MIB;
/// Enough for a local ZIP header with a long name.
pub(super) const LOOKAHEAD: usize = 8192;

const PATTERNS: [&[u8]; 7] = [
    b"moov",
    // Without its leading zeros, which are common everywhere.
    b"IEND\xaeB\x60\x82",
    b"PK\x05\x06",
    b"PK\x03\x04",
    b"idx1",
    b"OggS\0",
    b"IDAT",
];

#[derive(Default)]
pub(crate) struct Tails {
    pub movies: Vec<usize>,
    pub archives: Vec<Archive>,
    pub images: Vec<usize>,
    pub locals: Vec<Local>,
    /// Block-aligned AVI headers and `idx1` chunks.
    pub riffs: Vec<usize>,
    pub indexes: Vec<usize>,
    /// Block-aligned headers of every container with a searchable index.
    pub heads: Vec<usize>,
    pub marks: Marks,
    through: usize,
    locals_sorted: bool,
    finder: Option<AhoCorasick>,
}

pub(crate) struct Archive {
    pub directory: usize,
    pub end: usize,
    pub size: usize,
    /// Length of the end record including its comment.
    pub tail: usize,
    pub name_crc: Option<u32>,
}

pub(crate) struct Local {
    pub at: usize,
    pub name_crc: u32,
}

impl Tails {
    pub fn record(&mut self, offset: usize, bytes: &[u8], length: usize) {
        // A resumed scan starts beyond the first window. Wait for `extend`,
        // which reads everything in order, instead of leaving a hole.
        if offset != self.through {
            return;
        }
        self.through = offset + length;
        for i in (0..length).step_by(BLOCK) {
            let avi = bytes[i..].starts_with(b"RIFF") && bytes.get(i + 8..i + 12) == Some(b"AVI ");
            if (avi || bytes.get(i + 4..i + 8) == Some(b"ftyp")) && self.heads.len() < MAX_MARKERS {
                self.heads.push(offset + i);
            }
            if avi && self.riffs.len() < MAX_MARKERS {
                self.riffs.push(offset + i);
            }
        }
        let finder = match self.finder.take() {
            Some(finder) => finder,
            // Leftmost matching enables the vectorized search. No pattern
            // overlaps another, so it finds the same positions.
            None => match AhoCorasick::builder()
                .match_kind(MatchKind::LeftmostFirst)
                .build(PATTERNS)
            {
                Ok(finder) => finder,
                Err(_) => return,
            },
        };
        for m in finder.find_iter(bytes) {
            let i = m.start();
            // A PNG length may start in the previous window. Consume its
            // marker here while both the length and tag are available.
            if i >= length + 4 {
                break;
            }
            if i >= length && !matches!(m.pattern().as_usize(), 1 | 6) {
                continue;
            }

            let at = offset + i;
            match m.pattern().as_usize() {
                0 if at >= 4 && self.movies.len() <= MAX_MARKERS => self.movies.push(at - 4),
                1 if i >= 4 && bytes[i - 4..i] == [0; 4] => {
                    let start = at - 4;
                    if self.images.len() <= MAX_MARKERS {
                        self.images.push(start + END.len());
                    }
                    self.marks.chunk(start, &bytes[i - 4..]);
                }
                2 => self.archive(offset, bytes, i),
                3 if self.locals.len() < MAX_LOCALS => {
                    let n = u16le(bytes, i + 26);
                    if let Some(name) = bytes.get(i + 30..i + 30 + n).filter(|_| n > 0) {
                        self.locals.push(Local {
                            at,
                            name_crc: crc32fast::hash(name),
                        });
                    }
                }
                4 if self.indexes.len() < MAX_MARKERS => self.indexes.push(at),
                5 => self.marks.page(at, &bytes[i..]),
                // The length before a chunk in the first bytes of a window was
                // part of the previous one.
                6 if i >= 4 => self.marks.chunk(at - 4, &bytes[i - 4..]),
                _ => (),
            }
        }
        self.finder = Some(finder);
    }

    fn archive(&mut self, offset: usize, bytes: &[u8], i: usize) {
        if self.archives.len() > MAX_MARKERS
            || i + 22 > bytes.len()
            || le(bytes, i + 4) != 0
            || u16le(bytes, i + 10) == 0
        {
            return;
        }
        let size = le(bytes, i + 12) + le(bytes, i + 16);
        let tail = 22 + u16le(bytes, i + 20);
        let Some(directory) = (offset + i).checked_sub(le(bytes, i + 12)) else {
            return;
        };
        if size + tail > BLOCK
            && size + tail <= MAX_ARCHIVE
            && size % BLOCK == (offset + i) % BLOCK
            && le(bytes, i + 12) >= 46
        {
            // Filter by the first member while the directory is in memory.
            // Cross-window directories are checked on demand.
            let name_crc = directory.checked_sub(offset).and_then(|at| {
                let n = u16le(bytes, at + 28);
                bytes.get(at + 46..at + 46 + n).map(crc32fast::hash)
            });
            self.archives.push(Archive {
                directory,
                end: offset + i + tail,
                size: size + tail,
                tail,
                name_crc,
            });
        }
    }

    pub fn movies_truncated(&self) -> bool {
        self.movies.len() > MAX_MARKERS
    }

    pub fn truncated(&self, image: bool) -> bool {
        if image {
            self.images.len() > MAX_MARKERS
        } else {
            self.archives.len() > MAX_MARKERS
        }
    }

    pub fn extend(
        &mut self,
        src: &Source,
        until: usize,
        sparse: bool,
        budget: &mut usize,
    ) -> io::Result<bool> {
        if !sparse && until.saturating_sub(self.through) > *budget {
            return Ok(false);
        }
        let mut buf = Vec::new();
        let start = self.through;
        while self.through < until {
            if sparse {
                let next = carve::next_data(src, self.through, until);
                if next == until {
                    self.through = until;
                    VideoPhase::Index.report(src, until - start, until - start)?;
                    break;
                }
                self.through = next / BLOCK * BLOCK;
            }
            let length = (until - self.through).min(4 * MIB);
            let n = (length + LOOKAHEAD).min(src.size - self.through);
            *budget = budget.saturating_sub(length);
            if *budget == 0 {
                return Ok(false);
            }
            src.salvage_into(self.through, n, &mut buf)?;
            self.record(self.through, &buf, length);
            VideoPhase::Index.report(src, self.through - start, until - start)?;
        }
        if !self.locals_sorted {
            self.locals
                .sort_unstable_by_key(|v| (v.name_crc, v.at % BLOCK, v.at));
            self.locals_sorted = true;
        }
        Ok(true)
    }
}
