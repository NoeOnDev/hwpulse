// SPDX-License-Identifier: GPL-3.0-or-later

//! Bluetooth adapters and paired devices from BlueZ, including the audio
//! profile and codec of connected headphones. Event-driven: BlueZ's own
//! signals trigger a refresh; devices are never queried directly.
//!
//! During a scan (the Bluetooth panel of Settings open) BlueZ sends a
//! stream of changes about nearby devices that are not ours: their signal
//! strength, their adverts. Only the changes HwPulse shows trigger a
//! refresh (ADR 0020): the properties it reads, of adapters, paired
//! devices and audio transports.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{FutureExt, StreamExt};
use hwpulse_core::{Category, Tier, Unit, sanitize_segment};
use hwpulse_i18n::{tr, trf};
use tokio::sync::Notify;
use zbus::fdo::ObjectManagerProxy;
use zbus::{MatchRule, MessageStream, OwnedVariant};

use crate::SystemBus;
use crate::snapshot::{Entry, Publisher, SnapshotProvider};

const RETRY: Duration = Duration::from_secs(60);
/// Signals come in bursts (RSSI, connection steps): wait for them to settle.
const SETTLE: Duration = Duration::from_millis(250);

type Properties = HashMap<String, OwnedVariant>;

/// Starts watching BlueZ.
pub(crate) fn spawn(changes: Arc<Notify>, bus: SystemBus) -> SnapshotProvider {
    SnapshotProvider::spawn("bluetooth", Tier::Event, changes, |publisher| async move {
        let mut logged = false;
        loop {
            if let Err(error) = follow(&publisher, &bus).await {
                let what = "BlueZ unavailable; Bluetooth metrics disabled for now";
                crate::log_unavailable(&mut logged, &error, what);
                publisher.unavailable();
            }
            tokio::time::sleep(RETRY).await;
        }
    })
}

async fn follow(publisher: &Publisher, bus: &SystemBus) -> zbus::Result<()> {
    let connection = bus.connection().await?;
    let manager = ObjectManagerProxy::builder(&connection)
        .destination("org.bluez")
        .path("/")
        .build()
        .await?;
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.bluez")
        .interface("org.freedesktop.DBus.Properties")
        .member("PropertiesChanged")
        .build()?;
    let mut properties = MessageStream::for_match_rule(rule, &connection, None).await?;
    let mut added = manager.receive_interfaces_added().await?;
    let mut removed = manager.receive_interfaces_removed().await?;
    loop {
        let objects: zbus::fdo::ManagedObjects =
            crate::call_no_start(manager.inner(), "GetManagedObjects", &()).await?;
        let objects: Vec<(String, HashMap<String, Properties>)> = objects
            .into_iter()
            .map(|(path, interfaces)| {
                let interfaces = interfaces
                    .into_iter()
                    .map(|(name, props)| (name.to_string(), props))
                    .collect();
                (path.to_string(), interfaces)
            })
            .collect();
        publisher.publish(entries(&objects));
        let shown = shown_paths(&objects);

        // Wait for a change HwPulse shows; the rest is ignored unread.
        loop {
            tokio::select! {
                Some(message) = properties.next() => {
                    if message.is_ok_and(|m| shows_change(&m, &shown)) {
                        break;
                    }
                }
                Some(signal) = added.next() => {
                    let relevant = signal.args().is_ok_and(|args| {
                        args.interfaces_and_properties.iter().any(|(name, props)| {
                            match name.as_str() {
                                ADAPTER | TRANSPORT => true,
                                DEVICE => props
                                    .get("Paired")
                                    .and_then(|v| bool::try_from(v).ok())
                                    .unwrap_or(false),
                                _ => false,
                            }
                        })
                    });
                    if relevant {
                        break;
                    }
                }
                Some(signal) = removed.next() => {
                    if signal
                        .args()
                        .is_ok_and(|args| shown.contains(args.object_path.as_str()))
                    {
                        break;
                    }
                }
                else => return Err(zbus::Error::Failure("BlueZ signal streams ended".into())),
            }
        }
        tokio::time::sleep(SETTLE).await;
        while properties.next().now_or_never().flatten().is_some() {}
        while added.next().now_or_never().flatten().is_some() {}
        while removed.next().now_or_never().flatten().is_some() {}
    }
}

