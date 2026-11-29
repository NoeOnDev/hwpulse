// SPDX-License-Identifier: GPL-3.0-or-later

//! Connected monitors from DRM connectors and their EDID (name, maker,
//! preferred mode, size), plus the built-in panel's backlight. The mode
//! in use comes from the compositor when it can be asked (see
//! [`crate::mutter`]). Connectors are re-scanned when udev reports a
//! display change or the compositor a new layout.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit, Value, sanitize_segment};
use hwpulse_i18n::{tr, trc, trf};

use crate::mutter::{Output, Watch, pair};
use crate::sysfs::{CachedFile, list_dir, read_trimmed};
use crate::{ProviderError, Readings, SysRoot, descriptor, is_wanted};

/// What an EDID block says about a monitor.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Edid {
    pub(crate) maker: String,
    pub(crate) name: Option<String>,
    /// `(width, height, refresh Hz)` of the preferred timing.
    pub(crate) preferred: Option<(u32, u32, f64)>,
    /// Diagonal in inches, from the physical size in centimetres.
    pub(crate) diagonal_inches: Option<f64>,
}

pub(crate) fn parse_edid(bytes: &[u8]) -> Option<Edid> {
    if bytes.len() < 128 || bytes[0..8] != [0, 255, 255, 255, 255, 255, 255, 0] {
        return None;
    }
    // Manufacturer: three 5-bit letters, big endian.
    let id = u16::from_be_bytes([bytes[8], bytes[9]]);
    let letter =
        |shift: u16| char::from(b'A' - 1 + u8::try_from((id >> shift) & 0x1F).unwrap_or(0));
    let maker: String = [letter(10), letter(5), letter(0)].into_iter().collect();

    let (width_cm, height_cm) = (f64::from(bytes[21]), f64::from(bytes[22]));
    let diagonal_inches = (width_cm > 0.0 && height_cm > 0.0)
        .then(|| (width_cm.powi(2) + height_cm.powi(2)).sqrt() / 2.54);

    let mut name = None;
    let mut preferred = None;
    for start in [54, 72, 90, 108] {
        let d = &bytes[start..start + 18];
        let pixel_clock = u32::from(u16::from_le_bytes([d[0], d[1]])) * 10_000;
        if pixel_clock > 0 {
            if preferred.is_none() {
                let h_active = u32::from(d[2]) | (u32::from(d[4] & 0xF0) << 4);
                let h_blank = u32::from(d[3]) | (u32::from(d[4] & 0x0F) << 8);
                let v_active = u32::from(d[5]) | (u32::from(d[7] & 0xF0) << 4);
                let v_blank = u32::from(d[6]) | (u32::from(d[7] & 0x0F) << 8);
                let total = f64::from((h_active + h_blank) * (v_active + v_blank));
                if total > 0.0 {
                    preferred = Some((h_active, v_active, f64::from(pixel_clock) / total));
                }
            }
        } else if d[3] == 0xFC {
            let text: String = d[5..18]
                .iter()
                .take_while(|b| **b != 0x0A)
                .map(|b| char::from(*b))
                .collect();
            name = Some(text.trim().to_owned()).filter(|t| !t.is_empty());
        }
    }
    Some(Edid {
        maker,
        name,
        preferred,
        diagonal_inches,
    })
}

/// "5120×1440 at 143.98 Hz": the rate with decimals only when it has them.
fn mode_text((width, height, hz): (u32, u32, f64)) -> String {
    let rate = if (hz - hz.round()).abs() < 0.01 {
        format!("{hz:.0}")
    } else {
        format!("{hz:.2}")
    };
    trf("{}×{} at {} Hz", &[&width, &height, &rate])
}

fn same_mode(a: (u32, u32, f64), b: (u32, u32, f64)) -> bool {
    a.0 == b.0 && a.1 == b.1 && (a.2 - b.2).abs() < 0.5
}

/// A connected DRM connector.
struct Connector {
    /// `card1`: two GPUs can both have an `HDMI-A-1`.
    card: String,
    /// `eDP-1`, `HDMI-A-1`.
    name: String,
    internal: bool,
    edid: Option<Edid>,
}

/// Connected outputs and the panel backlight.
#[derive(Debug)]
pub struct DisplayProvider {
    root: SysRoot,
    hotplug: Arc<AtomicU64>,
    seen_hotplug: u64,
    /// The compositor's view, for the mode in use.
    modes: Option<Watch>,
    metrics: Vec<MetricDescriptor>,
    values: Vec<Option<Value>>,
    backlight: Option<(usize, CachedFile, f64)>,
}

impl DisplayProvider {
    /// `hotplug` is bumped by the udev watcher on display changes.
    pub fn discover(
        root: &SysRoot,
        hotplug: Arc<AtomicU64>,
    ) -> Result<Option<Self>, ProviderError> {
        Ok(Self::build(root, hotplug, None))
    }

