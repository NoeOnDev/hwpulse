// SPDX-License-Identifier: GPL-3.0-or-later

//! CPU usage (`/proc/stat`), frequency (`cpufreq`), temperature
//! (`coretemp`/`k10temp`) and load average.

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit};
use hwpulse_i18n::{tr, trf};

use crate::sysfs::{CachedFile, list_dir, parse_sensor_file, read_trimmed};
use crate::{ProviderError, Readings, SysRoot, any_wanted, descriptor, is_wanted};

/// Hwmon drivers that report CPU temperatures.
const CPU_TEMP_DRIVERS: [&str; 2] = ["coretemp", "k10temp"];

/// CPU metrics.
#[derive(Debug)]
pub struct CpuProvider {
    metrics: Vec<MetricDescriptor>,
    stat: CachedFile,
    /// Previous jiffies per `/proc/stat` cpu line (0 = aggregate).
    previous: Vec<CpuTimes>,
    current: Vec<CpuTimes>,
    /// Metric index of the aggregate usage, then one per thread, with the
    /// `/proc/stat` cpu number it is computed from (`None`: the aggregate).
    /// Matched by number, not by line: an offline CPU has no line, and the
    /// following ones would shift into its place.
    usage: Vec<(usize, Option<u32>)>,
    freq_avg: usize,
    freqs: Vec<(usize, CachedFile)>,
    temps: Vec<(usize, CachedFile)>,
    loadavg: Option<(CachedFile, [usize; 3])>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct CpuTimes {
    /// `None` for the aggregate `cpu` line.
    cpu: Option<u32>,
    total: u64,
    idle: u64,
}

impl CpuProvider {
    /// Discovers the CPU threads and sensors. Returns `None` when
    /// `/proc/stat` is missing.
    pub fn discover(root: &SysRoot) -> Result<Option<Self>, ProviderError> {
        let Ok(mut stat) = CachedFile::open(root.path("/proc/stat")) else {
            return Ok(None);
        };
        let mut initial = Vec::new();
        let mut threads = Vec::new();
        parse_stat(stat.read_str()?, &mut initial, Some(&mut threads));

        let mut metrics = Vec::new();
        let mut push = |m: Option<MetricDescriptor>| {
            m.map(|m| {
                metrics.push(m);
                metrics.len() - 1
            })
        };
        let fast = Tier::Fast;
        let cpu = Category::Cpu;

        let mut usage = Vec::new();
        if let Some(i) = push(descriptor(
            &["cpu", "usage"],
            tr("Total usage").into(),
            Unit::Percent,
            cpu,
            fast,
        )) {
            usage.push((i, None));
        }
        for thread in &threads {
            let label = trf("Thread {} usage", &[thread]);
            let segments = ["cpu", "thread", thread, "usage"];
            if let Some(i) = push(descriptor(&segments, label, Unit::Percent, cpu, fast)) {
                usage.push((i, thread.parse().ok()));
            }
        }

        let freq_avg = push(descriptor(
            &["cpu", "freq"],
            tr("Average frequency").into(),
            Unit::Megahertz,
            cpu,
            fast,
        ))
        .unwrap_or(usize::MAX);
        let mut freqs = Vec::new();
        for thread in &threads {
            let path = root.path(&format!(
                "/sys/devices/system/cpu/cpu{thread}/cpufreq/scaling_cur_freq"
            ));
            let Some(file) = CachedFile::open_optional(path) else {
                continue;
            };
            let label = trf("Thread {} frequency", &[thread]);
            let segments = ["cpu", "thread", thread, "freq"];
            if let Some(i) = push(descriptor(&segments, label, Unit::Megahertz, cpu, fast)) {
                freqs.push((i, file));
            }
        }

        let mut temps = Vec::new();
        for (descriptor, file) in discover_temperatures(root) {
            if let Some(i) = push(Some(descriptor)) {
                temps.push((i, file));
            }
        }

        let loadavg = CachedFile::open_optional(root.path("/proc/loadavg")).and_then(|file| {
            let mut indexes = [0; 3];
            for (slot, minutes) in indexes.iter_mut().zip(["1", "5", "15"]) {
                let label = trf("Load average ({} min)", &[&minutes]);
                *slot = push(descriptor(
                    &["cpu", "load", minutes],
                    label,
                    Unit::None,
                    cpu,
                    fast,
                ))?;
            }
            Some((file, indexes))
        });

        Ok(Some(Self {
            metrics,
            stat,
            current: initial.clone(),
            previous: initial,
            usage,
            freq_avg,
            freqs,
            temps,
            loadavg,
        }))
    }

