// SPDX-License-Identifier: GPL-3.0-or-later

//! Intel integrated GPU frequency and approximate activity, without root.
//!
//! Activity is derived from the RC6 residency counter: the share of time the
//! GPU was *not* in its RC6 sleep state. It is an approximation (an awake but
//! idle GPU counts as active); per-engine usage needs the i915 PMU, which is
//! the privileged service's job.

use std::time::Instant;

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit};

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
}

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
                "Frecuencia de la iGPU",
                Unit::Megahertz,
                "gt_act_freq_mhz",
            );
            let freq_max = add(
                "freq_max",
                "Frecuencia máxima de la iGPU",
                Unit::Megahertz,
                "gt_RP0_freq_mhz",
            );
            let mut busy = add(
                "busy",
                "Actividad de la iGPU (aprox.)",
                Unit::Percent,
                "power/rc6_residency_ms",
            );
            let previous_rc6 = busy
                .as_mut()
                .and_then(|(_, file)| file.read_f64().ok())
                .map(|ms| (ms, Instant::now()));
            gpus.push(Gpu {
                freq,
                freq_max,
                busy,
                previous_rc6,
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

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        for gpu in &mut self.gpus {
            for (index, file) in [&mut gpu.freq, &mut gpu.freq_max].into_iter().flatten() {
                if is_wanted(wanted, Some(*index))
                    && let Ok(mhz) = file.read_f64()
                {
                    out.number(*index, mhz);
                }
            }
            if let Some((index, file)) = &mut gpu.busy
                && is_wanted(wanted, Some(*index))
                && let Ok(rc6_ms) = file.read_f64()
            {
                let now = Instant::now();
                if let Some((previous_ms, at)) = gpu.previous_rc6 {
                    let elapsed_ms = now.duration_since(at).as_secs_f64() * 1000.0;
                    if elapsed_ms > 0.0 {
                        let asleep = ((rc6_ms - previous_ms) / elapsed_ms).clamp(0.0, 1.0);
                        out.number(*index, 100.0 * (1.0 - asleep));
                    }
                }
                gpu.previous_rc6 = Some((rc6_ms, now));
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
        std::thread::sleep(std::time::Duration::from_millis(100));
        // No RC6 progress at all: fully active.
        let values = read_all(&mut provider);
        assert!(value_of(&values, "gpu.intel0.busy").unwrap() > 99.0);
        assert_eq!(value_of(&values, "gpu.intel0.freq"), Some(300.0));
    }
}
