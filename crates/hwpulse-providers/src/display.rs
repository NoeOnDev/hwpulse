// SPDX-License-Identifier: GPL-3.0-or-later

//! Connected monitors from DRM connectors and their EDID (name, maker,
//! preferred mode, size), plus the built-in panel's backlight. Connectors
//! are re-scanned when udev reports a display change.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit, Value, sanitize_segment};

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

/// Connected outputs and the panel backlight.
#[derive(Debug)]
pub struct DisplayProvider {
    root: SysRoot,
    hotplug: Arc<AtomicU64>,
    seen_hotplug: u64,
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
        let mut provider = Self {
            root: root.clone(),
            seen_hotplug: hotplug.load(Ordering::Relaxed),
            hotplug,
            metrics: Vec::new(),
            values: Vec::new(),
            backlight: None,
        };
        provider.scan();
        if provider.metrics.is_empty() {
            return Ok(None);
        }
        Ok(Some(provider))
    }

    fn scan(&mut self) {
        self.metrics.clear();
        self.values.clear();
        let connectors = list_dir(&self.root.path("/sys/class/drm"), |n| {
            n.starts_with("card") && n.contains('-')
        });
        for (name, dir) in connectors {
            if read_trimmed(&dir.join("status")).as_deref() != Some("connected") {
                continue;
            }
            // card1-eDP-1 → eDP-1
            let connector = name
                .split_once('-')
                .map_or(name.as_str(), |(_, c)| c)
                .to_owned();
            let id = sanitize_segment(&connector);
            let internal = connector.starts_with("eDP") || connector.starts_with("LVDS");
            let edid = std::fs::read(dir.join("edid"))
                .ok()
                .and_then(|b| parse_edid(&b));
            let title = if internal {
                "Pantalla del portátil".to_owned()
            } else {
                edid.as_ref()
                    .and_then(|e| e.name.clone())
                    .unwrap_or_else(|| format!("Monitor {connector}"))
            };
            let mut facts = vec![("connector", "conexión", connector.clone())];
            if let Some(edid) = &edid {
                if let Some((w, h, hz)) = edid.preferred {
                    facts.push(("mode", "resolución nativa", format!("{w}×{h} a {hz:.0} Hz")));
                }
                if let Some(inches) = edid.diagonal_inches {
                    facts.push(("size", "tamaño", format!("{inches:.1}\"")));
                }
                let maker = match &edid.name {
                    Some(model) if !internal => format!("{} ({model})", edid.maker),
                    _ => edid.maker.clone(),
                };
                facts.push(("maker", "fabricante", maker));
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

        self.backlight = list_dir(&self.root.path("/sys/class/backlight"), |_| true)
            .into_iter()
            .next()
            .and_then(|(_, dir)| {
                let max: f64 = read_trimmed(&dir.join("max_brightness"))?.parse().ok()?;
                let file = CachedFile::open_optional(dir.join("brightness"))?;
                let m = descriptor(
                    &["display", "backlight"],
                    "Brillo de la pantalla del portátil".into(),
                    Unit::Percent,
                    Category::Displays,
                    Tier::Medium,
                )?;
                self.metrics.push(m);
                self.values.push(None);
                Some((self.metrics.len() - 1, file, max))
            });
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
    fn rejects_garbage() {
        assert_eq!(parse_edid(&[0_u8; 10]), None);
        assert_eq!(parse_edid(&[1_u8; 128]), None);
    }
}
