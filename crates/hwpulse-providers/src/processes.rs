// SPDX-License-Identifier: GPL-3.0-or-later

//! The process list (ADR 0012): CPU, memory and disk I/O from `/proc`, and
//! GPU use and VRAM per process from NVML.
//!
//! Not a [`crate::Provider`]: processes come and go every second, so they
//! are not metrics. The daemon calls [`ProcessScanner::scan`] only while a
//! client shows the list (every 2 s), and rates are deltas between two
//! consecutive scans. `/proc/<pid>/io` of other users' processes needs
//! `CAP_SYS_PTRACE`: those values come from the privileged service when the
//! user enabled it, and are unknown otherwise.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use nvml_wrapper::Nvml;
use nvml_wrapper::enums::device::UsedGpuMemory;

use crate::SysRoot;
use crate::runtime_pm::{Access, RuntimePm};
use crate::sysfs::{list_dir, read_trimmed};

const NVIDIA_VENDOR: &str = "0x10de";
/// `PF_KTHREAD` in the `flags` field of `/proc/<pid>/stat`.
const KERNEL_THREAD: u64 = 0x0020_0000;

/// One process, as shown in the list.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessRow {
    pub pid: u32,
    pub name: String,
    pub user: String,
    /// Share of the whole processor (all cores), 0–100, like GNOME's
    /// System Monitor.
    pub cpu: f64,
    /// Resident memory in bytes.
    pub rss: u64,
    /// Disk reads and writes in bytes per second; `None` when not readable.
    pub read_rate: Option<f64>,
    pub write_rate: Option<f64>,
    /// NVIDIA SM use in percent; `None` when the process does not use it.
    pub gpu: Option<f64>,
    /// VRAM in bytes; `None` when the process holds none.
    pub vram: Option<u64>,
    /// Parent process (0 for those the kernel starts).
    pub ppid: u32,
    /// The application the process's systemd unit is named after (see
    /// [`unit_app`]); `None` when the unit names none.
    pub app: Option<String>,
}

/// Counters remembered between scans.
#[derive(Debug, Clone)]
struct Previous {
    /// `starttime` from `stat`: a reused pid gets a new one.
    start: u64,
    cpu_ticks: u64,
    io: Option<(u64, u64)>,
    /// Full name when `comm` was cut short (read once per process).
    name: Option<String>,
    /// Application of the process's unit, read on its first two scans: a
    /// launcher moves a process to its own unit just after starting it.
    app: Option<String>,
    app_settled: bool,
    /// The user it runs as (see [`real_uid`]), found on its first scan.
    uid: u32,
    /// Owner of its `/proc` directory, found on its first scan.
    owner: u32,
}

/// Parsed `/proc/<pid>/stat`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Stat {
    pub(crate) name: String,
    pub(crate) ppid: u32,
    pub(crate) flags: u64,
    pub(crate) cpu_ticks: u64,
    pub(crate) start: u64,
    pub(crate) rss_pages: u64,
}

/// `pid (comm) state ppid …`: the name may contain spaces and parentheses,
/// so fields are counted after the last `)`.
pub(crate) fn parse_stat(text: &str) -> Option<Stat> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let name = text.get(open + 1..close)?;
    // Field 3 (state) is the first one after ") ".
    let mut field = [None; 25];
    for (slot, value) in field
        .iter_mut()
        .skip(3)
        .zip(text.get(close + 2..)?.split_ascii_whitespace())
    {
        *slot = value.parse::<u64>().ok();
    }
    Some(Stat {
        name: name.to_owned(),
        ppid: u32::try_from(field[4]?).ok()?,
        flags: field[9]?,
        cpu_ticks: field[14]? + field[15]?,
        start: field[22]?,
        rss_pages: field[24]?,
    })
}

/// `read_bytes` and `write_bytes` of `/proc/<pid>/io` (storage level).
pub(crate) fn parse_io(text: &str) -> Option<(u64, u64)> {
    let value = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key))
            .and_then(|v| v.trim().parse().ok())
    };
    Some((value("read_bytes:")?, value("write_bytes:")?))
}