const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const TRANSPORT: &str = "org.bluez.MediaTransport1";

/// The properties HwPulse reads, by interface.
fn shown_properties(interface: &str) -> &'static [&'static str] {
    match interface {
        ADAPTER => &["Alias", "Powered", "Discoverable"],
        DEVICE => &["Alias", "Icon", "Paired", "Connected", "Adapter"],
        TRANSPORT => &["Codec", "UUID", "Device"],
        _ => &[],
    }
}

/// Paths of the objects HwPulse shows: adapters, paired devices and audio
/// transports.
fn shown_paths(objects: &[(String, HashMap<String, Properties>)]) -> HashSet<String> {
    objects
        .iter()
        .filter(|(_, interfaces)| {
            interfaces.contains_key(ADAPTER)
                || interfaces.contains_key(TRANSPORT)
                || interfaces.get(DEVICE).is_some_and(|d| flag(d, "Paired"))
        })
        .map(|(path, _)| path.clone())
        .collect()
}

/// Whether a `PropertiesChanged` from BlueZ touches something shown: a
/// property HwPulse reads, of an object it shows, or a device becoming
/// paired. A nearby device's signal strength is not.
fn shows_change(message: &zbus::Message, shown: &HashSet<String>) -> bool {
    let Ok((interface, changed, invalidated)) =
        message
            .body()
            .deserialize::<(String, HashMap<String, OwnedVariant>, Vec<String>)>()
    else {
        return true; // cannot tell: refresh
    };
    let keys = shown_properties(&interface);
    let touches = changed
        .keys()
        .map(String::as_str)
        .chain(invalidated.iter().map(String::as_str))
        .any(|key| keys.contains(&key));
    if !touches {
        return false;
    }
    let path = message.header().path().map(|p| p.as_str().to_owned());
    path.is_some_and(|p| shown.contains(&p)) || changed.contains_key("Paired")
}

fn text<'a>(props: &'a Properties, key: &str) -> &'a str {
    props
        .get(key)
        .and_then(|v| <&str>::try_from(v).ok())
        .unwrap_or_default()
}

fn flag(props: &Properties, key: &str) -> bool {
    props
        .get(key)
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false)
}

fn path_of<'a>(props: &'a Properties, key: &str) -> Option<&'a str> {
    props
        .get(key)
        .and_then(|v| <&zbus::ObjectPath<'_>>::try_from(v).ok())
        .map(zbus::ObjectPath::as_str)
}

/// Noun for BlueZ's device `Icon`.
fn kind(icon: &str) -> Option<&'static str> {
    Some(match icon {
        "input-mouse" => tr("mouse"),
        "input-keyboard" => tr("keyboard"),
        "input-gaming" => tr("controller"),
        "input-tablet" => tr("tablet"),
        "audio-headset" | "audio-headphones" => tr("headphones"),
        "audio-card" => tr("speaker"),
        "phone" => tr("phone"),
        "computer" => tr("computer"),
        _ => return None,
    })
}

/// A2DP codec ids (Bluetooth assigned numbers).
fn codec_name(codec: u8) -> String {
    match codec {
        0x00 => "SBC".to_owned(),
        0x01 => "MP3".to_owned(),
        0x02 => "AAC".to_owned(),
        0x04 => "ATRAC".to_owned(),
        0x06 => "LC3 (LE Audio)".to_owned(),
        0xFF => tr("Proprietary (aptX, LDAC…)").to_owned(),
        other => trf("Codec {}", &[&format!("{other:#04x}")]),
    }
}

fn profile_name(uuid: &str) -> &'static str {
    match uuid
        .get(4..8)
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "110a" | "110b" => tr("A2DP (high-quality audio)"),
        "111e" | "111f" | "1108" | "1112" => tr("HFP/HSP (calls, low quality)"),
        _ => "LE Audio",
    }
}

