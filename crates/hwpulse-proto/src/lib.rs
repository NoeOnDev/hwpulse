// SPDX-License-Identifier: GPL-3.0-or-later

//! D-Bus contract between the HwPulse processes.
//!
//! The daemon, the CLI and the app depend on this crate instead of on each
//! other, so the wire format is defined in exactly one place. The GNOME Shell
//! extension mirrors these names in JavaScript.
//!
//! # Interface `dev.hwpulse.Daemon1`
//!
//! | Member | Signature | Purpose |
//! |---|---|---|
//! | `ListMetrics()` | `→ a(sssss)` | id, label, unit, category, tier |
//! | `Subscribe(metrics, interval_ms)` | `as, u → u` | start receiving `Sample` |
//! | `Unsubscribe(id)` | `u →` | stop a subscription |
//! | `GetSnapshot(metrics)` | `as → a{sv}` | latest values, read now if stale |
//! | `GetHistory(metric, seconds)` | `s, u → a(td)` | samples for charts |
//! | `GetProviderStats()` | `→ a(ssuttt)` | cost of each provider |
//! | signal `Sample(id, timestamp_ms, values)` | `u, t, a{sv}` | unicast to the subscriber |
//! | signal `MetricsChanged()` | | hot-plug: call `ListMetrics` again |
//! | `ListAlertRules()` | `→ a(ssbbsdddd)` | alert rules and their settings |
//! | `SetAlertRule(id, enabled, threshold)` | `s, b, d →` | change and save a rule |
//! | `GetActiveAlerts()` | `→ a(sss)` | rule, metric and text of current alerts |
//! | signal `AlertsChanged()` | | rules or active alerts changed |
//! | `GetPowerState()` | `→ (bbb)` | on battery, battery saver enabled, "Power Saver" profile active |
//! | `SetBatterySaver(enabled)` | `b →` | change and save the battery saver |
//! | signal `PowerChanged()` | | power source or battery saver changed |
//! | `StartSelfTest(disk)` | `s →` | short SMART self-test (asks for the admin password) |
//! | `ListPeripheralSettings()` | `→ a(ssssssdddasss)` | changeable Logitech settings |
//! | `SetPeripheralSetting(device, key, value)` | `s, s, s →` | change one, confirmed by the device |
//! | `GetProcesses()` | `→ a(ussdtdddtus)` | process list (see [`ProcessInfo`]); rates since the previous call |
//! | `GetRootProcesses()` | `→ (bb)` | privileged service installed, system processes' I/O enabled |
//! | `SetRootProcesses(enabled)` | `b →` | change that option (administrator password) |
//!
//! Values are `d` (double) for numbers and `s` for textual states.

use std::collections::HashMap;

use hwpulse_core::Value;
use zbus::{OwnedVariant, Str};

/// Well-known name of the user daemon on the session bus.
pub const DAEMON_BUS_NAME: &str = "dev.hwpulse.Daemon";

/// Object path where the user daemon exports its interface.
pub const DAEMON_OBJECT_PATH: &str = "/dev/hwpulse/Daemon";

/// Interface implemented by the user daemon.
pub const DAEMON_INTERFACE: &str = "dev.hwpulse.Daemon1";

/// Well-known name of the privileged service on the system bus.
pub const PRIVILEGED_BUS_NAME: &str = "dev.hwpulse.Privileged";

/// Object path where the privileged service exports its interface.
pub const PRIVILEGED_OBJECT_PATH: &str = "/dev/hwpulse/Privileged";

/// `(id, label, unit, category, tier)` as returned by `ListMetrics`.
pub type MetricInfo = (String, String, String, String, String);

/// `(provider, tier, metrics, reads, average µs, maximum µs)` as returned by
/// `GetProviderStats`.
pub type ProviderStats = (String, String, u32, u64, u64, u64);

/// `(id, label, enabled, passive, unit, threshold, default threshold,
/// minimum, maximum)` as returned by `ListAlertRules`. Rules with unit
/// `none` (or `count`) have no adjustable threshold and send zeros. Passive
/// rules only watch metrics that something else already reads.
pub type AlertRuleInfo = (String, String, bool, bool, String, f64, f64, f64, f64);

