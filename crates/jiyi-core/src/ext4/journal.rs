//! Read-only JBD2 history. Never replay a transaction onto the source.
use super::*;
use std::collections::VecDeque;

const MAGIC: usize = 0xc03b3998;
const MAX_REFERENCES: usize = 1_000_000;
const DESCRIPTOR: usize = 1;
const COMMIT: usize = 2;
const REVOKE: usize = 5;

// Compare transaction IDs relative to s_sequence, including a 32-bit wrap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Tx {
    order: i32,
    id: u32,
    pub verified: bool,
}
impl std::fmt::Display for Tx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.id.fmt(f)
    }
}
pub(super) type Copies = BTreeMap<usize, Vec<(Tx, usize)>>;

struct Format {
    seed: Option<u32>,
    large: bool,
    v3: bool,
    anchor: u32,
    blocks: usize,
}

fn checksum(seed: u32, bytes: &[u8], at: usize) -> bool {
    let prefix = crc32c(seed, &bytes[..at]);
    crc32c(crc32c(prefix, &[0; 4]), &bytes[at + 4..]) == be(bytes, at) as u32
}

impl Format {
    fn transaction(&self, id: u32) -> Tx {
        Tx {
            order: id.wrapping_sub(self.anchor) as i32,
            id,
            verified: self.seed.is_some(),
        }
    }
    fn control_valid(&self, data: &[u8]) -> bool {
        self.seed.is_none_or(|seed| {
            let at = if be(data, 4) == COMMIT {
                16
            } else {
                data.len() - 4
            };
            checksum(seed, data, at)
        })
    }
    fn data_end(&self, data: &[u8]) -> usize {
        data.len() - if self.seed.is_some() { 4 } else { 0 }
    }
}

struct Tag {
    block: usize,
    flags: usize,
    digest: u32,
}

#[derive(Default)]
struct Pending {
    tags: VecDeque<Tag>,
    copies: Vec<(usize, usize)>,
    revokes: Vec<usize>,
}
impl Pending {
    fn descriptor(&mut self, fmt: &Format, data: &[u8]) -> bool {
        let width = if fmt.v3 {
            16
        } else {
            8 + 4 * usize::from(fmt.large) + 2 * usize::from(fmt.seed.is_some())
        };
        let end = fmt.data_end(data);
        let mut at = 12;
        while at + width <= end {
            let block = be(data, at) + if fmt.large { be(data, at + 8) << 32 } else { 0 };
            let flags = be(data, at + 4) & 65535;
            let digest = if fmt.v3 {
                be(data, at + 12)
            } else {
                be(data, at + 4) >> 16
            };
            at += width;
            if flags & 2 == 0 {
                at += 16;
            }
            if block >= fmt.blocks || flags & !15 != 0 || at > end {
                return false;
            }
            if flags & 4 == 0 {
                self.tags.push_back(Tag {
                    block,
                    flags,
                    digest: digest as u32,
                });
            }
            if flags & 8 != 0 {
                return true;
            }
        }
        false
    }
    fn revoke(&mut self, fmt: &Format, data: &[u8]) -> bool {
        let width = if fmt.large { 8 } else { 4 };
        let end = be(data, 12);
        if end < 16 || end > fmt.data_end(data) || !(end - 16).is_multiple_of(width) {
            return false;
        }
        for at in (16..end).step_by(width) {
            let id = if fmt.large {
                (be(data, at) << 32) | be(data, at + 4)
            } else {
                be(data, at)
            };
            if id >= fmt.blocks {
                return false;
            }
            self.revokes.push(id);
        }
        true
    }
    fn data(&mut self, fmt: &Format, tx: Tx, tag: Tag, data: &[u8], pos: usize) -> bool {
        if let Some(seed) = fmt.seed {
            let mut digest = crc32c(crc32c(seed, &tx.id.to_be_bytes()), data);
            if !fmt.v3 {
                digest &= 65535;
            }
            if digest != tag.digest {
                return false;
            }
        }
        // Escaped data needs its initial JBD2 magic restored. It cannot be
        // treated as an unmodified inode or directory block at this offset.
        if tag.flags & 1 == 0 {
            self.copies.push((tag.block, pos));
        }
        true
    }
}

