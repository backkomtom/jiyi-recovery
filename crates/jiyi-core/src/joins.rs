//! Use ZIP central-directory offsets as independent anchors. A displacement
//! change brackets a gap in a member. Reject ambiguous placements and check
//! every recovered member before offering a result.
use super::*;
use crc32fast::Hasher;
use fragments::{Join, BLOCK};
use std::collections::BTreeMap;
struct Entry {
    at: usize,
    body: usize,
    n: usize,
    expanded: usize,
    crc: u32,
    method: usize,
    shift: usize,
}
fn stored_split(data: &[u8], e: &Entry, gap: usize, first: usize, last: usize) -> Option<usize> {
    let mut prefix = Hasher::new();
    let mut suffix = Hasher::new();
    let mut tails = vec![];
    suffix.update(&data[last + gap..e.body + e.n + gap]);
    for p in (first..last + 1).step_by(BLOCK).rev() {
        tails.push(suffix.clone());
        if p > first {
            let mut piece = Hasher::new();
            piece.update(&data[p + gap - BLOCK..p + gap]);
            piece.combine(&suffix);
            suffix = piece;
        }
    }
    let mut found = None;
    let mut pos = e.body;
    for (p, tail) in (first..=last).step_by(BLOCK).zip(tails.iter().rev()) {
        prefix.update(&data[pos..p]);
        pos = p;
        let mut joined = prefix.clone();
        joined.combine(tail);
        if joined.finalize() == e.crc {
            if let Some(prev) = found {
                if data[prev..p] != data[prev + gap..p + gap] {
                    return None;
                }
            }
            found = Some(p);
        }
    }
    found
}
fn deflate_split(
    data: &[u8],
    e: &Entry,
    gap: usize,
    first: usize,
    last: usize,
    budget: &mut usize,
) -> Option<usize> {
    use flate2::bufread::DeflateDecoder;
    let mut decisions = vec![];
    // Test likely discontinuities first. A hint alone is never evidence.
    for p in (first..=last).step_by(BLOCK) {
        if data[p..p + 64].iter().all(|v| *v == data[p]) && (p == first || data[p - 1] != data[p]) {
            decisions.push(p)
        }
    }
    let mut probe = DeflateDecoder::new(&data[e.body..e.body + e.n]);
    let _ = io::copy(
        &mut probe.by_ref().take(e.expanded as u64 + 1),
        &mut io::sink(),
    );
    let stop = ((e.body + probe.total_in() as usize) / BLOCK * BLOCK).clamp(first, last);
    decisions.extend((first..stop + 1).step_by(BLOCK).rev());
    for split in decisions {
        *budget = budget.saturating_sub(e.n + e.expanded);
        if *budget == 0 {
            return None;
        }
        let input = io::Cursor::new(&data[e.body..split])
            .chain(io::Cursor::new(&data[split + gap..e.body + e.n + gap]));
        let mut decoder = DeflateDecoder::new(input);
        let mut hash = Hasher::new();
        let mut bytes = [0; 65536];
        while let Ok(n) = decoder.read(&mut bytes) {
            if n == 0 {
                if decoder.total_out() == e.expanded as u64
                    && decoder.total_in() == e.n as u64
                    && hash.finalize() == e.crc
                {
                    return Some(split);
                }
                break;
            }
            if decoder.total_out() > e.expanded as u64 {
                break;
            }
            hash.update(&bytes[..n]);
        }
    }
    None
}
fn reconstruct(data: &[u8], end: usize, budget: &mut usize) -> Option<Join> {
    let directory = le(data, end + 16);
    let length = le(data, end + 12);
    let displacement = end.checked_sub(directory + length)?;
    let count = u16le(data, end + 10);
    let finish = end + 22 + u16le(data, end + 20);
    if displacement == 0
        || !displacement.is_multiple_of(BLOCK)
        || !(1..=2048).contains(&count)
        || length > 2 * MIB
        || finish > data.len()
    {
        return None;
    }
    let mut headers = BTreeMap::new();
    for p in memchr::memmem::find_iter(&data[..end - length], b"PK\x03\x04").take(4096) {
        let n = u16le(data, p + 26);
        if n == 0 || n > 4096 {
            continue;
        }
        let name = data.get(p + 30..p + 30 + n)?;
        headers
            .entry((p % BLOCK, name))
            .or_insert_with(Vec::new)
            .push(p);
    }
    let mut entries = vec![];
    let mut at = end - length;
    for _ in 0..count {
        if at + 46 > end || le(data, at) != 0x02014b50 || u16le(data, at + 8) & 1 != 0 {
            return None;
        }
        let start = le(data, at + 42);
        let nl = u16le(data, at + 28);
        let name = data.get(at + 46..at + 46 + nl)?;
        let positions = headers.get(&(start % BLOCK, name))?;
        let mut possible = positions
            .iter()
            .filter(|&&p| p >= start && p <= start + displacement);
        let &local = possible.next()?;
        if possible.next().is_some() {
            return None;
        }
        let body = local + 30 + nl + u16le(data, local + 28);
        let n = le(data, at + 20);
        let expanded = le(data, at + 24);
        if expanded > 96 * MIB || body + n > end - length {
            return None;
        }
        entries.push(Entry {
            at: start,
            body,
            n,
            expanded,
            crc: le(data, at + 16) as u32,
            method: u16le(data, at + 10),
            shift: local - start,
        });
        at += 46 + nl + u16le(data, at + 30) + u16le(data, at + 32);
    }
    entries.sort_by_key(|e| e.at);
    if at != end || entries[0].at != 0 || entries[0].shift != 0 {
        return None;
    }
    let mut ranges = vec![];
    let mut start = 0;
    for (i, e) in entries.iter().enumerate() {
        let (next, shift) = entries
            .get(i + 1)
            .map_or((directory, displacement), |o| (o.at, o.shift));
        let gap = shift.checked_sub(e.shift)?;
        if gap == 0 {
            continue;
        }
        if ranges.len() >= 15 || e.body + e.n > next + e.shift {
            return None;
        }
        let first = e.body.next_multiple_of(BLOCK);
        let last = (e.body + e.n) / BLOCK * BLOCK;
        let cut = if (next + e.shift).is_multiple_of(BLOCK)
            && next + e.shift == e.body + e.n
            && first > last
        {
            next + e.shift
        } else if first > last {
            return None;
        } else {
            match e.method {
                0 if e.n == e.expanded => stored_split(data, e, gap, first, last)?,
                8 => deflate_split(data, e, gap, first, last, budget)?,
                _ => return None,
            }
        };
        if cut <= start {
            return None;
        }
        ranges.push((start, cut - start));
        start = cut + gap;
    }
    if start >= finish {
        return None;
    }
    ranges.push((start, finish - start));
    *budget = budget.saturating_sub(finish - displacement);
    if *budget == 0 {
        return None;
    }
    let mut bytes = Vec::with_capacity(finish - displacement);
    for &(p, n) in &ranges {
        bytes.extend_from_slice(&data[p..p + n]);
    }
    let kind = assessment::archive(&bytes, "", budget).ok()?;
    Some(Join {
        ranges,
        kind,
        proof: "中央目录定位、各成员长度、解压及 CRC 通过",
        grade: "B",
        uncertain: Vec::new(),
    })
}
pub fn archive(data: &[u8], budget: &mut usize) -> Option<Join> {
    for end in memchr::memmem::find_iter(data, b"PK\x05\x06").take(128) {
        if le(data, end + 16) + le(data, end + 12) == end {
            return None;
        }
        *budget = budget.saturating_sub(end);
        if *budget == 0 {
            return None;
        }
        if let Some(j) = reconstruct(data, end, budget) {
            return Some(j);
        }
    }
    None
}
