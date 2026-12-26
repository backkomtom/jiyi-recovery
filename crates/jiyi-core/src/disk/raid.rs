use super::*;
use std::collections::HashSet;
// GF(2^8), primitive polynomial 0x11d.
fn gf(mut a: u8, mut b: u8) -> u8 {
    let mut c = 0;
    while b != 0 {
        if b & 1 != 0 {
            c ^= a
        }
        a = (a << 1) ^ if a & 128 != 0 { 0x1d } else { 0 };
        b >>= 1
    }
    c
}
fn gf_pow(mut a: u8, mut exp: u8) -> u8 {
    let mut v = 1;
    while exp > 0 {
        if exp & 1 != 0 {
            v = gf(v, a)
        }
        a = gf(a, a);
        exp >>= 1
    }
    v
}
pub struct Raid {
    pub members: Vec<Option<Member>>,
    pub options: Options,

    pub(super) unit: usize,
    pub(super) offsets: Vec<usize>,
    pub(super) lengths: Vec<usize>,
    pub metadata: Vec<mdadm::Info>,
    left: bool,
    symmetric: bool,
    pub size: usize,
}
impl Raid {
    pub fn assemble(members: Vec<Option<Member>>, opts: &Options) -> Result<Self> {
        if opts.raid == "md" {
            return mdadm::assemble(members, opts);
        }
        let count = members.len();
        let unit = if opts.stripe == 0 { 65536 } else { opts.stripe };
        if !(2..=32).contains(&count)
            || !unit.is_power_of_two()
            || !(512..=16 * MIB).contains(&unit)
            || !opts.offset.is_multiple_of(512)
        {
            return Err(
                "需要 2 至 32 个成员，条带为 512 B 至 16 MiB 的 2 次幂，起点按扇区对齐".into(),
            );
        }

        let mut names = HashSet::new();
        let mut min = usize::MAX;
        let mut total = 0usize;
        for m in members.iter().flatten() {
            if !names.insert(m.path.clone()) {
                return Err("成员路径重复".into());
            }
            let len = m
                .size
                .checked_sub(opts.offset)
                .filter(|n| *n > 0)
                .ok_or("数据起点超过成员长度")?;
            total = total.checked_add(len).ok_or("总容量溢出")?;
            min = min.min(len);
        }
        let missing = count - names.len();
        let width = match opts.raid.as_str() {
            "linear" if missing == 0 => 0,
            "0" if missing == 0 => count,
            "1" if missing < count => 1,
            "6" if count >= 4 && missing <= 2 => count - 2,
            "5" if count >= 3 && missing <= 1 => count - 1,
            "10" if count.is_multiple_of(2)
                && count >= 4
                && members
                    .chunks_exact(2)
                    .all(|pair| pair.iter().any(Option::is_some)) =>
            {
                count / 2
            }
            _ => return Err("RAID 级别、成员数量或缺失位置不支持".into()),
        };
        let size = match opts.raid.as_str() {
            "linear" => total,
            "1" => min,
            _ => (min / unit * unit).checked_mul(width).ok_or("容量溢出")?,
        };
        if size == 0 || size > i64::MAX as usize {
            return Err("条带超出成员范围".into());
        }
        let (left, symmetric) = match opts.layout.as_str() {
            "" | "left-symmetric" => (true, true),
            "left-asymmetric" => (true, false),
            "right-symmetric" => (false, true),
            "right-asymmetric" => (false, false),
            _ => return Err("未知校验布局".into()),
        };
        Ok(Self {
            lengths: members
                .iter()
                .map(|m| m.as_ref().map_or(0, |m| m.size - opts.offset))
                .collect(),
            offsets: vec![opts.offset; count],
            metadata: vec![],
            members,
            options: Options {
                members: vec![],
                ..opts.clone()
            },

            unit,

            left,
            symmetric,
            size,
        })
    }
    fn parity(&self, row: usize) -> (usize, usize) {
        let n = self.members.len();
        let p = if self.left { n - 1 - row % n } else { row % n };
        (p, (p + 1) % n)
    }
    // Linux MD native layouts number Q coefficients starting after Q, even
    // in asymmetric layouts. Work in slices to bound degraded read overhead.
    fn reconstruct(&self, dst: &mut [u8], disk: usize, off: usize) -> io::Result<()> {
        let n = self.members.len();
        let (p, q) = self.parity(off / self.unit);
        let coefficient = |i| gf_pow(2, ((i + n - q - 1) % n) as u8);
        let target = coefficient(disk);
        let other = (0..n).find(|&i| i != p && i != q && i != disk && self.members[i].is_none());
        for (chunk, out) in dst.chunks_mut(65536).enumerate() {
            let mut tmp = vec![0; out.len()];
            let mut syndrome = vec![0; out.len()];
            out.fill(0);
            for (i, m) in self.members.iter().enumerate() {
                let Some(m) = m else { continue };
                m.read(&mut tmp, off + chunk * 65536 + self.offsets[i])?;
                let c = coefficient(i);
                for ((a, b), &v) in out.iter_mut().zip(&mut syndrome).zip(&tmp) {
                    if i != q {
                        *a ^= v
                    }
                    if i != p {
                        *b ^= if i == q { v } else { gf(c, v) }
                    }
                }
            }
            if let Some(second) = other {
                let c = coefficient(second);
                let inv = gf_pow(c ^ target, 254);
                for (a, b) in out.iter_mut().zip(syndrome) {
                    *a = gf(inv, b ^ gf(c, *a))
                }
            } else if self.members[p].is_none() {
                let inv = gf_pow(target, 254);
                for (a, b) in out.iter_mut().zip(syndrome) {
                    *a = gf(inv, b)
                }
            }
        }
        Ok(())
    }
    pub fn physical(&self) -> bool {
        self.members.iter().flatten().any(|m| m.native != 0)
    }
    pub fn check(&self) -> Result<()> {
        self.members.iter().flatten().try_for_each(Member::check)
    }
    fn read_mirror(
        &self,
        first: usize,
        count: usize,
        off: usize,
        dst: &mut [u8],
    ) -> io::Result<()> {
        let mut error = io::ErrorKind::NotFound.into();
        for i in first..first + count {
            if let Some(member) = &self.members[i] {
                match member.read(dst, self.offsets[i] + off) {
                    Ok(()) => return Ok(()),
                    Err(e) => error = e,
                }
            }
        }
        dst.fill(0);
        Err(error)
    }
    pub fn read(&self, mut b: &mut [u8], mut p: usize) -> io::Result<()> {
        if b.len() > self.size.saturating_sub(p) {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let count = self.members.len();
        while !b.is_empty() {
            let stripe = p / self.unit;
            let within = p % self.unit;
            let mut take = b.len().min(self.unit - within);
            let (disk, off) = match self.options.raid.as_str() {
                "linear" => {
                    let mut pos = p;
                    let mut disk = 0;
                    for (i, &n) in self.lengths.iter().enumerate() {
                        if pos < n {
                            disk = i;
                            take = take.min(n - pos);
                            break;
                        }
                        pos -= n;
                    }
                    (disk, pos)
                }
                "0" => (stripe % count, stripe / count * self.unit + within),
                "1" => (0, p),
                "10" => {
                    let pair = stripe % (count / 2) * 2;
                    (pair, stripe / (count / 2) * self.unit + within)
                }
                "6" => {
                    let row = stripe / (count - 2);
                    let col = stripe % (count - 2);
                    let (parity, q) = self.parity(row);
                    let disk = if self.symmetric {
                        (q + 1 + col) % count
                    } else {
                        (0..count)
                            .filter(|&v| v != parity && v != q)
                            .nth(col)
                            .ok_or(io::ErrorKind::InvalidData)?
                    };
                    (disk, row * self.unit + within)
                }
                _ => {
                    let row = stripe / (count - 1);
                    let col = stripe % (count - 1);
                    let parity = if self.left {
                        count - 1 - row % count
                    } else {
                        row % count
                    };
                    let disk = if self.symmetric {
                        (parity + 1 + col) % count
                    } else {
                        col + usize::from(col >= parity)
                    };
                    (disk, row * self.unit + within)
                }
            };
            let (dst, rest) = b.split_at_mut(take);
            if self.options.raid == "1" {
                self.read_mirror(0, count, off, dst)?
            } else if self.options.raid == "10" {
                self.read_mirror(disk, 2, off, dst)?
            } else if let Some(m) = &self.members[disk] {
                m.read(dst, off + self.offsets[disk])?
            } else if self.options.raid == "6" {
                self.reconstruct(dst, disk, off)?
            } else {
                // Only a single absent RAID5 component reaches this branch.
                let mut tmp = vec![0; take];
                dst.fill(0);
                for (i, m) in self.members.iter().enumerate() {
                    let Some(m) = m else { continue };
                    m.read(&mut tmp, off + self.offsets[i])?;
                    for (a, v) in dst.iter_mut().zip(&tmp) {
                        *a ^= v
                    }
                }
            }
            b = rest;
            p += take;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    const LAYOUTS: [&str; 4] = [
        "left-symmetric",
        "left-asymmetric",
        "right-symmetric",
        "right-asymmetric",
    ];
    fn temp_files(prefix: &str, disks: &[Vec<u8>]) -> Vec<std::path::PathBuf> {
        disks
            .iter()
            .enumerate()
            .map(|(i, data)| {
                let path = std::env::temp_dir().join(format!(
                    "jiyi-raid-{}-{}-{prefix}-{i}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                fs::write(&path, data).unwrap();
                path
            })
            .collect()
    }
    fn open_members(paths: &[std::path::PathBuf], missing: &[usize]) -> Vec<Option<Member>> {
        paths
            .iter()
            .enumerate()
            .map(|(i, p)| {
                if missing.contains(&i) {
                    None
                } else {
                    let size = fs::metadata(p).unwrap().len() as usize;
                    Some(Member::block(File::open(p).unwrap(), p, size, 512).unwrap())
                }
            })
            .collect()
    }
    fn layout_flags(layout: &str) -> (bool, bool) {
        match layout {
            "left-symmetric" => (true, true),
            "left-asymmetric" => (true, false),
            "right-symmetric" => (false, true),
            "right-asymmetric" => (false, false),
            _ => unreachable!(),
        }
    }
    fn parity5(n: usize, row: usize, left: bool) -> usize {
        if left {
            n - 1 - row % n
        } else {
            row % n
        }
    }
    fn data_disk5(n: usize, row: usize, col: usize, left: bool, symmetric: bool) -> usize {
        let p = parity5(n, row, left);
        if symmetric {
            (p + 1 + col) % n
        } else {
            col + usize::from(col >= p)
        }
    }
    fn pattern(seed: usize, len: usize) -> Vec<u8> {
        (0..len)
            .map(|i| ((seed * 73 + i * 29 + (i >> 8) * 7) % 251) as u8)
            .collect()
    }
    fn cleanup(paths: &[std::path::PathBuf]) {
        for p in paths {
            let _ = fs::remove_file(p);
        }
    }

    #[test]
    fn mirrors_retry_partial_reads_only_within_the_pair() {
        for level in ["1", "10"] {
            let mut disks = vec![vec![1; 1024], vec![2; 1024]];
            if level == "10" {
                disks.extend([vec![3; 1024], vec![4; 1024]]);
            }
            let paths = temp_files(level, &disks);
            let opts = Options {
                raid: level.into(),
                stripe: 512,
                ..Default::default()
            };
            let raid = Raid::assemble(open_members(&paths, &[]), &opts).unwrap();
            fs::write(&paths[0], [1; 32]).unwrap();
            let mut got = [0; 1024];
            raid.read(&mut got, 0).unwrap();
            assert_eq!(&got[..512], &[2; 512]);
            assert_eq!(&got[512..], &[if level == "10" { 3 } else { 2 }; 512]);
            fs::write(&paths[1], []).unwrap();
            assert!(raid.read(&mut got[..512], 0).is_err());
            assert_eq!(&got[..512], &[0; 512]);
            cleanup(&paths);
        }
    }

    #[test]
    fn galois_arithmetic_inverses() {
        assert_eq!(gf(2, 0x80), 0x1d);
        assert_eq!(gf(0x57, 0x83), 0x31);
        for a in 1..=255u8 {
            let inv = gf_pow(a, 254);
            assert_eq!(gf(a, inv), 1, "inverse of {a}");
            assert_eq!(gf_pow(a, 255), 1, "pow of {a}");
        }
    }

    #[test]
    fn raid5_all_layouts_survive_single_missing_disk() {
        let n = 5usize;
        let unit = 512usize;
        let rows = 4usize;
        for layout in LAYOUTS {
            let (left, symmetric) = layout_flags(layout);
            let mut disks = vec![vec![0u8; rows * unit]; n];
            let mut expect = Vec::new();
            for row in 0..rows {
                let p = parity5(n, row, left);
                let mut parity = vec![0u8; unit];
                for col in 0..n - 1 {
                    let disk = data_disk5(n, row, col, left, symmetric);
                    let chunk = pattern(row * 10 + col, unit);
                    for (a, b) in parity.iter_mut().zip(&chunk) {
                        *a ^= *b
                    }
                    disks[disk][row * unit..(row + 1) * unit].copy_from_slice(&chunk);
                    expect.extend_from_slice(&chunk);
                }
                disks[p][row * unit..(row + 1) * unit].copy_from_slice(&parity);
            }
            let paths = temp_files(layout, &disks);
            let opts = Options {
                raid: "5".into(),
                stripe: unit,
                layout: layout.into(),
                ..Options::default()
            };
            for missing in (0..n).map(|i| vec![i]).chain(std::iter::once(vec![])) {
                let raid = Raid::assemble(open_members(&paths, &missing), &opts).unwrap();
                assert_eq!(raid.size, expect.len());
                let mut got = vec![0u8; expect.len()];
                raid.read(&mut got, 0).unwrap();
                assert_eq!(got, expect, "RAID5 {layout} missing={missing:?}");
            }
            assert!(Raid::assemble(open_members(&paths, &[0, 1]), &opts).is_err());
            cleanup(&paths);
        }
    }

    fn raid6_coeff(n: usize, q: usize, disk: usize) -> u8 {
        gf_pow(2, ((disk + n - q - 1) % n) as u8)
    }
    fn raid6_disks(
        n: usize,
        row: usize,
        left: bool,
        symmetric: bool,
    ) -> (usize, usize, Vec<usize>) {
        let p = if left { n - 1 - row % n } else { row % n };
        let q = (p + 1) % n;
        let data = if symmetric {
            (0..n - 2).map(|col| (q + 1 + col) % n).collect()
        } else {
            (0..n).filter(|&i| i != p && i != q).collect()
        };
        (p, q, data)
    }

    #[test]
    fn raid6_all_layouts_reconstruct_one_or_two_missing_disks() {
        let n = 5usize;
        let unit = 512usize;
        let rows = 3usize;
        for layout in LAYOUTS {
            let (left, symmetric) = layout_flags(layout);
            let mut disks = vec![vec![0u8; rows * unit]; n];
            let mut expect = Vec::new();
            for row in 0..rows {
                let (p, q, data) = raid6_disks(n, row, left, symmetric);
                let chunks: Vec<Vec<u8>> = (0..n - 2)
                    .map(|col| pattern(row * 10 + col + 1, unit))
                    .collect();
                let mut par = vec![0u8; unit];
                let mut qbuf = vec![0u8; unit];
                for (col, &disk) in data.iter().enumerate() {
                    let chunk = &chunks[col];
                    for (i, &v) in chunk.iter().enumerate() {
                        par[i] ^= v;
                        qbuf[i] ^= gf(raid6_coeff(n, q, disk), v);
                    }
                    disks[disk][row * unit..(row + 1) * unit].copy_from_slice(chunk);
                    expect.extend_from_slice(chunk);
                }
                disks[p][row * unit..(row + 1) * unit].copy_from_slice(&par);
                disks[q][row * unit..(row + 1) * unit].copy_from_slice(&qbuf);
            }
            let paths = temp_files(layout, &disks);
            let opts = Options {
                raid: "6".into(),
                stripe: unit,
                layout: layout.into(),
                ..Options::default()
            };
            let mut cases: Vec<Vec<usize>> = vec![vec![]];
            for a in 0..n {
                cases.push(vec![a]);
                for b in a + 1..n {
                    cases.push(vec![a, b]);
                }
            }
            for missing in cases {
                let raid = Raid::assemble(open_members(&paths, &missing), &opts).unwrap();
                assert_eq!(raid.size, expect.len());
                let mut got = vec![0u8; expect.len()];
                raid.read(&mut got, 0).unwrap();
                assert_eq!(got, expect, "RAID6 {layout} missing={missing:?}");
                let mut part = vec![0u8; 900];
                raid.read(&mut part, 1000).unwrap();
                assert_eq!(
                    &part[..],
                    &expect[1000..1900],
                    "partial {layout} {missing:?}"
                );
            }
            assert!(Raid::assemble(open_members(&paths, &[0, 1, 2]), &opts).is_err());
            cleanup(&paths);
        }
    }

    #[test]
    fn rejects_invalid_geometry_membership_and_layout() {
        let paths = temp_files("neg", &[vec![0u8; 2048], vec![0u8; 2048]]);
        let opts = Options {
            raid: "5".into(),
            stripe: 512,
            layout: "left-symmetric".into(),
            ..Options::default()
        };
        // 少于 3 个成员。
        assert!(Raid::assemble(open_members(&paths, &[]), &opts).is_err());
        let opts = Options {
            raid: "6".into(),
            stripe: 512,
            layout: "left-symmetric".into(),
            ..Options::default()
        };
        assert!(Raid::assemble(open_members(&paths, &[]), &opts).is_err());
        let opts = Options {
            raid: "0".into(),
            stripe: 513,
            layout: "left-symmetric".into(),
            ..Options::default()
        };
        assert!(Raid::assemble(open_members(&paths, &[]), &opts).is_err());
        let opts = Options {
            raid: "0".into(),
            stripe: 512,
            layout: "bogus".into(),
            ..Options::default()
        };
        assert!(Raid::assemble(open_members(&paths, &[]), &opts).is_err());
        cleanup(&paths);
    }
}
