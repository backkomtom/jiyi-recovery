//! Format-independent reassembly of files whose fragments lie in any order.
//!
//! A format supplies records with known logical positions (`Records`). One
//! shared pass over the source finds where those records are stored
//! (`Catalog`). The solver then joins the runs, decides where each cut can lie,
//! and keeps every distinct result it cannot rule out (`solve`).
//!
//! Nothing here writes or fills in data. A join is only a list of source ranges.
use super::*;
use fragments::{Join, VideoPhase, BLOCK};
use video::VideoData;

pub(crate) mod catalog;
pub(crate) mod chain;
pub(crate) mod jpeg;
pub(crate) mod occupancy;
pub(crate) mod package;
pub(crate) mod records;
pub(crate) mod solve;
pub(crate) mod volume;

pub(crate) type Span = (usize, usize);
/// Below the 16385 ranges and 1 MiB request accepted by assessment and export.
pub(crate) const MAX_FRAGMENTS: usize = 4096;

const LINE: usize = 64 * 1024;
const LINES: usize = 64;

struct Line {
    offset: usize,
    used: u64,
    data: Vec<u8>,
}

/// Bounded random access. Comparing two placements alternates between distant
/// offsets, so a few cache lines avoid rereading the same windows.
pub(crate) struct Reader<'a> {
    pub src: &'a Source,
    base: usize,
    lines: Vec<Line>,
    clock: u64,
    scratch: Vec<u8>,
    pub remaining: &'a mut usize,
    pub error: Option<io::Error>,
}

impl<'a> Reader<'a> {
    pub fn new(src: &'a Source, base: usize, remaining: &'a mut usize) -> Self {
        Self {
            src,
            base,
            lines: Vec::new(),
            clock: 0,
            scratch: Vec::new(),
            remaining,
            error: None,
        }
    }

    /// Bytes `len` at `pos` of a mapping, or `Some(None)` outside the source.
    pub fn collect(&mut self, pieces: &[Piece], pos: usize, len: usize) -> Option<Option<Vec<u8>>> {
        let mut out = vec![0; len];
        Some(fetch(self, pieces, pos, &mut out)?.then_some(out))
    }

    /// Like `collect`, with zeros in place of bytes outside the source. Only for
    /// trying cuts: a checksum decides, and `ranges` rejects such positions.
    pub fn padded(&mut self, shift: isize, pos: usize, len: usize) -> Option<Vec<u8>> {
        let mut out = vec![0; len];
        let size = self.size() as isize;
        let from = (-(pos as isize + shift)).clamp(0, len as isize) as usize;
        let to = (size - (pos as isize + shift)).clamp(from as isize, len as isize) as usize;
        if from < to {
            fetch(self, &[(0, shift)], pos + from, &mut out[from..to])?;
        }
        Some(out)
    }

    pub fn progress(&mut self, phase: VideoPhase, done: usize, total: usize) -> Option<()> {
        match phase.report(self.src, done, total) {
            Ok(()) => Some(()),
            Err(error) => {
                self.error = Some(error);
                None
            }
        }
    }

    fn charge(&mut self, count: usize) -> Option<()> {
        *self.remaining = self.remaining.saturating_sub(count);
        (*self.remaining > 0).then_some(())
    }

    fn line(&mut self, offset: usize) -> Option<usize> {
        self.clock += 1;
        if let Some(i) = self.lines.iter().position(|l| l.offset == offset) {
            self.lines[i].used = self.clock;
            return Some(i);
        }
        let count = LINE.min(self.size() - offset);
        self.charge(count)?;
        let mut data = if self.lines.len() < LINES {
            Vec::new()
        } else {
            let oldest = (0..LINES).min_by_key(|&i| self.lines[i].used)?;
            self.lines.swap_remove(oldest).data
        };
        if let Err(error) = self.src.salvage_into(self.base + offset, count, &mut data) {
            self.error = Some(error);
            return None;
        }
        self.lines.push(Line {
            offset,
            used: self.clock,
            data,
        });
        Some(self.lines.len() - 1)
    }
}

