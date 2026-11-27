// SPDX-License-Identifier: GPL-3.0-or-later

//! Per-engine busy time of the Intel GPU from the i915 PMU (perf events).
//!
//! The counters are system-wide, so they include work submitted by every
//! process (root ones too), which the unprivileged daemon cannot see. Opening
//! them needs `CAP_PERFMON`. This is the only module of HwPulse with
//! `unsafe`: the `perf_event_open` system call has no safe wrapper.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::Path;
use std::time::Instant;

/// Engines HwPulse reports, with their PMU event names.
const ENGINES: [(&str, &str); 4] = [
    ("render", "rcs0-busy"),
    ("copy", "bcs0-busy"),
    ("video", "vcs0-busy"),
    ("video_enhance", "vecs0-busy"),
];

/// `perf_event_attr` up to `PERF_ATTR_SIZE_VER0` (64 bytes). The kernel
/// accepts this first version of the structure; all omitted fields are 0.
#[repr(C)]
#[derive(Debug, Default)]
struct PerfEventAttr {
    kind: u32,
    size: u32,
    config: u64,
    sample_period: u64,
    sample_type: u64,
    read_format: u64,
    /// Bit field (`disabled`, `inherit`, …): all clear, counting starts now.
    flags: u64,
    wakeup_events: u32,
    bp_type: u32,
    config1: u64,
}

const PERF_ATTR_SIZE_VER0: u32 = 64;
const PERF_FLAG_FD_CLOEXEC: libc::c_ulong = 8;

#[derive(Debug)]
struct Counter {
    name: &'static str,
    file: File,
    previous: Option<(u64, Instant)>,
    busy: Option<f64>,
}

/// Open i915 engine counters.
#[derive(Debug)]
pub(crate) struct GpuEngines {
    counters: Vec<Counter>,
}

impl GpuEngines {
    /// Opens the engine counters of the i915 PMU described under `pmu_dir`
    /// (normally `/sys/bus/event_source/devices/i915`). Engines that cannot
    /// be opened are skipped and logged.
    pub(crate) fn open(pmu_dir: &Path) -> Self {
        let mut counters = Vec::new();
        let (Some(kind), Some(cpu)) = (
            read_trimmed(&pmu_dir.join("type")).and_then(|v| v.parse::<u32>().ok()),
            read_trimmed(&pmu_dir.join("cpumask")).and_then(|v| first_cpu(&v)),
        ) else {
            return Self { counters };
        };
        for (name, event) in ENGINES {
            let Some(config) =
                read_trimmed(&pmu_dir.join("events").join(event)).and_then(|v| parse_config(&v))
            else {
                continue;
            };
            match open_counter(kind, config, cpu) {
                Ok(file) => counters.push(Counter {
                    name,
                    file,
                    previous: None,
                    busy: None,
                }),
                Err(error) => tracing::warn!(engine = name, %error, "cannot open i915 PMU counter"),
            }
        }
        Self { counters }
    }

    pub(crate) fn engines(&self) -> Vec<&'static str> {
        self.counters.iter().map(|c| c.name).collect()
    }

    /// Busy percentage of each engine since the previous update, refreshed
    /// at most once per second.
    pub(crate) fn busy(&mut self, now: Instant) -> BTreeMap<&'static str, f64> {
        let mut result = BTreeMap::new();
        for counter in &mut self.counters {
            let due = counter
                .previous
                .is_none_or(|(_, at)| now.duration_since(at) >= crate::rapl::MIN_WINDOW);
            if due && let Some(busy_ns) = read_u64(&mut counter.file) {
                if let Some((before, at)) = counter.previous {
                    let elapsed_ns = now.duration_since(at).as_secs_f64() * 1e9;
                    let busy = busy_ns.saturating_sub(before) as f64 / elapsed_ns;
                    counter.busy = Some((busy * 100.0).clamp(0.0, 100.0));
                }
                counter.previous = Some((busy_ns, now));
            }
            if let Some(busy) = counter.busy {
                result.insert(counter.name, busy);
            }
        }
        result
    }
}

/// Opens one system-wide counting event.
// The only `unsafe` in HwPulse (see docs/ARCHITECTURE.md): there is no safe
// wrapper for this system call.
#[allow(unsafe_code)]
fn open_counter(kind: u32, config: u64, cpu: i32) -> std::io::Result<File> {
    let attr = PerfEventAttr {
        kind,
        size: PERF_ATTR_SIZE_VER0,
        config,
        ..PerfEventAttr::default()
    };
    // SAFETY: `attr` is a valid, fully initialized `perf_event_attr` (version
    // 0 layout, `size` set accordingly) that outlives the call; the other
    // arguments are plain integers (pid -1 + a CPU = system-wide counting, no
    // group). The kernel does not keep the pointer.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_perf_event_open,
            &raw const attr,
            -1_i32,
            cpu,
            -1_i32,
            PERF_FLAG_FD_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let fd = i32::try_from(fd).map_err(|_| std::io::Error::other("descriptor out of range"))?;
    // SAFETY: `fd` was just returned by a successful `perf_event_open`, so it
    // is an open descriptor that nothing else owns.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    Ok(File::from(owned))
}

fn read_u64(file: &mut File) -> Option<u64> {
    let mut buffer = [0_u8; 8];
    file.read_exact(&mut buffer).ok()?;
    Some(u64::from_ne_bytes(buffer))
}

/// `config=0x2000` → `0x2000`.
fn parse_config(event: &str) -> Option<u64> {
    let value = event
        .split(',')
        .find_map(|term| term.trim().strip_prefix("config="))?;
    match value.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => value.parse().ok(),
    }
}

/// First CPU of a cpumask such as `0` or `0-3`.
fn first_cpu(mask: &str) -> Option<i32> {
    mask.split([',', '-']).next()?.trim().parse().ok()
}

fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attr_matches_the_kernel_version_0_layout() {
        assert_eq!(size_of::<PerfEventAttr>(), PERF_ATTR_SIZE_VER0 as usize);
    }

    #[test]
    fn parses_event_descriptions() {
        assert_eq!(parse_config("config=0x3000"), Some(0x3000));
        assert_eq!(parse_config("config=0x0"), Some(0));
        assert_eq!(parse_config("event=0x01,config=12"), Some(12));
        assert_eq!(first_cpu("0"), Some(0));
        assert_eq!(first_cpu("2-5"), Some(2));
    }

    #[test]
    fn missing_pmu_opens_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(GpuEngines::open(dir.path()).engines(), Vec::<&str>::new());
    }
}
