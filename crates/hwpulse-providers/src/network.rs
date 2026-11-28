// SPDX-License-Identifier: GPL-3.0-or-later

//! Network interfaces: traffic from `/proc/net/dev` (fast, kernel counters)
//! and link state, speed and Wi-Fi signal from sysfs and
//! `/proc/net/wireless` (medium tier). No D-Bus, no process spawning.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit};

use crate::sysfs::{CachedFile, read_trimmed};
use crate::{ProviderError, Readings, SysRoot, TextValue, any_wanted, descriptor, is_wanted};

/// Virtual interfaces that only add noise (containers, bridges, loopback).
fn is_interesting(name: &str) -> bool {
    !(name == "lo"
        || ["veth", "docker", "br-", "virbr", "vnet", "tap", "dummy"]
            .iter()
            .any(|p| name.starts_with(p)))
}

/// "Ethernet", "Wi-Fi", "Tailscale"… for labels.
fn kind_name(name: &str) -> String {
    if name.starts_with("en") || name.starts_with("eth") {
        "Ethernet".to_owned()
    } else if name.starts_with("wl") {
        "Wi-Fi".to_owned()
    } else if name.starts_with("tailscale") {
        "Tailscale".to_owned()
    } else if name.starts_with("wg") {
        "WireGuard".to_owned()
    } else if name.starts_with("tun") {
        "VPN".to_owned()
    } else {
        name.to_owned()
    }
}

/// Interface names from `/proc/net/dev`, in kernel order.
fn interfaces(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.split_once(':').map(|(name, _)| name.trim().to_owned()))
        .filter(|name| is_interesting(name))
        .collect()
}

/// `(received bytes, transmitted bytes)` per interface.
fn counters(text: &str) -> impl Iterator<Item = (&str, u64, u64)> {
    text.lines().filter_map(|line| {
        let (name, rest) = line.split_once(':')?;
        let mut fields = rest.split_ascii_whitespace();
        let rx = fields.next()?.parse().ok()?;
        let tx = fields.nth(7)?.parse().ok()?;
        Some((name.trim(), rx, tx))
    })
}

/// Human names for interfaces, disambiguated when two share a kind.
fn labels(names: &[String]) -> Vec<String> {
    names
        .iter()
        .map(|name| {
            let kind = kind_name(name);
            let same = names.iter().filter(|n| kind_name(n) == kind).count();
            if same > 1 && kind != *name {
                format!("{kind} {name}")
            } else {
                kind
            }
        })
        .collect()
}

/// Interface name, metric indexes `[rx, tx]` and previous counters.
type Interface = (String, [usize; 2], Option<(u64, u64)>);

/// Interfaces are looked for again when udev reports one coming or going
/// (USB Ethernet, a phone sharing its connection, a VPN).
#[derive(Debug)]
struct Rescan {
    root: SysRoot,
    hotplug: Option<Arc<AtomicU64>>,
    seen: u64,
}

impl Rescan {
    fn new(root: &SysRoot, hotplug: Option<Arc<AtomicU64>>) -> Self {
        let seen = hotplug.as_ref().map_or(0, |h| h.load(Ordering::Relaxed));
        Self {
            root: root.clone(),
            hotplug,
            seen,
        }
    }

    /// Whether udev reported an interface change since the last call.
    fn due(&mut self) -> bool {
        let Some(current) = self.hotplug.as_ref().map(|h| h.load(Ordering::Relaxed)) else {
            return false;
        };
        std::mem::replace(&mut self.seen, current) != current
    }
}

/// Whether two lists of metrics have the same ids, in order.
fn same_ids(a: &[MetricDescriptor], b: &[MetricDescriptor]) -> bool {
    a.iter().map(|m| &m.id).eq(b.iter().map(|m| &m.id))
}

