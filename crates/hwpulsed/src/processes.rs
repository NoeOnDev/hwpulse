// SPDX-License-Identifier: GPL-3.0-or-later

//! The process list served by `GetProcesses` (ADR 0012).
//!
//! Scans happen only when a client asks (the app's Processes page, every
//! 2 s). The disk I/O of other users' processes comes from the privileged
//! service, and only when the administrator enabled it there. NVML and the
//! per-process counters are released a while after the last request.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hwpulse_proto::{PrivilegedProxy, ProcessInfo};
use hwpulse_providers::{ProcessScanner, SysRoot, SystemBus};
use tokio::sync::OnceCell;

use crate::service::lock;

/// Without requests for this long, NVML and the counters are freed.
const RELEASE_AFTER: Duration = Duration::from_secs(15);

/// State shared by the D-Bus handlers.
pub(crate) struct Processes {
    scanner: Mutex<ProcessScanner>,
    /// Bumped by every scan; a release timer only acts if it is unchanged.
    generation: Mutex<u64>,
    bus: SystemBus,
    privileged: OnceCell<Option<PrivilegedProxy<'static>>>,
    /// Last known state of the "system processes" option; `None`: ask.
    root_enabled: Mutex<Option<bool>>,
}

impl Processes {
    pub(crate) fn new(root: SysRoot, bus: SystemBus) -> Self {
        Self {
            scanner: Mutex::new(ProcessScanner::new(root)),
            generation: Mutex::new(0),
            bus,
            privileged: OnceCell::new(),
            root_enabled: Mutex::new(None),
        }
    }

    /// The privileged service, if installed (connected on first use).
    async fn privileged(&self) -> Option<&PrivilegedProxy<'static>> {
        self.privileged
            .get_or_init(|| async {
                let connection = self.bus.connection().await.ok()?;
                PrivilegedProxy::new(&connection).await.ok()
            })
            .await
            .as_ref()
    }

    /// `(privileged service installed, option enabled)`.
    pub(crate) async fn root_state(&self) -> (bool, bool) {
        let Some(proxy) = self.privileged().await else {
            return (false, false);
        };
        match proxy.get_root_processes().await {
            Ok(enabled) => {
                *lock(&self.root_enabled) = Some(enabled);
                (true, enabled)
            }
            Err(error) => {
                tracing::debug!(%error, "privileged service unavailable");
                (false, false)
            }
        }
    }

    /// Asks the privileged service to change the option (it asks polkit).
    pub(crate) async fn set_root(&self, enabled: bool) -> zbus::Result<()> {
        let proxy = self.privileged().await.ok_or_else(|| {
            zbus::Error::Failure("the privileged service is not installed".into())
        })?;
        proxy.set_root_processes(enabled).await?;
        // The service restarts to apply it; ask again next time.
        *lock(&self.root_enabled) = None;
        Ok(())
    }

    /// One scan, as sent on the bus.
    pub(crate) async fn list(self: &Arc<Self>) -> Vec<ProcessInfo> {
        let root_enabled = *lock(&self.root_enabled);
        let enabled = match root_enabled {
            Some(enabled) => enabled,
            None => self.root_state().await.1,
        };
        let mut extra: HashMap<u32, (u64, u64)> = HashMap::new();
        if enabled
            && let Some(proxy) = self.privileged().await
            && let Ok(list) = proxy.get_process_io().await
        {
            extra.extend(
                list.into_iter()
                    .map(|(pid, read, write)| (pid, (read, write))),
            );
        }
        let rows = lock(&self.scanner).scan(&extra);
        self.release_later();
        rows.into_iter()
            .map(|row| {
                (
                    row.pid,
                    row.name,
                    row.user,
                    row.cpu,
                    row.rss,
                    row.read_rate.unwrap_or(-1.0),
                    row.write_rate.unwrap_or(-1.0),
                    row.gpu.unwrap_or(-1.0),
                    row.vram.unwrap_or(0),
                    row.ppid,
                    row.app.unwrap_or_default(),
                )
            })
            .collect()
    }

    /// Frees NVML once nobody asked for [`RELEASE_AFTER`].
    fn release_later(self: &Arc<Self>) {
        let generation = {
            let mut generation = lock(&self.generation);
            *generation += 1;
            *generation
        };
        let this = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(RELEASE_AFTER).await;
            if *lock(&this.generation) == generation {
                lock(&this.scanner).release();
            }
        });
    }
}
