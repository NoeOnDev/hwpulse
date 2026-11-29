// SPDX-License-Identifier: GPL-3.0-or-later

//! Metrics from the optional privileged service (`hwpulse-privd`): CPU and
//! platform power, per-engine iGPU usage and memory module details.
//!
//! The service lives on the system bus and is started on demand. A
//! background task asks it for power and engine usage once per second, but
//! only while some of those metrics were read in the last few seconds;
//! otherwise it sleeps and the service exits on its own after a minute.
//! When the service is not installed, this provider simply offers nothing.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit, Value};
use hwpulse_i18n::{tr, trf};
use hwpulse_proto::{MemoryArrayInfo, MemoryModuleInfo, PrivilegedProxy};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::{ProviderError, Readings, SystemBus, descriptor, is_wanted};

/// A fetched value older than this is not served: after a pause it would
/// be the power of minutes ago, shown as current.
const STALE_AFTER: Duration = Duration::from_secs(3);
/// First wait before asking the service again after it did not answer,
/// and the longest one.
const RETRY_FIRST: Duration = Duration::from_secs(60);
const RETRY_MAX: Duration = Duration::from_mins(30);

#[derive(Debug, Default)]
struct Shared {
    initialized: bool,
    generation: u64,
    power_domains: Vec<String>,
    engines: Vec<String>,
    memory: Option<(MemoryArrayInfo, Vec<MemoryModuleInfo>)>,
    power: HashMap<String, f64>,
    busy: HashMap<String, f64>,
    want_power: bool,
    want_engines: bool,
    /// When `power` and `busy` were last fetched from the service.
    fetched_at: Option<Instant>,
}

#[derive(Debug, Clone)]
enum Slot {
    Power(String),
    Engine(String),
    Static(Value),
}

/// Metrics served by `hwpulse-privd`.
#[derive(Debug)]
pub struct PrivilegedProvider {
    shared: Arc<Mutex<Shared>>,
    wake: Arc<Notify>,
    task: JoinHandle<()>,
    seen_generation: u64,
    metrics: Vec<MetricDescriptor>,
    slots: Vec<Slot>,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl PrivilegedProvider {
    /// Starts the background task; `changes` is notified once the service
    /// answered (or turned out to be missing).
    pub fn spawn(changes: Arc<Notify>, bus: SystemBus) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let wake = Arc::new(Notify::new());
        let task = tokio::spawn(run(Arc::clone(&shared), Arc::clone(&wake), changes, bus));
        Self {
            shared,
            wake,
            task,
            seen_generation: 0,
            metrics: Vec::new(),
            slots: Vec::new(),
        }
    }

    fn rebuild(&mut self, shared: &Shared) {
        let specs = power_specs(&shared.power_domains)
            .into_iter()
            .chain(engine_specs(&shared.engines))
            .chain(
                shared
                    .memory
                    .iter()
                    .flat_map(|(array, modules)| memory_specs(array, modules)),
            );
        self.metrics.clear();
        self.slots.clear();
        for spec in specs {
            let tier = if matches!(spec.slot, Slot::Static(_)) {
                Tier::Slow
            } else {
                Tier::Bar
            };
            let segments: Vec<&str> = spec.segments.iter().map(String::as_str).collect();
            if let Some(m) = descriptor(&segments, spec.label, spec.unit, spec.category, tier) {
                self.metrics.push(m);
                self.slots.push(spec.slot);
            }
        }
    }
}

/// A metric to offer, before it becomes a descriptor.
struct Spec {
    segments: Vec<String>,
    label: String,
    unit: Unit,
    category: Category,
    slot: Slot,
}

impl Spec {
    fn new(
        segments: &[&str],
        label: impl Into<String>,
        unit: Unit,
        category: Category,
        slot: Slot,
    ) -> Self {
        Self {
            segments: segments.iter().map(|s| (*s).to_owned()).collect(),
            label: label.into(),
            unit,
            category,
            slot,
        }
    }
}

