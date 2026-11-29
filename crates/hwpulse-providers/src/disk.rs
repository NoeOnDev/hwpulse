// SPDX-License-Identifier: GPL-3.0-or-later

//! Disk throughput and busy time from `/proc/diskstats`.
//!
//! These are kernel counters: reading them never touches the disk itself.

use std::time::Instant;

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit};
use hwpulse_i18n::{tr, trf};

use crate::sysfs::{CachedFile, read_trimmed};
use crate::{ProviderError, Readings, SysRoot, any_wanted, descriptor, is_wanted};

const SECTOR_BYTES: f64 = 512.0;

/// Per-disk read/write throughput and utilization.
#[derive(Debug)]
pub struct DiskProvider {
    metrics: Vec<MetricDescriptor>,
    diskstats: CachedFile,
    disks: Vec<Disk>,
    last_read: Instant,
}

#[derive(Debug)]
struct Disk {
    name: String,
    /// Metric indexes: read B/s, write B/s, busy %.
    indexes: [usize; 3],
    previous: Option<Counters>,
}

/// Cumulative counters of one `/proc/diskstats` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Counters {
    pub(crate) reads: u64,
    pub(crate) sectors_read: u64,
    pub(crate) writes: u64,
    pub(crate) sectors_written: u64,
    pub(crate) io_ticks_ms: u64,
}

impl DiskProvider {
    /// Returns `None` when there is no whole disk in `/proc/diskstats`.
    pub fn discover(root: &SysRoot) -> Result<Option<Self>, ProviderError> {
        let Some(mut diskstats) = CachedFile::open_optional(root.path("/proc/diskstats")) else {
            return Ok(None);
        };
        let text = diskstats.read_str()?.to_owned();
        let mut metrics = Vec::new();
        let mut disks = Vec::new();
        let nvme_drives = parse_diskstats(&text)
            .filter(|(name, _)| is_whole_disk(name) && name.starts_with("nvme"))
            .count();
        for (name, counters) in parse_diskstats(&text).filter(|(name, _)| is_whole_disk(name)) {
            let [read, write, busy] = labels(&disk_name(root, name, nvme_drives), name);
            let mut indexes = [0; 3];
            let specs = [
                ("read", read, Unit::BytesPerSecond),
                ("write", write, Unit::BytesPerSecond),
                ("busy", busy, Unit::Percent),
            ];
            let mut complete = true;
            for (slot, (field, label, unit)) in indexes.iter_mut().zip(specs) {
                match descriptor(
                    &["disk", name, field],
                    label,
                    unit,
                    Category::Storage,
                    Tier::Fast,
                ) {
                    Some(m) => {
                        metrics.push(m);
                        *slot = metrics.len() - 1;
                    }
                    None => complete = false,
                }
            }
            if complete {
                disks.push(Disk {
                    name: name.to_owned(),
                    indexes,
                    previous: Some(counters),
                });
            }
        }
        if disks.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            metrics,
            diskstats,
            disks,
            last_read: Instant::now(),
        }))
    }
}

impl crate::rediscover::Adopt for DiskProvider {
    /// The disks that stayed keep their counters and the time they were
    /// read, so their next rate covers the time since that read. A new
    /// disk has its first rate on its second read.
    fn adopt(&mut self, old: Self) {
        for disk in &mut self.disks {
            disk.previous = old
                .disks
                .iter()
                .find(|o| o.name == disk.name)
                .and_then(|o| o.previous);
        }
        self.last_read = old.last_read;
    }
}

impl crate::Provider for DiskProvider {
    fn name(&self) -> &'static str {
        "disk"
    }

    fn tier(&self) -> Tier {
        Tier::Fast
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    /// Unread for a while: the first rate after it must not be the average
    /// over the whole pause.
    fn release(&mut self) {
        for disk in &mut self.disks {
            disk.previous = None;
        }
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_read).as_secs_f64();
        self.last_read = now;
        let text = self.diskstats.read_str()?;
        for (name, counters) in parse_diskstats(text) {
            let Some(disk) = self.disks.iter_mut().find(|d| d.name == name) else {
                continue;
            };
            let previous = disk.previous.replace(counters);
            let (Some(before), true) = (previous, elapsed > 0.0) else {
                continue;
            };
            if !any_wanted(wanted, disk.indexes) {
                continue;
            }
            let [read, write, busy] = disk.indexes;
            let delta = |now: u64, then: u64| now.saturating_sub(then) as f64;
            if is_wanted(wanted, Some(read)) {
                out.number(
                    read,
                    delta(counters.sectors_read, before.sectors_read) * SECTOR_BYTES / elapsed,
                );
            }
            if is_wanted(wanted, Some(write)) {
                out.number(
                    write,
                    delta(counters.sectors_written, before.sectors_written) * SECTOR_BYTES
                        / elapsed,
                );
            }
            if is_wanted(wanted, Some(busy)) {
                let busy_ms = delta(counters.io_ticks_ms, before.io_ticks_ms);
                out.number(busy, (100.0 * busy_ms / (elapsed * 1000.0)).min(100.0));
            }
        }
        Ok(())
    }
}

