// SPDX-License-Identifier: GPL-3.0-or-later

//! The mode each monitor is in, from Mutter, GNOME's compositor
//! (`org.gnome.Mutter.DisplayConfig` on the session bus).
//!
//! The kernel cannot always tell. With the NVIDIA driver on X11 the EDID in
//! sysfs is cut to its first two blocks and the kernel's list of modes
//! stops at the ones they describe, while the screen runs in a mode from
//! the missing blocks. The compositor sets the mode, so it knows.
//!
//! Event-driven: Mutter is asked once, and again when it says the monitors
//! changed or when it appears on the bus. Asking never starts it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::{FutureExt, StreamExt};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use zbus::OwnedVariant;
use zbus::proxy::MethodFlags;

const SERVICE: &str = "org.gnome.Mutter.DisplayConfig";
const PATH: &str = "/org/gnome/Mutter/DisplayConfig";
/// Without a session bus there is nothing to wait for: try again later.
const RETRY: Duration = Duration::from_secs(60);
/// A change of layout arrives as several signals: wait for them to settle.
const SETTLE: Duration = Duration::from_millis(250);

type Properties = HashMap<String, OwnedVariant>;
/// Connector, vendor, product and serial.
type Spec = (String, String, String, String);
/// Id, width, height, refresh rate, preferred scale, scales and properties.
type Mode = (String, i32, i32, f64, f64, Vec<f64>, Properties);
type MonitorInfo = (Spec, Vec<Mode>, Properties);
type LogicalMonitor = (i32, i32, f64, u32, bool, Vec<Spec>, Properties);
/// What `GetCurrentState` returns.
type CurrentState = (u32, Vec<MonitorInfo>, Vec<LogicalMonitor>, Properties);

/// One monitor as the compositor sees it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Monitor {
    /// The compositor's name for the connector. The kernel's on Wayland
    /// (`HDMI-A-1`); the X driver's on X11 (`HDMI-0`, `eDP-1-1`).
    pub(crate) connector: String,
    /// Three-letter maker id, or `unknown`.
    pub(crate) vendor: String,
    /// Model name or product code, or `unknown`.
    pub(crate) product: String,
    pub(crate) builtin: bool,
    /// `(width, height, refresh Hz)` in use; `None` for a disabled monitor.
    pub(crate) current: Option<(u32, u32, f64)>,
}

/// An output of this machine, as the display provider found it in sysfs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Output<'a> {
    /// The kernel's connector name (`HDMI-A-1`).
    pub(crate) connector: &'a str,
    pub(crate) internal: bool,
    /// Maker id and model name from the EDID.
    pub(crate) maker: Option<&'a str>,
    pub(crate) name: Option<&'a str>,
}

#[derive(Debug, Default)]
struct Shared {
    settled: bool,
    monitors: Vec<Monitor>,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    // Every update is a single assignment; a panic cannot leave it half-done.
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The task that follows Mutter, and what it last heard.
#[derive(Debug)]
pub(crate) struct Watch {
    shared: Arc<Mutex<Shared>>,
    task: JoinHandle<()>,
}

impl Watch {
    /// Starts following Mutter. Each change bumps `generation` (the display
    /// provider re-scans when it moves) and notifies `changes`.
    pub(crate) fn spawn(generation: Arc<AtomicU64>, changes: Arc<Notify>) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let publish = {
            let shared = Arc::clone(&shared);
            move |monitors: Vec<Monitor>| {
                let mut state = lock(&shared);
                if state.settled && state.monitors == monitors {
                    return;
                }
                state.monitors = monitors;
                state.settled = true;
                drop(state);
                generation.fetch_add(1, Ordering::Relaxed);
                changes.notify_one();
            }
        };
        let task = tokio::spawn(async move {
            loop {
                if let Err(error) = follow(&publish).await {
                    tracing::debug!(%error, "no session bus; display modes come from the EDID only");
                    publish(Vec::new());
                }
                tokio::time::sleep(RETRY).await;
            }
        });
        Self { shared, task }
    }

    /// Whether Mutter answered, or turned out not to be there.
    pub(crate) fn settled(&self) -> bool {
        lock(&self.shared).settled
    }

