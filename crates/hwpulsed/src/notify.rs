// SPDX-License-Identifier: GPL-3.0-or-later

//! Desktop notifications through `org.freedesktop.Notifications`.

use std::collections::HashMap;

use zbus::{Connection, Variant};

use crate::alerts::Notice;

/// The icon of HwPulse, which the daemon's package installs in the icon
/// theme: a notification shows it whether or not the app is installed.
const NOTIFICATION_ICON: &str = "io.github.NoeOnDev.HwPulse";

/// Sends notices, replacing the previous bubble of the same alert.
#[derive(Debug)]
pub(crate) struct Notifier {
    connection: Connection,
    /// Server id of the last notification of each alert key.
    sent: HashMap<String, u32>,
}

impl Notifier {
    pub(crate) fn new(connection: Connection) -> Self {
        Self {
            connection,
            sent: HashMap::new(),
        }
    }

    pub(crate) async fn send(&mut self, notice: &Notice) {
        let replaces = self.sent.get(&notice.key).copied().unwrap_or(0);
        let hints: HashMap<&str, Variant<'_>> = HashMap::from([
            ("desktop-entry", Variant::from("io.github.NoeOnDev.HwPulse")),
            // 1 normal, 2 critical (stays until dismissed).
            (
                "urgency",
                Variant::from(if notice.urgent { 2_u8 } else { 1_u8 }),
            ),
        ]);
        let reply = self
            .connection
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "Notify",
                &(
                    "HwPulse",
                    replaces,
                    NOTIFICATION_ICON,
                    notice.summary.as_str(),
                    notice.body.as_str(),
                    Vec::<&str>::new(),
                    hints,
                    -1_i32,
                ),
            )
            .await;
        match reply.and_then(|message| message.body().deserialize::<u32>()) {
            Ok(id) => {
                tracing::info!(alert = notice.key, "notification sent");
                self.sent.insert(notice.key.clone(), id);
            }
            Err(error) => tracing::warn!(%error, alert = notice.key, "cannot notify"),
        }
    }
}
