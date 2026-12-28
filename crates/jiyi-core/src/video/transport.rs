//! A transport stream has no EOF. Accept only whole 188-byte packets of
//! a single program with intact PSI and continuous payload counters.
use super::*;

const PACKET: usize = 188;
pub(crate) fn header(data: &[u8]) -> bool {
    matches!(data.get(..3), Some(b"\x47\x40\x00" | b"\x47\x40\x11"))
        && data.get(PACKET) == Some(&0x47)
        && data.get(2 * PACKET) == Some(&0x47)
}

fn crc(bytes: &[u8]) -> u32 {
    let mut value = u32::MAX;
    for &b in bytes {
        value ^= u32::from(b) << 24;
        for _ in 0..8 {
            value = (value << 1) ^ if value >> 31 != 0 { 0x04c11db7 } else { 0 };
        }
    }
    value
}

fn word(data: &[u8], offset: usize) -> usize {
    usize::from(u16::from_be_bytes([data[offset], data[offset + 1]]))
}

fn section(payload: &[u8], id: u8) -> Option<&[u8]> {
    let s = payload.get(1 + *payload.first()? as usize..)?;
    if s.len() < 12 || s[0] != id || s[1] & 0xf0 != 0xb0 || s[5] & 1 == 0 || s[6..8] != [0, 0] {
        return None;
    }
    let table = s.get(..3 + (word(s, 1) & 4095))?;
    (table.len() >= 16 && crc(table) == 0).then_some(table)
}

#[derive(Clone, Default)]
struct Stream {
    counters: Vec<(usize, u8)>,
    program: Option<(usize, usize, usize)>,
    video: Option<(usize, usize)>,
    packets: usize,
    starts: usize,
}

impl Stream {
    fn pat(&mut self, payload: &[u8]) -> Option<()> {
        let s = section(payload, 0)?;
        let mut programs = s[8..s.len() - 4]
            .chunks_exact(4)
            .filter(|e| word(e, 0) != 0);
        let entry = programs.next()?;
        let pid = word(entry, 2) & 8191;
        let value = (word(s, 3), word(entry, 0), pid);
        if !s.len().is_multiple_of(4)
            || programs.next().is_some()
            || !(32..8191).contains(&pid)
            || self.program.is_some_and(|old| old != value)
        {
            return None;
        }
        self.program = Some(value);
        Some(())
    }

    fn pmt(&mut self, payload: &[u8]) -> Option<()> {
        let s = section(payload, 2)?;
        if word(s, 3) != self.program?.1 {
            return None;
        }
        let mut streams = s.get(12 + (word(s, 10) & 4095)..s.len() - 4)?;
        let mut video = None;
        while !streams.is_empty() {
            let entry = streams.get(..5)?;
            let pid = word(entry, 1) & 8191;
            if !(32..8191).contains(&pid) || pid == self.program?.2 {
                return None;
            }
            if matches!(entry[0], 1 | 2 | 0x10 | 0x1b | 0x24 | 0x42) && video.replace(pid).is_some()
            {
                return None;
            }
            streams = streams.get(5 + (word(entry, 3) & 4095)..)?;
        }
        let value = (video?, be(s, s.len() - 4));
        if self.video.is_some_and(|old| old != value) {
            return None;
        }
        self.video = Some(value);
        Some(())
    }

