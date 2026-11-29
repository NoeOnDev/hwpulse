// SPDX-License-Identifier: GPL-3.0-or-later

//! HwPulse privileged service.
//!
//! Runs as the dedicated `hwpulse` system user with only `CAP_DAC_READ_SEARCH`
//! (RAPL energy, DMI table) and `CAP_PERFMON` (i915 PMU), and only ever
//! exposes read-only, averaged data on the system bus. `CAP_SYS_PTRACE`
//! (disk I/O of every process) is dropped at start-up unless the
//! administrator enabled it (ADR 0012). It is started on demand by D-Bus
//! activation and exits after a minute without calls.

mod dmi;
mod pmu;
mod processes;
mod rapl;
mod service;

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use hwpulse_proto::{PRIVILEGED_BUS_NAME, PRIVILEGED_OBJECT_PATH};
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
    // Everything that needed a capability is open: keep only what serving
    // needs, before the runtime or the bus connection exist.
    let root_processes = processes::keep_needed_capabilities(processes::enabled_on_disk(
        Path::new(processes::STATE_FILE),
    ));
    tracing::info!(root_processes, "system processes option");
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("cannot start the Tokio runtime")?
        .block_on(serve(sources, root_processes))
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

async fn serve(sources: Sources, root_processes: bool) -> anyhow::Result<()> {
    let last_call = Arc::new(Mutex::new(Instant::now()));
    let restart = Arc::new(tokio::sync::Notify::new());
    let service = Service {
        sources: Arc::new(Mutex::new(sources)),
        last_call: Arc::clone(&last_call),
        root_processes,
        restart: Arc::clone(&restart),
        io_cache: Mutex::new(None),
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
            () = restart.notified() => {
                // Let the reply go out; the next call starts a fresh process.
                tokio::time::sleep(Duration::from_millis(500)).await;
                tracing::info!("exiting to apply the system processes option");
                break;
            }
        }
    }
    Ok(())
}
