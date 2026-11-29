// SPDX-License-Identifier: GPL-3.0-or-later

//! NVMe health (SMART) from UDisks2, without root.
//!
//! UDisks2 already reads the SMART log (every ten minutes) and announces
//! changes; this provider never talks to the drive itself. A background task
//! keeps a cache in sync with UDisks2's signals and reads copy from it.
//!
//! [`start_self_test`] is the only action: it asks UDisks2 for a short
//! self-test, which polkit authorizes with the administrator password
//! (ADR 0008). Its progress arrives as ordinary property changes.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use hwpulse_core::{Category, MetricDescriptor, Tier, Unit, Value};
use hwpulse_i18n::{mark, tr, trf};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use zbus::fdo::{ObjectManagerProxy, PropertiesProxy};
use zbus::names::InterfaceName;
use zbus::{OwnedObjectPath, OwnedVariant};

use crate::{ProviderError, Readings, SystemBus, descriptor, is_wanted};

const SERVICE: &str = "org.freedesktop.UDisks2";
const NVME: &str = "org.freedesktop.UDisks2.NVMe.Controller";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const PARTITION: &str = "org.freedesktop.UDisks2.Partition";
const RECONNECT_DELAY: Duration = Duration::from_secs(60);

/// Health data of one NVMe drive.
#[derive(Debug, Clone, Default, PartialEq)]
struct Drive {
    block: String,
    model: String,
    firmware: String,
    size: u64,
    power_on_hours: u64,
    critical_warnings: Vec<String>,
    selftest: String,
    selftest_remaining: i32,
    attributes: HashMap<String, f64>,
}

