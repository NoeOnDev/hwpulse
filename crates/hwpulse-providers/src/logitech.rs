// SPDX-License-Identifier: GPL-3.0-or-later

//! Settings of Logitech devices connected over Bluetooth (DPI, `SmartShift`,
//! scrolling, haptics, backlight, Fn keys, Easy-Switch channels), read with
//! HID++ ([`crate::hidpp`]).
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

/// Bluetooth bus and Logitech vendor in a hidraw `HID_ID`.
const BLUETOOTH_LOGITECH: &str = "0005:0000046D:";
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

/// Logitech Bluetooth hidraw nodes: `(hidrawN, /dev/hidrawN)`.
fn logitech_nodes() -> Vec<(String, PathBuf)> {
    list_dir(std::path::Path::new("/sys/class/hidraw"), |n| {
        n.starts_with("hidraw")
    })
    .into_iter()
    .filter(|(_, dir)| {
        std::fs::read_to_string(dir.join("device/uevent")).is_ok_and(|uevent| {
            uevent.lines().any(|l| {
                l.strip_prefix("HID_ID=")
                    .is_some_and(|id| id.starts_with(BLUETOOTH_LOGITECH))
            })
        })
    })
    .map(|(name, _)| {
        let path = PathBuf::from("/dev").join(&name);
        (name, path)
    })
    .collect()
}

fn rescan(nodes: &mut BTreeMap<String, Node>) {
    let present = logitech_nodes();
    nodes.retain(|name, _| present.iter().any(|(n, _)| n == name));
    let now = Instant::now();
    for (name, path) in present {
        let attempts = match nodes.get(&name) {
            Some(Node::Read(_)) => continue,
            Some(Node::Pending(_, at)) if *at > now => continue,
            Some(Node::Pending(attempts, _)) => *attempts,
            None => 0,
        };
        if let Some(entries) = read_device(&path) {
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
fn read_device(path: &std::path::Path) -> Option<Vec<Entry>> {
    let mut device = Device::open(path).ok()?;
    let name = device.name()?;
    let id = sanitize_segment(&name);
    let p = Category::Peripherals;
    let mut list = Vec::new();
    let mut text = |field: &str, what: &str, value: String| {
        list.push(Entry::text(
            &["peripheral", &id, field],
            format!("{name}: {what}"),
            p,
            value,
        ));
    };

    if let Some(firmware) = device.firmware() {
        text("firmware", "firmware", firmware);
    }
    if let Some(dpi) = device
        .feature_call(feature::ADJUSTABLE_DPI, 2, &[0])
        .as_deref()
        .and_then(hidpp::parse_dpi)
    {
        text("dpi", "sensibilidad", format!("{dpi} DPI"));
    }
    if let Some(shift) = device
        .feature_call(feature::SMART_SHIFT_ENHANCED, 1, &[])
        .as_deref()
        .and_then(hidpp::describe_smart_shift)
    {
        text("smartshift", "rueda (SmartShift)", shift);
    }
    if let Some(wheel) = device
        .feature_call(feature::HIRES_WHEEL, 1, &[])
        .as_deref()
        .and_then(hidpp::describe_wheel)
    {
        text("scrolling", "desplazamiento", wheel);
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
        text("haptic", "respuesta háptica", value);
    }
    if let Some(light) = device
        .feature_call(feature::BACKLIGHT2, 0, &[])
        .as_deref()
        .and_then(hidpp::describe_backlight)
    {
        text("backlight", "retroiluminación", light);
    }
    let host = device
        .feature_call(feature::CHANGE_HOST, 0, &[])
        .as_deref()
        .and_then(hidpp::parse_host);
    if let Some((current, count)) = host {
        text(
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
            text("fn_keys", "teclas F1–F12", value.to_owned());
        }
    }
    if let Some(hosts) = device.host_names().filter(|h| !h.is_empty()) {
        let joined: Vec<String> = hosts
            .iter()
            .enumerate()
            .map(|(i, h)| format!("{}: {h}", i + 1))
            .collect();
        text("hosts", "equipos emparejados", joined.join(" · "));
    }
    Some(list)
}
