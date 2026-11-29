// SPDX-License-Identifier: GPL-3.0-or-later

//! Providers whose devices come and go (ADR 0026): disks, sensor chips and
//! GPUs. Such a provider exists even when it found nothing at start-up (no
//! USB drive yet), and it is discovered again when udev reports a change in
//! one of the subsystems it watches. The new discovery replaces the old one
//! only when the set of metrics changed; then the devices that stayed keep
//! what the provider knew of them ([`Adopt`]).
//!
//! Discovering again reads the same as discovering at start-up: names,
//! labels and file lists, never a value, so it does not wake a device
//! (ADR 0019).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hwpulse_core::{MetricDescriptor, Tier};

use crate::{Provider, ProviderError, Readings, SysRoot, same_ids};

/// What a provider passes from its old discovery to the new one.
pub(crate) trait Adopt: Sized {
    /// Takes over what `old` knew of the devices that are still here:
    /// counters for rates, the last read of a drive that must not be woken.
    fn adopt(&mut self, _old: Self) {}
}

// Their state is cheap to rebuild: at most one extra read of a device
// that is awake anyway (a sleeping one is never read, ADR 0019).
impl Adopt for crate::HwmonProvider {}
impl Adopt for crate::IntelGpuProvider {}
impl Adopt for crate::AmdGpuProvider {}
impl Adopt for crate::NvidiaProvider {}

/// Discovers the provider `P`.
pub(crate) type Discover<P> = fn(&SysRoot) -> Result<Option<P>, ProviderError>;

/// A provider discovered again on hot-plug; see the module documentation.
pub(crate) struct Rediscovered<P> {
    name: &'static str,
    tier: Tier,
    root: SysRoot,
    discover: Discover<P>,
    /// udev counters of the watched subsystems, and their value last seen.
    watched: Vec<(Arc<AtomicU64>, u64)>,
    inner: Option<P>,
}

impl<P> std::fmt::Debug for Rediscovered<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rediscovered")
            .field("name", &self.name)
            .field("found", &self.inner.is_some())
            .finish_non_exhaustive()
    }
}

impl<P: Provider + Adopt> Rediscovered<P> {
    /// `name` and `tier` stand for the provider while it has found nothing.
    pub(crate) fn new(
        name: &'static str,
        tier: Tier,
        root: &SysRoot,
        discover: Discover<P>,
        watched: Vec<Arc<AtomicU64>>,
        inner: Option<P>,
    ) -> Self {
        let watched = watched
            .into_iter()
            .map(|counter| {
                let seen = counter.load(Ordering::Relaxed);
                (counter, seen)
            })
            .collect();
        Self {
            name,
            tier,
            root: root.clone(),
            discover,
            watched,
            inner,
        }
    }

    /// Whether udev reported a change since the last call.
    fn due(&mut self) -> bool {
        let mut due = false;
        for (counter, seen) in &mut self.watched {
            let current = counter.load(Ordering::Relaxed);
            due |= std::mem::replace(seen, current) != current;
        }
        due
    }

    /// Discovers again; `true` when the metrics changed.
    fn rediscover(&mut self) -> bool {
        let fresh = match (self.discover)(&self.root) {
            Ok(fresh) => fresh,
            Err(error) => {
                tracing::debug!(provider = self.name, %error, "cannot look for devices again");
                return false;
            }
        };
        let same = match (&self.inner, &fresh) {
            (Some(old), Some(new)) => same_ids(old.metrics(), new.metrics()),
            (None, None) => true,
            _ => false,
        };
        // An event that changed nothing here (a partition, a loop device,
        // a monitor on the GPU) is not news: clients would rebuild for it.
        if same {
            return false;
        }
        let mut fresh = fresh;
        if let (Some(new), Some(old)) = (fresh.as_mut(), self.inner.take()) {
            new.adopt(old);
        }
        let metrics = fresh.as_ref().map_or(0, |p| p.metrics().len());
        tracing::info!(provider = self.name, metrics, "devices changed");
        self.inner = fresh;
        true
    }
}

