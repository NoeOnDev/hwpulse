// SPDX-License-Identifier: GPL-3.0-or-later

//! The processes using each NVIDIA GPU (ADR 0024): GPU use and VRAM from
//! NVML, and each process's name, user and application from `/proc`.
//!
//! Not a [`crate::Provider`]: processes come and go, so they are not
//! metrics. The daemon scans only while a client shows the list (the app's
//! Gráficos page, every 2 s). As with the GPU's metrics (ADR 0019), a
//! sleeping GPU is never asked (and no process is using it), an idle one
//! only once per idle period, and NVML is unloaded while no NVIDIA GPU is
//! awake. Every file read here is world-readable, so no permission is
//! needed for other users' processes.

use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::time::Instant;

use nvml_wrapper::Nvml;
use nvml_wrapper::enums::device::UsedGpuMemory;

use crate::SysRoot;
use crate::nvidia::{devices, load_nvml};
use crate::runtime_pm::{Access, RuntimePm};

/// One process on one GPU.
#[derive(Debug, Clone, PartialEq)]
pub struct GpuProcess {
    /// The GPU, as in its metric ids (`nvidia0`).
    pub gpu: String,
    pub pid: u32,
    pub name: String,
    pub user: String,
    /// Share of the GPU's shader cores (SM) it used since the previous
    /// scan, in percent.
    pub usage: f64,
    /// VRAM it holds, in bytes; 0 when the driver does not say.
    pub vram: u64,
    /// The application its systemd unit is named after (see [`unit_app`]);
    /// `None` when the unit names none.
    pub app: Option<String>,
}

/// An NVIDIA GPU as the list sees it.
#[derive(Debug)]
struct NvidiaGpu {
    /// Its id in the metrics (`nvidia0`).
    id: String,
    /// PCI bus id, to find it in NVML.
    bus: String,
    pm: Option<RuntimePm>,
    /// Some process used it at the last query.
    busy: bool,
    /// `pid → (use %, VRAM bytes)` at the last query, repeated while an
    /// idle GPU is left alone.
    last: BTreeMap<u32, (f64, u64)>,
    /// Newest NVML utilization sample seen (µs), so each query gets new
    /// ones.
    sampled: u64,
}

/// Scans the processes using the NVIDIA GPUs; see the module documentation.
pub struct GpuProcessScanner {
    proc: PathBuf,
    users: HashMap<u32, String>,
    gpus: Vec<NvidiaGpu>,
    nvml: Option<Nvml>,
    /// When NVML last failed to load, to retry at most every minute.
    nvml_failed_at: Option<Instant>,
}

impl std::fmt::Debug for GpuProcessScanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuProcessScanner")
            .field("gpus", &self.gpus.len())
            .field("nvml", &self.nvml.is_some())
            .finish_non_exhaustive()
    }
}

impl GpuProcessScanner {
    /// Finds the NVIDIA GPUs from sysfs, without touching the driver.
    /// With `nvidia` false (a fixture) it finds none, so the real driver is
    /// never asked about a fixture's GPU.
    pub fn new(root: &SysRoot, nvidia: bool) -> Self {
        let found = if nvidia { devices(root) } else { Vec::new() };
        let gpus = found
            .into_iter()
            .enumerate()
            .map(|(index, (bus, dir))| NvidiaGpu {
                id: format!("nvidia{index}"),
                bus,
                pm: RuntimePm::open(&dir),
                busy: false,
                last: BTreeMap::new(),
                sampled: 0,
            })
            .collect();
        Self {
            proc: root.path("/proc"),
            users: read_users(root),
            gpus,
            nvml: None,
            nvml_failed_at: None,
        }
    }

    /// Frees NVML (~19 MB) once nobody looks at the list.
    pub fn release(&mut self) {
        if self.nvml.take().is_some() {
            tracing::debug!("NVML unloaded: nobody shows the GPU processes");
        }
        for gpu in &mut self.gpus {
            gpu.busy = false;
            gpu.last.clear();
        }
    }

