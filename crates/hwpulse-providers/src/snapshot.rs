// SPDX-License-Identifier: GPL-3.0-or-later

//! Shared building block for event-driven providers (BlueZ, fwupd…).
//!
//! A background task watches a system service and [`Publisher::publish`]es
//! the complete list of metrics with their current values whenever
//! something changes. The provider serves the latest list; reads never touch
//! the service. The daemon is told to rebuild its index only when the set of
//! metrics changes, not when values do.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit, Value};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::{ProviderError, Readings, descriptor, is_wanted};

/// One metric and its current value, as published by a watcher task.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Entry {
    pub(crate) segments: Vec<String>,
    pub(crate) label: String,
    pub(crate) unit: Unit,
    pub(crate) category: Category,
    pub(crate) value: Option<Value>,
}

impl Entry {
    pub(crate) fn text(
        segments: &[&str],
        label: impl Into<String>,
        category: Category,
        value: impl Into<String>,
    ) -> Self {
        Self {
            segments: segments.iter().map(|s| (*s).to_owned()).collect(),
            label: label.into(),
            unit: Unit::None,
            category,
            value: Some(Value::Text(value.into().into())),
        }
    }

    pub(crate) fn number(
        segments: &[&str],
        label: impl Into<String>,
        unit: Unit,
        category: Category,
        value: f64,
    ) -> Self {
        Self {
            segments: segments.iter().map(|s| (*s).to_owned()).collect(),
            label: label.into(),
            unit,
            category,
            value: Some(Value::Number(value)),
        }
    }

    fn same_shape(&self, other: &Self) -> bool {
        self.segments == other.segments && self.label == other.label && self.unit == other.unit
    }
}

#[derive(Debug, Default)]
struct Snapshot {
    initialized: bool,
    generation: u64,
    entries: Vec<Entry>,
}

fn lock(shared: &Mutex<Snapshot>) -> MutexGuard<'_, Snapshot> {
    // Every update is a single assignment; a panic cannot leave it half-done.
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Handle given to the watcher task.
#[derive(Debug, Clone)]
pub(crate) struct Publisher {
    shared: Arc<Mutex<Snapshot>>,
    changes: Arc<Notify>,
}

impl Publisher {
    /// Replaces the published metrics and values.
    pub(crate) fn publish(&self, entries: Vec<Entry>) {
        let mut snapshot = lock(&self.shared);
        let reshaped = !snapshot.initialized
            || snapshot.entries.len() != entries.len()
            || snapshot
                .entries
                .iter()
                .zip(&entries)
                .any(|(a, b)| !a.same_shape(b));
        snapshot.entries = entries;
        snapshot.initialized = true;
        if reshaped {
            snapshot.generation += 1;
            drop(snapshot);
            self.changes.notify_one();
        }
    }

    /// The service is unavailable: no metrics, and stop delaying start-up.
    pub(crate) fn unavailable(&self) {
        self.publish(Vec::new());
    }
}

/// Provider serving what a watcher task publishes.
#[derive(Debug)]
pub(crate) struct SnapshotProvider {
    name: &'static str,
    tier: Tier,
    shared: Arc<Mutex<Snapshot>>,
    /// Watcher task, when it runs on the Tokio runtime.
    task: Option<JoinHandle<()>>,
    seen_generation: u64,
    metrics: Vec<MetricDescriptor>,
    /// Entry index of each metric.
    entries: Vec<usize>,
}

impl SnapshotProvider {
    /// Spawns `watch(publisher)` and returns the provider fed by it.
    pub(crate) fn spawn<F, Fut>(
        name: &'static str,
        tier: Tier,
        changes: Arc<Notify>,
        watch: F,
    ) -> Self
    where
        F: FnOnce(Publisher) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let shared = Arc::new(Mutex::new(Snapshot::default()));
        let publisher = Publisher {
            shared: Arc::clone(&shared),
            changes,
        };
        let task = tokio::spawn(watch(publisher));
        Self {
            name,
            tier,
            shared,
            task: Some(task),
            seen_generation: 0,
            metrics: Vec::new(),
            entries: Vec::new(),
        }
    }
}

impl SnapshotProvider {
    /// For watchers that run on their own thread (PipeWire has its own
    /// event loop): returns the provider and the publisher to move there.
    pub(crate) fn detached(
        name: &'static str,
        tier: Tier,
        changes: Arc<Notify>,
    ) -> (Self, Publisher) {
        let shared = Arc::new(Mutex::new(Snapshot::default()));
        let publisher = Publisher {
            shared: Arc::clone(&shared),
            changes,
        };
        let provider = Self {
            name,
            tier,
            shared,
            task: None,
            seen_generation: 0,
            metrics: Vec::new(),
            entries: Vec::new(),
        };
        (provider, publisher)
    }
}

impl Drop for SnapshotProvider {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

impl crate::Provider for SnapshotProvider {
    fn name(&self) -> &'static str {
        self.name
    }

    fn tier(&self) -> Tier {
        self.tier
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    fn is_ready(&self) -> bool {
        lock(&self.shared).initialized
    }

    fn refresh(&mut self) -> bool {
        let shared = Arc::clone(&self.shared);
        let snapshot = lock(&shared);
        if snapshot.generation == self.seen_generation {
            return false;
        }
        self.seen_generation = snapshot.generation;
        self.metrics.clear();
        self.entries.clear();
        for (index, entry) in snapshot.entries.iter().enumerate() {
            let segments: Vec<&str> = entry.segments.iter().map(String::as_str).collect();
            if let Some(m) = descriptor(
                &segments,
                entry.label.clone(),
                entry.unit,
                entry.category,
                self.tier,
            ) {
                if self.metrics.iter().any(|existing| existing.id == m.id) {
                    continue;
                }
                self.metrics.push(m);
                self.entries.push(index);
            }
        }
        true
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        let snapshot = lock(&self.shared);
        // The list was reshaped and the daemon has not refreshed yet: the
        // positions below are those of the old list, and would give one
        // output's volume to another. Nothing until it has.
        if snapshot.generation != self.seen_generation {
            return Ok(());
        }
        for (index, entry) in self.entries.iter().enumerate() {
            if is_wanted(wanted, Some(index))
                && let Some(value) = snapshot.entries.get(*entry).and_then(|e| e.value.clone())
            {
                out.push(index, value);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Provider;

    #[test]
    fn values_update_without_reshaping() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let changes = Arc::new(Notify::new());
        let (publisher_tx, publisher_rx) = std::sync::mpsc::channel();
        let mut provider = runtime.block_on(async {
            SnapshotProvider::spawn(
                "test",
                Tier::Event,
                Arc::clone(&changes),
                move |publisher| async move {
                    let _ = publisher_tx.send(publisher);
                },
            )
        });
        runtime.block_on(tokio::task::yield_now());
        let publisher: Publisher = publisher_rx.recv().unwrap();

        publisher.publish(vec![Entry::text(
            &["bluetooth", "hci0", "powered"],
            "Bluetooth",
            Category::Peripherals,
            "Encendido",
        )]);
        assert!(provider.refresh());
        let values = crate::test_support::read_all(&mut provider);
        assert_eq!(values[0].1, Value::Text("Encendido".into()));

        // Same shape, new value: no rebuild needed.
        publisher.publish(vec![Entry::text(
            &["bluetooth", "hci0", "powered"],
            "Bluetooth",
            Category::Peripherals,
            "Apagado",
        )]);
        assert!(!provider.refresh());
        let values = crate::test_support::read_all(&mut provider);
        assert_eq!(values[0].1, Value::Text("Apagado".into()));
    }
}
