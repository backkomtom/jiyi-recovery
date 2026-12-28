//! Allocation geometry read from an intact boot sector or superblock. A file
//! can only be cut between allocation units, which removes most wrong cuts.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Region {
    pub start: usize,
    pub end: usize,
    /// Bytes per allocation unit and the offset of any unit modulo that size.
    pub unit: usize,
    pub phase: usize,
}

fn region(head: &[u8], start: usize, len: usize) -> Option<Region> {
    let boot = head.get(..512)?;
    let (unit, data) = if &boot[3..11] == b"EXFAT   " {
        if !(9..=12).contains(&boot[108]) || boot[109] > 25 - boot[108] {
            return None;
        }
        (1usize << (boot[108] + boot[109]), le(boot, 88) << boot[108])
    } else if &boot[3..11] == b"NTFS    " {
        let sector = u16le(boot, 11);
        let per = match boot[13] {
            n @ 1..=128 => usize::from(n),
            n @ 244..=255 => 1usize << (256 - usize::from(n)),
            _ => return None,
        };
        if !matches!(sector, 512 | 1024 | 2048 | 4096) {
            return None;
        }
        (sector * per, 0)
    } else if head.get(1080..1082) == Some(b"\x53\xef") {
        let shift = le(head, 1024 + 24);
        if shift > 6 {
            return None;
        }
        (1024usize << shift, 0)
    } else if boot[510..512] == [0x55, 0xaa] {
        let sector = u16le(boot, 11);
        let per = usize::from(boot[13]);
        let copies = usize::from(boot[16]);
        if !matches!(sector, 512 | 1024 | 2048 | 4096)
            || !per.is_power_of_two()
            || !(1..=2).contains(&copies)
            || u16le(boot, 14) == 0
        {
            return None;
        }
        let table = if &boot[82..90] == b"FAT32   " {
            le(boot, 36)
        } else if discover::legacy(boot).is_some() {
            u16le(boot, 22)
        } else {
            return None;
        };
        let root = (u16le(boot, 17) * 32).div_ceil(sector);
        (
            sector * per,
            (u16le(boot, 14) + table * copies + root) * sector,
        )
    } else {
        return None;
    };
    (unit.is_power_of_two() && unit <= 32 * MIB && data < len).then_some(Region {
        start,
        end: start + len,
        unit,
        phase: (start + data) % unit,
    })
}

/// Regions of the volumes whose metadata survives. Damaged or unknown volumes
/// are simply absent, and the solver falls back to 4 KiB cuts.
pub(crate) fn regions(src: &Source) -> Vec<Region> {
    let read = |start: usize, len: usize| {
        let head = src.read_data(start, 2048.min(len)).ok()?;
        region(&head, start, len)
    };
    if let Some(whole) = read(0, src.size) {
        return vec![whole];
    }
    // Volume discovery uses absolute offsets, so only query whole devices.
    if src.base != 0 {
        return Vec::new();
    }
    discover::volumes(&src.file, src.size as u64)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(_, v)| {
            let (start, len) = (v.base as usize, v.len as usize);
            (start < src.size).then(|| read(start, len.min(src.size - start)))?
        })
        .collect()
}

/// FAT data areas can start at any sector. Shift the block grid of the whole
/// scan when every known volume agrees on the same offset within 4 KiB.
pub(crate) fn grid(regions: &[Region]) -> usize {
    let phase = |r: &Region| r.phase % BLOCK.min(r.unit);
    let Some(first) = regions.iter().max_by_key(|r| r.end - r.start) else {
        return 0;
    };
    let value = first.phase % BLOCK;
    if first.unit >= BLOCK && regions.iter().all(|r| r.unit < BLOCK || phase(r) == value) {
        value
    } else {
        0
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    pub(crate) fn fat32(reserved: u16, per: u8, table: u32) -> Vec<u8> {
        let mut b = vec![0; 4096];
        b[11..13].copy_from_slice(&512u16.to_le_bytes());
        b[13] = per;
        b[14..16].copy_from_slice(&reserved.to_le_bytes());
        b[16] = 2;
        b[36..40].copy_from_slice(&table.to_le_bytes());
        b[82..90].copy_from_slice(b"FAT32   ");
        b[510..512].copy_from_slice(&[0x55, 0xaa]);
        b
    }

    #[test]
    fn data_area_offsets_define_the_cut_grid() {
        let mut image = fat32(35, 64, 1001);
        image.resize(4 * MIB, 0);
        let found = regions(&Source::fixture(&image));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].unit, 32768);
        assert_eq!(found[0].phase, (35 + 2002) * 512 % 32768);
        assert_eq!(grid(&found), (35 + 2002) * 512 % 4096);
        // Damaged geometry must not constrain anything.
        image[13] = 3;
        assert!(regions(&Source::fixture(&image)).is_empty());
        assert_eq!(grid(&[]), 0);
    }

    #[test]
    fn small_units_never_move_the_grid() {
        let small = Region {
            start: 0,
            end: MIB,
            unit: 512,
            phase: 0,
        };
        assert_eq!(grid(&[small]), 0);
        let shifted = Region {
            unit: 32768,
            phase: 512,
            ..small
        };
        assert_eq!(grid(&[shifted]), 512);
        assert_eq!(
            grid(&[
                shifted,
                Region {
                    phase: 0,
                    ..shifted
                }
            ]),
            0
        );
    }
}