    fn read_usage(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        parse_stat(self.stat.read_str()?, &mut self.current, None);
        for &(index, cpu) in &self.usage {
            if !is_wanted(wanted, Some(index)) {
                continue;
            }
            let of = |times: &[CpuTimes]| times.iter().find(|t| t.cpu == cpu).copied();
            let (Some(now), Some(before)) = (of(&self.current), of(&self.previous)) else {
                continue;
            };
            let total = now.total.saturating_sub(before.total);
            let idle = now.idle.saturating_sub(before.idle);
            if total > 0 {
                out.number(
                    index,
                    100.0 * (total.saturating_sub(idle)) as f64 / total as f64,
                );
            }
        }
        std::mem::swap(&mut self.previous, &mut self.current);
        Ok(())
    }
}

impl crate::Provider for CpuProvider {
    fn name(&self) -> &'static str {
        "cpu"
    }

    fn tier(&self) -> Tier {
        Tier::Fast
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    /// Unread for a while: the first usage after it must not be the
    /// average over the whole pause.
    fn release(&mut self) {
        self.previous.clear();
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        if any_wanted(wanted, self.usage.iter().map(|(index, _)| *index)) {
            self.read_usage(wanted, out)?;
        }

        let average = is_wanted(wanted, Some(self.freq_avg));
        let (mut sum, mut count) = (0.0, 0_u32);
        for (index, file) in &mut self.freqs {
            if !(average || is_wanted(wanted, Some(*index))) {
                continue;
            }
            if let Ok(khz) = file.read_f64() {
                let mhz = khz / 1000.0;
                sum += mhz;
                count += 1;
                if is_wanted(wanted, Some(*index)) {
                    out.number(*index, mhz);
                }
            }
        }
        if average && count > 0 {
            out.number(self.freq_avg, sum / f64::from(count));
        }

        for (index, file) in &mut self.temps {
            if is_wanted(wanted, Some(*index))
                && let Ok(millidegrees) = file.read_f64()
            {
                out.number(*index, millidegrees / 1000.0);
            }
        }

        if let Some((file, indexes)) = &mut self.loadavg
            && any_wanted(wanted, indexes.iter().copied())
        {
            let text = file.read_str()?;
            for (value, &index) in text.split_ascii_whitespace().zip(indexes.iter()) {
                if is_wanted(wanted, Some(index))
                    && let Ok(load) = value.parse::<f64>()
                {
                    out.number(index, load);
                }
            }
        }
        Ok(())
    }
}

/// Parses the `cpu` lines of `/proc/stat` into `times` (aggregate first),
/// reusing the vector. Thread numbers are collected only at discovery, so
/// the periodic read does not allocate.
fn parse_stat(text: &str, times: &mut Vec<CpuTimes>, mut threads: Option<&mut Vec<String>>) {
    times.clear();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("cpu") else {
            break; // cpu lines come first
        };
        let mut fields = rest.split_ascii_whitespace();
        let Some(first) = fields.next() else { continue };
        let (number, values) = if rest.starts_with(' ') {
            (None, std::iter::once(first).chain(fields))
        } else {
            (Some(first), std::iter::once("").chain(fields))
        };
        let mut jiffies = [0_u64; 8];
        for (slot, field) in jiffies.iter_mut().zip(values.filter(|f| !f.is_empty())) {
            *slot = field.parse().unwrap_or(0);
        }
        // user nice system idle iowait irq softirq steal
        times.push(CpuTimes {
            cpu: number.and_then(|n| n.parse().ok()),
            total: jiffies.iter().sum(),
            idle: jiffies[3] + jiffies[4],
        });
        if let (Some(number), Some(threads)) = (number, threads.as_deref_mut()) {
            threads.push(number.to_owned());
        }
    }
}