/// `(device id, device name, key, label, kind, value, min, max, step,
/// choices, locked reason, note)` as returned by `ListPeripheralSettings`.
/// `kind` is `number` (`min`/`max`/`step` apply), `choice` (`choices`
/// apply) or `toggle` (`value` is `true` or `false`). An empty `locked
/// reason` means the setting can be changed now.
pub type PeripheralSettingInfo = (
    String,
    String,
    String,
    String,
    String,
    String,
    f64,
    f64,
    f64,
    Vec<String>,
    String,
    String,
);

/// `(pid, name, user, cpu %, rss bytes, read B/s, write B/s, GPU %, VRAM
/// bytes, parent pid, application)` as returned by `GetProcesses`. Rates
/// are `-1` when unknown (another user's process without the system
/// processes option), GPU is `-1` when the process does not use it.
///
/// The application is the one the process's systemd unit is named after
/// (ADR 0016): a desktop file id, sometimes with its launcher before it
/// (`org.gnome.Nautilus`, `gnome-org.gnome.Nautilus`, `firefox_firefox`
/// for a snap), or empty when the unit names none (a terminal tab).
pub type ProcessInfo = (
    u32,
    String,
    String,
    f64,
    u64,
    f64,
    f64,
    f64,
    u64,
    u32,
    String,
);

/// `(rule, metric, text)` as returned by `GetActiveAlerts`.
pub type ActiveAlertInfo = (String, String, String);

/// Client proxy for the user daemon.
#[zbus::proxy(
    interface = "dev.hwpulse.Daemon1",
    default_service = "dev.hwpulse.Daemon",
    default_path = "/dev/hwpulse/Daemon"
)]
pub trait Daemon {
    /// Every metric the daemon currently offers.
    fn list_metrics(&self) -> zbus::Result<Vec<MetricInfo>>;

    /// Subscribes to `metrics` every `interval_ms`; returns the id carried
    /// by the `Sample` signals.
    fn subscribe(&self, metrics: &[&str], interval_ms: u32) -> zbus::Result<u32>;

    /// Cancels a subscription made by this connection.
    fn unsubscribe(&self, id: u32) -> zbus::Result<()>;

    /// Latest value of each metric, reading it now if it is stale.
    fn get_snapshot(&self, metrics: &[&str]) -> zbus::Result<HashMap<String, OwnedVariant>>;

    /// `(timestamp_ms, value)` samples of the last `seconds`.
    fn get_history(&self, metric: &str, seconds: u32) -> zbus::Result<Vec<(u64, f64)>>;

    /// Read cost of each provider.
    fn get_provider_stats(&self) -> zbus::Result<Vec<ProviderStats>>;

    /// Built-in alert rules with the user's settings.
    fn list_alert_rules(&self) -> zbus::Result<Vec<AlertRuleInfo>>;

    /// Enables or disables a rule and sets its threshold (ignored for
    /// rules without one). The daemon saves the change.
    fn set_alert_rule(&self, id: &str, enabled: bool, threshold: f64) -> zbus::Result<()>;

    /// Alerts whose condition is still present.
    fn get_active_alerts(&self) -> zbus::Result<Vec<ActiveAlertInfo>>;

    /// Rules or active alerts changed.
    #[zbus(signal)]
    fn alerts_changed(&self) -> zbus::Result<()>;

    /// `(on battery, battery saver enabled, "Power Saver" profile active)`.
    /// While the saver is enabled and either of the others is true, every
    /// interval is doubled.
    fn get_power_state(&self) -> zbus::Result<(bool, bool, bool)>;

    /// Enables or disables slower reads on battery. The daemon saves it.
    fn set_battery_saver(&self, enabled: bool) -> zbus::Result<()>;

    /// The power source or the battery saver setting changed.
    #[zbus(signal)]
    fn power_changed(&self) -> zbus::Result<()>;

    /// Starts a short SMART self-test on an NVMe drive (`nvme0n1`). Returns
    /// once it started; polkit asks for the administrator password first.
    /// Progress shows in the `disk.<name>.smart.selftest` metric.
    fn start_self_test(&self, disk: &str) -> zbus::Result<()>;

    /// Every process (kernel threads excluded). CPU, disk and GPU rates are
    /// measured since the previous call, so the first one returns zeros.
    fn get_processes(&self) -> zbus::Result<Vec<ProcessInfo>>;

