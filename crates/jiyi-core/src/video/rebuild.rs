//! Derive a new index from the coded frames when the original one is gone, as
//! after an interrupted recording. Frames are copied unchanged. The container
//! around them is new, so the result is a derived file and is labelled as such.
//! Interleaved AAC-LC is retained only if all samples and timing agree.
mod audio;
use super::*;
use reassembly::Reader;

const MAX_NAL: usize = 16 * MIB;
const RESYNC: usize = 4 * MIB;
/// Audio between two frames of an interleaved recording is far shorter.
const LINK: usize = 16 * 1024;

struct Bits {
    data: Vec<u8>,
    pos: usize,
}

impl Bits {
    /// Remove emulation prevention bytes.
    fn new(nal: &[u8]) -> Self {
        let mut data = Vec::with_capacity(nal.len());
        let mut zeros = 0;
        for &b in nal {
            if zeros >= 2 && b == 3 {
                zeros = 0;
                continue;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            data.push(b);
        }
        Self { data, pos: 0 }
    }

    fn bits(&mut self, n: usize) -> Option<usize> {
        let mut value = 0;
        for _ in 0..n {
            let byte = *self.data.get(self.pos / 8)?;
            value = value << 1 | usize::from(byte >> (7 - self.pos % 8) & 1);
            self.pos += 1;
        }
        Some(value)
    }

    fn flag(&mut self) -> Option<bool> {
        Some(self.bits(1)? == 1)
    }

    fn ue(&mut self) -> Option<usize> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1 << zeros) - 1 + self.bits(zeros)?)
    }

    fn se(&mut self) -> Option<isize> {
        let n = self.ue()? as isize;
        Some(if n % 2 == 1 { (n + 1) / 2 } else { -n / 2 })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Sps {
    width: usize,
    height: usize,
    /// Ticks per second and ticks per frame, if the stream states them.
    rate: Option<(usize, usize)>,
    planes: bool,
    frame_num: usize,
    order_type: usize,
    order_bits: usize,
    progressive: bool,
    /// chroma_format_idc and both bit depths minus eight.
    format: [usize; 3],
}

fn scaling(b: &mut Bits, lists: usize) -> Option<()> {
    for i in 0..lists {
        if b.flag()? {
            let (mut last, mut next) = (8isize, 8isize);
            for _ in 0..if i < 6 { 16 } else { 64 } {
                if next != 0 {
                    next = (last + b.se()? + 256) % 256;
                }
                last = if next == 0 { last } else { next };
            }
        }
    }
    Some(())
}

fn avc_sps(nal: &[u8]) -> Option<(usize, Sps)> {
    let b = &mut Bits::new(nal.get(1..)?);
    let profile = b.bits(8)?;
    b.bits(16)?;
    let id = b.ue()?;
    let mut sps = Sps {
        format: [1, 0, 0],
        ..Sps::default()
    };
    if matches!(
        profile,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        sps.format[0] = b.ue()?;
        if sps.format[0] == 3 {
            sps.planes = b.flag()?;
        }
        sps.format[1] = b.ue()?;
        sps.format[2] = b.ue()?;
        b.flag()?;
        if b.flag()? {
            scaling(b, if sps.format[0] == 3 { 12 } else { 8 })?;
        }
    }
    sps.frame_num = b.ue()? + 4;
    sps.order_type = b.ue()?;
    match sps.order_type {
        0 => sps.order_bits = b.ue()? + 4,
        1 => {
            b.flag()?;
            b.se()?;
            b.se()?;
            for _ in 0..b.ue()?.min(256) {
                b.se()?;
            }
        }
        2 => (),
        _ => return None,
    }
    b.ue()?;
    b.flag()?;
    let columns = b.ue()? + 1;
    let rows = b.ue()? + 1;
    sps.progressive = b.flag()?;
    if !sps.progressive {
        b.flag()?;
    }
    b.flag()?;
    let fields = 2 - usize::from(sps.progressive);
    (sps.width, sps.height) = (columns * 16, rows * 16 * fields);
    if b.flag()? {
        let (x, y) = match sps.format[0] {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        let (l, r, t, d) = (b.ue()?, b.ue()?, b.ue()?, b.ue()?);
        sps.width = sps.width.checked_sub((l + r) * x)?;
        sps.height = sps.height.checked_sub((t + d) * y * fields)?;
    }
    if b.flag()? {
        sps.rate = avc_rate(b);
    }
    (id < 32 && sps.frame_num <= 16 && sps.order_bits <= 16 && valid_size(&sps))
        .then_some((id, sps))
}

fn avc_rate(b: &mut Bits) -> Option<(usize, usize)> {
    if b.flag()? && b.bits(8)? == 255 {
        b.bits(32)?;
    }
    if b.flag()? {
        b.flag()?;
    }
    if b.flag()? {
        b.bits(4)?;
        if b.flag()? {
            b.bits(24)?;
        }
    }
    if b.flag()? {
        b.ue()?;
        b.ue()?;
    }
    if !b.flag()? {
        return None;
    }
    let (units, scale) = (b.bits(32)?, b.bits(32)?);
    rate(scale, units * 2)
}

fn rate(scale: usize, units: usize) -> Option<(usize, usize)> {
    ((1..1 << 32).contains(&scale)
        && (1..1 << 32).contains(&units)
        && scale <= 1000 * units
        && scale * 10 >= units)
        .then_some((scale, units))
}

fn valid_size(sps: &Sps) -> bool {
    (16..=16384).contains(&sps.width) && (16..=16384).contains(&sps.height)
}

// Everything that depends on more than one sub-layer is refused, not guessed.
fn hevc_sps(nal: &[u8]) -> Option<(usize, Sps)> {
    let b = &mut Bits::new(nal.get(2..)?);
    b.bits(4)?;
    let layers = b.bits(3)?;
    b.flag()?;
    b.bits(88)?;
    b.bits(8)?;
    if layers > 0 {
        let present: Vec<_> = (0..layers)
            .map(|_| Some((b.flag()?, b.flag()?)))
            .collect::<Option<_>>()?;
        b.bits(2 * (8 - layers))?;
        for (profile, level) in present {
            b.bits(88 * usize::from(profile) + 8 * usize::from(level))?;
        }
    }
    let id = b.ue()?;
    let mut sps = Sps {
        progressive: true,
        ..Sps::default()
    };
    sps.format[0] = b.ue()?;
    if sps.format[0] == 3 {
        sps.planes = b.flag()?;
    }
    (sps.width, sps.height) = (b.ue()?, b.ue()?);
    if b.flag()? {
        let (x, y) = match sps.format[0] {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        let (l, r, t, d) = (b.ue()?, b.ue()?, b.ue()?, b.ue()?);
        sps.width = sps.width.checked_sub((l + r) * x)?;
        sps.height = sps.height.checked_sub((t + d) * y)?;
    }
    sps.format[1] = b.ue()?;
    sps.format[2] = b.ue()?;
    sps.order_bits = b.ue()? + 4;
    sps.rate = hevc_rate(b, layers, sps.order_bits);
    (id < 16 && sps.order_bits <= 16 && valid_size(&sps)).then_some((id, sps))
}

// H.265 SPS up to vui_timing_info. Unsupported optional syntax leaves the
// rate unknown, so the caller can still provide it explicitly.
fn hevc_rate(b: &mut Bits, layers: usize, order_bits: usize) -> Option<(usize, usize)> {
    let first = if b.flag()? { 0 } else { layers };
    for _ in first..=layers {
        for _ in 0..3 {
            b.ue()?;
        }
    }
    for _ in 0..6 {
        b.ue()?;
    }
    if b.flag()? && b.flag()? {
        return None; // custom scaling list
    }
    b.bits(2)?; // AMP and sample adaptive offset
    if b.flag()? {
        b.bits(8)?;
        b.ue()?;
        b.ue()?;
        b.flag()?;
    }
    let sets = b.ue()?;
    if sets > 64 {
        return None;
    }
    let mut previous = 0;
    for i in 0..sets {
        if i != 0 && b.flag()? {
            b.flag()?;
            b.ue()?;
            let mut count = 0;
            for _ in 0..=previous {
                if b.flag()? || b.flag()? {
                    count += 1;
                }
            }
            previous = count;
        } else {
            previous = b.ue()? + b.ue()?;
            if previous > 32 {
                return None;
            }
            for _ in 0..previous {
                b.ue()?;
                b.flag()?;
            }
        }
    }
    if b.flag()? {
        let count = b.ue()?;
        if count > 32 || order_bits > 16 {
            return None;
        }
        b.bits(count * (order_bits + 1))?;
    }
    b.bits(2)?;
    // vui_parameters_present_flag
    if !b.flag()? {
        return None;
    }
    if b.flag()? && b.bits(8)? == 255 {
        b.bits(32)?;
    }
    if b.flag()? {
        b.flag()?;
    }
    if b.flag()? {
        b.bits(4)?;
        if b.flag()? {
            b.bits(24)?;
        }
    }
    if b.flag()? {
        b.ue()?;
        b.ue()?;
    }
    b.flag()?;
    if b.flag()? {
        return None;
    } // field_seq_flag
    b.flag()?;
    if b.flag()? {
        for _ in 0..4 {
            b.ue()?;
        }
    }
    if !b.flag()? {
        return None;
    }
    let (units, scale) = (b.bits(32)?, b.bits(32)?);
    let ticks = if b.flag()? { b.ue()? + 1 } else { 1 };
    rate(scale, units.checked_mul(ticks)?)
}

/// Parameter sets, either found in the payload or taken from an index.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Config {
    hevc: bool,
    sets: Vec<Vec<u8>>,
}

impl Config {
    fn kind(&self, nal: &[u8]) -> u8 {
        if self.hevc {
            nal[0] >> 1 & 63
        } else {
            nal[0] & 31
        }
    }

    fn is_set(&self, kind: u8) -> bool {
        if self.hevc {
            (32..=34).contains(&kind)
        } else {
            matches!(kind, 7 | 8)
        }
    }

    fn sps(&self) -> Option<Sps> {
        let list: Vec<_> = self
            .sets
            .iter()
            .filter(|s| self.kind(s) == if self.hevc { 33 } else { 7 })
            .collect();
        let [one] = list[..] else {
            // Several resolutions in one track need several descriptions.
            return None;
        };
        let parsed = if self.hevc {
            hevc_sps(one)
        } else {
            avc_sps(one)
        };
        parsed.map(|p| p.1)
    }

    fn complete(&self) -> bool {
        let has = |k: u8| self.sets.iter().any(|s| self.kind(s) == k);
        if self.hevc {
            has(32) && has(33) && has(34)
        } else {
            has(7) && has(8)
        }
    }

    /// Reuse the parameters of another recording made with the same settings.
    pub fn from_index(moov: &[u8]) -> Option<Self> {
        let (track, _, stbl) = Track::description(moov)?;
        let codec = atom(child(stbl, b"stsd")?.get(8..)?)?;
        let extra = codec.data.get(78..)?;
        let mut sets = Vec::new();
        let mut arrays = if track.hevc {
            child(extra, b"hvcC")?.get(22..)?
        } else {
            child(extra, b"avcC")?.get(5..)?
        };
        let mut groups = 2;
        if track.hevc {
            groups = usize::from(*arrays.first()?);
            arrays = &arrays[1..];
        }
        for i in 0..groups {
            let count = if track.hevc {
                let n = usize::from(u16::from_be_bytes(arrays.get(1..3)?.try_into().ok()?));
                arrays = &arrays[3..];
                n
            } else {
                let n = usize::from(arrays.first()? & if i == 0 { 31 } else { 255 });
                arrays = &arrays[1..];
                n
            };
            for _ in 0..count {
                let n = usize::from(u16::from_be_bytes(arrays.get(..2)?.try_into().ok()?));
                let set = arrays.get(2..2 + n)?;
                if !(4..4096).contains(&n) || sets.len() >= 16 {
                    return None;
                }
                sets.push(set.to_vec());
                arrays = &arrays[2 + n..];
            }
        }
        let config = Self {
            hevc: track.hevc,
            sets,
        };
        (track.prefix == 4 && config.complete()).then_some(config)
    }

    fn description(&self, sps: &Sps) -> Option<Vec<u8>> {
        let mut body = vec![0; 78];
        body[7] = 1;
        body[24..26].copy_from_slice(&(sps.width as u16).to_be_bytes());
        body[26..28].copy_from_slice(&(sps.height as u16).to_be_bytes());
        for at in [28, 32] {
            body[at..at + 4].copy_from_slice(&[0, 72, 0, 0]);
        }
        body[41] = 1;
        body[74..78].copy_from_slice(&[0, 24, 0xff, 0xff]);
        let list = |kind: u8| self.sets.iter().filter(move |s| self.kind(s) == kind);
        let mut extra = Vec::new();
        let push = |out: &mut Vec<u8>, set: &[u8]| {
            out.extend((set.len() as u16).to_be_bytes());
            out.extend(set);
        };
        if self.hevc {
            let raw = Bits::new(list(33).next()?.get(3..)?).data;
            extra.push(1);
            extra.extend(raw.get(..12)?);
            extra.extend([0xf0, 0, 0xfc]);
            extra.push(0xfc | sps.format[0] as u8);
            extra.push(0xf8 | sps.format[1] as u8);
            extra.push(0xf8 | sps.format[2] as u8);
            extra.extend([0, 0, 0x0f, 3]);
            for kind in 32..=34 {
                extra.push(0x80 | kind);
                extra.extend((list(kind).count() as u16).to_be_bytes());
                list(kind).for_each(|s| push(&mut extra, s));
            }
        } else {
            let first = list(7).next()?;
            extra.extend([1, first[1], first[2], first[3], 0xff]);
            extra.push(0xe0 | list(7).count() as u8);
            list(7).for_each(|s| push(&mut extra, s));
            extra.push(list(8).count() as u8);
            list(8).for_each(|s| push(&mut extra, s));
            if matches!(first[1], 100 | 110 | 122 | 144) {
                extra.push(0xfc | sps.format[0] as u8);
                extra.push(0xf8 | sps.format[1] as u8);
                extra.push(0xf8 | sps.format[2] as u8);
                extra.push(0);
            }
        }
        body.extend(boxed(if self.hevc { b"hvcC" } else { b"avcC" }, &[&extra]));
        Some(boxed(if self.hevc { b"hvc1" } else { b"avc1" }, &[&body]))
    }
}

/// SEI messages: type and size prefixes that add up to the unit's length.
fn messages(nal: &[u8]) -> bool {
    let data = Bits::new(nal).data;
    let mut pos = 0;
    let number = |pos: &mut usize| {
        let mut n = 0;
        loop {
            let byte = *data.get(*pos)?;
            *pos += 1;
            n += usize::from(byte);
            if byte != 255 {
                return Some(n);
            }
        }
    };
    loop {
        let (Some(kind), Some(size)) = (number(&mut pos), number(&mut pos)) else {
            return false;
        };
        pos += size;
        if kind > 512 || pos >= data.len() {
            return false;
        }
        if data[pos] == 0x80 {
            return true;
        }
    }
}

fn boxed(name: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let n: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = ((n + 8) as u32).to_be_bytes().to_vec();
    out.extend(name);
    parts.iter().for_each(|p| out.extend(*p));
    out
}

fn words(values: &[usize]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|&v| (v as u32).to_be_bytes())
        .collect()
}

struct Frame {
    at: usize,
    len: usize,
    key: bool,
    /// Coded picture order, or None if it can't be read.
    order: Option<isize>,
}

struct Survey {
    config: Config,
    frames: Vec<Frame>,
    end: usize,
}

struct Unit {
    len: usize,
    kind: u8,
    /// This unit can only occur at the beginning of a frame.
    opens: bool,
    picture: bool,
    first: bool,
}

struct Walker<'a, 'b> {
    reader: &'a mut Reader<'b>,
    config: Config,
    end: usize,
}

impl Walker<'_, '_> {
    // A legal header and an escaped payload. Coded audio read as a length
    // rarely passes the first test and practically never the second.
    fn unit(&mut self, pos: usize, whole: bool) -> Option<Option<Unit>> {
        if pos + 7 > self.end {
            return Some(None);
        }
        let head = self.reader.read(pos, 7)?;
        let (n, a, b, c) = (be(head, 0), head[4], head[5], head[6]);
        let hevc = self.config.hevc;
        let kind = self.config.kind(&[a]);
        let legal = if hevc {
            a & 0x81 == 0 && b >> 3 == 0 && b & 7 != 0 && matches!(kind, 0..=9 | 16..=21 | 32..=40)
        } else {
            a & 0x80 == 0
                && match kind {
                    // Data partitions (2 to 4) don't occur in this container.
                    1 | 7 | 8 => true,
                    5 => a & 0x60 != 0,
                    6 | 9..=12 => a & 0x60 == 0,
                    _ => false,
                }
        };
        if !legal || !(3..=MAX_NAL).contains(&n) || n + 4 > self.end - pos {
            return Some(None);
        }
        if whole {
            for offset in (0..n).step_by(MIB) {
                // Overlap by two bytes so a split start code is still seen.
                let len = (n - offset).min(MIB + 2);
                let bytes = self.reader.read(pos + 4 + offset, len)?;
                let used = bytes.len() - bytes.iter().rev().take_while(|&&x| x == 0).count();
                if memchr::memmem::find_iter(bytes, &[0, 0])
                    .any(|i| i + 2 < used && bytes[i + 2] < 3)
                {
                    return Some(None);
                }
            }
        }
        let picture = if hevc { kind < 32 } else { kind < 6 };
        let first = picture && if hevc { c } else { b } & 0x80 != 0;
        let opens = first
            || if hevc {
                matches!(kind, 32..=35 | 39)
            } else {
                matches!(kind, 6..=9)
            };
        Some(Some(Unit {
            len: n + 4,
            kind,
            opens,
            picture,
            first,
        }))
    }

    // Recordings alternate between single frames and audio, so any position can
    // turn out to be audio. Check the syntax that each kind of unit starts with.
    fn plausible(&self, unit: &Unit, nal: &[u8]) -> Option<bool> {
        let hevc = self.config.hevc;
        if self.config.sets.iter().any(|s| s == nal) {
            return Some(true);
        }
        if unit.picture {
            return Some(if hevc {
                let mut b = Bits::new(nal.get(2..)?);
                let first = b.flag()?;
                b.bits(usize::from((16..=23).contains(&unit.kind)))?;
                nal[1] == 1 && first == unit.first && b.ue()? < 64
            } else {
                let mut b = Bits::new(nal.get(1..)?);
                let first = b.ue()? == 0;
                let kind = b.ue()?;
                let intra = matches!(kind % 5, 2 | 4);
                first == unit.first && kind < 10 && (unit.kind != 5 || intra) && b.ue()? < 32
            });
        }
        Some(match (hevc, unit.kind) {
            (false, 7) => avc_sps(nal).is_some(),
            (true, 33) => hevc_sps(nal).is_some(),
            // Picture parameters must refer to known sequence parameters.
            (false, 8) => {
                let mut b = Bits::new(nal.get(1..)?);
                b.ue()? < 256 && self.sequence(b.ue()?)
            }
            (true, 34) => {
                let mut b = Bits::new(nal.get(2..)?);
                b.ue()? < 64 && self.sequence(b.ue()?)
            }
            (true, 32) => nal.len() > 16 && nal.get(4..6)? == [0xff, 0xff],
            (false, 9) => nal.len() == 2 && nal[1] & 31 == 16,
            (true, 35) => nal.len() == 3 && nal[2] & 31 == 16,
            (false, 6) => messages(nal.get(1..)?),
            (true, 39 | 40) => messages(nal.get(2..)?),
            (false, 12) | (true, 38) => nal[1 + usize::from(hevc)..nal.len() - 1]
                .iter()
                .all(|&x| x == 0xff),
            (false, 10 | 11) | (true, 36 | 37) => nal.len() <= 2,
            _ => false,
        })
    }

    fn sequence(&self, id: usize) -> bool {
        self.config.sets.iter().any(|s| {
            let parsed = match (self.config.hevc, self.config.kind(s)) {
                (true, 33) => hevc_sps(s),
                (false, 7) => avc_sps(s),
                _ => None,
            };
            parsed.is_some_and(|p| p.0 == id)
        })
    }

    fn checked(&mut self, pos: usize, whole: bool) -> Option<Option<Unit>> {
        let Some(unit) = self.unit(pos, whole)? else {
            return Some(None);
        };
        let n = if unit.picture { 64 } else { 64 * 1024 };
        let nal = self.reader.read(pos + 4, (unit.len - 4).min(n))?.to_vec();
        Some(self.plausible(&unit, &nal).unwrap_or(false).then_some(unit))
    }

    // Sets are needed to judge the units that refer to them.
    fn learn(&mut self, pos: usize, unit: &Unit) -> Option<()> {
        if self.config.is_set(unit.kind) && unit.len < 4096 && self.config.sets.len() < 16 {
            let set = self.reader.read(pos + 4, unit.len - 4)?.to_vec();
            if !self.config.sets.contains(&set) {
                self.config.sets.push(set);
            }
        }
        Some(())
    }

    // A single match can be chance. Another one must follow shortly after it.
    fn linked(&mut self, at: usize) -> Option<bool> {
        let known = self.config.sets.len();
        let result = self.link(at);
        // The walk collects the sets again if this position is used.
        self.config.sets.truncate(known);
        result
    }

    fn link(&mut self, at: usize) -> Option<bool> {
        let mut pos = at;
        let mut picture = false;
        for _ in 0..8 {
            let Some(unit) = self.checked(pos, false)? else {
                break;
            };
            if pos == at && !unit.opens {
                return Some(false);
            }
            self.learn(pos, &unit)?;
            pos += unit.len;
            if picture && unit.opens {
                return Some(true);
            }
            picture |= unit.picture;
        }
        if !picture {
            return Some(false);
        }
        // The payload may end with this frame and its audio.
        let stop = self.end.min(pos + LINK);
        if stop == self.end {
            return Some(true);
        }
        let bytes = self.reader.read(pos, stop - pos)?.to_vec();
        for i in memchr::memchr_iter(0, &bytes) {
            if self.checked(pos + i, false)?.is_some_and(|u| u.opens) {
                return Some(true);
            }
        }
        Some(false)
    }

    fn resync(&mut self, from: usize) -> Option<Option<usize>> {
        let stop = self.end.min(from + RESYNC);
        let mut pos = from;
        while pos + 7 <= stop {
            // Most resyncs only cross one or two short audio packets.
            let window = if pos == from { LINK } else { 256 * 1024 };
            let n = window.min(stop - pos);
            let bytes = self.reader.read(pos, n)?.to_vec();
            for i in memchr::memchr_iter(0, &bytes) {
                if self.linked(pos + i)? {
                    return Some(Some(pos + i));
                }
            }
            pos += n;
        }
        Some(None)
    }

    fn order(&mut self, pos: usize, unit: &Unit, sps: &Sps) -> Option<Option<isize>> {
        let n = unit.len.min(64);
        let bytes = self.reader.read(pos + 4, n - 4)?.to_vec();
        Some(self.slice(&bytes, unit.kind, sps))
    }

    fn slice(&self, nal: &[u8], kind: u8, sps: &Sps) -> Option<isize> {
        if self.config.hevc {
            let extra = self
                .config
                .sets
                .iter()
                .find(|s| self.config.kind(s) == 34)?;
            let pps = &mut Bits::new(extra.get(2..)?);
            pps.ue()?;
            pps.ue()?;
            pps.flag()?;
            let output = pps.flag()?;
            let reserved = pps.bits(3)?;
            let b = &mut Bits::new(nal.get(2..)?);
            b.flag()?;
            if (16..=23).contains(&kind) {
                b.flag()?;
            }
            b.ue()?;
            b.bits(reserved)?;
            b.ue()?;
            b.bits(usize::from(output) + 2 * usize::from(sps.planes))?;
            return if matches!(kind, 19 | 20) {
                Some(0)
            } else {
                Some(b.bits(sps.order_bits)? as isize)
            };
        }
        let b = &mut Bits::new(nal.get(1..)?);
        b.ue()?;
        b.ue()?;
        b.ue()?;
        b.bits(2 * usize::from(sps.planes))?;
        b.bits(sps.frame_num)?;
        if !sps.progressive && b.flag()? {
            // Two fields share one sample. That grouping isn't implemented.
            return None;
        }
        if kind == 5 {
            b.ue()?;
        }
        (sps.order_type == 0)
            .then(|| b.bits(sps.order_bits))?
            .map(|v| v as isize)
    }

    fn walk(&mut self, start: usize) -> Option<(Vec<Frame>, usize)> {
        let mut frames: Vec<Frame> = Vec::new();
        let mut pos = start;
        let mut done = start;
        let mut open: Option<(Frame, bool)> = None;
        let mut close = |open: &mut Option<(Frame, bool)>, done: &mut usize| {
            if let Some((frame, true)) = open.take() {
                *done = frame.at + frame.len;
                frames.push(frame);
            }
        };
        let mut count = 0;
        let mut sps = self.config.sps();
        while pos < self.end {
            let Some(unit) = self.checked(pos, true)? else {
                close(&mut open, &mut done);
                // This position was refused, so always move on.
                match self.resync(pos + 1)? {
                    Some(next) => pos = next,
                    None => break,
                }
                continue;
            };
            if self.config.is_set(unit.kind) {
                self.learn(pos, &unit)?;
                sps = self.config.sps();
            }
            if unit.opens && open.as_ref().is_some_and(|o| o.1) {
                close(&mut open, &mut done);
            }
            if open.is_none() && !unit.opens {
                // The first slice is missing, so this can't be a whole frame.
                pos += unit.len;
                continue;
            }
            let (frame, coded) = open.get_or_insert((
                Frame {
                    at: pos,
                    len: 0,
                    key: false,
                    order: None,
                },
                false,
            ));
            if unit.first && !*coded {
                if let Some(sps) = &sps {
                    frame.order = self.order(pos, &unit, sps)?;
                }
            }
            frame.len += unit.len;
            frame.key |= if self.config.hevc {
                (16..=21).contains(&unit.kind)
            } else {
                unit.kind == 5
            };
            *coded |= unit.picture;
            pos += unit.len;
            count += 1;
            if count > MAX_SAMPLES {
                break;
            }
        }
        close(&mut open, &mut done);
        Some((frames, done))
    }
}

fn scan(reader: &mut Reader, start: usize, end: usize, given: Option<Config>) -> Option<Survey> {
    let configs = match given {
        Some(config) => vec![config],
        None => [false, true]
            .map(|hevc| Config {
                hevc,
                sets: Vec::new(),
            })
            .to_vec(),
    };
    let mut best: Option<Survey> = None;
    for config in configs {
        let mut walker = Walker {
            reader: &mut *reader,
            config,
            end,
        };
        // The first chunk may be audio.
        let Some(first) = walker.resync(start)? else {
            continue;
        };
        let (frames, end) = walker.walk(first)?;
        let bytes = |list: &[Frame]| list.iter().map(|f| f.len).sum::<usize>();
        if best
            .as_ref()
            .is_none_or(|b| bytes(&frames) > bytes(&b.frames))
        {
            best = Some(Survey {
                config: walker.config,
                frames,
                end,
            });
        }
    }
    Some(best.unwrap_or(Survey {
        config: Config::default(),
        frames: Vec::new(),
        end: start,
    }))
}

pub(crate) struct Summary {
    pub len: usize,
    pub frames: usize,
    pub width: usize,
    pub height: usize,
}

/// What an explicit rebuild could produce. Zero dimensions mean that the
/// decoder parameters are missing and must come from a reference recording.
pub(crate) fn survey(reader: &mut Reader, start: usize, end: usize) -> Option<Summary> {
    let found = scan(reader, start, end, None)?;
    let sps = found.config.sps().filter(|_| found.config.complete());
    (found.frames.len() >= 3 && found.frames.iter().any(|f| f.key)).then(|| Summary {
        // Preserve the final audio chunk when the mdat ends just after the
        // last picture. Do not claim an unbounded tail of an interrupted file.
        len: if end - found.end <= audio::MAX_GAP_BYTES
            && found
                .frames
                .windows(2)
                .any(|pair| pair[0].at + pair[0].len != pair[1].at)
        {
            end - start
        } else {
            found.end - start
        },
        frames: found.frames.len(),
        width: sps.as_ref().map_or(0, |s| s.width),
        height: sps.as_ref().map_or(0, |s| s.height),
    })
}

// Display offsets in frames. Orders restart at each key frame that resets them.
fn offsets(frames: &[Frame], bits: usize) -> Option<Vec<usize>> {
    let mut full = Vec::with_capacity(frames.len());
    let period = 1isize << bits;
    let (mut group, mut high, mut last) = (0isize, 0isize, 0isize);
    for frame in frames {
        let order = frame.order?;
        if frame.key && order == 0 {
            group += 1;
            high = 0;
        } else if order < last && last - order >= period / 2 {
            high += period;
        } else if order > last && order - last > period / 2 {
            high -= period;
        }
        last = order;
        full.push((group, high + order));
    }
    let mut rank: Vec<_> = (0..frames.len()).collect();
    rank.sort_by_key(|&i| full[i]);
    let mut shown = vec![0; frames.len()];
    for (at, &i) in rank.iter().enumerate() {
        shown[i] = at;
    }
    let delay = (0..frames.len())
        .map(|i| i.saturating_sub(shown[i]))
        .max()?;
    // A real reorder depth is at most 16 frames.
    (delay <= 16).then(|| (0..frames.len()).map(|i| shown[i] + delay - i).collect())
}

fn runs(values: impl Iterator<Item = usize>) -> Vec<usize> {
    let mut out: Vec<usize> = vec![0, 0];
    for v in values {
        if out.len() > 2 && out[out.len() - 1] == v {
            let n = out.len();
            out[n - 2] += 1;
        } else {
            out.extend([1, v]);
        }
    }
    out[1] = (out.len() - 2) / 2;
    out
}

fn full_box(name: &[u8; 4], values: &[usize]) -> Vec<u8> {
    boxed(name, &[&words(values)])
}

const IDENTITY: [usize; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x40000000];

fn data_reference() -> Vec<u8> {
    boxed(
        b"dinf",
        &[&boxed(
            b"dref",
            &[&words(&[0, 1]), &full_box(b"url ", &[1])],
        )],
    )
}

fn index(
    survey: &Survey,
    sps: &Sps,
    rate: (usize, usize),
    base: usize,
    start: usize,
    audio: Option<&audio::Audio>,
) -> Option<Vec<u8>> {
    let (scale, delta) = rate;
    let count = survey.frames.len();
    let total = count.checked_mul(delta)?;
    if total >= 1 << 32 {
        return None;
    }
    let shown = if sps.order_type == 2 {
        vec![0; count]
    } else {
        offsets(&survey.frames, sps.order_bits)?
    };
    let sizes: Vec<_> = survey.frames.iter().map(|f| f.len).collect();
    let mut stsz = vec![0, 0, count];
    stsz.extend(&sizes);
    let mut chunks = words(&[0, count]);
    let mut at = base;
    for frame in &survey.frames {
        if audio.is_some() {
            at = base + (frame.at - start);
        }
        chunks.extend((at as u64).to_be_bytes());
        at += frame.len;
    }
    let mut keys = vec![0, 0];
    keys.extend((0..count).filter(|&i| survey.frames[i].key).map(|i| i + 1));
    keys[1] = keys.len() - 2;
    let mut stbl = vec![
        boxed(
            b"stsd",
            &[&words(&[0, 1]), &survey.config.description(sps)?],
        ),
        full_box(b"stts", &[0, 1, count, delta]),
        full_box(b"stss", &keys),
        full_box(b"stsc", &[0, 1, 1, 1, 1]),
        full_box(b"stsz", &stsz),
        boxed(b"co64", &[&chunks]),
    ];
    let first = shown.first().copied().unwrap_or(0);
    let mut edit = Vec::new();
    if shown.iter().any(|&n| n != 0) {
        stbl.push(full_box(b"ctts", &runs(shown.iter().map(|&n| n * delta))));
        // Start the presentation at the first displayed frame.
        edit = boxed(
            b"edts",
            &[&full_box(b"elst", &[0, 1, total, first * delta, 0x10000])],
        );
    }
    let mut matrix = words(&IDENTITY);
    let minf = [
        full_box(b"vmhd", &[1, 0, 0]),
        data_reference(),
        boxed(b"stbl", &[&stbl.concat()]),
    ];
    let mdia = [
        full_box(b"mdhd", &[0, 0, 0, scale, total, 0x55c40000]),
        boxed(b"hdlr", &[&words(&[0, 0]), b"vide", &[0; 13]]),
        boxed(b"minf", &[&minf.concat()]),
    ];
    let mut tkhd = words(&[3, 0, 0, 1, 0, total, 0, 0, 0, 0]);
    tkhd.extend(&matrix);
    tkhd.extend(words(&[sps.width << 16, sps.height << 16]));
    let trak = [
        boxed(b"tkhd", &[&tkhd]),
        edit,
        boxed(b"mdia", &[&mdia.concat()]),
    ];
    let mut mvhd = words(&[0, 0, 0, scale, total, 0x10000, 0x01000000, 0, 0]);
    mvhd.append(&mut matrix);
    mvhd.extend(words(&[0, 0, 0, 0, 0, 0, 2 + usize::from(audio.is_some())]));
    let sound = audio.map(|a| a.track(base, total)).unwrap_or_default();
    Some(boxed(
        b"moov",
        &[
            &boxed(b"mvhd", &[&mvhd]),
            &boxed(b"trak", &[&trak.concat()]),
            &sound,
        ],
    ))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    /// One contiguous payload range, as reported by a scan.
    pub ranges: Vec<(usize, usize)>,
    /// Ranges of an intact index from the same device and settings, on the
    /// same source. Only its decoder parameters are used.
    #[serde(default)]
    pub reference: Vec<(usize, usize)>,
    /// Frames per second as a fraction. Defaults to what the stream states.
    #[serde(default)]
    pub rate: Option<(usize, usize)>,
}

/// Write a derived file through `put`, which receives consecutive bytes.
pub(crate) fn export(
    src: &Source,
    request: &Request,
    mut put: impl FnMut(&[u8]) -> io::Result<()>,
) -> Result<serde_json::Value> {
    let &[(start, len)] = &request.ranges[..] else {
        return Err("重建索引需要一段连续的视频数据".into());
    };
    let end = start
        .checked_add(len)
        .filter(|&e| e <= src.size && len > 0)
        .ok_or("视频数据范围无效")?;
    let mut given = None;
    if !request.reference.is_empty() {
        imaging::validate(
            &request
                .reference
                .iter()
                .map(|&(p, n)| (p as u64, n as u64))
                .collect::<Vec<_>>(),
            src.size as u64,
        )?;
        let mut moov = Vec::new();
        for &(at, n) in &request.reference {
            if n > scattered::MAX_INDEX - moov.len() {
                return Err("参考索引过大".into());
            }
            moov.extend(src.read_data(at, n)?);
        }
        let config = atom(&moov)
            .filter(|a| a.name == b"moov")
            .and_then(|a| Config::from_index(a.data));
        given = Some(config.ok_or("参考索引中没有可用的解码参数")?);
    }
    let mut budget = len.saturating_mul(8).max(256 * MIB);
    let mut reader = Reader::new(src, 0, &mut budget);
    let survey = scan(&mut reader, start, end, given);
    if let Some(error) = reader.error {
        return Err(error.into());
    }
    if src.unreadable(start, len) {
        return Err("视频数据包含无法读取的块，已停止重建".into());
    }
    let survey = survey.ok_or("视频数据检查量达到上限")?;
    if survey.frames.len() < 3 || !survey.frames.iter().any(|f| f.key) {
        return Err("未找到可用的连续视频帧".into());
    }
    let sps = survey
        .config
        .sps()
        .filter(|_| survey.config.complete())
        .ok_or("数据中没有唯一的解码参数，请提供同一设备、相同设置的完好视频索引")?;
    let rate = match request.rate {
        Some((n, d)) => Some(rate(n, d).ok_or("帧率无效")?),
        None => sps.rate,
    };
    let assumed = rate.is_none();
    let rate = rate.unwrap_or((30, 1));
    let video_bytes: usize = survey.frames.iter().map(|f| f.len).sum();
    let audio = if assumed || video_bytes == len {
        None
    } else {
        audio::recover(&mut reader, &survey, start, end, rate)
    };
    if let Some(error) = reader.error {
        return Err(error.into());
    }
    if src.unreadable(start, len) {
        return Err("音视频数据包含无法读取的块，已停止重建".into());
    }
    let audio_status = match &audio {
        Some(_) => "recovered",
        None if video_bytes == len => "no_gaps",
        None if assumed => "unknown_fps",
        None => "unconfirmed",
    };
    let size = if audio.is_some() { len } else { video_bytes };
    let brand = boxed(b"ftyp", &[b"isom\0\0\x02\0isommp42"]);
    let unsupported = "无法确认帧的显示顺序，暂不支持重建";
    let length = index(&survey, &sps, rate, 0, start, audio.as_ref())
        .ok_or(unsupported)?
        .len();
    let base = brand.len() + length + 16;
    let moov = index(&survey, &sps, rate, base, start, audio.as_ref()).ok_or(unsupported)?;
    let mut sha = Sha256::new();
    let mut write = |bytes: &[u8]| {
        sha.update(bytes);
        put(bytes)
    };
    write(&brand)?;
    write(&moov)?;
    write(
        &[
            &[0, 0, 0, 1][..],
            b"mdat",
            &((size + 16) as u64).to_be_bytes(),
        ]
        .concat(),
    )?;
    if audio.is_some() {
        // All gaps were parsed. Preserve the original interleaving byte for byte.
        for offset in (0..len).step_by(MIB) {
            write(&src.read_data(start + offset, MIB.min(len - offset))?)?;
        }
    } else {
        for frame in &survey.frames {
            for offset in (0..frame.len).step_by(MIB) {
                write(&src.read_data(frame.at + offset, MIB.min(frame.len - offset))?)?;
            }
        }
    }
    Ok(json!({
        "sha256": format!("{:x}", sha.finalize()),
        "derived": true,
        "frames": survey.frames.len(),
        "width": sps.width,
        "height": sps.height,
        "rate": [rate.0, rate.1],
        "rate_assumed": assumed,
        "audio": audio.as_ref().map(audio::Audio::summary),
        "audio_status": audio_status,
        "skipped": len - size,
    }))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    // From an x264 stream: 640x360, one reference order, no B frames.
    const SPS: &[u8] = &[
        0x67, 0x42, 0xc0, 0x1e, 0xda, 0x02, 0x80, 0xbf, 0xe5, 0xc0, 0x44, 0x00, 0x00, 0x03, 0x00,
        0x04, 0x00, 0x00, 0x03, 0x00, 0xc8, 0x3c, 0x58, 0xba, 0x80,
    ];
    const PPS: &[u8] = &[0x68, 0xce, 0x0f, 0xc8];

    fn payload(sets: bool, frames: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut nal = |bytes: &[u8]| {
            out.extend((bytes.len() as u32).to_be_bytes());
            out.extend(bytes);
        };
        if sets {
            nal(SPS);
            nal(PPS);
        }
        for i in 0..frames {
            // first_mb 0, slice type 7 or 5, parameter set 0.
            let (kind, head) = if i == 0 { (0x65, 0x88) } else { (0x41, 0x9a) };
            let mut slice = vec![kind, head, 0x81];
            slice.extend((0..3000).map(|n| (n * 7 + i * 13) as u8 | 1));
            nal(&slice);
        }
        out
    }

    fn rebuild(data: &[u8], request: serde_json::Value) -> Result<(Vec<u8>, serde_json::Value)> {
        let src = Source::fixture(data);
        let mut out = Vec::new();
        let info = export(&src, &serde_json::from_value(request)?, |b| {
            out.extend_from_slice(b);
            Ok(())
        })?;
        Ok((out, info))
    }

    #[test]
    fn frames_get_a_new_index_and_stay_unchanged() {
        let (_, sps) = avc_sps(SPS).unwrap();
        assert_eq!((sps.width, sps.height), (640, 360));
        let data = payload(true, 12);
        let (file, info) = rebuild(&data, json!({"ranges":[[0, data.len()]]})).unwrap();
        assert_eq!(info["frames"], 12);
        assert_eq!(info["derived"], true);
        assert_eq!(info["skipped"], 0);
        assert_eq!(info["audio_status"], "no_gaps");
        assert!(file.ends_with(&data));
        assert_eq!(check(&file), Some(true));
    }

    #[test]
    fn unrecognized_gap_is_skipped_and_counted() {
        let data = payload(true, 6);
        let cut = data.len() - 3007;
        let noise: Vec<u8> = (0..500).map(|i| (i * 31 % 251) as u8 | 0x80).collect();
        let mixed = [&data[..cut], &noise, &data[cut..]].concat();
        let (file, info) = rebuild(&mixed, json!({"ranges":[[0, mixed.len()]]})).unwrap();
        assert_eq!(
            (&info["frames"], &info["skipped"]),
            (&json!(6), &json!(500))
        );
        assert!(file.ends_with(&data));
    }

    #[test]
    fn reads_hevc_timing_from_vui() {
        // 320x240 at 25 fps, generated with x265.
        let nal = [
            0x42, 0x01, 0x01, 0x01, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 0x3c, 0xa0, 0x0a,
            8, 0x0f, 0x16, 0x59, 0x59, 0xa4, 0x93, 0x2b, 0xc0, 0x5a, 2, 0, 0, 3, 0, 2, 0, 0, 3, 0,
            0x32, 0x10,
        ];
        assert_eq!(hevc_sps(&nal).unwrap().1.rate, Some((25, 1)));
        assert_eq!(hevc_sps(&nal[..32]).unwrap().1.rate, None);
    }

    // 32 pictures at 25 fps span exactly 60 AAC packets at 48 kHz.
    fn interleaved(packet: &[u8]) -> Vec<u8> {
        let video = payload(true, 32);
        let (headers, frames) = video.split_at(video.len() - 32 * 3007);
        let mut data = headers.to_vec();
        for (i, frame) in frames.chunks_exact(3007).enumerate() {
            data.extend(frame);
            for _ in (i * 60 / 32)..((i + 1) * 60 / 32) {
                data.extend(packet);
            }
        }
        data
    }

    #[test]
    fn interleaved_aac_is_retained_and_indexed_in_place() {
        // AAC-LC silence, raw (no ADTS headers).
        let mono = &[0x01, 0x18, 0x20, 0x07][..];
        let stereo = &[0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c][..];
        for (packet, channels) in [(mono, 1), (stereo, 2)] {
            let data = interleaved(packet);
            let src = Source::fixture(&data);
            let mut budget = 4 * MIB;
            let summary = survey(&mut Reader::new(&src, 0, &mut budget), 0, data.len()).unwrap();
            assert_eq!(summary.len, data.len());
            let (file, info) = rebuild(&data, json!({"ranges":[[0, summary.len]]})).unwrap();
            assert_eq!(info["audio"]["sample_rate"], 48000);
            assert_eq!(info["audio"]["channels"], channels);
            assert_eq!(info["audio"]["packets"], 60);
            assert_eq!(info["audio"]["estimated_priming"], 0);
            assert!(file.ends_with(&data));
            let sound = find(&file, b"soun").unwrap();
            let offsets = sound + find(&file[sound..], b"co64").unwrap() + 12;
            for chunk in file[offsets..offsets + 60 * 8].chunks_exact(8) {
                let pos = u64::from_be_bytes(chunk.try_into().unwrap()) as usize;
                assert_eq!(&file[pos..pos + packet.len()], packet);
            }
        }
    }

    #[test]
    fn broken_or_mistimed_audio_keeps_only_the_pictures() {
        let mut data = interleaved(&[0x01, 0x18, 0x20, 0x07]);
        for fps in [30, 25] {
            if fps == 25 {
                data.pop();
            }
            let (file, info) =
                rebuild(&data, json!({"ranges":[[0,data.len()]], "rate":[fps,1]})).unwrap();
            assert!(info["audio"].is_null());
            assert_eq!(info["audio_status"], "unconfirmed");
            assert!(find(&file, b"soun").is_none());
            assert!(file.ends_with(&payload(true, 32)));
        }
    }

    #[test]
    fn unknown_decoder_parameters_are_never_invented() {
        let data = payload(false, 12);
        let ask = json!({"ranges":[[0, data.len()]]});
        assert!(rebuild(&data, ask).is_err());
        // The index of another recording supplies them.
        let other = payload(true, 5);
        let (donor, _) = rebuild(&other, json!({"ranges":[[0, other.len()]]})).unwrap();
        let at = find(&donor, b"moov").unwrap() - 4;
        let disk = [&data[..], &donor].concat();
        let index = [data.len() + at, be(&donor, at)];
        let ask = json!({"ranges":[[0, data.len()]], "reference":[index], "rate":[25, 1]});
        let (file, info) = rebuild(&disk, ask).unwrap();
        assert_eq!(info["rate"], json!([25, 1]));
        assert!(file.ends_with(&data) && check(&file) == Some(true));
    }

    #[test]
    fn invalid_requests_are_refused() {
        let data = payload(true, 12);
        let n = data.len();
        for ask in [
            json!({"ranges":[]}),
            json!({"ranges":[[0, 0]]}),
            json!({"ranges":[[1, n]]}),
            json!({"ranges":[[0, 100], [200, 100]]}),
            json!({"ranges":[[0, n]], "rate":[0, 1]}),
            json!({"ranges":[[0, n]], "rate":[usize::MAX, usize::MAX]}),
            json!({"ranges":[[0, n]], "reference":[[0, 64]]}),
            json!({"ranges":[[0, n]], "unknown":1}),
            json!({"ranges":[[0, 200]]}),
        ] {
            assert!(rebuild(&data, ask.clone()).is_err(), "{ask}");
        }
    }
}
