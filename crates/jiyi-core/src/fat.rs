//! Read directory records directly. Deletion can clear the FAT chain, so
//! consecutive free clusters are a candidate, never proof of continuity.
use super::*;
use std::collections::{HashMap, HashSet};

struct Volume<'a> {
    src: &'a Source,
    cluster: usize,
    data: usize,
    count: usize,
    root: usize,
    fat: usize,
    exfat: bool,
    bits: usize,
    fixed_root: usize,
    root_offset: usize,
    bitmap: Vec<u8>,
    cache: Vec<u8>,
    cache_start: usize,
    directory_clusters: HashSet<usize>,
    verified_free: std::ops::Range<usize>,
}

struct Entry {
    name: String,
    first: usize,
    size: usize,
    deleted: bool,
    directory: bool,
    continuous: bool,
    partial: bool,
}

pub fn supported(boot: &[u8]) -> bool {
    boot[510..512] == [0x55, 0xaa]
        && (&boot[3..11] == b"EXFAT   "
            || &boot[82..90] == b"FAT32   "
            || discover::legacy(boot).is_some())
}

impl<'a> Volume<'a> {
    fn open(src: &'a Source, b: &[u8]) -> Result<Self> {
        let exfat = &b[3..11] == b"EXFAT   ";
        let sector;
        let per;
        let data;
        let count;
        let root;
        let fat;
        let fat_len;
        let sectors;
        let copies;
        let mut bits = 32;
        let mut fixed_root = 0;
        if exfat {
            if !(9..=12).contains(&b[108]) || b[109] > 25 - b[108] || b[110] != 1 {
                return Err("暂不支持此 exFAT 布局".into());
            }
            sector = 1usize << b[108];
            per = 1usize << b[109];
            fat = le(b, 80);
            fat_len = le(b, 84);
            data = le(b, 88);
            count = le(b, 92);
            root = le(b, 96);
            sectors = wide(b, 72);
            copies = 1;
        } else if let Some((width, total)) = discover::legacy(b) {
            bits = width;
            sector = u16le(b, 11);
            per = b[13] as usize;
            copies = b[16] as usize;
            fat = u16le(b, 14);
            fat_len = u16le(b, 22);
            fixed_root = u16le(b, 17) * 32;
            data = fat + fat_len * copies + fixed_root.div_ceil(sector);
            root = 0;
            sectors = total as usize;
            count = (sectors - data) / per;
        } else {
            sector = u16le(b, 11);
            per = b[13] as usize;
            copies = b[16] as usize;
            if !matches!(sector, 512 | 1024 | 2048 | 4096)
                || !per.is_power_of_two()
                || !(1..=2).contains(&copies)
                || u16le(b, 17) != 0
                || u16le(b, 22) != 0
                || u16le(b, 40) & 0x80 != 0
            {
                return Err("FAT32 卷参数不支持".into());
            }
            fat = u16le(b, 14);
            fat_len = le(b, 36);
            data = fat + fat_len * copies;
            sectors = le(b, 32);
            count = sectors.saturating_sub(data) / per;
            root = le(b, 44);
        }
        if fat == 0
            || count == 0
            || count > 0xfffffff5
            || sectors > src.size / sector
            || fat + fat_len * copies > data
            || (count + 2) * bits > fat_len * sector * 8
            || data + count * per > sectors
            || fixed_root == 0 && !(2..count + 2).contains(&root)
        {
            return Err("卷长度、分配表或根目录地址异常".into());
        }
        let mut volume = Self {
            src,
            cluster: sector * per,
            data: data * sector,
            count,
            root,
            fat: fat * sector,
            exfat,
            bits,
            fixed_root,
            root_offset: (fat + copies * fat_len) * sector,
            bitmap: Vec::new(),
            cache: Vec::new(),
            cache_start: 0,
            directory_clusters: HashSet::new(),
            verified_free: 0..0,
        };
        if exfat {
            let root = volume.directory(root, 0, false, false)?;
            // Bootstrap reads the root before its allocation bitmap is known.
            // The normal traversal must validate the chain again against it.
            volume.directory_clusters.clear();
            let bitmap = root
                .chunks_exact(32)
                .take_while(|e| e[0] != 0)
                .find(|e| e[0] == 0x81 && e[1] == 0)
                .ok_or("缺少 exFAT 簇分配位图")?;
            let needed = count.div_ceil(8);
            if needed > 128 * MIB || wide(bitmap, 24) < needed {
                return Err("exFAT 位图长度不支持".into());
            }
            let mut at = le(bitmap, 20);
            let mut seen = HashSet::new();
            while volume.bitmap.len() < needed {
                if !volume.valid(at) || !seen.insert(at) {
                    return Err("exFAT 位图链损坏".into());
                }
                let n = volume.cluster.min(needed - volume.bitmap.len());
                volume.bitmap.extend(src.read(volume.position(at), n)?);
                at = volume.next(at)?;
            }
        }
        Ok(volume)
    }

