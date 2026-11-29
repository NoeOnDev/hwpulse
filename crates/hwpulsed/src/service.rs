// SPDX-License-Identifier: GPL-3.0-or-later

//! The `dev.hwpulse.Daemon1` D-Bus interface.
//!
//! Handlers only lock the shared [`State`], do their (fast) work and wake
//! the scheduler when subscriptions change. Signals are sent by the
//! scheduler loop in `main.rs`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use hwpulse_core::Value;
use hwpulse_proto::{
    ActiveAlertInfo, AlertRuleInfo, DAEMON_INTERFACE, DAEMON_OBJECT_PATH, MetricInfo,
    PeripheralSettingInfo, ProcessInfo, ProviderStats, value_to_variant,
};
use hwpulse_providers::{LogitechControl, SettingError, SettingKind};
use serde::ser::{Serialize, SerializeMap, Serializer};
use tokio::sync::Notify;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{Message, OwnedVariant, Variant, fdo, interface};

use crate::alerts::{AlertError, Alerts, RULES};
use crate::config::{DaemonSettings, Paths};
use crate::power::PowerState;
use crate::processes::Processes;
use crate::state::{Current, Emission, RequestError, State};

pub(crate) struct Service {
    pub(crate) state: Arc<Mutex<State>>,
    pub(crate) wake: Arc<Notify>,
    pub(crate) alerts: Arc<Mutex<Alerts>>,
    /// Where alert settings are saved; `None` without a home directory.
    pub(crate) paths: Option<Paths>,
    /// Alert rules changed: the scheduler loop re-resolves them.
    pub(crate) rules_changed: Arc<Notify>,
    pub(crate) power: Arc<Mutex<PowerState>>,
    /// Power state changed: the scheduler loop applies it.
    pub(crate) power_changed: Arc<Notify>,
    /// Changes Logitech settings; `None` when HID++ devices are not watched.
    pub(crate) logitech: Option<LogitechControl>,
    pub(crate) processes: Arc<Processes>,
}

/// Locks shared state. When both are needed, `State` is locked first.
pub(crate) fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    // Handlers never leave the state half-updated across a panic point.
    shared.lock().unwrap_or_else(PoisonError::into_inner)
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

/// Builds the `Sample` signal for one subscriber. Its values are written
/// straight from the state into the message: no map, no copied ids or texts
/// (PLAN rule 8).
pub(crate) fn sample_message(emission: &Emission<'_>) -> zbus::Result<Message> {
    Message::signal(DAEMON_OBJECT_PATH, DAEMON_INTERFACE, "Sample")
        .destination(emission.owner)
        .build(&(
            emission.subscription,
            emission.timestamp_ms,
            SampleValues(emission.values),
        ))
}

/// A subscription's current values as the `a{sv}` of the `Sample` signal.
struct SampleValues<'a>(Current<'a>);

impl zbus::Type for SampleValues<'_> {
    const SIGNATURE: &'static zbus::Signature =
        <HashMap<String, OwnedVariant> as zbus::Type>::SIGNATURE;
}

impl Serialize for SampleValues<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        for (id, value) in self.0.iter() {
            let variant = match value {
                Value::Number(n) => Variant::from(*n),
                Value::Text(text) => Variant::from(&**text),
            };
            map.serialize_entry(id.as_str(), &variant)?;
        }
        map.end()
    }
}

impl From<RequestError> for fdo::Error {
    fn from(error: RequestError) -> Self {
        match error {
            RequestError::TooManySubscriptions => fdo::Error::LimitsExceeded(error.to_string()),
            _ => fdo::Error::InvalidArgs(error.to_string()),
        }
    }
}