#[derive(Debug, Default)]
struct Shared {
    initialized: bool,
    generation: u64,
    drives: BTreeMap<String, Drive>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Field {
    Health,
    Attribute(&'static str, f64),
    PowerOn,
    SelfTest,
    Model,
    Firmware,
    Size,
}

/// `(field, id segment, label, unit)` offered for every NVMe drive.
const FIELDS: [(Field, &str, &str, Unit); 15] = [
    (Field::Health, "health", mark("Health status"), Unit::None),
    (
        Field::Attribute("percent_used", 1.0),
        "percent_used",
        mark("Lifespan used"),
        Unit::Percent,
    ),
    (
        Field::Attribute("avail_spare", 1.0),
        "available_spare",
        mark("Available spare blocks"),
        Unit::Percent,
    ),
    (
        Field::Attribute("total_data_written", 1.0),
        "data_written",
        mark("Total data written"),
        Unit::Bytes,
    ),
    (
        Field::Attribute("total_data_read", 1.0),
        "data_read",
        mark("Total data read"),
        Unit::Bytes,
    ),
    (
        Field::PowerOn,
        "power_on",
        mark("Power-on time"),
        Unit::Seconds,
    ),
    (
        Field::Attribute("power_cycles", 1.0),
        "power_cycles",
        mark("Power cycles"),
        Unit::Count,
    ),
    (
        Field::Attribute("unsafe_shutdowns", 1.0),
        "unsafe_shutdowns",
        mark("Unsafe shutdowns"),
        Unit::Count,
    ),
    (
        Field::Attribute("media_errors", 1.0),
        "media_errors",
        mark("Data integrity errors"),
        Unit::Count,
    ),
    (
        Field::Attribute("num_err_log_entries", 1.0),
        "error_log",
        mark("Error log entries"),
        Unit::Count,
    ),
    (
        Field::Attribute("warning_temp_time", 60.0),
        "warning_temp_time",
        mark("Time above the warning temperature"),
        Unit::Seconds,
    ),
    (
        Field::SelfTest,
        "selftest",
        mark("Last self-test"),
        Unit::None,
    ),
    (Field::Model, "model", mark("Model"), Unit::None),
    (Field::Firmware, "firmware", mark("Firmware"), Unit::None),
    (Field::Size, "capacity", mark("Capacity"), Unit::Bytes),
];

/// SMART health of NVMe drives from UDisks2.
#[derive(Debug)]
pub struct SmartProvider {
    shared: Arc<Mutex<Shared>>,
    task: JoinHandle<()>,
    seen_generation: u64,
    metrics: Vec<MetricDescriptor>,
    slots: Vec<(String, Field)>,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SmartProvider {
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

    fn rebuild(&mut self, drives: &BTreeMap<String, Drive>) {
        self.metrics.clear();
        self.slots.clear();
        let single = drives.len() == 1;
        for (path, drive) in drives {
            let suffix = if single {
                String::new()
            } else {
                format!(" ({})", drive.block)
            };
            for (field, segment, label, unit) in FIELDS {
                let segments: Vec<&str> = match field {
                    Field::Model | Field::Firmware | Field::Size => {
                        vec!["disk", &drive.block, segment]
                    }
                    _ => vec!["disk", &drive.block, "smart", segment],
                };
                if let Some(m) = descriptor(
                    &segments,
                    format!("{}{suffix}", tr(label)),
                    unit,
                    Category::Storage,
                    Tier::Event,
                ) {
                    self.metrics.push(m);
                    self.slots.push((path.clone(), field));
                }
            }
        }
    }
}

impl Drop for SmartProvider {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl crate::Provider for SmartProvider {
    fn name(&self) -> &'static str {
        "smart"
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
        let before = std::mem::take(&mut self.metrics);
        self.rebuild(&shared.drives);
        // UDisks2 reports every partition, filesystem and mount job, and
        // most leave the NVMe drives as they were: not news, or clients
        // would rebuild for each.
        !crate::same_ids(&before, &self.metrics)
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        let shared = lock(&self.shared);
        for (index, (path, field)) in self.slots.iter().enumerate() {
            if is_wanted(wanted, Some(index))
                && let Some(value) = shared.drives.get(path).and_then(|d| field_value(d, *field))
            {
                out.push(index, value);
            }
        }
        Ok(())
    }
}

fn field_value(drive: &Drive, field: Field) -> Option<Value> {
    let text = |t: String| Some(Value::Text(t.into()));
    match field {
        Field::Health => text(health_text(&drive.critical_warnings)),
        Field::Attribute(key, scale) => drive.attributes.get(key).map(|v| Value::Number(v * scale)),
        Field::PowerOn => Some(Value::Number(drive.power_on_hours as f64 * 3600.0)),
        Field::SelfTest => text(selftest_text(&drive.selftest, drive.selftest_remaining)),
        Field::Model => (!drive.model.is_empty()).then(|| Value::Text(drive.model.as_str().into())),
        Field::Firmware => {
            (!drive.firmware.is_empty()).then(|| Value::Text(drive.firmware.as_str().into()))
        }
        Field::Size => (drive.size > 0).then_some(Value::Number(drive.size as f64)),
    }
}

fn health_text(warnings: &[String]) -> String {
    if warnings.is_empty() {
        return tr("Healthy").to_owned();
    }
    let described: Vec<&str> = warnings
        .iter()
        .map(|w| match w.as_str() {
            "spare" => tr("low spare"),
            "temperature" => tr("temperature"),
            "degraded" => tr("degraded reliability"),
            "readonly" => tr("read-only"),
            "volatile_mem" => tr("volatile memory"),
            "pmr_readonly" => tr("read-only PMR"),
            other => other,
        })
        .collect();
    trf("Warning: {}", &[&described.join(", ")])
}

fn selftest_text(status: &str, remaining: i32) -> String {
    match status {
        "success" => tr("Passed").to_owned(),
        "inprogress" if remaining >= 0 => trf("In progress ({}% done)", &[&(100 - remaining)]),
        "inprogress" => tr("In progress").to_owned(),
        "aborted" | "ctrl_reset" | "ns_removed" | "aborted_format" => tr("Aborted").to_owned(),
        "fatal_error" | "unknown_seg_fail" | "known_seg_fail" | "error_unknown" => {
            tr("Failed").to_owned()
        }
        "" => tr("None recorded").to_owned(),
        other => other.to_owned(),
    }
}

fn number(value: &OwnedVariant) -> Option<f64> {
    if let Ok(v) = u64::try_from(value) {
        return Some(v as f64);
    }
    if let Ok(v) = u32::try_from(value) {
        return Some(f64::from(v));
    }
    if let Ok(v) = u16::try_from(value) {
        return Some(f64::from(v));
    }
    if let Ok(v) = u8::try_from(value) {
        return Some(f64::from(v));
    }
    if let Ok(v) = i64::try_from(value) {
        return Some(v as f64);
    }
    if let Ok(v) = i32::try_from(value) {
        return Some(f64::from(v));
    }
    f64::try_from(value).ok()
}

async fn run(shared: Arc<Mutex<Shared>>, changes: Arc<Notify>, bus: SystemBus) {
    let mut logged = false;
    loop {
        if let Err(error) = watch(&shared, &changes, &bus).await {
            let what = "UDisks2 unavailable; SMART data disabled for now";
            crate::log_unavailable(&mut logged, &error, what);
        }
        {
            let mut state = lock(&shared);
            state.initialized = true;
            if !state.drives.is_empty() {
                state.drives.clear();
                state.generation += 1;
            }
        }
        changes.notify_one();
        tokio::time::sleep(RECONNECT_DELAY).await;
    }
}

async fn watch(
    shared: &Arc<Mutex<Shared>>,
    changes: &Arc<Notify>,
    bus: &SystemBus,
) -> zbus::Result<()> {
    let connection = bus.connection().await?;
    let manager = ObjectManagerProxy::builder(&connection)
        .destination(SERVICE)
        .path("/org/freedesktop/UDisks2")
        .build()
        .await?;
    let mut added = manager.receive_interfaces_added().await?;
    let mut removed = manager.receive_interfaces_removed().await?;
    let mut watchers: Vec<JoinHandle<()>> = Vec::new();
    loop {
        for task in watchers.drain(..) {
            task.abort();
        }
        let drives = scan(&connection, &manager).await?;
        for path in drives.keys() {
            watchers.push(tokio::spawn(follow(
                connection.clone(),
                path.clone(),
                Arc::clone(shared),
            )));
        }
        {
            let mut state = lock(shared);
            state.drives = drives;
            state.initialized = true;
            state.generation += 1;
        }
        changes.notify_one();
        // A drive appeared or disappeared: scan again.
        tokio::select! {
            Some(_) = added.next() => {}
            Some(_) = removed.next() => {}
            else => return Err(zbus::Error::Failure("UDisks2 signal streams ended".into())),
        }
    }
}

type ManagedObjects = HashMap<
    OwnedObjectPath,
    HashMap<zbus::names::OwnedInterfaceName, HashMap<String, OwnedVariant>>,
>;

/// `(drive object path, block name such as nvme0n1)` of every NVMe drive's
/// whole-disk block device.
fn nvme_blocks(objects: &ManagedObjects) -> Vec<(OwnedObjectPath, String)> {
    let mut found = Vec::new();
    for interfaces in objects.values() {
        let Some(block) = interfaces.get(BLOCK) else {
            continue;
        };
        if interfaces.contains_key(PARTITION) {
            continue;
        }
        let Some(drive_path) = block
            .get("Drive")
            .and_then(|v| <&zbus::ObjectPath<'_>>::try_from(v).ok())
        else {
            continue;
        };
        let Some(drive_interfaces) = objects.get(&OwnedObjectPath::from(drive_path.to_owned()))
        else {
            continue;
        };
        if !drive_interfaces.contains_key(NVME) {
            continue;
        }
        let device = block
            .get("Device")
            .and_then(|v| Vec::<u8>::try_from(v.clone()).ok())
            .map_or_else(String::new, |bytes| {
                String::from_utf8_lossy(&bytes)
                    .trim_end_matches('\0')
                    .to_owned()
            });
        let name = device.rsplit('/').next().unwrap_or_default().to_owned();
        if !name.is_empty() {
            found.push((OwnedObjectPath::from(drive_path.to_owned()), name));
        }
    }
    found
}

/// Every NVMe drive with its whole-disk block device.
async fn scan(
    connection: &zbus::Connection,
    manager: &ObjectManagerProxy<'_>,
) -> zbus::Result<BTreeMap<String, Drive>> {
    let objects: ManagedObjects =
        crate::call_no_start(manager.inner(), "GetManagedObjects", &()).await?;
    let mut drives = BTreeMap::new();
    for (drive_path, name) in nvme_blocks(&objects) {
        let Some(drive_interfaces) = objects.get(&drive_path) else {
            continue;
        };
        let key = drive_path.to_string();
        let mut drive = Drive {
            block: name,
            ..Drive::default()
        };
        if let Some(props) = drive_interfaces.get(DRIVE) {
            let text = |k: &str| {
                props
                    .get(k)
                    .and_then(|v| <&str>::try_from(v).ok())
                    .unwrap_or_default()
                    .trim()
                    .to_owned()
            };
            drive.model = text("Model");
            drive.firmware = text("Revision");
            drive.size = props
                .get("Size")
                .and_then(|v| u64::try_from(v).ok())
                .unwrap_or(0);
        }
        update_health(connection, &key, &mut drive).await;
        drives.insert(key, drive);
    }
    Ok(drives)
}

/// Why a self-test could not start.
#[derive(Debug, thiserror::Error)]
pub enum SelfTestError {
    #[error("no NVMe drive named {0}")]
    UnknownDrive(String),
    #[error("the administrator password was not given")]
    NotAuthorized,
    #[error("a self-test is already running")]
    AlreadyRunning,
    #[error(transparent)]
    Bus(#[from] zbus::Error),
}

/// Starts a short self-test on the NVMe drive `disk` (`nvme0n1`). UDisks2
/// asks polkit, which shows the administrator password dialog; the call
/// returns once the test has started (it then runs for a few minutes).
/// A rare action: it uses a connection of its own, closed when done.
pub async fn start_self_test(disk: &str) -> Result<(), SelfTestError> {
    let connection = zbus::Connection::system().await?;
    let manager = ObjectManagerProxy::builder(&connection)
        .destination(SERVICE)
        .path("/org/freedesktop/UDisks2")
        .build()
        .await?;
    let objects = manager
        .get_managed_objects()
        .await
        .map_err(zbus::Error::from)?;
    let path = nvme_blocks(&objects)
        .into_iter()
        .find_map(|(path, name)| (name == disk).then_some(path))
        .ok_or_else(|| SelfTestError::UnknownDrive(disk.to_owned()))?;
    let controller = zbus::Proxy::new(&connection, SERVICE, path, NVME).await?;
    let options: HashMap<&str, zbus::Variant<'_>> = HashMap::new();
    let result = controller
        .call_with_flags::<_, _, ()>(
            "SmartSelftestStart",
            zbus::proxy::MethodFlags::ALLOW_INTERACTIVE_AUTH,
            &("short", options),
        )
        .await;
    match result {
        Ok(_) => {
            tracing::info!(disk, "SMART self-test started");
            Ok(())
        }
        Err(zbus::Error::MethodError(name, message, _)) => {
            tracing::info!(disk, error = %name, ?message, "SMART self-test not started");
            if name.contains("NotAuthorized") {
                Err(SelfTestError::NotAuthorized)
            } else if message
                .as_deref()
                .is_some_and(|m| m.contains("in progress") || m.contains("already"))
            {
                Err(SelfTestError::AlreadyRunning)
            } else {
                Err(SelfTestError::Bus(zbus::Error::Failure(
                    message.unwrap_or_else(|| name.to_string()),
                )))
            }
        }
        Err(error) => Err(error.into()),
    }
}

/// Reads the NVMe controller properties and SMART attributes.
async fn update_health(connection: &zbus::Connection, path: &str, drive: &mut Drive) {
    let result: zbus::Result<()> = async {
        let properties = PropertiesProxy::builder(connection)
            .destination(SERVICE)
            .path(path)
            .build()
            .await?;
        let props = properties
            .get_all(InterfaceName::from_static_str_unchecked(NVME))
            .await?;
        drive.power_on_hours = props
            .get("SmartPowerOnHours")
            .and_then(|v| u64::try_from(v).ok())
            .unwrap_or(0);
        drive.critical_warnings = props
            .get("SmartCriticalWarning")
            .and_then(|v| Vec::<String>::try_from(v.clone()).ok())
            .unwrap_or_default();
        props
            .get("SmartSelftestStatus")
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap_or_default()
            .clone_into(&mut drive.selftest);
        drive.selftest_remaining = props
            .get("SmartSelftestPercentRemaining")
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(-1);
        let controller = zbus::Proxy::new(connection, SERVICE, path.to_owned(), NVME).await?;
        let options: HashMap<&str, zbus::Variant<'_>> = HashMap::new();
        let attributes: HashMap<String, OwnedVariant> =
            controller.call("SmartGetAttributes", &(options,)).await?;
        drive.attributes = attributes
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), number(v)?)))
            .collect();
        Ok(())
    }
    .await;
    if let Err(error) = result {
        tracing::debug!(%error, path, "cannot read SMART data");
    }
}

/// Re-reads a drive whenever UDisks2 reports a property change (new SMART
/// data every ten minutes, self-test progress…).
async fn follow(connection: zbus::Connection, path: String, shared: Arc<Mutex<Shared>>) {
    let Ok(properties) = PropertiesProxy::builder(&connection)
        .destination(SERVICE)
        .path(path.as_str())
        .build()
        .await
    else {
        return;
    };
    let Ok(mut stream) = properties.receive_properties_changed().await else {
        return;
    };
    while stream.next().await.is_some() {
        let Some(mut drive) = lock(&shared).drives.get(&path).cloned() else {
            return;
        };
        update_health(&connection, &path, &mut drive).await;
        // Values only: the set of metrics is unchanged.
        lock(&shared).drives.insert(path.clone(), drive);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Provider;

    fn drive() -> Drive {
        let attributes = [
            ("percent_used", 7.0),
            ("avail_spare", 100.0),
            ("total_data_written", 63_489_081_344_000.0),
            ("unsafe_shutdowns", 452.0),
            ("warning_temp_time", 0.0),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        Drive {
            block: "nvme0n1".into(),
            model: "KINGSTON SFYRS1000G".into(),
            firmware: "EIFK31.6".into(),
            size: 1_000_204_886_016,
            power_on_hours: 16_631,
            selftest: "success".into(),
            attributes,
            ..Drive::default()
        }
    }

    fn provider_with(drives: Vec<Drive>) -> SmartProvider {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let shared = Shared {
            initialized: true,
            generation: 1,
            drives: drives
                .into_iter()
                .enumerate()
                .map(|(i, d)| (format!("/drive{i}"), d))
                .collect(),
        };
        let mut provider = SmartProvider {
            shared: Arc::new(Mutex::new(shared)),
            task: runtime.spawn(async {}),
            seen_generation: 0,
            metrics: Vec::new(),
            slots: Vec::new(),
        };
        assert!(provider.refresh());
        provider
    }

    #[test]
    fn reports_health_like_smartctl() {
        let mut provider = provider_with(vec![drive()]);
        let values = crate::test_support::read_all(&mut provider);
        let number = |id: &str| crate::test_support::value_of(&values, id);
        let text = |id: &str| {
            values
                .iter()
                .find(|(i, _)| i == id)
                .map(|(_, v)| v.to_string())
        };
        assert_eq!(number("disk.nvme0n1.smart.percent_used"), Some(7.0));
        assert_eq!(number("disk.nvme0n1.smart.unsafe_shutdowns"), Some(452.0));
        assert_eq!(
            number("disk.nvme0n1.smart.power_on"),
            Some(16_631.0 * 3600.0)
        );
        assert_eq!(
            text("disk.nvme0n1.smart.health").as_deref(),
            Some("Healthy")
        );
        assert_eq!(
            text("disk.nvme0n1.smart.selftest").as_deref(),
            Some("Passed")
        );
        assert_eq!(
            text("disk.nvme0n1.model").as_deref(),
            Some("KINGSTON SFYRS1000G")
        );
        let label = &provider
            .metrics
            .iter()
            .find(|m| m.id.as_str() == "disk.nvme0n1.smart.percent_used")
            .unwrap()
            .label;
        assert_eq!(label, "Lifespan used");
    }

    #[test]
    fn warnings_and_self_test_progress() {
        assert_eq!(
            health_text(&["spare".into(), "temperature".into()]),
            "Warning: low spare, temperature"
        );
        assert_eq!(selftest_text("inprogress", 30), "In progress (70% done)");
        assert_eq!(selftest_text("", -1), "None recorded");
    }

    #[test]
    fn several_drives_are_disambiguated() {
        let mut second = drive();
        second.block = "nvme1n1".into();
        let provider = provider_with(vec![drive(), second]);
        let label = &provider
            .metrics
            .iter()
            .find(|m| m.id.as_str() == "disk.nvme1n1.smart.percent_used")
            .unwrap()
            .label;
        assert_eq!(label, "Lifespan used (nvme1n1)");
    }

    #[test]
    fn only_a_drive_coming_or_going_is_news() {
        let mut provider = provider_with(vec![drive()]);
        let bump = |provider: &SmartProvider| lock(&provider.shared).generation += 1;

        // A USB stick's partitions and mount jobs: UDisks2 is scanned
        // again and the NVMe drive is still the only one.
        bump(&provider);
        assert!(!provider.refresh());

        let mut second = drive();
        second.block = "nvme1n1".into();
        lock(&provider.shared)
            .drives
            .insert("/drive1".into(), second);
        bump(&provider);
        assert!(provider.refresh());
        assert!(
            provider
                .metrics
                .iter()
                .any(|m| m.id.as_str() == "disk.nvme1n1.smart.percent_used")
        );
    }
}