/// Finds CPU temperature sensors in hwmon (package and per-core).
fn discover_temperatures(root: &SysRoot) -> Vec<(MetricDescriptor, CachedFile)> {
    let mut found = Vec::new();
    for (_, dir) in list_dir(&root.path("/sys/class/hwmon"), |n| n.starts_with("hwmon")) {
        let Some(driver) = read_trimmed(&dir.join("name")) else {
            continue;
        };
        if !CPU_TEMP_DRIVERS.contains(&driver.as_str()) {
            continue;
        }
        let inputs = list_dir(&dir, |n| {
            matches!(parse_sensor_file(n), Some(("temp", _, "input")))
        });
        let labelled: Vec<(String, std::path::PathBuf)> = inputs
            .into_iter()
            .filter_map(|(file_name, path)| {
                let (_, number, _) = parse_sensor_file(&file_name)?;
                let label = read_trimmed(&dir.join(format!("temp{number}_label")))
                    .unwrap_or_else(|| format!("temp{number}"));
                Some((label, path))
            })
            .collect();
        // k10temp: Tdie, when present, is the real die temperature and Tctl
        // carries a fan-control offset (first Ryzen generations).
        let has_tdie = labelled.iter().any(|(label, _)| label == "Tdie");
        for (label, path) in labelled {
            let Some(file) = CachedFile::open_optional(&path) else {
                continue;
            };
            let (segments, human): (Vec<String>, String) = classify_cpu_sensor(&label, has_tdie);
            let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
            if let Some(descriptor) =
                descriptor(&segments, human, Unit::Celsius, Category::Cpu, Tier::Fast)
            {
                found.push((descriptor, file));
            }
        }
    }
    found
}

