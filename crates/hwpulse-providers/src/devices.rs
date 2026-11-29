// SPDX-License-Identifier: GPL-3.0-or-later

//! USB and PCI device inventory from sysfs, named with the `usb.ids` and
//! `pci.ids` databases, plus the udev watcher that tells providers when
//! devices or displays are plugged or removed.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit, Value, sanitize_segment};
use hwpulse_i18n::{tr, trf};
use tokio::sync::Notify;

use crate::sysfs::{list_dir, read_trimmed};
use crate::{ProviderError, Readings, SysRoot, descriptor, is_wanted};

/// Counters bumped by the udev watcher, one per subsystem of interest.
#[derive(Debug, Clone, Default)]
pub struct Hotplug {
    pub usb: Arc<AtomicU64>,
    pub drm: Arc<AtomicU64>,
    /// Network interfaces coming and going (USB Ethernet, tethering, VPNs).
    pub net: Arc<AtomicU64>,
    /// Disks (USB drives, SD cards, NVMe in a Thunderbolt enclosure).
    pub block: Arc<AtomicU64>,
    /// Sensor chips (a fan controller, an external GPU's).
    pub hwmon: Arc<AtomicU64>,
    /// PCI devices (an external GPU behind Thunderbolt).
    pub pci: Arc<AtomicU64>,
}

/// Starts a thread that blocks on udev events (no CPU while idle) and,
/// after a short quiet period, bumps the matching counter and notifies
/// `changes`. Returns `None` when udev is not available.
pub fn watch_hotplug(changes: Arc<Notify>) -> Option<Hotplug> {
    let hotplug = Hotplug::default();
    let counters = hotplug.clone();
    // libudev handles are not `Send`, so the socket is created inside the
    // thread that uses it; the thread reports whether that worked.
    let (ready, started) = std::sync::mpsc::sync_channel::<bool>(1);
    let spawned = std::thread::Builder::new().name("hwpulse-udev".into()).spawn(move || {
        let socket = udev::MonitorBuilder::new()
            .and_then(|b| b.match_subsystem("usb"))
            .and_then(|b| b.match_subsystem("drm"))
            .and_then(|b| b.match_subsystem("net"))
            .and_then(|b| b.match_subsystem("block"))
            .and_then(|b| b.match_subsystem("hwmon"))
            .and_then(|b| b.match_subsystem("pci"))
            .and_then(udev::MonitorBuilder::listen);
        let socket = match socket {
            Ok(socket) => {
                let _ = ready.send(true);
                socket
            }
            Err(error) => {
                tracing::warn!(%error, "cannot watch udev; hot-plugged devices appear after a restart");
                let _ = ready.send(false);
                return;
            }
        };
        loop {
            let mut fds = [rustix::event::PollFd::new(&socket, rustix::event::PollFlags::IN)];
            if rustix::event::poll(&mut fds, None).is_err() {
                continue;
            }
            // A plug produces a burst of events (device, interfaces…):
            // wait for it to settle and report it once.
            std::thread::sleep(Duration::from_millis(300));
            let mut seen = [false; 6];
            for event in socket.iter() {
                let index = match event.subsystem().and_then(|s| s.to_str()) {
                    Some("usb") => 0,
                    Some("drm") => 1,
                    Some("net") => 2,
                    Some("block") => 3,
                    Some("hwmon") => 4,
                    Some("pci") => 5,
                    _ => continue,
                };
                seen[index] = true;
            }
            let all = [
                &counters.usb,
                &counters.drm,
                &counters.net,
                &counters.block,
                &counters.hwmon,
                &counters.pci,
            ];
            for (counter, seen) in all.into_iter().zip(seen) {
                if seen {
                    counter.fetch_add(1, Ordering::Relaxed);
                }
            }
            if seen.contains(&true) {
                changes.notify_one();
            }
        }
    });
    if let Err(error) = spawned {
        tracing::warn!(%error, "cannot start the udev watcher");
        return None;
    }
    started.recv().unwrap_or(false).then_some(hotplug)
}