    /// Like [`DisplayProvider::discover`], also asking the compositor for
    /// the mode each monitor is in (needs a Tokio runtime). `changes` is
    /// notified when that mode changes.
    pub fn discover_with_compositor(
        root: &SysRoot,
        hotplug: Arc<AtomicU64>,
        changes: Arc<tokio::sync::Notify>,
    ) -> Result<Option<Self>, ProviderError> {
        let modes = Watch::spawn(Arc::clone(&hotplug), changes);
        Ok(Self::build(root, hotplug, Some(modes)))
    }

    fn build(root: &SysRoot, hotplug: Arc<AtomicU64>, modes: Option<Watch>) -> Option<Self> {
        let mut provider = Self {
            root: root.clone(),
            seen_hotplug: hotplug.load(Ordering::Relaxed),
            hotplug,
            modes,
            metrics: Vec::new(),
            values: Vec::new(),
            backlight: None,
        };
        provider.scan();
        (!provider.metrics.is_empty()).then_some(provider)
    }

    fn scan(&mut self) {
        self.metrics.clear();
        self.values.clear();
        let connectors: Vec<Connector> = list_dir(&self.root.path("/sys/class/drm"), |n| {
            n.starts_with("card") && n.contains('-')
        })
        .into_iter()
        .filter(|(_, dir)| read_trimmed(&dir.join("status")).as_deref() == Some("connected"))
        .map(|(name, dir)| {
            // card1-eDP-1 → card1, eDP-1
            let (card, name) = name.split_once('-').unwrap_or(("card", name.as_str()));
            let (card, name) = (card.to_owned(), name.to_owned());
            Connector {
                card,
                internal: name.starts_with("eDP") || name.starts_with("LVDS"),
                edid: std::fs::read(dir.join("edid"))
                    .ok()
                    .and_then(|b| parse_edid(&b)),
                name,
            }
        })
        .collect();
        let monitors = self.modes.as_ref().map_or_default(Watch::monitors);
        let outputs: Vec<Output<'_>> = connectors
            .iter()
            .map(|c| Output {
                connector: &c.name,
                internal: c.internal,
                maker: c.edid.as_ref().map(|e| e.maker.as_str()),
                name: c.edid.as_ref().and_then(|e| e.name.as_deref()),
            })
            .collect();
        let paired = pair(&outputs, &monitors);

        for (connector, monitor) in connectors.iter().zip(paired) {
            let Connector {
                card,
                name,
                internal,
                edid,
            } = connector;
            // The card goes into the id only when it tells two apart: the
            // id of a single HDMI-A-1 stays as it was.
            let shared = connectors.iter().filter(|c| c.name == *name).count() > 1;
            let id = if shared {
                sanitize_segment(&format!("{card}-{name}"))
            } else {
                sanitize_segment(name)
            };
            let title = if *internal {
                tr("Laptop display").to_owned()
            } else {
                edid.as_ref()
                    .and_then(|e| e.name.clone())
                    .unwrap_or_else(|| trf("Monitor {}", &[name]))
            };
            let mut facts = vec![("connector", tr("connection"), name.clone())];
            let monitor = monitor.map(|index| &monitors[index]);
            let current = monitor.and_then(|m| m.current);
            if monitor.is_some() {
                let text = current.map_or_else(|| trc("display", "Disabled").to_owned(), mode_text);
                facts.push(("current", tr("resolution in use"), text));
            }
            if let Some(edid) = edid {
                // What the monitor asks for, which is not always what it
                // can do best; left out when it is the mode in use.
                if let Some(preferred) = edid.preferred
                    && !current.is_some_and(|mode| same_mode(mode, preferred))
                {
                    facts.push(("mode", tr("preferred mode"), mode_text(preferred)));
                }
                if let Some(inches) = edid.diagonal_inches {
                    facts.push(("size", tr("size"), format!("{inches:.1}\"")));
                }
                let maker = match &edid.name {
                    Some(model) if !internal => format!("{} ({model})", edid.maker),
                    _ => edid.maker.clone(),
                };
                facts.push(("maker", tr("manufacturer"), maker));
            }
            for (field, what, value) in facts {
                if let Some(m) = descriptor(
                    &["display", &id, field],
                    format!("{title}: {what}"),
                    Unit::None,
                    Category::Displays,
                    Tier::Slow,
                ) {
                    self.metrics.push(m);
                    self.values.push(Some(Value::Text(value.into())));
                }
            }
        }

        self.backlight = self.find_backlight();
    }

    /// The backlight that drives the panel: firmware (ACPI) before
    /// platform before raw, as the desktop picks it. Another one (an unused
    /// `acpi_video0` next to `intel_backlight`) never changes.
    fn find_backlight(&mut self) -> Option<(usize, CachedFile, f64)> {
        list_dir(&self.root.path("/sys/class/backlight"), |_| true)
            .into_iter()
            .min_by_key(
                |(_, dir)| match read_trimmed(&dir.join("type")).as_deref() {
                    Some("firmware") => 0,
                    Some("platform") => 1,
                    Some("raw") => 2,
                    _ => 3,
                },
            )
            .and_then(|(_, dir)| {
                let max: f64 = read_trimmed(&dir.join("max_brightness"))?.parse().ok()?;
                let file = CachedFile::open_optional(dir.join("brightness"))?;
                let m = descriptor(
                    &["display", "backlight"],
                    tr("Laptop display brightness").into(),
                    Unit::Percent,
                    Category::Displays,
                    Tier::Medium,
                )?;
                self.metrics.push(m);
                self.values.push(None);
                Some((self.metrics.len() - 1, file, max))
            })
    }
}

