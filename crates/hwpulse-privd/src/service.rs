// SPDX-License-Identifier: GPL-3.0-or-later

//! The `dev.hwpulse.Privileged1` interface on the system bus: read-only
//! data, plus the administrator's switch for the system processes' disk
//! I/O (guarded by polkit).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use hwpulse_proto::{MemoryArrayInfo, MemoryModuleInfo};
use tokio::sync::Notify;
use zbus::message::Header;
use zbus::{Variant, fdo, interface};

use crate::processes;

use crate::dmi::Memory;
use crate::pmu::GpuEngines;
use crate::rapl::Rapl;

/// Hardware sources, opened once at start-up.
#[derive(Debug)]
pub(crate) struct Sources {
    pub(crate) rapl: Rapl,
    pub(crate) engines: GpuEngines,
    pub(crate) memory: Memory,
}

pub(crate) struct Service {
    pub(crate) sources: Arc<Mutex<Sources>>,
    /// Time of the last call, to exit when nobody uses the service.
    pub(crate) last_call: Arc<Mutex<Instant>>,
    /// The service kept `CAP_SYS_PTRACE` and reads every process.
    pub(crate) root_processes: bool,
    /// Fired after the option changed: exit, so the next start applies it.
    pub(crate) restart: Arc<Notify>,
    /// The last disk I/O scan of every process, and when it was made.
    pub(crate) io_cache: Mutex<Option<(Instant, ProcessIo)>>,
}

/// `(pid, read_bytes, write_bytes)` of every process that can be read.
type ProcessIo = Vec<(u32, u64, u64)>;

/// Calls within this time of a process I/O scan get that scan again: a
/// client asking in a loop costs at most one scan a second, not one per
/// call (the daemon asks every 2 s).
const IO_CACHE: Duration = Duration::from_secs(1);

/// Asks polkit whether `sender` may perform `action`; polkit shows the
/// password dialog in the caller's session if needed.
async fn authorized(
    connection: &zbus::Connection,
    sender: &str,
    action: &str,
) -> fdo::Result<bool> {
    let authority = zbus::Proxy::new(
        connection,
        "org.freedesktop.PolicyKit1",
        "/org/freedesktop/PolicyKit1/Authority",
        "org.freedesktop.PolicyKit1.Authority",
    )
    .await?;
    let subject = (
        "system-bus-name",
        HashMap::from([("name", Variant::from(sender))]),
    );
    let details: HashMap<&str, &str> = HashMap::new();
    // Flag 1: allow user interaction (the password dialog).
    let (is_authorized, _challenge, _details): (bool, bool, HashMap<String, String>) = authority
        .call("CheckAuthorization", &(subject, action, details, 1_u32, ""))
        .await?;
    Ok(is_authorized)
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every update is a plain assignment; a panic cannot leave it half-done.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Service {
    fn touch(&self) -> MutexGuard<'_, Sources> {
        *lock(&self.last_call) = Instant::now();
        lock(&self.sources)
    }
}

#[interface(name = "dev.hwpulse.Privileged1")]
impl Service {
    fn get_capabilities(&self) -> (Vec<String>, Vec<String>, u32) {
        let sources = self.touch();
        (
            sources
                .rapl
                .domains()
                .into_iter()
                .map(str::to_owned)
                .collect(),
            sources
                .engines
                .engines()
                .into_iter()
                .map(str::to_owned)
                .collect(),
            u32::try_from(sources.memory.modules.len()).unwrap_or(u32::MAX),
        )
    }

    fn get_power(&self) -> HashMap<String, f64> {
        let now = Instant::now();
        self.touch()
            .rapl
            .power(now)
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect()
    }

    fn get_gpu_engines(&self) -> HashMap<String, f64> {
        let now = Instant::now();
        self.touch()
            .engines
            .busy(now)
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect()
    }

    /// Whether the disk I/O of every process is available.
    fn get_root_processes(&self) -> bool {
        *lock(&self.last_call) = Instant::now();
        self.root_processes
    }

    /// `(pid, read_bytes, write_bytes)` of every process; empty unless the
    /// administrator enabled it.
    fn get_process_io(&self) -> Vec<(u32, u64, u64)> {
        *lock(&self.last_call) = Instant::now();
        if !self.root_processes {
            return Vec::new();
        }
        let now = Instant::now();
        let mut cache = lock(&self.io_cache);
        match cache.as_ref() {
            Some((at, list)) if now.duration_since(*at) < IO_CACHE => list.clone(),
            _ => {
                let list = processes::io_all(Path::new("/proc"));
                *cache = Some((now, list.clone()));
                list
            }
        }
    }

    /// Enables (administrator password, through polkit) or disables reading
    /// every process. The service then restarts to apply it.
    async fn set_root_processes(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        enabled: bool,
    ) -> fdo::Result<()> {
        *lock(&self.last_call) = Instant::now();
        let sender = header
            .sender()
            .map(ToString::to_string)
            .ok_or_else(|| fdo::Error::Failed("message has no sender".into()))?;
        // Turning it off only removes a permission: no password needed.
        if enabled && !authorized(connection, &sender, processes::POLKIT_ACTION).await? {
            return Err(fdo::Error::AccessDenied("not authorized".into()));
        }
        processes::store(Path::new(processes::STATE_FILE), enabled)
            .map_err(|error| fdo::Error::IOError(error.to_string()))?;
        tracing::info!(enabled, caller = sender, "system processes option changed");
        if enabled != self.root_processes {
            self.restart.notify_one();
        }
        Ok(())
    }

    fn get_memory(&self) -> (MemoryArrayInfo, Vec<MemoryModuleInfo>) {
        let sources = self.touch();
        let memory = &sources.memory;
        let array = (
            memory.array.max_capacity_bytes.unwrap_or(0),
            memory.array.slots.unwrap_or(0),
            memory.array.error_correction.unwrap_or_default().to_owned(),
        );
        let modules = memory
            .modules
            .iter()
            .map(|m| {
                (
                    m.locator.clone(),
                    m.bank.clone(),
                    m.size_bytes,
                    m.kind.unwrap_or_default().to_owned(),
                    m.form_factor.unwrap_or_default().to_owned(),
                    m.speed_mts.unwrap_or(0),
                    m.configured_speed_mts.unwrap_or(0),
                    m.manufacturer.clone(),
                    m.part_number.clone(),
                    m.rank.unwrap_or(0),
                    m.configured_voltage_mv.unwrap_or(0),
                )
            })
            .collect();
        (array, modules)
    }
}
