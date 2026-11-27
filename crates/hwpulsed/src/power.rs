// SPDX-License-Identifier: GPL-3.0-or-later

//! Battery saver: while the computer runs on battery, every read and
//! emission interval is doubled (ADR 0007).
//!
//! UPower's `OnBattery` property is followed through its change signal, so
//! nothing is polled. Without UPower the daemon assumes mains power.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::Notify;

use crate::service::lock;
use crate::state::BATTERY_SLOWDOWN;

/// Wait before looking for UPower again after it went away.
const RETRY: Duration = Duration::from_secs(300);

/// Power source and the user's choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PowerState {
    pub(crate) on_battery: bool,
    /// The user wants slower reads on battery (default: yes).
    pub(crate) saver_enabled: bool,
}

impl PowerState {
    pub(crate) fn saving(self) -> bool {
        self.on_battery && self.saver_enabled
    }

    /// The scheduler's interval multiplier.
    pub(crate) fn slowdown(self) -> u32 {
        if self.saving() { BATTERY_SLOWDOWN } else { 1 }
    }
}

/// Follows `OnBattery` forever; `changed` fires on every change.
pub(crate) async fn watch(power: Arc<Mutex<PowerState>>, changed: Arc<Notify>) {
    loop {
        if let Err(error) = follow(&power, &changed).await {
            tracing::info!(%error, "UPower unavailable; assuming mains power");
        }
        update(&power, &changed, false);
        tokio::time::sleep(RETRY).await;
    }
}

async fn follow(power: &Mutex<PowerState>, changed: &Notify) -> zbus::Result<()> {
    let connection = zbus::Connection::system().await?;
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

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;

    use super::*;

    #[test]
    fn saves_only_on_battery_when_enabled() {
        let mut power = PowerState {
            on_battery: false,
            saver_enabled: true,
        };
        assert_eq!(power.slowdown(), 1);
        power.on_battery = true;
        assert_eq!(power.slowdown(), BATTERY_SLOWDOWN);
        power.saver_enabled = false;
        assert_eq!(power.slowdown(), 1);
    }

    #[test]
    fn only_real_changes_notify() {
        let power = Mutex::new(PowerState {
            on_battery: false,
            saver_enabled: true,
        });
        let changed = Notify::new();
        let fired = |changed: &Notify| changed.notified().now_or_never().is_some();
        update(&power, &changed, false);
        assert!(!fired(&changed));
        update(&power, &changed, true);
        assert!(lock(&power).on_battery);
        assert!(fired(&changed));
    }
}
