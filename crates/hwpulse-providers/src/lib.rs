// SPDX-License-Identifier: GPL-3.0-or-later

//! Hardware data providers.
//!
//! Each provider reads one source (for example `coretemp` in sysfs, NVML or
//! UPower) and turns it into `hwpulse-core` metrics. Providers never spawn
//! processes and read every path relative to a [`SysRoot`], so tests can run
//! them against the captured fixtures in `fixtures/`.
//!
//! Rules every provider follows (see `docs/adr/0004-performance-rules.md`):
//! files are opened once and re-read in place, nothing is read unless it is
//! wanted, and devices that are asleep are not woken up.

mod amdgpu;
mod audio;
mod bluetooth;
mod cpu;
mod devices;
mod disk;
mod display;
mod firmware;
mod gpu_processes;
mod hidpp;
mod hwmon;
mod igpu;
mod logitech;
mod logitech_settings;
mod memory;
mod mutter;
mod network;
mod nvidia;
mod nvme;
mod privileged;
mod process;
mod rediscover;
mod runtime_pm;
mod smart;
mod snapshot;
mod sysfs;
mod system;
mod upower;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use hwpulse_core::{Category, MetricDescriptor, MetricId, Tier, Unit, Value};

pub use amdgpu::AmdGpuProvider;
pub use cpu::CpuProvider;
pub use devices::{DevicesProvider, Hotplug, watch_hotplug};
pub use disk::DiskProvider;
pub use display::DisplayProvider;
pub use gpu_processes::{GpuProcess, GpuProcessScanner};
pub use hwmon::HwmonProvider;
pub use igpu::IntelGpuProvider;
pub use logitech::LogitechControl;
pub use logitech_settings::{Setting, SettingError, SettingKind};
pub use memory::MemoryProvider;
pub use network::{NetworkLinkProvider, NetworkTrafficProvider};
pub use nvidia::NvidiaProvider;
pub use nvme::NvmeTempProvider;
pub use privileged::PrivilegedProvider;
pub use process::SelfProvider;
pub use smart::{SelfTestError, SmartProvider, start_self_test};
pub use sysfs::SysRoot;
pub use system::SystemProvider;
pub use upower::UpowerProvider;

/// Logs that a watched service is unavailable: at info the first time,
/// then at debug, so a service that stays away (no fwupd, no PipeWire)
/// does not add a journal line, which reaches the SSD, every retry.
pub fn log_unavailable(already: &mut bool, error: &dyn std::fmt::Display, what: &str) {
    if *already {
        tracing::debug!(%error, "{what}");
    } else {
        tracing::info!(%error, "{what}");
        *already = true;
    }
}

/// Calls a method of a desktop service without starting it. Where a
/// service is not running, HwPulse must not be the reason it runs:
/// bluetoothd would power the Bluetooth adapter on, fwupd would probe every
/// device, udisksd would start polling SMART (ADR 0019). A service that is
/// not there answers `ServiceUnknown`, and the watcher retries later.
pub(crate) async fn call_no_start<B, R>(
    proxy: &zbus::Proxy<'_>,
    method: &str,
    body: &B,
) -> zbus::Result<R>
where
    B: zbus::export::serde::ser::Serialize + zbus::DynamicType,
    R: for<'d> zbus::wire::DynamicDeserialize<'d>,
{
    proxy
        .call_with_flags(method, zbus::proxy::MethodFlags::NO_AUTO_START, body)
        .await?
        .ok_or_else(|| zbus::Error::Failure(format!("{method}: no reply")))
}

/// A source of metrics.
///
/// The daemon calls [`Provider::read`] only when at least one of the
/// provider's metrics has a subscriber, at most once per
/// [`Tier::min_interval`] of [`Provider::tier`].
pub trait Provider: Send {
    /// Short stable name, used in logs and statistics.
    fn name(&self) -> &'static str;

    /// Sampling tier of every metric of this provider.
    fn tier(&self) -> Tier;

    /// Metrics this provider offers on this machine.
    fn metrics(&self) -> &[MetricDescriptor];

    /// Lets the provider pick up hot-plugged devices. Returns `true` when
    /// [`Provider::metrics`] changed and the daemon must rebuild its index.
    fn refresh(&mut self) -> bool {
        false
    }

    /// Called when none of the provider's metrics is subscribed any more, so
    /// it can free expensive resources (NVML holds ~15 MB) until next used.
    fn release(&mut self) {}

    /// Whether the provider finished its initial discovery. Asynchronous
    /// providers (UPower) report `false` until their first enumeration, so
    /// the daemon can wait briefly before answering its first client.
    fn is_ready(&self) -> bool {
        true
    }

