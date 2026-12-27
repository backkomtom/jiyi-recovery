//! Contiguous recordings. Containers without a reliable end are always
//! offered as partial results, even if the last packet is well formed.
use super::*;

pub(super) fn asf(src: &Probe, p: usize, max: usize, h: &[u8]) -> Option<Hit> {
    let len = wide(h, 16);
    let count = le(h, 24);
    if !(1..=4096).contains(&count)
        || !(30..=2 * MIB).contains(&len)
        || len + 50 > max
        || h.get(28..30)? != [1, 2]
    {
        return None;
    }
    let bytes = src.read(p, len + 50).ok()?;
    let mut pos = 30;
    let mut properties = None;
    let (mut video, mut audio) = (false, false);
    for _ in 0..count {
        let size = wide(&bytes, pos + 16);
        if size < 24 || size > len - pos {
            return None;
        }
        let obj = &bytes[pos..pos + size];
        match &obj[..16] {
            b"\xa1\xdc\xab\x8c\x47\xa9\xcf\x11\x8e\xe4\0\xc0\x0c\x20\x53\x65" if size >= 104 => {
                properties = Some(obj)
            }
            b"\x91\x07\xdc\xb7\xb7\xa9\xcf\x11\x8e\xe6\0\xc0\x0c\x20\x53\x65" if size >= 78 => {
                video |= &obj[24..40]
                    == b"\xc0\xef\x19\xbc\x4d\x5b\xcf\x11\xa8\xfd\0\x80\x5f\x5c\x44\x2b";
                audio |= &obj[24..40]
                    == b"\x40\x9e\x69\xf8\x4d\x5b\xcf\x11\xa8\xfd\0\x80\x5f\x5c\x44\x2b";
            }
            _ => (),
        }
        pos += size;
    }
    let info = properties?;
    let n = wide(info, 40);
    let data = &bytes[len..];
    if pos != len
        || n > max
        || n < len + 50
        || !data.starts_with(b"\x36\x26\xb2\x75\x8e\x66\xcf\x11\xa6\xd9\0\xaa\0\x62\xce\x6c")
        || !(50..=n - len).contains(&wide(data, 16))
        || info[24..40] != data[24..40]
        || !video && !audio
    {
        return None;
    }
    hit(
        if video { "wmv" } else { "wma" },
        n,
        "ASF 文件长度、媒体流类型与数据对象标识一致",
    )
}

pub(super) fn flv(data: &[u8], last: bool) -> Option<Hit> {
    let mut pos = be(data, 5);
    if !matches!(data.get(4)?, 1 | 4 | 5)
        || !(9..=4096).contains(&pos)
        || data.get(pos..pos + 4)? != [0; 4]
    {
        return None;
    }
    pos += 4;
    let mut frames = 0;
    while pos + 11 <= data.len() {
        if !matches!(data[pos], 8 | 9 | 18) || data[pos + 8..pos + 11] != [0; 3] {
            break;
        }
        let size = 11 + (be(data, pos + 1) >> 8);
        if size == 11 || pos + size + 4 > data.len() {
            if !last {
                return None;
            }
            break;
        }
        if be(data, pos + size) != size {
            break;
        }
        if data[pos] != 18 {
            frames += 1;
        }
        pos += size + 4;
    }
    if frames < 2 || !last && pos + 11 > data.len() {
        return None;
    }
    partial("flv", pos, "FLV 音视频标签与反向长度一致，请核对时长")
}

pub(super) fn program(data: &[u8], last: bool) -> Option<Hit> {
    let mut pos = 0;
    let mut streams = 0;
    let mut packs = 0;
    while pos + 6 <= data.len() {
        if data[pos..pos + 3] != [0, 0, 1] {
            break;
        }
        let id = data[pos + 3];
        let n = match id {
            0xba => {
                packs += 1;
                match data[pos + 4] {
                    b if b & 0xc4 == 0x44 => 14 + (*data.get(pos + 13)? & 7) as usize,
                    b if b & 0xf1 == 0x21 => 12,
                    _ => break,
                }
            }
            0xbb..=0xef => 6 + usize::from(u16::from_be_bytes([data[pos + 4], data[pos + 5]])),
            _ => break,
        };
        if n == 6 {
            break;
        }
        if pos + n > data.len() {
            if !last {
                return None;
            }
            break;
        }
        if (0xc0..=0xef).contains(&id) {
            streams += 1;
        }
        pos += n;
    }
    if streams < 2 || packs == 0 {
        return None;
    }
    if data[pos..].starts_with(b"\0\0\x01\xb9") {
        return hit("mpeg", pos + 4, "MPEG-PS 包、媒体流与结束码");
    }
    if pos + 6 > data.len() && !last {
        return None;
    }
    partial(
        "mpeg",
        pos,
        "MPEG-PS 包与媒体流边界，缺少结束码，请核对时长",
    )
}

