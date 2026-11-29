// SPDX-License-Identifier: GPL-3.0-or-later

//! Settings of Logitech devices connected over Bluetooth or through a USB
//! receiver (Unifying, Bolt, Lightspeed): DPI, report rate, onboard
//! profiles, `SmartShift`, scrolling, haptics, backlight, Fn keys and
//! Easy-Switch channels, read with HID++ ([`crate::hidpp`]).
//!
//! Talking to a wireless device costs it battery, so each device is read
//! once when it connects (udev `hidraw` event), never periodically. A device
//! asleep at that moment simply does not answer; it is retried a few times
//! with growing delays, and once more when its battery appears or changes
//! (the receiver saw it come online). Settings are written only when the
//! user changes one through [`LogitechControl`] (ADR 0011), and never to a
//! value the device already has.
//!
//! Nodes are known by their HID instance (`0005:046D:B042.0009`), which the
//! kernel never reuses, not by their `hidrawN` name, which it does: after a
//! resume, two devices can swap names, and a setting meant for one would
//! reach the other.
//!
//! One thread owns every hidraw node: it waits on the udev monitor and on an
//! `eventfd` that wakes it for commands, so reads and writes never overlap.

use std::collections::BTreeMap;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hwpulse_core::{Category, Tier, sanitize_segment};
use hwpulse_i18n::{tr, trc, trf};
use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec};
use tokio::sync::{Notify, oneshot};

use crate::hidpp::{self, Device, feature};
use crate::logitech_settings::{self, Setting, SettingError};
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

/// Lists and changes the settings of the Logitech devices. Cheap to clone.
#[derive(Debug, Clone)]
pub struct LogitechControl {
    settings: Arc<Mutex<Vec<Setting>>>,
    commands: Sender<Command>,
    wake: Arc<OwnedFd>,
}

#[derive(Debug)]
struct Command {
    device: String,
    key: String,
    value: String,
    reply: oneshot::Sender<Result<(), SettingError>>,
}

impl LogitechControl {
    /// Every changeable setting of the connected devices.
    pub fn settings(&self) -> Vec<Setting> {
        self.settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Changes one setting; returns once the device confirmed it.
    pub async fn set(&self, device: &str, key: &str, value: &str) -> Result<(), SettingError> {
        let (reply, answer) = oneshot::channel();
        let command = Command {
            device: device.to_owned(),
            key: key.to_owned(),
            value: value.to_owned(),
            reply,
        };
        self.commands
            .send(command)
            .map_err(|_| SettingError::Unavailable)?;
        rustix::io::write(&*self.wake, &1_u64.to_ne_bytes())
            .map_err(|_| SettingError::Unavailable)?;
        answer.await.map_err(|_| SettingError::Unavailable)?
    }
}

pub(crate) fn spawn(changes: Arc<Notify>) -> (SnapshotProvider, Option<LogitechControl>) {
    let (provider, publisher) = SnapshotProvider::detached("logitech", Tier::Event, changes);
    let wake = match rustix::event::eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK) {
        Ok(fd) => Arc::new(fd),
        Err(error) => {
            tracing::warn!(%error, "cannot create the Logitech command channel");
            publisher.unavailable();
            return (provider, None);
        }
    };
    let (commands, inbox) = std::sync::mpsc::channel();
    let control = LogitechControl {
        settings: Arc::new(Mutex::new(Vec::new())),
        commands,
        wake: Arc::clone(&wake),
    };
    let mut watcher = Watcher {
        publisher,
        settings: Arc::clone(&control.settings),
        nodes: BTreeMap::new(),
    };
    let spawned = std::thread::Builder::new()
        .name("hwpulse-logitech".into())
        .spawn(move || watcher.run(&wake, &inbox));
    match spawned {
        Ok(_) => (provider, Some(control)),
        Err(error) => {
            tracing::warn!(%error, "cannot start the Logitech watcher");
            (provider, None)
        }
    }
}

/// State of one hidraw node.
#[derive(Debug)]
enum Node {
    Read {
        path: PathBuf,
        connection: String,
        entries: Vec<Entry>,
        settings: Vec<Setting>,
    },
    /// No answer yet: attempts made, and when to try again.
    Pending(usize, Instant),
    /// Gave up until it reconnects (a new hidraw node).
    Silent,
}

struct Watcher {
    publisher: Publisher,
    settings: Arc<Mutex<Vec<Setting>>>,
    nodes: BTreeMap<String, Node>,
}

