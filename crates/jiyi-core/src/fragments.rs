//! Forward reconstruction of block-aligned, non-overlapping runs. Never fill
//! an unknown run with synthetic bytes. Bound both search work and expansion.
use super::*;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
pub const BLOCK: usize = 4096;
const WINDOW: usize = 8 * MIB;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const END: &[u8] = b"\x00\x00\x00\x00IEND\xaeB\x60\x82";

pub struct Join {
    pub ranges: Vec<(usize, usize)>,
    pub kind: String,
    pub proof: &'static str,
    pub grade: &'static str,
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

pub fn scan(src: &Source, mut pos: usize) -> Result<()> {
    if pos > src.size || (pos != src.size && !pos.is_multiple_of(BLOCK)) {
        return Err("碎片查找断点无效".into());
    }
    #[cfg(unix)]
    let sparse = src
        .file
        .plain()
        .and_then(|f| f.metadata().ok())
        .is_some_and(|m| m.is_file() && m.blocks().saturating_mul(512) < m.len());
    #[cfg(windows)]
    let sparse = false;
    // 重组窗口的读取/扫描总量按来源规模设上限，避免大量重叠文件头重复读取同一区域
    // 造成放大；正常大小的介质仍保留足够预算。
    let mut budget = (src.size / 4).clamp(1024 * MIB, 16 * 1024 * MIB);
    let mut limited = 0usize;
    while pos < src.size {
        if sparse {
            let next = carve::next_data(src, pos, src.size);
            if next == src.size {
                break;
            }
            pos = next / BLOCK * BLOCK;
        }
        let length = (src.size - pos).min(4 * MIB);
        let part = src.read_data(pos, length)?;
        for (i, block) in part.chunks(BLOCK).enumerate() {
            let image = block.starts_with(PNG);
            let movie = block.get(4..8) == Some(b"ftyp");
            if !image && !movie && !block.starts_with(b"PK\x03\x04") {
                continue;
            }
            let start = pos + i * BLOCK;
            let count = (src.size - start).min(if movie {
                video::WINDOW
            } else if image {
                WINDOW
            } else {
                96 * MIB
            });
            if budget < count {
                limited += 1;
                continue;
            }
            budget -= count;
            let window = src.read_data(start, count)?;
            let allowance = budget.min(640 * MIB);
            let mut left = allowance;
            let found = if movie {
                video::recover(&window, &mut left)
            } else if image {
                search(&window, true, &mut left)
            } else {
                joins::archive(&window, &mut left)
                    .or_else(|| search(&window[..WINDOW.min(window.len())], false, &mut left))
            };
            budget -= allowance - left;
            let Some(mut join) = found else {
                if left == 0 {
                    limited += 1;
                }
                continue;
            };
            let mut gap = 0;
            let mut last = 0;
            for (offset, n) in &mut join.ranges {
                gap += *offset - last;
                last = *offset + *n;
                *offset += start;
            }
            let runs = join.ranges.len();
            src.emit(
                json!({"name":format!("重组_{start:016X}.{}",join.kind),
                "ranges":join.ranges,"time":0,"grade":join.grade,"path_state":"unknown",
                "why":format!("{runs}段碎片重组 · 跳过 {gap} 字节 · {} · 请核对内容",join.proof)})
            )?;
        }
        pos += length;
        src.emit(json!({"position":pos,"fragment_limited":limited}))?;
    }
    if pos < src.size {
        src.emit(json!({"position":src.size,"fragment_limited":limited}))?;
    }
    Ok(())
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
