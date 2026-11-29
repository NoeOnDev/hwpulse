// SPDX-License-Identifier: GPL-3.0-or-later

//! Generic hwmon sensors: fans, board temperatures, voltages, currents.
//!
//! Chips with a dedicated provider (CPU, NVMe) and power-supply chips
//! (covered by UPower) are skipped, and so are chips whose reads disturb
//! the hardware. Many of these sensors go through ACPI or WMI and cost
//! hundreds of microseconds per read, hence the medium tier. A chip of a
//! device that suspends on its own (a PCI card, a USB device) is never read
//! while it sleeps, and at most once per idle period while it is awake
//! ([`crate::runtime_pm`]).

use std::time::Instant;

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit, sanitize_segment};
use hwpulse_i18n::{tr, trc, trf};

use crate::runtime_pm::{Access, RuntimePm};
use crate::sysfs::{CachedFile, list_dir, parse_sensor_file, read_trimmed};
use crate::{ProviderError, Readings, SysRoot, descriptor, is_wanted};

/// Chips handled by another provider. `amdgpu` must stay out: reading its
/// sensors would wake a runtime-suspended GPU.
const DEDICATED: [&str; 4] = ["coretemp", "k10temp", "nvme", "amdgpu"];

/// Chips whose reads disturb the hardware (ADR 0019), never offered:
/// `drivetemp` asks the SATA drive, which on some drives restarts the
/// spin-down timer, so the disk never stops; Wi-Fi chips send a command to
/// their firmware, which wakes a radio in power saving; the hwmon of
/// Intel's discrete GPUs takes a reference that resumes the card. Matched
/// by prefix (`iwlwifi_1`, `mt7921_phy0`).
const DISTURBING: [&str; 8] = [
    "drivetemp",
    "iwlwifi",
    "mt76",
    "mt79",
    "ath10k",
    "ath11k",
    "ath12k",
    "i915",
];
/// Matched exactly: `xe` as a prefix would catch other chips.
const DISTURBING_EXACT: [&str; 1] = ["xe"];

/// One chip: its sensors, and the device whose sleep they must respect.
#[derive(Debug)]
struct Chip {
    /// The runtime PM of the chip's device (a PCI card, a USB device), if
    /// it suspends on its own.
    pm: Option<RuntimePm>,
    /// `(metric index, file, scale, last value)`.
    sensors: Vec<(usize, CachedFile, f64, Option<f64>)>,
}

/// Generic hwmon sensors.
#[derive(Debug)]
pub struct HwmonProvider {
    metrics: Vec<MetricDescriptor>,
    chips: Vec<Chip>,
}

fn disturbs(chip: &str) -> bool {
    DISTURBING.iter().any(|prefix| chip.starts_with(prefix)) || DISTURBING_EXACT.contains(&chip)
}