/// Maps a hwmon label to id segments and a label. The package
/// temperature is always `cpu.package.temp`, whatever the vendor, so the
/// panel, the overview and the alerts work on Intel and AMD alike.
fn classify_cpu_sensor(label: &str, has_tdie: bool) -> (Vec<String>, String) {
    if let Some(package) = label.strip_prefix("Package id ") {
        let segment = if package == "0" {
            "package".to_owned()
        } else {
            format!("package{package}")
        };
        return (
            vec!["cpu".into(), segment, "temp".into()],
            tr("Package temperature").into(),
        );
    }
    if let Some(core) = label.strip_prefix("Core ") {
        return (
            vec!["cpu".into(), "core".into(), core.into(), "temp".into()],
            trf("Core {} temperature", &[&core]),
        );
    }
    // k10temp (AMD): Tctl, Tdie, Tccd1…
    match label {
        "Tdie" => (
            vec!["cpu".into(), "package".into(), "temp".into()],
            tr("Package temperature").into(),
        ),
        "Tctl" if !has_tdie => (
            vec!["cpu".into(), "package".into(), "temp".into()],
            tr("Package temperature").into(),
        ),
        "Tctl" => (
            vec!["cpu".into(), "tctl".into(), "temp".into()],
            tr("Control temperature (Tctl)").into(),
        ),
        _ => {
            if let Some(ccd) = label.strip_prefix("Tccd") {
                return (
                    vec!["cpu".into(), "ccd".into(), ccd.into(), "temp".into()],
                    trf("CCD {} temperature", &[&ccd]),
                );
            }
            (
                vec!["cpu".into(), label.to_lowercase(), "temp".into()],
                trf("{} temperature", &[&label]),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Provider;
    use crate::test_support::{ids, read_all, value_of, victus};

    #[test]
    fn amd_sensors_use_the_common_ids() {
        let root = SysRoot::new(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../fixtures/synthetic-amd-desktop"),
        );
        let mut provider = CpuProvider::discover(&root).unwrap().unwrap();
        let values = read_all(&mut provider);
        assert_eq!(value_of(&values, "cpu.package.temp"), Some(52.25));
        assert_eq!(value_of(&values, "cpu.ccd.1.temp"), Some(48.0));
        assert_eq!(value_of(&values, "cpu.ccd.2.temp"), Some(47.25));
        assert_eq!(value_of(&values, "cpu.freq"), Some(4515.0));

        // First Ryzen generations: Tdie is the package, Tctl is kept apart.
        assert_eq!(
            classify_cpu_sensor("Tctl", true),
            (
                vec!["cpu".into(), "tctl".into(), "temp".into()],
                "Control temperature (Tctl)".into()
            )
        );
        assert_eq!(classify_cpu_sensor("Tdie", true).0[1], "package");
    }

    #[test]
    fn discovers_reference_machine() {
        let provider = CpuProvider::discover(&victus()).unwrap().unwrap();
        let ids = ids(&provider);
        assert!(ids.contains(&"cpu.usage".to_owned()));
        assert!(ids.contains(&"cpu.thread.11.usage".to_owned()));
        assert!(ids.contains(&"cpu.thread.0.freq".to_owned()));
        assert!(ids.contains(&"cpu.package.temp".to_owned()));
        assert!(ids.contains(&"cpu.core.5.temp".to_owned()));
        assert!(ids.contains(&"cpu.load.15".to_owned()));
        // 1 total + 12 threads usage, 1 avg + 12 freq, 1 package + 6 cores, 3 load.
        assert_eq!(ids.len(), 13 + 13 + 7 + 3);
    }

    #[test]
    fn reads_temperatures_and_frequency() {
        let mut provider = CpuProvider::discover(&victus()).unwrap().unwrap();
        let values = read_all(&mut provider);
        let package = value_of(&values, "cpu.package.temp").unwrap();
        assert!((20.0..110.0).contains(&package), "{package}");
        let freq = value_of(&values, "cpu.freq").unwrap();
        assert!((400.0..6000.0).contains(&freq), "{freq}");
        // Same /proc/stat twice: no time elapsed, so no usage yet.
        assert!(value_of(&values, "cpu.usage").is_none());
    }

    #[test]
    fn computes_usage_from_deltas() {
        let dir = tempfile::tempdir().unwrap();
        let stat = dir.path().join("proc/stat");
        std::fs::create_dir_all(stat.parent().unwrap()).unwrap();
        std::fs::write(
            &stat,
            "cpu  100 0 100 800 0 0 0 0 0 0\ncpu0 100 0 100 800 0 0 0 0 0 0\nintr 1\n",
        )
        .unwrap();
        let mut provider = CpuProvider::discover(&SysRoot::new(dir.path()))
            .unwrap()
            .unwrap();
        // 100 more busy jiffies and 300 more idle: 25 % busy.
        std::fs::write(
            &stat,
            "cpu  150 0 150 1100 0 0 0 0 0 0\ncpu0 150 0 150 1100 0 0 0 0 0 0\nintr 1\n",
        )
        .unwrap();
        let values = read_all(&mut provider);
        assert_eq!(value_of(&values, "cpu.usage"), Some(25.0));
        assert_eq!(value_of(&values, "cpu.thread.0.usage"), Some(25.0));
    }

    #[test]
    fn reads_only_wanted_metrics() {
        let mut provider = CpuProvider::discover(&victus()).unwrap().unwrap();
        let mut wanted = vec![false; provider.metrics().len()];
        let package = provider
            .metrics()
            .iter()
            .position(|m| m.id.as_str() == "cpu.package.temp")
            .unwrap();
        wanted[package] = true;
        let mut out = Readings::default();
        provider.read(&wanted, &mut out).unwrap();
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn thread_usage_follows_the_cpu_number_not_the_line() {
        let mut before = Vec::new();
        parse_stat(
            "cpu  10 0 10 80 0 0 0 0\ncpu0 5 0 5 40 0 0 0 0\ncpu1 5 0 5 40 0 0 0 0\n",
            &mut before,
            None,
        );
        // cpu0 went offline: its line is gone, cpu1 is now the first one.
        let mut after = Vec::new();
        parse_stat(
            "cpu  20 0 10 90 0 0 0 0\ncpu1 15 0 5 40 0 0 0 0\n",
            &mut after,
            None,
        );
        let cpu1 = |times: &[CpuTimes]| times.iter().find(|t| t.cpu == Some(1)).copied();
        let (now, then) = (cpu1(&after).unwrap(), cpu1(&before).unwrap());
        assert_eq!(now.total - then.total, 10);
        assert_eq!(now.idle - then.idle, 0, "cpu1 was busy, not cpu0's idle");
        assert!(after.iter().all(|t| t.cpu != Some(0)));
    }
}
