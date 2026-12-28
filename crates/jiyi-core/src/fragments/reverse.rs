//! Two runs with the tail physically before the header. A split must cross
//! checked payload, never merely connect independent, self-contained records.
use super::*;

// A final IDAT beginning in the first block gives a possible exact file size.
// The full decode below also checks the preceding chunks and final IEND.
fn png_payload(head: &[u8]) -> Option<(usize, usize)> {
    let mut pos = 8;
    while pos + 8 <= head.len() {
        let end = pos + 8 + be(head, pos);
        if end > BLOCK && &head[pos + 4..pos + 8] == b"IDAT" && end + 16 <= WINDOW {
            return Some((pos + 8, end));
        }
        pos = end + 4;
    }
    None
}

// Only call after archive() has verified all central and local records.
fn crosses_member(data: &[u8], split: usize) -> bool {
    let Some(end) = memchr::memmem::rfind(data, b"PK\x05\x06") else {
        return false;
    };
    let mut pos = le(data, end + 16);
    while pos < end {
        let local = le(data, pos + 42);
        let body = local + 30 + u16le(data, local + 26) + u16le(data, local + 28);
        if body < split && split < body + le(data, pos + 20) {
            return true;
        }
        pos += 46 + u16le(data, pos + 28) + u16le(data, pos + 30) + u16le(data, pos + 32);
    }
    false
}

fn compatible(head: &[u8], central: &[u8]) -> bool {
    let name = u16le(head, 26);
    central.starts_with(b"PK\x01\x02")
        && le(central, 42) == 0
        && head[6..10] == central[8..12]
        && (u16le(head, 6) & 8 != 0 || head[14..26] == central[16..28])
        && name == u16le(central, 28)
        && head[30..30 + name] == central[46..46 + name]
}

struct Search<'a> {
    src: &'a Source,
    start: usize,
    image: Option<(usize, usize)>,
    found: Option<Join>,
    remaining: usize,
}