impl HwmonProvider {
    /// Returns `None` when no generic sensor exists.
    pub fn discover(root: &SysRoot) -> Result<Option<Self>, ProviderError> {
        let mut metrics = Vec::new();
        let mut chips = Vec::new();
        let mut seen_chips: Vec<String> = Vec::new();
        for (_, dir) in list_dir(&root.path("/sys/class/hwmon"), |n| n.starts_with("hwmon")) {
            let Some(chip) = read_trimmed(&dir.join("name")) else {
                continue;
            };
            if DEDICATED.contains(&chip.as_str()) || is_power_supply(&chip) || disturbs(&chip) {
                continue;
            }
            let mut sensors = Vec::new();
            let mut chip_id = sanitize_segment(&chip);
            let duplicates = seen_chips.iter().filter(|c| **c == chip_id).count();
            seen_chips.push(chip_id.clone());
            if duplicates > 0 {
                chip_id = format!("{chip_id}{duplicates}");
            }

            let inputs = list_dir(
                &dir,
                |n| matches!(parse_sensor_file(n), Some((kind, _, "input")) if kind_info(kind).is_some()),
            );
            for (file_name, path) in inputs {
                let Some((kind, number, _)) = parse_sensor_file(&file_name) else {
                    continue;
                };
                let Some((word, unit, scale, category)) = kind_info(kind) else {
                    continue;
                };
                let name = read_trimmed(&dir.join(format!("{kind}{number}_label")))
                    .unwrap_or_else(|| number.to_string());
                let label = friendly_label(&chip, kind, word, &name, number);
                let sensor = format!("{kind}{number}");
                let Some(file) = CachedFile::open_optional(&path) else {
                    continue;
                };
                if let Some(m) = descriptor(
                    &["hwmon", &chip_id, &sensor],
                    label,
                    unit,
                    category,
                    Tier::Medium,
                ) {
                    metrics.push(m);
                    sensors.push((metrics.len() - 1, file, scale, None));
                }
            }
            if !sensors.is_empty() {
                chips.push(Chip {
                    pm: RuntimePm::governing(&dir),
                    sensors,
                });
            }
        }
        if chips.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self { metrics, chips }))
    }
}

impl crate::Provider for HwmonProvider {
    fn name(&self) -> &'static str {
        "hwmon"
    }

    fn tier(&self) -> Tier {
        Tier::Medium
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        let now = Instant::now();
        for chip in &mut self.chips {
            if !chip.sensors.iter().any(|s| is_wanted(wanted, Some(s.0))) {
                continue;
            }
            // Nothing says whether the device is in use: an idle-capable
            // one is read once per idle period at most.
            let access = match &mut chip.pm {
                Some(pm) => pm.access(now, false).unwrap_or(Access::Asleep),
                None => Access::Read,
            };
            for (index, file, scale, last) in &mut chip.sensors {
                if !is_wanted(wanted, Some(*index)) {
                    continue;
                }
                if access == Access::Read {
                    *last = file.read_f64().ok().map(|raw| raw * *scale);
                }
                if access != Access::Asleep
                    && let Some(value) = *last
                {
                    out.number(*index, value);
                }
            }
        }
        Ok(())
    }
}

/// Human label for a sensor. Fans need no chip name (laptops have one fan
/// controller) and the ACPI thermal zone is the board temperature.
fn friendly_label(chip: &str, kind: &str, word: &str, name: &str, number: u32) -> String {
    match (chip, kind) {
        ("acpitz", "temp") if number == 1 => tr("Board temperature (ACPI)").to_owned(),
        ("acpitz", "temp") => trf("Board temperature {} (ACPI)", &[&number]),
        (_, "fan") => format!("{word} {name}"),
        _ => format!("{word} {name} ({chip})"),
    }
}

/// Word for labels, unit, scale to the unit, and category of a sensor kind.
fn kind_info(kind: &str) -> Option<(&'static str, Unit, f64, Category)> {
    Some(match kind {
        "temp" => (tr("Temperature"), Unit::Celsius, 1e-3, Category::Sensors),
        "fan" => (tr("Fan"), Unit::Rpm, 1.0, Category::Sensors),
        "in" => (tr("Voltage"), Unit::Volts, 1e-3, Category::Sensors),
        "curr" => (
            trc("sensor", "Current"),
            Unit::Amperes,
            1e-3,
            Category::Sensors,
        ),
        "power" => (trc("sensor", "Power"), Unit::Watts, 1e-6, Category::Sensors),
        _ => return None,
    })
}