fn power_specs(domains: &[String]) -> Vec<Spec> {
    domains
        .iter()
        .filter_map(|domain| {
            let (segments, label, category): (&[&str], &str, Category) = match domain.as_str() {
                "package" => (&["cpu", "power"], tr("Processor power"), Category::Cpu),
                "cores" => (
                    &["cpu", "power_cores"],
                    tr("Processor cores power"),
                    Category::Cpu,
                ),
                "uncore" => (&["gpu", "intel0", "power"], tr("iGPU power"), Category::Gpu),
                "platform" => (
                    &["power", "system"],
                    tr("Total system power (psys)"),
                    Category::Power,
                ),
                "dram" => (&["memory", "power"], tr("RAM power"), Category::Memory),
                _ => return None,
            };
            Some(Spec::new(
                segments,
                label,
                Unit::Watts,
                category,
                Slot::Power(domain.clone()),
            ))
        })
        .collect()
}

fn engine_specs(engines: &[String]) -> Vec<Spec> {
    engines
        .iter()
        .filter_map(|engine| {
            let label = match engine.as_str() {
                "render" => tr("iGPU: 3D rendering"),
                "copy" => tr("iGPU: memory copy"),
                "video" => tr("iGPU: video decoding"),
                "video_enhance" => tr("iGPU: video processing"),
                _ => return None,
            };
            let segments = ["gpu", "intel0", engine.as_str()];
            Some(Spec::new(
                &segments,
                label,
                Unit::Percent,
                Category::Gpu,
                Slot::Engine(engine.clone()),
            ))
        })
        .collect()
}

