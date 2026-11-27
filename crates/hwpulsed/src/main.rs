// SPDX-License-Identifier: GPL-3.0-or-later

//! HwPulse user daemon.
//!
//! Reads hardware metrics only while some client is subscribed to them and
//! serves them on the session bus as `dev.hwpulse.Daemon`.

mod service;
mod state;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, bail};
use futures_util::StreamExt;
use hwpulse_proto::{DAEMON_BUS_NAME, DAEMON_OBJECT_PATH, value_to_variant};
use hwpulse_providers::{DiscoveryOptions, SysRoot};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::Notify;
use tracing_subscriber::EnvFilter;
use zbus::Connection;
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;

use crate::service::{Service, lock, wall_ms};
use crate::state::State;

/// Longest wait for asynchronous providers before serving clients.
const DISCOVERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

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
    let changes = Arc::new(Notify::new());
    let fixture = args.sysroot.is_some();
    let options = DiscoveryOptions {
        root: args.sysroot.map_or_else(SysRoot::host, SysRoot::new),
        nvidia: !fixture,
        upower: !fixture,
        privileged: !fixture,
        changes: Arc::clone(&changes),
    };
    let providers = hwpulse_providers::discover(&options);
    let state = Arc::new(Mutex::new(State::new(providers)));
    let wake = Arc::new(Notify::new());
    wait_for_discovery(&state, &changes).await;

    let service = Service {
        state: Arc::clone(&state),
        wake: Arc::clone(&wake),
    };
    let connection = zbus::connection::Builder::session()
        .serve_at(DAEMON_OBJECT_PATH, service)
        .name(DAEMON_BUS_NAME)
        .build()
        .await
        .with_context(|| {
            format!("cannot own {DAEMON_BUS_NAME} on the session bus (already running?)")
        })?;
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        metrics = lock(&state).descriptors().count(),
        "hwpulsed ready on {DAEMON_BUS_NAME}"
    );

    tokio::spawn(forget_departed_clients(
        connection.clone(),
        Arc::clone(&state),
        Arc::clone(&wake),
    ));

    let mut terminate = signal(SignalKind::terminate()).context("cannot watch SIGTERM")?;
    let mut interrupt = signal(SignalKind::interrupt()).context("cannot watch SIGINT")?;
    let emitter = SignalEmitter::new(&connection, DAEMON_OBJECT_PATH)?;

    loop {
        let (emissions, next) = lock(&state).tick(Instant::now(), wall_ms());
        for emission in emissions {
            let values: HashMap<String, zbus::OwnedVariant> = emission
                .values
                .iter()
                .map(|(id, value)| (id.to_string(), value_to_variant(value)))
                .collect();
            let Ok(destination) = BusName::try_from(emission.owner.as_str()) else {
                continue;
            };
            let target = emitter.clone().set_destination(destination);
            if let Err(error) = Service::sample(
                &target,
                emission.subscription,
                emission.timestamp_ms,
                values,
            )
            .await
            {
                tracing::debug!(%error, owner = emission.owner, "cannot send sample");
            }
        }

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
                    if let Err(error) = Service::metrics_changed(&emitter).await {
                        tracing::debug!(%error, "cannot announce metric changes");
                    }
                }
            }
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
        }
    }
    tracing::info!("hwpulsed stopping");
    Ok(())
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

/// Cancels the subscriptions of clients that disconnect from the bus, so a
/// crashed client never keeps sensors being read.
async fn forget_departed_clients(
    connection: Connection,
    state: Arc<Mutex<State>>,
    wake: Arc<Notify>,
) {
    let result: zbus::Result<()> = async {
        let bus = zbus::fdo::DBusProxy::new(&connection).await?;
        let mut changes = bus.receive_name_owner_changed().await?;
        while let Some(signal) = changes.next().await {
            let Ok(args) = signal.args() else { continue };
            let name = args.name.to_string();
            if args.new_owner.is_none() && name.starts_with(':') {
                let removed = lock(&state).remove_owner(&name);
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
}
