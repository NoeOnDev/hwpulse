// SPDX-License-Identifier: GPL-3.0-or-later

//! Thin async wrapper over the daemon proxy from `hwpulse-proto`.

use std::collections::HashMap;

use futures_util::{Stream, StreamExt};
use hwpulse_core::{Category, Tier, Unit, Value};
use hwpulse_proto::{
    AlertRuleInfo, DaemonProxy, PeripheralSettingInfo, ProcessInfo, value_from_variant,
};

/// A metric as listed by the daemon, with parsed unit and category.
#[derive(Debug, Clone)]
pub(crate) struct Metric {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) unit: Unit,
    pub(crate) category: Option<Category>,
    pub(crate) tier: Tier,
}

pub(crate) type Values = HashMap<String, Value>;

/// Connection to `dev.hwpulse.Daemon`. Cheap to clone.
#[derive(Debug, Clone)]
pub(crate) struct Client {
    proxy: DaemonProxy<'static>,
}

impl Client {
    pub(crate) async fn connect() -> zbus::Result<Self> {
        let connection = zbus::Connection::session().await?;
        let proxy = DaemonProxy::new(&connection).await?;
        Ok(Self { proxy })
    }

    /// Every metric; starts the daemon through D-Bus activation if needed.
    pub(crate) async fn metrics(&self) -> zbus::Result<Vec<Metric>> {
        Ok(self
            .proxy
            .list_metrics()
            .await?
            .into_iter()
            .map(|(id, label, unit, category, tier)| Metric {
                id,
                label,
                unit: Unit::from_wire(&unit).unwrap_or(Unit::None),
                category: Category::from_wire(&category),
                tier: Tier::from_wire(&tier).unwrap_or(Tier::Fast),
            })
            .collect())
    }

    pub(crate) async fn history(&self, id: &str, seconds: u32) -> zbus::Result<Vec<(u64, f64)>> {
        self.proxy.get_history(id, seconds).await
    }

    pub(crate) async fn snapshot(&self, ids: &[String]) -> zbus::Result<Values> {
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        Ok(decode(&self.proxy.get_snapshot(&ids).await?))
    }

    pub(crate) async fn subscribe(&self, ids: &[String], interval_ms: u32) -> zbus::Result<u32> {
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        self.proxy.subscribe(&ids, interval_ms).await
    }

    pub(crate) async fn unsubscribe(&self, id: u32) -> zbus::Result<()> {
        self.proxy.unsubscribe(id).await
    }

    /// `(subscription, timestamp_ms, values)` for every sample sent to us.
    pub(crate) async fn samples(
        &self,
    ) -> zbus::Result<impl Stream<Item = (u32, u64, Values)> + use<>> {
        let stream = self.proxy.receive_sample().await?;
        Ok(stream.filter_map(|signal| {
            let sample = signal
                .args()
                .ok()
                .map(|args| (args.id, args.timestamp_ms, decode(&args.values)));
            std::future::ready(sample)
        }))
    }

    /// `(on battery, battery saver enabled, "Power Saver" profile active)`.
    pub(crate) async fn power_state(&self) -> zbus::Result<(bool, bool, bool)> {
        self.proxy.get_power_state().await
    }

    pub(crate) async fn set_battery_saver(&self, enabled: bool) -> zbus::Result<()> {
        self.proxy.set_battery_saver(enabled).await
    }

    pub(crate) async fn alert_rules(&self) -> zbus::Result<Vec<AlertRuleInfo>> {
        self.proxy.list_alert_rules().await
    }

    pub(crate) async fn set_alert_rule(
        &self,
        id: &str,
        enabled: bool,
        threshold: f64,
    ) -> zbus::Result<()> {
        self.proxy.set_alert_rule(id, enabled, threshold).await
    }

    /// Every process; rates since the previous call.
    pub(crate) async fn processes(&self) -> zbus::Result<Vec<ProcessInfo>> {
        self.proxy.get_processes().await
    }

    /// `(privileged service installed, system processes' I/O enabled)`.
    pub(crate) async fn root_processes(&self) -> zbus::Result<(bool, bool)> {
        self.proxy.get_root_processes().await
    }

    /// Turns the system processes' disk I/O on (administrator password) or
    /// off.
    pub(crate) async fn set_root_processes(&self, enabled: bool) -> zbus::Result<()> {
        self.proxy.set_root_processes(enabled).await
    }

    pub(crate) async fn peripheral_settings(&self) -> zbus::Result<Vec<PeripheralSettingInfo>> {
        self.proxy.list_peripheral_settings().await
    }

    /// Writes a setting to the device; returns once it is confirmed.
    pub(crate) async fn set_peripheral_setting(
        &self,
        device: &str,
        key: &str,
        value: &str,
    ) -> zbus::Result<()> {
        self.proxy.set_peripheral_setting(device, key, value).await
    }

    /// Starts a short SMART self-test; returns after the password dialog.
    pub(crate) async fn start_self_test(&self, disk: &str) -> zbus::Result<()> {
        self.proxy.start_self_test(disk).await
    }

    /// Fires whenever the power source or the battery saver changes.
    pub(crate) async fn power_changed(&self) -> zbus::Result<impl Stream<Item = ()> + use<>> {
        Ok(self.proxy.receive_power_changed().await?.map(|_| ()))
    }

    /// Fires whenever the set of metrics changes (hot-plug).
    /// One item each time the daemon gets a new owner on the bus (it
    /// restarted); its departure alone yields nothing.
    pub(crate) async fn restarts(&self) -> zbus::Result<impl Stream<Item = ()> + use<>> {
        Ok(self
            .proxy
            .inner()
            .receive_owner_changed()
            .await?
            .filter_map(|owner| std::future::ready(owner.map(|_| ()))))
    }

    pub(crate) async fn metrics_changed(&self) -> zbus::Result<impl Stream<Item = ()> + use<>> {
        Ok(self.proxy.receive_metrics_changed().await?.map(|_| ()))
    }
}

fn decode(values: &HashMap<String, zbus::OwnedVariant>) -> Values {
    values
        .iter()
        .filter_map(|(id, variant)| Some((id.clone(), value_from_variant(variant)?)))
        .collect()
}
