// SPDX-License-Identifier: GPL-3.0-or-later

//! HwPulse's own CPU and memory use, so the monitor can be held to its
//! budget (< 0.5 % of one core, < 10 MB).

use std::time::{Duration, Instant};

use rustix::time::{ClockId, clock_gettime};

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit};
use hwpulse_i18n::tr;

use crate::sysfs::CachedFile;
use crate::{ProviderError, Readings, SysRoot, descriptor, is_wanted};

/// Metrics about the current process.
#[derive(Debug)]
pub struct SelfProvider {
    metrics: Vec<MetricDescriptor>,
    statm: CachedFile,
    page_size: f64,
    previous: (Duration, Instant),
}

const CPU: usize = 0;
const RSS: usize = 1;

impl SelfProvider {
    /// Returns `None` outside Linux procfs.
    pub fn discover(root: &SysRoot) -> Result<Option<Self>, ProviderError> {
        let Some(statm) = CachedFile::open_optional(root.path("/proc/self/statm")) else {
            return Ok(None);
        };
        let h = Category::HwPulse;
        let metrics: Vec<MetricDescriptor> = [
            descriptor(
                &["hwpulse", "self", "cpu"],
                tr("Daemon CPU").into(),
                Unit::Percent,
                h,
                Tier::Bar,
            ),
            descriptor(
                &["hwpulse", "self", "rss"],
                tr("Daemon memory").into(),
                Unit::Bytes,
                h,
                Tier::Bar,
            ),
        ]
        .into_iter()
        .flatten()
        .collect();
        Ok(Some(Self {
            metrics,
            statm,
            page_size: rustix::param::page_size() as f64,
            previous: (process_cpu_time(), Instant::now()),
        }))
    }
}

/// CPU time used by every thread of this process, with nanosecond
/// resolution. (`/proc/self/stat` counts in 10 ms ticks, which turns a
/// 0.08 % average into readings that jump between 0 % and 1 %.)
fn process_cpu_time() -> Duration {
    let time = clock_gettime(ClockId::ProcessCPUTime);
    let seconds = u64::try_from(time.tv_sec).unwrap_or(0);
    let nanos = u32::try_from(time.tv_nsec).unwrap_or(0);
    Duration::new(seconds, nanos)
}

impl crate::Provider for SelfProvider {
    fn name(&self) -> &'static str {
        "self"
    }

    fn tier(&self) -> Tier {
        Tier::Bar
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        if is_wanted(wanted, Some(CPU)) {
            let cpu = process_cpu_time();
            let now = Instant::now();
            let (cpu_before, before) = self.previous;
            let elapsed = now.duration_since(before).as_secs_f64();
            if elapsed > 0.0 {
                let used = cpu.saturating_sub(cpu_before).as_secs_f64();
                out.number(CPU, 100.0 * used / elapsed);
            }
            self.previous = (cpu, now);
        }
        if is_wanted(wanted, Some(RSS)) {
            let text = self.statm.read_str()?;
            if let Some(pages) = text
                .split_ascii_whitespace()
                .nth(1)
                .and_then(|v| v.parse::<f64>().ok())
            {
                out.number(RSS, pages * self.page_size);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{read_all, value_of};

    #[test]
    fn reports_own_memory() {
        let mut provider = SelfProvider::discover(&SysRoot::host()).unwrap().unwrap();
        let values = read_all(&mut provider);
        let rss = value_of(&values, "hwpulse.self.rss").unwrap();
        assert!(rss > 100_000.0, "{rss}");
        let cpu = value_of(&values, "hwpulse.self.cpu").unwrap();
        assert!(cpu >= 0.0);
    }
}
