//! Host memory and per-process-tree memory, for the memory gate ([`crate::build_gate`]).
//!
//! - Linux: `MemTotal` / `MemAvailable` from `/proc/meminfo`; pressure from the available share
//!   and PSI (`/proc/pressure/memory`, the share of time all tasks stalled on memory); a
//!   process's memory is its resident set (`/proc/<pid>/statm`).
//! - macOS: `hw.memsize`; available = `kern.memorystatus_level` percent of it (what
//!   `memory_pressure` reports as free); pressure from `kern.memorystatus_vm_pressure_level`; a
//!   process's memory is its physical footprint (`proc_pid_rusage`), which counts compressed
//!   memory, unlike its resident set.

use orochi_core::MemoryPressure;

/// The host's memory now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MemSnapshot {
    pub total: u64,
    pub available: u64,
    pub pressure: MemoryPressure,
}

/// Below this share of RAM available, pressure is critical whatever the kernel says.
const CRITICAL_AVAILABLE_PCT: u64 = 5;
/// PSI `full avg10` (percent of the last 10 s all non-idle tasks stalled on memory) from which
/// pressure counts as critical, and `some avg10` from which it is a warning.
const PSI_FULL_CRITICAL: f64 = 10.0;
const PSI_SOME_WARN: f64 = 20.0;
/// With at least this share of RAM available, the kernel's pressure signal is capped at a
/// warning: stalls from reclaiming cache or a short burst are not a reason to hold builds.
const PLENTY_AVAILABLE_PCT: u64 = 25;

/// Pressure as the gate should act on it: critical needs memory to actually be scarce.
fn cap_when_plentiful(p: MemoryPressure, total: u64, available: u64) -> MemoryPressure {
    if p == MemoryPressure::Critical && total > 0 && available * 100 >= total * PLENTY_AVAILABLE_PCT
    {
        MemoryPressure::Warn
    } else {
        p
    }
}

pub fn snapshot() -> MemSnapshot {
    #[cfg(target_os = "linux")]
    {
        let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let psi = std::fs::read_to_string("/proc/pressure/memory").unwrap_or_default();
        linux_snapshot(&meminfo, &psi)
    }
    #[cfg(target_os = "macos")]
    {
        macos_snapshot()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        MemSnapshot::default()
    }
}