/// The application a process belongs to according to its systemd unit,
/// from `/proc/<pid>/cgroup`. Desktops start each application in a unit
/// named after it, and its helper processes stay there:
///
/// - `app[-<launcher>]-<id>-<random>.scope` and
///   `app[-<launcher>]-<id>[@<random>].service` (GNOME, KDE, Flatpak):
///   `app-gnome-org.gnome.Nautilus-4242.scope` → `gnome-org.gnome.Nautilus`.
///   The launcher is optional and looks like part of the name, so it is
///   kept: the client tries the whole name and what follows its first `-`.
/// - `snap.<package>.<app>-<uuid>.scope` → `<package>_<app>`, the name of
///   the snap's desktop file.
/// - `dbus-<bus>-<name>@<n>.service` (D-Bus activation) → `<name>`.
/// - Any other service of the applications' slice (`app.slice`) → its
///   name (`gnome-terminal-server.service` → `gnome-terminal-server`).
///
/// Nothing else names an application: other scopes (a terminal tab, a
/// login session) and the services of the session itself. The desktop
/// shell is one of those, and what it starts without a unit of its own
/// stays in its unit without being part of it.
pub(crate) fn unit_app(cgroup: &str) -> Option<String> {
    // cgroup v2: a single "0::/path" line.
    let path = cgroup.lines().find_map(|line| line.strip_prefix("0::"))?;
    let unit = path.rsplit('/').next()?;
    let (stem, scope) = match unit.strip_suffix(".scope") {
        Some(stem) => (stem, true),
        None => (unit.strip_suffix(".service")?, false),
    };
    let app = if let Some(rest) = stem.strip_prefix("app-") {
        if scope {
            without_random(rest)?
        } else {
            without_instance(rest)
        }
    } else if let Some(rest) = stem.strip_prefix("snap.") {
        return snap_app(rest);
    } else if let Some(rest) = stem.strip_prefix("dbus-") {
        without_instance(rest.split_once('-')?.1)
    } else if scope || !path.contains("/app.slice/") {
        return None;
    } else {
        without_instance(stem)
    };
    let app = unescape_unit(app);
    (!app.is_empty()).then_some(app)
}

/// `name@instance` → `name`.
fn without_instance(name: &str) -> &str {
    name.split_once('@').map_or(name, |(name, _)| name)
}

/// `name-random` → `name`.
fn without_random(name: &str) -> Option<&str> {
    name.rsplit_once('-').map(|(name, _)| name)
}

/// `firefox.firefox-<uuid>` (after `snap.`) → `firefox_firefox`.
fn snap_app(rest: &str) -> Option<String> {
    const UUID_LEN: usize = 36;
    let (package, app) = rest.split_once('.')?;
    // The instance id follows the app name after a `-` (or a `.` in
    // older snapd).
    let app = match app.len().checked_sub(UUID_LEN + 1) {
        Some(cut)
            if app.is_char_boundary(cut)
                && matches!(app.as_bytes().get(cut), Some(b'-' | b'.'))
                && app[cut + 1..]
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() || b == b'-') =>
        {
            &app[..cut]
        }
        _ => app,
    };
    (!package.is_empty() && !app.is_empty()).then(|| format!("{package}_{app}"))
}

