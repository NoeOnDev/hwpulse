// SPDX-License-Identifier: GPL-3.0-or-later

//! Devices that suspend on their own (runtime power management).
//!
//! To answer a read, many drivers take a runtime-PM reference on their
//! device: `amdgpu` for `gpu_busy_percent` and every hwmon sensor, `i915`
//! for the RC6 counter, NVML for any NVIDIA query. That resumes a sleeping
//! device, and on an awake one it restarts the autosuspend countdown (5 s
//! for `amdgpu`, 10 s for `i915`), so reading every second keeps the device
//! awake for good. A provider reading one of them asks [`RuntimePm::access`]
//! first (ADR 0019):
//!
//! - **Asleep** (`suspended`, or on its way in or out): nothing is read.
//! - **In use**, by someone else: read at the subscriber's pace; the reads
//!   cost the device nothing it was not already spending.
//! - **Awake but idle**, when the driver lets it suspend (`power/control`
//!   is `auto`): read at most once per autosuspend delay, plus a margin, so
//!   the device can fall asleep between two reads. Meanwhile the provider
//!   repeats its last values.
//!
//! With `power/control` at `on` the device never suspends, so reads are
//! never held back.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::ProviderError;
use crate::sysfs::{CachedFile, read_trimmed};

/// Autosuspend delay when the driver does not publish one (the NVIDIA
/// driver keeps its own idle timer).
const DEFAULT_DELAY: Duration = Duration::from_secs(10);
/// Added to the delay, so the device has time to suspend before the next
/// read looks at it.
const MARGIN: Duration = Duration::from_secs(1);

/// What a provider may do with the device now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    /// Asleep, or entering or leaving sleep: any read would wake it.
    Asleep,
    /// Awake and idle, read too recently: repeat the last values.
    Hold,
    /// Read it.
    Read,
}

/// The runtime power management of one device.
#[derive(Debug)]
pub(crate) struct RuntimePm {
    /// `power/runtime_status`.
    status: CachedFile,
    /// `power/control`: `auto` lets the device suspend on its own. Read on
    /// every check, since `powertop --auto-tune` and TLP change it.
    control: Option<CachedFile>,
    /// Shortest time between two reads of an idle device.
    idle_gap: Duration,
    last_read: Option<Instant>,
}

impl RuntimePm {
    /// The runtime PM of the sysfs device directory `device`, or `None`
    /// when the kernel publishes none.
    pub(crate) fn open(device: &Path) -> Option<Self> {
        let status = CachedFile::open_optional(device.join("power/runtime_status"))?;
        let delay = read_trimmed(&device.join("power/autosuspend_delay_ms"))
            .and_then(|ms| ms.parse::<u64>().ok())
            .map_or(DEFAULT_DELAY, Duration::from_millis);
        Some(Self {
            status,
            control: CachedFile::open_optional(device.join("power/control")),
            idle_gap: delay + MARGIN,
            last_read: None,
        })
    }

    /// The runtime PM that governs `device`: its own or, when it has none,
    /// the closest ancestor's that has one (a hwmon chip of a PCI card).
    /// `None` when no device up to the root suspends on its own.
    pub(crate) fn governing(device: &Path) -> Option<Self> {
        let mut dir = std::fs::canonicalize(device).ok()?;
        loop {
            let status = read_trimmed(&dir.join("power/runtime_status"));
            if status.is_some_and(|s| s != "unsupported") {
                return Self::open(&dir);
            }
            if !dir.pop() || dir.as_os_str() == "/sys/devices" || dir.as_os_str() == "/" {
                return None;
            }
        }
    }