impl Watcher {
    fn run(&mut self, wake: &OwnedFd, inbox: &Receiver<Command>) {
        // hidraw: devices connecting. power_supply: a battery of a device
        // behind a receiver appears when the device comes online, with no
        // hidraw event (its node stays while it is off).
        let monitor = udev::MonitorBuilder::new()
            .and_then(|b| b.match_subsystem("hidraw"))
            .and_then(|b| b.match_subsystem("power_supply"))
            .and_then(udev::MonitorBuilder::listen);
        let monitor = match monitor {
            Ok(monitor) => Some(monitor),
            Err(error) => {
                tracing::warn!(%error, "cannot watch hidraw devices; Logitech devices are read once");
                None
            }
        };
        let mut rescan = true;
        loop {
            if rescan {
                self.rescan();
                self.publish();
            }
            let timeout = self
                .next_retry()
                .map(|at| at.saturating_duration_since(Instant::now()))
                .and_then(|left| Timespec::try_from(left).ok());
            let mut fds = vec![PollFd::new(wake, PollFlags::IN)];
            if let Some(monitor) = &monitor {
                fds.push(PollFd::new(monitor, PollFlags::IN));
            }
            let ready = rustix::event::poll(&mut fds, timeout.as_ref()).unwrap_or(0);
            let woken = fds[0].revents().contains(PollFlags::IN);
            let plugged = fds
                .get(1)
                .is_some_and(|fd| fd.revents().contains(PollFlags::IN));
            drop(fds);
            // A timeout means a retry is due.
            rescan = ready == 0;
            if woken {
                let mut counter = [0_u8; 8];
                let _ = rustix::io::read(wake, &mut counter);
                while let Ok(command) = inbox.try_recv() {
                    let result = self.apply(&command);
                    let _ = command.reply.send(result);
                }
            }
            if plugged && let Some(monitor) = &monitor {
                let mut connected = self.take_events(monitor);
                if connected {
                    // Drain the burst; rescan looks at sysfs.
                    std::thread::sleep(SETTLE);
                    self.take_events(monitor);
                }
                connected |= self
                    .nodes
                    .values()
                    .any(|n| matches!(n, Node::Pending(_, at) if *at <= Instant::now()));
                rescan |= connected;
            }
        }
    }

    fn next_retry(&self) -> Option<Instant> {
        self.nodes
            .values()
            .filter_map(|n| match n {
                Node::Pending(_, at) => Some(*at),
                _ => None,
            })
            .min()
    }

    fn publish(&self) {
        let mut entries = Vec::new();
        let mut settings = Vec::new();
        for node in self.nodes.values() {
            if let Node::Read {
                entries: e,
                settings: s,
                ..
            } = node
            {
                entries.extend(e.iter().cloned());
                settings.extend(s.iter().cloned());
            }
        }
        *self.settings.lock().unwrap_or_else(PoisonError::into_inner) = settings;
        self.publisher.publish(entries);
    }

    fn rescan(&mut self) {
        let present = logitech_nodes();
        self.nodes
            .retain(|name, _| present.iter().any(|(n, ..)| n == name));
        let now = Instant::now();
        for (name, path, connection) in present {
            let attempts = match self.nodes.get(&name) {
                Some(Node::Read { .. } | Node::Silent) => continue,
                Some(Node::Pending(_, at)) if *at > now => continue,
                Some(Node::Pending(attempts, _)) => *attempts,
                None => 0,
            };
            let read = Device::open(&path)
                .ok()
                .and_then(|mut device| read_device(&mut device, &connection));
            if let Some((entries, settings)) = read {
                tracing::info!(
                    node = name,
                    metrics = entries.len(),
                    settings = settings.len(),
                    "Logitech device read"
                );
                self.nodes.insert(
                    name,
                    Node::Read {
                        path,
                        connection,
                        entries,
                        settings,
                    },
                );
            } else {
                tracing::debug!(node = name, attempts, "Logitech device did not answer");
                let node = match RETRIES.get(attempts) {
                    Some(delay) => Node::Pending(attempts + 1, now + *delay),
                    None => Node::Silent,
                };
                self.nodes.insert(name, node);
            }
        }
    }

