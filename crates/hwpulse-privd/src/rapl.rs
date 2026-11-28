// SPDX-License-Identifier: GPL-3.0-or-later

//! CPU and platform power from Intel RAPL energy counters.
//!
//! `energy_uj` is readable only by root (CVE-2020-8694, PLATYPUS: fine-grained
//! energy readings leak information about what other code computes). This
//! service therefore never exposes the raw counter, only power averaged over
//! windows of at least [`MIN_WINDOW`], far too coarse for that attack.

use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Shortest window a power value is averaged over.
pub(crate) const MIN_WINDOW: Duration = Duration::from_secs(1);

#[derive(Debug)]
struct Zone {
    /// Stable name exposed on D-Bus (`package`, `cores`, `uncore`, `platform`).
    name: &'static str,
    /// `energy_uj`, opened once and re-read from offset 0.
    energy: File,
    /// Value at which the counter wraps to 0, in µJ.
    range_uj: u64,
    previous: Option<(u64, Instant)>,
    watts: Option<f64>,
}

/// All RAPL zones of the machine.
#[derive(Debug)]
pub(crate) struct Rapl {
    zones: Vec<Zone>,
}

impl Rapl {
    /// Finds the zones under `powercap` (normally `/sys/class/powercap`).
    pub(crate) fn discover(powercap: &Path) -> Self {
        let mut zones = Vec::new();
        let Ok(entries) = std::fs::read_dir(powercap) else {
            return Self { zones };
        };
        let mut dirs: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("intel-rapl:"))
            })
            .collect();
        dirs.sort();
        for dir in dirs {
            let Some(kernel_name) = read_trimmed(&dir.join("name")) else {
                continue;
            };
            let Some(name) = zone_name(&kernel_name) else {
                continue;
            };
            let range_uj = read_trimmed(&dir.join("max_energy_range_uj"))
                .and_then(|v| v.parse().ok())
                .unwrap_or(u64::MAX);
            if zones.iter().any(|z: &Zone| z.name == name) {
                continue; // a second package: report the first only
            }
            let Ok(energy) = File::open(dir.join("energy_uj")) else {
                continue;
            };
            zones.push(Zone {
                name,
                energy,
                range_uj,
                previous: None,
                watts: None,
            });
        }
        Self { zones }
    }

    /// Names of the zones that can be read.
    pub(crate) fn domains(&self) -> Vec<&'static str> {
        self.zones.iter().map(|z| z.name).collect()
    }

    /// Average power of each zone since the previous update, refreshed at
    /// most once per [`MIN_WINDOW`]. Empty until two samples exist.
    pub(crate) fn power(&mut self, now: Instant) -> BTreeMap<&'static str, f64> {
        let mut result = BTreeMap::new();
        for zone in &mut self.zones {
            let due = zone
                .previous
                .is_none_or(|(_, at)| now.duration_since(at) >= MIN_WINDOW);
            if due && let Some(energy) = read_counter(&zone.energy) {
                if let Some((before, at)) = zone.previous {
                    let elapsed = now.duration_since(at).as_secs_f64();
                    zone.watts = Some(joules(before, energy, zone.range_uj) / elapsed);
                }
                zone.previous = Some((energy, now));
            }
            if let Some(watts) = zone.watts {
                result.insert(zone.name, watts);
            }
        }
        result
    }
}

/// Energy between two counter readings, in joules, handling the wrap.
fn joules(before_uj: u64, after_uj: u64, range_uj: u64) -> f64 {
    let delta = if after_uj >= before_uj {
        after_uj - before_uj
    } else {
        range_uj.saturating_sub(before_uj) + after_uj
    };
    delta as f64 / 1e6
}

/// Maps kernel zone names to the names HwPulse exposes.
fn zone_name(kernel: &str) -> Option<&'static str> {
    match kernel {
        name if name.starts_with("package") => Some("package"),
        "core" => Some("cores"),
        "uncore" => Some("uncore"),
        "psys" => Some("platform"),
        "dram" => Some("dram"),
        _ => None,
    }
}

/// Reads a counter from a file kept open: sysfs regenerates it on every
/// read at offset 0, so one `pread` does, without `open` and `close`.
fn read_counter(file: &File) -> Option<u64> {
    let mut buffer = [0_u8; 32];
    let n = file.read_at(&mut buffer, 0).ok()?;
    std::str::from_utf8(buffer.get(..n)?)
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn energy_wraps_around() {
        assert!((joules(1_000_000, 3_000_000, 10_000_000) - 2.0).abs() < 1e-9);
        // Counter wrapped: 9 → 10 (range) → 1.
        assert!((joules(9_000_000, 1_000_000, 10_000_000) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn averages_over_at_least_one_second() {
        let dir = tempfile::tempdir().unwrap();
        let zone = dir.path().join("intel-rapl:0");
        std::fs::create_dir_all(&zone).unwrap();
        std::fs::write(zone.join("name"), "package-0\n").unwrap();
        std::fs::write(zone.join("max_energy_range_uj"), "262143328850\n").unwrap();
        std::fs::write(zone.join("energy_uj"), "1000000\n").unwrap();
        let mut rapl = Rapl::discover(dir.path());
        assert_eq!(rapl.domains(), ["package"]);

        let start = Instant::now();
        assert!(
            rapl.power(start).is_empty(),
            "one sample gives no power yet"
        );
        std::fs::write(zone.join("energy_uj"), "21000000\n").unwrap();
        // Too soon: the counter is not even read (no fine-grained values).
        assert!(rapl.power(start + Duration::from_millis(200)).is_empty());
        // 20 J over 2 s = 10 W.
        let power = rapl.power(start + Duration::from_secs(2));
        assert!((power["package"] - 10.0).abs() < 1e-9, "{power:?}");
    }
}