    /// Reads the metrics flagged in `wanted` (same order and length as
    /// [`Provider::metrics`]) and appends their values to `out`. A metric
    /// that cannot be read right now is simply not appended.
    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError>;
}

/// Values produced by one [`Provider::read`] call, as `(metric index, value)`
/// pairs. The buffer is reused between reads to avoid allocations.
#[derive(Debug, Default)]
pub struct Readings {
    items: Vec<(usize, Value)>,
}

impl Readings {
    /// Removes every value, keeping the allocation.
    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Appends a value for the metric at `index`.
    pub fn push(&mut self, index: usize, value: Value) {
        self.items.push((index, value));
    }

    /// Appends a numeric value for the metric at `index`.
    pub fn number(&mut self, index: usize, value: f64) {
        if value.is_finite() {
            self.items.push((index, Value::Number(value)));
        }
    }

    /// The values, in the order they were pushed.
    pub fn iter(&self) -> impl Iterator<Item = &(usize, Value)> {
        self.items.iter()
    }

    /// Number of values.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether no value was produced.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Error reading a provider. The daemon logs it and keeps running.
#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    /// A file could not be read.
    #[error("cannot read {path}: {source}")]
    Io {
        /// File that failed.
        path: PathBuf,
        /// Underlying error.
        source: std::io::Error,
    },
    /// The source is temporarily unavailable (driver not loaded, service down…).
    #[error("{0}")]
    Unavailable(String),
}

/// Which providers to create.
#[derive(Debug, Clone)]
pub struct DiscoveryOptions {
    /// Root of `/sys` and `/proc` (the real `/` or a fixture directory).
    pub root: SysRoot,
    /// Use NVML for NVIDIA GPUs.
    pub nvidia: bool,
    /// Use the desktop's D-Bus services (needs a Tokio runtime): UPower
    /// for batteries and peripherals, UDisks2, BlueZ, fwupd and PipeWire,
    /// and the compositor for the mode each monitor is in.
    pub upower: bool,
    /// Use the optional privileged service (needs a Tokio runtime).
    pub privileged: bool,
    /// Notified when a provider's set of metrics changes (hot-plug).
    pub changes: Arc<tokio::sync::Notify>,
    /// The system bus connection the watchers share.
    pub system_bus: SystemBus,
}

/// One connection to the system bus, shared by every watcher that needs
/// it: one socket and one client of the bus daemon, instead of one each
/// and a new one on every retry. A connection that closed (the bus
/// restarted) is replaced on the next call. Clones share the connection.
#[derive(Debug, Clone, Default)]
pub struct SystemBus(Arc<tokio::sync::Mutex<Option<zbus::Connection>>>);

impl SystemBus {
    /// The shared connection, connecting first if there is none.
    pub async fn connection(&self) -> zbus::Result<zbus::Connection> {
        let mut shared = self.0.lock().await;
        if let Some(connection) = shared.as_ref().filter(|c| !c.is_closed()) {
            return Ok(connection.clone());
        }
        let connection = zbus::Connection::system().await?;
        *shared = Some(connection.clone());
        Ok(connection)
    }
}

/// What [`discover`] found: the providers, and handles for the few things
/// the daemon can change on request.
#[derive(Default)]
pub struct Discovered {
    pub providers: Vec<Box<dyn Provider>>,
    /// Logitech settings (DPI, report rate…), when HID++ devices are watched.
    pub logitech: Option<LogitechControl>,
}

impl std::fmt::Debug for Discovered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Discovered")
            .field("providers", &self.providers.len())
            .field("logitech", &self.logitech.is_some())
            .finish()
    }
}