    fn valid(&self, n: usize) -> bool {
        (2..self.count + 2).contains(&n)
    }
    fn position(&self, n: usize) -> usize {
        self.data + (n - 2) * self.cluster
    }
    fn next(&mut self, n: usize) -> Result<usize> {
        self.src.budget.probes(1)?;
        let at = n * self.bits / 8;
        let bytes = self.bits.div_ceil(8);
        if at < self.cache_start || at + bytes > self.cache_start + self.cache.len() {
            let end = ((self.count + 2) * self.bits).div_ceil(8);
            self.cache = self.src.read(self.fat + at, (end - at).min(65536))?;
            self.cache_start = at;
        }
        let i = at - self.cache_start;
        let value = match self.bits {
            12 => (u16le(&self.cache, i) >> (4 * (n % 2))) & 0xfff,
            16 => u16le(&self.cache, i),
            _ if self.exfat => le(&self.cache, i),
            _ => le(&self.cache, i) & 0x0fffffff,
        };
        let reserved = match self.bits {
            12 => 0xff0,
            16 => 0xfff0,
            _ if self.exfat => 0xfffffff0,
            _ => 0xffffff0,
        };
        Ok(if value >= reserved { usize::MAX } else { value })
    }
    fn used(&mut self, n: usize) -> Result<bool> {
        if !self.exfat {
            return Ok(self.next(n)? != 0);
        }
        self.src.budget.probes(1)?;
        let bit = n - 2;
        Ok(self.bitmap[bit / 8] & (1 << (bit % 8)) != 0)
    }
    fn directory(
        &mut self,
        first: usize,
        bytes: usize,
        deleted: bool,
        continuous: bool,
    ) -> Result<Vec<u8>> {
        if first == 0 && self.fixed_root != 0 {
            self.src.budget.directory(self.fixed_root)?;
            return Ok(self.src.read(self.root_offset, self.fixed_root)?);
        }
        let mut out = vec![];
        let mut n = first;
        while self.valid(n) {
            if out.len() + self.cluster > 64 * MIB {
                return Err("单个目录过大，已停止目录读取".into());
            }
            if (!self.exfat || !self.bitmap.is_empty()) && self.used(n)? == deleted {
                break;
            }
            if !self.directory_clusters.insert(n) {
                break;
            }
            self.src.budget.directory(self.cluster)?;
            let block = self.src.read(self.position(n), self.cluster)?;
            let end = block.chunks_exact(32).any(|e| e[0] == 0);
            out.extend(block);
            if end || (bytes != 0 && out.len() >= bytes) {
                break;
            }
            // Once a FAT32 directory chain is cleared only the first cluster is known.
            if deleted && !continuous {
                break;
            }
            n = if continuous { n + 1 } else { self.next(n)? };
        }
        Ok(out)
    }
    fn readable(&mut self, entry: &Entry) -> Result<bool> {
        let n = entry.size.div_ceil(self.cluster);
        if n == 0 || !self.valid(entry.first) || n > self.count + 2 - entry.first {
            return Ok(false);
        }
        let end = entry.first + n;
        // Large deleted files often have overlapping entries. Never infer that
        // the middle is free from a sample. Skip only a fully verified run.
        let mut index = entry.first;
        if entry.deleted && self.verified_free.contains(&index) {
            index = self.verified_free.end;
        }
        if end.saturating_sub(index) > 4096 && self.used(end - 1)? == entry.deleted {
            return Ok(false);
        }
        for index in index..end {
            if self.used(index)? == entry.deleted {
                return Ok(false);
            }
            if entry.deleted {
                if index != self.verified_free.end {
                    self.verified_free.start = index;
                }
                self.verified_free.end = index + 1;
            }
            if !entry.deleted
                && !entry.continuous
                && index < end - 1
                && self.next(index)? != index + 1
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name
            .chars()
            .any(|c| c.is_control() || c == '/' || c == '\\')
}

fn long_name(parts: &[&[u8]], short: &[u8], deleted: bool) -> Option<(String, bool)> {
    if parts.is_empty() || parts.len() > 20 {
        return None;
    }
    let checksum = parts[0][13];
    let mut name = Vec::new();
    for (i, part) in parts.iter().rev().enumerate() {
        let sequence = (i + 1) as u8 | if i + 1 == parts.len() { 64 } else { 0 };
        if part[0] != if deleted { 0xe5 } else { sequence }
            || part[13] != checksum
            || part[12] != 0
            || u16le(part, 26) != 0
        {
            return None;
        }
        for index in [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30] {
            name.push(u16le(part, index) as u16);
        }
    }
    let mut first = checksum;
    for &byte in short[1..11].iter().rev() {
        first = first.wrapping_sub(byte).rotate_left(1);
    }
    if (!deleted && first != short[0]) || first == 0 || first == 0xe5 {
        return None;
    }
    if let Some(end) = name.iter().position(|v| *v == 0) {
        if end < name.len() - 13 || name[end + 1..].iter().any(|&v| v != 0xffff) {
            return None;
        }
        name.truncate(end);
    }
    if name.len() > 255 || name.contains(&0xffff) {
        return None;
    }
    let name = String::from_utf16(&name).ok()?;
    if !valid_name(&name) {
        return None;
    }
    if !deleted {
        return Some((name, false));
    }
    // The checksum alone always yields a first byte. Cross-check independent
    // evidence, including aliases without a numeric suffix. OEM case folding
    // and transliteration depend on the missing code page.
    if first != 5 && (first <= b' ' || br"*+,./:;<=>?[\]|".contains(&first) || first == b'"') {
        return None;
    }
    let (stem, ext) = name.rsplit_once('.').unwrap_or((&name, ""));
    let initial = stem
        .as_bytes()
        .first()
        .filter(|ch| ch.is_ascii_alphanumeric());
    if initial.is_some_and(|ch| !ch.eq_ignore_ascii_case(&first)) {
        return None;
    }
    let plain_ext = ext.bytes().all(|ch| ch.is_ascii_alphanumeric());
    // Hand-assigned short names of non-ASCII files may even use a different
    // extension. Keep the long name with partial confidence in that case.
    if initial.is_some()
        && plain_ext
        && !short[8..11]
            .trim_ascii_end()
            .eq_ignore_ascii_case(&ext.as_bytes()[..ext.len().min(3)])
    {
        return None;
    }
    let uncertain = initial.is_none() || !plain_ext || !short[1..11].is_ascii();
    Some((name, uncertain))
}

fn fat_entry(e: &[u8], parts: &[&[u8]]) -> Option<Entry> {
    if e[11] & 0xc8 != 0 || e[0] == b'.' {
        return None;
    }
    let deleted = e[0] == 0xe5;
    let (name, partial) = if let Some(long) = long_name(parts, e, deleted) {
        long
    } else {
        let mut short = e[..11].to_vec();
        if deleted {
            short[0] = b'_';
        }
        // Keep a recoverable entry even if the original OEM code page is unknown.
        let partial = deleted || !short.is_ascii();
        for byte in &mut short {
            if !byte.is_ascii() {
                *byte = b'_';
            }
        }
        let mut name = std::str::from_utf8(&short[..8]).ok()?.trim_end().to_owned();
        let mut extension = std::str::from_utf8(&short[8..]).ok()?.trim_end().to_owned();
        if e[12] & 8 != 0 {
            name.make_ascii_lowercase();
        }
        if e[12] & 16 != 0 {
            extension.make_ascii_lowercase();
        }
        if !extension.is_empty() {
            name.push('.');
            name.push_str(&extension);
        }
        (name, partial)
    };
    Some(Entry {
        name,
        deleted,
        directory: e[11] & 16 != 0,
        first: (u16le(e, 20) << 16) | u16le(e, 26),
        size: le(e, 28),
        continuous: false,
        partial,
    })
}

fn exfat_entry(set: &[u8]) -> Option<Entry> {
    let deleted = set[0] == 5;
    let active = if deleted { 0 } else { 128 };
    let stream = set.get(32..64)?;
    let length = stream[3] as usize;
    if stream[0] != active + 64 || length == 0 || set.len() != 64 + length.div_ceil(15) * 32 {
        return None;
    }
    // Restore the in-use bits in memory for the original entry-set checksum.
    let mut checksum = 0u16;
    for (i, &v) in set.iter().enumerate() {
        if i == 2 || i == 3 {
            continue;
        }
        let byte = if i % 32 == 0 { v | 128 } else { v };
        checksum = checksum.rotate_right(1).wrapping_add(byte as u16);
    }
    if checksum as usize != u16le(set, 2) || wide(stream, 8) != wide(stream, 24) {
        return None;
    }
    let mut units = vec![];
    for part in set[64..].chunks_exact(32) {
        if part[0] != active + 65 {
            return None;
        }
        units.extend((2..32).step_by(2).map(|i| u16le(part, i) as u16));
    }
    let name = String::from_utf16(&units[..length]).ok()?;
    Some(Entry {
        name,
        first: le(stream, 20),
        size: wide(stream, 24),
        directory: set[4] & 16 != 0,
        deleted,
        continuous: stream[1] & 2 != 0,
        partial: false,
    })
}

fn entries(data: &[u8], exfat: bool) -> impl Iterator<Item = Entry> + '_ {
    let mut parts = vec![];
    data.chunks_exact(32)
        .take_while(|e| e[0] != 0)
        .enumerate()
        .filter_map(move |(i, e)| {
            if exfat {
                if !matches!(e[0], 5 | 0x85) || !(2..=18).contains(&e[1]) {
                    return None;
                }
                return exfat_entry(data.get(i * 32..(i + 1 + e[1] as usize) * 32)?);
            }
            if e[11] == 15 {
                if e[0] != 0xe5 && e[0] & 64 != 0
                    || parts.last().is_some_and(|prev: &&[u8]| prev[13] != e[13])
                {
                    parts.clear();
                }
                if parts.len() < 21 {
                    parts.push(e);
                }
                return None;
            }
            let entry = fat_entry(e, &parts);
            parts.clear();
            entry
        })
}

pub fn recover(
    src: &Source,
    boot: &[u8],
    action: &str,
    targets: &HashMap<usize, usize>,
) -> Result<()> {
    // Retry a valid independent BPB when the primary passes geometry but
    // its allocation table or exFAT bitmap is unreadable.
    let mut fs = Volume::open(src, boot).or_else(|error| {
        match discover::backup(&src.file, src.base as u64, src.size as u64)? {
            Some((alt, _)) if alt != boot => Volume::open(src, &alt),
            _ => Err(error),
        }
    })?;
    let only_matches = action == "link";
    let mut pending = vec![(String::new(), fs.root, 0, false, false, false)];
    let mut visited = HashSet::new();
    let mut hits = 0;
    while let Some((path, first, size, deleted, continuous, partial)) = pending.pop() {
        if !visited.insert(first) {
            continue;
        }
        let data = fs.directory(first, size, deleted, continuous)?;
        src.budget.probes(data.len() / 32)?;
        for mut e in entries(&data, fs.exfat) {
            if fs.bits < 32 {
                e.first &= 0xffff;
            }
            if !fs.valid(e.first) || !valid_name(&e.name) {
                continue;
            }
            let name = if path.is_empty() {
                e.name.clone()
            } else {
                format!("{path}/{}", e.name)
            };
            if name.len() > 4000 || name.matches('/').count() > 60 {
                continue;
            }
            e.deleted |= deleted;
            if e.directory {
                if fs.used(e.first)? == e.deleted {
                    continue;
                }
                pending.push((
                    name,
                    e.first,
                    e.size,
                    e.deleted,
                    e.continuous,
                    partial || e.partial,
                ));
                if pending.len() + visited.len() > 250000 {
                    return Err("目录数量达到上限".into());
                }
                continue;
            }
            let p = fs.position(e.first);
            if (only_matches || !e.deleted) && targets.get(&p) != Some(&e.size) {
                continue;
            }
            if !fs.readable(&e)? {
                continue;
            }
            let mut why = if fs.exfat {
                "exFAT 目录项组校验通过"
            } else {
                match fs.bits {
                    12 => "FAT12 固定根目录与目录项",
                    16 => "FAT16 固定根目录与目录项",
                    _ => "FAT32 目录项",
                }
            }
            .to_owned();
            if e.partial || partial {
                why.push_str(" · 路径中有名称无法完整核对，缺失或无法解码的短名字符用下划线占位");
            }
            if e.deleted {
                why.push_str(" · 簇未分配，按连续位置读取，请复核内容");
            } else {
                why.push_str(" · 当前文件仍在使用");
            }
            let state = if partial || e.partial {
                "partial"
            } else {
                "full"
            };
            let grade = if state == "partial" || (!e.continuous && e.size > fs.cluster) {
                "C"
            } else {
                "B"
            };
            src.emit(
                json!({"name":name,"ranges":[[p,e.size]],"time":0,"grade":grade,"why":why,
                "current":!e.deleted,"match_only":only_matches||!e.deleted,"path_state":state}),
            )?;
            hits += 1;
            if hits > MAX_HITS {
                return Err("候选数量超过本版上限".into());
            }
        }
    }
    src.emit(json!({"position":src.size}))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named_entry(alias: &[u8; 11], name: &str, deleted: bool) -> Entry {
        let mut pair = [0u8; 64];
        let (long, short) = pair.split_at_mut(32);
        short[..11].copy_from_slice(alias);
        long[0] = 0x41;
        long[11] = 15;
        long[13] = alias
            .iter()
            .fold(0u8, |sum, byte| sum.rotate_right(1).wrapping_add(*byte));
        let mut units = name.encode_utf16().chain([0]);
        for index in [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30] {
            long[index..index + 2].copy_from_slice(&units.next().unwrap_or(0xffff).to_le_bytes());
        }
        if deleted {
            long[0] = 0xe5;
            short[0] = 0xe5;
        }
        let entry = entries(&pair, false).next().unwrap();
        entry
    }

    #[test]
    fn deleted_aliases_need_independent_name_evidence() {
        let alias = b"FILE    TXT";
        for stale in ["mile.txt", "file.png"] {
            let entry = named_entry(alias, stale, true);
            assert_eq!(entry.name, "_ILE.TXT");
            assert!(entry.partial);
        }
        assert_eq!(
            named_entry(b"FILE~1  TXT", "mile.txt", true).name,
            "_ILE~1.TXT"
        );
        let entry = named_entry(alias, "File.txt", true);
        assert_eq!(entry.name, "File.txt");
        assert!(!entry.partial);
        let entry = named_entry(b"REPORT00DAT", "中文.txt", true);
        assert_eq!(entry.name, "中文.txt");
        assert!(entry.partial);
        assert!(!named_entry(alias, "中文.txt", false).partial);
        assert!(named_entry(b"F\x81LE    TXT", "File.txt", true).partial);
        assert_eq!(
            named_entry(b"F\x81LE    TXT", "mile.txt", true).name,
            "__LE.TXT"
        );
    }

    fn image() -> Vec<u8> {
        let mut data = vec![0; 8192 * 512];
        data[11..13].copy_from_slice(&512u16.to_le_bytes());
        data[13] = 1;
        data[14] = 1;
        data[16] = 1;
        data[17] = 16;
        data[19..21].copy_from_slice(&8192u16.to_le_bytes());
        data[21] = 0xf8;
        data[22] = 32;
        data[510..512].copy_from_slice(&[85, 170]);
        data
    }

    #[test]
    fn deleted_files_charge_cached_fat_probes_and_check_the_middle() {
        let mut data = image();
        let root = &mut data[33 * 512..34 * 512];
        for record in root.chunks_exact_mut(32) {
            record[..11].copy_from_slice(b"_ILE    TXT");
            record[0] = 0xe5;
            record[26] = 2;
            record[28..32].copy_from_slice(&(5000u32 * 512).to_le_bytes());
        }
        let src = Source::fixture(&data);
        src.budget.restrict(MIB, 32);
        let error = recover(&src, &data[..512], "quick", &HashMap::new()).unwrap_err();
        assert!(error.to_string().contains("解析次数"));

        let first = entries(&data[33 * 512..34 * 512], false).next().unwrap();
        let src = Source::fixture(&data);
        let mut fs = Volume::open(&src, &data[..512]).unwrap();
        src.budget.restrict(MIB, 5010);
        for _ in 0..32 {
            assert!(fs.readable(&first).unwrap());
        }
        data[512 + 2000 * 2] = 1;
        let src = Source::fixture(&data);
        let mut fs = Volume::open(&src, &data[..512]).unwrap();
        assert!(!fs.readable(&first).unwrap());
    }

    #[test]
    fn shared_directory_tail_is_read_only_once() {
        let mut data = image();
        data[516..520].copy_from_slice(&[3, 0, 255, 255]);
        data[34 * 512..35 * 512].fill(0xe5);
        let src = Source::fixture(&data);
        let mut fs = Volume::open(&src, &data[..512]).unwrap();
        assert_eq!(fs.directory(2, 0, false, false).unwrap().len(), 1024);
        assert!(fs.directory(3, 0, false, false).unwrap().is_empty());
    }
}