    /// Changes a setting, then reads the device again and publishes.
    fn apply(&mut self, command: &Command) -> Result<(), SettingError> {
        // The caller gave up waiting (the D-Bus call timed out): a change
        // it no longer expects must not happen behind its back.
        if command.reply.is_closed() {
            return Err(SettingError::Unavailable);
        }
        let found = self.nodes.iter().find_map(|(instance, node)| match node {
            Node::Read {
                path,
                connection,
                settings,
                ..
            } if settings.first().is_some_and(|s| s.device == command.device) => {
                let setting = settings.iter().find(|s| s.key == command.key).cloned();
                Some((instance.clone(), path.clone(), connection.clone(), setting))
            }
            _ => None,
        });
        let Some((instance, path, connection, setting)) = found else {
            return Err(SettingError::UnknownDevice(command.device.clone()));
        };
        let setting = setting.ok_or_else(|| {
            SettingError::UnknownSetting(command.device.clone(), command.key.clone())
        })?;
        // Each write wakes a wireless device and costs it battery.
        if setting.value == command.value {
            return Ok(());
        }
        // The node must still be that device: hidraw names are reused.
        if instance_of(&path).as_deref() != Some(instance.as_str()) {
            return Err(SettingError::UnknownDevice(command.device.clone()));
        }
        let mut device = Device::open(&path).map_err(|_| SettingError::NoAnswer)?;
        let result = logitech_settings::apply(&mut device, &setting, &command.value);
        tracing::info!(
            device = command.device,
            setting = command.key,
            value = command.value,
            ok = result.is_ok(),
            "Logitech setting change"
        );
        // Re-read even after a failure: show what the device really has.
        // The same session knows the feature indices already.
        if let Some((entries, settings)) = read_device(&mut device, &connection) {
            self.nodes.insert(
                instance,
                Node::Read {
                    path,
                    connection,
                    entries,
                    settings,
                },
            );
            self.publish();
        }
        result
    }

    /// Handles the queued udev events; `true` if a hidraw node came or went.
    /// Other batteries (the laptop's) are ignored without any work.
    fn take_events(&mut self, monitor: &udev::MonitorSocket) -> bool {
        let mut hidraw = false;
        for event in monitor.iter() {
            if event.subsystem().is_some_and(|s| s == "power_supply") {
                let path = event.syspath();
                if path
                    .to_string_lossy()
                    .to_ascii_uppercase()
                    .contains(LOGITECH)
                {
                    self.battery_event(path);
                }
            } else {
                hidraw = true;
            }
        }
        hidraw
    }

    /// A Logitech battery appeared or changed: its device is online, so
    /// one that did not answer before gets one more attempt.
    fn battery_event(&mut self, syspath: &std::path::Path) {
        let now = Instant::now();
        for (instance, node) in &mut self.nodes {
            let waiting = matches!(node, Node::Silent | Node::Pending(..));
            if waiting
                && syspath
                    .components()
                    .any(|c| c.as_os_str() == instance.as_str())
            {
                // The last attempt: a failure goes back to Silent.
                *node = Node::Pending(RETRIES.len(), now);
            }
        }
    }
}

/// The HID instance (`0005:046D:B042.0009`) a `/dev/hidrawN` node belongs to.
fn instance_of(path: &std::path::Path) -> Option<String> {
    let name = path.file_name()?;
    let device = std::path::Path::new("/sys/class/hidraw")
        .join(name)
        .join("device");
    let real = std::fs::canonicalize(device).ok()?;
    Some(real.file_name()?.to_str()?.to_owned())
}

/// Logitech HID++ device nodes: `(HID instance, /dev/hidrawN, connection)`.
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
        let instance = real.file_name()?.to_str()?.to_owned();
        Some((instance, path, connection_text(&bus, &parent)))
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
        _ => return tr("Logitech USB receiver").to_owned(),
    };
    trf("{} receiver (USB)", &[&kind])
}

