#[cfg(target_os = "linux")]
use std::{fs, path::Path};
const MIB: u64 = 1 << 20;
#[cfg(target_os = "macos")]
pub fn available() -> Option<u64> {
    extern "C" {
        fn mach_host_self() -> libc::mach_port_t;
    }
    static HOST: std::sync::OnceLock<libc::mach_port_t> = std::sync::OnceLock::new();
    // Inactive pages are an estimate of reclaimable cache, not a reservation.
    unsafe {
        let host = *HOST.get_or_init(|| mach_host_self());
        let mut stats: libc::vm_statistics64 = std::mem::zeroed();
        let mut count = libc::HOST_VM_INFO64_COUNT;
        let result = libc::host_statistics64(
            host,
            libc::HOST_VM_INFO64,
            (&mut stats as *mut libc::vm_statistics64).cast(),
            &mut count,
        );
        let page = libc::sysconf(libc::_SC_PAGESIZE);
        if result != 0 || page <= 0 || count < 4 {
            return None;
        }
        Some((stats.free_count as u64 + stats.inactive_count as u64) * page as u64)
    }
}
#[cfg(windows)]
pub fn available() -> Option<u64> {
    #[repr(C)]
    struct MemoryStatus {
        length: u32,
        load: u32,
        physical: u64,
        free: u64,
        other: [u64; 5],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(p: *mut MemoryStatus) -> i32;
    }
    let mut status = MemoryStatus {
        length: std::mem::size_of::<MemoryStatus>() as u32,
        load: 0,
        physical: 0,
        free: 0,
        other: [0; 5],
    };
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status.free)
}
#[cfg(target_os = "linux")]
fn kb(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        if parts.next()? != key {
            return None;
        }
        parts.next()?.parse().ok()
    })
}
#[cfg(target_os = "linux")]
fn byte_file(dir: &Path, name: &str) -> Option<u64> {
    fs::read_to_string(dir.join(name)).ok()?.trim().parse().ok()
}
#[cfg(target_os = "linux")]
pub fn available() -> Option<u64> {
    let system = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mut free = kb(&system, "MemAvailable:")
        .or_else(|| kb(&system, "MemFree:"))
        .map(|kb| kb.saturating_mul(1024));
    for line in fs::read_to_string("/proc/self/cgroup")
        .unwrap_or_default()
        .lines()
    {
        let mut fields = line.splitn(3, ':');
        let hierarchy = fields.next();
        let controllers = fields.next().unwrap_or("");
        let unified = hierarchy == Some("0") && controllers.is_empty();
        if !unified && !controllers.split(',').any(|s| s == "memory") {
            continue;
        }
        let root = Path::new(if unified {
            "/sys/fs/cgroup"
        } else {
            "/sys/fs/cgroup/memory"
        });
        let mut dir = root.to_owned();
        for piece in Path::new(fields.next().unwrap_or("")).components() {
            if let std::path::Component::Normal(s) = piece {
                dir.push(s)
            }
        }
        for folder in dir.ancestors().take_while(|p| p.starts_with(root)) {
            let (max, current, cache) = if unified {
                ("memory.max", "memory.current", "inactive_file")
            } else {
                (
                    "memory.limit_in_bytes",
                    "memory.usage_in_bytes",
                    "total_inactive_file",
                )
            };
            if let (Some(cap), Some(used)) = (byte_file(folder, max), byte_file(folder, current)) {
                let cached = kb(
                    &fs::read_to_string(folder.join("memory.stat")).unwrap_or_default(),
                    cache,
                )
                .unwrap_or(0);
                free = Some(
                    free.unwrap_or(u64::MAX)
                        .min(cap.saturating_sub(used.saturating_sub(cached))),
                );
            }
        }
    }
    free
}
pub fn budget(free: Option<u64>, used: u64) -> u64 {
    let Some(n) = free else { return 256 * MIB };
    let headroom = n.saturating_add(used);
    if headroom < 1024 * MIB {
        (headroom.saturating_sub(128 * MIB) / 2).clamp(16 * MIB, 256 * MIB)
    } else {
        (headroom / 4).min(2048 * MIB)
    }
}