/// Vendor and device names found in an ids database.
#[derive(Debug, Default)]
struct Names {
    vendors: HashMap<String, String>,
    devices: HashMap<(String, String), String>,
}

/// Names already looked up, kept for the next scan: `usb.ids` is 700 KB,
/// and every USB event used to read it through again on the daemon's main
/// thread (ADR 0020).
#[derive(Debug, Default)]
struct NameCache {
    looked_up: HashSet<(String, String)>,
    names: Names,
}

impl NameCache {
    /// Looks up in `path` only the pairs not looked up before.
    fn complete(&mut self, path: &Path, wanted: &[(String, String)]) {
        let missing: Vec<(String, String)> = wanted
            .iter()
            .filter(|pair| !self.looked_up.contains(*pair))
            .cloned()
            .collect();
        if missing.is_empty() {
            return;
        }
        let found = lookup_names(path, &missing);
        self.names.vendors.extend(found.vendors);
        self.names.devices.extend(found.devices);
        self.looked_up.extend(missing);
    }
}

/// Names from a `pci.ids` / `usb.ids` style database, only for the
/// `(vendor, device)` pairs asked for (the files are large).
fn lookup_names(path: &Path, wanted: &[(String, String)]) -> Names {
    let mut found = Names::default();
    let Ok(file) = std::fs::File::open(path) else {
        return found;
    };
    let mut vendor: Option<String> = None;
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if line.starts_with("C ") {
            break; // device classes follow; not needed
        }
        if let Some(rest) = line.strip_prefix('\t') {
            if rest.starts_with('\t') {
                continue; // subsystems
            }
            let (Some(vendor_id), Some((id, name))) = (&vendor, rest.split_once("  ")) else {
                continue;
            };
            let key = (vendor_id.clone(), id.to_ascii_lowercase());
            if wanted.contains(&key) {
                found.devices.insert(key, name.trim().to_owned());
            }
        } else if let Some((id, name)) = line.split_once("  ") {
            let id = id.to_ascii_lowercase();
            let needed = wanted.iter().any(|(v, _)| *v == id);
            if needed {
                found.vendors.insert(id.clone(), name.trim().to_owned());
            }
            vendor = needed.then_some(id);
        }
    }
    found
}

/// Hex id without `0x`, lowercase.
fn hex_id(text: Option<String>) -> Option<String> {
    text.map(|t| t.trim_start_matches("0x").to_ascii_lowercase())
}

fn pci_class_name(class: u32) -> &'static str {
    match class >> 8 {
        0x0300..=0x03FF => tr("Graphics controller"),
        0x0108 => tr("NVMe controller"),
        0x0100..=0x01FF => tr("Storage controller"),
        0x0200..=0x02FF => tr("Network controller"),
        0x0403 => tr("Audio controller"),
        0x0400..=0x04FF => tr("Multimedia controller"),
        0x0C03 => tr("USB controller"),
        0x0C05 => tr("SMBus controller"),
        0x0C80 => tr("Serial controller"),
        0x0D00..=0x0DFF => tr("Wireless controller"),
        0x0800..=0x08FF => tr("System peripheral"),
        0x0500..=0x05FF => tr("Memory controller"),
        0x1180 => tr("Signal processing controller"),
        _ => tr("PCI device"),
    }
}

#[derive(Debug, Clone)]
struct Entry {
    id: Vec<String>,
    label: String,
    value: String,
}

