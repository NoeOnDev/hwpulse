// SPDX-License-Identifier: GPL-3.0-or-later

//! HwPulse user daemon.
//!
//! Reads hardware metrics only while some client is subscribed to them and
//! serves them on the session bus as `io.github.NoeOnDev.HwPulse.Daemon`.

mod alerts;
mod config;
mod gpu_processes;
mod notify;
mod power;
mod screen;
mod service;
mod state;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, bail};
use futures_util::StreamExt;
use hwpulse_proto::{DAEMON_BUS_NAME, DAEMON_OBJECT_PATH};
use hwpulse_providers::{DiscoveryOptions, SysRoot, SystemBus};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::Notify;
use tracing_subscriber::EnvFilter;
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, Message};

use crate::alerts::{ALERT_INTERVAL_MS, Alerts};
use crate::config::Paths;
use crate::gpu_processes::GpuProcesses;
use crate::notify::Notifier;
use crate::power::PowerState;
use crate::service::{Service, lock, wall_ms};
use crate::state::State;

/// Owner of the daemon's own subscription for alerts.
const ALERTS_OWNER: &str = "@alerts";

/// Longest wait for asynchronous providers before serving clients.
const DISCOVERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
/// Longest wait for the notification server to take an alert.
const NOTIFY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

const USAGE: &str = "\
Usage: hwpulsed [--sysroot DIR]

  --sysroot DIR  read /sys and /proc under DIR (a captured fixture) instead
                 of the real system; NVML and UPower are disabled
  --version      print the version
  --help         print this help";

struct Args {
    sysroot: Option<PathBuf>,
}

fn parse_args() -> anyhow::Result<Option<Args>> {
    let mut args = Args { sysroot: None };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--sysroot" => {
                args.sysroot = Some(iter.next().context("--sysroot needs a directory")?.into());
            }
            "--version" => {
                tracing::info!("hwpulsed {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--help" | "-h" => {
                tracing::info!("{USAGE}");
                return Ok(None);
            }
            other => bail!("unknown argument {other:?}\n{USAGE}"),
        }
    }
    Ok(Some(args))
}

fn main() -> anyhow::Result<()> {
    // Alert names, notifications and the errors sent to clients are in the
    // user's language; the log stays in English.
    hwpulse_i18n::init();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .init();
    let Some(args) = parse_args()? else {
        return Ok(());
    };

    // One thread is enough: every read takes micro- to milliseconds, and a
    // single thread needs no synchronization and wakes the CPU less.
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("cannot start the Tokio runtime")?
        .block_on(run(args))
}

async fn run(args: Args) -> anyhow::Result<()> {
    ensure_not_running().await?;
    let changes = Arc::new(Notify::new());
    let fixture = args.sysroot.is_some();
    let options = DiscoveryOptions {
        root: args.sysroot.map_or_else(SysRoot::host, SysRoot::new),
        nvidia: !fixture,
        upower: !fixture,
        privileged: !fixture,
        changes: Arc::clone(&changes),
        system_bus: SystemBus::default(),
    };
    let system_bus = options.system_bus.clone();
    let discovered = hwpulse_providers::discover(&options);
    let logitech = discovered.logitech;
    let state = Arc::new(Mutex::new(State::new(discovered.providers)));
    let wake = Arc::new(Notify::new());
    wait_for_discovery(&state, &changes).await;

    let (paths, alerts) = start_alerts(fixture, &state);
    let rules_changed = Arc::new(Notify::new());
    let (power, power_changed) = start_power(fixture, paths.as_ref(), &system_bus);

    let service = Service {
        state: Arc::clone(&state),
        wake: Arc::clone(&wake),
        alerts: Arc::clone(&alerts),
        paths: paths.clone(),
        rules_changed: Arc::clone(&rules_changed),
        power: Arc::clone(&power),
        power_changed: Arc::clone(&power_changed),
        logitech,
        gpu_processes: Arc::new(GpuProcesses::new(&options.root, options.nvidia)),
    };
    let connection = serve(service).await?;
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        metrics = lock(&state).descriptors().count(),
        "hwpulsed ready on {DAEMON_BUS_NAME}"
    );

    let bus_closed = spawn_bus_watchers(&connection, &system_bus, &state, &wake, fixture);

    let mut terminate = signal(SignalKind::terminate()).context("cannot watch SIGTERM")?;
    let mut interrupt = signal(SignalKind::interrupt()).context("cannot watch SIGINT")?;
    let emitter = SignalEmitter::new(&connection, DAEMON_OBJECT_PATH)?;
    let mut notifier = Notifier::new(connection.clone());

    let mut samples = Vec::new();
    loop {
        let next = send_samples(&state, &connection, &mut samples).await;
        check_alerts(&state, &alerts, paths.as_ref(), &mut notifier, &emitter).await;

        let sleep = async {
            match next {
                Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = sleep => {}
            () = wake.notified() => {}
            () = changes.notified() => {
                if lock(&state).refresh() {
                    tracing::info!(metrics = lock(&state).descriptors().count(), "metrics changed");
                    if !fixture {
                        sync_alerts(&state, &alerts);
                    }
                    if let Err(error) = Service::metrics_changed(&emitter).await {
                        tracing::debug!(%error, "cannot announce metric changes");
                    }
                }
            }
            () = power_changed.notified() => {
                let power = *lock(&power);
                lock(&state).set_slowdown(power.slowdown());
                tracing::info!(saving = power.saving(), "power state applied");
                if let Err(error) = Service::power_changed(&emitter).await {
                    tracing::debug!(%error, "cannot announce power changes");
                }
            }
            () = rules_changed.notified() => {
                sync_alerts(&state, &alerts);
                if let Err(error) = Service::alerts_changed(&emitter).await {
                    tracing::debug!(%error, "cannot announce alert changes");
                }
            }
            () = bus_closed.notified() => {
                tracing::info!("the session bus closed");
                break;
            }
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
        }
    }
    tracing::info!("hwpulsed stopping");
    Ok(())
}

