// SPDX-License-Identifier: GPL-3.0-or-later

//! RAM and swap usage from `/proc/meminfo`.

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit};
use hwpulse_i18n::tr;

use crate::sysfs::CachedFile;
use crate::{ProviderError, Readings, SysRoot, descriptor, is_wanted};

/// Memory metrics.
#[derive(Debug)]
pub struct MemoryProvider {
    metrics: Vec<MetricDescriptor>,
    meminfo: CachedFile,
}

// Metric order, fixed at discovery.
const TOTAL: usize = 0;
const USED: usize = 1;
const AVAILABLE: usize = 2;
const CACHED: usize = 3;
const USAGE: usize = 4;
const SWAP_TOTAL: usize = 5;
const SWAP_USED: usize = 6;
const SWAP_USAGE: usize = 7;

impl MemoryProvider {
    /// Returns `None` when `/proc/meminfo` is missing.
    pub fn discover(root: &SysRoot) -> Result<Option<Self>, ProviderError> {
        let Some(meminfo) = CachedFile::open_optional(root.path("/proc/meminfo")) else {
            return Ok(None);
        };
        let m = |segments: &[&str], label: &str, unit| {
            descriptor(
                segments,
                label.to_owned(),
                unit,
                Category::Memory,
                Tier::Fast,
            )
        };
        let metrics: Vec<MetricDescriptor> = [
            m(&["memory", "total"], tr("Total RAM"), Unit::Bytes),
            m(&["memory", "used"], tr("Used RAM"), Unit::Bytes),
            m(&["memory", "available"], tr("Available RAM"), Unit::Bytes),
            m(&["memory", "cached"], tr("Cached RAM"), Unit::Bytes),
            m(&["memory", "usage"], tr("RAM usage"), Unit::Percent),
            m(&["memory", "swap", "total"], tr("Total swap"), Unit::Bytes),
            m(&["memory", "swap", "used"], tr("Used swap"), Unit::Bytes),
            m(
                &["memory", "swap", "usage"],
                tr("Swap usage"),
                Unit::Percent,
            ),
        ]
        .into_iter()
        .flatten()
        .collect();
        if metrics.len() != 8 {
            return Err(ProviderError::Unavailable(
                "invalid memory metric ids".into(),
            ));
        }
        Ok(Some(Self { metrics, meminfo }))
    }
}

impl crate::Provider for MemoryProvider {
    fn name(&self) -> &'static str {
        "memory"
    }

    fn tier(&self) -> Tier {
        Tier::Fast
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        let info = MemInfo::parse(self.meminfo.read_str()?);
        let used = info.total.saturating_sub(info.available);
        let swap_used = info.swap_total.saturating_sub(info.swap_free);
        let percent =
            |part: u64, whole: u64| (whole > 0).then(|| 100.0 * part as f64 / whole as f64);
        let values = [
            (TOTAL, Some(info.total as f64)),
            (USED, Some(used as f64)),
            (AVAILABLE, Some(info.available as f64)),
            (CACHED, Some(info.cached as f64)),
            (USAGE, percent(used, info.total)),
            (SWAP_TOTAL, Some(info.swap_total as f64)),
            (SWAP_USED, Some(swap_used as f64)),
            (SWAP_USAGE, percent(swap_used, info.swap_total)),
        ];
        for (index, value) in values {
            if is_wanted(wanted, Some(index))
                && let Some(value) = value
            {
                out.number(index, value);
            }
        }
        Ok(())
    }
}

/// The `/proc/meminfo` fields HwPulse uses, in bytes.
#[derive(Debug, Default, PartialEq, Eq)]
struct MemInfo {
    total: u64,
    available: u64,
    cached: u64,
    swap_total: u64,
    swap_free: u64,
}

impl MemInfo {
    fn parse(text: &str) -> Self {
        let mut info = Self::default();
        for line in text.lines() {
            let Some((key, rest)) = line.split_once(':') else {
                continue;
            };
            let kib: u64 = rest
                .split_ascii_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let bytes = kib * 1024;
            match key {
                "MemTotal" => info.total = bytes,
                "MemAvailable" => info.available = bytes,
                "Buffers" | "Cached" => info.cached += bytes,
                "SwapTotal" => info.swap_total = bytes,
                "SwapFree" => info.swap_free = bytes,
                _ => {}
            }
        }
        info
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{read_all, value_of, victus};

    #[test]
    fn parses_meminfo() {
        let info = MemInfo::parse(
            "MemTotal: 1000 kB\nMemFree: 100 kB\nMemAvailable: 400 kB\nBuffers: 10 kB\nCached: 90 kB\nSwapTotal: 200 kB\nSwapFree: 50 kB\n",
        );
        assert_eq!(info.total, 1_024_000);
        assert_eq!(info.available, 409_600);
        assert_eq!(info.cached, 102_400);
        assert_eq!(info.swap_free, 51_200);
    }

    #[test]
    fn reads_reference_machine() {
        let mut provider = MemoryProvider::discover(&victus()).unwrap().unwrap();
        let values = read_all(&mut provider);
        let total = value_of(&values, "memory.total").unwrap();
        // 2 × 16 GB modules: about 30 GiB visible to the kernel.
        assert!(total > 28.0 * 1024.0 * 1024.0 * 1024.0, "{total}");
        let usage = value_of(&values, "memory.usage").unwrap();
        assert!((0.0..=100.0).contains(&usage));
    }
}
