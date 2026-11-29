// SPDX-License-Identifier: GPL-3.0-or-later

//! NVIDIA GPUs through NVML, without waking a suspended GPU.
//!
//! GPUs are discovered from sysfs (PCI vendor `0x10de`), not from NVML, so
//! discovery never touches the driver. Before every read the PCI runtime-PM
//! state is checked ([`crate::runtime_pm`], ADR 0019):
//!
//! - Asleep (`suspended`, or on its way in or out; PRIME on-demand): NVML
//!   is not called at all, because any query would power the GPU up, and
//!   it is unloaded while no GPU is awake.
//! - Idle, on a GPU the driver may suspend (`power/control` is `auto`): it
//!   is queried only once per idle period, so the queries never keep it
//!   from suspending; meanwhile the last values are repeated.
//!
//! NVML itself is loaded lazily on the first read of an awake GPU, and
//! unloaded as soon as no NVIDIA metric is subscribed: loading it starts a driver
//! thread and maps ~19 MB (measured), ~15 MB of which unloading frees,
//! while reloading takes ~5 ms.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit};
use hwpulse_i18n::{mark, tr};
use nvml_wrapper::Nvml;
use nvml_wrapper::enum_wrappers::device::{Clock, TemperatureSensor};

use crate::runtime_pm::{Access, RuntimePm};
use crate::sysfs::{list_dir, read_trimmed};
use crate::{ProviderError, Readings, SysRoot, TextValue, any_wanted, descriptor, is_wanted};

const NVIDIA_VENDOR: &str = "0x10de";
/// Wait before retrying after NVML failed to load.
const NVML_RETRY: Duration = Duration::from_secs(60);

/// Fields reported for every NVIDIA GPU, in metric order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    State,
    Temperature,
    Usage,
    MemoryBusUsage,
    VramUsed,
    VramTotal,
    Power,
    PowerLimit,
    ClockGraphics,
    ClockMemory,
    PerformanceState,
}

const FIELDS: [(Field, &str, &str, Unit); 11] = [
    (Field::State, "state", mark("GPU power state"), Unit::None),
    (
        Field::Temperature,
        "temp",
        mark("GPU temperature"),
        Unit::Celsius,
    ),
    (Field::Usage, "usage", mark("GPU usage"), Unit::Percent),
    (
        Field::MemoryBusUsage,
        "mem_bus",
        mark("Memory bus usage"),
        Unit::Percent,
    ),
    (Field::VramUsed, "vram_used", mark("Used VRAM"), Unit::Bytes),
    (
        Field::VramTotal,
        "vram_total",
        mark("Total VRAM"),
        Unit::Bytes,
    ),
    (Field::Power, "power", mark("GPU power"), Unit::Watts),
    (
        Field::PowerLimit,
        "power_limit",
        mark("Power limit"),
        Unit::Watts,
    ),
    (
        Field::ClockGraphics,
        "clock_graphics",
        mark("Core frequency"),
        Unit::Megahertz,
    ),
    (
        Field::ClockMemory,
        "clock_memory",
        mark("Memory frequency"),
        Unit::Megahertz,
    ),
    (
        Field::PerformanceState,
        "pstate",
        mark("Performance state (P)"),
        Unit::Count,
    ),
];

/// NVIDIA GPU metrics.
pub struct NvidiaProvider {
    metrics: Vec<MetricDescriptor>,
    gpus: Vec<Gpu>,
    nvml: Option<Nvml>,
    nvml_failed_at: Option<Instant>,
}

impl std::fmt::Debug for NvidiaProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NvidiaProvider")
            .field("gpus", &self.gpus)
            .field("nvml_loaded", &self.nvml.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct Gpu {
    /// PCI address such as `0000:01:00.0`.
    bus_id: String,
    pm: Option<RuntimePm>,
    /// First metric index; fields follow in [`FIELDS`] order.
    base: usize,
    /// Last value of each field, repeated while an idle GPU is left alone.
    last: [Option<f64>; FIELDS.len()],
    /// It was in use at the last read.
    busy: bool,
    state_text: TextValue,
    /// Its index in the loaded NVML, found once by bus id (a lookup by bus
    /// id copies the id on every call).
    nvml_index: Option<u32>,
}

impl NvidiaProvider {
    /// Returns `None` when there is no NVIDIA display device.
    pub fn discover(root: &SysRoot) -> Result<Option<Self>, ProviderError> {
        let mut metrics = Vec::new();
        let mut gpus = Vec::new();
        for (bus_id, dir) in devices(root) {
            let gpu_id = format!("nvidia{}", gpus.len());
            let base = metrics.len();
            for (_, field, label, unit) in FIELDS {
                let Some(m) = descriptor(
                    &["gpu", &gpu_id, field],
                    tr(label).to_owned(),
                    unit,
                    Category::Gpu,
                    Tier::Fast,
                ) else {
                    return Err(ProviderError::Unavailable(format!(
                        "invalid id for {field}"
                    )));
                };
                metrics.push(m);
            }
            gpus.push(Gpu {
                bus_id,
                pm: RuntimePm::open(&dir),
                base,
                last: [None; FIELDS.len()],
                busy: false,
                state_text: TextValue::default(),
                nvml_index: None,
            });
        }
        if gpus.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            metrics,
            gpus,
            nvml: None,
            nvml_failed_at: None,
        }))
    }
}

