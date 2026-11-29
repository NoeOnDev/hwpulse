// SPDX-License-Identifier: GPL-3.0-or-later

//! HwPulse privileged service.
//!
//! Runs as the dedicated `hwpulse` system user with only `CAP_DAC_READ_SEARCH`
//! (RAPL energy, DMI table) and `CAP_PERFMON` (i915 PMU), which it drops as
//! soon as those sources are open, and only ever exposes read-only, averaged
//! data on the system bus. It is started on demand by D-Bus activation and
//! exits after a minute without calls.

mod dmi;
mod pmu;
mod rapl;
mod service;

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use hwpulse_proto::{PRIVILEGED_BUS_NAME, PRIVILEGED_OBJECT_PATH};
use rustix::thread::{CapabilitySet, CapabilitySets};
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::EnvFilter;

use crate::service::{Service, Sources, lock};

/// Exit after this long without any call.
const IDLE_EXIT: Duration = Duration::from_secs(60);

const USAGE: &str = "\
Usage: hwpulse-privd [--dump]

  --dump     print what this machine offers once and exit (needs root or
             the service's capabilities)
  --version  print the version
  --help     print this help";

fn open_sources() -> Sources {
    let mut sources = Sources {
        rapl: rapl::Rapl::discover(Path::new("/sys/class/powercap")),
        engines: pmu::GpuEngines::open(Path::new("/sys/bus/event_source/devices/i915")),
        memory: dmi::read_memory(Path::new("/sys/firmware/dmi/tables/DMI")),
    };
    // First samples, so the first calls a second later already have values.
    let now = Instant::now();
    sources.rapl.power(now);
    sources.engines.busy(now);
    tracing::info!(
        power = ?sources.rapl.domains(),
        gpu_engines = ?sources.engines.engines(),
        memory_modules = sources.memory.modules.len(),
        "sources opened"
    );
    sources
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .without_time() // journald adds timestamps
        .init();

    let mut dump = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--dump" => dump = true,
            "--version" => {
                tracing::info!("hwpulse-privd {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--help" | "-h" => {
                tracing::info!("{USAGE}");
                return Ok(());
            }
            other => bail!("unknown argument {other:?}\n{USAGE}"),
        }
    }

    let sources = open_sources();
    if dump {
        return print_dump(sources);
    }
    // Everything that needed a capability is open: serving needs none.
    drop_capabilities();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("cannot start the Tokio runtime")?
        .block_on(serve(sources))
}

/// Gives up every capability once the sources are open: the counters and
/// files stay open, and serving needs nothing else (ADR 0024). Called
/// before any other thread exists, since each thread has its own
/// capabilities; the ambient ones go with the permitted ones.
fn drop_capabilities() {
    let none = CapabilitySets {
        effective: CapabilitySet::empty(),
        permitted: CapabilitySet::empty(),
        inheritable: CapabilitySet::empty(),
    };
    match rustix::thread::set_capabilities(None, none) {
        Ok(()) => tracing::debug!("capabilities dropped"),
        // They stay, but nothing uses them: the sources are already open.
        Err(error) => tracing::warn!(%error, "cannot drop the capabilities"),
    }
}

fn print_dump(mut sources: Sources) -> anyhow::Result<()> {
    std::thread::sleep(rapl::MIN_WINDOW);
    let now = Instant::now();
    let mut out = std::io::stdout().lock();
    writeln!(out, "power (W): {:?}", sources.rapl.power(now))?;
    writeln!(out, "gpu engines (%): {:?}", sources.engines.busy(now))?;
    writeln!(out, "memory array: {:?}", sources.memory.array)?;
    for module in &sources.memory.modules {
        writeln!(out, "memory module: {module:?}")?;
    }
    Ok(())
}

async fn serve(sources: Sources) -> anyhow::Result<()> {
    let last_call = Arc::new(Mutex::new(Instant::now()));
    let service = Service {
        sources: Arc::new(Mutex::new(sources)),
        last_call: Arc::clone(&last_call),
    };
    let _connection = zbus::connection::Builder::system()
        .serve_at(PRIVILEGED_OBJECT_PATH, service)
        .name(PRIVILEGED_BUS_NAME)
        .build()
        .await
        .with_context(|| format!("cannot own {PRIVILEGED_BUS_NAME} on the system bus"))?;
    tracing::info!("hwpulse-privd ready on {PRIVILEGED_BUS_NAME}");

    let mut terminate = signal(SignalKind::terminate()).context("cannot watch SIGTERM")?;
    let mut interrupt = signal(SignalKind::interrupt()).context("cannot watch SIGINT")?;
    loop {
        let idle_for = lock(&last_call).elapsed();
        if idle_for >= IDLE_EXIT {
            tracing::info!("no calls for {} s; exiting", IDLE_EXIT.as_secs());
            break;
        }
        tokio::select! {
            () = tokio::time::sleep(IDLE_EXIT.saturating_sub(idle_for)) => {}
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
        }
    }
    Ok(())
}