    pub(crate) fn monitors(&self) -> Vec<Monitor> {
        lock(&self.shared).monitors.clone()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn follow(publish: &impl Fn(Vec<Monitor>)) -> zbus::Result<()> {
    let connection = zbus::Connection::session().await?;
    let mutter = zbus::Proxy::new(&connection, SERVICE, PATH, SERVICE).await?;
    let mut changed = mutter.receive_signal("MonitorsChanged").await?;
    let mut owner = mutter.receive_owner_changed().await?;
    loop {
        // Another desktop, or GNOME Shell not up yet: no monitors until
        // the name appears.
        let state: zbus::Result<Option<CurrentState>> = mutter
            .call_with_flags("GetCurrentState", MethodFlags::NO_AUTO_START, &())
            .await;
        publish(match state {
            Ok(Some((_, list, _, _))) => monitors(&list),
            Ok(None) => Vec::new(),
            Err(error) => {
                tracing::debug!(%error, "Mutter did not answer; display modes come from the EDID only");
                Vec::new()
            }
        });

        tokio::select! {
            Some(_) = changed.next() => {}
            Some(_) = owner.next() => {}
            else => return Err(zbus::Error::Failure("Mutter signal streams ended".into())),
        }
        tokio::time::sleep(SETTLE).await;
        while changed.next().now_or_never().flatten().is_some() {}
        while owner.next().now_or_never().flatten().is_some() {}
    }
}

fn flag(props: &Properties, key: &str) -> bool {
    props
        .get(key)
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false)
}

fn monitors(list: &[MonitorInfo]) -> Vec<Monitor> {
    list.iter()
        .map(|((connector, vendor, product, _), modes, props)| Monitor {
            connector: connector.clone(),
            vendor: vendor.clone(),
            product: product.clone(),
            builtin: flag(props, "is-builtin"),
            current: modes
                .iter()
                .find(|mode| flag(&mode.6, "is-current"))
                .and_then(|(_, width, height, refresh, ..)| {
                    Some((
                        u32::try_from(*width).ok()?,
                        u32::try_from(*height).ok()?,
                        *refresh,
                    ))
                }),
        })
        .collect()
}

/// Whether an output and a monitor may be the same screen.
type Rule<'a> = &'a dyn Fn(&Output<'_>, &Monitor) -> bool;

/// `HDMI` for `HDMI-A-1` and `HDMI-0`, `DP` for `DP-2` and `DisplayPort-0`.
fn family(connector: &str) -> String {
    let kind = connector
        .split('-')
        .next()
        .unwrap_or(connector)
        .to_ascii_uppercase();
    if kind == "DISPLAYPORT" {
        "DP".to_owned()
    } else {
        kind
    }
}

/// The monitor of each output, by index. The two sides name connectors
/// differently on X11, so beyond an equal name a pair is made only when it
/// is the single candidate on both sides and their makers do not disagree
/// (a nested compositor shows a made-up built-in panel); an output left in
/// doubt gets none rather than another monitor's mode.
pub(crate) fn pair(outputs: &[Output<'_>], monitors: &[Monitor]) -> Vec<Option<usize>> {
    let mut paired: Vec<Option<usize>> = vec![None; outputs.len()];
    let mut taken = vec![false; monitors.len()];
    let known = |text: &str| !text.is_empty() && text != "unknown";
    // Not the same screen when both sides name a maker and they differ.
    let same_maker = |output: &Output<'_>, monitor: &Monitor| {
        !known(&monitor.vendor) || output.maker.is_none_or(|maker| maker == monitor.vendor)
    };
    let rules: [Rule<'_>; 4] = [
        // The same connector name (Wayland).
        &|output, monitor| output.connector == monitor.connector,
        // The same monitor, by the maker and model of its EDID.
        &|output, monitor| {
            known(&monitor.vendor)
                && known(&monitor.product)
                && output.maker == Some(monitor.vendor.as_str())
                && output.name == Some(monitor.product.as_str())
        },
        // The built-in panel.
        &|output, monitor| output.internal && monitor.builtin && same_maker(output, monitor),
        // The same kind of connector, for external monitors.
        &|output, monitor| {
            !output.internal
                && !monitor.builtin
                && family(output.connector) == family(&monitor.connector)
                && same_maker(output, monitor)
        },
    ];
    for rule in rules {
        let mut found = Vec::new();
        for (o, output) in outputs.iter().enumerate() {
            if paired[o].is_some() {
                continue;
            }
            let free = |m: &usize| !taken[*m] && rule(output, &monitors[*m]);
            let mut candidates = (0..monitors.len()).filter(free);
            let (Some(m), None) = (candidates.next(), candidates.next()) else {
                continue;
            };
            // …and no other output could claim that monitor.
            let rivals = outputs
                .iter()
                .enumerate()
                .filter(|(other, out)| paired[*other].is_none() && rule(out, &monitors[m]))
                .count();
            if rivals == 1 {
                found.push((o, m));
            }
        }
        for (o, m) in found {
            paired[o] = Some(m);
            taken[m] = true;
        }
    }
    paired
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variant(value: bool) -> OwnedVariant {
        OwnedVariant::try_from(zbus::Variant::from(value)).unwrap()
    }

    fn props(entries: &[(&str, bool)]) -> Properties {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_owned(), variant(*value)))
            .collect()
    }

