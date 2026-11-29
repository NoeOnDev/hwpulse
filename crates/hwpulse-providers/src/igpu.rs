// SPDX-License-Identifier: GPL-3.0-or-later

//! Intel integrated GPU frequency and approximate activity, without root.
//!
//! Activity is derived from the RC6 residency counter: the share of time the
//! GPU was *not* in its RC6 sleep state. It is an approximation (an awake but
//! idle GPU counts as active); per-engine usage needs the i915 PMU, which is
//! the privileged service's job.
//!
//! The frequency files are safe to read at any time (i915 answers them
//! only if the GPU is already awake). The RC6 counter is not: reading it
//! resumes a suspended GPU and restarts the autosuspend countdown of an
//! awake one, so it is governed by [`crate::runtime_pm`] (ADR 0019).

use std::time::Instant;

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit};
use hwpulse_i18n::tr;

use crate::runtime_pm::{Access, RuntimePm};
use crate::sysfs::{CachedFile, list_dir, read_trimmed};
use crate::{ProviderError, Readings, SysRoot, descriptor, is_wanted};

const INTEL_VENDOR: &str = "0x8086";

/// Intel GPU metrics.
#[derive(Debug)]
pub struct IntelGpuProvider {
    metrics: Vec<MetricDescriptor>,
    gpus: Vec<Gpu>,
}

#[derive(Debug)]
struct Gpu {
    freq: Option<(usize, CachedFile)>,
    freq_max: Option<(usize, CachedFile)>,
    busy: Option<(usize, CachedFile)>,
    previous_rc6: Option<(f64, Instant)>,
    /// Last activity computed, repeated while an idle GPU is left alone.
    last_busy: Option<f64>,
    pm: Option<RuntimePm>,
}

/// Activity above which the GPU counts as in use: reading it then costs
/// nothing it was not already spending. The RC6 estimate counts an awake
/// but idle GPU as active, so a few percent is idle (3–4 % measured on
/// the reference machine with nothing on screen through it).
const IN_USE_PERCENT: f64 = 10.0;

impl IntelGpuProvider {
    /// Returns `None` when no Intel GPU with i915 frequency files exists.
    pub fn discover(root: &SysRoot) -> Result<Option<Self>, ProviderError> {
        let mut metrics = Vec::new();
        let mut gpus = Vec::new();
        let cards = list_dir(&root.path("/sys/class/drm"), |n| {
            n.strip_prefix("card")
                .is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_digit()))
        });
        for (_, dir) in cards {
            if read_trimmed(&dir.join("device/vendor")).as_deref() != Some(INTEL_VENDOR)
                || !dir.join("gt_act_freq_mhz").exists()
            {
                continue;
            }
            let gpu_id = format!("intel{}", gpus.len());
            let mut add = |field: &str, label: &str, unit: Unit, file: &str| {
                let file = CachedFile::open_optional(dir.join(file))?;
                let m = descriptor(
                    &["gpu", &gpu_id, field],
                    label.to_owned(),
                    unit,
                    Category::Gpu,
                    Tier::Fast,
                )?;
                metrics.push(m);
                Some((metrics.len() - 1, file))
            };
            let freq = add(
                "freq",
                tr("iGPU frequency"),
                Unit::Megahertz,
                "gt_act_freq_mhz",
            );
            let freq_max = add(
                "freq_max",
                tr("iGPU maximum frequency"),
                Unit::Megahertz,
                "gt_RP0_freq_mhz",
            );
            // Not read here: discovery must not wake the GPU either.
            let busy = add(
                "busy",
                tr("iGPU activity (approx.)"),
                Unit::Percent,
                "power/rc6_residency_ms",
            );
            gpus.push(Gpu {
                freq,
                freq_max,
                busy,
                previous_rc6: None,
                last_busy: None,
                pm: RuntimePm::open(&dir.join("device")),
            });
        }
        if metrics.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self { metrics, gpus }))
    }
}

