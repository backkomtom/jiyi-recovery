//! ZIP containers, including Office documents, with members in any physical
//! order. The central directory predicts each local header. The CRC of the
//! member lying across a cut decides where the cut is.
use super::*;
use flate2::{Decompress, FlushDecompress, Status};
use fragments::tails::{Archive, Local};
use std::rc::Rc;

const MAX_SIZE: usize = 128 * MIB;
const MAX_PLACES: usize = 16;
const MAX_CUTS: usize = 64;

struct Member {
    at: usize,
    header: Vec<u8>,
    size: usize,
    expanded: usize,
    crc: u32,
    method: usize,
}

struct Place {
    shift: isize,
    /// Logical start of the stored data.
    body: usize,
}

struct Trail {
    parent: Option<Rc<Trail>>,
    piece: Piece,
}

fn members(directory: &[u8], limit: usize) -> Option<Vec<Member>> {
    let mut list = Vec::new();
    let mut p = 0;
    while p < directory.len() {
        let row = directory.get(p..p + 46)?;
        let name = u16le(row, 28);
        if !row.starts_with(b"PK\x01\x02") || u16le(row, 8) & 1 != 0 || name == 0 {
            return None;
        }
        // Fields shared by both headers, in the order of the local one.
        let mut header = b"PK\x03\x04".to_vec();
        header.extend(&row[6..32]);
        header.extend(directory.get(p + 46..p + 46 + name)?);
        let member = Member {
            at: le(row, 42),
            size: le(row, 20),
            expanded: le(row, 24),
            crc: le(row, 16) as u32,
            method: u16le(row, 10),
            header,
        };
        if member.at + member.size > limit || member.expanded > 96 * MIB {
            return None;
        }
        if list.len() >= MAX_FRAGMENTS {
            return None;
        }
        list.push(member);
        p += 46 + name + u16le(row, 30) + u16le(row, 32);
    }
    list.sort_by_key(|m| m.at);
    (p == directory.len() && list.first()?.at == 0 && list.windows(2).all(|m| m[0].at < m[1].at))
        .then_some(list)
}

impl Member {
    // The version field may differ between headers. Sizes and CRC are zero in
    // the local header if a data descriptor follows.
    fn matches(&self, local: &[u8]) -> bool {
        let name = &self.header[30..];
        let sized = u16le(local, 6) & 8 == 0;
        local.len() == 30 + name.len()
            && local.starts_with(b"PK\x03\x04")
            && local[6..10] == self.header[6..10]
            && u16le(local, 26) == name.len()
            && local[30..] == *name
            && (!sized || local[14..26] == self.header[14..26])
    }

    // Consumed input on failure bounds how far the wrong bytes can start.
    fn check(&self, data: &[u8]) -> std::result::Result<(), usize> {
        let mut crc = crc32fast::Hasher::new();
        if self.method == 0 {
            crc.update(data);
            return if self.size == self.expanded && crc.finalize() == self.crc {
                Ok(())
            } else {
                Err(data.len())
            };
        }
        let mut decoder = Decompress::new(false);
        let mut out = vec![0; 64 * 1024];
        loop {
            let (used, made) = (decoder.total_in() as usize, decoder.total_out());
            let status = decoder.decompress(&data[used..], &mut out, FlushDecompress::None);
            let n = (decoder.total_out() - made) as usize;
            crc.update(&out[..n]);
            let used = decoder.total_in() as usize;
            match status {
                Ok(Status::StreamEnd) => {
                    let good = used == data.len()
                        && decoder.total_out() == self.expanded as u64
                        && crc.finalize() == self.crc;
                    return if good { Ok(()) } else { Err(used) };
                }
                Ok(_) if decoder.total_out() > self.expanded as u64 => return Err(used),
                Ok(_) if n == 0 && used == data.len() => return Err(used),
                Ok(_) => (),
                Err(_) => return Err(used),
            }
        }
    }