/// Parses `/proc/diskstats` lines into `(device name, counters)`.
pub(crate) fn parse_diskstats(text: &str) -> impl Iterator<Item = (&str, Counters)> {
    text.lines().filter_map(|line| {
        let mut fields = line.split_ascii_whitespace();
        let name = fields.nth(2)?;
        let mut values = [0_u64; 10];
        for slot in &mut values {
            *slot = fields.next()?.parse().ok()?;
        }
        Some((
            name,
            Counters {
                reads: values[0],
                sectors_read: values[2],
                writes: values[4],
                sectors_written: values[6],
                io_ticks_ms: values[9],
            },
        ))
    })
}

/// How labels refer to a disk. Each label is a whole message per case, so
/// a translation can word and order it as its language needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DiskName {
    /// The only NVMe drive: "the SSD".
    Ssd,
    /// Its model, shown with its kernel name.
    Model(String),
    /// Its kernel name alone.
    Block,
}

/// "The SSD" when it is the only NVMe drive, otherwise its model and kernel
/// name, or just the kernel name.
pub(crate) fn disk_name(root: &SysRoot, block: &str, nvme_drives: usize) -> DiskName {
    let model = nvme_controller(block)
        .and_then(|c| read_trimmed(&root.path(&format!("/sys/class/nvme/{c}/model"))))
        .filter(|m| !m.is_empty());
    match model {
        Some(_) if nvme_drives == 1 => DiskName::Ssd,
        Some(model) => DiskName::Model(model),
        None => DiskName::Block,
    }
}

/// Labels of the read rate, the write rate and the busy time of a disk.
fn labels(disk: &DiskName, block: &str) -> [String; 3] {
    match disk {
        DiskName::Ssd => [
            tr("SSD read").to_owned(),
            tr("SSD write").to_owned(),
            tr("SSD activity").to_owned(),
        ],
        DiskName::Model(model) => [
            trf("{} ({}) read", &[model, &block]),
            trf("{} ({}) write", &[model, &block]),
            trf("{} ({}) activity", &[model, &block]),
        ],
        DiskName::Block => [
            trf("Disk {} read", &[&block]),
            trf("Disk {} write", &[&block]),
            trf("Disk {} activity", &[&block]),
        ],
    }
}

/// `nvme0n1` → `nvme0`.
fn nvme_controller(block: &str) -> Option<String> {
    let rest = block.strip_prefix("nvme")?;
    let (controller, _) = rest.split_once('n')?;
    Some(format!("nvme{controller}"))
}

/// Whole disks only (no partitions, loop devices or RAM disks).
fn is_whole_disk(name: &str) -> bool {
    let digits_then_end = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if let Some(rest) = name.strip_prefix("nvme") {
        // nvme0n1 yes, nvme0n1p2 no.
        return rest
            .split_once('n')
            .is_some_and(|(c, n)| digits_then_end(c) && digits_then_end(n));
    }
    if let Some(rest) = name.strip_prefix("mmcblk") {
        return digits_then_end(rest);
    }
    ["sd", "vd", "hd"].iter().any(|prefix| {
        name.strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_lowercase()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ids, read_all, value_of, victus};

    #[test]
    fn recognizes_whole_disks() {
        for name in ["nvme0n1", "sda", "vdb", "mmcblk0"] {
            assert!(is_whole_disk(name), "{name}");
        }
        for name in ["nvme0n1p2", "sda1", "loop7", "mmcblk0p1", "dm-0", "zram0"] {
            assert!(!is_whole_disk(name), "{name}");
        }
    }

    #[test]
    fn discovers_reference_ssd() {
        let provider = DiskProvider::discover(&victus()).unwrap().unwrap();
        assert_eq!(
            ids(&provider),
            [
                "disk.nvme0n1.read",
                "disk.nvme0n1.write",
                "disk.nvme0n1.busy"
            ]
        );
    }

    #[test]
    fn single_nvme_drive_is_called_the_ssd() {
        let provider = DiskProvider::discover(&victus()).unwrap().unwrap();
        let labels: Vec<&str> = provider.metrics.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["SSD read", "SSD write", "SSD activity"]);
    }

    #[test]
    fn computes_throughput() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proc/diskstats");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, " 259 0 nvme0n1 10 0 100 0 10 0 100 0 0 0 0\n").unwrap();
        let mut provider = DiskProvider::discover(&SysRoot::new(dir.path()))
            .unwrap()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(&path, " 259 0 nvme0n1 20 0 300 0 10 0 100 0 0 10 0\n").unwrap();
        let values = read_all(&mut provider);
        assert!(value_of(&values, "disk.nvme0n1.read").unwrap() > 0.0);
        assert_eq!(value_of(&values, "disk.nvme0n1.write"), Some(0.0));
        assert!(value_of(&values, "disk.nvme0n1.busy").unwrap() > 0.0);
    }
}