/// Every adapter and paired device, sorted by object path.
fn entries(objects: &[(String, HashMap<String, Properties>)]) -> Vec<Entry> {
    let p = Category::Peripherals;
    let mut sorted: Vec<&(String, HashMap<String, Properties>)> = objects.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));

    // Device path → (codec, profile) of its active audio transport.
    let transports: HashMap<&str, (u8, &str)> = sorted
        .iter()
        .filter_map(|(_, interfaces)| {
            let t = interfaces.get("org.bluez.MediaTransport1")?;
            let codec = t.get("Codec").and_then(|v| u8::try_from(v).ok())?;
            Some((path_of(t, "Device")?, (codec, text(t, "UUID"))))
        })
        .collect();

    let mut list = Vec::new();
    for (path, interfaces) in &sorted {
        let Some(adapter) = interfaces.get("org.bluez.Adapter1") else {
            continue;
        };
        let id = path.rsplit('/').next().unwrap_or("hci0");
        let name = text(adapter, "Alias");
        let connected = sorted
            .iter()
            .filter_map(|(_, i)| i.get("org.bluez.Device1"))
            .filter(|d| path_of(d, "Adapter") == Some(path.as_str()) && flag(d, "Connected"))
            .count();
        let on = if flag(adapter, "Powered") {
            tr("On")
        } else {
            tr("Off")
        };
        list.push(Entry::text(
            &["bluetooth", id, "powered"],
            format!("Bluetooth ({name})"),
            p,
            on,
        ));
        let visible = if flag(adapter, "Discoverable") {
            tr("Visible")
        } else {
            tr("Hidden")
        };
        list.push(Entry::text(
            &["bluetooth", id, "discoverable"],
            tr("Adapter visibility"),
            p,
            visible,
        ));
        list.push(Entry::number(
            &["bluetooth", id, "connected"],
            tr("Connected devices"),
            Unit::Count,
            p,
            connected as f64,
        ));
    }

    list.extend(device_entries(&sorted, &transports));
    list
}