/// Download and upload rate of each interface.
#[derive(Debug)]
pub struct NetworkTrafficProvider {
    metrics: Vec<MetricDescriptor>,
    dev: CachedFile,
    interfaces: Vec<Interface>,
    last_read: Instant,
    rescan: Rescan,
}

impl NetworkTrafficProvider {
    pub fn discover(
        root: &SysRoot,
        hotplug: Option<Arc<AtomicU64>>,
    ) -> Result<Option<Self>, ProviderError> {
        let Some(mut dev) = CachedFile::open_optional(root.path("/proc/net/dev")) else {
            return Ok(None);
        };
        let text = dev.read_str()?.to_owned();
        let names = interfaces(&text);
        let mut metrics = Vec::new();
        let mut list = Vec::new();
        for (name, label) in names.iter().zip(labels(&names)) {
            let mut indexes = [0; 2];
            let mut complete = true;
            for (slot, (field, what)) in indexes
                .iter_mut()
                .zip([("rx", "Descarga"), ("tx", "Subida")])
            {
                match descriptor(
                    &["net", name, field],
                    format!("{what} ({label})"),
                    Unit::BytesPerSecond,
                    Category::Network,
                    Tier::Fast,
                ) {
                    Some(m) => {
                        metrics.push(m);
                        *slot = metrics.len() - 1;
                    }
                    None => complete = false,
                }
            }
            if complete {
                let previous = counters(&text)
                    .find(|(n, ..)| n == name)
                    .map(|(_, rx, tx)| (rx, tx));
                list.push((name.clone(), indexes, previous));
            }
        }
        if list.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            metrics,
            dev,
            interfaces: list,
            last_read: Instant::now(),
            rescan: Rescan::new(root, hotplug),
        }))
    }
}