impl VideoData for Reader<'_> {
    fn size(&self) -> usize {
        self.src.size - self.base
    }

    fn read(&mut self, start: usize, len: usize) -> Option<&[u8]> {
        let end = start.checked_add(len)?;
        if end > self.size() || len > 128 * MIB || self.error.is_some() {
            return None;
        }
        let offset = start / LINE * LINE;
        if end <= offset + LINE {
            let line = self.line(offset)?;
            return self.lines[line].data.get(start - offset..end - offset);
        }
        if len <= LINE {
            // At most two lines. Keep both cached for the next small read.
            let split = offset + LINE;
            let line = self.line(offset)?;
            let mut joined = std::mem::take(&mut self.scratch);
            joined.clear();
            joined.extend_from_slice(self.lines[line].data.get(start - offset..)?);
            let line = self.line(split)?;
            joined.extend_from_slice(self.lines[line].data.get(..end - split)?);
            self.scratch = joined;
            return Some(&self.scratch);
        }
        self.charge(len)?;
        let mut scratch = std::mem::take(&mut self.scratch);
        let result = self.src.salvage_into(self.base + start, len, &mut scratch);
        self.scratch = scratch;
        if let Err(error) = result {
            self.error = Some(error);
            return None;
        }
        Some(&self.scratch)
    }
}

/// Logical pieces in file order: each starts at `.0` and lies at `logical + .1`.
pub(crate) type Piece = (usize, isize);

/// Copy logical bytes through a piecewise mapping. `Some(false)` means that the
/// mapping leaves the source, `None` that a budget or the device ended the read.
pub(crate) fn fetch(
    data: &mut impl VideoData,
    pieces: &[Piece],
    pos: usize,
    buf: &mut [u8],
) -> Option<bool> {
    let mut i = pieces.partition_point(|p| p.0 <= pos).saturating_sub(1);
    let mut done = 0;
    while done < buf.len() {
        let at = pos + done;
        while pieces.get(i + 1).is_some_and(|p| p.0 <= at) {
            i += 1;
        }
        let stop = pieces.get(i + 1).map_or(usize::MAX, |p| p.0);
        let n = (buf.len() - done).min(stop - at);
        let Some(physical) = at.checked_add_signed(pieces[i].1) else {
            return Some(false);
        };
        if physical.checked_add(n).is_none_or(|end| end > data.size()) {
            return Some(false);
        }
        buf[done..done + n].copy_from_slice(data.read(physical, n)?);
        done += n;
    }
    Some(true)
}

/// Turn a mapping into export ranges. Reject reuse of any source byte and
/// anything beyond the end of the source.
pub(crate) fn ranges(pieces: &[Piece], size: usize, limit: usize) -> Option<Vec<Span>> {
    let mut out: Vec<Span> = Vec::new();
    for (i, &(start, shift)) in pieces.iter().enumerate() {
        let end = pieces.get(i + 1).map_or(size, |p| p.0);
        if end <= start {
            return None;
        }
        let at = start.checked_add_signed(shift)?;
        match out.last_mut() {
            Some(last) if last.0 + last.1 == at => last.1 += end - start,
            _ => out.push((at, end - start)),
        }
    }
    let mut order = out.clone();
    order.sort_unstable();
    let inside = order.last().is_some_and(|r| r.0 + r.1 <= limit);
    let distinct = order.windows(2).all(|r| r[0].0 + r[0].1 <= r[1].0);
    (inside && distinct && out.len() <= MAX_FRAGMENTS).then_some(out)
}

/// Blocks that can't belong to an entropy-coded payload, whatever its content:
/// constant fill and plain text. The chance of either in coded data is negligible.
pub(crate) fn implausible(block: &[u8]) -> bool {
    if block.len() < 512 {
        return false;
    }
    uniform(block)
        || block
            .iter()
            .all(|&b| matches!(b, 0x20..=0x7e | b'\t' | b'\r' | b'\n'))
}

pub(crate) fn uniform(block: &[u8]) -> bool {
    !block.is_empty() && block[..block.len() - 1] == block[1..]
}

#[cfg(test)]
mod tests;