/// From the text of `/proc/meminfo` and `/proc/pressure/memory`.
pub fn linux_snapshot(meminfo: &str, psi: &str) -> MemSnapshot {
    let kb = |name: &str| {
        meminfo
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .and_then(|v| v.trim_start_matches(':').split_whitespace().next())
            .and_then(|n| n.parse::<u64>().ok())
            .map(|n| n * 1024)
    };
    let total = kb("MemTotal").unwrap_or(0);
    let available = kb("MemAvailable").unwrap_or(0);
    let avg10 = |kind: &str| {
        psi.lines()
            .find(|l| l.starts_with(kind))
            .and_then(|l| l.split_whitespace().find_map(|w| w.strip_prefix("avg10=")))
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    let low = total > 0 && available * 100 < total * CRITICAL_AVAILABLE_PCT;
    let pressure = if low || avg10("full") >= PSI_FULL_CRITICAL {
        MemoryPressure::Critical
    } else if avg10("some") >= PSI_SOME_WARN {
        MemoryPressure::Warn
    } else {
        MemoryPressure::Normal
    };
    MemSnapshot {
        total,
        available,
        pressure: cap_when_plentiful(pressure, total, available),
    }
}

#[cfg(target_os = "macos")]
fn sysctl_u64(name: &str) -> Option<u64> {
    let c = std::ffi::CString::new(name).ok()?;
    let mut buf = [0u8; 8];
    let mut len = buf.len();
    // SAFETY: `buf` has `len` bytes; sysctlbyname writes at most that many and updates `len`.
    let rc = unsafe {
        libc::sysctlbyname(
            c.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    match len {
        4 => Some(u64::from(u32::from_ne_bytes([
            buf[0], buf[1], buf[2], buf[3],
        ]))),
        8 => Some(u64::from_ne_bytes(buf)),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn macos_snapshot() -> MemSnapshot {
    let total = sysctl_u64("hw.memsize").unwrap_or(0);
    let level = sysctl_u64("kern.memorystatus_level")
        .unwrap_or(100)
        .min(100);
    let available = total / 100 * level;
    let low = total > 0 && level < CRITICAL_AVAILABLE_PCT;
    let pressure = match sysctl_u64("kern.memorystatus_vm_pressure_level") {
        _ if low => MemoryPressure::Critical,
        Some(4) => MemoryPressure::Critical,
        Some(2) => MemoryPressure::Warn,
        _ => MemoryPressure::Normal,
    };
    MemSnapshot {
        total,
        available,
        pressure: cap_when_plentiful(pressure, total, available),
    }
}

/// `root` and its descendants, parents before children.
pub fn process_tree(root: i32) -> Vec<i32> {
    #[cfg(target_os = "linux")]
    {
        // Parent of every process, from /proc/<pid>/stat (field 4, after the `(comm)`).
        let mut children: std::collections::HashMap<i32, Vec<i32>> = Default::default();
        if let Ok(dir) = std::fs::read_dir("/proc") {
            for e in dir.flatten() {
                let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else {
                    continue;
                };
                let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else {
                    continue;
                };
                let Some(rest) = stat.rsplit_once(')').map(|(_, r)| r) else {
                    continue;
                };
                if let Some(ppid) = rest.split_whitespace().nth(1).and_then(|p| p.parse().ok()) {
                    children.entry(ppid).or_default().push(pid);
                }
            }
        }
        walk(root, |p| children.get(&p).cloned().unwrap_or_default())
    }
    #[cfg(target_os = "macos")]
    {
        walk(root, |p| {
            let mut buf = vec![0i32; 1024];
            let bytes = (buf.len() * std::mem::size_of::<i32>()) as libc::c_int;
            // SAFETY: `buf` holds `bytes` bytes; the call writes pids into it and returns how
            // many bytes it used.
            let n = unsafe { libc::proc_listchildpids(p, buf.as_mut_ptr().cast(), bytes) };
            if n <= 0 {
                return Vec::new();
            }
            // Returns a count of pids on current macOS (bytes on some older ones): either way
            // no more than fit.
            let count = (n as usize).min(buf.len());
            buf.truncate(count);
            buf.retain(|&c| c > 0);
            buf
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        vec![root]
    }
}

#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
fn walk(root: i32, mut children: impl FnMut(i32) -> Vec<i32>) -> Vec<i32> {
    let mut out = vec![root];
    let mut i = 0;
    while i < out.len() && out.len() < 10_000 {
        for c in children(out[i]) {
            if !out.contains(&c) {
                out.push(c);
            }
        }
        i += 1;
    }
    out
}

/// Memory of one process (0 when it is gone).
pub fn process_memory(pid: i32) -> u64 {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: sysconf has no preconditions.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;
        std::fs::read_to_string(format!("/proc/{pid}/statm"))
            .ok()
            .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
            .map_or(0, |pages| pages * page)
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: a zeroed rusage_info_v2 is valid; proc_pid_rusage fills it for this flavor.
        let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::proc_pid_rusage(
                pid,
                libc::RUSAGE_INFO_V2,
                (&mut info as *mut libc::rusage_info_v2).cast(),
            )
        };
        if rc == 0 {
            info.ri_phys_footprint
        } else {
            0
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        0
    }
}

/// Memory of `root`'s whole tree.
pub fn tree_memory(root: i32) -> u64 {
    process_tree(root).into_iter().map(process_memory).sum()
}

/// Stop (`SIGSTOP`) or continue (`SIGCONT`) `root`'s tree: parents first when stopping, so
/// none starts new children meanwhile; children first when continuing.
pub fn signal_tree(root: i32, stop: bool) {
    let mut pids = process_tree(root);
    let sig = if stop { libc::SIGSTOP } else { libc::SIGCONT };
    if !stop {
        pids.reverse();
    }
    for p in pids {
        // SAFETY: kill only sends a signal, to a process of a build orochi admitted.
        unsafe {
            libc::kill(p, sig);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_numbers_and_pressure() {
        let mi = "MemTotal:       16000000 kB\nMemFree: 1 kB\nMemAvailable:    8000000 kB\n";
        let calm = "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
        let s = linux_snapshot(mi, calm);
        assert_eq!(s.total, 16_000_000 * 1024);
        assert_eq!(s.available, 8_000_000 * 1024);
        assert_eq!(s.pressure, MemoryPressure::Normal);
        let some =
            "some avg10=25.00 avg60=1 avg300=1 total=1\nfull avg10=2.00 avg60=0 avg300=0 total=0\n";
        assert_eq!(linux_snapshot(mi, some).pressure, MemoryPressure::Warn);
        let full = "some avg10=60.00 avg60=1 avg300=1 total=1\nfull avg10=30.00 avg60=0 avg300=0 total=0\n";
        // Plenty available (50 %): stalls alone are only a warning.
        assert_eq!(linux_snapshot(mi, full).pressure, MemoryPressure::Warn);
        let tight = "MemTotal:       16000000 kB\nMemAvailable:    3000000 kB\n";
        assert_eq!(
            linux_snapshot(tight, full).pressure,
            MemoryPressure::Critical
        );
        // Nearly out of memory is critical even without PSI (older kernels).
        let low = "MemTotal: 1000 kB\nMemAvailable: 40 kB\n";
        assert_eq!(linux_snapshot(low, "").pressure, MemoryPressure::Critical);
    }

    #[test]
    fn host_snapshot_is_sane() {
        let s = snapshot();
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            assert!(s.total > 0 && s.available <= s.total, "{s:?}");
        }
    }

    #[test]
    fn a_tree_is_found_measured_stopped_and_continued() {
        // sh -> sleep, with the child known only through the tree.
        let mut child = std::process::Command::new("sh")
            .args(["-c", "sleep 30 & wait"])
            .spawn()
            .unwrap();
        let root = child.id() as i32;
        let start = std::time::Instant::now();
        let mut tree = process_tree(root);
        while tree.len() < 2 && start.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(20));
            tree = process_tree(root);
        }
        assert_eq!(tree.len(), 2, "{tree:?}");
        assert!(tree_memory(root) > 0);
        let state = |pid: i32| {
            let out = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &pid.to_string()])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        signal_tree(root, true);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(state(tree[1]).starts_with('T'), "{}", state(tree[1]));
        signal_tree(root, false);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!state(tree[1]).starts_with('T'), "{}", state(tree[1]));
        for p in &tree {
            unsafe {
                libc::kill(*p, libc::SIGKILL);
            }
        }
        let _ = child.wait();
    }
}