    /// Whether the device may be read now. `busy`: it was in use at the
    /// last read, so someone else keeps it awake.
    pub(crate) fn access(&mut self, now: Instant, busy: bool) -> Result<Access, ProviderError> {
        match self.status.read_str()?.trim() {
            "active" => {}
            // Runtime PM is off for this device: reading costs nothing.
            "unsupported" => return Ok(Access::Read),
            // "suspended", "suspending", "resuming", "error".
            _ => {
                self.last_read = None;
                return Ok(Access::Asleep);
            }
        }
        let automatic = match &mut self.control {
            Some(file) => file.read_equals("auto")?,
            None => false,
        };
        let recent = self
            .last_read
            .is_some_and(|at| now.duration_since(at) < self.idle_gap);
        if automatic && !busy && recent {
            return Ok(Access::Hold);
        }
        self.last_read = Some(now);
        Ok(Access::Read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(status: &str, control: &str, delay_ms: Option<u64>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("power")).unwrap();
        std::fs::write(dir.path().join("power/runtime_status"), status).unwrap();
        std::fs::write(dir.path().join("power/control"), control).unwrap();
        if let Some(ms) = delay_ms {
            std::fs::write(
                dir.path().join("power/autosuspend_delay_ms"),
                format!("{ms}\n"),
            )
            .unwrap();
        }
        dir
    }

    #[test]
    fn idle_device_is_left_time_to_suspend() {
        let dir = device("active\n", "auto\n", Some(5000));
        let mut pm = RuntimePm::open(dir.path()).unwrap();
        let start = Instant::now();
        assert_eq!(pm.access(start, false).unwrap(), Access::Read);
        // Within the delay plus the margin: hold, whatever the pace.
        let soon = start + Duration::from_secs(1);
        assert_eq!(pm.access(soon, false).unwrap(), Access::Hold);
        let later = start + Duration::from_millis(5900);
        assert_eq!(pm.access(later, false).unwrap(), Access::Hold);
        assert_eq!(
            pm.access(start + Duration::from_secs(6), false).unwrap(),
            Access::Read
        );
    }

    #[test]
    fn busy_device_is_read_at_the_subscribers_pace() {
        let dir = device("active\n", "auto\n", Some(5000));
        let mut pm = RuntimePm::open(dir.path()).unwrap();
        let start = Instant::now();
        assert_eq!(pm.access(start, true).unwrap(), Access::Read);
        let soon = start + Duration::from_secs(1);
        assert_eq!(pm.access(soon, true).unwrap(), Access::Read);
    }

    #[test]
    fn sleeping_device_is_never_read() {
        for status in ["suspended\n", "suspending\n", "resuming\n", "error\n"] {
            let dir = device(status, "auto\n", None);
            let mut pm = RuntimePm::open(dir.path()).unwrap();
            assert_eq!(
                pm.access(Instant::now(), true).unwrap(),
                Access::Asleep,
                "{status}"
            );
        }
    }

    #[test]
    fn device_that_never_suspends_is_not_held_back() {
        let dir = device("active\n", "on\n", None);
        let mut pm = RuntimePm::open(dir.path()).unwrap();
        let start = Instant::now();
        assert_eq!(pm.access(start, false).unwrap(), Access::Read);
        let soon = start + Duration::from_secs(1);
        assert_eq!(pm.access(soon, false).unwrap(), Access::Read);
        let unsupported = device("unsupported\n", "auto\n", None);
        let mut pm = RuntimePm::open(unsupported.path()).unwrap();
        assert_eq!(pm.access(start, false).unwrap(), Access::Read);
        assert_eq!(pm.access(soon, false).unwrap(), Access::Read);
    }

    #[test]
    fn delay_defaults_when_the_driver_keeps_its_own() {
        let dir = device("active\n", "auto\n", None);
        let pm = RuntimePm::open(dir.path()).unwrap();
        assert_eq!(pm.idle_gap, DEFAULT_DELAY + MARGIN);
    }

    #[test]
    fn hwmon_chip_follows_its_card() {
        let card = device("active\n", "auto\n", Some(5000));
        let chip = card.path().join("hwmon/hwmon3");
        std::fs::create_dir_all(chip.join("power")).unwrap();
        std::fs::write(chip.join("power/runtime_status"), "unsupported\n").unwrap();
        let pm = RuntimePm::governing(&chip).unwrap();
        assert_eq!(pm.idle_gap, Duration::from_millis(5000) + MARGIN);
    }
}