    fn packet(&mut self, packet: &[u8]) -> Option<()> {
        if packet[0] != 0x47 || packet[1] & 128 != 0 || packet[3] & 0xc0 != 0 {
            return None;
        }
        let pid = word(packet, 1) & 8191;
        let start = packet[1] & 64 != 0;
        let offset = match packet[3] & 0x30 {
            0x10 => 4,
            0x20 if packet[4] == 183 => return Some(()),
            0x30 if packet[4] <= 182 => 5 + packet[4] as usize,
            _ => return None,
        };
        if pid == 8191 {
            return Some(());
        }
        let count = packet[3] & 15;
        let previous = self.counters.iter().position(|&(id, _)| id == pid);
        if previous.is_some_and(|i| (self.counters[i].1 + 1) & 15 != count) {
            return None;
        }
        let payload = &packet[offset..];
        if pid == 0 {
            if !start {
                return None;
            }
            self.pat(payload)?;
        } else if self.program.is_some_and(|(_, _, id)| pid == id) {
            if !start {
                return None;
            }
            self.pmt(payload)?;
        } else if self.video.is_some_and(|(id, _)| pid == id) {
            if start {
                if !payload.starts_with(&[0, 0, 1])
                    || !matches!(payload.get(3)?, 0xe0..=0xef)
                    || payload.len() < 9
                {
                    return None;
                }
                self.starts += 1;
            } else if self.starts == 0 {
                return None;
            }
            self.packets += 1;
        } else if self.video.is_none() && pid != 17 {
            return None;
        }
        if let Some(i) = previous {
            self.counters[i].1 = count;
        } else if self.counters.len() < 64 {
            self.counters.push((pid, count));
        } else {
            return None;
        }
        Some(())
    }

    fn ready(&self) -> bool {
        self.packets >= 8 && self.starts > 0
    }
}

// Keep the packet phase across bounded reads, even on long recordings.
pub(crate) fn contiguous(
    src: &carve::Probe,
    start: usize,
    max: usize,
    stride: usize,
) -> Option<usize> {
    let mut stream = Stream::default();
    let mut pos = 0;
    let limit = max.min(WINDOW);
    while pos + stride <= limit {
        let packets = if pos == 0 { 22 } else { 1024 };
        let n = ((limit - pos) / stride).min(packets) * stride;
        let bytes = src.read(start + pos, n).ok()?;
        for packet in bytes.chunks_exact(stride) {
            if stream.packet(&packet[stride - PACKET..]).is_none() {
                return stream.ready().then_some(pos);
            }
            pos += stride;
        }
        if !stream.ready() {
            return None;
        }
    }
    stream.ready().then_some(pos)
}

pub(crate) fn length(data: &[u8]) -> Option<usize> {
    if !header(data) {
        return None;
    }
    let mut stream = Stream::default();
    let n = data
        .chunks_exact(PACKET)
        .take_while(|p| stream.packet(p).is_some())
        .count();
    stream.ready().then_some(n * PACKET)
}

// Carry the partial packet from the previous accepted block across the gap.
fn advance(mut stream: Stream, prefix: &[u8], block: &[u8]) -> (Stream, usize) {
    let mut used = 0;
    if !prefix.is_empty() {
        let n = PACKET - prefix.len();
        if block.len() < n {
            return (stream, 0);
        }
        let mut split = [0; PACKET];
        split[..prefix.len()].copy_from_slice(prefix);
        split[prefix.len()..].copy_from_slice(&block[..n]);
        if stream.packet(&split).is_none() {
            return (stream, 0);
        }
        used = n;
    }
    for packet in block[used..].chunks_exact(PACKET) {
        if stream.packet(packet).is_none() {
            break;
        }
        used += PACKET;
    }
    (stream, used)
}