fn scan_usb(root: &SysRoot, cache: &mut NameCache) -> Vec<Entry> {
    let devices: Vec<_> = list_dir(&root.path("/sys/bus/usb/devices"), |n| {
        !n.contains(':') && !n.starts_with("usb")
    })
    .into_iter()
    .filter_map(|(_, dir)| {
        let vendor = hex_id(read_trimmed(&dir.join("idVendor")))?;
        let product = hex_id(read_trimmed(&dir.join("idProduct")))?;
        let class = read_trimmed(&dir.join("bDeviceClass")).unwrap_or_default();
        // Root hubs and plain hubs are plumbing, not devices people own.
        (vendor != "1d6b" && class != "09").then_some((dir, vendor, product))
    })
    .collect();
    let wanted: Vec<(String, String)> = devices
        .iter()
        .map(|(_, v, p)| (v.clone(), p.clone()))
        .collect();
    cache.complete(&root.path("/usr/share/misc/usb.ids"), &wanted);
    let names = &cache.names;
    let mut entries = Vec::new();
    for (dir, vendor, product) in devices {
        let maker =
            read_trimmed(&dir.join("manufacturer")).or_else(|| names.vendors.get(&vendor).cloned());
        let name = read_trimmed(&dir.join("product")).or_else(|| {
            names
                .devices
                .get(&(vendor.clone(), product.clone()))
                .cloned()
        });
        let (id, name) = match name {
            Some(name) => (sanitize_segment(&name), name),
            // The id of a nameless device does not follow the language.
            None => (
                sanitize_segment(&format!("USB device {vendor}:{product}")),
                trf("USB device {}:{}", &[&vendor, &product]),
            ),
        };
        let speed = read_trimmed(&dir.join("speed")).and_then(|s| s.parse::<f64>().ok());
        let version = read_trimmed(&dir.join("version")).map(|v| usb_version(&v));
        let mut parts: Vec<String> = maker.into_iter().collect();
        if let Some(version) = version {
            parts.push(format!("USB {version}"));
        }
        if let Some(speed) = speed {
            parts.push(Unit::MegabitsPerSecond.format(speed));
        }
        entries.push(Entry {
            id: vec!["usb".into(), id],
            label: name,
            value: parts.join(" · "),
        });
    }
    entries
}

/// bcdUSB as people say it: " 2.01" → "2.0", "1.10" → "1.1", "3.20" → "3.2".
fn usb_version(bcd: &str) -> String {
    let bcd = bcd.trim();
    match bcd.split_once('.') {
        Some((major, minor)) => {
            format!(
                "{}.{}",
                major.trim_start_matches('0'),
                minor.chars().next().unwrap_or('0')
            )
        }
        None => bcd.to_owned(),
    }
}

fn scan_pci(root: &SysRoot) -> Vec<Entry> {
    let devices: Vec<_> = list_dir(&root.path("/sys/bus/pci/devices"), |_| true)
        .into_iter()
        .filter_map(|(slot, dir)| {
            let class = u32::from_str_radix(
                read_trimmed(&dir.join("class"))?.trim_start_matches("0x"),
                16,
            )
            .ok()?;
            (class >> 16 != 0x06).then_some(())?; // bridges are plumbing
            let vendor = hex_id(read_trimmed(&dir.join("vendor")))?;
            let device = hex_id(read_trimmed(&dir.join("device")))?;
            let driver = std::fs::read_link(dir.join("driver"))
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
            Some((slot, class, vendor, device, driver))
        })
        .collect();
    let wanted: Vec<(String, String)> = devices
        .iter()
        .map(|(_, _, v, d, _)| (v.clone(), d.clone()))
        .collect();
    let names = lookup_names(&root.path("/usr/share/misc/pci.ids"), &wanted);
    devices
        .into_iter()
        .map(|(slot, class, vendor, device, driver)| {
            let label = names
                .devices
                .get(&(vendor.clone(), device))
                .cloned()
                .unwrap_or_else(|| pci_class_name(class).to_owned());
            let mut parts: Vec<String> = names.vendors.get(&vendor).cloned().into_iter().collect();
            parts.push(match driver {
                Some(driver) => trf("driver {}", &[&driver]),
                None => tr("no driver").to_owned(),
            });
            Entry {
                id: vec!["pci".into(), sanitize_segment(&slot)],
                label,
                value: parts.join(" · "),
            }
        })
        .collect()
}

