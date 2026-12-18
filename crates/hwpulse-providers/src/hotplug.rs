// SPDX-License-Identifier: GPL-3.0-or-later

//! The udev watcher that tells providers when a disk, a sensor chip or a
//! GPU is plugged or removed (ADR 0026).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::Notify;

/// Counters bumped by the udev watcher, one per subsystem of interest.
#[derive(Debug, Clone, Default)]
pub struct Hotplug {
    /// Graphics cards and their outputs.
    pub drm: Arc<AtomicU64>,
    /// Disks (USB drives, SD cards, NVMe in a Thunderbolt enclosure).
    pub block: Arc<AtomicU64>,
    /// Sensor chips (a fan controller, an external GPU's).
    pub hwmon: Arc<AtomicU64>,
    /// PCI devices (an external GPU behind Thunderbolt).
    pub pci: Arc<AtomicU64>,
}

/// The subsystems watched, in the order of [`Hotplug::counters`].
const SUBSYSTEMS: [&str; 4] = ["drm", "block", "hwmon", "pci"];

impl Hotplug {
    fn counters(&self) -> [&Arc<AtomicU64>; 4] {
        [&self.drm, &self.block, &self.hwmon, &self.pci]
    }
}

/// Starts a thread that blocks on udev events (no CPU while idle) and,
/// after a short quiet period, bumps the matching counter and notifies
/// `changes`. Returns `None` when udev is not available.
pub fn watch_hotplug(changes: Arc<Notify>) -> Option<Hotplug> {
    let hotplug = Hotplug::default();
    let counters = hotplug.clone();
    // libudev handles are not `Send`, so the socket is created inside the
    // thread that uses it; the thread reports whether that worked.
    let (ready, started) = std::sync::mpsc::sync_channel::<bool>(1);
    let spawned = std::thread::Builder::new().name("hwpulse-udev".into()).spawn(move || {
        let socket = SUBSYSTEMS
            .iter()
            .try_fold(udev::MonitorBuilder::new(), |builder, subsystem| {
                builder.and_then(|b| b.match_subsystem(subsystem)).map(Ok)
            })
            .and_then(|builder| builder)
            .and_then(udev::MonitorBuilder::listen);
        let socket = match socket {
            Ok(socket) => {
                let _ = ready.send(true);
                socket
            }
            Err(error) => {
                tracing::warn!(%error, "cannot watch udev; hot-plugged devices appear after a restart");
                let _ = ready.send(false);
                return;
            }
        };
        loop {
            let mut fds = [rustix::event::PollFd::new(&socket, rustix::event::PollFlags::IN)];
            if rustix::event::poll(&mut fds, None).is_err() {
                continue;
            }
            // A plug produces a burst of events (device, partitions…):
            // wait for it to settle and report it once.
            std::thread::sleep(Duration::from_millis(300));
            let mut seen = [false; SUBSYSTEMS.len()];
            for event in socket.iter() {
                let subsystem = event.subsystem().and_then(|s| s.to_str());
                if let Some(index) = SUBSYSTEMS.iter().position(|s| Some(*s) == subsystem) {
                    seen[index] = true;
                }
            }
            for (counter, seen) in counters.counters().into_iter().zip(seen) {
                if seen {
                    counter.fetch_add(1, Ordering::Relaxed);
                }
            }
            if seen.contains(&true) {
                changes.notify_one();
            }
        }
    });
    if let Err(error) = spawned {
        tracing::warn!(%error, "cannot start the udev watcher");
        return None;
    }
    started.recv().unwrap_or(false).then_some(hotplug)
}
