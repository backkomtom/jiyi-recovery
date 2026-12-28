//! Only finite segments with an intact SeekHead and trailing Cues are
//! eligible. Test every possible single cut, rejecting ambiguous boundaries.
use super::*;

const CLUSTER: usize = 0x1f43b675;
const CUES: usize = 0x1c53bb6b;
const SEGMENT: usize = 0x18538067;

fn number(b: &[u8]) -> Option<usize> {
    (1..=8)
        .contains(&b.len())
        .then(|| b.iter().fold(0, |n, &v| (n << 8) | v as usize))
}

fn header(b: &[u8]) -> Option<(usize, usize, usize)> {
    let width = b.first()?.leading_zeros() as usize + 1;
    if width > 4 {
        return None;
    }
    let id = number(b.get(..width)?)?;
    let (w, size) = carve::ebml_size(&b[width..])?;
    Some((id, width + w, size))
}

fn take<'a>(b: &mut &'a [u8]) -> Option<(usize, &'a [u8])> {
    let (id, offset, size) = header(b)?;
    let body = b.get(offset..offset + size)?;
    *b = &b[offset + size..];
    Some((id, body))
}

fn field(mut b: &[u8], wanted: usize) -> Option<&[u8]> {
    for _ in 0..256 {
        let (id, body) = take(&mut b)?;
        if id == wanted {
            return Some(body);
        }
    }
    None
}

fn checked(body: &[u8]) -> Option<&[u8]> {
    if body.starts_with(&[0xbf]) {
        let rest = body.get(6..)?;
        if body[1] != 0x84 || crc32fast::hash(rest) as usize != le(body, 2) {
            return None;
        }
        return Some(rest);
    }
    Some(body)
}

struct Index {
    kind: String,
    start: usize,
    cues: usize,
    size: usize,
}

impl Index {
    fn read(data: &[u8]) -> Option<Self> {
        let mut rest = data;
        let (0x1a45dfa3, ebml) = take(&mut rest)? else {
            return None;
        };
        let kind = match field(ebml, 0x4282)? {
            b"matroska" => "mkv",
            b"webm" => "webm",
            _ => return None,
        };
        let (SEGMENT, offset, n) = header(rest)? else {
            return None;
        };
        let start = data.len() - rest.len() + offset;
        let size = start + n;
        let mut seek = checked(field(data.get(start..size)?, 0x114d9b74)?)?;
        for _ in 0..256 {
            let (id, entry) = take(&mut seek)?;
            if id == 0x4dbb && number(field(entry, 0x53ab)?)? == CUES {
                let relative = number(field(entry, 0x53ac)?)?;
                if relative >= n {
                    return None;
                }
                return Some(Self {
                    kind: kind.into(),
                    start,
                    cues: start + relative,
                    size,
                });
            }
        }
        None
    }

    // A displacement inside a SimpleBlock moves its following element by
    // exactly the same amount as the Cues. Filter cuts by that independent
    // boundary before allocating and checking an entire movie. We do not
    // infer cuts inside EBML headers or index data.
    fn cuts(&self, data: &[u8], gap: usize) -> Vec<usize> {
        let mut cuts = Vec::new();
        let mut pos = self.start;
        let mut cluster_end = 0;
        for _ in 0..MAX_SAMPLES {
            if pos >= self.cues {
                break;
            }
            let Some((id, offset, n)) = header(&data[pos..self.cues]) else {
                break;
            };
            let next = pos + offset + n;
            if next > self.cues {
                break;
            }
            if pos >= cluster_end {
                if id == CLUSTER {
                    cluster_end = next;
                    pos += offset;
                    continue;
                }
            } else {
                if next > cluster_end {
                    break;
                }
                if id == 0xa3 {
                    let marker = &data[next + gap..];
                    let boundary = if next == cluster_end {
                        matches!(
                            be(marker, 0),
                            CLUSTER | CUES | 0x1254c367 | 0x1941a469 | 0x1043a770
                        ) || marker.first() == Some(&0xec)
                    } else {
                        matches!(marker.first(), Some(0xa3 | 0xec | 0xa7 | 0xab))
                    };
                    if boundary {
                        let first = (pos + offset).next_multiple_of(BLOCK);
                        cuts.extend((first..=next).step_by(BLOCK));
                    }
                }
            }
            pos = next;
        }
        cuts
    }

