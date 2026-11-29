// SPDX-License-Identifier: GPL-3.0-or-later

//! System battery, power adapters and peripheral batteries from UPower.
//!
//! UPower already polls the hardware and announces changes over D-Bus, so
//! this provider never touches the battery or the peripherals: a background
//! task keeps a cache up to date from UPower's signals, and reads only copy
//! from that cache.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use hwpulse_core::{Category, MetricDescriptor, Tier, Unit, Value, sanitize_segment};
use hwpulse_i18n::{fill, mark, tr};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use zbus::fdo::PropertiesProxy;
use zbus::names::InterfaceName;
use zbus::{OwnedObjectPath, OwnedVariant};

use crate::{ProviderError, Readings, SystemBus, TextValue, descriptor, is_wanted};

const DEVICE_INTERFACE: &str = "org.freedesktop.UPower.Device";
const RECONNECT_DELAY: Duration = Duration::from_secs(30);

#[zbus::proxy(
    interface = "org.freedesktop.UPower",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower"
)]
trait UPower {
    fn enumerate_devices(&self) -> zbus::Result<Vec<OwnedObjectPath>>;

    #[zbus(signal)]
    fn device_added(&self, device: OwnedObjectPath) -> zbus::Result<()>;

    #[zbus(signal)]
    fn device_removed(&self, device: OwnedObjectPath) -> zbus::Result<()>;
}

/// Battery and peripheral metrics from UPower.
#[derive(Debug)]
pub struct UpowerProvider {
    shared: Arc<Mutex<Shared>>,
    task: JoinHandle<()>,
    seen_generation: u64,
    metrics: Vec<MetricDescriptor>,
    /// For each metric: UPower object path and field.
    slots: Vec<(String, Field, TextValue)>,
}

/// State shared with the background task.
#[derive(Debug, Default)]
struct Shared {
    /// Bumped whenever the set of metrics may have changed.
    generation: u64,
    devices: BTreeMap<String, Device>,
    /// The first enumeration finished (or UPower could not be reached).
    initialized: bool,
}

/// The UPower device properties HwPulse uses.
#[derive(Debug, Clone, Default, PartialEq)]
struct Device {
    kind: u32,
    power_supply: bool,
    present: bool,
    online: bool,
    native_path: String,
    model: String,
    percentage: f64,
    /// How the charge is known (`BatteryLevel`): [`LEVEL_UNKNOWN`] when it
    /// is not, and `Percentage` is then a filler.
    battery_level: u32,
    state: u32,
    energy: f64,
    energy_full: f64,
    energy_full_design: f64,
    energy_rate: f64,
    voltage: f64,
    capacity: f64,
    cycles: i32,
    time_to_empty: i64,
    time_to_full: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Percentage,
    State,
    Energy,
    EnergyFull,
    EnergyFullDesign,
    Health,
    Rate,
    Voltage,
    Cycles,
    TimeToEmpty,
    TimeToFull,
    Online,
}

/// UPower device types.
const KIND_LINE_POWER: u32 = 1;
const KIND_BATTERY: u32 = 2;
/// UPower `BatteryLevel`: the charge is not known at all.
const LEVEL_UNKNOWN: u32 = 0;
/// UPower `BatteryLevel`: the device gives a percentage, not a coarse level.
const LEVEL_NONE: u32 = 1;