    /// The processes using each GPU now, one per GPU and process.
    pub fn scan(&mut self) -> Vec<GpuProcess> {
        let now = Instant::now();
        let mut awake = false;
        for index in 0..self.gpus.len() {
            let gpu = &mut self.gpus[index];
            let access = match &mut gpu.pm {
                Some(pm) => pm.access(now, gpu.busy).unwrap_or_else(|error| {
                    tracing::debug!(%error, "cannot read the GPU's power state");
                    Access::Asleep
                }),
                None => Access::Read,
            };
            match access {
                // Never ask a sleeping GPU: it would wake up.
                Access::Asleep => {
                    gpu.busy = false;
                    gpu.last.clear();
                }
                Access::Hold => awake = true,
                Access::Read => {
                    awake = true;
                    self.query(index);
                }
            }
        }
        if !awake && self.nvml.take().is_some() {
            tracing::debug!("NVML unloaded: no NVIDIA GPU is awake");
        }
        let mut rows = Vec::new();
        for gpu in &self.gpus {
            for (&pid, &(usage, vram)) in &gpu.last {
                // A process that exited since the query is left out.
                let Some((name, user, app)) = self.describe(pid) else {
                    continue;
                };
                rows.push(GpuProcess {
                    gpu: gpu.id.clone(),
                    pid,
                    name,
                    user,
                    usage,
                    vram,
                    app,
                });
            }
        }
        rows
    }

    /// Asks NVML which processes use GPU `index`, and how much.
    fn query(&mut self, index: usize) {
        let Self {
            gpus,
            nvml,
            nvml_failed_at,
            ..
        } = self;
        let gpu = &mut gpus[index];
        let device = load_nvml(nvml, nvml_failed_at)
            .and_then(|nvml| nvml.device_by_pci_bus_id(gpu.bus.as_str()).ok());
        let Some(device) = device else {
            gpu.busy = false;
            gpu.last.clear();
            return;
        };
        let mut last = BTreeMap::new();
        // No new sample since the last query is an error: nothing to add.
        for sample in device
            .process_utilization_stats(gpu.sampled)
            .unwrap_or_default()
        {
            gpu.sampled = gpu.sampled.max(sample.timestamp);
            let (usage, _) = last.entry(sample.pid).or_insert((0.0_f64, 0));
            *usage = usage.max(f64::from(sample.sm_util));
        }
        gpu.busy = last.values().any(|&(usage, _)| usage > 0.0);
        // A process with both a graphics and a compute context is in both
        // lists with the same memory: counted once.
        let contexts = device
            .running_graphics_processes()
            .unwrap_or_default()
            .into_iter()
            .chain(device.running_compute_processes().unwrap_or_default());
        for process in contexts {
            let bytes = match process.used_gpu_memory {
                UsedGpuMemory::Used(bytes) => bytes,
                UsedGpuMemory::Unavailable => 0,
            };
            let (_, vram) = last.entry(process.pid).or_insert((0.0, 0));
            *vram = (*vram).max(bytes);
        }
        gpu.last = last;
    }

    /// `(name, user, application)` of a process; `None` once it exited.
    fn describe(&self, pid: u32) -> Option<(String, String, Option<String>)> {
        let dir = self.proc.join(pid.to_string());
        let comm = std::fs::read_to_string(dir.join("comm")).ok()?;
        let comm = comm.trim_end_matches('\n');
        let name = if comm.len() == COMM_MAX {
            std::fs::read(dir.join("cmdline"))
                .ok()
                .and_then(|cmdline| full_name(comm, &cmdline))
        } else {
            None
        }
        .unwrap_or_else(|| comm.to_owned());
        // Root owns the directory of a process that cannot be dumped
        // (setuid programs, those that asked for it): its status says who
        // runs it.
        let owner = std::fs::metadata(&dir).ok()?.uid();
        let uid = if owner == 0 {
            std::fs::read_to_string(dir.join("status"))
                .ok()
                .and_then(|status| real_uid(&status))
                .unwrap_or(0)
        } else {
            owner
        };
        let user = self
            .users
            .get(&uid)
            .cloned()
            .unwrap_or_else(|| uid.to_string());
        let app = std::fs::read_to_string(dir.join("cgroup"))
            .ok()
            .and_then(|cgroup| unit_app(&cgroup));
        Some((name, user, app))
    }
}