impl crate::Provider for DisplayProvider {
    fn name(&self) -> &'static str {
        "display"
    }

    fn tier(&self) -> Tier {
        Tier::Medium
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    fn is_ready(&self) -> bool {
        // The mode in use is part of the first answer to a client.
        self.modes.as_ref().is_none_or(Watch::settled)
    }

    fn refresh(&mut self) -> bool {
        let current = self.hotplug.load(Ordering::Relaxed);
        if current == self.seen_hotplug {
            return false;
        }
        self.seen_hotplug = current;
        self.scan();
        true
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        for (index, value) in self.values.iter().enumerate() {
            if is_wanted(wanted, Some(index))
                && let Some(value) = value
            {
                out.push(index, value.clone());
            }
        }
        if let Some((index, file, max)) = &mut self.backlight
            && is_wanted(wanted, Some(*index))
            && *max > 0.0
            && let Ok(level) = file.read_f64()
        {
            out.number(*index, 100.0 * level / *max);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal EDID: "SAM" monitor "Odyssey G9", 3840×1080 @ 60 Hz, 120×34 cm.
    fn edid() -> Vec<u8> {
        let mut e = vec![0_u8; 128];
        e[0..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        let id: u16 = 0x4C2D; // "SAM": letters 19, 1, 13 in three 5-bit fields
        e[8..10].copy_from_slice(&id.to_be_bytes());
        e[21] = 120;
        e[22] = 34;
        // Detailed timing: 3840×1080, blanking 160×45, pixel clock for 60 Hz.
        let total = (3840 + 160) * (1080 + 45);
        let clock = u16::try_from(total * 60 / 10_000).unwrap();
        let d = &mut e[54..72];
        d[0..2].copy_from_slice(&clock.to_le_bytes());
        d[2] = 0x00; // 3840 = 0x0F00
        d[3] = 160;
        d[4] = 0xF0; // high nibble of the width, no blanking high bits
        d[5] = 0x38; // 1080 = 0x0438
        d[6] = 45;
        d[7] = 0x40; // high nibble of the height
        // Monitor name descriptor.
        let n = &mut e[72..90];
        n[3] = 0xFC;
        n[5..16].copy_from_slice(b"Odyssey G9\n");
        e
    }

    #[test]
    fn parses_edid() {
        let parsed = parse_edid(&edid()).unwrap();
        assert_eq!(parsed.maker, "SAM");
        assert_eq!(parsed.name.as_deref(), Some("Odyssey G9"));
        let (w, h, hz) = parsed.preferred.unwrap();
        assert_eq!((w, h), (3840, 1080));
        assert!((hz - 60.0).abs() < 0.5, "{hz}");
        assert!((parsed.diagonal_inches.unwrap() - 49.1).abs() < 0.2);
    }

    #[test]
    fn mode_texts() {
        assert_eq!(mode_text((5120, 1440, 143.984)), "5120×1440 at 143.98 Hz");
        assert_eq!(mode_text((3840, 1080, 119.969)), "3840×1080 at 119.97 Hz");
        assert_eq!(mode_text((1920, 1080, 60.007)), "1920×1080 at 60 Hz");
        assert!(same_mode((1920, 1080, 60.007), (1920, 1080, 59.95)));
        assert!(!same_mode((5120, 1440, 143.984), (3840, 1080, 119.969)));
        assert!(!same_mode((3840, 1080, 119.969), (3840, 1080, 59.98)));
    }

    /// `cargo test -p hwpulse-providers real_monitors -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "asks the real compositor; for checking on a desktop"]
    async fn real_monitors() {
        use crate::Provider;
        let changes = Arc::new(tokio::sync::Notify::new());
        let mut provider = DisplayProvider::discover_with_compositor(
            &SysRoot::host(),
            Arc::default(),
            Arc::clone(&changes),
        )
        .unwrap()
        .expect("no connected monitor");
        let answered = async {
            while !provider.is_ready() {
                changes.notified().await;
            }
        };
        let waited = tokio::time::timeout(std::time::Duration::from_secs(5), answered).await;
        assert!(waited.is_ok(), "the compositor watcher never settled");
        provider.refresh();
        for (metric, value) in provider.metrics.iter().zip(&provider.values) {
            println!("{:<28} {:<44} {value:?}", metric.id.as_str(), metric.label);
        }
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(parse_edid(&[0_u8; 10]), None);
        assert_eq!(parse_edid(&[1_u8; 128]), None);
    }
}
