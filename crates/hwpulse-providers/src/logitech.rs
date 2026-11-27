// SPDX-License-Identifier: GPL-3.0-or-later

//! Settings of Logitech devices connected over Bluetooth or through a USB
//! receiver (Unifying, Bolt, Lightspeed): DPI, report rate, onboard
//! profiles, `SmartShift`, scrolling, haptics, backlight, Fn keys and
//! Easy-Switch channels, read with HID++ ([`crate::hidpp`]).
//!
//! Talking to a wireless device costs it battery, so each device is read
//! once when it connects (udev `hidraw` event), never periodically. A device
//! asleep at that moment simply does not answer; it is retried a few times
//! with growing delays. Nothing is ever written to the device.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hwpulse_core::{Category, Tier, sanitize_segment};
use tokio::sync::Notify;

use crate::hidpp::{self, Device, feature};
use crate::snapshot::{Entry, Publisher, SnapshotProvider};
use crate::sysfs::list_dir;

/// Kernel driver of Logitech devices behind a receiver (the receivers
/// themselves use `logitech-djreceiver`). Over Bluetooth the driver varies
/// (`hid-vivaldi` for the MX Keys Mini), so those are recognised by bus.
const HIDPP_DRIVER: &str = "logitech-hidpp-device";
/// Bus and vendor prefixes of a HID device name (`0005:046D:B042.0009`).
const BLUETOOTH_LOGITECH: &str = "0005:046D:";
const LOGITECH: &str = ":046D:";
/// A freshly connected device needs a moment before it answers HID++.
const SETTLE: Duration = Duration::from_millis(1500);
/// Delays between attempts for a device that did not answer.
const RETRIES: [Duration; 3] = [
    Duration::from_mins(1),
    Duration::from_mins(5),
    Duration::from_mins(15),
];

pub(crate) fn spawn(changes: Arc<Notify>) -> SnapshotProvider {
    let (provider, publisher) = SnapshotProvider::detached("logitech", Tier::Event, changes);
    let spawned = std::thread::Builder::new()
        .name("hwpulse-logitech".into())
        .spawn(move || run(&publisher));
    if let Err(error) = spawned {
        tracing::warn!(%error, "cannot start the Logitech watcher");
    }
    provider
}

/// State of one hidraw node.
#[derive(Debug)]
enum Node {
    Read(Vec<Entry>),
    /// No answer yet: attempts made, and when to try again.
    Pending(usize, Instant),
}

fn run(publisher: &Publisher) {
    let monitor = udev::MonitorBuilder::new()
        .and_then(|b| b.match_subsystem("hidraw"))
        .and_then(udev::MonitorBuilder::listen);
    let monitor = match monitor {
        Ok(monitor) => Some(monitor),
        Err(error) => {
            tracing::warn!(%error, "cannot watch hidraw devices; Logitech devices are read once");
            None
        }
    };
    let mut nodes: BTreeMap<String, Node> = BTreeMap::new();
    loop {
        rescan(&mut nodes);
        publisher.publish(
            nodes
                .values()
                .flat_map(|n| {
                    if let Node::Read(e) = n {
                        e.clone()
                    } else {
                        Vec::new()
                    }
                })
                .collect(),
        );

        let Some(monitor) = &monitor else { return };
        let next_retry = nodes
            .values()
            .filter_map(|n| {
                if let Node::Pending(_, at) = n {
                    Some(*at)
                } else {
                    None
                }
            })
            .min();
        let timeout = next_retry
            .map(|at| at.saturating_duration_since(Instant::now()))
            .and_then(|left| rustix::event::Timespec::try_from(left).ok());
        let mut fds = [rustix::event::PollFd::new(
            monitor,
            rustix::event::PollFlags::IN,
        )];
        if rustix::event::poll(&mut fds, timeout.as_ref()).unwrap_or(0) > 0 {
            std::thread::sleep(SETTLE);
            for _ in monitor.iter() {} // drain the burst; rescan looks at sysfs
        }
    }
}

