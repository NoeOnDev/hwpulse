// SPDX-License-Identifier: GPL-3.0-or-later

//! AMD GPUs (`amdgpu` driver), discrete and integrated, from sysfs alone:
//! no library, no root.
//!
//! Files (kernel `Documentation/gpu/amdgpu/`): `gpu_busy_percent`,
//! `mem_busy_percent` and `mem_info_vram_*` in the PCI device directory,
//! and the driver's hwmon chip for temperatures (`edge`, `junction`, `mem`),
//! power (µW), clocks (Hz) and the fan.
//!
//! Every one of those reads takes a runtime-PM reference: it resumes a
//! suspended GPU and restarts the autosuspend countdown of an awake one.
//! So nothing but `power/runtime_status` is read while the GPU sleeps, and
//! an idle GPU is read only once per autosuspend delay, which leaves it
//! time to fall asleep ([`crate::runtime_pm`]).

use std::time::Instant;

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit};
use hwpulse_i18n::{mark, tr};

use crate::runtime_pm::{Access, RuntimePm};
use crate::sysfs::{CachedFile, list_dir, parse_sensor_file, read_trimmed};
use crate::{ProviderError, Readings, SysRoot, TextValue, descriptor, is_wanted};

const AMD_VENDOR: &str = "0x1002";

/// One numeric field: where it comes from and how to scale it.
#[derive(Debug)]
struct Field {
    index: usize,
    file: CachedFile,
    scale: f64,
    /// Last value read, repeated while an idle GPU is left alone.
    last: Option<f64>,
}

#[derive(Debug)]
struct Gpu {
    /// Runtime power management, with the metric index of the state.
    runtime: Option<(Option<usize>, RuntimePm)>,
    fields: Vec<Field>,
    /// Position in `fields` of the usage, which tells whether the GPU is
    /// in use.
    usage: Option<usize>,
    /// It was in use at the last read.
    busy: bool,
    state_text: TextValue,
}

/// AMD GPU metrics.
#[derive(Debug)]
pub struct AmdGpuProvider {
    metrics: Vec<MetricDescriptor>,
    gpus: Vec<Gpu>,
}

/// A source file of an AMD GPU and how it is offered.
struct Source<'a> {
    field: &'a str,
    label: &'a str,
    unit: Unit,
    path: std::path::PathBuf,
    scale: f64,
}

impl AmdGpuProvider {
    /// Returns `None` when no AMD GPU with the `amdgpu` sysfs files exists.
    pub fn discover(root: &SysRoot) -> Result<Option<Self>, ProviderError> {
        let devices: Vec<std::path::PathBuf> = list_dir(&root.path("/sys/class/drm"), |n| {
            n.strip_prefix("card")
                .is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_digit()))
        })
        .into_iter()
        .map(|(_, dir)| dir.join("device"))
        .filter(|device| {
            read_trimmed(&device.join("vendor")).as_deref() == Some(AMD_VENDOR)
                && device.join("gpu_busy_percent").exists()
        })
        .collect();

        let mut metrics = Vec::new();
        let mut gpus = Vec::new();
        let several = devices.len() > 1;
        for (number, device) in devices.iter().enumerate() {
            let gpu_id = format!("amd{number}");
            // "GPU temperature" alone is ambiguous with two of them.
            let suffix = if several {
                format!(" (AMD {})", number + 1)
            } else {
                String::new()
            };
            let mut add = |field: &str, label: &'static str, unit: Unit| {
                let m = descriptor(
                    &["gpu", &gpu_id, field],
                    format!("{}{suffix}", tr(label)),
                    unit,
                    Category::Gpu,
                    Tier::Fast,
                )?;
                metrics.push(m);
                Some(metrics.len() - 1)
            };

            let runtime = RuntimePm::open(device)
                .map(|pm| (add("state", mark("GPU power state"), Unit::None), pm));
            let mut fields = Vec::new();
            let mut usage = None;
            for source in sources(device) {
                let Some(file) = CachedFile::open_optional(&source.path) else {
                    continue;
                };
                if let Some(index) = add(source.field, source.label, source.unit) {
                    if source.field == "usage" {
                        usage = Some(fields.len());
                    }
                    fields.push(Field {
                        index,
                        file,
                        scale: source.scale,
                        last: None,
                    });
                }
            }
            gpus.push(Gpu {
                runtime,
                fields,
                usage,
                busy: false,
                state_text: TextValue::default(),
            });
        }
        if metrics.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self { metrics, gpus }))
    }
}

/// Files of the PCI device directory: `(field, label, unit, file)`.
const DEVICE_FILES: [(&str, &str, Unit, &str); 4] = [
    (
        "usage",
        mark("GPU usage"),
        Unit::Percent,
        "gpu_busy_percent",
    ),
    (
        "mem_bus",
        mark("Memory bus usage"),
        Unit::Percent,
        "mem_busy_percent",
    ),
    (
        "vram_used",
        mark("Used VRAM"),
        Unit::Bytes,
        "mem_info_vram_used",
    ),
    (
        "vram_total",
        mark("Total VRAM"),
        Unit::Bytes,
        "mem_info_vram_total",
    ),
];