pub(super) fn recover(data: &[u8], budget: &mut usize) -> Option<Join> {
    let mut stream = Stream::default();
    let mut ranges = Vec::new();
    let mut run = 0;
    let mut pos = 0;
    let mut gap = 0;
    loop {
        let block = &data[pos..data.len().min(pos + BLOCK)];
        let phase = (pos - gap) % PACKET;
        let prefix = &data[pos - phase..pos];
        let (next, used) = advance(stream.clone(), prefix, block);
        if block.len() == BLOCK && used + PACKET > BLOCK {
            stream = next;
            pos += BLOCK;
            continue;
        }
        if !stream.ready() {
            return None;
        }
        let mut choice = None;
        if used < PACKET && ranges.len() + 1 < MAX_RUNS {
            for skip in (BLOCK..=(MAX_GAP - gap).min(data.len() - pos)).step_by(BLOCK) {
                *budget = budget.saturating_sub(BLOCK);
                if *budget == 0 {
                    return None;
                }
                let candidate = pos + skip;
                let Some(bytes) = data.get(candidate..candidate + BLOCK) else {
                    break;
                };
                let first = (PACKET - phase) % PACKET;
                if bytes[first] != 0x47 || bytes[first + PACKET] != 0x47 {
                    continue;
                }
                let (trial, n) = advance(stream.clone(), prefix, bytes);
                if n + PACKET > BLOCK && trial.packets >= stream.packets + 4 {
                    if choice.is_some() {
                        return None;
                    }
                    choice = Some((skip, trial));
                }
            }
        }
        if let Some((skip, trial)) = choice {
            ranges.push((run, pos - run));
            run = pos + skip;
            gap += skip;
            pos = run + BLOCK;
            stream = trial;
        } else {
            if ranges.is_empty() {
                return None;
            }
            let end = if used == 0 { pos - phase } else { pos + used };
            ranges.push((run, end - run));
            let size = end - gap;
            let joined = assemble(data, size, &ranges, budget)?;
            if length(&joined)? != size {
                return None;
            }
            return Some(Join {
                ranges,
                kind: "ts".into(),
                grade: "C",
                uncertain: Vec::new(),
                proof: "MPEG-TS 节目表 CRC、视频 PES 与包计数连续，缺少文件尾标记，请核对时长",
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let mut data = Vec::new();
        for (pid, section) in [
            (0, vec![0, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xf0, 0]),
            (
                16,
                vec![
                    2, 0xb0, 18, 0, 1, 0xc1, 0, 0, 0xe1, 0, 0xf0, 0, 0x1b, 0xe1, 0, 0xf0, 0,
                ],
            ),
        ] {
            let mut packet = vec![0x47, 0x40 | pid, 0, 0x10, 0];
            packet.extend(&section);
            packet.extend(crc(&section).to_be_bytes());
            packet.resize(PACKET, 0xff);
            data.extend(packet);
        }
        for i in 0..180 {
            let mut packet = vec![
                0x47,
                0x41,
                0,
                0x10 | (i & 15),
                0,
                0,
                1,
                0xe0,
                0,
                0,
                0x80,
                0,
                0,
            ];
            packet.resize(PACKET, i);
            data.extend(packet);
        }
        data
    }

    #[test]
    fn split_packets_survive_two_gaps_but_ambiguous_blocks_do_not() {
        let original = sample();
        assert_eq!(length(&original), Some(original.len()));
        let mut disk = original.clone();
        disk.splice(5 * BLOCK..5 * BLOCK, vec![0; 2 * BLOCK]);
        disk.splice(BLOCK..BLOCK, vec![0; BLOCK]);
        let join = recover(&disk, &mut (2 * MIB)).unwrap();
        assert_eq!(join.ranges.len(), 3);
        assert_eq!(
            assemble(&disk, original.len(), &join.ranges, &mut (2 * MIB)).unwrap(),
            original
        );
        assert!(recover(&disk, &mut 1).is_none());
        disk.resize(disk.len().next_multiple_of(BLOCK), 0);
        disk.extend(&original[BLOCK..2 * BLOCK]);
        assert!(recover(&disk, &mut (2 * MIB)).is_none());
    }

    #[test]
    fn tables_pes_and_continuity_are_required() {
        let original = sample();
        for offset in [14, PACKET + 20, 2 * PACKET + 6, 4 * PACKET + 3, 5 * PACKET] {
            let mut broken = original.clone();
            broken[offset] ^= 1;
            assert_eq!(length(&broken), None);
        }
        assert!(recover(&original, &mut (2 * MIB)).is_none());
    }
}