/// The NVIDIA display devices as `(PCI bus id, sysfs directory)`, in the
/// order that numbers them: the `n`th is `nvidia<n>` in the metric ids.
pub(crate) fn devices(root: &SysRoot) -> Vec<(String, PathBuf)> {
    list_dir(&root.path("/sys/bus/pci/devices"), |_| true)
        .into_iter()
        .filter(|(_, dir)| {
            read_trimmed(&dir.join("class")).is_some_and(|c| c.starts_with("0x03"))
                && read_trimmed(&dir.join("vendor")).as_deref() == Some(NVIDIA_VENDOR)
        })
        .collect()
}

/// Loads NVML once, retrying at most every [`NVML_RETRY`].
pub(crate) fn load_nvml<'a>(
    nvml: &'a mut Option<Nvml>,
    failed_at: &mut Option<Instant>,
) -> Option<&'a Nvml> {
    if nvml.is_none() {
        if failed_at.is_some_and(|t| t.elapsed() < NVML_RETRY) {
            return None;
        }
        // NVML attaches every NVIDIA GPU here (`NO_ATTACH` leaves it
        // seeing none), so it is only loaded while one of them is awake.
        match Nvml::init() {
            Ok(loaded) => {
                tracing::debug!("NVML loaded");
                *nvml = Some(loaded);
                *failed_at = None;
            }
            Err(error) => {
                // Warned once; the retries every minute stay quiet.
                if failed_at.is_none() {
                    tracing::warn!(%error, "cannot load NVML; NVIDIA metrics unavailable");
                } else {
                    tracing::debug!(%error, "NVML still unavailable");
                }
                *failed_at = Some(Instant::now());
            }
        }
    }
    nvml.as_ref()
}

impl crate::Provider for NvidiaProvider {
    fn name(&self) -> &'static str {
        "nvidia"
    }

    fn tier(&self) -> Tier {
        Tier::Fast
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    fn release(&mut self) {
        for gpu in &mut self.gpus {
            gpu.nvml_index = None;
        }
        if self.nvml.take().is_some() {
            tracing::debug!("NVML unloaded: nothing to ask it");
        }
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        let now = Instant::now();
        let mut awake = false;
        for gpu_index in 0..self.gpus.len() {
            let (base, access) = {
                let gpu = &mut self.gpus[gpu_index];
                let access = match &mut gpu.pm {
                    Some(pm) => pm.access(now, gpu.busy).unwrap_or_else(|error| {
                        // One GPU's sysfs failing must not hide the others.
                        tracing::debug!(%error, "cannot read the GPU's power state");
                        Access::Asleep
                    }),
                    None => Access::Read,
                };
                (gpu.base, access)
            };
            if access != Access::Asleep {
                awake = true;
            }
            if is_wanted(wanted, Some(base)) {
                let state = if access == Access::Asleep {
                    "suspended"
                } else {
                    "active"
                };
                let text = self.gpus[gpu_index].state_text.get(state);
                out.push(base, text);
            }
            if !any_wanted(wanted, base + 1..base + FIELDS.len()) {
                continue;
            }
            match access {
                // Never call NVML on a sleeping GPU: it would wake it up.
                Access::Asleep => self.gpus[gpu_index].busy = false,
                Access::Hold => {
                    let gpu = &self.gpus[gpu_index];
                    for (offset, value) in gpu.last.iter().enumerate().skip(1) {
                        if is_wanted(wanted, Some(base + offset))
                            && let Some(value) = *value
                        {
                            out.number(base + offset, value);
                        }
                    }
                }
                Access::Read => self.read_gpu(gpu_index, wanted, out),
            }
        }
        // Nothing awake to ask: free NVML's memory meanwhile.
        if !awake {
            self.release();
        }
        Ok(())
    }
}

