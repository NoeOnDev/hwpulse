// SPDX-License-Identifier: GPL-3.0-or-later

//! NVIDIA GPUs through NVML, without waking a suspended GPU.
//!
//! GPUs are discovered from sysfs (PCI vendor `0x10de`), not from NVML, so
//! discovery never touches the driver. Before every read the PCI runtime-PM
//! state is checked: if the GPU is `suspended` (PRIME on-demand, idle), NVML
//! is not called at all, because any NVML query would power the GPU up.
//! NVML itself is loaded lazily on the first read of an awake GPU, and
//! unloaded as soon as no NVIDIA metric is subscribed: loading it starts a
//! driver thread and maps ~19 MB (measured), ~15 MB of which unloading frees,
//! while reloading takes ~5 ms.

use std::time::{Duration, Instant};

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit, Value};
use nvml_wrapper::Nvml;
use nvml_wrapper::enum_wrappers::device::{Clock, TemperatureSensor};

use crate::sysfs::{CachedFile, list_dir, read_trimmed};
use crate::{ProviderError, Readings, SysRoot, any_wanted, descriptor, is_wanted};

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
    (
        Field::State,
        "state",
        "Estado de energía de la GPU",
        Unit::None,
    ),
    (
        Field::Temperature,
        "temp",
        "Temperatura de la GPU",
        Unit::Celsius,
    ),
    (Field::Usage, "usage", "Uso de la GPU", Unit::Percent),
    (
        Field::MemoryBusUsage,
        "mem_bus",
        "Uso del bus de memoria",
        Unit::Percent,
    ),
    (Field::VramUsed, "vram_used", "VRAM usada", Unit::Bytes),
    (Field::VramTotal, "vram_total", "VRAM total", Unit::Bytes),
    (Field::Power, "power", "Consumo de la GPU", Unit::Watts),
    (
        Field::PowerLimit,
        "power_limit",
        "Límite de consumo",
        Unit::Watts,
    ),
    (
        Field::ClockGraphics,
        "clock_graphics",
        "Frecuencia del núcleo",
        Unit::Megahertz,
    ),
    (
        Field::ClockMemory,
        "clock_memory",
        "Frecuencia de la memoria",
        Unit::Megahertz,
    ),
    (
        Field::PerformanceState,
        "pstate",
        "Estado de rendimiento (P)",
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
    runtime_status: Option<CachedFile>,
    /// First metric index; fields follow in [`FIELDS`] order.
    base: usize,
}

impl NvidiaProvider {
    /// Returns `None` when there is no NVIDIA display device.
    pub fn discover(root: &SysRoot) -> Result<Option<Self>, ProviderError> {
        let mut metrics = Vec::new();
        let mut gpus = Vec::new();
        for (bus_id, dir) in list_dir(&root.path("/sys/bus/pci/devices"), |_| true) {
            let is_display =
                read_trimmed(&dir.join("class")).is_some_and(|c| c.starts_with("0x03"));
            if !is_display || read_trimmed(&dir.join("vendor")).as_deref() != Some(NVIDIA_VENDOR) {
                continue;
            }
            let gpu_id = format!("nvidia{}", gpus.len());
            let base = metrics.len();
            for (_, field, label, unit) in FIELDS {
                let Some(m) = descriptor(
                    &["gpu", &gpu_id, field],
                    label.to_owned(),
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
            let runtime_status = CachedFile::open_optional(dir.join("power/runtime_status"));
            gpus.push(Gpu {
                bus_id,
                runtime_status,
                base,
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

    /// Loads NVML once, retrying at most every [`NVML_RETRY`].
    fn nvml(&mut self) -> Option<&Nvml> {
        if self.nvml.is_none() {
            if self
                .nvml_failed_at
                .is_some_and(|t| t.elapsed() < NVML_RETRY)
            {
                return None;
            }
            match Nvml::init() {
                Ok(nvml) => {
                    tracing::info!("NVML loaded");
                    self.nvml = Some(nvml);
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot load NVML; NVIDIA metrics unavailable");
                    self.nvml_failed_at = Some(Instant::now());
                }
            }
        }
        self.nvml.as_ref()
    }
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
        if self.nvml.take().is_some() {
            tracing::debug!("NVML unloaded: no NVIDIA metric is subscribed");
        }
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        for gpu_index in 0..self.gpus.len() {
            let (base, suspended) = {
                let gpu = &mut self.gpus[gpu_index];
                let suspended = match &mut gpu.runtime_status {
                    Some(file) => file.read_equals("suspended")?,
                    None => false,
                };
                (gpu.base, suspended)
            };
            let state_index = base;
            if is_wanted(wanted, Some(state_index)) {
                let state = if suspended { "suspended" } else { "active" };
                out.push(state_index, Value::Text(state.into()));
            }
            // Never call NVML on a sleeping GPU: it would wake it up.
            if suspended || !any_wanted(wanted, base + 1..base + FIELDS.len()) {
                continue;
            }
            let bus_id = self.gpus[gpu_index].bus_id.clone();
            let Some(nvml) = self.nvml() else { continue };
            let device = match nvml.device_by_pci_bus_id(bus_id.as_str()) {
                Ok(device) => device,
                Err(error) => {
                    tracing::debug!(%error, bus_id, "NVML has no device for this GPU");
                    continue;
                }
            };
            for (offset, (field, ..)) in FIELDS.iter().enumerate().skip(1) {
                let index = base + offset;
                if !is_wanted(wanted, Some(index)) {
                    continue;
                }
                let value = match field {
                    Field::State => None,
                    Field::Temperature => device
                        .temperature(TemperatureSensor::Gpu)
                        .ok()
                        .map(f64::from),
                    Field::Usage => device.utilization_rates().ok().map(|u| f64::from(u.gpu)),
                    Field::MemoryBusUsage => {
                        device.utilization_rates().ok().map(|u| f64::from(u.memory))
                    }
                    Field::VramUsed => device.memory_info().ok().map(|m| m.used as f64),
                    Field::VramTotal => device.memory_info().ok().map(|m| m.total as f64),
                    Field::Power => device.power_usage().ok().map(|mw| f64::from(mw) / 1000.0),
                    Field::PowerLimit => device
                        .enforced_power_limit()
                        .ok()
                        .map(|mw| f64::from(mw) / 1000.0),
                    Field::ClockGraphics => device.clock_info(Clock::Graphics).ok().map(f64::from),
                    Field::ClockMemory => device.clock_info(Clock::Memory).ok().map(f64::from),
                    Field::PerformanceState => {
                        device.performance_state().ok().and_then(pstate_number)
                    }
                };
                if let Some(value) = value {
                    out.number(index, value);
                }
            }
        }
        Ok(())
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
        assert_eq!(values[0].1, Value::Text("suspended".into()));
        assert!(
            provider.nvml.is_none(),
            "NVML must not be loaded for a sleeping GPU"
        );
    }
}