impl crate::Provider for IntelGpuProvider {
    fn name(&self) -> &'static str {
        "igpu"
    }

    fn tier(&self) -> Tier {
        Tier::Fast
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    /// Unread for a while: the next activity is measured afresh.
    fn release(&mut self) {
        for gpu in &mut self.gpus {
            gpu.previous_rc6 = None;
            gpu.last_busy = None;
        }
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        for gpu in &mut self.gpus {
            for (index, file) in [&mut gpu.freq, &mut gpu.freq_max].into_iter().flatten() {
                if is_wanted(wanted, Some(*index))
                    && let Ok(mhz) = file.read_f64()
                {
                    out.number(*index, mhz);
                }
            }
            let Some((index, file)) = &mut gpu.busy else {
                continue;
            };
            if !is_wanted(wanted, Some(*index)) {
                continue;
            }
            let now = Instant::now();
            // Without a value yet, the second read that gives the first
            // one is let through: the activity needs two counter readings.
            let in_use = gpu.last_busy.is_none_or(|busy| busy > IN_USE_PERCENT);
            let access = match &mut gpu.pm {
                Some(pm) => pm.access(now, in_use).unwrap_or(Access::Asleep),
                None => Access::Read,
            };
            match access {
                // Suspended: in RC6, so idle. The next delta starts afresh.
                Access::Asleep => {
                    gpu.previous_rc6 = None;
                    gpu.last_busy = Some(0.0);
                    out.number(*index, 0.0);
                }
                Access::Hold => {
                    if let Some(busy) = gpu.last_busy {
                        out.number(*index, busy);
                    }
                }
                Access::Read => {
                    let Ok(rc6_ms) = file.read_f64() else {
                        continue;
                    };
                    if let Some((previous_ms, at)) = gpu.previous_rc6 {
                        let elapsed_ms = now.duration_since(at).as_secs_f64() * 1000.0;
                        if elapsed_ms > 0.0 {
                            let asleep = ((rc6_ms - previous_ms) / elapsed_ms).clamp(0.0, 1.0);
                            let busy = 100.0 * (1.0 - asleep);
                            gpu.last_busy = Some(busy);
                            out.number(*index, busy);
                        }
                    }
                    gpu.previous_rc6 = Some((rc6_ms, now));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ids, read_all, value_of, victus};

    #[test]
    fn discovers_reference_igpu() {
        let provider = IntelGpuProvider::discover(&victus()).unwrap().unwrap();
        assert_eq!(
            ids(&provider),
            ["gpu.intel0.freq", "gpu.intel0.freq_max", "gpu.intel0.busy"]
        );
    }

    #[test]
    fn activity_is_time_outside_rc6() {
        let dir = tempfile::tempdir().unwrap();
        let root = SysRoot::new(dir.path());
        let card = root.path("/sys/class/drm/card1");
        std::fs::create_dir_all(card.join("device")).unwrap();
        std::fs::create_dir_all(card.join("power")).unwrap();
        std::fs::write(card.join("device/vendor"), "0x8086\n").unwrap();
        std::fs::write(card.join("gt_act_freq_mhz"), "300\n").unwrap();
        std::fs::write(card.join("power/rc6_residency_ms"), "1000\n").unwrap();
        let mut provider = IntelGpuProvider::discover(&root).unwrap().unwrap();
        // The first read only starts counting.
        let first = read_all(&mut provider);
        assert_eq!(value_of(&first, "gpu.intel0.busy"), None);
        std::thread::sleep(std::time::Duration::from_millis(100));
        // No RC6 progress at all: fully active.
        let values = read_all(&mut provider);
        assert!(value_of(&values, "gpu.intel0.busy").unwrap() > 99.0);
        assert_eq!(value_of(&values, "gpu.intel0.freq"), Some(300.0));
    }

    #[test]
    fn suspended_igpu_is_idle_without_reading_rc6() {
        let dir = tempfile::tempdir().unwrap();
        let root = SysRoot::new(dir.path());
        let card = root.path("/sys/class/drm/card1");
        std::fs::create_dir_all(card.join("device/power")).unwrap();
        std::fs::create_dir_all(card.join("power")).unwrap();
        std::fs::write(card.join("device/vendor"), "0x8086\n").unwrap();
        std::fs::write(card.join("device/power/runtime_status"), "suspended\n").unwrap();
        std::fs::write(card.join("gt_act_freq_mhz"), "0\n").unwrap();
        // Reading this would fail: proof that it is left alone.
        std::fs::write(card.join("power/rc6_residency_ms"), "unreadable\n").unwrap();
        let mut provider = IntelGpuProvider::discover(&root).unwrap().unwrap();
        let values = read_all(&mut provider);
        assert_eq!(value_of(&values, "gpu.intel0.busy"), Some(0.0));
    }

    /// `cargo test -p hwpulse-providers real_igpu -- --ignored --nocapture`
    #[test]
    #[ignore = "reads the real Intel GPU; for checking on a machine with one"]
    fn real_igpu() {
        let mut provider = IntelGpuProvider::discover(&SysRoot::host())
            .unwrap()
            .expect("no Intel GPU");
        let first = read_all(&mut provider);
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let second = read_all(&mut provider);
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let third = read_all(&mut provider);
        println!("first  {first:?}");
        println!("second {second:?}");
        println!("third  {third:?}");
    }
}
