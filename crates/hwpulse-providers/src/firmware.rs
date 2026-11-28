// SPDX-License-Identifier: GPL-3.0-or-later

//! Firmware versions (BIOS, SSD, CPU microcode, TPM, Secure Boot databases)
//! from fwupd, read once at start-up and again when fwupd reports a change.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use hwpulse_core::{Category, Tier, sanitize_segment};
use tokio::sync::Notify;
use zbus::{MatchRule, MessageStream, OwnedVariant};

use crate::SystemBus;
use crate::snapshot::{Entry, Publisher, SnapshotProvider};

const RETRY: Duration = Duration::from_secs(300);

pub(crate) fn spawn(changes: Arc<Notify>, bus: SystemBus) -> SnapshotProvider {
    SnapshotProvider::spawn("firmware", Tier::Event, changes, |publisher| async move {
        let mut logged = false;
        loop {
            if let Err(error) = follow(&publisher, &bus).await {
                let what = "fwupd unavailable; firmware versions disabled for now";
                crate::log_unavailable(&mut logged, &error, what);
                publisher.unavailable();
            }
            tokio::time::sleep(RETRY).await;
        }
    })
}

async fn follow(publisher: &Publisher, bus: &SystemBus) -> zbus::Result<()> {
    let connection = bus.connection().await?;
    let fwupd = zbus::Proxy::new(
        &connection,
        "org.freedesktop.fwupd",
        "/",
        "org.freedesktop.fwupd",
    )
    .await?;
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.freedesktop.fwupd")
        .interface("org.freedesktop.fwupd")
        .build()?;
    let mut signals = MessageStream::for_match_rule(rule, &connection, None).await?;
    loop {
        let devices: Vec<HashMap<String, OwnedVariant>> =
            crate::call_no_start(&fwupd, "GetDevices", &()).await?;
        publisher.publish(entries(&devices));
        // DeviceAdded/Removed/Changed: firmware updated or device plugged.
        if signals.next().await.is_none() {
            return Err(zbus::Error::Failure("fwupd signal stream ended".into()));
        }
    }
}

fn entries(devices: &[HashMap<String, OwnedVariant>]) -> Vec<Entry> {
    let text = |device: &HashMap<String, OwnedVariant>, key: &str| {
        device
            .get(key)
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let mut rows: Vec<(String, String)> = devices
        .iter()
        .filter_map(|device| {
            let name = text(device, "Name");
            let version = text(device, "Version");
            if name.is_empty() || version.is_empty() {
                return None;
            }
            let vendor = text(device, "Vendor");
            let value = if vendor.is_empty() {
                version
            } else {
                format!("{version} · {vendor}")
            };
            Some((name, value))
        })
        .collect();
    rows.sort();
    let mut used: Vec<String> = Vec::new();
    rows.into_iter()
        .map(|(name, value)| {
            let mut id = sanitize_segment(&name);
            let count = used.iter().filter(|u| **u == id).count();
            used.push(id.clone());
            if count > 0 {
                id = format!("{id}_{}", count + 1);
            }
            Entry::text(&["firmware", &id], name, Category::System, value)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use zbus::Str;

    use super::*;

    fn device(name: &str, version: &str, vendor: &str) -> HashMap<String, OwnedVariant> {
        [("Name", name), ("Version", version), ("Vendor", vendor)]
            .into_iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| (k.to_owned(), OwnedVariant::from(Str::from(v.to_owned()))))
            .collect()
    }

    #[test]
    fn lists_versions_sorted_by_name() {
        let list = entries(&[
            device("System Firmware", "254803968", "HP"),
            device("SFYRS1000G", "EIFK31.6", "Kingston"),
            device("Hub", "93.91", "Genesys Logic, Inc."),
            device("Hub", "93.91", "Genesys Logic, Inc."),
            device("No version", "", "Nobody"),
        ]);
        let ids: Vec<String> = list.iter().map(|e| e.segments.join(".")).collect();
        assert_eq!(
            ids,
            [
                "firmware.hub",
                "firmware.hub_2",
                "firmware.sfyrs1000g",
                "firmware.system_firmware"
            ]
        );
        assert_eq!(
            list[2].value,
            Some(hwpulse_core::Value::Text("EIFK31.6 · Kingston".into()))
        );
    }
}