/// One entry per paired device; audio devices also get codec and profile.
fn device_entries(
    sorted: &[&(String, HashMap<String, Properties>)],
    transports: &HashMap<&str, (u8, &str)>,
) -> Vec<Entry> {
    let p = Category::Peripherals;
    let mut list = Vec::new();
    let mut used: Vec<String> = Vec::new();
    for (path, interfaces) in sorted {
        let Some(device) = interfaces.get("org.bluez.Device1") else {
            continue;
        };
        if !flag(device, "Paired") {
            continue; // nearby devices seen while scanning are not ours
        }
        let alias = text(device, "Alias");
        let icon = text(device, "Icon");
        let mut id = sanitize_segment(alias);
        let count = used.iter().filter(|u| **u == id).count();
        used.push(id.clone());
        if count > 0 {
            id = format!("{id}_{}", count + 1);
        }
        let title = match kind(icon) {
            Some(kind) => format!("{alias} ({kind})"),
            None => alias.to_owned(),
        };
        let state = if flag(device, "Connected") {
            tr("Connected")
        } else {
            tr("Paired, not connected")
        };
        list.push(Entry::text(
            &["bluetooth", "device", &id, "state"],
            title.clone(),
            p,
            state,
        ));
        if icon.starts_with("audio") {
            let transport = transports.get(path.as_str());
            let mut codec = Entry::text(
                &["bluetooth", "device", &id, "codec"],
                trf("{}: codec", &[&title]),
                p,
                "",
            );
            let mut profile = Entry::text(
                &["bluetooth", "device", &id, "profile"],
                trf("{}: profile", &[&title]),
                p,
                "",
            );
            codec.value = transport.map(|(c, _)| hwpulse_core::Value::Text(codec_name(*c).into()));
            profile.value =
                transport.map(|(_, uuid)| hwpulse_core::Value::Text(profile_name(uuid).into()));
            list.push(codec);
            list.push(profile);
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use zbus::{OwnedObjectPath, OwnedVariant, Str};

    use super::*;

    fn props(pairs: &[(&str, OwnedVariant)]) -> Properties {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }

    fn s(text: &str) -> OwnedVariant {
        OwnedVariant::from(Str::from(text.to_owned()))
    }

    fn path(p: &str) -> OwnedVariant {
        OwnedVariant::try_from(zbus::Variant::from(zbus::ObjectPath::try_from(p).unwrap())).unwrap()
    }

    fn objects() -> Vec<(String, HashMap<String, Properties>)> {
        let adapter = props(&[
            ("Alias", s("laptop")),
            ("Powered", true.into()),
            ("Discoverable", false.into()),
        ]);
        let headphones = props(&[
            ("Alias", s("Crusher ANC 2")),
            ("Icon", s("audio-headset")),
            ("Paired", true.into()),
            ("Connected", true.into()),
            ("Adapter", path("/org/bluez/hci0")),
        ]);
        let mouse = props(&[
            ("Alias", s("MX Master 4")),
            ("Icon", s("input-mouse")),
            ("Paired", true.into()),
            ("Connected", false.into()),
            ("Adapter", path("/org/bluez/hci0")),
        ]);
        let stranger = props(&[("Alias", s("Vecino TV")), ("Paired", false.into())]);
        let transport = props(&[
            ("Device", path("/org/bluez/hci0/dev_8C_0D")),
            ("Codec", 0_u8.into()),
            ("UUID", s("0000110b-0000-1000-8000-00805f9b34fb")),
        ]);
        let _ = OwnedObjectPath::try_from("/").unwrap();
        vec![
            (
                "/org/bluez/hci0".into(),
                HashMap::from([("org.bluez.Adapter1".into(), adapter)]),
            ),
            (
                "/org/bluez/hci0/dev_8C_0D".into(),
                HashMap::from([("org.bluez.Device1".into(), headphones)]),
            ),
            (
                "/org/bluez/hci0/dev_D5_D6".into(),
                HashMap::from([("org.bluez.Device1".into(), mouse)]),
            ),
            (
                "/org/bluez/hci0/dev_AA_BB".into(),
                HashMap::from([("org.bluez.Device1".into(), stranger)]),
            ),
            (
                "/org/bluez/hci0/dev_8C_0D/sep1/fd0".into(),
                HashMap::from([("org.bluez.MediaTransport1".into(), transport)]),
            ),
        ]
    }

    fn value(list: &[Entry], id: &str) -> Option<String> {
        list.iter()
            .find(|e| e.segments.join(".") == id)
            .and_then(|e| e.value.as_ref())
            .map(ToString::to_string)
    }

    #[test]
    fn adapters_devices_and_codecs() {
        let list = entries(&objects());
        assert_eq!(
            value(&list, "bluetooth.hci0.powered").as_deref(),
            Some("On")
        );
        assert_eq!(
            value(&list, "bluetooth.hci0.connected").as_deref(),
            Some("1")
        );
        assert_eq!(
            value(&list, "bluetooth.device.crusher_anc_2.state").as_deref(),
            Some("Connected")
        );
        assert_eq!(
            value(&list, "bluetooth.device.crusher_anc_2.codec").as_deref(),
            Some("SBC")
        );
        assert_eq!(
            value(&list, "bluetooth.device.crusher_anc_2.profile").as_deref(),
            Some("A2DP (high-quality audio)")
        );
        assert_eq!(
            value(&list, "bluetooth.device.mx_master_4.state").as_deref(),
            Some("Paired, not connected")
        );
        assert!(
            !list.iter().any(|e| e.label.contains("Vecino")),
            "unpaired devices are skipped"
        );
        let mouse = list
            .iter()
            .find(|e| e.segments.join(".") == "bluetooth.device.mx_master_4.state")
            .unwrap();
        assert_eq!(mouse.label, "MX Master 4 (mouse)");
    }

    fn change(path: &str, interface: &str, key: &str) -> zbus::Message {
        let value = OwnedVariant::try_from(zbus::Variant::from(true)).unwrap();
        let changed: HashMap<String, OwnedVariant> = HashMap::from([(key.to_owned(), value)]);
        zbus::Message::signal(path, "org.freedesktop.DBus.Properties", "PropertiesChanged")
            .build(&(interface, changed, Vec::<String>::new()))
            .unwrap()
    }

    #[test]
    fn only_shown_changes_refresh() {
        let mouse = "/org/bluez/hci0/dev_AA_BB";
        let shown = HashSet::from([mouse.to_owned()]);
        // A paired device connects: refresh.
        assert!(shows_change(&change(mouse, DEVICE, "Connected"), &shown));
        // Its signal strength, or a nearby stranger's: nothing to do.
        assert!(!shows_change(&change(mouse, DEVICE, "RSSI"), &shown));
        let stranger = "/org/bluez/hci0/dev_CC_DD";
        assert!(!shows_change(
            &change(stranger, DEVICE, "Connected"),
            &shown
        ));
        // A stranger becoming paired is news.
        assert!(shows_change(&change(stranger, DEVICE, "Paired"), &shown));
    }
}