fn memory_specs(array: &MemoryArrayInfo, modules: &[MemoryModuleInfo]) -> Vec<Spec> {
    let number = |n: f64| Slot::Static(Value::Number(n));
    let text = |t: &str| Slot::Static(Value::Text(t.into()));
    let m = Category::Memory;
    let (max_capacity, slots, ecc) = array;
    let mut specs = Vec::new();
    if *max_capacity > 0 {
        specs.push(Spec::new(
            &["memory", "max_capacity"],
            tr("Maximum supported capacity"),
            Unit::Bytes,
            m,
            number(*max_capacity as f64),
        ));
    }
    if *slots > 0 {
        specs.push(Spec::new(
            &["memory", "slots"],
            tr("Memory slots"),
            Unit::Count,
            m,
            number(f64::from(*slots)),
        ));
        specs.push(Spec::new(
            &["memory", "slots_used"],
            tr("Slots in use"),
            Unit::Count,
            m,
            number(modules.len() as f64),
        ));
    }
    if !ecc.is_empty() {
        specs.push(Spec::new(
            &["memory", "ecc"],
            tr("Error correction (ECC)"),
            Unit::None,
            m,
            text(ecc),
        ));
    }
    for (index, module) in modules.iter().enumerate() {
        let (locator, _bank, size, kind, form, speed, configured, maker, part, rank, mv) = module;
        let n = (index + 1).to_string();
        let mut field = |segment: &str, what: &str, unit: Unit, slot: Slot| {
            specs.push(Spec::new(
                &["memory", "module", &n, segment],
                trf("Module {}: {}", &[&n, &what]),
                unit,
                m,
                slot,
            ));
        };
        field("size", tr("size"), Unit::Bytes, number(*size as f64));
        let kind = [kind.as_str(), form.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !kind.is_empty() {
            field("type", tr("type"), Unit::None, text(&kind));
        }
        if *speed > 0 {
            field(
                "speed",
                tr("maximum speed"),
                Unit::MegatransfersPerSecond,
                number(f64::from(*speed)),
            );
        }
        if *configured > 0 {
            field(
                "configured_speed",
                tr("configured speed"),
                Unit::MegatransfersPerSecond,
                number(f64::from(*configured)),
            );
        }
        for (segment, what, value) in [
            ("manufacturer", tr("manufacturer"), maker),
            ("part", tr("model"), part),
            ("slot", tr("slot"), locator),
        ] {
            if !value.is_empty() {
                field(segment, what, Unit::None, text(value));
            }
        }
        if *rank > 0 {
            field("rank", tr("ranks"), Unit::Count, number(f64::from(*rank)));
        }
        if *mv > 0 {
            field(
                "voltage",
                tr("voltage"),
                Unit::Volts,
                number(f64::from(*mv) / 1000.0),
            );
        }
    }
    specs
}

impl Drop for PrivilegedProvider {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl crate::Provider for PrivilegedProvider {
    fn name(&self) -> &'static str {
        "privileged"
    }

    fn tier(&self) -> Tier {
        Tier::Bar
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
        self.rebuild(&shared);
        true
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        let mut shared = lock(&self.shared);
        let fresh = shared
            .fetched_at
            .is_some_and(|at| at.elapsed() < STALE_AFTER);
        let mut want_power = false;
        let mut want_engines = false;
        for (index, slot) in self.slots.iter().enumerate() {
            if !is_wanted(wanted, Some(index)) {
                continue;
            }
            let value = match slot {
                Slot::Power(domain) => {
                    want_power = true;
                    fresh
                        .then(|| plausible_power(&shared.power, domain))
                        .flatten()
                        .map(Value::Number)
                }
                Slot::Engine(engine) => {
                    want_engines = true;
                    fresh
                        .then(|| shared.busy.get(engine).map(|b| Value::Number(*b)))
                        .flatten()
                }
                Slot::Static(value) => Some(value.clone()),
            };
            if let Some(value) = value {
                out.push(index, value);
            }
        }
        // One fetch per read, on the scheduler's own wake-up: no timer of
        // its own (rule 4). The value fetched now is served next time.
        if want_power || want_engines {
            shared.want_power = want_power;
            shared.want_engines = want_engines;
            drop(shared);
            self.wake.notify_one();
        }
        Ok(())
    }
}

/// The power of `domain`, unless it cannot be true. The firmware of some
/// laptops leaves the counter of the whole machine (psys) almost still: a
/// computer that draws less than its own processor is not shown at all,
/// rather than as "0.1 W".
fn plausible_power(power: &HashMap<String, f64>, domain: &str) -> Option<f64> {
    let watts = *power.get(domain)?;
    let below_its_part =
        domain == "platform" && power.get("package").is_some_and(|package| watts < *package);
    (!below_its_part).then_some(watts)
}

async fn run(shared: Arc<Mutex<Shared>>, wake: Arc<Notify>, changes: Arc<Notify>, bus: SystemBus) {
    // Calling the service starts it through D-Bus activation if installed.
    // A failure (the system bus slow at login, the package installed
    // later) is retried, less and less often.
    let mut delay = RETRY_FIRST;
    let mut logged = false;
    let proxy = loop {
        match describe(&shared, &bus).await {
            Ok(proxy) => break proxy,
            Err(error) => {
                let what = "privileged service not available; its metrics are disabled for now";
                crate::log_unavailable(&mut logged, &error, what);
                if !std::mem::replace(&mut lock(&shared).initialized, true) {
                    changes.notify_one();
                }
                tokio::time::sleep(delay).await;
                delay = (delay * 5).min(RETRY_MAX);
            }
        }
    };
    changes.notify_one();
    loop {
        wake.notified().await;
        let (want_power, want_engines) = {
            let s = lock(&shared);
            (s.want_power, s.want_engines)
        };
        if want_power && let Ok(power) = proxy.get_power().await {
            lock(&shared).power = power;
        }
        if want_engines && let Ok(busy) = proxy.get_gpu_engines().await {
            lock(&shared).busy = busy;
        }
        lock(&shared).fetched_at = Some(Instant::now());
    }
}

/// Connects to the service and records what it offers.
async fn describe(
    shared: &Mutex<Shared>,
    bus: &SystemBus,
) -> zbus::Result<PrivilegedProxy<'static>> {
    let connection = bus.connection().await?;
    let proxy = PrivilegedProxy::new(&connection).await?;
    let (power_domains, engines, _modules) = proxy.get_capabilities().await?;
    let memory = proxy.get_memory().await.ok();
    let mut s = lock(shared);
    s.power_domains = power_domains;
    s.engines = engines;
    s.memory = memory;
    s.initialized = true;
    s.generation += 1;
    Ok(proxy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Provider;

    fn provider_with(shared: Shared) -> PrivilegedProvider {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut provider = PrivilegedProvider {
            shared: Arc::new(Mutex::new(Shared {
                generation: 1,
                initialized: true,
                ..shared
            })),
            wake: Arc::new(Notify::new()),
            task: runtime.spawn(async {}),
            seen_generation: 0,
            metrics: Vec::new(),
            slots: Vec::new(),
        };
        assert!(provider.refresh());
        provider
    }

    fn module() -> MemoryModuleInfo {
        (
            "Bottom - Slot 1 (left)".into(),
            "BANK 0".into(),
            16 * 1024 * 1024 * 1024,
            "DDR4".into(),
            "SODIMM".into(),
            3200,
            3200,
            "Kingston".into(),
            "KF3200C20S4/16G".into(),
            1,
            1200,
        )
    }

    #[test]
    fn describes_power_engines_and_modules() {
        let provider = provider_with(Shared {
            power_domains: vec!["package".into(), "uncore".into(), "platform".into()],
            engines: vec!["render".into(), "video".into()],
            memory: Some((
                (32 * 1024 * 1024 * 1024, 2, "None".into()),
                vec![module(), module()],
            )),
            ..Shared::default()
        });
        let ids: Vec<&str> = provider.metrics.iter().map(|m| m.id.as_str()).collect();
        for expected in [
            "cpu.power",
            "gpu.intel0.power",
            "power.system",
            "gpu.intel0.render",
            "gpu.intel0.video",
            "memory.slots",
            "memory.slots_used",
            "memory.module.1.size",
            "memory.module.2.part",
            "memory.module.1.type",
        ] {
            assert!(ids.contains(&expected), "{expected} missing from {ids:?}");
        }
    }

    #[test]
    fn reads_cached_values_and_requests_polling() {
        let mut provider = provider_with(Shared {
            power_domains: vec!["package".into()],
            memory: Some(((0, 0, String::new()), vec![module()])),
            ..Shared::default()
        });
        {
            let mut shared = lock(&provider.shared);
            shared.power.insert("package".into(), 19.6);
            shared.fetched_at = Some(Instant::now());
        }
        let values = crate::test_support::read_all(&mut provider);
        assert_eq!(
            crate::test_support::value_of(&values, "cpu.power"),
            Some(19.6)
        );
        let kind = values
            .iter()
            .find(|(id, _)| id == "memory.module.1.type")
            .unwrap();
        assert_eq!(kind.1, Value::Text("DDR4 SODIMM".into()));
        let shared = lock(&provider.shared);
        assert!(shared.want_power);
    }

    #[test]
    fn a_machine_cannot_draw_less_than_its_processor() {
        let power = |platform: f64| -> HashMap<String, f64> {
            [
                ("package".to_owned(), 30.0),
                ("platform".to_owned(), platform),
            ]
            .into()
        };
        // A counter the firmware does not move: not a reading.
        assert_eq!(plausible_power(&power(0.1), "platform"), None);
        assert_eq!(plausible_power(&power(0.1), "package"), Some(30.0));
        assert_eq!(plausible_power(&power(48.5), "platform"), Some(48.5));
        // Without the processor's to compare with, it is taken as it is.
        let alone: HashMap<String, f64> = [("platform".to_owned(), 0.1)].into();
        assert_eq!(plausible_power(&alone, "platform"), Some(0.1));
    }
}