impl UpowerProvider {
    /// Starts the background task. Metrics appear once UPower answered;
    /// `changes` is notified every time they change.
    pub fn spawn(changes: Arc<Notify>, bus: SystemBus) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let task = tokio::spawn(run(Arc::clone(&shared), changes, bus));
        Self {
            shared,
            task,
            seen_generation: 0,
            metrics: Vec::new(),
            slots: Vec::new(),
        }
    }

    fn rebuild(&mut self, devices: &BTreeMap<String, Device>) {
        self.metrics.clear();
        self.slots.clear();
        let mut used_ids: Vec<String> = Vec::new();
        for (path, device) in devices {
            let specs = metric_specs(device);
            if specs.is_empty() {
                continue;
            }
            let (prefix, base_name) = if device.kind == KIND_LINE_POWER {
                ("power", device.native_path.clone())
            } else if device.power_supply {
                ("battery", device.native_path.clone())
            } else {
                let name = if device.model.is_empty() {
                    &device.native_path
                } else {
                    &device.model
                };
                ("peripheral", name.clone())
            };
            let mut name = sanitize_segment(&base_name);
            let base = format!("{prefix}.{name}");
            let duplicates = used_ids.iter().filter(|id| **id == base).count();
            used_ids.push(base);
            if duplicates > 0 {
                name = format!("{name}_{}", duplicates + 1);
            }
            let who = if !device.model.is_empty() {
                device.model.clone()
            } else if device.native_path.starts_with("ucsi") {
                "USB-C".to_owned()
            } else {
                base_name.clone()
            };
            for (field, segment, label, unit, category) in specs {
                if let Some(m) = descriptor(
                    &[prefix, &name, segment],
                    fill(tr(label), &[&who]),
                    unit,
                    category,
                    Tier::Event,
                ) {
                    self.metrics.push(m);
                    self.slots.push((path.clone(), field, TextValue::default()));
                }
            }
        }
    }
}

impl Drop for UpowerProvider {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl crate::Provider for UpowerProvider {
    fn name(&self) -> &'static str {
        "upower"
    }