/// The application a process belongs to according to its systemd unit,
/// from `/proc/<pid>/cgroup` (ADR 0016). Desktops start each application in
/// a unit named after it, and its helper processes stay there:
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

/// The real user of a process, from the `Uid:` line of its `status`.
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

#[cfg(test)]
mod tests {
    use super::*;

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

    /// A machine with one NVIDIA GPU in `status`, and its `/etc/passwd`.
    fn machine(status: &str) -> (tempfile::TempDir, SysRoot) {
        let dir = tempfile::tempdir().unwrap();
        let root = SysRoot::new(dir.path());
        let gpu = root.path("/sys/bus/pci/devices/0000:01:00.0");
        std::fs::create_dir_all(gpu.join("power")).unwrap();
        std::fs::write(gpu.join("class"), "0x030000\n").unwrap();
        std::fs::write(gpu.join("vendor"), "0x10de\n").unwrap();
        std::fs::write(gpu.join("power/runtime_status"), status).unwrap();
        std::fs::create_dir_all(root.path("/etc")).unwrap();
        let me = std::fs::metadata(dir.path()).unwrap().uid();
        std::fs::write(
            root.path("/etc/passwd"),
            format!("root:x:0:0::/root:/bin/sh\nnoe:x:{me}:{me}::/home/noe:/bin/zsh\n"),
        )
        .unwrap();
        (dir, root)
    }

    #[test]
    fn a_sleeping_gpu_is_not_asked() {
        let (_dir, root) = machine("suspended\n");
        let mut scanner = GpuProcessScanner::new(&root, true);
        assert_eq!(scanner.gpus.len(), 1);
        assert_eq!(scanner.gpus[0].id, "nvidia0");
        assert_eq!(scanner.scan(), Vec::<GpuProcess>::new());
        assert!(
            scanner.nvml.is_none(),
            "NVML must not be loaded for a sleeping GPU"
        );
    }

    #[test]
    fn processes_are_described_from_proc() {
        let (_dir, root) = machine("suspended\n");
        let process = root.path("/proc/42");
        std::fs::create_dir_all(&process).unwrap();
        std::fs::write(process.join("comm"), "frigate.detecto\n").unwrap();
        std::fs::write(process.join("cmdline"), b"frigate.detector:coral\0").unwrap();
        std::fs::write(
            process.join("cgroup"),
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/\
             app-gnome-com.anthropic.Claude-7.scope\n",
        )
        .unwrap();
        let scanner = GpuProcessScanner::new(&root, true);
        assert_eq!(
            scanner.describe(42),
            Some((
                "frigate.detector:coral".to_owned(),
                "noe".to_owned(),
                Some("gnome-com.anthropic.Claude".to_owned())
            ))
        );
        // Exited: left out.
        assert_eq!(scanner.describe(43), None);
    }

    #[test]
    fn no_nvidia_gpu_no_processes() {
        let dir = tempfile::tempdir().unwrap();
        let mut scanner = GpuProcessScanner::new(&SysRoot::new(dir.path()), true);
        assert_eq!(scanner.scan(), Vec::<GpuProcess>::new());
        assert!(scanner.nvml.is_none());
    }

    /// `cargo test -p hwpulse-providers --release real_gpu_processes -- --ignored --nocapture`
    #[test]
    #[ignore = "asks the real NVIDIA driver; for checking by hand"]
    fn real_gpu_processes() {
        let mut scanner = GpuProcessScanner::new(&SysRoot::host(), true);
        for row in scanner.scan() {
            println!("{row:?}");
        }
        let started = Instant::now();
        for _ in 0..10 {
            scanner.scan();
        }
        println!("{:?} per scan", started.elapsed() / 10);
    }
}