/// Logitech HID++ device nodes: `(hidrawN, /dev/hidrawN, connection)`.
fn logitech_nodes() -> Vec<(String, PathBuf, String)> {
    list_dir(std::path::Path::new("/sys/class/hidraw"), |n| {
        n.starts_with("hidraw")
    })
    .into_iter()
    .filter_map(|(name, dir)| {
        let device = dir.join("device");
        let real = std::fs::canonicalize(&device).ok()?;
        let hid_name = real.file_name()?.to_str()?.to_ascii_uppercase();
        let driver = std::fs::read_link(device.join("driver")).ok()?;
        let hidpp = driver.file_name()?.to_str()? == HIDPP_DRIVER;
        let wanted =
            hid_name.starts_with(BLUETOOTH_LOGITECH) || (hidpp && hid_name.contains(LOGITECH));
        if !wanted {
            return None;
        }
        // Behind a receiver, the parent HID device is the receiver itself
        // (`0003:046D:C53F.0007`).
        let parent = real.parent()?.file_name()?.to_str()?.to_owned();
        let bus = hid_name.split(':').next()?.to_owned();
        let path = PathBuf::from("/dev").join(&name);
        Some((name, path, connection_text(&bus, &parent)))
    })
    .collect()
}

/// "Bluetooth", or the receiver type from its USB product id.
fn connection_text(bus: &str, parent: &str) -> String {
    if bus == "0005" {
        return "Bluetooth".to_owned();
    }
    let product = parent
        .strip_prefix("0003:046D:")
        .and_then(|rest| rest.split('.').next())
        .unwrap_or_default()
        .to_ascii_uppercase();
    let kind = match product.as_str() {
        "C52B" | "C532" => "Unifying",
        "C548" => "Bolt",
        "C539" | "C53A" | "C53D" | "C53F" | "C541" | "C545" | "C547" | "C54D" => "Lightspeed",
        "C52F" | "C531" | "C534" | "C542" => "Nano",
        _ => return "Receptor USB de Logitech".to_owned(),
    };
    format!("Receptor {kind} (USB)")
}

fn rescan(nodes: &mut BTreeMap<String, Node>) {
    let present = logitech_nodes();
    nodes.retain(|name, _| present.iter().any(|(n, ..)| n == name));
    let now = Instant::now();
    for (name, path, connection) in present {
        let attempts = match nodes.get(&name) {
            Some(Node::Read(_)) => continue,
            Some(Node::Pending(_, at)) if *at > now => continue,
            Some(Node::Pending(attempts, _)) => *attempts,
            None => 0,
        };
        if let Some(entries) = read_device(&path, &connection) {
            tracing::info!(node = name, metrics = entries.len(), "Logitech device read");
            nodes.insert(name, Node::Read(entries));
        } else {
            let delay = RETRIES.get(attempts).copied();
            tracing::debug!(node = name, attempts, "Logitech device did not answer");
            match delay {
                Some(delay) => nodes.insert(name, Node::Pending(attempts + 1, now + delay)),
                // Give up until it reconnects (a new hidraw node).
                None => nodes.insert(name, Node::Read(Vec::new())),
            };
        }
    }
}

/// Reads everything HwPulse shows about one device; `None` if it does not
/// answer at all (asleep, or not a HID++ device).
fn read_device(path: &std::path::Path, connection: &str) -> Option<Vec<Entry>> {
    let mut device = Device::open(path).ok()?;
    let name = device.name()?;
    let mut sink = Sink {
        id: sanitize_segment(&name),
        name,
        list: Vec::new(),
    };
    sink.text("connection", "conexión", connection.to_owned());
    if let Some(firmware) = device.firmware() {
        sink.text("firmware", "firmware", firmware);
    }
    read_pointer(&mut device, &mut sink);
    read_keyboard(&mut device, &mut sink);
    Some(sink.list)
}

/// Collects the text entries of one device.
struct Sink {
    id: String,
    name: String,
    list: Vec<Entry>,
}

impl Sink {
    fn text(&mut self, field: &str, what: &str, value: String) {
        self.list.push(Entry::text(
            &["peripheral", &self.id, field],
            format!("{}: {what}", self.name),
            Category::Peripherals,
            value,
        ));
    }
}

