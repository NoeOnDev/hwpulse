// SPDX-License-Identifier: GPL-3.0-or-later

//! NVMe temperatures from hwmon, read without keeping the SSD awake.
//!
//! Reading an NVMe hwmon temperature sends a command to the drive (one per
//! sensor), which pulls it out of its APST low-power state (measured:
//! ~790 µs per read on the reference machine). So a temperature is only
//! re-read when `/proc/diskstats` shows the drive did I/O since the last
//! read (it is awake anyway), at most once every [`MIN_GAP`], and only the
//! sensors someone wants. Otherwise the cached value is reported, however
//! old: an idle drive is never asked (ADR 0019).

use std::time::{Duration, Instant};

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit, sanitize_segment};
use hwpulse_i18n::{tr, trf};

use crate::disk::{DiskName, disk_name, parse_diskstats};
use crate::sysfs::{CachedFile, list_dir, parse_sensor_file, read_trimmed};
use crate::{ProviderError, Readings, SysRoot, any_wanted, descriptor, is_wanted};

/// Shortest time between two reads of a drive, whoever asks and however
/// often (the scheduler reads at once after a new subscription).
const MIN_GAP: Duration = Duration::from_secs(10);

/// NVMe drive temperatures.
#[derive(Debug)]
pub struct NvmeTempProvider {
    metrics: Vec<MetricDescriptor>,
    diskstats: CachedFile,
    drives: Vec<Drive>,
}

#[derive(Debug)]
struct Drive {
    block: String,
    sensors: Vec<Sensor>,
    last_io: Option<u64>,
    last_read: Option<Instant>,
    /// The drive is missing from `/proc/diskstats` and that was logged.
    untracked: bool,
}

#[derive(Debug)]
struct Sensor {
    index: usize,
    file: CachedFile,
    cached: Option<f64>,
}

impl NvmeTempProvider {
    /// Returns `None` when no NVMe drive exposes hwmon temperatures.
    pub fn discover(root: &SysRoot) -> Result<Option<Self>, ProviderError> {
        let Some(diskstats) = CachedFile::open_optional(root.path("/proc/diskstats")) else {
            return Ok(None);
        };
        let mut metrics = Vec::new();
        let mut drives = Vec::new();
        let chips: Vec<_> = list_dir(&root.path("/sys/class/hwmon"), |n| n.starts_with("hwmon"))
            .into_iter()
            .filter(|(_, dir)| read_trimmed(&dir.join("name")).as_deref() == Some("nvme"))
            .collect();
        let drive_count = chips.len();
        for (position, (_, dir)) in chips.into_iter().enumerate() {
            let controller = controller_name(&dir).unwrap_or_else(|| format!("nvme{position}"));
            let block = namespace_name(root, &controller);
            let temperature = match disk_name(root, &block, drive_count) {
                DiskName::Ssd => tr("SSD temperature").to_owned(),
                DiskName::Model(model) => trf("{} ({}) temperature", &[&model, &block]),
                DiskName::Block => trf("Disk {} temperature", &[&block]),
            };
            let mut sensors = Vec::new();
            let inputs = list_dir(&dir, |n| {
                matches!(parse_sensor_file(n), Some(("temp", _, "input")))
            });
            for (file_name, path) in inputs {
                let Some((_, number, _)) = parse_sensor_file(&file_name) else {
                    continue;
                };
                let label = read_trimmed(&dir.join(format!("temp{number}_label")))
                    .unwrap_or_else(|| format!("Sensor {number}"));
                let field = if label == "Composite" {
                    "temp".to_owned()
                } else {
                    format!("temp_{}", sanitize_segment(&label))
                };
                let human = if label == "Composite" {
                    temperature.clone()
                } else {
                    format!("{temperature} ({label})")
                };
                let Some(file) = CachedFile::open_optional(&path) else {
                    continue;
                };
                if let Some(m) = descriptor(
                    &["disk", &block, &field],
                    human,
                    Unit::Celsius,
                    Category::Storage,
                    Tier::Slow,
                ) {
                    metrics.push(m);
                    sensors.push(Sensor {
                        index: metrics.len() - 1,
                        file,
                        cached: None,
                    });
                }
            }
            if !sensors.is_empty() {
                drives.push(Drive {
                    block,
                    sensors,
                    last_io: None,
                    last_read: None,
                    untracked: false,
                });
            }
        }
        if drives.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            metrics,
            diskstats,
            drives,
        }))
    }
}

