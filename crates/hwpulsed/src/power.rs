// SPDX-License-Identifier: GPL-3.0-or-later

//! Battery saver: while the computer runs on battery, or GNOME's "Power
//! Saver" profile is active, every read and emission interval is doubled
//! (ADR 0007, ADR 0013).
//!
//! UPower's `OnBattery` and power-profiles-daemon's `ActiveProfile` are
//! followed through their change signals, so nothing is polled. Without
//! them the daemon assumes mains power and no power saving.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use hwpulse_providers::{SystemBus, log_unavailable};
use tokio::sync::Notify;

use crate::service::lock;
use crate::state::BATTERY_SLOWDOWN;

/// Wait before looking for UPower again after it went away.
const RETRY: Duration = Duration::from_secs(300);

/// Power-profiles-daemon, current and legacy names: `(bus name, path,
/// interface)`.
const PROFILES: [(&str, &str, &str); 2] = [
    (
        "org.freedesktop.UPower.PowerProfiles",
        "/org/freedesktop/UPower/PowerProfiles",
        "org.freedesktop.UPower.PowerProfiles",
    ),
    (
        "net.hadess.PowerProfiles",
        "/net/hadess/PowerProfiles",
        "net.hadess.PowerProfiles",
    ),
];

/// Power source, profile and the user's choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PowerState {
    pub(crate) on_battery: bool,
    /// GNOME's "Power Saver" profile (`power-saver`) is active.
    pub(crate) power_saver: bool,
    /// The user wants slower reads when saving power (default: yes).
    pub(crate) saver_enabled: bool,
}

impl PowerState {
    pub(crate) fn saving(self) -> bool {
        (self.on_battery || self.power_saver) && self.saver_enabled
    }

    /// The scheduler's interval multiplier.
    pub(crate) fn slowdown(self) -> u32 {
        if self.saving() { BATTERY_SLOWDOWN } else { 1 }
    }
}

/// Follows `OnBattery` forever; `changed` fires on every change.
pub(crate) async fn watch(power: Arc<Mutex<PowerState>>, changed: Arc<Notify>, bus: SystemBus) {
    let mut logged = false;
    loop {
        if let Err(error) = follow(&power, &changed, &bus).await {
            log_unavailable(
                &mut logged,
                &error,
                "UPower unavailable; assuming mains power",
            );
        }
        update(&power, &changed, false);
        tokio::time::sleep(RETRY).await;
    }
}

async fn follow(power: &Mutex<PowerState>, changed: &Notify, bus: &SystemBus) -> zbus::Result<()> {
    let connection = bus.connection().await?;
    let upower = zbus::Proxy::new(
        &connection,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower",
        "org.freedesktop.UPower",
    )
    .await?;
    let mut updates = upower.receive_property_changed::<bool>("OnBattery").await;
    update(
        power,
        changed,
        upower.get_property::<bool>("OnBattery").await?,
    );
    while let Some(change) = updates.next().await {
        update(power, changed, change.get().await?);
    }
    Err(zbus::Error::Failure("UPower property stream ended".into()))
}

fn update(power: &Mutex<PowerState>, changed: &Notify, on_battery: bool) {
    let mut state = lock(power);
    if state.on_battery != on_battery {
        state.on_battery = on_battery;
        drop(state);
        tracing::info!(on_battery, "power source changed");
        changed.notify_one();
    }
}

/// Follows the active power profile forever; `changed` fires on changes.
pub(crate) async fn watch_profile(
    power: Arc<Mutex<PowerState>>,
    changed: Arc<Notify>,
    bus: SystemBus,
) {
    let mut logged = false;
    loop {
        if let Err(error) = follow_profile(&power, &changed, &bus).await {
            log_unavailable(
                &mut logged,
                &error,
                "power profiles unavailable; ignoring them",
            );
        }
        update_profile(&power, &changed, "");
        tokio::time::sleep(RETRY).await;
    }
}

async fn follow_profile(
    power: &Mutex<PowerState>,
    changed: &Notify,
    bus: &SystemBus,
) -> zbus::Result<()> {
    let connection = bus.connection().await?;
    let mut last_error = zbus::Error::Failure("no power profiles service".into());
    for (name, path, interface) in PROFILES {
        let proxy = match zbus::Proxy::new(&connection, name, path, interface).await {
            Ok(proxy) => proxy,
            Err(error) => {
                last_error = error;
                continue;
            }
        };
        let mut updates = proxy
            .receive_property_changed::<String>("ActiveProfile")
            .await;
        match proxy.get_property::<String>("ActiveProfile").await {
            Ok(profile) => update_profile(power, changed, &profile),
            Err(error) => {
                last_error = error;
                continue; // try the legacy name
            }
        }
        while let Some(change) = updates.next().await {
            update_profile(power, changed, &change.get().await?);
        }
        return Err(zbus::Error::Failure("power profile stream ended".into()));
    }
    Err(last_error)
}

fn update_profile(power: &Mutex<PowerState>, changed: &Notify, profile: &str) {
    let saver = profile == "power-saver";
    let mut state = lock(power);
    if state.power_saver != saver {
        state.power_saver = saver;
        drop(state);
        tracing::info!(profile, "power profile changed");
        changed.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;

    use super::*;

    #[test]
    fn saves_only_on_battery_when_enabled() {
        let mut power = PowerState {
            on_battery: false,
            power_saver: false,
            saver_enabled: true,
        };
        assert_eq!(power.slowdown(), 1);
        power.on_battery = true;
        assert_eq!(power.slowdown(), BATTERY_SLOWDOWN);
        // The "Power Saver" profile alone also saves.
        power.on_battery = false;
        power.power_saver = true;
        assert_eq!(power.slowdown(), BATTERY_SLOWDOWN);
        power.saver_enabled = false;
        assert_eq!(power.slowdown(), 1);
    }

    #[test]
    fn only_real_changes_notify() {
        let power = Mutex::new(PowerState {
            on_battery: false,
            power_saver: false,
            saver_enabled: true,
        });
        let changed = Notify::new();
        let fired = |changed: &Notify| changed.notified().now_or_never().is_some();
        update(&power, &changed, false);
        assert!(!fired(&changed));
        update(&power, &changed, true);
        assert!(lock(&power).on_battery);
        assert!(fired(&changed));
        update_profile(&power, &changed, "balanced");
        assert!(!fired(&changed));
        update_profile(&power, &changed, "power-saver");
        assert!(lock(&power).power_saver);
        assert!(fired(&changed));
    }
}