impl Search<'_> {
    fn charge(&mut self, n: usize) -> bool {
        self.remaining = self.remaining.saturating_sub(n);
        self.remaining > 0
    }

    fn attempt(&mut self, end: usize, size: usize) -> io::Result<bool> {
        let first = BLOCK.max(size.saturating_sub(end).next_multiple_of(BLOCK));
        let last = (size - 1).min(self.src.size - self.start) / BLOCK * BLOCK;
        if first > last || end > self.start || !self.charge(size * 2) {
            return Ok(self.remaining != 0);
        }
        let mut data = self
            .src
            .salvage(self.start, size.min(self.src.size - self.start))?;
        let intact = if self.image.is_some() {
            carve::png(&data).is_some()
        } else {
            carve::zip(&data).is_some()
        };
        if intact {
            return Ok(false);
        }
        let tail = self.src.salvage(end - (size - first), size - first)?;
        data.resize(size, 0);
        let mut previous = size;
        for split in (first..last + 1).step_by(BLOCK).rev() {
            data[split..previous].copy_from_slice(&tail[split - first..previous - first]);
            previous = split;
            if !self.charge(size) {
                return Ok(false);
            }
            let (kind, proof) = if let Some((body, stop)) = self.image {
                if split <= body
                    || split >= stop
                    || assessment::png(&data, &mut self.remaining).0 != "ok"
                {
                    continue;
                }
                (
                    "png".to_owned(),
                    "反向拼接，跨段 IDAT 的 CRC、解压和像素行检查通过",
                )
            } else {
                let Ok(kind) = assessment::archive(&data, "", &mut self.remaining) else {
                    continue;
                };
                if !crosses_member(&data, split) {
                    continue;
                }
                (
                    kind,
                    "反向拼接，中央目录、跨段成员和全部条目解压及 CRC 通过",
                )
            };
            if self.found.is_some() {
                return Ok(false);
            }
            self.found = Some(Join {
                kind,
                proof,
                grade: "B",
                uncertain: Vec::new(),
                ranges: vec![(self.start, split), (end - (size - split), size - split)],
            });
        }
        Ok(self.remaining != 0)
    }

    fn locate(&mut self, head: &[u8], tails: &tails::Tails) -> io::Result<bool> {
        if let Some((_, stop)) = self.image {
            let size = stop + 16;
            for &end in &tails.images {
                if !self.charge(32) {
                    return Ok(false);
                }
                if end <= self.start && end % BLOCK == size % BLOCK && !self.attempt(end, size)? {
                    return Ok(false);
                }
            }
        } else {
            let name = u16le(head, 26);
            if name == 0 || 30 + name > head.len() || u16le(head, 6) & 1 != 0 {
                return Ok(false);
            }
            let name_crc = crc32fast::hash(&head[30..30 + name]);
            for item in &tails.archives {
                if !self.charge(32) {
                    return Ok(false);
                }
                if item.end > self.start
                    || item.size > WINDOW
                    || item.directory + 46 + name > item.end
                    || item.name_crc.is_some_and(|key| key != name_crc)
                {
                    continue;
                }
                if !self.charge(BLOCK) {
                    return Ok(false);
                }
                let central = self.src.salvage(item.directory, 46 + name)?;
                if compatible(head, &central) && !self.attempt(item.end, item.size)? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

pub(super) fn recover(
    src: &Source,
    start: usize,
    head: &[u8],
    tails: &tails::Tails,
    budget: &mut usize,
) -> io::Result<Option<Join>> {
    if start == 0 || *budget == 0 {
        return Ok(None);
    }
    let image = if head.starts_with(PNG) {
        let Some(payload) = png_payload(head) else {
            return Ok(None);
        };
        Some(payload)
    } else {
        None
    };
    let allowance = (*budget).min(256 * MIB);
    let mut search = Search {
        src,
        start,
        image,
        found: None,
        remaining: allowance,
    };
    let complete = search.locate(head, tails)?;
    *budget -= allowance - search.remaining;
    Ok(if complete { search.found } else { None })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write;

    fn check(file: &[u8], kind: &str) {
        let start = 8 * BLOCK;
        let mut disk = vec![0; start + BLOCK];
        disk[start..].copy_from_slice(&file[..BLOCK]);
        disk[..file.len() - BLOCK].copy_from_slice(&file[BLOCK..]);
        let run = |data: &[u8], mut budget| {
            let src = Source::fixture(data);
            let mut tails = tails::Tails::default();
            tails.extend(&src, start, false, &mut budget).unwrap();
            recover(&src, start, &data[start..], &tails, &mut budget).unwrap()
        };
        let join = run(&disk, MIB).unwrap();
        assert_eq!(join.kind, kind);
        assert_eq!(join.ranges, [(start, BLOCK), (0, file.len() - BLOCK)]);
        assert!(run(&disk, BLOCK).is_none());
        disk[42] ^= 1;
        assert!(run(&disk, MIB).is_none());
        disk[42] ^= 1;
        disk.copy_within(..file.len() - BLOCK, 4 * BLOCK);
        assert!(run(&disk, MIB).is_none());
    }

    #[test]
    fn reversed_png_requires_one_decodable_idat() {
        let chunk = |kind: &[u8], payload: &[u8]| {
            let data = [kind, payload].concat();
            [
                &(payload.len() as u32).to_be_bytes()[..],
                &data,
                &crc32fast::hash(&data).to_be_bytes(),
            ]
            .concat()
        };
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::none());
        encoder.write_all(&[0; 8193]).unwrap();
        let ihdr = chunk(b"IHDR", &[0, 0, 32, 0, 0, 0, 0, 1, 8, 0, 0, 0, 0]);
        let idat = chunk(b"IDAT", &encoder.finish().unwrap());
        let file = [PNG, &ihdr, &idat, END].concat();
        check(&file, "png");
    }

    #[test]
    fn reversed_zip_requires_unique_crc_checked_member() {
        let body = vec![13; 2 * BLOCK];
        let mut local = vec![0; 30];
        local[..4].copy_from_slice(b"PK\x03\x04");
        local[14..18].copy_from_slice(&crc32fast::hash(&body).to_le_bytes());
        for i in [18, 22] {
            local[i..i + 4].copy_from_slice(&(body.len() as u32).to_le_bytes());
        }
        local[26] = 1;
        let mut central = vec![0; 46];
        central[..4].copy_from_slice(b"PK\x01\x02");
        central[6..32].copy_from_slice(&local[4..]);
        let mut end = vec![0; 22];
        end[..4].copy_from_slice(b"PK\x05\x06");
        end[8] = 1;
        end[10] = 1;
        end[12] = 47;
        end[16..20].copy_from_slice(&((31 + body.len()) as u32).to_le_bytes());
        let file = [&local[..], b"x", &body, &central, b"x", &end].concat();
        check(&file, "zip");
    }
}