/// USB and PCI devices.
#[derive(Debug)]
pub struct DevicesProvider {
    root: SysRoot,
    hotplug: Option<Arc<AtomicU64>>,
    seen: u64,
    metrics: Vec<MetricDescriptor>,
    values: Vec<Value>,
    usb_names: NameCache,
    /// PCI devices, scanned once: the hot-plug events are USB ones.
    pci: Vec<Entry>,
}

impl DevicesProvider {
    pub fn discover(
        root: &SysRoot,
        hotplug: Option<Arc<AtomicU64>>,
    ) -> Result<Option<Self>, ProviderError> {
        let seen = hotplug.as_ref().map_or(0, |h| h.load(Ordering::Relaxed));
        let mut provider = Self {
            root: root.clone(),
            hotplug,
            seen,
            metrics: Vec::new(),
            values: Vec::new(),
            usb_names: NameCache::default(),
            pci: scan_pci(root),
        };
        provider.scan();
        if provider.metrics.is_empty() {
            return Ok(None);
        }
        Ok(Some(provider))
    }

    fn scan(&mut self) {
        self.metrics.clear();
        self.values.clear();
        let mut used: Vec<String> = Vec::new();
        let usb = scan_usb(&self.root, &mut self.usb_names);
        for entry in usb.into_iter().chain(self.pci.iter().cloned()) {
            let mut segments = vec!["devices".to_owned()];
            segments.extend(entry.id);
            let base = segments.join(".");
            // The same name again ("USB Audio" twice), not one that only
            // starts alike ("USB Audio Device").
            let duplicates = used.iter().filter(|u| **u == base).count();
            if duplicates > 0
                && let Some(last) = segments.last_mut()
            {
                *last = format!("{last}_{}", duplicates + 1);
            }
            used.push(base);
            let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
            if let Some(m) = descriptor(
                &segments,
                entry.label,
                Unit::None,
                Category::Devices,
                Tier::Slow,
            ) {
                self.metrics.push(m);
                self.values.push(Value::Text(entry.value.into()));
            }
        }
    }
}