    fn tier(&self) -> Tier {
        Tier::Event
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    fn is_ready(&self) -> bool {
        lock(&self.shared).initialized
    }

    fn refresh(&mut self) -> bool {
        let shared = Arc::clone(&self.shared);
        let shared = lock(&shared);
        if shared.generation == self.seen_generation {
            return false;
        }
        self.seen_generation = shared.generation;
        self.rebuild(&shared.devices);
        true
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        let shared = lock(&self.shared);
        for (index, (path, field, text)) in self.slots.iter_mut().enumerate() {
            if !is_wanted(wanted, Some(index)) {
                continue;
            }
            if let Some(value) = shared
                .devices
                .get(path)
                .and_then(|d| field_value(d, *field, text))
            {
                out.push(index, value);
            }
        }
        Ok(())
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    // A panic while holding the lock cannot leave `Shared` inconsistent
    // (every update is a single assignment), so keep using it.
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

type Spec = (Field, &'static str, &'static str, Unit, Category);

/// Which metrics a device offers.
fn metric_specs(device: &Device) -> Vec<Spec> {
    if device.kind == KIND_LINE_POWER {
        return vec![(
            Field::Online,
            "online",
            mark("Charger ({})"),
            Unit::None,
            Category::Power,
        )];
    }
    if device.kind == KIND_BATTERY && device.power_supply {
        let p = Category::Power;
        let mut specs = vec![
            (
                Field::Percentage,
                "percent",
                mark("Battery charge"),
                Unit::Percent,
                p,
            ),
            (Field::State, "state", mark("Battery state"), Unit::None, p),
            (
                Field::Energy,
                "energy",
                mark("Remaining energy"),
                Unit::WattHours,
                p,
            ),
            (
                Field::EnergyFull,
                "energy_full",
                mark("Full-charge capacity"),
                Unit::WattHours,
                p,
            ),
            (
                Field::EnergyFullDesign,
                "energy_full_design",
                mark("Design capacity"),
                Unit::WattHours,
                p,
            ),
            (
                Field::Health,
                "health",
                mark("Battery health"),
                Unit::Percent,
                p,
            ),
            (
                Field::Rate,
                "rate",
                mark("Battery power draw"),
                Unit::Watts,
                p,
            ),
            (
                Field::Voltage,
                "voltage",
                mark("Battery voltage"),
                Unit::Volts,
                p,
            ),
            (
                Field::TimeToEmpty,
                "time_to_empty",
                mark("Time to empty"),
                Unit::Seconds,
                p,
            ),
            (
                Field::TimeToFull,
                "time_to_full",
                mark("Time to full"),
                Unit::Seconds,
                p,
            ),
        ];
        if device.cycles > 0 {
            specs.push((
                Field::Cycles,
                "cycles",
                mark("Charge cycles"),
                Unit::Count,
                p,
            ));
        }
        return specs;
    }
    if !device.power_supply && device.present {
        return vec![(
            Field::Percentage,
            "battery",
            mark("Battery: {}"),
            Unit::Percent,
            Category::Peripherals,
        )];
    }
    Vec::new()
}

fn field_value(device: &Device, field: Field, text: &mut TextValue) -> Option<Value> {
    let number = |v: f64| Some(Value::Number(v));
    let positive_seconds = |s: i64| (s > 0).then_some(Value::Number(s as f64));
    match field {
        // A device that does not say its charge (a mouse on AA cells that
        // only reports "unknown"): UPower fills in 50 % and marks it to be
        // ignored. Not a reading, so not a value.
        Field::Percentage if device.battery_level == LEVEL_UNKNOWN => None,
        Field::Percentage => number(device.percentage),
        Field::State => Some(text.get(state_name(device.state))),
        Field::Energy => number(device.energy),
        Field::EnergyFull => number(device.energy_full),
        Field::EnergyFullDesign => number(device.energy_full_design),
        // UPower clamps `Capacity` to 100 %; a new battery can hold more
        // than its design capacity, so compute it from the energies.
        Field::Health => {
            if device.energy_full > 0.0 && device.energy_full_design > 0.0 {
                number(100.0 * device.energy_full / device.energy_full_design)
            } else {
                (device.capacity > 0.0).then_some(Value::Number(device.capacity))
            }
        }
        Field::Rate => number(device.energy_rate),
        Field::Voltage => number(device.voltage),
        Field::Cycles => (device.cycles > 0).then(|| Value::Number(f64::from(device.cycles))),
        Field::TimeToEmpty => positive_seconds(device.time_to_empty),
        Field::TimeToFull => positive_seconds(device.time_to_full),
        Field::Online => number(if device.online { 1.0 } else { 0.0 }),
    }
}

/// Stable codes for UPower's `State` property.
fn state_name(state: u32) -> &'static str {
    match state {
        1 => "charging",
        2 => "discharging",
        3 => "empty",
        4 => "fully_charged",
        5 => "pending_charge",
        6 => "pending_discharge",
        _ => "unknown",
    }
}

impl Device {
    fn from_properties(props: &HashMap<String, OwnedVariant>) -> Self {
        fn get<'a, T>(props: &'a HashMap<String, OwnedVariant>, key: &str) -> Option<T>
        where
            T: TryFrom<&'a OwnedVariant>,
        {
            props.get(key).and_then(|v| T::try_from(v).ok())
        }
        let text = |key: &str| get::<&str>(props, key).unwrap_or_default().to_owned();
        Self {
            kind: get(props, "Type").unwrap_or(0),
            power_supply: get(props, "PowerSupply").unwrap_or(false),
            present: get(props, "IsPresent").unwrap_or(true),
            online: get(props, "Online").unwrap_or(false),
            native_path: text("NativePath"),
            model: text("Model"),
            percentage: get(props, "Percentage").unwrap_or(0.0),
            // Missing in old UPower versions: the percentage is the charge.
            battery_level: get(props, "BatteryLevel").unwrap_or(LEVEL_NONE),
            state: get(props, "State").unwrap_or(0),
            energy: get(props, "Energy").unwrap_or(0.0),
            energy_full: get(props, "EnergyFull").unwrap_or(0.0),
            energy_full_design: get(props, "EnergyFullDesign").unwrap_or(0.0),
            energy_rate: get(props, "EnergyRate").unwrap_or(0.0),
            voltage: get(props, "Voltage").unwrap_or(0.0),
            capacity: get(props, "Capacity").unwrap_or(0.0),
            cycles: get(props, "ChargeCycles").unwrap_or(-1),
            time_to_empty: get(props, "TimeToEmpty").unwrap_or(0),
            time_to_full: get(props, "TimeToFull").unwrap_or(0),
        }
    }

    /// Whether two snapshots offer the same metrics.
    fn same_shape(&self, other: &Self) -> bool {
        metric_specs(self).len() == metric_specs(other).len()
            && self.model == other.model
            && self.native_path == other.native_path
    }
}

/// Keeps the cache in sync with UPower, reconnecting if the service restarts.
async fn run(shared: Arc<Mutex<Shared>>, changes: Arc<Notify>, bus: SystemBus) {
    let mut logged = false;
    loop {
        if let Err(error) = watch(&shared, &changes, &bus).await {
            let what = "UPower unavailable; batteries and peripherals disabled for now";
            crate::log_unavailable(&mut logged, &error, what);
        }
        {
            let mut state = lock(&shared);
            // Do not keep the daemon waiting for a service that is down.
            state.initialized = true;
            if !state.devices.is_empty() {
                state.devices.clear();
                state.generation += 1;
                changes.notify_one();
            }
        }
        tokio::time::sleep(RECONNECT_DELAY).await;
    }
}

async fn watch(
    shared: &Arc<Mutex<Shared>>,
    changes: &Arc<Notify>,
    bus: &SystemBus,
) -> zbus::Result<()> {
    let connection = bus.connection().await?;
    let upower = UPowerProxy::new(&connection).await?;
    let mut added = upower.receive_device_added().await?;
    let mut removed = upower.receive_device_removed().await?;
    let mut watchers: HashMap<String, JoinHandle<()>> = HashMap::new();

    for path in upower.enumerate_devices().await? {
        start_device(&connection, shared, changes, path, &mut watchers).await;
    }
    lock(shared).initialized = true;
    changes.notify_one();
    loop {
        tokio::select! {
            Some(signal) = added.next() => {
                if let Ok(args) = signal.args() {
                    start_device(&connection, shared, changes, args.device, &mut watchers).await;
                }
            }
            Some(signal) = removed.next() => {
                if let Ok(args) = signal.args() {
                    let path = args.device.as_str().to_owned();
                    if let Some(task) = watchers.remove(&path) {
                        task.abort();
                    }
                    let mut state = lock(shared);
                    if state.devices.remove(&path).is_some() {
                        state.generation += 1;
                        changes.notify_one();
                    }
                }
            }
            else => return Err(zbus::Error::Failure("UPower signal streams ended".into())),
        }
    }
}

/// Reads a device once and spawns a task that follows its changes.
async fn start_device(
    connection: &zbus::Connection,
    shared: &Arc<Mutex<Shared>>,
    changes: &Arc<Notify>,
    path: OwnedObjectPath,
    watchers: &mut HashMap<String, JoinHandle<()>>,
) {
    let key = path.as_str().to_owned();
    // zbus 6 builders defer argument errors to `build`.
    let built = PropertiesProxy::builder(connection)
        .destination("org.freedesktop.UPower")
        .path(path)
        .build()
        .await;
    let proxy = match built {
        Ok(proxy) => proxy,
        Err(error) => {
            tracing::debug!(%error, key, "cannot watch UPower device");
            return;
        }
    };
    update_device(&proxy, shared, changes, &key).await;
    let shared = Arc::clone(shared);
    let changes = Arc::clone(changes);
    let task_key = key.clone();
    let task = tokio::spawn(async move {
        let Ok(mut stream) = proxy.receive_properties_changed().await else {
            return;
        };
        while stream.next().await.is_some() {
            update_device(&proxy, &shared, &changes, &task_key).await;
        }
    });
    if let Some(old) = watchers.insert(key, task) {
        old.abort();
    }
}

async fn update_device(
    proxy: &PropertiesProxy<'_>,
    shared: &Arc<Mutex<Shared>>,
    changes: &Arc<Notify>,
    key: &str,
) {
    let interface = InterfaceName::from_static_str_unchecked(DEVICE_INTERFACE);
    let props = match proxy.get_all(interface).await {
        Ok(props) => props,
        Err(error) => {
            tracing::debug!(%error, key, "cannot read UPower device");
            return;
        }
    };
    let device = Device::from_properties(&props);
    let mut state = lock(shared);
    let reshaped = state
        .devices
        .get(key)
        .is_none_or(|old| !old.same_shape(&device));
    state.devices.insert(key.to_owned(), device);
    if reshaped {
        state.generation += 1;
        changes.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn battery() -> Device {
        Device {
            kind: KIND_BATTERY,
            power_supply: true,
            present: true,
            native_path: "BAT0".into(),
            model: "Primary".into(),
            percentage: 100.0,
            battery_level: LEVEL_NONE,
            state: 4,
            capacity: 105.2,
            cycles: 26,
            ..Device::default()
        }
    }

    fn mouse() -> Device {
        Device {
            kind: 5,
            power_supply: false,
            present: true,
            native_path: "hidpp_battery_2".into(),
            model: "MX Master 4".into(),
            percentage: 45.0,
            battery_level: LEVEL_NONE,
            ..Device::default()
        }
    }

    fn provider_with(devices: Vec<(&str, Device)>) -> UpowerProvider {
        let shared = Shared {
            initialized: true,
            generation: 1,
            devices: devices
                .into_iter()
                .map(|(p, d)| (p.to_owned(), d))
                .collect(),
        };
        let mut provider = UpowerProvider {
            shared: Arc::new(Mutex::new(shared)),
            task: tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .spawn(async {}),
            seen_generation: 0,
            metrics: Vec::new(),
            slots: Vec::new(),
        };
        assert!(crate::Provider::refresh(&mut provider));
        provider
    }

    #[test]
    fn battery_and_peripheral_metrics() {
        let provider = provider_with(vec![
            ("/org/freedesktop/UPower/devices/battery_BAT0", battery()),
            ("/org/freedesktop/UPower/devices/mouse_hidpp", mouse()),
        ]);
        let ids: Vec<String> = provider.metrics.iter().map(|m| m.id.to_string()).collect();
        assert!(ids.contains(&"battery.bat0.percent".to_owned()));
        assert!(ids.contains(&"battery.bat0.cycles".to_owned()));
        assert!(ids.contains(&"peripheral.mx_master_4.battery".to_owned()));
        let label = &provider
            .metrics
            .iter()
            .find(|m| m.id.as_str() == "peripheral.mx_master_4.battery")
            .unwrap()
            .label;
        assert_eq!(label, "Battery: MX Master 4");
    }

    #[test]
    fn reads_cached_values() {
        let mut provider = provider_with(vec![("/bat", battery())]);
        let values = crate::test_support::read_all(&mut provider);
        assert_eq!(
            crate::test_support::value_of(&values, "battery.bat0.health"),
            Some(105.2)
        );
        let state = values
            .iter()
            .find(|(id, _)| id == "battery.bat0.state")
            .unwrap();
        assert_eq!(state.1, Value::Text("fully_charged".into()));
        // Time to empty is 0 while charged: not reported.
        assert!(crate::test_support::value_of(&values, "battery.bat0.time_to_empty").is_none());
    }

    #[test]
    fn a_charge_upower_does_not_know_is_not_a_value() {
        // The G304 only says "unknown": UPower's 50 % is a filler.
        let unknown = Device {
            model: "G304".into(),
            percentage: 50.0,
            battery_level: LEVEL_UNKNOWN,
            ..mouse()
        };
        let mut provider = provider_with(vec![
            ("/org/freedesktop/UPower/devices/mouse_a", mouse()),
            ("/org/freedesktop/UPower/devices/mouse_b", unknown),
        ]);
        let values = crate::test_support::read_all(&mut provider);
        assert_eq!(
            crate::test_support::value_of(&values, "peripheral.mx_master_4.battery"),
            Some(45.0)
        );
        assert!(crate::test_support::value_of(&values, "peripheral.g304.battery").is_none());
    }

    #[test]
    fn health_is_not_clamped_to_100() {
        let mut device = battery();
        device.energy_full = 73.72;
        device.energy_full_design = 70.07;
        let health = field_value(&device, Field::Health, &mut TextValue::default())
            .and_then(|v| v.as_number())
            .unwrap();
        assert!((health - 105.2).abs() < 0.1, "{health}");
    }

    #[test]
    fn duplicate_models_get_distinct_ids() {
        let provider = provider_with(vec![("/a", mouse()), ("/b", mouse())]);
        let ids: Vec<String> = provider.metrics.iter().map(|m| m.id.to_string()).collect();
        assert_eq!(
            ids,
            [
                "peripheral.mx_master_4.battery",
                "peripheral.mx_master_4_2.battery"
            ]
        );
    }
}
