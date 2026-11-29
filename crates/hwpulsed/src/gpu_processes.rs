// SPDX-License-Identifier: GPL-3.0-or-later

//! The processes using each GPU, served by `GetGpuProcesses` (ADR 0024).
//!
//! Scans happen only when a client asks (the app's Gráficos page, every
//! 2 s). NVML is released a while after the last request.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use hwpulse_proto::GpuProcessInfo;
use hwpulse_providers::{GpuProcessScanner, SysRoot};

use crate::service::lock;

/// Without requests for this long, NVML is freed.
const RELEASE_AFTER: Duration = Duration::from_secs(15);

/// State shared by the D-Bus handlers.
pub(crate) struct GpuProcesses {
    scanner: Mutex<GpuProcessScanner>,
    /// Bumped by every scan; a release timer only acts if it is unchanged.
    generation: Mutex<u64>,
}

impl GpuProcesses {
    /// `nvidia` as in the providers' discovery (false for a fixture).
    pub(crate) fn new(root: &SysRoot, nvidia: bool) -> Self {
        Self {
            scanner: Mutex::new(GpuProcessScanner::new(root, nvidia)),
            generation: Mutex::new(0),
        }
    }

    /// One scan, as sent on the bus.
    pub(crate) fn list(self: &Arc<Self>) -> Vec<GpuProcessInfo> {
        let rows = lock(&self.scanner).scan();
        self.release_later();
        rows.into_iter()
            .map(|row| {
                (
                    row.gpu,
                    row.pid,
                    row.name,
                    row.user,
                    row.usage,
                    row.vram,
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
        // Handlers run on the runtime; without one there is no timer.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let this = Arc::clone(self);
        runtime.spawn(async move {
            tokio::time::sleep(RELEASE_AFTER).await;
            if *lock(&this.generation) == generation {
                lock(&this.scanner).release();
            }
        });
    }
}