    fn mode(width: i32, height: i32, refresh: f64, flags: &[(&str, bool)]) -> Mode {
        (
            format!("{width}x{height}@{refresh}"),
            width,
            height,
            refresh,
            1.0,
            vec![1.0],
            props(flags),
        )
    }

    fn spec(connector: &str, vendor: &str, product: &str) -> Spec {
        (
            connector.to_owned(),
            vendor.to_owned(),
            product.to_owned(),
            "unknown".to_owned(),
        )
    }

    fn monitor(connector: &str, vendor: &str, product: &str, builtin: bool) -> Monitor {
        Monitor {
            connector: connector.to_owned(),
            vendor: vendor.to_owned(),
            product: product.to_owned(),
            builtin,
            current: Some((1920, 1080, 60.0)),
        }
    }

    fn output<'a>(connector: &'a str, maker: &'a str, name: Option<&'a str>) -> Output<'a> {
        Output {
            connector,
            internal: connector.starts_with("eDP"),
            maker: Some(maker),
            name,
        }
    }

    /// The reference machine: an ultrawide on HDMI running above the mode
    /// its EDID prefers, and the laptop panel disabled.
    #[test]
    fn reads_the_mode_in_use() {
        let state = vec![
            (
                spec("HDMI-0", "unknown", "unknown"),
                vec![
                    mode(3840, 1080, 119.969, &[("is-preferred", true)]),
                    mode(5120, 1440, 143.984, &[("is-current", true)]),
                ],
                props(&[("is-builtin", false)]),
            ),
            (
                spec("eDP-1-1", "BOE", "0x08f6"),
                vec![mode(1920, 1080, 60.007, &[("is-preferred", true)])],
                props(&[("is-builtin", true)]),
            ),
        ];
        let list = monitors(&state);
        assert_eq!(list[0].connector, "HDMI-0");
        assert!(!list[0].builtin);
        assert_eq!(list[0].current, Some((5120, 1440, 143.984)));
        assert!(list[1].builtin);
        assert_eq!(list[1].current, None);
    }

    #[test]
    fn pairs_x11_names_with_the_kernels() {
        let outputs = [
            output("eDP-1", "BOE", None),
            output("HDMI-A-1", "SAM", Some("Odyssey G91F")),
        ];
        let monitors = [
            monitor("HDMI-0", "unknown", "unknown", false),
            monitor("eDP-1-1", "BOE", "0x08f6", true),
        ];
        assert_eq!(pair(&outputs, &monitors), [Some(1), Some(0)]);
    }

    #[test]
    fn pairs_equal_names_first() {
        let outputs = [
            output("DP-1", "DEL", Some("U2720Q")),
            output("DP-2", "DEL", Some("U2720Q")),
        ];
        let monitors = [
            monitor("DP-2", "DEL", "U2720Q", false),
            monitor("DP-1", "DEL", "U2720Q", false),
        ];
        assert_eq!(pair(&outputs, &monitors), [Some(1), Some(0)]);
    }

    #[test]
    fn pairs_by_model_when_names_differ() {
        let outputs = [
            output("DP-1", "DEL", Some("U2720Q")),
            output("DP-3", "GSM", Some("LG ULTRAWIDE")),
        ];
        let monitors = [
            monitor("DP-0", "GSM", "LG ULTRAWIDE", false),
            monitor("DP-4", "DEL", "U2720Q", false),
        ];
        assert_eq!(pair(&outputs, &monitors), [Some(1), Some(0)]);
    }

    #[test]
    fn leaves_doubtful_outputs_alone() {
        // Two identical monitors under names that say nothing.
        let outputs = [
            output("DP-1", "DEL", Some("U2720Q")),
            output("DP-2", "DEL", Some("U2720Q")),
        ];
        let monitors = [
            monitor("DP-0", "DEL", "U2720Q", false),
            monitor("DP-4", "DEL", "U2720Q", false),
        ];
        assert_eq!(pair(&outputs, &monitors), [None, None]);
        // A nested Mutter shows one made-up built-in panel: it is none
        // of the real ones.
        let real = [
            output("eDP-1", "BOE", None),
            output("HDMI-A-1", "SAM", Some("Odyssey G91F")),
        ];
        let nested = [monitor("LVDS1", "MetaProducts Inc.", "MetaMonitor", true)];
        assert_eq!(pair(&real, &nested), [None, None]);
        let other = [monitor("HDMI-0", "DEL", "U2720Q", false)];
        assert_eq!(pair(&real, &other), [None, None]);
        assert_eq!(pair(&real, &[]), [None, None]);
    }

    #[test]
    fn connector_families() {
        assert_eq!(family("HDMI-A-1"), family("HDMI-0"));
        assert_eq!(family("DisplayPort-0"), family("DP-2"));
        assert_ne!(family("DP-1"), family("eDP-1"));
    }
}