/// The files offered for one GPU, in display order; missing ones are
/// skipped by the caller.
fn sources(device: &std::path::Path) -> Vec<Source<'static>> {
    let mut list: Vec<Source<'static>> = DEVICE_FILES
        .iter()
        .map(|&(field, label, unit, name)| Source {
            field,
            label,
            unit,
            path: device.join(name),
            scale: 1.0,
        })
        .collect();
    if let Some(hwmon) = list_dir(&device.join("hwmon"), |n| n.starts_with("hwmon"))
        .into_iter()
        .map(|(_, dir)| dir)
        .find(|dir| read_trimmed(&dir.join("name")).as_deref() == Some("amdgpu"))
    {
        list.extend(hwmon_sources(&hwmon));
    }
    list
}

/// Sensors of the driver's hwmon chip.
fn hwmon_sources(hwmon: &std::path::Path) -> Vec<Source<'static>> {
    let mut list = Vec::new();
    // Labelled sensors: temp*_label (edge, junction, mem), then
    // freq*_label (sclk, mclk).
    let mut labelled = list_dir(hwmon, |n| {
        matches!(parse_sensor_file(n), Some(("temp" | "freq", _, "input")))
    });
    labelled.sort_by_key(|(name, _)| !name.starts_with("temp"));
    for (name, path) in labelled {
        let Some((kind, number, _)) = parse_sensor_file(&name) else {
            continue;
        };
        let label = read_trimmed(&hwmon.join(format!("{kind}{number}_label"))).unwrap_or_default();
        let (field, text, unit, scale) = match (kind, label.as_str()) {
            ("temp", "edge") => ("temp", mark("GPU temperature"), Unit::Celsius, 0.001),
            ("temp", "junction") => (
                "temp_junction",
                mark("Hotspot temperature"),
                Unit::Celsius,
                0.001,
            ),
            ("temp", "mem") => ("temp_mem", mark("VRAM temperature"), Unit::Celsius, 0.001),
            ("freq", "sclk") => (
                "clock_graphics",
                mark("Core frequency"),
                Unit::Megahertz,
                1e-6,
            ),
            ("freq", "mclk") => (
                "clock_memory",
                mark("Memory frequency"),
                Unit::Megahertz,
                1e-6,
            ),
            _ => continue,
        };
        list.push(Source {
            field,
            label: text,
            unit,
            path,
            scale,
        });
    }
    // Older chips report an average, newer ones an instant value.
    let power = ["power1_average", "power1_input"]
        .into_iter()
        .map(|name| hwmon.join(name))
        .find(|path| path.exists());
    if let Some(path) = power {
        list.push(Source {
            field: "power",
            label: mark("GPU power"),
            unit: Unit::Watts,
            path,
            scale: 1e-6,
        });
    }
    list.push(Source {
        field: "power_limit",
        label: mark("Power limit"),
        unit: Unit::Watts,
        path: hwmon.join("power1_cap"),
        scale: 1e-6,
    });
    list.push(Source {
        field: "fan",
        label: mark("GPU fan"),
        unit: Unit::Rpm,
        path: hwmon.join("fan1_input"),
        scale: 1.0,
    });
    list
}