pub(super) fn real(src: &Probe, p: usize, max: usize, h: &[u8]) -> Option<Hit> {
    if !matches!(be(h, 4), 18 | 20) {
        return None;
    }
    let mut pos = be(h, 4);
    let (mut video, mut props, mut data) = (false, false, false);
    for _ in 0..1024 {
        if pos + 10 > max {
            break;
        }
        let obj = src.read(p + pos, 512.min(max - pos)).ok()?;
        let mut n = be(&obj, 4);
        if !matches!(&obj[..4], b"PROP" | b"CONT" | b"MDPR" | b"DATA" | b"INDX") {
            break;
        }
        if n < 10 {
            return None;
        }
        match &obj[..4] {
            b"PROP" if n >= 50 => props = true,
            b"MDPR" => video |= find(&obj[..obj.len().min(n)], b"video/x-pn-realvideo").is_some(),
            b"DATA" if n > 18 && be(&obj, 10) > 0 => {
                // Some muxers overstate the DATA size by the object header.
                // Derive the end from packet lengths before accepting padding.
                let count = be(&obj, 10);
                if count > 1_000_000 || n > max - pos + 10 {
                    return None;
                }
                let mut at = 18;
                let mut base = 0;
                let mut chunk = Vec::new();
                for _ in 0..count {
                    if at + 12 > n || at + 12 > max - pos {
                        return None;
                    }
                    if at + 12 > base + chunk.len() {
                        base = at;
                        chunk = src
                            .read(p + pos + base, (max - pos - base).min(65536))
                            .ok()?;
                    }
                    let packet = &chunk[at - base..];
                    let len = be(packet, 0) & 65535;
                    if packet[0] != 0 || packet[1] > 1 || len < 12 {
                        return None;
                    }
                    at += len;
                }
                if at + 18 == n && at + 8 <= max - pos && src.read(p + pos + at, 8).ok()? == [0; 8]
                {
                    n = at + 8;
                } else if at != n {
                    return None;
                }
                data = true;
            }
            _ => (),
        }
        if n > max - pos {
            return None;
        }
        pos += n;
    }
    if !(props && video && data) {
        return None;
    }
    partial(
        "rmvb",
        pos,
        "RealMedia 视频描述和数据块边界，请核对时长和索引",
    )
}

fn adts(h: &[u8]) -> Option<usize> {
    if h.len() < 7 || h[0] != 0xff || h[1] & 0xf6 != 0xf0 || (h[2] >> 2) & 15 >= 13 {
        return None;
    }
    let n = (be(h, 2) >> 5) & 8191;
    (n > if h[1] & 1 == 0 { 9 } else { 7 }).then_some(n)
}

pub(super) fn aac(b: &[u8], last: bool) -> Option<Hit> {
    let mut pos = 0;
    let mut count = 0;
    while let Some(n) = adts(&b[pos..]) {
        if b[pos + 2] & 0xfd != b[2] & 0xfd || b[pos + 3] & 0xc0 != b[3] & 0xc0 {
            break;
        }
        if pos + n > b.len() {
            if !last {
                return None;
            }
            break;
        }
        pos += n;
        count += 1;
    }
    if count < 5 || !last && pos + 7 > b.len() {
        return None;
    }
    partial("aac", pos, "AAC 连续 ADTS 帧和采样参数一致，请核对时长")
}

pub(super) fn aac_prefix(b: &[u8], src: &Probe, p: usize, max: usize) -> Option<()> {
    let first = b.get(..7)?;
    let mut pos = 0;
    for _ in 0..5 {
        if pos + 7 > max {
            return None;
        }
        let buffer;
        let header = if pos + 7 > b.len() {
            buffer = src.read(p + pos, 7).ok()?;
            &buffer[..]
        } else {
            &b[pos..]
        };
        let n = adts(header)?;
        if header[2] & 0xfd != first[2] & 0xfd || header[3] & 0xc0 != first[3] & 0xc0 {
            return None;
        }
        pos += n;
    }
    Some(())
}

