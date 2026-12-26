//! Standalone disk images. Never resolve filenames from untrusted descriptors.
use super::*;
const HOLE: usize = usize::MAX;
const MAX_BLOCKS: usize = 8 * 1024 * 1024;
fn read(file: &File, at: usize, n: usize) -> Result<Vec<u8>> {
    if n > 64 * MIB || at > i64::MAX as usize - n {
        return Err("镜像索引超限".into());
    }
    let mut bytes = vec![0; n];
    FileExt::read_exact_at(file, &mut bytes, at as u64)?;
    Ok(bytes)
}
fn big(b: &[u8], p: usize) -> usize {
    (be(b, p) << 32) | be(b, p + 4)
}
fn dimensions(size: usize, unit: usize) -> Result<usize> {
    if size == 0
        || size > i64::MAX as usize
        || !size.is_multiple_of(512)
        || !unit.is_power_of_two()
        || !(512..=256 * MIB).contains(&unit)
        || size.div_ceil(unit) > MAX_BLOCKS
    {
        return Err("虚拟磁盘块大小、容量或映射表超限".into());
    }
    Ok(size.div_ceil(unit))
}
pub struct Image {
    pub format: &'static str,
    pub size: usize,
    unit: usize,
    blocks: Vec<usize>,
    bitmap: usize,
}
impl Image {
    pub fn open(f: &File, path: &Path, len: usize) -> Result<Option<Self>> {
        let suffix = path
            .extension()
            .and_then(|p| p.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let h = read(f, 0, len.min(512))?;
        let im = if h.starts_with(b"vhdxfile") {
            Self::vhdx(f, len)?
        } else if le(&h, 64) == 0xbeda107f {
            Self::vdi(f, &h, len)?
        } else if h.starts_with(b"KDMV") {
            Self::vmdk(f, &h, len)?
        } else if suffix == "vhd"
            || h.starts_with(b"conectix")
            || (len >= 512 && read(f, len - 512, 8)? == b"conectix")
        {
            Self::vhd(f, len)?
        } else if suffix == "vmdk"
            && path
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with("-flat.vmdk")
            && len.is_multiple_of(512)
        {
            return Ok(None);
        } else if matches!(suffix.as_str(), "vhdx" | "avhdx" | "vdi" | "vmdk" | "avhd")
            || h.starts_with(b"# Disk DescriptorFile")
        {
            return Err("不支持该虚拟盘布局。请选独立动态盘或直接选择 -flat.vmdk 数据文件".into());
        } else {
            return Ok(None);
        };
        Ok(Some(im))
    }
    pub fn read(&self, f: &File, mut dst: &mut [u8], mut pos: usize) -> io::Result<()> {
        if self.blocks.is_empty() {
            return FileExt::read_exact_at(f, dst, pos as u64);
        }
        while !dst.is_empty() {
            let base = self.blocks[pos / self.unit];
            let off = pos % self.unit;
            let n = dst.len().min(self.unit - off);
            let (buf, remaining) = dst.split_at_mut(n);
            if base == HOLE {
                buf.fill(0)
            } else {
                FileExt::read_exact_at(f, buf, (base + self.bitmap + off) as u64)?;
                if self.bitmap != 0 {
                    let mut bits = vec![0; self.bitmap];
                    FileExt::read_exact_at(f, &mut bits, base as u64)?;
                    for sector in off / 512..(off + n).div_ceil(512) {
                        if bits[sector / 8] & (0x80 >> (sector % 8)) == 0 {
                            buf[(sector * 512).saturating_sub(off)..n.min((sector + 1) * 512 - off)]
                                .fill(0)
                        }
                    }
                }
            }
            pos += n;
            dst = remaining;
        }
        Ok(())
    }
    fn vdi(f: &File, h: &[u8], len: usize) -> Result<Self> {
        if h.len() < 456
            || le(h, 68) >> 16 != 1
            || le(h, 72) < 384
            || !matches!(le(h, 76), 1 | 2)
            || h[424..440] != [0; 16]
        {
            return Err("需要独立的 VDI 1.x 固定或动态镜像".into());
        }
        let (size, unit) = (wide(h, 368), le(h, 376));
        let count = dimensions(size, unit)?;
        let (index, data, extra, used) = (le(h, 340), le(h, 344), le(h, 380), le(h, 388));
        if count != le(h, 384)
            || used > count
            || index < 72 + le(h, 72)
            || index + count * 4 > data
            || data > len
            || used > (len - data) / (unit + extra)
        {
            return Err("VDI 映射表异常".into());
        }
        let table = read(f, index, count * 4)?;
        let mut blocks = vec![];
        for e in table.chunks_exact(4) {
            blocks.push(match le(e, 0) {
                0xffffffff | 0xfffffffe => HOLE,
                i if i < used => data + i * (unit + extra) + extra,
                _ => return Err("VDI 数据块越界".into()),
            })
        }
        Ok(Self {
            format: "VDI",
            size,
            unit,
            blocks,
            bitmap: 0,
        })
    }
    fn vmdk(f: &File, h: &[u8], len: usize) -> Result<Self> {
        if h.len() != 512
            || !(1..=3).contains(&le(h, 4))
            || le(h, 8) & 0x30000 != 0
            || u16le(h, 77) != 0
            || h[72] != 0
        {
            return Err("VMDK 需已正常关闭的非压缩稀疏盘".into());
        }
        let sectors = |at| wide(h, at).checked_mul(512).ok_or("VMDK 地址溢出");
        let size = sectors(12)?;
        let unit = sectors(20)?;
        let count = dimensions(size, unit)?;
        let d = sectors(28)?;
        let n = sectors(36)?;
        if n > 0 {
            if n > 2 * MIB || d < 512 {
                return Err("VMDK 描述符异常".into());
            }
            let b = read(f, d, n)?;
            let desc = String::from_utf8_lossy(&b);
            let fields = desc.lines().map(str::trim);
            if !fields.clone().any(|l| {
                l.replace(' ', "")
                    .eq_ignore_ascii_case("parentCID=ffffffff")
            }) || fields.clone().any(|l| l.starts_with("parentFileNameHint"))
                || fields.filter(|l| l.starts_with("RW ")).count() != 1
            {
                return Err("不支持差分或分片 VMDK".into());
            }
        }
        let width = le(h, 44);
        let gd = sectors(56)?;
        let first = sectors(64)?;
        if !(16..=65536).contains(&width)
            || !width.is_power_of_two()
            || gd < 512
            || first > len
            || first < 512
        {
            return Err("VMDK 目录异常".into());
        }
        let groups = read(f, gd, count.div_ceil(width) * 4)?;
        let mut blocks = Vec::with_capacity(count);
        for row in groups.chunks_exact(4) {
            let at = le(row, 0) * 512;
            let n = width.min(count - blocks.len());
            if at == 0 {
                blocks.resize(blocks.len() + n, HOLE);
                continue;
            }
            let table = read(f, at, n * 4)?;
            for e in table.chunks_exact(4) {
                let p = le(e, 0) * 512;
                blocks.push(if p == 0 || (p == 512 && le(h, 8) & 4 != 0) {
                    HOLE
                } else if p >= first && p + unit <= len {
                    p
                } else {
                    return Err("VMDK 数据块越界".into());
                })
            }
        }
        Ok(Self {
            format: "VMDK",
            size,
            unit,
            blocks,
            bitmap: 0,
        })
    }
    fn vhd(f: &File, len: usize) -> Result<Self> {
        fn valid(data: &[u8], off: usize) -> bool {
            let sum: u32 = data
                .iter()
                .enumerate()
                .filter(|(i, _)| !(off..off + 4).contains(i))
                .map(|(_, b)| *b as u32)
                .sum();
            !sum as usize == be(data, off)
        }
        let end = len.checked_sub(512).ok_or("VHD 尾部缺失")?;
        let h = read(f, end, 512)?;
        if &h[..8] != b"conectix" || !valid(&h, 64) || h[84] != 0 {
            return Err("VHD 尾部或校验异常".into());
        }
        let size = big(&h, 48);
        if be(&h, 60) == 2
            && size > 0
            && size.checked_add(512) == Some(end)
            && read(f, 0, 512)? == h
        {
            return Ok(Self {
                format: "VHD",
                size,
                unit: size,
                blocks: vec![512],
                bitmap: 0,
            });
        }
        if be(&h, 60) == 2 && size == end && size > 0 {
            return Ok(Self {
                format: "VHD",
                size,
                unit: 0,
                blocks: vec![],
                bitmap: 0,
            });
        }
        if be(&h, 60) != 3 {
            return Err("只支持独立固定和动态 VHD".into());
        }
        let header = read(f, big(&h, 16), 1024)?;
        let unit = be(&header, 32);
        let count = dimensions(size, unit)?;
        let at = big(&header, 16);
        if &header[..8] != b"cxsparse"
            || !valid(&header, 36)
            || header[40..56] != [0; 16]
            || count > be(&header, 28)
            || at < 1536
            || at > end
            || count * 4 > end - at
        {
            return Err("VHD 动态盘头或父盘异常".into());
        }
        let bitmap = (unit / 512).div_ceil(8).next_multiple_of(512);
        let mut blocks = vec![];
        for e in read(f, at, count * 4)?.chunks_exact(4) {
            let p = be(e, 0) * 512;
            blocks.push(if be(e, 0) == 0xffffffff {
                HOLE
            } else if p >= at + count * 4 && p + bitmap + unit <= end {
                p
            } else {
                return Err("VHD 块地址无效".into());
            });
        }
        Ok(Self {
            format: "VHD",
            size,
            unit,
            blocks,
            bitmap,
        })
    }
    fn vhdx(f: &File, len: usize) -> Result<Self> {
        fn valid(b: &[u8]) -> bool {
            let mut crc = !0u32;
            for (i, &v) in b.iter().enumerate() {
                if !(4..8).contains(&i) {
                    crc ^= v as u32
                }
                for _ in 0..8 {
                    crc = if crc & 1 != 0 {
                        (crc >> 1) ^ 0x82f63b78
                    } else {
                        crc >> 1
                    }
                }
            }
            (!crc) as usize == le(b, 4)
        }
        let mut heads = vec![];
        for i in [1, 2] {
            let h = read(f, i * 65536, 4096)?;
            if &h[..4] == b"head" && valid(&h) {
                heads.push(h)
            }
        }
        let head = heads
            .into_iter()
            .max_by_key(|b| wide(b, 8))
            .ok_or("两个 VHDX 文件头均校验失败")?;
        if head[48..64] != [0; 16] || u16le(&head, 66) != 1 {
            return Err("VHDX 版本不支持或存在待回放日志".into());
        }
        let mut regions = vec![];
        for i in [3, 4] {
            let b = read(f, i * 65536, 65536)?;
            if &b[..4] == b"regi" && valid(&b) && le(&b, 8) <= 2047 {
                regions = b;
                break;
            }
        }
        if regions.is_empty() {
            return Err("VHDX 区域表校验失败".into());
        }
        let mut reserved = Vec::new();
        let log = wide(&head, 72);
        let log_len = le(&head, 68);
        if log_len != 0 {
            if log < MIB
                || !log.is_multiple_of(MIB)
                || !log_len.is_multiple_of(MIB)
                || log_len > len.saturating_sub(log)
            {
                return Err("VHDX 日志范围无效".into());
            }
            reserved.push((log, log + log_len));
        }
        let mut bat = (0, 0);
        let mut meta = (0, 0);
        for e in regions[16..].chunks_exact(32).take(le(&regions, 8)) {
            let p = wide(e, 16);
            let n = le(e, 24);
            if p < MIB || !p.is_multiple_of(MIB) || n == 0 || n > len.saturating_sub(p) {
                return Err("VHDX 区域越界".into());
            }
            reserved.push((p, p + n));
            match guid(e) {
                0x2dc27766_f623_4200_9d64_115e9bfd4a08 => bat = (p, n),
                0x8b7ca206_4790_4b9a_b8fe_575f050f886e => meta = (p, n),
                _ if le(e, 28) & 1 != 0 => return Err("未知必需区域".into()),
                _ => (),
            }
        }
        reserved.sort_unstable();
        if bat.1 == 0 || meta.1 < 65536 || reserved.windows(2).any(|pair| pair[0].1 > pair[1].0) {
            return Err("VHDX 映射与元数据区域异常".into());
        }
        let m = read(f, meta.0, 65536)?;
        let mut size = 0;
        let mut unit = 0;
        let mut sector = 0;
        if &m[..8] != b"metadata" || u16le(&m, 10) > 2047 {
            return Err("VHDX 元数据异常".into());
        }
        for e in m[32..].chunks_exact(32).take(u16le(&m, 10)) {
            let off = le(e, 16);
            let n = le(e, 20);
            if off < 65536 || off + n > meta.1 {
                return Err("VHDX 元数据越界".into());
            }
            let v = read(f, meta.0 + off, n.min(16))?;
            match guid(e) {
                0xcaa16737_fa36_4d43_b3b6_33f0aa44e76b if n == 8 => {
                    unit = le(&v, 0);
                    if le(&v, 4) & 2 != 0 {
                        return Err("差分 VHDX 需要父盘".into());
                    }
                }
                0x2fa54224_cd1b_4876_b211_5dbed83bf4b8 if n == 8 => size = wide(&v, 0),
                0x8141bf1d_a96f_4709_ba47_f233a8faab5f if n == 4 => sector = le(&v, 0),
                0xcda348c7_445d_4471_9cc9_e9885251c556 | 0xbeca12ab_b2e6_4523_93ef_c309e000c746 => {
                }
                _ if le(e, 24) & 4 != 0 => return Err("VHDX 含未支持的必需元数据".into()),
                _ => (),
            }
        }
        let count = dimensions(size, unit)?;
        if unit < MIB || !matches!(sector, 512 | 4096) || !size.is_multiple_of(sector) {
            return Err("VHDX 块或扇区大小异常".into());
        }
        let ratio = (1 << 23) * sector / unit;
        let n = (count + (count - 1) / ratio) * 8;
        if n > bat.1 {
            return Err("VHDX 块表过短".into());
        }
        let table = read(f, bat.0, n)?;
        let mut blocks = Vec::with_capacity(count);
        for i in 0..count {
            let entry = wide(&table, (i + i / ratio) * 8);
            let p = entry & !(MIB - 1);
            let next = reserved.partition_point(|&(_, end)| end <= p);
            blocks.push(match entry & 7 {
                0 | 2 | 3 => HOLE,
                6 if p >= MIB
                    && unit <= len.saturating_sub(p)
                    && reserved
                        .get(next)
                        .is_none_or(|&(start, _)| p + unit <= start) =>
                {
                    p
                }
                _ => return Err("VHDX 数据块越界、未定义或仅部分存在".into()),
            })
        }
        Ok(Self {
            format: "VHDX",
            size,
            unit,
            blocks,
            bitmap: 0,
        })
    }
}
fn guid(b: &[u8]) -> u128 {
    (le(b, 0) as u128) << 96
        | (u16le(b, 4) as u128) << 80
        | (u16le(b, 6) as u128) << 64
        | big(b, 8) as u128
}