/// Serves the interface under the daemon's name on the session bus.
async fn serve(service: Service) -> anyhow::Result<Connection> {
    zbus::connection::Builder::session()
        .serve_at(DAEMON_OBJECT_PATH, service)
        .name(DAEMON_BUS_NAME)
        // One daemon per session: a second one must fail instead of taking
        // the name and leaving the first running unseen (both would send
        // the same alerts).
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .build()
        .await
        .with_context(|| {
            format!("cannot own {DAEMON_BUS_NAME} on the session bus (already running?)")
        })
}

/// Does the reads that are due and sends each subscriber its values, every
/// signal in as few writes as the socket allows. Returns when the next
/// thing is due. `samples` is a buffer kept between calls.
async fn send_samples(
    state: &Mutex<State>,
    connection: &Connection,
    samples: &mut Vec<Message>,
) -> Option<Instant> {
    let next = lock(state).tick(
        Instant::now(),
        wall_ms(),
        |emission| match service::sample_message(&emission) {
            Ok(message) => samples.push(message),
            Err(error) => tracing::debug!(%error, owner = emission.owner, "cannot build sample"),
        },
    );
    if let Err(error) = connection.send_all(samples).await {
        tracing::debug!(%error, "cannot send samples");
    }
    samples.clear();
    next
}

/// Starts following the power source; the saver choice comes from
/// `daemon.toml` (default: enabled).
fn start_power(
    fixture: bool,
    paths: Option<&Paths>,
    bus: &SystemBus,
) -> (Arc<Mutex<PowerState>>, Arc<Notify>) {
    let power = Arc::new(Mutex::new(PowerState {
        on_battery: false,
        power_saver: false,
        saver_enabled: paths
            .and_then(|p| p.load_daemon().battery_saver)
            .unwrap_or(true),
    }));
    let changed = Arc::new(Notify::new());
    if !fixture {
        tokio::spawn(power::watch(
            Arc::clone(&power),
            Arc::clone(&changed),
            bus.clone(),
        ));
        tokio::spawn(power::watch_profile(
            Arc::clone(&power),
            Arc::clone(&changed),
            bus.clone(),
        ));
    }
    (power, changed)
}

/// Loads the alert settings and subscribes what the rules watch. Fixtures
/// are a test bench: no alerts and no files there.
fn start_alerts(fixture: bool, state: &Mutex<State>) -> (Option<Paths>, Arc<Mutex<Alerts>>) {
    let paths = if fixture { None } else { Paths::from_env() };
    let alerts = paths.as_ref().map_or_else(Alerts::default, |p| {
        Alerts::new(p.load_settings(), p.load_baseline())
    });
    let alerts = Arc::new(Mutex::new(alerts));
    if !fixture {
        sync_alerts(state, &alerts);
    }
    (paths, alerts)
}

/// Matches the alert rules against the current metrics and keeps the ones
/// they need read.
fn sync_alerts(state: &Mutex<State>, alerts: &Mutex<Alerts>) {
    let mut state = lock(state);
    let metrics = lock(alerts).resolve(state.descriptors());
    tracing::debug!(metrics = metrics.len(), "alert rules resolved");
    state.set_internal(ALERTS_OWNER, metrics, ALERT_INTERVAL_MS, Instant::now());
}