impl crate::rediscover::Adopt for NvmeTempProvider {
    /// A drive that stayed keeps its last read, its activity and its
    /// temperatures: discovering again must not send it a command (ADR
    /// 0019), as a new provider's first read would.
    fn adopt(&mut self, mut old: Self) {
        for drive in &mut self.drives {
            let Some(before) = old.drives.iter_mut().find(|o| o.block == drive.block) else {
                continue;
            };
            drive.last_io = before.last_io;
            drive.last_read = before.last_read;
            drive.untracked = before.untracked;
            for sensor in &mut drive.sensors {
                let id = &self.metrics[sensor.index].id;
                if let Some(same) = before
                    .sensors
                    .iter()
                    .find(|o| old.metrics[o.index].id == *id)
                {
                    sensor.cached = same.cached;
                }
            }
        }
    }
}

impl crate::Provider for NvmeTempProvider {
    fn name(&self) -> &'static str {
        "nvme"
    }

    fn tier(&self) -> Tier {
        Tier::Slow
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        self.read_at(Instant::now(), wanted, out)
    }
}

impl NvmeTempProvider {
    fn read_at(
        &mut self,
        now: Instant,
        wanted: &[bool],
        out: &mut Readings,
    ) -> Result<(), ProviderError> {
        let text = self.diskstats.read_str()?;
        for drive in &mut self.drives {
            if !any_wanted(wanted, drive.sensors.iter().map(|s| s.index)) {
                continue;
            }
            let io = parse_diskstats(text)
                .find(|(name, _)| *name == drive.block)
                .map(|(_, c)| c.reads + c.writes);
            if io.is_none() && !drive.untracked {
                drive.untracked = true;
                tracing::info!(
                    block = drive.block,
                    "drive not in /proc/diskstats; its temperature is read only once"
                );
            }
            let first = drive.last_read.is_none();
            let due = drive
                .last_read
                .is_none_or(|t| now.duration_since(t) >= MIN_GAP);
            let active = io.is_some() && io != drive.last_io;
            if due && (first || active) {
                // One command per sensor: only the wanted ones.
                for sensor in &mut drive.sensors {
                    if is_wanted(wanted, Some(sensor.index)) {
                        sensor.cached = sensor.file.read_f64().ok().map(|m| m / 1000.0);
                    }
                }
                drive.last_io = io;
                drive.last_read = Some(now);
            }
            for sensor in &drive.sensors {
                if is_wanted(wanted, Some(sensor.index))
                    && let Some(celsius) = sensor.cached
                {
                    out.number(sensor.index, celsius);
                }
            }
        }
        Ok(())
    }
}

/// `nvme0` from the hwmon `device` link (`.../nvme/nvme0`).
fn controller_name(hwmon_dir: &std::path::Path) -> Option<String> {
    let target = std::fs::canonicalize(hwmon_dir.join("device")).ok()?;
    let name = target.file_name()?.to_str()?;
    name.starts_with("nvme").then(|| name.to_owned())
}