/// Reads everything HwPulse shows about one device; `None` if it does not
/// answer at all (asleep, or not a HID++ device), or stops answering half
/// way: a partial read would be kept as if it were the whole device.
fn read_device(device: &mut Device, connection: &str) -> Option<(Vec<Entry>, Vec<Setting>)> {
    let name = device.name()?;
    let mut sink = Sink {
        id: sanitize_segment(&name),
        name,
        list: Vec::new(),
    };
    sink.text("connection", tr("connection"), connection.to_owned());
    if let Some(firmware) = device.firmware() {
        sink.text("firmware", tr("firmware"), firmware);
    }
    read_pointer(device, &mut sink);
    read_keyboard(device, &mut sink);
    let settings = logitech_settings::read_settings(device, &sink.id, &sink.name);
    (!device.lost()).then_some((sink.list, settings))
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
        sink.text("dpi", tr("sensitivity"), format!("{dpi} DPI"));
    }
    if let Some(hz) = device
        .feature_call(feature::REPORT_RATE, 1, &[])
        .as_deref()
        .and_then(hidpp::parse_report_rate)
    {
        sink.text("report_rate", tr("polling rate"), format!("{hz} Hz"));
    }
    if let Some(index) = device.feature(feature::ONBOARD_PROFILES)
        && let Some(mode) = device.call(index, 2, &[])
    {
        let profile = device.call(index, 4, &[]);
        if let Some(state) = hidpp::describe_onboard(&mode, profile.as_deref()) {
            sink.text("onboard_profiles", tr("onboard profiles"), state);
        }
    }
    if let Some(shift) = device
        .feature_call(feature::SMART_SHIFT_ENHANCED, 1, &[])
        .as_deref()
        .and_then(hidpp::describe_smart_shift)
    {
        sink.text("smartshift", tr("wheel (SmartShift)"), shift);
    }
    if let Some(wheel) = device
        .feature_call(feature::HIRES_WHEEL, 1, &[])
        .as_deref()
        .and_then(hidpp::describe_wheel)
    {
        sink.text("scrolling", tr("scrolling"), wheel);
    }
    if let Some(haptic) = device
        .feature_call(feature::HAPTIC, 1, &[])
        .as_deref()
        .and_then(hidpp::parse_haptic)
    {
        let value = if haptic == 0 {
            trc("haptic feedback", "Off").to_owned()
        } else {
            format!("{haptic} %")
        };
        sink.text("haptic", tr("haptic feedback"), value);
    }
}

/// Keyboard and multi-host settings: backlight, Easy-Switch, Fn keys.
fn read_keyboard(device: &mut Device, sink: &mut Sink) {
    if let Some(light) = device
        .feature_call(feature::BACKLIGHT2, 0, &[])
        .as_deref()
        .and_then(hidpp::describe_backlight)
    {
        sink.text("backlight", tr("backlight"), light);
    }
    let host = device
        .feature_call(feature::CHANGE_HOST, 0, &[])
        .as_deref()
        .and_then(hidpp::parse_host);
    if let Some((current, count)) = host {
        sink.text(
            "channel",
            tr("Easy-Switch channel"),
            trf("{} of {}", &[&current, &count]),
        );
        // The Fn setting is stored per host channel.
        if let Some(reply) =
            device.feature_call(feature::FN_INVERSION, 0, &[current.saturating_sub(1)])
            && let Some(inverted) = reply.get(1)
        {
            let value = if *inverted == 1 {
                tr("Special functions (Fn for F1–F12)")
            } else {
                tr("F1–F12 (Fn for special functions)")
            };
            sink.text("fn_keys", tr("F1–F12 keys"), value.to_owned());
        }
    }
    if let Some(hosts) = device.host_names().filter(|h| !h.is_empty()) {
        let joined: Vec<String> = hosts
            .iter()
            .enumerate()
            .map(|(i, h)| format!("{}: {h}", i + 1))
            .collect();
        sink.text("hosts", tr("paired computers"), joined.join(" · "));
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
            "Lightspeed receiver (USB)"
        );
        assert_eq!(
            connection_text("0003", "0003:046D:C548.0002"),
            "Bolt receiver (USB)"
        );
        assert_eq!(
            connection_text("0003", "0003:046D:C52B.0001"),
            "Unifying receiver (USB)"
        );
        assert_eq!(
            connection_text("0003", "0003:046D:C999.0001"),
            "Logitech USB receiver"
        );
    }

    /// Reads every connected Logitech device once with HID++ "get"
    /// requests only, as the daemon does when they connect.
    /// `cargo test -p hwpulse-providers real_devices -- --ignored --nocapture`
    #[test]
    #[ignore = "talks to the real Logitech devices; for checking on a machine with them"]
    fn real_devices() {
        let nodes = logitech_nodes();
        assert!(!nodes.is_empty(), "no Logitech HID++ node");
        for (instance, path, connection) in nodes {
            let started = Instant::now();
            let mut device = Device::open(&path).unwrap();
            let read = read_device(&mut device, &connection);
            let took = started.elapsed();
            println!(
                "== {instance} ({}) {connection}: {took:?}, lost: {}",
                path.display(),
                device.lost()
            );
            match read {
                Some((entries, settings)) => {
                    for entry in &entries {
                        println!("   {} = {:?}", entry.segments.join("."), entry.value);
                    }
                    for setting in &settings {
                        println!("   setting {} = {:?}", setting.key, setting.value);
                    }
                    assert_eq!(instance_of(&path).as_deref(), Some(instance.as_str()));
                }
                None => println!("   no answer (asleep or off)"),
            }
        }
    }
}