/// Undoes systemd's unit name escaping: `\x2d` → `-`.
fn unescape_unit(name: &str) -> String {
    let bytes = name.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escaped = (bytes[i] == b'\\' && bytes.get(i + 1) == Some(&b'x'))
            .then(|| name.get(i + 2..i + 4))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        if let Some(byte) = escaped {
            out.push(byte);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Reads a small procfs file into `buffer`, reusing its allocation. These
/// files (`stat`, `io`, `cgroup`, `status`) are one record that procfs
/// hands over whole, so a read shorter than asked is the end: one `read`,
/// without the second one, the `statx` and the `lseek` of `read_to_end`.
fn read_into<'a>(path: &Path, buffer: &'a mut Vec<u8>) -> Option<Cow<'a, str>> {
    let mut file = std::fs::File::open(path).ok()?;
    if buffer.len() < 1024 {
        buffer.resize(1024, 0);
    }
    let mut filled = 0;
    loop {
        if filled == buffer.len() {
            buffer.resize(buffer.len() * 2, 0);
        }
        let asked = buffer.len() - filled;
        match file.read(&mut buffer[filled..]) {
            Ok(n) => {
                filled += n;
                if n < asked {
                    break;
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    // A process may name itself with any bytes: not UTF-8 is no reason to
    // drop it from the list.
    Some(String::from_utf8_lossy(&buffer[..filled]))
}

/// The files of `/proc/<pid>/`, read through one path and one buffer
/// reused for every file of a scan.
struct ProcFiles {
    proc: PathBuf,
    path: PathBuf,
    buffer: Vec<u8>,
}

impl ProcFiles {
    fn new(proc: PathBuf) -> Self {
        Self {
            proc,
            path: PathBuf::new(),
            buffer: Vec::new(),
        }
    }

    /// `<proc>/<pid>/<file>`.
    fn path(&mut self, pid: &str, file: &str) -> &Path {
        self.path.clear();
        self.path.push(&self.proc);
        self.path.push(pid);
        self.path.push(file);
        &self.path
    }

    /// A small procfs file of the process, as text (see [`read_into`]).
    fn text(&mut self, pid: &str, file: &str) -> Option<Cow<'_, str>> {
        self.path(pid, file);
        read_into(&self.path, &mut self.buffer)
    }

    /// The owner of the process's directory.
    fn owner(&mut self, pid: &str) -> u32 {
        std::fs::metadata(self.path(pid, "")).map_or(u32::MAX, |m| m.uid())
    }

    fn bytes(&mut self, pid: &str, file: &str) -> Option<Vec<u8>> {
        std::fs::read(self.path(pid, file)).ok()
    }
}

/// The real user of a process, from the `Uid:` line of its `status`. The
/// owner of `/proc/<pid>` is root for processes that cannot be dumped
/// (setuid programs, those that asked for it), whoever runs them.
fn real_uid(status: &str) -> Option<u32> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// Longest name the kernel keeps in `comm` (`TASK_COMM_LEN` − 1).
const COMM_MAX: usize = 15;

/// The full name of a process whose `comm` was cut to [`COMM_MAX`]
/// bytes, from the first word of its command line: `frigate.detecto` →
/// `frigate.detector:coral`. `None` when the command line does not start
/// with the short name (a renamed thread, an interpreter running a script).
pub(crate) fn full_name(comm: &str, cmdline: &[u8]) -> Option<String> {
    let first = cmdline.split(|b| *b == 0).next()?;
    let first = String::from_utf8_lossy(first);
    let base = first.rsplit('/').next()?;
    let word = base.split_whitespace().next()?;
    (word.len() > comm.len() && word.starts_with(comm)).then(|| word.chars().take(64).collect())
}

/// Online CPUs: the `cpuN` lines of `/proc/stat`.
fn count_cpus(root: &SysRoot) -> f64 {
    let count = std::fs::read_to_string(root.path("/proc/stat")).map_or(0, |text| {
        text.lines()
            .filter(|l| l.starts_with("cpu") && l.as_bytes().get(3).is_some_and(u8::is_ascii_digit))
            .count()
    });
    f64::from(u32::try_from(count.max(1)).unwrap_or(1))
}

/// User names by uid, from `/etc/passwd`.
fn read_users(root: &SysRoot) -> HashMap<u32, String> {
    std::fs::read_to_string(root.path("/etc/passwd"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut parts = line.split(':');
            let name = parts.next()?;
            let uid = parts.nth(1)?.parse().ok()?;
            Some((uid, name.to_owned()))
        })
        .collect()
}

/// Scans processes on request; see the module documentation.
pub struct ProcessScanner {
    root: SysRoot,
    page_size: u64,
    ticks_per_second: f64,
    /// Online CPUs, to report CPU use as a share of the whole processor.
    cpus: f64,
    users: HashMap<u32, String>,
    /// Our own uid: `/proc/<pid>/io` of other users is never readable.
    own_uid: u32,
    previous: HashMap<u32, Previous>,
    /// The map of the scan before last, kept to be refilled.
    spare: HashMap<u32, Previous>,
    previous_at: Option<Instant>,
    nvidia: Vec<NvidiaGpu>,
    nvml: Option<Nvml>,
    /// When NVML last failed to load, to retry at most every minute.
    nvml_failed_at: Option<Instant>,
    /// Last NVML utilization sample seen (µs), so each scan gets new ones.
    gpu_timestamp: u64,
}

/// An NVIDIA GPU as the process list sees it.
#[derive(Debug)]
struct NvidiaGpu {
    /// PCI bus id.
    bus: String,
    pm: Option<RuntimePm>,
    /// Some process used it at the last query.
    busy: bool,
    /// Use and VRAM per pid at the last query, repeated while an idle GPU
    /// is left alone.
    last: (HashMap<u32, f64>, HashMap<u32, u64>),
}

/// Wait before retrying after NVML failed to load.
const NVML_RETRY: std::time::Duration = std::time::Duration::from_secs(60);

impl std::fmt::Debug for ProcessScanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessScanner")
            .field("processes", &self.previous.len())
            .field("nvml", &self.nvml.is_some())
            .finish_non_exhaustive()
    }
}

impl ProcessScanner {
    pub fn new(root: SysRoot) -> Self {
        let nvidia = list_dir(&root.path("/sys/bus/pci/devices"), |_| true)
            .into_iter()
            .filter(|(_, dir)| {
                read_trimmed(&dir.join("vendor")).as_deref() == Some(NVIDIA_VENDOR)
                    && read_trimmed(&dir.join("class")).is_some_and(|c| c.starts_with("0x03"))
            })
            .map(|(bus, dir)| NvidiaGpu {
                bus,
                pm: RuntimePm::open(&dir),
                busy: false,
                last: Default::default(),
            })
            .collect();
        Self {
            users: read_users(&root),
            own_uid: std::fs::metadata("/proc/self").map_or(u32::MAX, |m| m.uid()),
            page_size: u64::try_from(rustix::param::page_size()).unwrap_or(4096),
            ticks_per_second: rustix::param::clock_ticks_per_second() as f64,
            cpus: count_cpus(&root),
            root,
            previous: HashMap::new(),
            spare: HashMap::new(),
            previous_at: None,
            nvidia,
            nvml: None,
            nvml_failed_at: None,
            gpu_timestamp: 0,
        }
    }

    /// Frees NVML (~19 MB) once nobody looks at the list.
    pub fn release(&mut self) {
        if self.nvml.take().is_some() {
            tracing::debug!("NVML unloaded: the process list is closed");
        }
        self.previous = HashMap::new();
        self.spare = HashMap::new();
        self.previous_at = None;
    }

    /// Every process except kernel threads. `extra_io` holds the
    /// `(read_bytes, write_bytes)` of processes the user cannot read
    /// (from the privileged service).
    pub fn scan(&mut self, extra_io: &HashMap<u32, (u64, u64)>) -> Vec<ProcessRow> {
        let now = Instant::now();
        let elapsed = self
            .previous_at
            .map(|at| now.duration_since(at).as_secs_f64())
            .filter(|s| *s > 0.0);
        let (gpu, vram) = self.gpu_use();
        let mut current = std::mem::take(&mut self.spare);
        current.clear();
        current.reserve(self.previous.len());
        let mut rows = Vec::with_capacity(self.previous.len());
        let mut files = ProcFiles::new(self.root.path("/proc"));
        // Unsorted: the client sorts the list anyway.
        let entries = std::fs::read_dir(&files.proc)
            .into_iter()
            .flatten()
            .flatten();
        for entry in entries {
            let file_name = entry.file_name();
            let Some(pid_dir) = file_name.to_str() else {
                continue;
            };
            let Ok(pid) = pid_dir.parse::<u32>() else {
                continue;
            };
            let Some((previous, mut row)) = self.process(
                &mut files,
                pid_dir,
                pid,
                extra_io.get(&pid).copied(),
                elapsed,
            ) else {
                continue;
            };
            row.gpu = gpu.get(&pid).copied();
            row.vram = vram.get(&pid).copied();
            current.insert(pid, previous);
            rows.push(row);
        }
        self.spare = std::mem::replace(&mut self.previous, current);
        self.previous_at = Some(now);
        rows
    }

    /// One process, with what to remember of it; `None` for a kernel
    /// thread or one that exited meanwhile.
    fn process(
        &self,
        files: &mut ProcFiles,
        pid_dir: &str,
        pid: u32,
        extra_io: Option<(u64, u64)>,
        elapsed: Option<f64>,
    ) -> Option<(Previous, ProcessRow)> {
        let stat = parse_stat(&files.text(pid_dir, "stat")?)?;
        if stat.flags & KERNEL_THREAD != 0 {
            return None;
        }
        let before = self.previous.get(&pid).filter(|p| p.start == stat.start);
        let owner = before.map_or_else(|| files.owner(pid_dir), |p| p.owner);
        // Other users' counters only come from the privileged service
        // (and a non-dumpable process's, owned by root, too).
        let io = if owner == self.own_uid {
            files.text(pid_dir, "io").and_then(|text| parse_io(&text))
        } else {
            None
        }
        .or(extra_io);
        // Root owns the directory of a non-dumpable process: only those
        // need their status read, once.
        let uid = match before {
            Some(p) => p.uid,
            None if owner == 0 => files
                .text(pid_dir, "status")
                .and_then(|text| real_uid(&text))
                .unwrap_or(0),
            None => owner,
        };
        let rate = |now: u64, then: u64| elapsed.map(|s| now.saturating_sub(then) as f64 / s);
        let cpu = match (before, elapsed) {
            (Some(p), Some(s)) => {
                100.0 * stat.cpu_ticks.saturating_sub(p.cpu_ticks) as f64
                    / self.ticks_per_second
                    / s
                    / self.cpus
            }
            _ => 0.0,
        };
        let (read_rate, write_rate) = match (io, before.and_then(|p| p.io)) {
            (Some((r, w)), Some((r0, w0))) => (rate(r, r0), rate(w, w0)),
            (Some(_), None) => (Some(0.0), Some(0.0)),
            _ => (None, None),
        };
        let name = match before {
            Some(p) => p.name.clone(),
            None if stat.name.len() == COMM_MAX => files
                .bytes(pid_dir, "cmdline")
                .and_then(|cmdline| full_name(&stat.name, &cmdline)),
            None => None,
        };
        let (app, app_settled) = match before {
            Some(p) if p.app_settled => (p.app.clone(), true),
            seen => (
                files
                    .text(pid_dir, "cgroup")
                    .and_then(|text| unit_app(&text)),
                seen.is_some(),
            ),
        };
        let previous = Previous {
            start: stat.start,
            cpu_ticks: stat.cpu_ticks,
            io,
            name: name.clone(),
            app: app.clone(),
            app_settled,
            uid,
            owner,
        };
        let row = ProcessRow {
            pid,
            name: name.unwrap_or(stat.name),
            user: self
                .users
                .get(&uid)
                .cloned()
                .unwrap_or_else(|| uid.to_string()),
            cpu,
            rss: stat.rss_pages * self.page_size,
            read_rate,
            write_rate,
            gpu: None,
            vram: None,
            ppid: stat.ppid,
            app,
        };
        Some((previous, row))
    }

    /// SM use (percent) and VRAM (bytes) per pid on awake NVIDIA GPUs.
    /// A sleeping GPU is never asked (it would wake), and an idle one only
    /// once per idle period ([`crate::runtime_pm`]).
    fn gpu_use(&mut self) -> (HashMap<u32, f64>, HashMap<u32, u64>) {
        let mut gpu = HashMap::new();
        let mut vram = HashMap::new();
        let now = Instant::now();
        let mut to_read = Vec::new();
        for (index, device) in self.nvidia.iter_mut().enumerate() {
            let access = match &mut device.pm {
                Some(pm) => pm.access(now, device.busy).unwrap_or(Access::Asleep),
                None => Access::Read,
            };
            match access {
                Access::Asleep => {
                    device.busy = false;
                    device.last = Default::default();
                }
                Access::Hold => {
                    gpu.extend(device.last.0.iter().map(|(&pid, &v)| (pid, v)));
                    for (&pid, &bytes) in &device.last.1 {
                        *vram.entry(pid).or_insert(0) += bytes;
                    }
                }
                Access::Read => to_read.push(index),
            }
        }
        if to_read.is_empty() {
            return (gpu, vram);
        }
        if self.nvml.is_none() {
            if self
                .nvml_failed_at
                .is_some_and(|at| at.elapsed() < NVML_RETRY)
            {
                return (gpu, vram);
            }
            match Nvml::init() {
                Ok(nvml) => self.nvml = Some(nvml),
                Err(error) => {
                    tracing::debug!(%error, "NVML unavailable for the process list");
                    self.nvml_failed_at = Some(now);
                    return (gpu, vram);
                }
            }
        }
        let Some(nvml) = &self.nvml else {
            return (gpu, vram);
        };
        let mut newest = self.gpu_timestamp;
        for index in to_read {
            let device_info = &mut self.nvidia[index];
            let Ok(device) = nvml.device_by_pci_bus_id(device_info.bus.as_str()) else {
                continue;
            };
            let mut used: HashMap<u32, f64> = HashMap::new();
            // No new sample since the last scan is an error: nothing to add.
            for sample in device
                .process_utilization_stats(self.gpu_timestamp)
                .unwrap_or_default()
            {
                newest = newest.max(sample.timestamp);
                let entry = used.entry(sample.pid).or_insert(0.0_f64);
                *entry = entry.max(f64::from(sample.sm_util));
            }
            // A process with both a graphics and a compute context is in
            // both lists with the same memory: count it once per GPU.
            let mut memory: HashMap<u32, u64> = HashMap::new();
            let processes = device
                .running_graphics_processes()
                .unwrap_or_default()
                .into_iter()
                .chain(device.running_compute_processes().unwrap_or_default());
            for process in processes {
                if let UsedGpuMemory::Used(bytes) = process.used_gpu_memory {
                    let entry = memory.entry(process.pid).or_insert(0);
                    *entry = (*entry).max(bytes);
                }
                used.entry(process.pid).or_insert(0.0);
            }
            device_info.busy = used.values().any(|&sm| sm > 0.0);
            for (&pid, &sm) in &used {
                let entry = gpu.entry(pid).or_insert(0.0_f64);
                *entry = entry.max(sm);
            }
            for (&pid, &bytes) in &memory {
                *vram.entry(pid).or_insert(0) += bytes;
            }
            device_info.last = (used, memory);
        }
        self.gpu_timestamp = newest;
        (gpu, vram)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stat_with_odd_names() {
        let line = "1234 (Web Content (x)) S 1 1234 1234 0 -1 4194560 100 0 0 0 \
                    250 50 0 0 20 0 30 0 987654 123456789 5120 18446744073709551615";
        let stat = parse_stat(line).unwrap();
        assert_eq!(stat.name, "Web Content (x)");
        assert_eq!(stat.ppid, 1);
        assert_eq!(stat.cpu_ticks, 300);
        assert_eq!(stat.start, 987_654);
        assert_eq!(stat.rss_pages, 5120);
        assert_eq!(stat.flags & KERNEL_THREAD, 0);
    }

    #[test]
    fn full_names_of_cut_comms() {
        assert_eq!(
            full_name("frigate.detecto", b"frigate.detector:coral\0").as_deref(),
            Some("frigate.detector:coral")
        );
        assert_eq!(
            full_name("tracker-extract", b"/usr/libexec/tracker-extract-3\0--x\0").as_deref(),
            Some("tracker-extract-3")
        );
        // setproctitle with spaces: the first word, here no longer than comm.
        assert_eq!(
            full_name("frigate.process", b"frigate.process camera1\0"),
            None
        );
        // An interpreter: the command line does not start with the name.
        assert_eq!(
            full_name("my-long-script.", b"/usr/bin/python3\0x.py\0"),
            None
        );
        assert_eq!(full_name("abc", b""), None);
    }

    #[test]
    fn applications_from_systemd_units() {
        let app = |unit: &str| {
            unit_app(&format!(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/{unit}\n"
            ))
        };
        // GNOME: launcher and id, dashes of the id escaped.
        assert_eq!(
            app("app-gnome-org.gnome.Nautilus-4242.scope").as_deref(),
            Some("gnome-org.gnome.Nautilus")
        );
        assert_eq!(
            app(r"app-gnome-org.gnome.Evolution\x2dalarm\x2dnotify-9.scope").as_deref(),
            Some("gnome-org.gnome.Evolution-alarm-notify")
        );
        // No launcher.
        assert_eq!(
            app("app-com.anthropic.Claude-14026.scope").as_deref(),
            Some("com.anthropic.Claude")
        );
        assert_eq!(
            app("app-flatpak-org.mozilla.firefox-77.scope").as_deref(),
            Some("flatpak-org.mozilla.firefox")
        );
        // Services: an instance, D-Bus activation, a plain one.
        assert_eq!(
            app("app-org.gnome.Terminal@abc.service").as_deref(),
            Some("org.gnome.Terminal")
        );
        assert_eq!(
            app("dbus-:1.2-org.gnome.Nautilus@0.service").as_deref(),
            Some("org.gnome.Nautilus")
        );
        assert_eq!(
            app("app-org.gnome.Terminal.slice/gnome-terminal-server.service").as_deref(),
            Some("gnome-terminal-server")
        );
        // The session's own services are not applications.
        assert_eq!(
            unit_app(
                "0::/user.slice/user-1000.slice/user@1000.service/session.slice/\
                 org.gnome.Shell@x11.service\n"
            ),
            None
        );
        assert_eq!(unit_app("0::/system.slice/cups.service\n"), None);
        // Snaps: the name of their desktop file.
        assert_eq!(
            app("snap.firefox.firefox-7d0f2a3b-1111-2222-3333-444455556666.scope").as_deref(),
            Some("firefox_firefox")
        );
        assert_eq!(
            app("snap.snap-store.ubuntu-software.7d0f2a3b-1111-2222-3333-444455556666.scope")
                .as_deref(),
            Some("snap-store_ubuntu-software")
        );
        // A terminal tab, a login session, a slice: no application.
        assert_eq!(app("vte-spawn-0a1b.scope"), None);
        assert_eq!(
            unit_app("0::/user.slice/user-1000.slice/session-2.scope\n"),
            None
        );
        assert_eq!(unit_app("0::/user.slice\n"), None);
        assert_eq!(unit_app("0::/\n"), None);
        // cgroup v1 only: nothing to read.
        assert_eq!(unit_app("12:pids:/user.slice\n"), None);
        assert_eq!(unit_app(""), None);
    }

    #[test]
    fn real_user_of_a_process() {
        let status = "Name:\tsudo\nUmask:\t0022\nUid:\t1000\t0\t0\t0\nGid:\t1000\t0\t0\t0\n";
        assert_eq!(real_uid(status), Some(1000));
        assert_eq!(real_uid("Name:\tx\n"), None);
    }

    #[test]
    fn names_that_are_not_utf8_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stat");
        std::fs::write(&path, b"42 (caf\xe9) S 1 0").unwrap();
        let mut buffer = Vec::new();
        let text = read_into(&path, &mut buffer).unwrap();
        assert!(text.starts_with("42 (caf"), "{text}");
    }

    #[test]
    fn files_longer_than_the_buffer_are_read_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status");
        let long = "x".repeat(5000) + "\nUid:\t1000\n";
        std::fs::write(&path, &long).unwrap();
        let mut buffer = Vec::new();
        assert_eq!(read_into(&path, &mut buffer).unwrap(), long);
        // The buffer is reused for a shorter file.
        std::fs::write(&path, "short").unwrap();
        assert_eq!(read_into(&path, &mut buffer).unwrap(), "short");
    }

    #[test]
    fn parses_io() {
        let text = "rchar: 10\nwchar: 20\nsyscr: 1\nsyscw: 2\nread_bytes: 4096\n\
                    write_bytes: 8192\ncancelled_write_bytes: 0\n";
        assert_eq!(parse_io(text), Some((4096, 8192)));
        assert_eq!(parse_io("rchar: 1\n"), None);
    }

    #[test]
    fn rates_come_from_two_scans() {
        let dir = tempfile::tempdir().unwrap();
        let root = SysRoot::new(dir.path());
        let proc_dir = root.path("/proc/42");
        std::fs::create_dir_all(&proc_dir).unwrap();
        std::fs::create_dir_all(root.path("/etc")).unwrap();
        std::fs::write(root.path("/etc/passwd"), "").unwrap();
        let stat = |ticks: u64| {
            format!("42 (app) S 1 42 42 0 -1 0 0 0 0 0 {ticks} 0 0 0 20 0 1 0 500 0 10 0")
        };
        std::fs::write(proc_dir.join("stat"), stat(100)).unwrap();
        std::fs::write(proc_dir.join("io"), "read_bytes: 0\nwrite_bytes: 0\n").unwrap();
        let mut scanner = ProcessScanner::new(root.clone());
        let first = scanner.scan(&HashMap::new());
        assert_eq!(first[0].cpu, 0.0);
        assert_eq!(first[0].read_rate, Some(0.0));

        std::thread::sleep(std::time::Duration::from_millis(200));
        std::fs::write(proc_dir.join("stat"), stat(110)).unwrap();
        std::fs::write(proc_dir.join("io"), "read_bytes: 1000\nwrite_bytes: 0\n").unwrap();
        let second = scanner.scan(&HashMap::new());
        assert_eq!(second[0].name, "app");
        assert!(second[0].cpu > 0.0, "{}", second[0].cpu);
        assert!(second[0].read_rate.unwrap() > 1000.0);
        assert_eq!(second[0].gpu, None);
    }
}