/// Evaluates the values read in this cycle and sends the notifications.
async fn check_alerts(
    state: &Mutex<State>,
    alerts: &Mutex<Alerts>,
    paths: Option<&Paths>,
    notifier: &mut Notifier,
    emitter: &SignalEmitter<'_>,
) {
    let (notices, baseline, active_changed) = {
        let state = lock(state);
        let mut alerts = lock(alerts);
        let notices = alerts.evaluate(|id| state.latest(id));
        let baseline = alerts.take_baseline_change().cloned();
        (notices, baseline, alerts.take_active_change())
    };
    if let (Some(baseline), Some(paths)) = (baseline, paths)
        && let Err(error) = paths.save_baseline(&baseline)
    {
        tracing::warn!(%error, "cannot save alert counters");
    }
    for notice in &notices {
        // A busy or hung notification server must not stop the readings.
        if tokio::time::timeout(NOTIFY_TIMEOUT, notifier.send(notice))
            .await
            .is_err()
        {
            tracing::warn!("the notification server did not answer in time");
        }
    }
    if (active_changed || !notices.is_empty())
        && let Err(error) = Service::alerts_changed(emitter).await
    {
        tracing::debug!(%error, "cannot announce alert changes");
    }
}

/// Gives asynchronous providers (UPower) a moment to enumerate devices, so
/// the first client — often the one that started us through D-Bus
/// activation — already sees every metric.
async fn wait_for_discovery(state: &Mutex<State>, changes: &Notify) {
    let deadline = tokio::time::Instant::now() + DISCOVERY_TIMEOUT;
    while !lock(state).ready() {
        if tokio::time::timeout_at(deadline, changes.notified())
            .await
            .is_err()
        {
            tracing::warn!("some providers are still discovering; continuing without them");
            break;
        }
    }
    lock(state).refresh();
}

/// Follows the clients leaving the bus and, on a real session, the screen
/// lock.
fn spawn_bus_watchers(
    connection: &Connection,
    system_bus: &SystemBus,
    state: &Arc<Mutex<State>>,
    wake: &Arc<Notify>,
    fixture: bool,
) -> Arc<Notify> {
    let bus_closed = Arc::new(Notify::new());
    tokio::spawn(forget_departed_clients(
        connection.clone(),
        Arc::clone(state),
        Arc::clone(wake),
        Arc::clone(&bus_closed),
    ));
    if !fixture {
        tokio::spawn(screen::watch(
            Arc::clone(state),
            Arc::clone(wake),
            system_bus.clone(),
        ));
    }
    bus_closed
}

/// Fails if another daemon owns the bus name already. Checked before
/// touching any device: a second daemon must stop here, not after reading
/// every device, or a restart loop (systemd retries a failed start) would
/// query the hardware, Logitech devices included, every few seconds (ADR
/// 0019). The name is still claimed atomically later; this only spares the
/// discovery.
async fn ensure_not_running() -> anyhow::Result<()> {
    let connection = Connection::session()
        .await
        .context("cannot connect to the session bus")?;
    let bus = zbus::fdo::DBusProxy::new(&connection).await?;
    if bus
        .name_has_owner(BusName::try_from(DAEMON_BUS_NAME)?)
        .await?
    {
        anyhow::bail!("{DAEMON_BUS_NAME} is already owned on the session bus (already running?)");
    }
    Ok(())
}

/// Cancels the subscriptions of clients that disconnect from the bus, so a
/// crashed client never keeps sensors being read.
async fn forget_departed_clients(
    connection: Connection,
    state: Arc<Mutex<State>>,
    wake: Arc<Notify>,
    bus_closed: Arc<Notify>,
) {
    let result: zbus::Result<()> = async {
        let bus = zbus::fdo::DBusProxy::new(&connection).await?;
        // Only departures (no new owner): the bus does not wake the daemon
        // for every name that appears in the session.
        let mut changes = bus.receive_name_owner_changed_with_args(&[(2, "")]).await?;
        while let Some(signal) = changes.next().await {
            let Ok(args) = signal.args() else { continue };
            let name = args.name.as_str();
            if args.new_owner.is_none() && name.starts_with(':') {
                let removed = lock(&state).remove_owner(name);
                if removed > 0 {
                    tracing::debug!(client = name, removed, "client left; subscriptions dropped");
                    wake.notify_one();
                }
            }
        }
        Ok(())
    }
    .await;
    if let Err(error) = result {
        tracing::warn!(%error, "cannot track departing clients");
    }
    // The stream ends with the connection: the session is over, and a
    // daemon left behind would keep reading the alerts for nobody.
    bus_closed.notify_one();
}