    /// `(privileged service installed, system processes' I/O enabled)`.
    fn get_root_processes(&self) -> zbus::Result<(bool, bool)>;

    /// Turns the system processes' disk I/O on (polkit asks for the
    /// administrator password) or off.
    fn set_root_processes(&self, enabled: bool) -> zbus::Result<()>;

    /// Settings of the connected Logitech devices that can be changed.
    fn list_peripheral_settings(&self) -> zbus::Result<Vec<PeripheralSettingInfo>>;

    /// Writes one setting to the device and returns once the device
    /// confirmed it (read back). The `peripheral.*` metrics update too.
    fn set_peripheral_setting(&self, device: &str, key: &str, value: &str) -> zbus::Result<()>;

    /// Values of a subscription, sent only to its owner.
    #[zbus(signal)]
    fn sample(
        &self,
        id: u32,
        timestamp_ms: u64,
        values: HashMap<String, OwnedVariant>,
    ) -> zbus::Result<()>;

    /// The set of metrics changed (device plugged or removed).
    #[zbus(signal)]
    fn metrics_changed(&self) -> zbus::Result<()>;
}

/// Interface implemented by the privileged service.
pub const PRIVILEGED_INTERFACE: &str = "dev.hwpulse.Privileged1";

/// `(max capacity in bytes or 0, slots or 0, error correction)`.
pub type MemoryArrayInfo = (u64, u16, String);

/// `(locator, bank, size bytes, type, form factor, speed MT/s, configured
/// speed MT/s, manufacturer, part number, rank, configured voltage mV)`;
/// unknown numbers are 0 and unknown texts empty.
pub type MemoryModuleInfo = (
    String,
    String,
    u64,
    String,
    String,
    u32,
    u32,
    String,
    String,
    u8,
    u16,
);

/// Client proxy for the privileged service (system bus). Read-only: it
/// exposes averaged power, GPU engine usage and memory module details.
#[zbus::proxy(
    interface = "dev.hwpulse.Privileged1",
    default_service = "dev.hwpulse.Privileged",
    default_path = "/dev/hwpulse/Privileged"
)]
pub trait Privileged {
    /// `(power domains, GPU engines, number of memory modules)` available.
    fn get_capabilities(&self) -> zbus::Result<(Vec<String>, Vec<String>, u32)>;

    /// Watts per domain (`package`, `cores`, `uncore`, `platform`, `dram`),
    /// averaged over at least one second.
    fn get_power(&self) -> zbus::Result<HashMap<String, f64>>;

    /// Busy percentage per GPU engine (`render`, `copy`, `video`,
    /// `video_enhance`), averaged over at least one second.
    fn get_gpu_engines(&self) -> zbus::Result<HashMap<String, f64>>;

    /// Memory array and installed modules from the DMI table.
    fn get_memory(&self) -> zbus::Result<(MemoryArrayInfo, Vec<MemoryModuleInfo>)>;

    /// Whether the disk I/O of every process (system ones included) is
    /// available.
    fn get_root_processes(&self) -> zbus::Result<bool>;

    /// `(pid, read_bytes, write_bytes)` of every process; empty when the
    /// option is off.
    fn get_process_io(&self) -> zbus::Result<Vec<(u32, u64, u64)>>;

    /// Turns the option on (polkit asks for the administrator password) or
    /// off; the service restarts to apply it.
    #[zbus(allow_interactive_auth)]
    fn set_root_processes(&self, enabled: bool) -> zbus::Result<()>;
}

/// Encodes a metric value for the wire.
pub fn value_to_variant(value: &Value) -> OwnedVariant {
    match value {
        Value::Number(n) => OwnedVariant::from(*n),
        Value::Text(t) => OwnedVariant::from(Str::from(t.to_string())),
    }
}

/// Decodes a metric value from the wire.
pub fn value_from_variant(variant: &OwnedVariant) -> Option<Value> {
    if let Ok(n) = f64::try_from(variant) {
        return Some(Value::Number(n));
    }
    <&str>::try_from(variant)
        .ok()
        .map(|t| Value::Text(t.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_round_trip() {
        for value in [Value::Number(61.5), Value::Text("charging".into())] {
            assert_eq!(value_from_variant(&value_to_variant(&value)), Some(value));
        }
    }
}