#[cfg(test)]
mod bench {
    use super::*;

    /// The `/proc` part alone, without NVML (the GPUs are left alone).
    /// `cargo test -p hwpulse-providers --release bench_proc -- --ignored --nocapture`
    #[test]
    #[ignore = "reads the real /proc; for measuring"]
    fn bench_proc() {
        let mut scanner = ProcessScanner::new(SysRoot::host());
        scanner.nvidia.clear();
        let rows = scanner.scan(&HashMap::new()).len();
        let started = Instant::now();
        for _ in 0..10 {
            scanner.scan(&HashMap::new());
        }
        println!("{rows} processes: {:?} per scan", started.elapsed() / 10);
    }

    /// `cargo test -p hwpulse-providers --release bench_real -- --ignored --nocapture`
    #[test]
    #[ignore = "reads the real /proc; for measuring"]
    fn bench_real() {
        let mut scanner = ProcessScanner::new(SysRoot::host());
        scanner.scan(&HashMap::new());
        let started = Instant::now();
        for _ in 0..10 {
            scanner.scan(&HashMap::new());
        }
        let full = started.elapsed() / 10;
        let started = Instant::now();
        for _ in 0..10 {
            scanner.gpu_use();
        }
        let gpu = started.elapsed() / 10;
        println!("scan: {full:?} per call, of which NVML: {gpu:?}");
    }
}