/// Creates every provider that finds something to report on this machine,
/// and those that wait for a device to be plugged in (ADR 0026).
///
/// Must be called inside a Tokio runtime when `options.upower` is set.
pub fn discover(options: &DiscoveryOptions) -> Discovered {
    let root = &options.root;
    // Re-scan displays, devices, network interfaces, disks, sensor chips
    // and GPUs when udev reports a plug (real system only).
    let hotplug = if root.is_host() {
        watch_hotplug(Arc::clone(&options.changes))
    } else {
        None
    };
    let mut found = Found::default();
    local_providers(&mut found, options, hotplug.as_ref());
    let mut logitech = None;
    if options.upower {
        // UDisks2, BlueZ and fwupd live on the system bus like UPower.
        let (changes, bus) = (&options.changes, &options.system_bus);
        let upower = UpowerProvider::spawn(Arc::clone(changes), bus.clone());
        found.add(Ok(Some(Box::new(upower))), "upower");
        let smart = SmartProvider::spawn(Arc::clone(changes), bus.clone());
        found.add(Ok(Some(Box::new(smart))), "smart");
        let bluetooth = bluetooth::spawn(Arc::clone(changes), bus.clone());
        found.add(Ok(Some(Box::new(bluetooth))), "bluetooth");
        let firmware = firmware::spawn(Arc::clone(changes), bus.clone());
        found.add(Ok(Some(Box::new(firmware))), "firmware");
        let audio = audio::spawn(Arc::clone(changes));
        found.add(Ok(Some(Box::new(audio))), "audio");
        let (provider, control) = logitech::spawn(Arc::clone(changes));
        logitech = control;
        found.add(Ok(Some(Box::new(provider))), "logitech");
    }
    if options.privileged {
        let provider =
            PrivilegedProvider::spawn(Arc::clone(&options.changes), options.system_bus.clone());
        found.add(Ok(Some(Box::new(provider))), "privileged");
    }
    if root.is_host() {
        found.add(boxed(SelfProvider::discover(root)), "self");
    }
    // One line for all of them: the journal reaches the SSD. Those that
    // only wait for a device to be plugged in are named apart.
    let names: Vec<&str> = found
        .providers
        .iter()
        .map(|p| p.name())
        .filter(|name| !found.waiting.contains(name))
        .collect();
    tracing::info!(
        providers = %names.join(" "),
        waiting = %found.waiting.join(" "),
        "providers found"
    );
    Discovered {
        providers: found.providers,
        logitech,
    }
}

/// The providers that read sysfs and procfs: processor, memory, disks,
/// sensors, GPUs, network, displays and devices.
fn local_providers(found: &mut Found, options: &DiscoveryOptions, hotplug: Option<&Hotplug>) {
    let root = &options.root;
    // The udev counters a kind of device is looked for again on.
    let on = |pick: fn(&Hotplug) -> Vec<&Arc<AtomicU64>>| {
        hotplug.map(|h| pick(h).into_iter().map(Arc::clone).collect())
    };
    found.add(boxed(CpuProvider::discover(root)), "cpu");
    found.add(boxed(MemoryProvider::discover(root)), "memory");
    let disk = on(|h| vec![&h.block]);
    found.rediscovered(("disk", Tier::Fast), root, DiskProvider::discover, disk);
    // An NVMe drive's sensors come with its block device.
    let nvme = on(|h| vec![&h.block, &h.hwmon]);
    found.rediscovered(("nvme", Tier::Slow), root, NvmeTempProvider::discover, nvme);
    let hwmon = on(|h| vec![&h.hwmon]);
    found.rediscovered(
        ("hwmon", Tier::Medium),
        root,
        HwmonProvider::discover,
        hwmon,
    );
    let igpu = on(|h| vec![&h.drm]);
    found.rediscovered(("igpu", Tier::Fast), root, IntelGpuProvider::discover, igpu);
    let amdgpu = on(|h| vec![&h.drm]);
    found.rediscovered(
        ("amdgpu", Tier::Fast),
        root,
        AmdGpuProvider::discover,
        amdgpu,
    );
    let net = hotplug.map(|h| Arc::clone(&h.net));
    let traffic = NetworkTrafficProvider::discover(root, net.clone());
    found.add(boxed(traffic), "net");
    found.add(boxed(NetworkLinkProvider::discover(root, net)), "net-link");
    found.add(boxed(SystemProvider::discover(root)), "system");
    let drm = hotplug.map_or_else(Default::default, |h| Arc::clone(&h.drm));
    let display = if options.upower {
        DisplayProvider::discover_with_compositor(root, drm, Arc::clone(&options.changes))
    } else {
        DisplayProvider::discover(root, drm)
    };
    found.add(boxed(display), "display");
    let usb = hotplug.map(|h| Arc::clone(&h.usb));
    found.add(boxed(DevicesProvider::discover(root, usb)), "devices");
    if options.nvidia {
        // An NVIDIA card behind Thunderbolt shows up as a PCI device.
        let nvidia = on(|h| vec![&h.drm, &h.pci]);
        found.rediscovered(
            ("nvidia", Tier::Fast),
            root,
            NvidiaProvider::discover,
            nvidia,
        );
    }
}

/// The providers found so far, and those of them still waiting for a
/// device.
#[derive(Default)]
struct Found {
    providers: Vec<Box<dyn Provider>>,
    waiting: Vec<&'static str>,
}

impl Found {
    fn add(&mut self, result: Result<Option<Box<dyn Provider>>, ProviderError>, name: &str) {
        match result {
            Ok(Some(provider)) => {
                tracing::debug!(
                    provider = provider.name(),
                    metrics = provider.metrics().len(),
                    "provider ready"
                );
                self.providers.push(provider);
            }
            Ok(None) => tracing::debug!(provider = name, "nothing to report on this machine"),
            Err(error) => tracing::warn!(provider = name, %error, "provider disabled"),
        }
    }