/// First namespace block device of a controller (`nvme0` → `nvme0n1`).
fn namespace_name(root: &SysRoot, controller: &str) -> String {
    let prefix = format!("{controller}n");
    list_dir(&root.path(&format!("/sys/class/nvme/{controller}")), |n| {
        n.starts_with(&prefix)
    })
    .into_iter()
    .next()
    .map_or_else(|| format!("{controller}n1"), |(name, _)| name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ids, victus};

    #[test]
    fn discovers_reference_ssd() {
        let provider = NvmeTempProvider::discover(&victus()).unwrap().unwrap();
        assert_eq!(
            ids(&provider),
            ["disk.nvme0n1.temp", "disk.nvme0n1.temp_sensor_2"]
        );
        let labels: Vec<&str> = provider.metrics.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["SSD temperature", "SSD temperature (Sensor 2)"]);
    }

    /// One drive with two sensors; returns the temp dir, the hwmon and
    /// the diskstats paths.
    fn drive() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = SysRoot::new(dir.path());
        let hwmon = root.path("/sys/class/hwmon/hwmon3");
        std::fs::create_dir_all(&hwmon).unwrap();
        std::fs::create_dir_all(root.path("/proc")).unwrap();
        std::fs::write(hwmon.join("name"), "nvme\n").unwrap();
        std::fs::write(hwmon.join("temp1_label"), "Composite\n").unwrap();
        std::fs::write(hwmon.join("temp1_input"), "40000\n").unwrap();
        std::fs::write(hwmon.join("temp2_label"), "Sensor 2\n").unwrap();
        std::fs::write(hwmon.join("temp2_input"), "50000\n").unwrap();
        let stats = root.path("/proc/diskstats");
        std::fs::write(&stats, " 259 0 nvme0n1 10 0 100 0 10 0 100 0 0 0 0\n").unwrap();
        (dir, hwmon, stats)
    }

    fn temperature(provider: &mut NvmeTempProvider, at: Instant, wanted: &[bool]) -> Vec<f64> {
        let mut out = Readings::default();
        provider.read_at(at, wanted, &mut out).unwrap();
        out.iter().filter_map(|(_, v)| v.as_number()).collect()
    }

    #[test]
    fn reads_temperature_once_then_uses_cache_while_idle() {
        let (dir, hwmon, stats) = drive();
        let mut provider = NvmeTempProvider::discover(&SysRoot::new(dir.path()))
            .unwrap()
            .unwrap();
        let composite = [true, false];
        let start = Instant::now();
        assert_eq!(temperature(&mut provider, start, &composite), [40.0]);

        // No I/O since, however long: the drive is never asked again.
        std::fs::write(hwmon.join("temp1_input"), "45000\n").unwrap();
        let hour = start + Duration::from_secs(3600);
        assert_eq!(temperature(&mut provider, hour, &composite), [40.0]);

        // I/O happened: the drive is awake, so the temperature is refreshed.
        std::fs::write(&stats, " 259 0 nvme0n1 11 0 108 0 10 0 100 0 0 1 0\n").unwrap();
        let later = hour + Duration::from_secs(10);
        assert_eq!(temperature(&mut provider, later, &composite), [45.0]);
    }

    #[test]
    fn discovering_again_does_not_ask_a_drive_that_stayed() {
        use crate::rediscover::Adopt;
        let (dir, hwmon, _) = drive();
        let root = SysRoot::new(dir.path());
        let mut old = NvmeTempProvider::discover(&root).unwrap().unwrap();
        let start = Instant::now();
        assert_eq!(temperature(&mut old, start, &[true, false]), [40.0]);
        // Another drive's event: discovered again, this one stayed idle.
        std::fs::write(hwmon.join("temp1_input"), "45000\n").unwrap();
        let mut fresh = NvmeTempProvider::discover(&root).unwrap().unwrap();
        fresh.adopt(old);
        let later = start + Duration::from_secs(60);
        assert_eq!(temperature(&mut fresh, later, &[true, false]), [40.0]);
    }

    #[test]
    fn asks_only_for_the_wanted_sensors_and_not_too_often() {
        let (dir, hwmon, stats) = drive();
        let mut provider = NvmeTempProvider::discover(&SysRoot::new(dir.path()))
            .unwrap()
            .unwrap();
        let start = Instant::now();
        assert_eq!(temperature(&mut provider, start, &[true, false]), [40.0]);
        // Sensor 2 was not asked: it has no value of its own yet.
        assert_eq!(
            temperature(&mut provider, start, &[false, true]),
            Vec::<f64>::new()
        );

        // Busy drive, but read again only after the minimum gap.
        std::fs::write(hwmon.join("temp1_input"), "45000\n").unwrap();
        std::fs::write(&stats, " 259 0 nvme0n1 11 0 108 0 10 0 100 0 0 1 0\n").unwrap();
        let soon = start + Duration::from_secs(2);
        assert_eq!(temperature(&mut provider, soon, &[true, false]), [40.0]);
        let later = start + Duration::from_secs(10);
        assert_eq!(temperature(&mut provider, later, &[true, false]), [45.0]);
    }
}
