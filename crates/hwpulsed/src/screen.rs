// SPDX-License-Identifier: GPL-3.0-or-later

//! Whether the screen is locked, from logind: GNOME Shell sets the
//! `LockedHint` of the graphical session when it locks and clears it when
//! it unlocks. While it is set, nobody sees the clients' values, so their
//! subscriptions are held: no reads, no signals. The alert rules keep
//! being read (ADR 0020).
//!
//! GNOME's screen saver interface was the first choice, but on the
//! reference machine (GNOME 46, X11) it never emits `ActiveChanged` when
//! the screen locks, only `WakeUpScreen` when it unlocks; and its
//! well-known name belongs to a helper started on demand, which HwPulse
//! must not start. logind is always running, and the hint is what other
//! desktops set too.
//!
//! Event-driven: the session's properties are followed through their
//! change signal. The session is the user's graphical one (`Display` of
//! `user/self`), since the daemon, a user service, belongs to none.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use hwpulse_providers::SystemBus;
use tokio::sync::Notify;
use zbus::OwnedObjectPath;

use crate::service::lock;
use crate::state::State;

const LOGIND: &str = "org.freedesktop.login1";
const USER: &str = "/org/freedesktop/login1/user/self";
/// Wait before following logind again after it failed or the session
/// went away.
const RETRY: Duration = Duration::from_secs(60);

/// Follows the lock state for as long as the daemon runs.
pub(crate) async fn watch(state: Arc<Mutex<State>>, wake: Arc<Notify>, bus: SystemBus) {
    let mut logged = false;
    loop {
        if let Err(error) = follow(&state, &wake, &bus).await {
            if logged {
                tracing::debug!(%error, "cannot follow the screen lock; screen taken as unlocked");
            } else {
                tracing::info!(%error, "cannot follow the screen lock; screen taken as unlocked");
                logged = true;
            }
        }
        apply(&state, &wake, false);
        tokio::time::sleep(RETRY).await;
    }
}

async fn follow(state: &Mutex<State>, wake: &Notify, bus: &SystemBus) -> zbus::Result<()> {
    let system = bus.connection().await?;
    let user = zbus::Proxy::new(&system, LOGIND, USER, "org.freedesktop.login1.User").await?;
    let (_, session): (String, OwnedObjectPath) = user.get_property("Display").await?;
    if session.as_str() == "/" {
        return Err(zbus::Error::Failure("no graphical session".into()));
    }
    let session = zbus::Proxy::new(
        &system,
        LOGIND,
        session.as_str(),
        "org.freedesktop.login1.Session",
    )
    .await?;
    let mut changes = session.receive_property_changed::<bool>("LockedHint").await;
    apply(state, wake, session.get_property("LockedHint").await?);
    while let Some(change) = changes.next().await {
        apply(state, wake, change.get().await?);
    }
    Err(zbus::Error::Failure("the session went away".into()))
}

fn apply(state: &Mutex<State>, wake: &Notify, locked: bool) {
    let mut state = lock(state);
    if state.is_locked() != locked {
        state.set_locked(locked);
        tracing::info!(locked, "screen lock applied to subscriptions");
        wake.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Prints every change of the lock hint for 3 min; lock the screen
    /// meanwhile. `cargo test -p hwpulsed real_lock -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "follows the real session's lock; lock the screen while it runs"]
    async fn real_lock() {
        let state = Arc::new(Mutex::new(State::new(Vec::new())));
        let wake = Arc::new(Notify::new());
        let watching = tokio::spawn(watch(
            Arc::clone(&state),
            Arc::clone(&wake),
            SystemBus::default(),
        ));
        let deadline = tokio::time::sleep(Duration::from_secs(180));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                () = wake.notified() => println!("locked: {}", lock(&state).is_locked()),
                () = &mut deadline => break,
            }
        }
        watching.abort();
    }
}