impl crate::Provider for AmdGpuProvider {
    fn name(&self) -> &'static str {
        "amdgpu"
    }

    fn tier(&self) -> Tier {
        Tier::Fast
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        let now = Instant::now();
        for gpu in &mut self.gpus {
            let access = match &mut gpu.runtime {
                Some((_, pm)) => pm.access(now, gpu.busy).unwrap_or_else(|error| {
                    // One GPU's sysfs failing must not hide the others.
                    tracing::debug!(%error, "cannot read the GPU's power state");
                    Access::Asleep
                }),
                None => Access::Read,
            };
            if let Some((Some(index), _)) = &gpu.runtime
                && is_wanted(wanted, Some(*index))
            {
                let text = if access == Access::Asleep {
                    "suspended"
                } else {
                    "active"
                };
                out.push(*index, gpu.state_text.get(text));
            }
            match access {
                // Any other read would wake the GPU up.
                Access::Asleep => gpu.busy = false,
                Access::Hold => {
                    for field in &gpu.fields {
                        if is_wanted(wanted, Some(field.index))
                            && let Some(value) = field.last
                        {
                            out.number(field.index, value);
                        }
                    }
                }
                Access::Read => {
                    for (position, field) in gpu.fields.iter_mut().enumerate() {
                        let shown = is_wanted(wanted, Some(field.index));
                        // The usage is read even when nobody shows it: it
                        // says whether reading at full pace is free.
                        if !shown && gpu.usage != Some(position) {
                            continue;
                        }
                        field.last = field.file.read_f64().ok().map(|raw| raw * field.scale);
                        if shown && let Some(value) = field.last {
                            out.number(field.index, value);
                        }
                    }
                    gpu.busy = gpu
                        .usage
                        .and_then(|position| gpu.fields[position].last)
                        .is_some_and(|usage| usage > 0.0);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Provider;
    use crate::test_support::{ids, read_all, value_of};

    fn fixture() -> SysRoot {
        SysRoot::new(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../fixtures/synthetic-amd-desktop"),
        )
    }

    #[test]
    fn discovers_discrete_and_integrated_gpus() {
        let provider = AmdGpuProvider::discover(&fixture()).unwrap().unwrap();
        assert_eq!(
            ids(&provider),
            [
                // card0: the integrated Radeon (no fan, instant power).
                "gpu.amd0.state",
                "gpu.amd0.usage",
                "gpu.amd0.vram_used",
                "gpu.amd0.vram_total",
                "gpu.amd0.temp",
                "gpu.amd0.clock_graphics",
                "gpu.amd0.power",
                // card1: the discrete Radeon.
                "gpu.amd1.state",
                "gpu.amd1.usage",
                "gpu.amd1.mem_bus",
                "gpu.amd1.vram_used",
                "gpu.amd1.vram_total",
                "gpu.amd1.temp",
                "gpu.amd1.temp_junction",
                "gpu.amd1.temp_mem",
                "gpu.amd1.clock_graphics",
                "gpu.amd1.clock_memory",
                "gpu.amd1.power",
                "gpu.amd1.power_limit",
                "gpu.amd1.fan",
            ]
        );
        assert_eq!(provider.metrics()[13].label, "Hotspot temperature (AMD 2)");
    }

    #[test]
    fn reads_and_scales_values() {
        let mut provider = AmdGpuProvider::discover(&fixture()).unwrap().unwrap();
        let values = read_all(&mut provider);
        assert_eq!(value_of(&values, "gpu.amd1.usage"), Some(37.0));
        assert_eq!(value_of(&values, "gpu.amd1.temp"), Some(54.0));
        assert_eq!(value_of(&values, "gpu.amd1.temp_mem"), Some(58.0));
        assert_eq!(value_of(&values, "gpu.amd1.power"), Some(87.0));
        assert_eq!(value_of(&values, "gpu.amd1.clock_graphics"), Some(2254.0));
        assert_eq!(value_of(&values, "gpu.amd1.fan"), Some(1180.0));
        assert_eq!(value_of(&values, "gpu.amd0.power"), Some(12.0));
        assert_eq!(
            value_of(&values, "gpu.amd1.vram_total"),
            Some(17_163_091_968.0)
        );
    }

    #[test]
    fn suspended_gpu_is_not_woken() {
        let dir = tempfile::tempdir().unwrap();
        let device = dir.path().join("sys/class/drm/card1/device");
        std::fs::create_dir_all(device.join("power")).unwrap();
        std::fs::write(device.join("vendor"), "0x1002\n").unwrap();
        std::fs::write(device.join("gpu_busy_percent"), "40\n").unwrap();
        std::fs::write(device.join("power/runtime_status"), "suspended\n").unwrap();
        let mut provider = AmdGpuProvider::discover(&SysRoot::new(dir.path()))
            .unwrap()
            .unwrap();
        let values = read_all(&mut provider);
        assert_eq!(values.len(), 1, "only the power state: {values:?}");
        assert_eq!(values[0].1, hwpulse_core::Value::Text("suspended".into()));
    }

    /// A GPU that may suspend on its own, with `busy` % of use.
    fn hybrid(busy: u32) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let device = dir.path().join("sys/class/drm/card1/device");
        std::fs::create_dir_all(device.join("power")).unwrap();
        std::fs::write(device.join("vendor"), "0x1002\n").unwrap();
        std::fs::write(device.join("gpu_busy_percent"), format!("{busy}\n")).unwrap();
        std::fs::write(device.join("mem_info_vram_used"), "1000\n").unwrap();
        std::fs::write(device.join("power/runtime_status"), "active\n").unwrap();
        std::fs::write(device.join("power/control"), "auto\n").unwrap();
        std::fs::write(device.join("power/autosuspend_delay_ms"), "5000\n").unwrap();
        (dir, device)
    }

    #[test]
    fn idle_gpu_is_left_time_to_suspend() {
        let (dir, device) = hybrid(0);
        let mut provider = AmdGpuProvider::discover(&SysRoot::new(dir.path()))
            .unwrap()
            .unwrap();
        let first = read_all(&mut provider);
        assert_eq!(value_of(&first, "gpu.amd0.vram_used"), Some(1000.0));
        // A second read right after repeats the values without touching
        // the GPU, which would restart its autosuspend countdown.
        std::fs::write(device.join("mem_info_vram_used"), "2000\n").unwrap();
        let second = read_all(&mut provider);
        assert_eq!(value_of(&second, "gpu.amd0.vram_used"), Some(1000.0));
    }

    #[test]
    fn busy_gpu_is_read_at_full_pace() {
        let (dir, device) = hybrid(40);
        let mut provider = AmdGpuProvider::discover(&SysRoot::new(dir.path()))
            .unwrap()
            .unwrap();
        read_all(&mut provider);
        std::fs::write(device.join("mem_info_vram_used"), "2000\n").unwrap();
        let second = read_all(&mut provider);
        assert_eq!(value_of(&second, "gpu.amd0.vram_used"), Some(2000.0));
    }
}