impl From<AlertError> for fdo::Error {
    fn from(error: AlertError) -> Self {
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
        let values = lock(&self.state).snapshot(&metrics, Instant::now(), wall_ms());
        // The scheduler must see when to release what the snapshot read.
        self.wake.notify_one();
        values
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

    fn list_alert_rules(&self) -> Vec<AlertRuleInfo> {
        let alerts = lock(&self.alerts);
        RULES
            .iter()
            .map(|rule| {
                (
                    rule.id.to_owned(),
                    rule.label.to_owned(),
                    alerts.enabled(rule),
                    rule.passive,
                    rule.unit.as_str().to_owned(),
                    alerts.threshold(rule).unwrap_or(0.0),
                    rule.default_threshold.unwrap_or(0.0),
                    rule.range.0,
                    rule.range.1,
                )
            })
            .collect()
    }

    fn set_alert_rule(&self, id: String, enabled: bool, threshold: f64) -> fdo::Result<()> {
        let (before, settings) = {
            let mut alerts = lock(&self.alerts);
            let before = alerts.settings().clone();
            alerts.set(&id, enabled, threshold)?;
            (before, alerts.settings().clone())
        };
        // Applied whether or not it can be saved: the error says so.
        tracing::info!(rule = id, enabled, threshold, "alert rule changed");
        self.rules_changed.notify_one();
        // The same choice again is not written (and fsynced) again.
        if let Some(paths) = &self.paths
            && settings != before
            && let Err(error) = paths.save_settings(&settings)
        {
            tracing::warn!(%error, "cannot save alert settings");
            return Err(fdo::Error::IOError(format!(
                "the change applies until the daemon restarts but could not be saved: {error}"
            )));
        }
        Ok(())
    }

    fn get_active_alerts(&self) -> Vec<ActiveAlertInfo> {
        lock(&self.alerts)
            .active()
            .into_iter()
            .map(|a| (a.rule.to_owned(), a.metric, a.body))
            .collect()
    }

    fn get_power_state(&self) -> (bool, bool, bool) {
        let power = *lock(&self.power);
        (power.on_battery, power.saver_enabled, power.power_saver)
    }

    fn set_battery_saver(&self, enabled: bool) -> fdo::Result<()> {
        let changed = {
            let mut power = lock(&self.power);
            std::mem::replace(&mut power.saver_enabled, enabled) != enabled
        };
        if !changed {
            return Ok(());
        }
        self.power_changed.notify_one();
        tracing::info!(enabled, "battery saver changed");
        if let Some(paths) = &self.paths {
            let settings = DaemonSettings {
                battery_saver: Some(enabled),
            };
            paths.save_daemon(&settings).map_err(|error| {
                tracing::warn!(%error, "cannot save daemon settings");
                fdo::Error::IOError(format!(
                    "the change applies until the daemon restarts but could not be saved: {error}"
                ))
            })?;
        }
        Ok(())
    }

    async fn start_self_test(&self, disk: String) -> fdo::Result<()> {
        use hwpulse_providers::SelfTestError;
        if self.paths.is_none() {
            return Err(fdo::Error::NotSupported("no self-tests on fixtures".into()));
        }
        tracing::info!(disk, "SMART self-test requested");
        hwpulse_providers::start_self_test(&disk)
            .await
            .map_err(|error| match error {
                SelfTestError::UnknownDrive(_) => fdo::Error::InvalidArgs(error.to_string()),
                SelfTestError::NotAuthorized => fdo::Error::AccessDenied(error.to_string()),
                SelfTestError::AlreadyRunning | SelfTestError::Bus(_) => {
                    fdo::Error::Failed(error.to_string())
                }
            })
    }

    async fn get_processes(&self) -> Vec<ProcessInfo> {
        self.processes.list().await
    }

    async fn get_root_processes(&self) -> (bool, bool) {
        self.processes.root_state().await
    }

    async fn set_root_processes(&self, enabled: bool) -> fdo::Result<()> {
        self.processes.set_root(enabled).await.map_err(|error| {
            let text = error.to_string();
            if text.contains("AccessDenied") || text.contains("not authorized") {
                fdo::Error::AccessDenied(text)
            } else {
                fdo::Error::Failed(text)
            }
        })
    }

    fn list_peripheral_settings(&self) -> Vec<PeripheralSettingInfo> {
        let Some(control) = &self.logitech else {
            return Vec::new();
        };
        control
            .settings()
            .into_iter()
            .map(|s| {
                let (kind, min, max, step, choices) = match s.kind {
                    SettingKind::Number { min, max, step } => {
                        ("number", min, max, step, Vec::new())
                    }
                    SettingKind::Choice(choices) => ("choice", 0.0, 0.0, 0.0, choices),
                    SettingKind::Toggle => ("toggle", 0.0, 0.0, 0.0, Vec::new()),
                };
                (
                    s.device,
                    s.device_name,
                    s.key.to_owned(),
                    s.label.to_owned(),
                    kind.to_owned(),
                    s.value,
                    min,
                    max,
                    step,
                    choices,
                    s.locked.unwrap_or_default().to_owned(),
                    s.note.to_owned(),
                )
            })
            .collect()
    }

    async fn set_peripheral_setting(
        &self,
        device: String,
        key: String,
        value: String,
    ) -> fdo::Result<()> {
        let control = self
            .logitech
            .as_ref()
            .ok_or_else(|| fdo::Error::NotSupported("Logitech devices are not watched".into()))?;
        control
            .set(&device, &key, &value)
            .await
            .map_err(|error| match error {
                SettingError::UnknownDevice(_)
                | SettingError::UnknownSetting(..)
                | SettingError::InvalidValue(_)
                | SettingError::Locked(_) => fdo::Error::InvalidArgs(error.to_string()),
                SettingError::NoAnswer | SettingError::NotApplied => {
                    fdo::Error::Failed(error.to_string())
                }
                SettingError::Unavailable => fdo::Error::NotSupported(error.to_string()),
            })
    }

    /// The power source or the battery saver setting changed.
    #[zbus(signal)]
    pub(crate) async fn power_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// Rules or active alerts changed.
    #[zbus(signal)]
    pub(crate) async fn alerts_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// Values of a subscription, sent only to its owner. Declared here for
    /// introspection; the scheduler loop builds it with [`sample_message`],
    /// straight from the state.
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

#[cfg(test)]
mod tests {
    use hwpulse_providers::{SysRoot, SystemBus};
    use zbus::object_server::Interface;

    use super::*;

    fn service(root: &std::path::Path) -> Service {
        Service {
            state: Arc::new(Mutex::new(State::new(Vec::new()))),
            wake: Arc::new(Notify::new()),
            alerts: Arc::new(Mutex::new(Alerts::default())),
            paths: None,
            rules_changed: Arc::new(Notify::new()),
            power: Arc::new(Mutex::new(PowerState {
                on_battery: false,
                power_saver: false,
                saver_enabled: true,
            })),
            power_changed: Arc::new(Notify::new()),
            logitech: None,
            processes: Arc::new(Processes::new(SysRoot::new(root), SystemBus::default())),
        }
    }

    /// `(member, in → out)` of every method and signal, from the
    /// introspection data the bus serves.
    fn introspected(xml: &str) -> Vec<(String, String)> {
        let attribute = |line: &str, name: &str| {
            let start = line.find(&format!("{name}=\""))? + name.len() + 2;
            Some(line[start..].split('"').next()?.to_owned())
        };
        let mut members = Vec::new();
        let mut current: Option<(String, bool, String, String)> = None;
        for line in xml.lines().map(str::trim) {
            for kind in ["<method ", "<signal "] {
                if line.starts_with(kind) {
                    let name = attribute(line, "name").unwrap();
                    current = Some((name, kind == "<signal ", String::new(), String::new()));
                }
            }
            if let Some((_, signal, inputs, outputs)) = current.as_mut()
                && line.starts_with("<arg ")
            {
                let kind = attribute(line, "type").unwrap();
                if *signal || attribute(line, "direction").as_deref() == Some("out") {
                    outputs.push_str(&kind);
                } else {
                    inputs.push_str(&kind);
                }
            }
            let closes = line == "</method>" || line == "</signal>";
            let empty = (line.starts_with("<method ") || line.starts_with("<signal "))
                && line.ends_with("/>");
            if (closes || empty)
                && let Some((name, signal, inputs, outputs)) = current.take()
            {
                let signature = if signal {
                    outputs
                } else {
                    format!("{inputs}→{outputs}")
                };
                members.push((name, signature));
            }
        }
        members.sort();
        members
    }

    /// The same, from the table in `hwpulse-proto`'s documentation. A
    /// tuple result is written `(bb)` there and is two `out` args on the
    /// bus.
    fn documented(source: &str) -> Vec<(String, String)> {
        let mut members: Vec<(String, String)> = source
            .lines()
            .filter_map(|line| line.strip_prefix("//! | "))
            .filter(|row| row.starts_with('`') || row.starts_with("signal `"))
            .map(|row| {
                let mut cells = row.split('|').map(str::trim);
                let member = cells.next().unwrap();
                let name = member.split('`').nth(1).unwrap();
                let name = name.split('(').next().unwrap().to_owned();
                let signature = cells
                    .next()
                    .unwrap()
                    .trim_matches('`')
                    .replace([' ', ','], "");
                let signature = match signature.split_once('→') {
                    Some((inputs, outputs)) => {
                        let outputs = outputs
                            .strip_prefix('(')
                            .and_then(|o| o.strip_suffix(')'))
                            .filter(|o| !o.contains(['(', ')']))
                            .unwrap_or(outputs);
                        format!("{inputs}→{outputs}")
                    }
                    None => signature,
                };
                (name, signature)
            })
            .collect();
        members.sort();
        members
    }

    #[test]
    fn the_documented_interface_is_the_one_served() {
        let root = tempfile::tempdir().unwrap();
        let mut xml = String::new();
        service(root.path()).introspect_to_writer(&mut xml, 0);
        let served = introspected(&xml);
        assert!(served.len() > 15, "{xml}");
        let documented = documented(include_str!("../../hwpulse-proto/src/lib.rs"));
        assert_eq!(documented, served);
    }
}