    // All stored cuts at once: prefix sums from one run, suffix sums from the
    // other. Compressed members are decoded again, newest possible cut first.
    fn cut(&self, a: &[u8], b: &[u8], body: usize, budget: &mut usize) -> Option<usize> {
        let first = body.next_multiple_of(BLOCK);
        let end = body + self.size;
        if first > end {
            return None;
        }
        if self.method == 0 {
            *budget = budget.saturating_sub(self.size / 4);
            let mut suffix = crc32fast::Hasher::new();
            let mut tails = Vec::new();
            let mut stop = end;
            for cut in (first..end + 1).step_by(BLOCK).rev() {
                let mut piece = crc32fast::Hasher::new();
                piece.update(&b[cut - body..stop - body]);
                piece.combine(&suffix);
                suffix = piece;
                stop = cut;
                tails.push(suffix.clone());
            }
            let mut prefix = crc32fast::Hasher::new();
            let mut pos = body;
            for (cut, tail) in (first..=end).step_by(BLOCK).zip(tails.iter().rev()) {
                prefix.update(&a[pos - body..cut - body]);
                pos = cut;
                let mut joined = prefix.clone();
                joined.combine(tail);
                if joined.finalize() == self.crc {
                    return Some(cut);
                }
            }
            return None;
        }
        let Err(used) = self.check(a) else {
            return None;
        };
        let last = (body + used) / BLOCK * BLOCK;
        let mut data = a.to_vec();
        let mut stop = end;
        for (i, cut) in (first..last.min(end) + 1).step_by(BLOCK).rev().enumerate() {
            data[cut - body..stop - body].copy_from_slice(&b[cut - body..stop - body]);
            stop = cut;
            let result = self.check(&data);
            // Wrong data usually stops the decoder early. Charge what it read.
            let used = result.err().unwrap_or(self.size);
            *budget = budget.saturating_sub(used * (1 + self.expanded / self.size.max(1)));
            if *budget == 0 || i >= MAX_CUTS {
                return None;
            }
            if result.is_ok() {
                return Some(cut);
            }
        }
        None
    }
}

struct Search<'a, 'b> {
    reader: &'a mut Reader<'b>,
    base: usize,
    locals: &'a [Local],
}

impl Search<'_, '_> {
    fn bytes(&mut self, pos: usize, len: usize, shift: isize) -> Option<Option<Vec<u8>>> {
        self.reader.collect(&[(0, shift)], pos, len)
    }

    fn place(&mut self, member: &Member, at: usize) -> Option<Option<Place>> {
        let shift = at as isize - member.at as isize;
        let Some(local) = self.bytes(member.at, member.header.len(), shift)? else {
            return Some(None);
        };
        Some(member.matches(&local).then(|| Place {
            shift,
            body: member.at + local.len() + u16le(&local, 28),
        }))
    }

    fn join(&mut self, archive: &Archive) -> Option<Option<Join>> {
        let end = self
            .reader
            .read(archive.end - archive.tail, archive.tail)?
            .to_vec();
        let (length, start) = (le(&end, 12), le(&end, 16));
        if length > 2 * MIB || archive.size > MAX_SIZE {
            return Some(None);
        }
        let directory = self.reader.read(archive.directory, length)?.to_vec();
        let Some(members) = members(&directory, start) else {
            return Some(None);
        };
        // Members that start in the first block share its run with the header.
        // Common first members, such as Office content types, match many files.
        for member in members[1..]
            .iter()
            .take_while(|m| m.at + m.header.len() <= BLOCK)
        {
            if self.place(member, self.base + member.at)?.is_none() {
                return Some(None);
            }
        }
        // The best trail per place of the current member. CRCs already fix the
        // content, so among equal results only the number of cuts matters.
        let Some(place) = self.place(&members[0], self.base)? else {
            return Some(None);
        };
        let mut current = vec![(
            place,
            0usize,
            Rc::new(Trail {
                parent: None,
                piece: (0, self.base as isize),
            }),
        )];
        for (i, member) in members.iter().enumerate() {
            let next_at = members.get(i + 1).map_or(start, |m| m.at);
            let mut places = Vec::new();
            if let Some(next) = members.get(i + 1) {
                let name = crc32fast::hash(&next.header[30..]);
                let key = (name, next.at % BLOCK);
                let first = self
                    .locals
                    .partition_point(|v| (v.name_crc, v.at % BLOCK) < key);
                for local in &self.locals[first..] {
                    if (local.name_crc, local.at % BLOCK) != key {
                        break;
                    }
                    if let Some(place) = self.place(next, local.at)? {
                        places.push(place);
                    }
                    if places.len() == MAX_PLACES {
                        break;
                    }
                }
            } else {
                places.push(Place {
                    shift: archive.directory as isize - start as isize,
                    body: start,
                });
            }
            let mut next: Vec<(Place, usize, Rc<Trail>)> = Vec::new();
            // A repeated member name can have many locations. Do not hold a
            // full copy of a large compressed member for every possible run.
            if member.size.saturating_mul(current.len()) > MAX_SIZE {
                return None;
            }
            let mut cached: Vec<Option<(Vec<u8>, bool)>> = Vec::new();
            cached.resize_with(current.len(), || None);
            for place in places {
                let mut best: Option<(usize, Rc<Trail>)> = None;
                let mut other = None;
                for (k, (from, cost, trail)) in current.iter().enumerate() {
                    if from.body + member.size > next_at || from.shift == isize::MAX {
                        continue;
                    }
                    let jump = usize::from(place.shift != from.shift);
                    if best.as_ref().is_some_and(|b| b.0 <= cost + jump) {
                        continue;
                    }
                    if cached[k].is_none() {
                        let data = self.reader.padded(from.shift, from.body, member.size)?;
                        *self.reader.remaining =
                            self.reader.remaining.saturating_sub(member.expanded);
                        if *self.reader.remaining == 0 {
                            return None;
                        }
                        let good = member.check(&data).is_ok();
                        cached[k] = Some((data, good));
                    }
                    let Some((data, good)) = &cached[k] else {
                        continue;
                    };
                    if jump == 0 {
                        if *good {
                            best = Some((*cost, trail.clone()));
                        }
                        continue;
                    }
                    let cut = if *good {
                        // The member is complete, so the cut follows its data.
                        let cut = (from.body + member.size).next_multiple_of(BLOCK);
                        (cut <= next_at).then_some(cut)
                    } else {
                        if other.is_none() {
                            other =
                                Some(self.reader.padded(place.shift, from.body, member.size)?);
                        }
                        let Some(b) = &other else {
                            continue;
                        };
                        member.cut(data, b, from.body, self.reader.remaining)
                    };
                    if *self.reader.remaining == 0 {
                        return None;
                    }
                    if let Some(cut) = cut.filter(|&c| c > trail.piece.0) {
                        best = Some((
                            cost + 1,
                            Rc::new(Trail {
                                parent: Some(trail.clone()),
                                piece: (cut, place.shift),
                            }),
                        ));
                    }
                }
                if let Some((cost, trail)) = best {
                    next.push((place, cost, trail));
                }
            }
            if next.is_empty() {
                return Some(None);
            }
            current = next;
        }
        let trail = current.pop().map(|c| c.2);
        let mut pieces = Vec::new();
        let mut step = trail.as_deref();
        while let Some(trail) = step {
            pieces.push(trail.piece);
            step = trail.parent.as_deref();
        }
        pieces.reverse();
        let Some(ranges) =
            ranges(&pieces, archive.size, self.reader.size()).filter(|r| r.len() > 1)
        else {
            return Some(None);
        };
        let mut bytes = Vec::with_capacity(archive.size);
        for &(at, n) in &ranges {
            bytes.extend_from_slice(self.reader.read(at, n)?);
        }
        Some(
            assessment::archive(&bytes, "", self.reader.remaining)
                .ok()
                .map(|kind| Join {
                    ranges,
                    kind,
                    proof: "按中央目录在整个来源中定位成员，各成员解压、长度和 CRC 通过",
                    grade: "B",
                    uncertain: Vec::new(),
                }),
        )
    }
}

