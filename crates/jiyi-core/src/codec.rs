//! Optional quick-encoded rows: encoded[i] describes ranges[i] as
//! [codec,expanded_bytes,skip,logical_bytes,sector_bytes,optional_DUP_offset]. Codec 0 is raw,
//! 1 zlib, 2 Btrfs-framed LZO1X, 3 Zstandard. Decode one bounded extent at a
//! time for preview, assessment and export.
use crate::discover::{probe::bytes, Reader};
use std::io::{self, Read};
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Part(
    pub u8,
    pub u64,
    pub u64,
    pub u64,
    pub u64,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub Option<u64>,
);

/// Both locations must be within the same source and disjoint from the
/// other stored extents. Only the primary ranges contribute to logical size.
pub fn physical(ranges: &[(u64, u64)], plan: &[Part]) -> Vec<(u64, u64)> {
    let mut all = ranges.to_vec();
    all.extend(
        ranges
            .iter()
            .zip(plan)
            .filter_map(|(&(_, len), part)| part.5.map(|at| (at, len))),
    );
    all
}
pub fn read_copy(
    r: &dyn Reader,
    at: u64,
    alternate: Option<u64>,
    offset: u64,
    buf: &mut [u8],
) -> io::Result<()> {
    let read = |pos: u64, buf: &mut [u8]| {
        r.read_exact_at(buf, pos.checked_add(offset).ok_or_else(invalid)?)
    };
    read(at, buf).or_else(|e| match alternate {
        Some(pos) => read(pos, buf),
        None => Err(e),
    })
}
fn invalid() -> io::Error {
    io::Error::other("Btrfs 压缩数据或范围无效")
}
pub fn size(ranges: &[(u64, u64)], plan: &[Part]) -> io::Result<u64> {
    if ranges.len() != plan.len() || plan.len() > 16384 {
        return Err(invalid());
    }
    let mut total = 0u64;
    for (&(_, n), &Part(codec, expanded, skip, len, sector, _)) in ranges.iter().zip(plan) {
        if n == 0
            || len == 0
            || skip > expanded
            || len > expanded - skip
            || codec > 3
            || codec == 0 && (expanded != n || skip != 0 || len != n)
            || codec != 0
                && (expanded > 131072
                    || n > 262144
                    || !matches!(sector, 4096 | 8192 | 16384 | 32768 | 65536))
        {
            return Err(invalid());
        }
        total = total.checked_add(len).ok_or_else(invalid)?
    }
    Ok(total)
}
fn lzo_block(input: &[u8], limit: usize) -> Option<Vec<u8>> {
    let mut p = 0;
    let mut out = Vec::new();
    let mut state = 0;
    let literal = |p: &mut usize, out: &mut Vec<u8>, n: usize| {
        if n > limit - out.len() {
            return None;
        }
        out.extend_from_slice(input.get(*p..*p + n)?);
        *p += n;
        Some(())
    };
    let length = |p: &mut usize, mask: usize, token: usize| {
        let n = token & mask;
        if n != 0 {
            return Some(n);
        }
        let mut n = mask;
        while *input.get(*p)? == 0 {
            *p += 1;
            n += 255;
            if n > limit {
                return None;
            }
        }
        n += *input.get(*p)? as usize;
        *p += 1;
        Some(n)
    };
    if *input.first()? > 17 {
        let n = input[0] as usize - 17;
        p += 1;
        literal(&mut p, &mut out, n)?;
        state = n.min(4)
    }
    loop {
        let t = *input.get(p)? as usize;
        p += 1;
        if t < 16 && state == 0 {
            let n = length(&mut p, 15, t)? + 3;
            literal(&mut p, &mut out, n)?;
            state = 4;
            continue;
        }
        let (offset, n, next) = if t >= 64 {
            let v = *input.get(p)? as usize;
            p += 1;
            (1 + ((t >> 2) & 7) + (v << 3), (t >> 5) + 1, t & 3)
        } else if t >= 16 {
            let large = t < 32;
            let n = length(&mut p, if large { 7 } else { 31 }, t)? + 2;
            let v = u16::from_le_bytes(input.get(p..p + 2)?.try_into().ok()?) as usize;
            p += 2;
            let base = if large {
                ((t & 8) << 11) + (v >> 2)
            } else {
                v >> 2
            };
            if large && base == 0 {
                return (p == input.len() && n == 3).then_some(out);
            }
            (base + if large { 16384 } else { 1 }, n, v & 3)
        } else {
            let v = *input.get(p)? as usize;
            p += 1;
            (
                1 + (t >> 2) + (v << 2) + if state == 4 { 2048 } else { 0 },
                if state == 4 { 3 } else { 2 },
                t & 3,
            )
        };
        if offset > out.len() || n > limit - out.len() {
            return None;
        }
        for _ in 0..n {
            out.push(out[out.len() - offset])
        }
        literal(&mut p, &mut out, next)?;
        state = next;
    }
}
fn lzo(b: &[u8], sector: usize, len: usize) -> Option<Vec<u8>> {
    let word = |p: usize| Some(u32::from_le_bytes(b.get(p..p + 4)?.try_into().ok()?) as usize);
    let end = word(0)?;
    if end > b.len() {
        return None;
    }
    let mut p = 4;
    let mut out = Vec::new();
    while p < end {
        let gap = sector - p % sector;
        if gap < 4 {
            p += gap;
            continue;
        }
        let n = word(p)?;
        p += 4;
        if n == 0 || n > end.saturating_sub(p) {
            return None;
        }
        let data = lzo_block(&b[p..p + n], sector.min(len - out.len()))?;
        if data.is_empty() {
            return None;
        }
        out.extend(data);
        p += n
    }
    Some(out)
}
fn decode(b: &[u8], codec: u8, len: usize, sector: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(len);
    match codec {
        1 => {
            flate2::read::ZlibDecoder::new(b)
                .take(len as u64 + 1)
                .read_to_end(&mut out)?;
        }
        2 => out = lzo(b, sector, len).ok_or_else(invalid)?,
        3 => {
            if b.len() < 6 || b[..4] != [40, 181, 47, 253] || b[4] & 0x1b != 0 {
                return Err(invalid());
            }
            // Bound explicit windows and implicit single-segment frame windows.
            if b[4] & 32 == 0 {
                if b[5] > 56 {
                    return Err(invalid());
                }
            } else {
                let width = 1usize << (b[4] >> 6);
                let mut field = [0; 8];
                field[..width].copy_from_slice(b.get(5..5 + width).ok_or_else(invalid)?);
                let n = u64::from_le_bytes(field)
                    .checked_add(if width == 2 { 256 } else { 0 })
                    .ok_or_else(invalid)?;
                if n != len as u64 {
                    return Err(invalid());
                }
            }
            out = std::panic::catch_unwind(|| -> io::Result<Vec<u8>> {
                let mut out = Vec::with_capacity(len);
                ruzstd::decoding::StreamingDecoder::new(b)
                    .map_err(|_| invalid())?
                    .take(len as u64 + 1)
                    .read_to_end(&mut out)?;
                Ok(out)
            })
            .map_err(|_| invalid())??;
        }
        _ => return Err(invalid()),
    }
    if out.len() != len {
        return Err(invalid());
    }
    Ok(out)
}
pub fn stream(
    r: &dyn Reader,
    ranges: &[(u64, u64)],
    plan: &[Part],
    mut limit: u64,
    mut emit: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    size(ranges, plan)?;
    for (&(p, n), &Part(codec, expanded, skip, len, sector, alternate)) in ranges.iter().zip(plan) {
        if limit == 0 {
            break;
        }
        let take = len.min(limit);
        if codec == 0 {
            let mut pos = 0;
            while pos < take {
                let count = (take - pos).min(1 << 20);
                let mut buf = vec![0; count as usize];
                read_copy(r, p, alternate, pos, &mut buf)?;
                emit(&buf)?;
                pos += count
            }
        } else {
            let unpack = |at| {
                decode(
                    &bytes(r, at, n as usize)?,
                    codec,
                    expanded as usize,
                    sector as usize,
                )
            };
            let data = unpack(p).or_else(|e| match alternate {
                Some(at) => unpack(at),
                None => Err(e),
            })?;
            emit(&data[skip as usize..(skip + take) as usize])?
        }
        limit -= take
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    struct Mem(Vec<u8>);
    impl Reader for Mem {
        fn read_exact_at(&self, buf: &mut [u8], pos: u64) -> io::Result<()> {
            let at = pos as usize;
            let end = at.checked_add(buf.len()).ok_or_else(invalid)?;
            if end > self.0.len() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf.copy_from_slice(&self.0[at..end]);
            Ok(())
        }
    }
    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }
    fn zstd_raw(data: &[u8]) -> Vec<u8> {
        assert!(data.len() <= 255);
        let mut out = vec![0x28, 0xb5, 0x2f, 0xfd, 0x20, data.len() as u8];
        let header = 1u32 | ((data.len() as u32) << 3);
        out.extend_from_slice(&header.to_le_bytes()[..3]);
        out.extend_from_slice(data);
        out
    }
    fn lzo_literal(data: &[u8]) -> Vec<u8> {
        assert!((3..=18).contains(&data.len()));
        let mut block = vec![(data.len() - 3) as u8];
        block.extend_from_slice(data);
        block.extend_from_slice(&[17, 0, 0]);
        let end = 4 + 4 + block.len();
        let mut frame = (end as u32).to_le_bytes().to_vec();
        frame.extend_from_slice(&(block.len() as u32).to_le_bytes());
        frame.extend_from_slice(&block);
        frame
    }
    fn collect(r: &dyn Reader, ranges: &[(u64, u64)], plan: &[Part], limit: u64) -> Vec<u8> {
        let mut out = vec![];
        stream(r, ranges, plan, limit, |b| {
            out.extend_from_slice(b);
            Ok(())
        })
        .unwrap();
        out
    }

    #[test]
    fn legacy_plans_round_trip_and_dup_reads_retry_once() {
        let raw: Part = serde_json::from_str("[0,3,0,3,0]").unwrap();
        assert_eq!(serde_json::to_string(&raw).unwrap(), "[0,3,0,3,0]");
        let mut dup = raw;
        dup.5 = Some(0);
        assert_eq!(collect(&Mem(b"abc".to_vec()), &[(8, 3)], &[dup], 3), b"abc");
        assert!(stream(&Mem(vec![]), &[(8, 3)], &[dup], 3, |_| Ok(())).is_err());
        let frame = zlib(b"abc");
        let n = frame.len() as u64;
        let input = Mem([vec![0; frame.len()], frame].concat());
        assert_eq!(
            collect(&input, &[(0, n)], &[Part(1, 3, 0, 3, 4096, Some(n))], 3),
            b"abc"
        );
    }

    #[test]
    fn size_checks_plan_and_ranges() {
        assert_eq!(size(&[(0, 5)], &[Part(0, 5, 0, 5, 0, None)]).unwrap(), 5);
        assert_eq!(
            size(&[(10, 20)], &[Part(1, 100, 3, 17, 4096, None)]).unwrap(),
            17
        );
        let bad = [
            (vec![(0, 5)], vec![]),
            (vec![(0, 0)], vec![Part(0, 0, 0, 0, 0, None)]),
            (vec![(0, 5)], vec![Part(0, 5, 0, 4, 0, None)]),
            (vec![(0, 5)], vec![Part(4, 5, 0, 5, 0, None)]),
            (vec![(0, 5)], vec![Part(1, 200_000, 0, 5, 4096, None)]),
            (vec![(0, 5)], vec![Part(1, 5, 0, 5, 512, None)]),
            (vec![(0, 262145)], vec![Part(1, 100, 0, 5, 4096, None)]),
            (
                vec![(0, 5)],
                vec![Part(0, 5, 0, 5, 0, None), Part(0, 1, 0, 1, 0, None)],
            ),
        ];
        for (ranges, plan) in bad {
            assert!(size(&ranges, &plan).is_err(), "{ranges:?} {plan:?}");
        }
    }

    #[test]
    fn decodes_zlib_zstd_and_lzo_with_skip_and_limit() {
        let msg = b"hello world";
        for (codec, frame) in [(1, zlib(msg)), (2, lzo_literal(msg)), (3, zstd_raw(msg))] {
            let data = Mem(frame.clone());
            let plan = [Part(
                codec,
                msg.len() as u64,
                0,
                msg.len() as u64,
                4096,
                None,
            )];
            assert_eq!(collect(&data, &[(0, frame.len() as u64)], &plan, 100), msg);
            let plan = [Part(codec, msg.len() as u64, 6, 5, 4096, None)];
            assert_eq!(
                collect(&data, &[(0, frame.len() as u64)], &plan, 100),
                b"world"
            );
            assert_eq!(collect(&data, &[(0, frame.len() as u64)], &plan, 2), b"wo");
        }
    }

    #[test]
    fn stream_concatenates_raw_and_decoded_and_honours_limit() {
        let z = zlib(b"1234567");
        let data = Mem([b"abcdeXYZ".to_vec(), z.clone()].concat());
        let plan = [Part(0, 5, 0, 5, 0, None), Part(1, 7, 1, 5, 4096, None)];
        let ranges = [(0, 5), (8, z.len() as u64)];
        assert_eq!(collect(&data, &ranges, &plan, 100), b"abcde23456");
        assert_eq!(collect(&data, &ranges, &plan, 7), b"abcde23");
        assert_eq!(collect(&data, &ranges, &plan, 0), b"");
    }

    #[test]
    fn zstd_frames_respect_the_extent_and_window_bounds() {
        let mut frame = zstd_raw(b"bounded");
        assert!(decode(&frame, 3, 6, 4096).is_err());
        frame[4] = 0;
        frame[5] = 57;
        assert!(decode(&frame, 3, 7, 4096).is_err());
    }
    #[test]
    fn rejects_corrupt_frames_and_truncated_input() {
        let good = zstd_raw(b"hello");
        let mut bad = good.clone();
        bad[0] = 0;
        assert!(stream(
            &Mem(bad),
            &[(0, good.len() as u64)],
            &[Part(3, 5, 0, 5, 4096, None)],
            100,
            |_| Ok(())
        )
        .is_err());
        let mut bad = good.clone();
        bad[4] = 0x08; // reserved frame header bit
        assert!(stream(
            &Mem(bad),
            &[(0, good.len() as u64)],
            &[Part(3, 5, 0, 5, 4096, None)],
            100,
            |_| Ok(())
        )
        .is_err());
        let mut bad = good.clone();
        bad.truncate(good.len() - 1);
        assert!(stream(
            &Mem(bad),
            &[(0, good.len() as u64)],
            &[Part(3, 5, 0, 5, 4096, None)],
            100,
            |_| Ok(())
        )
        .is_err());
        assert!(stream(
            &Mem(vec![0; 8]),
            &[(0, 8)],
            &[Part(1, 5, 0, 5, 4096, None)],
            100,
            |_| Ok(())
        )
        .is_err());
        let lzo = lzo_literal(b"hello world");
        let mut bad = lzo.clone();
        bad[8] = 1; // bad literal length (claims 4 bytes but no terminator)
        assert!(stream(
            &Mem(bad),
            &[(0, lzo.len() as u64)],
            &[Part(2, 11, 0, 11, 4096, None)],
            100,
            |_| Ok(())
        )
        .is_err());
        assert!(stream(
            &Mem(lzo),
            &[(0, 999)],
            &[Part(2, 11, 0, 11, 4096, None)],
            100,
            |_| Ok(())
        )
        .is_err());
    }
}