impl<P: Provider + Adopt> Provider for Rediscovered<P> {
    fn name(&self) -> &'static str {
        self.name
    }

    fn tier(&self) -> Tier {
        self.inner.as_ref().map_or(self.tier, Provider::tier)
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        self.inner.as_ref().map_or(&[], Provider::metrics)
    }

    fn refresh(&mut self) -> bool {
        let own = self.inner.as_mut().is_some_and(Provider::refresh);
        let found = self.due() && self.rediscover();
        own || found
    }

    fn release(&mut self) {
        if let Some(inner) = &mut self.inner {
            inner.release();
        }
    }

    fn is_ready(&self) -> bool {
        self.inner.as_ref().is_none_or(Provider::is_ready)
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        match &mut self.inner {
            Some(inner) => inner.read(wanted, out),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DiskProvider;
    use crate::test_support::{ids, read_all, value_of};

    const NVME: &str = " 259 0 nvme0n1 10 0 100 0 10 0 100 0 0 0 0\n";

    #[test]
    fn a_disk_plugged_in_later_appears_and_leaves() {
        let dir = tempfile::tempdir().unwrap();
        let root = SysRoot::new(dir.path());
        let stats = root.path("/proc/diskstats");
        std::fs::create_dir_all(stats.parent().unwrap()).unwrap();
        // No whole disk yet: only a partition and a loop device.
        std::fs::write(&stats, " 7 0 loop0 1 0 2 0 0 0 0 0 0 0 0\n").unwrap();
        let block = Arc::new(AtomicU64::new(0));
        let inner = DiskProvider::discover(&root).unwrap();
        assert!(inner.is_none());
        let mut provider = Rediscovered::new(
            "disk",
            Tier::Fast,
            &root,
            DiskProvider::discover,
            vec![Arc::clone(&block)],
            inner,
        );
        assert_eq!(provider.metrics().len(), 0);
        assert!(!provider.refresh(), "nothing reported, nothing to do");

        std::fs::write(&stats, NVME).unwrap();
        block.fetch_add(1, Ordering::Relaxed);
        assert!(provider.refresh());
        assert_eq!(
            ids(&provider),
            [
                "disk.nvme0n1.read",
                "disk.nvme0n1.write",
                "disk.nvme0n1.busy"
            ]
        );

        // Another event that changes nothing here (a loop device).
        block.fetch_add(1, Ordering::Relaxed);
        assert!(!provider.refresh());

        std::fs::write(&stats, "").unwrap();
        block.fetch_add(1, Ordering::Relaxed);
        assert!(provider.refresh());
        assert_eq!(provider.metrics().len(), 0);
    }

    #[test]
    fn a_disk_that_stays_keeps_its_counters() {
        let dir = tempfile::tempdir().unwrap();
        let root = SysRoot::new(dir.path());
        let stats = root.path("/proc/diskstats");
        std::fs::create_dir_all(stats.parent().unwrap()).unwrap();
        std::fs::write(&stats, NVME).unwrap();
        let block = Arc::new(AtomicU64::new(0));
        let inner = DiskProvider::discover(&root).unwrap();
        let mut provider = Rediscovered::new(
            "disk",
            Tier::Fast,
            &root,
            DiskProvider::discover,
            vec![Arc::clone(&block)],
            inner,
        );
        // The SSD read 200 sectors; then a USB drive comes in.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(
            &stats,
            " 259 0 nvme0n1 20 0 300 0 10 0 100 0 0 10 0\n 8 0 sda 1 0 8 0 0 0 0 0 0 0 0\n",
        )
        .unwrap();
        block.fetch_add(1, Ordering::Relaxed);
        assert!(provider.refresh());
        let values = read_all(&mut provider);
        // The SSD's rate counts from before the plug, not from it: those
        // 200 sectors are not lost.
        assert!(value_of(&values, "disk.nvme0n1.read").unwrap() > 0.0);
        // The new drive has no rate until its second read.
        assert_eq!(value_of(&values, "disk.sda.read"), None);
    }
}