// The journal may span many non-contiguous extents. Read runs in bounded
// chunks, and use the original physical offset to revisit a selected copy.
struct Reader<'a> {
    fs: &'a Fs<'a>,
    positions: Vec<usize>,
    start: usize,
    cache: Vec<u8>,
}
impl Reader<'_> {
    fn block(&mut self, index: usize) -> Option<&[u8]> {
        let pos = self.positions[index];
        let bs = self.fs.bs;
        if pos < self.start || pos + bs > self.start + self.cache.len() {
            let mut size = bs;
            for &next in &self.positions[index + 1..] {
                if size >= MIB || next != pos + size {
                    break;
                }
                size += bs;
            }
            self.cache = self.fs.src.read(pos, size).ok()?;
            self.start = pos;
        }
        let offset = pos - self.start;
        Some(&self.cache[offset..offset + bs])
    }
    fn history(&mut self, first: usize, fmt: &Format) -> Option<Copies> {
        let end = self.positions.len();
        // Begin immediately after a commit so a transaction crossing the
        // physical end of the ring is consumed once, in its original order.
        let boundary = (first..end).find(|&i| {
            self.block(i)
                .is_some_and(|b| be(b, 0) == MAGIC && be(b, 4) == COMMIT && fmt.control_valid(b))
        })?;
        let mut copies = Copies::new();
        let mut revoked = HashMap::<usize, Tx>::new();
        let mut transaction = None;
        let mut pending = Pending::default();
        let mut valid = false;
        let mut count = 0;
        for i in (boundary + 1..end).chain(first..=boundary) {
            let pos = self.positions[i];
            let data = self.block(i)?;
            if let Some(tag) = pending.tags.pop_front() {
                valid &= pending.data(fmt, transaction?, tag, data, pos);
                continue;
            }
            if be(data, 0) != MAGIC {
                valid = false;
                continue;
            }
            let tx = fmt.transaction(be(data, 8) as u32);
            let kind = be(data, 4);
            if transaction != Some(tx) {
                transaction = Some(tx);
                pending = Pending::default();
                valid = matches!(kind, DESCRIPTOR | REVOKE);
            }
            if !valid || !fmt.control_valid(data) {
                valid = false;
                continue;
            }
            match kind {
                DESCRIPTOR => valid = pending.descriptor(fmt, data),
                REVOKE => valid = pending.revoke(fmt, data),
                COMMIT => {
                    for (block, offset) in pending.copies.drain(..) {
                        copies.entry(block).or_default().push((tx, offset));
                        count += 1;
                    }
                    for id in pending.revokes.drain(..) {
                        revoked
                            .entry(id)
                            .and_modify(|s| *s = (*s).max(tx))
                            .or_insert(tx);
                    }
                    valid = false;
                }
                _ => valid = false,
            }
            if count + revoked.len() + pending.copies.len() + pending.revokes.len() > MAX_REFERENCES
            {
                return None;
            }
        }
        copies.retain(|block, versions| {
            if let Some(cutoff) = revoked.get(block) {
                versions.retain(|(seq, _)| seq > cutoff);
            }
            versions.sort_unstable_by(|a, b| b.cmp(a));
            !versions.is_empty()
        });
        Some(copies)
    }
}

impl Fs<'_> {
    pub(super) fn journal_copies(&self) -> Option<Copies> {
        if self.journal == 0 {
            return None;
        }
        let inode = self.inode(self.journal)?;
        if !self.valid_inode(self.journal, &inode) {
            return None;
        }
        let extents = self.ranges(&inode)?;
        let sb = self.src.read(extents.first()?.0, 1024).ok()?;
        if be(&sb, 0) != MAGIC || !matches!(be(&sb, 4), 3 | 4) || be(&sb, 12) != self.bs {
            return None;
        }
        let flags = be(&sb, 40);
        let checksummed = flags & 24 != 0;
        if flags & !63 != 0
            || flags & 24 == 24
            || be(&sb, 36) & 1 != 0
            || checksummed && (sb[80] != 4 || !checksum(!0, &sb, 252))
        {
            return None;
        }
        let first = be(&sb, 20);
        let mut end = be(&sb, 16);
        if flags & 32 != 0 {
            let fast = be(&sb, 84);
            end = end.checked_sub(if fast == 0 { 256 } else { fast })?;
        }
        if first == 0 || first >= end || end > 4_194_304 {
            return None;
        }
        let positions: Vec<_> = extents
            .iter()
            .flat_map(|&(p, n)| (p..p + n).step_by(self.bs))
            .take(end)
            .collect();
        if positions.len() != end {
            return None;
        }
        let fmt = Format {
            seed: checksummed.then(|| crc32c(!0, &sb[48..64])),
            large: flags & 2 != 0,
            v3: flags & 16 != 0,
            anchor: be(&sb, 24) as u32,
            blocks: self.total,
        };
        Reader {
            fs: self,
            positions,
            start: 0,
            cache: vec![],
        }
        .history(first, &fmt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sequence_order_survives_rollover() {
        let format = Format {
            seed: None,
            anchor: 1,
            blocks: 32,
            v3: false,
            large: false,
        };
        assert!(format.transaction(0) > format.transaction(u32::MAX));
        assert!(format.transaction(1) > format.transaction(0));
    }
}