/// Mouse settings: DPI, report rate, onboard profiles, wheel, haptics.
fn read_pointer(device: &mut Device, sink: &mut Sink) {
    if let Some(dpi) = device
        .feature_call(feature::ADJUSTABLE_DPI, 2, &[0])
        .as_deref()
        .and_then(hidpp::parse_dpi)
    {
        sink.text("dpi", "sensibilidad", format!("{dpi} DPI"));
    }
    if let Some(hz) = device
        .feature_call(feature::REPORT_RATE, 1, &[])
        .as_deref()
        .and_then(hidpp::parse_report_rate)
    {
        sink.text("report_rate", "tasa de sondeo", format!("{hz} Hz"));
    }
    if let Some(index) = device.feature(feature::ONBOARD_PROFILES)
        && let Some(mode) = device.call(index, 2, &[])
    {
        let profile = device.call(index, 4, &[]);
        if let Some(state) = hidpp::describe_onboard(&mode, profile.as_deref()) {
            sink.text("onboard_profiles", "perfiles internos", state);
        }
    }
    if let Some(shift) = device
        .feature_call(feature::SMART_SHIFT_ENHANCED, 1, &[])
        .as_deref()
        .and_then(hidpp::describe_smart_shift)
    {
        sink.text("smartshift", "rueda (SmartShift)", shift);
    }
    if let Some(wheel) = device
        .feature_call(feature::HIRES_WHEEL, 1, &[])
        .as_deref()
        .and_then(hidpp::describe_wheel)
    {
        sink.text("scrolling", "desplazamiento", wheel);
    }
    if let Some(haptic) = device
        .feature_call(feature::HAPTIC, 1, &[])
        .as_deref()
        .and_then(hidpp::parse_haptic)
    {
        let value = if haptic == 0 {
            "Desactivada".to_owned()
        } else {
            format!("{haptic} %")
        };
        sink.text("haptic", "respuesta háptica", value);
    }
}

/// Keyboard and multi-host settings: backlight, Easy-Switch, Fn keys.
fn read_keyboard(device: &mut Device, sink: &mut Sink) {
    if let Some(light) = device
        .feature_call(feature::BACKLIGHT2, 0, &[])
        .as_deref()
        .and_then(hidpp::describe_backlight)
    {
        sink.text("backlight", "retroiluminación", light);
    }
    let host = device
        .feature_call(feature::CHANGE_HOST, 0, &[])
        .as_deref()
        .and_then(hidpp::parse_host);
    if let Some((current, count)) = host {
        sink.text(
            "channel",
            "canal Easy-Switch",
            format!("{current} de {count}"),
        );
        // The Fn setting is stored per host channel.
        if let Some(reply) = device.feature_call(feature::FN_INVERSION, 0, &[current - 1])
            && let Some(inverted) = reply.get(1)
        {
            let value = if *inverted == 1 {
                "Funciones especiales (Fn para F1–F12)"
            } else {
                "F1–F12 (Fn para funciones especiales)"
            };
            sink.text("fn_keys", "teclas F1–F12", value.to_owned());
        }
    }
    if let Some(hosts) = device.host_names().filter(|h| !h.is_empty()) {
        let joined: Vec<String> = hosts
            .iter()
            .enumerate()
            .map(|(i, h)| format!("{}: {h}", i + 1))
            .collect();
        sink.text("hosts", "equipos emparejados", joined.join(" · "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_connection() {
        assert_eq!(connection_text("0005", "hci0"), "Bluetooth");
        assert_eq!(
            connection_text("0003", "0003:046D:C53F.0007"),
            "Receptor Lightspeed (USB)"
        );
        assert_eq!(
            connection_text("0003", "0003:046D:C548.0002"),
            "Receptor Bolt (USB)"
        );
        assert_eq!(
            connection_text("0003", "0003:046D:C52B.0001"),
            "Receptor Unifying (USB)"
        );
        assert_eq!(
            connection_text("0003", "0003:046D:C999.0001"),
            "Receptor USB de Logitech"
        );
    }
}