impl crate::Provider for NetworkTrafficProvider {
    fn name(&self) -> &'static str {
        "net"
    }

    fn tier(&self) -> Tier {
        Tier::Fast
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    fn refresh(&mut self) -> bool {
        if !self.rescan.due() {
            return false;
        }
        let Ok(Some(fresh)) = Self::discover(&self.rescan.root, None) else {
            return false;
        };
        if same_ids(&fresh.metrics, &self.metrics) {
            return false;
        }
        // An interface that stays keeps its counters.
        let mut interfaces = fresh.interfaces;
        for (name, _, previous) in &mut interfaces {
            if let Some((.., old)) = self.interfaces.iter().find(|(n, ..)| n == name) {
                *previous = *old;
            }
        }
        self.metrics = fresh.metrics;
        self.interfaces = interfaces;
        self.dev = fresh.dev;
        true
    }

    /// Unread for a while: the first rate after it must not be the average
    /// over the whole pause.
    fn release(&mut self) {
        for (_, _, previous) in &mut self.interfaces {
            *previous = None;
        }
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_read).as_secs_f64();
        self.last_read = now;
        let text = self.dev.read_str()?;
        for (name, rx, tx) in counters(text) {
            let Some((_, [rx_index, tx_index], previous)) =
                self.interfaces.iter_mut().find(|(n, ..)| n == name)
            else {
                continue;
            };
            let before = previous.replace((rx, tx));
            let (Some((rx_before, tx_before)), true) = (before, elapsed > 0.0) else {
                continue;
            };
            if !any_wanted(wanted, [*rx_index, *tx_index]) {
                continue;
            }
            if is_wanted(wanted, Some(*rx_index)) {
                out.number(*rx_index, rx.saturating_sub(rx_before) as f64 / elapsed);
            }
            if is_wanted(wanted, Some(*tx_index)) {
                out.number(*tx_index, tx.saturating_sub(tx_before) as f64 / elapsed);
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Link {
    name: String,
    state: (usize, CachedFile),
    state_text: TextValue,
    speed: Option<(usize, CachedFile)>,
    signal: Option<usize>,
}

/// Link state, negotiated speed and Wi-Fi signal of each interface.
#[derive(Debug)]
pub struct NetworkLinkProvider {
    metrics: Vec<MetricDescriptor>,
    links: Vec<Link>,
    wireless: Option<CachedFile>,
    rescan: Rescan,
}

impl NetworkLinkProvider {
    pub fn discover(
        root: &SysRoot,
        hotplug: Option<Arc<AtomicU64>>,
    ) -> Result<Option<Self>, ProviderError> {
        let Some(dev) = read_trimmed(&root.path("/proc/net/dev")) else {
            return Ok(None);
        };
        let names = interfaces(&dev);
        let mut metrics = Vec::new();
        let mut links = Vec::new();
        let mut add = |segments: &[&str], label: String, unit: Unit| {
            let m = descriptor(segments, label, unit, Category::Network, Tier::Medium)?;
            metrics.push(m);
            Some(metrics.len() - 1)
        };
        for (name, label) in names.iter().zip(labels(&names)) {
            let base = format!("/sys/class/net/{name}");
            let Some(state_file) =
                CachedFile::open_optional(root.path(&format!("{base}/operstate")))
            else {
                continue;
            };
            let Some(state) = add(
                &["net", name, "state"],
                format!("Estado ({label})"),
                Unit::None,
            ) else {
                continue;
            };
            // Virtual links report no speed (reading fails or gives -1).
            let speed =
                CachedFile::open_optional(root.path(&format!("{base}/speed"))).and_then(|file| {
                    Some((
                        add(
                            &["net", name, "speed"],
                            format!("Velocidad del enlace ({label})"),
                            Unit::MegabitsPerSecond,
                        )?,
                        file,
                    ))
                });
            let signal = root
                .path(&format!("{base}/wireless"))
                .exists()
                .then(|| {
                    add(
                        &["net", name, "signal"],
                        format!("Señal ({label})"),
                        Unit::Dbm,
                    )
                })
                .flatten();
            links.push(Link {
                name: name.clone(),
                state: (state, state_file),
                state_text: TextValue::default(),
                speed,
                signal,
            });
        }
        if links.is_empty() {
            return Ok(None);
        }
        let wireless = CachedFile::open_optional(root.path("/proc/net/wireless"));
        Ok(Some(Self {
            metrics,
            links,
            wireless,
            rescan: Rescan::new(root, hotplug),
        }))
    }
}

/// Signal level in dBm per interface from `/proc/net/wireless`.
fn wireless_levels(text: &str) -> impl Iterator<Item = (&str, f64)> {
    text.lines().skip(2).filter_map(|line| {
        let (name, rest) = line.split_once(':')?;
        let level = rest.split_ascii_whitespace().nth(2)?.trim_end_matches('.');
        Some((name.trim(), level.parse().ok()?))
    })
}

impl crate::Provider for NetworkLinkProvider {
    fn name(&self) -> &'static str {
        "net-link"
    }

    fn tier(&self) -> Tier {
        Tier::Medium
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    fn refresh(&mut self) -> bool {
        if !self.rescan.due() {
            return false;
        }
        let Ok(Some(fresh)) = Self::discover(&self.rescan.root, None) else {
            return false;
        };
        if same_ids(&fresh.metrics, &self.metrics) {
            return false;
        }
        self.metrics = fresh.metrics;
        self.links = fresh.links;
        self.wireless = fresh.wireless;
        true
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        let wireless = match &mut self.wireless {
            Some(file) if self.links.iter().any(|l| is_wanted(wanted, l.signal)) => {
                Some(file.read_str()?)
            }
            _ => None,
        };
        for link in &mut self.links {
            let (index, file) = &mut link.state;
            let up = file.read_equals("up").unwrap_or(false);
            if is_wanted(wanted, Some(*index))
                && let Ok(state) = file.read_str()
            {
                let text = match state.trim() {
                    "up" => "Conectado",
                    "down" => "Desconectado",
                    "dormant" => "En espera",
                    // Tunnels (Tailscale, VPNs) have no carrier to report.
                    "unknown" => "Activo",
                    other => other,
                };
                out.push(*index, link.state_text.get(text));
            }
            if let Some((index, file)) = &mut link.speed
                && up
                && is_wanted(wanted, Some(*index))
                && let Ok(speed) = file.read_f64()
                && speed > 0.0
            {
                out.number(*index, speed);
            }
            if let (Some(index), Some(text)) = (link.signal, wireless)
                && is_wanted(wanted, Some(index))
                && let Some((_, level)) = wireless_levels(text).find(|(n, _)| *n == link.name)
            {
                out.number(index, level);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ids, read_all, value_of, victus};

    #[test]
    fn skips_virtual_interfaces() {
        let provider = NetworkTrafficProvider::discover(&victus(), None)
            .unwrap()
            .unwrap();
        let ids = ids(&provider);
        assert!(ids.contains(&"net.eno1.rx".to_owned()), "{ids:?}");
        assert!(ids.contains(&"net.tailscale0.tx".to_owned()), "{ids:?}");
        assert!(
            !ids.iter()
                .any(|i| i.contains("veth") || i.contains("docker") || i.contains(".lo."))
        );
        let label = &provider
            .metrics
            .iter()
            .find(|m| m.id.as_str() == "net.eno1.rx")
            .unwrap()
            .label;
        assert_eq!(label, "Descarga (Ethernet)");
    }

    #[test]
    fn computes_rates() {
        let dir = tempfile::tempdir().unwrap();
        let root = SysRoot::new(dir.path());
        let path = root.path("/proc/net/dev");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let line = |rx: u64, tx: u64| {
            format!("Inter-|\n face |\n  eno1: {rx} 0 0 0 0 0 0 0 {tx} 0 0 0 0 0 0 0\n")
        };
        std::fs::write(&path, line(1000, 500)).unwrap();
        let mut provider = NetworkTrafficProvider::discover(&root, None)
            .unwrap()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(&path, line(101_000, 500)).unwrap();
        let values = read_all(&mut provider);
        assert!(value_of(&values, "net.eno1.rx").unwrap() > 100_000.0);
        assert_eq!(value_of(&values, "net.eno1.tx"), Some(0.0));
    }

    #[test]
    fn parses_wireless_levels() {
        let text = "Inter-| sta-|   Quality        |\n face | tus | link level noise |\n wlo1: 0000   51.  -59.  -256        0      0      0      0      0        0\n";
        assert_eq!(wireless_levels(text).collect::<Vec<_>>(), [("wlo1", -59.0)]);
    }

    #[test]
    fn an_interface_plugged_later_appears() {
        use crate::Provider;
        let dir = tempfile::tempdir().unwrap();
        let root = SysRoot::new(dir.path());
        let dev = root.path("/proc/net/dev");
        std::fs::create_dir_all(dev.parent().unwrap()).unwrap();
        let line = |name: &str| format!("{name}: 100 0 0 0 0 0 0 0 200 0 0 0 0 0 0 0\n");
        let header = "Inter-|   Receive\n face |bytes\n";
        std::fs::write(&dev, format!("{header}{}", line("wlo1"))).unwrap();
        let hotplug = Arc::new(AtomicU64::new(0));
        let mut provider = NetworkTrafficProvider::discover(&root, Some(Arc::clone(&hotplug)))
            .unwrap()
            .unwrap();
        assert!(!provider.refresh(), "nothing reported yet");
        // A USB Ethernet adapter is plugged.
        std::fs::write(
            &dev,
            format!("{header}{}{}", line("wlo1"), line("enx001122")),
        )
        .unwrap();
        hotplug.fetch_add(1, Ordering::Relaxed);
        assert!(provider.refresh());
        assert!(ids(&provider).contains(&"net.enx001122.rx".to_owned()));
        // Reported again with nothing new: no rebuild.
        hotplug.fetch_add(1, Ordering::Relaxed);
        assert!(!provider.refresh());
    }
}