fn frame_header(data: &[u8]) -> Option<usize> {
    if data.len() < 6
        || data[0] != 0xff
        || data[1] & 0xfe != 0xf8
        || data[2] >> 4 == 0
        || data[2] & 15 == 15
        || data[3] >> 4 > 10
        || data[3] & 1 != 0
    {
        return None;
    }
    let width = match data[4].leading_ones() {
        0 => 1,
        n @ 2..=7 => n as usize,
        _ => return None,
    };
    let mut n = 4 + width;
    if data.get(5..n)?.iter().any(|v| v & 0xc0 != 128) {
        return None;
    }
    let code = data[2] >> 4;
    let size = match code {
        1 => 192,
        2..=5 => 576 << (code - 2),
        6 => {
            n += 1;
            *data.get(n - 1)? as usize + 1
        }
        7 => {
            n += 2;
            usize::from(u16::from_be_bytes(data.get(n - 2..n)?.try_into().ok()?)) + 1
        }
        _ => 256 << (code - 8),
    };
    n += match data[2] & 15 {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    };
    let mut crc = 0u8;
    for &byte in data.get(..=n)? {
        crc ^= byte;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc & 128 != 0 { 7 } else { 0 };
        }
    }
    (crc == 0).then_some(size)
}

pub(super) fn flac(data: &[u8]) -> Option<Hit> {
    if data.get(4)? & 127 != 0 || be(data, 4) & 0xffffff != 34 || be(data, 18) >> 12 == 0 {
        return None;
    }
    let total = ((be(data, 18) << 32) | be(data, 22)) & 0xfffffffff;
    if total == 0 {
        return None;
    }
    let mut pos = 4;
    for i in 0..1024 {
        let tag = *data.get(pos)?;
        if tag & 127 > 6 || i > 0 && tag & 127 == 0 {
            return None;
        }
        pos += 4 + (be(data, pos) & 0xffffff);
        if tag & 128 != 0 {
            break;
        }
        if i == 1023 {
            return None;
        }
    }
    let min = (be(data, 12) >> 8).max(9);
    let max = be(data, 15) >> 8;
    if max > 0 && max < min {
        return None;
    }
    let mut samples = 0;
    for _ in 0..1_000_000 {
        samples += frame_header(data.get(pos..)?)?;
        if samples > total {
            return None;
        }
        let start = pos;
        let mut crc = 0u16;
        loop {
            crc ^= u16::from(*data.get(pos)?) << 8;
            for _ in 0..8 {
                crc = (crc << 1) ^ if crc & 0x8000 != 0 { 0x8005 } else { 0 };
            }
            pos += 1;
            if max > 0 && pos - start > max {
                return None;
            }
            if pos >= start + min && crc == 0 {
                if samples == total {
                    return hit("flac", pos, "FLAC STREAMINFO、样本总数与帧 CRC 通过");
                }
                if frame_header(&data[pos..]).is_some() {
                    break;
                }
            }
        }
    }
    None
}

pub(super) fn amr(bytes: &[u8], last: bool) -> Option<Hit> {
    let wide = bytes.starts_with(b"#!AMR-WB\n");
    let mut pos = if wide { 9 } else { 6 };
    let sizes = if wide {
        [18, 24, 33, 37, 41, 47, 51, 59, 61, 6]
    } else {
        [13, 14, 16, 18, 20, 21, 27, 32, 6, 0]
    };
    let mut frames = 0;
    while let Some(&toc) = bytes.get(pos) {
        let kind = (toc >> 3) as usize;
        if toc & 0x83 != 0 || kind >= sizes.len() || sizes[kind] == 0 || toc & 4 == 0 {
            break;
        }
        if pos + sizes[kind] > bytes.len() {
            if !last {
                return None;
            }
            break;
        }
        pos += sizes[kind];
        frames += 1;
    }
    if frames < 5 || pos == bytes.len() && !last {
        return None;
    }
    partial("amr", pos, "AMR 连续语音帧，仅确认片段，请核对时长")
}