/// Power-supply chips (batteries, adapters, USB-C, peripherals) are
/// reported by UPower, which reads them without extra ACPI calls.
fn is_power_supply(chip: &str) -> bool {
    let lower = chip.to_ascii_lowercase();
    lower.starts_with("bat")
        || lower.starts_with("adp")
        || lower == "ac"
        || lower.starts_with("ucsi")
        || lower.starts_with("hidpp")
        || lower.contains("battery")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ids, read_all, value_of, victus};

    #[test]
    fn discovers_fans_and_board_temperature() {
        let provider = HwmonProvider::discover(&victus()).unwrap().unwrap();
        let ids = ids(&provider);
        assert!(ids.contains(&"hwmon.hp.fan1".to_owned()), "{ids:?}");
        assert!(ids.contains(&"hwmon.hp.fan2".to_owned()), "{ids:?}");
        assert!(ids.contains(&"hwmon.acpitz.temp1".to_owned()), "{ids:?}");
        // CPU, NVMe and power-supply chips belong to other providers.
        assert!(
            !ids.iter()
                .any(|i| i.contains("coretemp") || i.contains("nvme") || i.contains("bat0"))
        );
    }

    #[test]
    fn friendly_labels() {
        let provider = HwmonProvider::discover(&victus()).unwrap().unwrap();
        let labels: Vec<&str> = provider.metrics.iter().map(|m| m.label.as_str()).collect();
        assert!(labels.contains(&"Board temperature (ACPI)"), "{labels:?}");
        assert!(labels.contains(&"Fan 1"), "{labels:?}");
    }

    /// A hwmon chip named `chip` with one temperature, on a PCI card whose
    /// runtime status is `status`.
    fn card_with_chip(chip: &str, status: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let card = dir.path().join("sys/devices/pci0000:00/0000:00:01.0");
        let hwmon = card.join("hwmon/hwmon5");
        std::fs::create_dir_all(card.join("power")).unwrap();
        std::fs::create_dir_all(&hwmon).unwrap();
        std::fs::write(card.join("power/runtime_status"), status).unwrap();
        std::fs::write(card.join("power/control"), "auto\n").unwrap();
        std::fs::write(hwmon.join("name"), format!("{chip}\n")).unwrap();
        std::fs::write(hwmon.join("temp1_input"), "45000\n").unwrap();
        let class = dir.path().join("sys/class/hwmon");
        std::fs::create_dir_all(&class).unwrap();
        std::os::unix::fs::symlink(&hwmon, class.join("hwmon5")).unwrap();
        dir
    }

    #[test]
    fn chips_that_disturb_the_hardware_are_left_out() {
        for chip in [
            "drivetemp",
            "iwlwifi_1",
            "mt7921_phy0",
            "ath11k_hwmon",
            "xe",
        ] {
            let dir = card_with_chip(chip, "active\n");
            assert!(
                HwmonProvider::discover(&SysRoot::new(dir.path()))
                    .unwrap()
                    .is_none(),
                "{chip}"
            );
        }
        // Not a prefix match for `xe`.
        let dir = card_with_chip("xen_sensor", "active\n");
        assert!(
            HwmonProvider::discover(&SysRoot::new(dir.path()))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn chip_of_a_sleeping_card_is_not_read() {
        let dir = card_with_chip("nouveau", "suspended\n");
        let mut provider = HwmonProvider::discover(&SysRoot::new(dir.path()))
            .unwrap()
            .unwrap();
        assert_eq!(read_all(&mut provider).len(), 0, "nothing read");
        let awake = card_with_chip("nouveau", "active\n");
        let mut provider = HwmonProvider::discover(&SysRoot::new(awake.path()))
            .unwrap()
            .unwrap();
        let values = read_all(&mut provider);
        assert_eq!(value_of(&values, "hwmon.nouveau.temp1"), Some(45.0));
    }

    #[test]
    fn scales_values() {
        let mut provider = HwmonProvider::discover(&victus()).unwrap().unwrap();
        let values = read_all(&mut provider);
        let board = value_of(&values, "hwmon.acpitz.temp1").unwrap();
        assert!((10.0..110.0).contains(&board), "{board}");
        let fan = value_of(&values, "hwmon.hp.fan1").unwrap();
        assert!((0.0..10_000.0).contains(&fan), "{fan}");
    }
}