    /// Adds a provider of devices that come and go, discovered again when
    /// udev reports a change in `watched` (ADR 0026). Without udev (a
    /// fixture, or no udev socket) it is discovered once, like the others.
    fn rediscovered<P: Provider + rediscover::Adopt + 'static>(
        &mut self,
        (name, tier): (&'static str, Tier),
        root: &SysRoot,
        discover: rediscover::Discover<P>,
        watched: Option<Vec<Arc<AtomicU64>>>,
    ) {
        let result = discover(root).map(|found| {
            let Some(watched) = watched else {
                return found.map(|p| Box::new(p) as Box<dyn Provider>);
            };
            if found.is_none() {
                self.waiting.push(name);
            }
            let provider =
                rediscover::Rediscovered::new(name, tier, root, discover, watched, found);
            Some(Box::new(provider) as Box<dyn Provider>)
        });
        self.add(result, name);
    }
}

fn boxed<P: Provider + 'static>(
    result: Result<Option<P>, ProviderError>,
) -> Result<Option<Box<dyn Provider>>, ProviderError> {
    result.map(|p| p.map(|p| Box::new(p) as Box<dyn Provider>))
}

/// Whether two lists of metrics have the same ids, in order.
pub(crate) fn same_ids(a: &[MetricDescriptor], b: &[MetricDescriptor]) -> bool {
    a.iter().map(|m| &m.id).eq(b.iter().map(|m| &m.id))
}

/// Builds a descriptor from id segments, logging and skipping invalid ids.
pub(crate) fn descriptor(
    segments: &[&str],
    label: String,
    unit: Unit,
    category: Category,
    tier: Tier,
) -> Option<MetricDescriptor> {
    match MetricId::from_segments(segments.iter().copied()) {
        Ok(id) => Some(MetricDescriptor {
            id,
            label,
            unit,
            category,
            tier,
        }),
        Err(error) => {
            tracing::warn!(%error, "skipping metric");
            None
        }
    }
}

/// Whether any metric in `indexes` is wanted.
pub(crate) fn any_wanted(wanted: &[bool], indexes: impl IntoIterator<Item = usize>) -> bool {
    indexes
        .into_iter()
        .any(|i| wanted.get(i).copied().unwrap_or(false))
}

/// Whether the metric at `index` is wanted (`None` means "not offered").
pub(crate) fn is_wanted(wanted: &[bool], index: Option<usize>) -> bool {
    index.is_some_and(|i| wanted.get(i).copied().unwrap_or(false))
}

/// A text value made once and handed out again while it stays the same, so
/// a state read every cycle (`active`, «Conectado») allocates nothing.
#[derive(Debug, Default)]
pub(crate) struct TextValue(Option<Arc<str>>);

impl TextValue {
    pub(crate) fn get(&mut self, text: &str) -> Value {
        let current = match self.0.take() {
            Some(current) if *current == *text => current,
            _ => Arc::from(text),
        };
        self.0 = Some(Arc::clone(&current));
        Value::Text(current)
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::PathBuf;

    use crate::SysRoot;

    /// Root of the fixtures captured from the reference machine.
    pub(crate) fn victus() -> SysRoot {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/victus-by-hp-laptop-16-d0xxx");
        SysRoot::new(dir)
    }

    /// Ids of a provider's metrics, for assertions.
    pub(crate) fn ids(provider: &dyn crate::Provider) -> Vec<String> {
        provider
            .metrics()
            .iter()
            .map(|m| m.id.to_string())
            .collect()
    }

    /// Reads every metric of a provider and returns `(id, value)` pairs.
    pub(crate) fn read_all(
        provider: &mut dyn crate::Provider,
    ) -> Vec<(String, hwpulse_core::Value)> {
        let wanted = vec![true; provider.metrics().len()];
        let mut out = crate::Readings::default();
        provider.read(&wanted, &mut out).unwrap();
        out.iter()
            .map(|(i, v)| (provider.metrics()[*i].id.to_string(), v.clone()))
            .collect()
    }

    /// Value of one metric from [`read_all`] output.
    pub(crate) fn value_of(values: &[(String, hwpulse_core::Value)], id: &str) -> Option<f64> {
        values
            .iter()
            .find(|(i, _)| i == id)
            .and_then(|(_, v)| v.as_number())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_value_is_made_once_while_it_stays_the_same() {
        let mut state = TextValue::default();
        let (Value::Text(first), Value::Text(again), Value::Text(other)) = (
            state.get("active"),
            state.get("active"),
            state.get("suspended"),
        ) else {
            panic!("text values expected");
        };
        assert!(Arc::ptr_eq(&first, &again));
        assert_eq!(&*other, "suspended");
    }
}