impl crate::Provider for DevicesProvider {
    fn name(&self) -> &'static str {
        "devices"
    }

    fn tier(&self) -> Tier {
        Tier::Slow
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    fn refresh(&mut self) -> bool {
        let Some(current) = self.hotplug.as_ref().map(|h| h.load(Ordering::Relaxed)) else {
            return false;
        };
        if current == self.seen {
            return false;
        }
        self.seen = current;
        let before = (
            std::mem::take(&mut self.metrics),
            std::mem::take(&mut self.values),
        );
        self.scan();
        // A USB event that changed nothing (a device's own interfaces
        // coming and going) is not news: clients would rebuild for it.
        let same = before
            .0
            .iter()
            .map(|m| &m.id)
            .eq(self.metrics.iter().map(|m| &m.id))
            && before.1 == self.values;
        !same
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        for (index, value) in self.values.iter().enumerate() {
            if is_wanted(wanted, Some(index)) {
                out.push(index, value.clone());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &SysRoot, path: &str, text: &str) {
        let full = root.path(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }

    #[test]
    fn looks_up_names_only_for_present_devices() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pci.ids");
        std::fs::write(&path, "# comment\n10de  NVIDIA Corporation\n\t25a0  GA107M [GeForce RTX 3050 Ti Mobile]\n\t\t103c 88f9  subsystem\n8086  Intel Corporation\n\t9a60  TigerLake-H GT1 [UHD Graphics]\nC 00  Unclassified\n").unwrap();
        let wanted = vec![
            ("10de".to_owned(), "25a0".to_owned()),
            ("10de".to_owned(), "2291".to_owned()),
        ];
        let names = lookup_names(&path, &wanted);
        assert_eq!(names.devices.len(), 1, "2291 is not in the database");
        assert_eq!(
            names.devices[&wanted[0]],
            "GA107M [GeForce RTX 3050 Ti Mobile]"
        );
        assert_eq!(names.vendors["10de"], "NVIDIA Corporation");
        assert!(
            !names.vendors.contains_key("8086"),
            "only vendors of present devices"
        );
    }

    #[test]
    fn usb_versions() {
        assert_eq!(usb_version(" 2.01"), "2.0");
        assert_eq!(usb_version("1.10"), "1.1");
        assert_eq!(usb_version("3.20"), "3.2");
    }

    #[test]
    fn inventories_usb_and_pci() {
        let dir = tempfile::tempdir().unwrap();
        let root = SysRoot::new(dir.path());
        write(&root, "/sys/bus/usb/devices/3-2/idVendor", "046d\n");
        write(&root, "/sys/bus/usb/devices/3-2/idProduct", "082d\n");
        write(
            &root,
            "/sys/bus/usb/devices/3-2/product",
            "HD Pro Webcam C920\n",
        );
        write(&root, "/sys/bus/usb/devices/3-2/speed", "480\n");
        write(&root, "/sys/bus/usb/devices/3-2/version", " 2.00\n");
        write(&root, "/sys/bus/usb/devices/3-2/bDeviceClass", "ef\n");
        write(&root, "/sys/bus/usb/devices/3-2:1.0/idVendor", "046d\n"); // interface: skipped
        write(&root, "/sys/bus/usb/devices/usb3/idVendor", "1d6b\n"); // root hub: skipped
        write(
            &root,
            "/sys/bus/pci/devices/0000:01:00.0/class",
            "0x030000\n",
        );
        write(
            &root,
            "/sys/bus/pci/devices/0000:01:00.0/vendor",
            "0x10de\n",
        );
        write(
            &root,
            "/sys/bus/pci/devices/0000:01:00.0/device",
            "0x25a0\n",
        );
        write(
            &root,
            "/sys/bus/pci/devices/0000:00:1c.0/class",
            "0x060400\n",
        ); // bridge: skipped
        write(
            &root,
            "/sys/bus/pci/devices/0000:00:1c.0/vendor",
            "0x8086\n",
        );
        write(
            &root,
            "/sys/bus/pci/devices/0000:00:1c.0/device",
            "0x43bc\n",
        );
        write(
            &root,
            "/usr/share/misc/usb.ids",
            "046d  Logitech, Inc.\n\t082d  HD Pro Webcam C920\n",
        );
        let provider = DevicesProvider::discover(&root, None).unwrap().unwrap();
        let rows: Vec<(String, String)> = provider
            .metrics
            .iter()
            .zip(&provider.values)
            .map(|(m, v)| (m.label.clone(), v.to_string()))
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "HD Pro Webcam C920".to_owned(),
                    "Logitech, Inc. · USB 2.0 · 480 Mb/s".to_owned()
                ),
                ("Graphics controller".to_owned(), "no driver".to_owned()),
            ]
        );
    }

    #[test]
    fn a_usb_event_that_changes_nothing_is_not_news() {
        use crate::Provider;
        let dir = tempfile::tempdir().unwrap();
        let root = SysRoot::new(dir.path());
        write(&root, "/sys/bus/usb/devices/3-2/idVendor", "046d\n");
        write(&root, "/sys/bus/usb/devices/3-2/idProduct", "082d\n");
        write(&root, "/usr/share/misc/usb.ids", "046d  Logitech, Inc.\n");
        let hotplug = Arc::new(AtomicU64::new(0));
        let mut provider = DevicesProvider::discover(&root, Some(Arc::clone(&hotplug)))
            .unwrap()
            .unwrap();
        hotplug.fetch_add(1, Ordering::Relaxed);
        assert!(!provider.refresh(), "same devices: no rebuild");
        write(&root, "/sys/bus/usb/devices/3-3/idVendor", "046d\n");
        write(&root, "/sys/bus/usb/devices/3-3/idProduct", "c53f\n");
        hotplug.fetch_add(1, Ordering::Relaxed);
        assert!(provider.refresh(), "a new device");
        // Names already looked up are not looked up again.
        assert!(
            provider
                .usb_names
                .looked_up
                .contains(&("046d".into(), "082d".into()))
        );
    }
}