/// `Err(())` means that a budget ended the search.
pub(crate) fn recover(
    src: &Source,
    base: usize,
    archives: &[Archive],
    locals: &[Local],
    budget: &mut usize,
) -> io::Result<std::result::Result<Option<Join>, ()>> {
    let mut reader = Reader::new(src, 0, budget);
    let mut found: Option<Join> = None;
    let mut stopped = false;
    let head = src.salvage(base, BLOCK.min(src.size - base))?;
    let name = u16le(&head, 26);
    let key = head.get(30..30 + name).map(crc32fast::hash);
    for archive in archives {
        if key.is_none() || archive.name_crc.is_some_and(|k| Some(k) != key) {
            continue;
        }
        let mut search = Search {
            reader: &mut reader,
            base,
            locals,
        };
        match search.join(archive) {
            Some(Some(join)) => {
                // The same header can only belong to one archive. Two complete
                // answers mean a shared first member, so neither is certain.
                if let Some(f) = found.as_ref().filter(|f| f.ranges != join.ranges) {
                    *reader.remaining = reader.remaining.saturating_sub(archive.size * 2);
                    if *reader.remaining == 0 {
                        return Ok(Err(()));
                    }
                    if !same_bytes(src, &f.ranges, &join.ranges)? {
                        return Ok(Ok(None));
                    }
                } else {
                    found = Some(join);
                }
            }
            Some(None) => (),
            None => {
                stopped = true;
                break;
            }
        }
    }
    if let Some(error) = reader.error {
        return Err(error);
    }
    Ok(if stopped { Err(()) } else { Ok(found) })
}

fn same_bytes(src: &Source, a: &[Span], b: &[Span]) -> io::Result<bool> {
    let digest = |ranges: &[Span]| -> io::Result<_> {
        let mut sha = Sha256::new();
        for &(at, n) in ranges {
            for offset in (0..n).step_by(MIB) {
                sha.update(src.salvage(at + offset, MIB.min(n - offset))?);
            }
        }
        Ok(sha.finalize())
    };
    Ok(digest(a)? == digest(b)?)
}