    fn valid(&self, data: &[u8]) -> Option<()> {
        let mut body = data.get(self.start..self.size)?;
        let mut clusters = Vec::new();
        let mut info = false;
        let mut tracks = false;
        let mut blocks = 0;
        for _ in 0..65536 {
            let pos = self.size - body.len();
            let (id, entry) = take(&mut body)?;
            match id {
                0x1549a966 => info = !checked(entry)?.is_empty(),
                0x1654ae6b => tracks = !field(checked(entry)?, 0xae)?.is_empty(),
                0x114d9b74 | 0x1254c367 | 0x1941a469 | 0x1043a770 | 0xec => (),
                CLUSTER if info && tracks => {
                    let mut cluster = checked(entry)?;
                    let mut timestamp = false;
                    let before = blocks;
                    while !cluster.is_empty() {
                        let (id, elem) = take(&mut cluster)?;
                        match id {
                            0xe7 => timestamp = number(elem).is_some(),
                            0xa3 if timestamp => {
                                let (width, track) = carve::ebml_size(elem)?;
                                if track == 0
                                    || elem.len() <= width + 3
                                    || elem[width + 2] & 0x76 != 0
                                {
                                    return None;
                                }
                                blocks += 1;
                                if blocks > MAX_SAMPLES {
                                    return None;
                                }
                            }
                            0xa7 | 0xab | 0xec => (),
                            _ => return None,
                        }
                    }
                    if blocks == before {
                        return None;
                    }
                    clusters.push(pos - self.start);
                }
                CUES if pos == self.cues && body.is_empty() && blocks >= 3 => {
                    let mut cues = checked(entry)?;
                    let mut count = 0;
                    while !cues.is_empty() {
                        let (0xbb, point) = take(&mut cues)? else {
                            return None;
                        };
                        number(field(point, 0xb3)?)?;
                        let offset = number(field(field(point, 0xb7)?, 0xf1)?)?;
                        if clusters.binary_search(&offset).is_err() {
                            return None;
                        }
                        count += 1;
                        if count > MAX_SAMPLES {
                            return None;
                        }
                    }
                    return (count > 0).then_some(());
                }
                _ => return None,
            }
        }
        None
    }
}

pub(crate) fn valid(data: &[u8], ext: &str) -> Option<bool> {
    let index = Index::read(data)?;
    Some(index.kind == ext && index.size == data.len() && index.valid(data).is_some())
}

pub(super) fn recover(data: &[u8], budget: &mut usize) -> Option<Join> {
    let index = Index::read(data)?;
    if index.valid(data).is_some() {
        return None;
    }
    let mut choice = None;
    for gap in (BLOCK..=MAX_GAP.min(data.len() - index.size)).step_by(BLOCK) {
        let tail = &data[index.cues + gap..index.size + gap];
        if be(tail, 0) != CUES {
            continue;
        }
        let Some((CUES, offset, n)) = header(tail) else {
            continue;
        };
        if offset + n != tail.len() {
            continue;
        }
        *budget = budget.saturating_sub(index.size);
        if *budget == 0 {
            return None;
        }
        for split in index.cuts(data, gap) {
            let ranges = vec![(0, split), (split + gap, index.size - split)];
            let joined = assemble(data, index.size, &ranges, budget)?;
            if index.valid(&joined).is_some() && choice.replace(ranges).is_some() {
                return None;
            }
        }
    }
    Some(Join {
        ranges: choice?,
        kind: index.kind,
        grade: "C",
        uncertain: Vec::new(),
        proof: "有限 Segment、SimpleBlock 边界与尾部 Cues 指向一致，请播放核对",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn element(id: usize, bytes: &[u8]) -> Vec<u8> {
        let mut elem = id
            .to_be_bytes()
            .into_iter()
            .skip_while(|&b| b == 0)
            .collect::<Vec<_>>();
        elem.extend((0x4000 | bytes.len() as u16).to_be_bytes());
        elem.extend(bytes);
        elem
    }

    fn movie(webm: bool) -> Vec<u8> {
        let doc = element(0x4282, if webm { b"webm" } else { b"matroska" });
        let seek = |pos: usize| {
            element(
                0x114d9b74,
                &element(
                    0x4dbb,
                    &[
                        element(0x53ab, &(CUES as u32).to_be_bytes()),
                        element(0x53ac, &pos.to_be_bytes()),
                    ]
                    .concat(),
                ),
            )
        };
        let meta = [
            element(0x1549a966, &[1]),
            element(0x1654ae6b, &element(0xae, &[1])),
        ]
        .concat();
        let cluster_pos = seek(0).len() + meta.len();
        let mut blocks = element(0xe7, &[0]);
        for i in 0..16 {
            let mut payload = vec![0x81, 0, i, 0x80];
            payload.resize(700, i);
            blocks.extend(element(0xa3, &payload));
        }
        if !webm {
            blocks = [
                vec![0xbf, 0x84],
                crc32fast::hash(&blocks).to_le_bytes().to_vec(),
                blocks,
            ]
            .concat();
        }
        let cluster = element(CLUSTER, &blocks);
        let cue_pos = cluster_pos + cluster.len();
        let cues = element(
            CUES,
            &element(
                0xbb,
                &[
                    element(0xb3, &[0]),
                    element(0xb7, &element(0xf1, &cluster_pos.to_be_bytes())),
                ]
                .concat(),
            ),
        );
        [
            element(0x1a45dfa3, &doc),
            element(SEGMENT, &[seek(cue_pos), meta, cluster, cues].concat()),
        ]
        .concat()
    }

    #[test]
    fn finite_segments_require_reachable_cues_and_valid_cluster_boundaries() {
        for (webm, kind) in [(true, "webm"), (false, "mkv")] {
            let original = movie(webm);
            assert_eq!(valid(&original, kind), Some(true));
            let mut disk = original.clone();
            disk.splice(BLOCK..BLOCK, vec![0; BLOCK]);
            let join = recover(&disk, &mut (2 * MIB)).unwrap();
            assert_eq!(join.kind, kind);
            assert_eq!(
                assemble(&disk, original.len(), &join.ranges, &mut (2 * MIB)).unwrap(),
                original
            );
            assert!(recover(&disk, &mut 1).is_none());
            *disk.last_mut().unwrap() ^= 1;
            assert!(recover(&disk, &mut (2 * MIB)).is_none());
            assert!(recover(&original, &mut (2 * MIB)).is_none());
        }
    }
}