impl NvidiaProvider {
    /// Queries one awake GPU: each NVML call at most once, and the usage
    /// always, since it says whether the GPU is in use.
    fn read_gpu(&mut self, gpu_index: usize, wanted: &[bool], out: &mut Readings) {
        let Self {
            gpus,
            nvml,
            nvml_failed_at,
            ..
        } = self;
        let Some(nvml) = load_nvml(nvml, nvml_failed_at) else {
            return;
        };
        let gpu = &mut gpus[gpu_index];
        let found = match gpu.nvml_index {
            Some(index) => nvml.device_by_index(index),
            None => nvml.device_by_pci_bus_id(gpu.bus_id.as_str()),
        };
        let device = match found {
            Ok(device) => device,
            Err(error) => {
                tracing::debug!(%error, bus_id = gpu.bus_id, "NVML has no device for this GPU");
                gpu.nvml_index = None;
                return;
            }
        };
        if gpu.nvml_index.is_none() {
            gpu.nvml_index = device.index().ok();
        }
        let base = gpu.base;
        let want = |field: Field| {
            FIELDS
                .iter()
                .position(|(f, ..)| *f == field)
                .is_some_and(|offset| is_wanted(wanted, Some(base + offset)))
        };
        let utilization = device.utilization_rates().ok();
        let memory = (want(Field::VramUsed) || want(Field::VramTotal))
            .then(|| device.memory_info().ok())
            .flatten();
        let mut last = [None; FIELDS.len()];
        for (offset, (field, ..)) in FIELDS.iter().enumerate().skip(1) {
            if !is_wanted(wanted, Some(base + offset)) {
                continue;
            }
            last[offset] = match field {
                Field::State => None,
                Field::Temperature => device
                    .temperature(TemperatureSensor::Gpu)
                    .ok()
                    .map(f64::from),
                Field::Usage => utilization.as_ref().map(|u| f64::from(u.gpu)),
                Field::MemoryBusUsage => utilization.as_ref().map(|u| f64::from(u.memory)),
                Field::VramUsed => memory.as_ref().map(|m| m.used as f64),
                Field::VramTotal => memory.as_ref().map(|m| m.total as f64),
                Field::Power => device.power_usage().ok().map(|mw| f64::from(mw) / 1000.0),
                Field::PowerLimit => device
                    .enforced_power_limit()
                    .ok()
                    .map(|mw| f64::from(mw) / 1000.0),
                Field::ClockGraphics => device.clock_info(Clock::Graphics).ok().map(f64::from),
                Field::ClockMemory => device.clock_info(Clock::Memory).ok().map(f64::from),
                Field::PerformanceState => device.performance_state().ok().and_then(pstate_number),
            };
            if let Some(value) = last[offset] {
                out.number(base + offset, value);
            }
        }
        gpu.busy = utilization.is_some_and(|u| u.gpu > 0);
        gpu.last = last;
    }
}

/// `P0` → 0 … `P15` → 15.
fn pstate_number(state: nvml_wrapper::enum_wrappers::device::PerformanceState) -> Option<f64> {
    use nvml_wrapper::enum_wrappers::device::PerformanceState as P;
    let number = match state {
        P::Zero => 0,
        P::One => 1,
        P::Two => 2,
        P::Three => 3,
        P::Four => 4,
        P::Five => 5,
        P::Six => 6,
        P::Seven => 7,
        P::Eight => 8,
        P::Nine => 9,
        P::Ten => 10,
        P::Eleven => 11,
        P::Twelve => 12,
        P::Thirteen => 13,
        P::Fourteen => 14,
        P::Fifteen => 15,
        P::Unknown => return None,
    };
    Some(f64::from(number))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Provider;
    use crate::test_support::{ids, victus};

    #[test]
    fn discovers_gpu_from_sysfs_only() {
        let provider = NvidiaProvider::discover(&victus()).unwrap().unwrap();
        let ids = ids(&provider);
        assert_eq!(ids.len(), FIELDS.len());
        assert_eq!(ids[0], "gpu.nvidia0.state");
        assert!(ids.contains(&"gpu.nvidia0.vram_used".to_owned()));
        assert!(provider.nvml.is_none(), "discovery must not load NVML");
    }

    #[test]
    fn suspended_gpu_is_not_queried() {
        let dir = tempfile::tempdir().unwrap();
        let root = SysRoot::new(dir.path());
        let gpu = root.path("/sys/bus/pci/devices/0000:01:00.0");
        std::fs::create_dir_all(gpu.join("power")).unwrap();
        std::fs::write(gpu.join("class"), "0x030000\n").unwrap();
        std::fs::write(gpu.join("vendor"), "0x10de\n").unwrap();
        std::fs::write(gpu.join("power/runtime_status"), "suspended\n").unwrap();
        let mut provider = NvidiaProvider::discover(&root).unwrap().unwrap();
        let wanted = vec![true; provider.metrics().len()];
        let mut out = Readings::default();
        provider.read(&wanted, &mut out).unwrap();
        let values: Vec<_> = out.iter().collect();
        assert_eq!(values.len(), 1);
        assert_eq!(values[0].1, hwpulse_core::Value::Text("suspended".into()));
        assert!(
            provider.nvml.is_none(),
            "NVML must not be loaded for a sleeping GPU"
        );
    }

    /// `cargo test -p hwpulse-providers real_gpu -- --ignored --nocapture`
    #[test]
    #[ignore = "asks the real NVIDIA driver; for checking on a machine with one"]
    fn real_gpu() {
        let mut provider = NvidiaProvider::discover(&SysRoot::host())
            .unwrap()
            .expect("no NVIDIA GPU");
        let wanted = vec![true; provider.metrics().len()];
        let mut out = Readings::default();
        provider.read(&wanted, &mut out).unwrap();
        for (index, value) in out.iter() {
            println!("{:<28} {value:?}", provider.metrics()[*index].id.as_str());
        }
        assert!(out.iter().count() > 1, "NVML answered nothing");
    }
}
