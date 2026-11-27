// SPDX-License-Identifier: GPL-3.0-or-later

//! The `dev.hwpulse.Daemon1` D-Bus interface.
//!
//! Handlers only lock the shared [`State`], do their (fast) work and wake
//! the scheduler when subscriptions change. Signals are sent by the
//! scheduler loop in `main.rs`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use hwpulse_proto::{MetricInfo, ProviderStats, value_to_variant};
use tokio::sync::Notify;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{OwnedVariant, fdo, interface};

use crate::state::{RequestError, State};

pub(crate) struct Service {
    pub(crate) state: Arc<Mutex<State>>,
    pub(crate) wake: Arc<Notify>,
}

pub(crate) fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    // Handlers never leave `State` half-updated across a panic point.
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn sender(header: &Header<'_>) -> fdo::Result<String> {
    header
        .sender()
        .map(ToString::to_string)
        .ok_or_else(|| fdo::Error::Failed("message has no sender".into()))
}

impl From<RequestError> for fdo::Error {
    fn from(error: RequestError) -> Self {
        fdo::Error::InvalidArgs(error.to_string())
    }
}

// The `interface` macro deserializes each argument into an owned value and
// passes it by value, so borrowing is not an option here.
#[allow(clippy::needless_pass_by_value)]
#[interface(name = "dev.hwpulse.Daemon1")]
impl Service {
    fn list_metrics(&self) -> Vec<MetricInfo> {
        lock(&self.state)
            .descriptors()
            .map(|d| {
                (
                    d.id.to_string(),
                    d.label.clone(),
                    d.unit.as_str().to_owned(),
                    d.category.as_str().to_owned(),
                    d.tier.as_str().to_owned(),
                )
            })
            .collect()
    }

    fn subscribe(
        &self,
        #[zbus(header)] header: Header<'_>,
        metrics: Vec<String>,
        interval_ms: u32,
    ) -> fdo::Result<u32> {
        let owner = sender(&header)?;
        let id = lock(&self.state).subscribe(&owner, &metrics, interval_ms, Instant::now())?;
        tracing::debug!(
            owner,
            id,
            metrics = metrics.len(),
            interval_ms,
            "subscribed"
        );
        self.wake.notify_one();
        Ok(id)
    }

    fn unsubscribe(&self, #[zbus(header)] header: Header<'_>, id: u32) -> fdo::Result<()> {
        let owner = sender(&header)?;
        lock(&self.state).unsubscribe(&owner, id)?;
        tracing::debug!(owner, id, "unsubscribed");
        self.wake.notify_one();
        Ok(())
    }

    fn get_snapshot(&self, metrics: Vec<String>) -> HashMap<String, OwnedVariant> {
        lock(&self.state)
            .snapshot(&metrics, Instant::now(), wall_ms())
            .into_iter()
            .map(|(id, value)| (id.to_string(), value_to_variant(&value)))
            .collect()
    }

    fn get_history(&self, metric: String, seconds: u32) -> fdo::Result<Vec<(u64, f64)>> {
        Ok(lock(&self.state).history(&metric, seconds, wall_ms())?)
    }

    fn get_provider_stats(&self) -> Vec<ProviderStats> {
        lock(&self.state)
            .provider_stats()
            .map(|(name, tier, metrics, stats)| {
                let average_us = if stats.reads == 0 {
                    0
                } else {
                    u64::try_from(stats.total.as_micros() / u128::from(stats.reads))
                        .unwrap_or(u64::MAX)
                };
                (
                    name.to_owned(),
                    tier.as_str().to_owned(),
                    u32::try_from(metrics).unwrap_or(u32::MAX),
                    stats.reads,
                    average_us,
                    u64::try_from(stats.max.as_micros()).unwrap_or(u64::MAX),
                )
            })
            .collect()
    }

    /// Values of a subscription, sent only to its owner.
    #[zbus(signal)]
    pub(crate) async fn sample(
        emitter: &SignalEmitter<'_>,
        id: u32,
        timestamp_ms: u64,
        values: HashMap<String, OwnedVariant>,
    ) -> zbus::Result<()>;

    /// The set of metrics changed (device plugged or removed).
    #[zbus(signal)]
    pub(crate) async fn metrics_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}
