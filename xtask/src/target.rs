use super::{deb::Architecture, root};
use std::env;
use std::path::{Path, PathBuf};

pub const PROGRAMS: [&str; 3] = ["jiyi-recovery", "jiyi-recover", "jiyi-device"];
pub const DEFAULT_ARCHES: &str = "amd64,arm64,loong64,mips64el,mips64";

pub fn selected(input: &str) -> Vec<Architecture> {
    let names = if input == "all" {
        DEFAULT_ARCHES
    } else {
        input
    };
    let mut targets = Vec::new();
    for name in names.split(',') {
        let arch = Architecture::parse(name)
            .unwrap_or_else(|| panic!("未知架构 {name}，支持 {DEFAULT_ARCHES},loongarch64 或 all"));
        if !targets.contains(&arch) {
            targets.push(arch);
        }
    }
    targets
}

impl Architecture {
    pub fn glibc_min<'a>(self, binaries: impl Iterator<Item = &'a [u8]>) -> String {
        let baseline = if self.machine == "loongarch64" {
            36
        } else {
            28
        };
        let minor = binaries.filter_map(glibc_minor).fold(baseline, u16::max);
        format!("2.{minor}")
    }

    pub(super) fn triple(self, libc: &str) -> String {
        let suffix = if self.machine.starts_with("mips") {
            "abi64"
        } else {
            ""
        };
        format!("{}-unknown-linux-{libc}{suffix}", self.machine)
    }

    fn search_dirs(self) -> Vec<PathBuf> {
        let key = format!("JIYI_BIN_DIR_{}", self.name.to_uppercase());
        if let Some(dir) = env::var_os(key) {
            return vec![PathBuf::from(dir)];
        }
        let base = env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| root().join("target"));
        let mut dirs = vec![];
        for profile in ["release", "debug"] {
            for libc in ["gnu", "musl"] {
                dirs.push(base.join(self.triple(libc)).join(profile));
            }
            dirs.push(base.join(profile));
        }
        dirs
    }

    /// Require a complete set from a single build directory, never mix target ABIs.
    pub fn binaries(self) -> [(&'static str, Vec<u8>); 3] {
        let dir = self
            .search_dirs()
            .into_iter()
            .find(|dir| PROGRAMS.iter().all(|name| dir.join(name).is_file()))
            .unwrap_or_else(|| {
                panic!(
                    "找不到 {} 的完整程序，请先运行 cargo build --release --target {} -p jiyi-ui -p jiyi-cli -p jiyi-device，或设置 JIYI_BIN_DIR_{}",
                    self.name,
                    self.triple("gnu"),
                    self.name.to_uppercase()
                )
            });
        PROGRAMS.map(|name| {
            let path = dir.join(name);
            let data = super::read(&path);
            self.verify(&path, &data);
            (name, data)
        })
    }

    pub fn verify(self, path: &Path, data: &[u8]) {
        assert_eq!(
            elf_target(data),
            Some(self.machine),
            "{} 的 ELF 架构、位数、字节序或 ABI 与 {} 不符",
            path.display(),
            self.name
        );
    }
}

/// ELF64 executables and PIEs. MIPS N64 and LoongArch LP64D require more than e_machine.
fn elf_target(data: &[u8]) -> Option<&'static str> {
    let header = data.get(..64)?;
    if &header[..5] != b"\x7fELF\x02" || header[6] != 1 || !matches!(header[7], 0 | 3) {
        return None;
    }
    let order = header[5];
    let kind = header[16..18].try_into().unwrap();
    let machine = header[18..20].try_into().unwrap();
    let flags = header[48..52].try_into().unwrap();
    let (kind, machine, flags) = match order {
        1 => (
            u16::from_le_bytes(kind),
            u16::from_le_bytes(machine),
            u32::from_le_bytes(flags),
        ),
        2 => (
            u16::from_be_bytes(kind),
            u16::from_be_bytes(machine),
            u32::from_be_bytes(flags),
        ),
        _ => return None,
    };
    if !matches!(kind, 2 | 3) {
        return None;
    }
    match (machine, order) {
        (62, 1) => Some("x86_64"),
        (183, 1) => Some("aarch64"),
        // EF_LARCH_OBJABI_V1 and EF_LARCH_ABI_DOUBLE_FLOAT.
        (258, 1) if flags & 0xc7 == 0x43 => Some("loongarch64"),
        // N64 uses neither the O32/EABI field nor ABI2 / ON32 / 32BITMODE.
        (8, _) if flags & 0xf160 == 0 => Some(if order == 1 { "mips64el" } else { "mips64" }),
        _ => None,
    }
}

/// A native compiler may require a newer libc than the release cross toolchain.
/// Read GLIBC_2.* from the allocated ELF64 string table, excluding embedded help text.
fn glibc_minor(data: &[u8]) -> Option<u16> {
    let header = data.get(..64)?;
    let big = header[5] == 2;
    let read16 = if big {
        u16::from_be_bytes
    } else {
        u16::from_le_bytes
    };
    let read32 = if big {
        u32::from_be_bytes
    } else {
        u32::from_le_bytes
    };
    let read64 = if big {
        u64::from_be_bytes
    } else {
        u64::from_le_bytes
    };
    let offset = read64(header[40..48].try_into().ok()?) as usize;
    let size = read16(header[58..60].try_into().ok()?) as usize;
    let count = read16(header[60..62].try_into().ok()?) as usize;
    if size != 64 {
        return None;
    }
    let sections = data.get(offset..)?.get(..size * count)?;
    let strings = sections.chunks_exact(size).find(|section| {
        let kind = read32(section[4..8].try_into().unwrap());
        let flags = read64(section[8..16].try_into().unwrap());
        kind == 3 && flags & 2 != 0 // SHT_STRTAB with SHF_ALLOC
    })?;
    let start = read64(strings[24..32].try_into().ok()?) as usize;
    let length = read64(strings[32..40].try_into().ok()?) as usize;
    data.get(start..)?
        .get(..length)?
        .split(|byte| *byte == 0)
        .filter_map(|name| {
            std::str::from_utf8(name.strip_prefix(b"GLIBC_2.")?)
                .ok()?
                .parse()
                .ok()
        })
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_deps_raise_the_glibc_requirement_only_for_dynamic_symbols() {
        let mut data = vec![0; 128];
        let (header, section) = data.split_at_mut(64);
        header[5] = 2;
        header[40..48].copy_from_slice(&64u64.to_be_bytes());
        header[58..60].copy_from_slice(&64u16.to_be_bytes());
        header[60..62].copy_from_slice(&1u16.to_be_bytes());
        section[4..8].copy_from_slice(&3u32.to_be_bytes());
        section[8..16].copy_from_slice(&2u64.to_be_bytes());
        section[24..32].copy_from_slice(&128u64.to_be_bytes());
        let symbols = b"\0GLIBC_2.39\0GLIBC_2.7\0GLIBC_PRIVATE\0";
        section[32..40].copy_from_slice(&(symbols.len() as u64).to_be_bytes());
        data.extend_from_slice(symbols);
        data.extend_from_slice(b"GLIBC_2.99\0");
        let arch = Architecture::parse("mips64").unwrap();
        assert_eq!(arch.glibc_min(std::iter::once(data.as_slice())), "2.39");
    }
}
