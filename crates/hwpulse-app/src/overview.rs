// SPDX-License-Identifier: GPL-3.0-or-later

//! What the overview page shows: one card per component (the processor,
//! the memory, each GPU, each disk, the battery, the fans, the peripherals),
//! each with a main value charted and a few secondary ones. Clicking a card
//! opens the component's page. Mirrors the menu of the GNOME Shell
//! extension (`summaryRows` in `format.js`).

use hwpulse_core::{Category, Unit, pattern_matches};
use hwpulse_i18n::tr;

use crate::client::Metric;
use crate::page::{PageKind, disk_icon};

/// A secondary value of a card.
#[derive(Debug, Clone)]
pub(crate) struct Extra<'a> {
    pub(crate) metric: &'a Metric,
    /// Word before the value when the unit alone does not say what it is
    /// ("Swap 99 %", "VRAM 1.3 GiB", the name of a peripheral).
    pub(crate) prefix: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Component<'a> {
    pub(crate) title: String,
    pub(crate) icon: &'static str,
    pub(crate) page: PageKind,
    /// The main value; `None` for a card of values only (peripherals).
    pub(crate) main: Option<&'a Metric>,
    /// The main value is a level against a limit that barely moves (a
    /// battery's charge): shown as a meter, not charted.
    pub(crate) meter: bool,
    pub(crate) extras: Vec<Extra<'a>>,
    /// A GPU's power state: a sleeping GPU shows "Asleep".
    pub(crate) state: Option<&'a Metric>,
}

/// The overview's cards for the metrics this machine has, in order.
pub(crate) fn components<'a>(metrics: &'a [Metric]) -> Vec<Component<'a>> {
    let find = |id: &str| metrics.iter().find(|m| m.id == id);
    let extra = |metric: &'a Metric, prefix: Option<&str>| Extra {
        metric,
        prefix: prefix.map(str::to_owned),
    };
    let mut cards = Vec::new();

    if let Some(usage) = find("cpu.usage") {
        cards.push(Component {
            title: tr("Processor").into(),
            icon: PageKind::Category(Category::Cpu).icon(),
            page: PageKind::Category(Category::Cpu),
            main: Some(usage),
            extras: ["cpu.package.temp", "cpu.power", "cpu.freq"]
                .into_iter()
                .filter_map(find)
                .map(|m| extra(m, None))
                .collect(),
            meter: false,
            state: None,
        });
    }
    if let Some(usage) = find("memory.usage") {
        let mut extras: Vec<Extra<'_>> = find("memory.used")
            .map(|m| extra(m, None))
            .into_iter()
            .collect();
        extras.extend(find("memory.swap.usage").map(|m| extra(m, Some("Swap"))));
        cards.push(Component {
            title: tr("Memory").into(),
            icon: PageKind::Category(Category::Memory).icon(),
            page: PageKind::Category(Category::Memory),
            main: Some(usage),
            extras,
            meter: false,
            state: None,
        });
    }
    cards.extend(gpus(metrics));
    cards.extend(disks(metrics));
    for device in devices(metrics, "battery") {
        let field = |f: &str| {
            metrics
                .iter()
                .find(|m| m.id == format!("battery.{device}.{f}"))
        };
        let Some(percent) = field("percent") else {
            continue;
        };
        cards.push(Component {
            title: tr("Battery").into(),
            icon: PageKind::Category(Category::Power).icon(),
            page: PageKind::Category(Category::Power),
            main: Some(percent),
            meter: true,
            extras: ["state", "rate"]
                .into_iter()
                .filter_map(field)
                .map(|m| extra(m, None))
                .collect(),
            state: None,
        });
    }
    let fans: Vec<&Metric> = metrics
        .iter()
        .filter(|m| pattern_matches("hwmon.*.fan*", &m.id))
        .collect();
    if let Some((first, rest)) = fans.split_first() {
        cards.push(Component {
            title: tr("Fans").into(),
            icon: "hwpulse-fan-symbolic",
            page: PageKind::Category(Category::Sensors),
            main: Some(first),
            extras: rest.iter().map(|m| extra(m, None)).collect(),
            meter: false,
            state: None,
        });
    }
    let batteries: Vec<Extra<'_>> = metrics
        .iter()
        .filter(|m| pattern_matches("peripheral.*.battery", &m.id))
        .map(|m| extra(m, Some(&short_device_name(device_of(&m.label)))))
        .collect();
    if !batteries.is_empty() {
        cards.push(Component {
            title: tr("Peripherals").into(),
            icon: PageKind::Category(Category::Peripherals).icon(),
            page: PageKind::Category(Category::Peripherals),
            main: None,
            extras: batteries,
            meter: false,
            state: None,
        });
    }
    cards
}

fn gpus(metrics: &[Metric]) -> Vec<Component<'_>> {
    let list = devices(metrics, "gpu");
    list.iter()
        .filter_map(|device| {
            let field = |f: &str| metrics.iter().find(|m| m.id == format!("gpu.{device}.{f}"));
            let main = field("usage").or_else(|| field("busy"))?;
            let mut extras: Vec<Extra<'_>> = ["temp", "power"]
                .into_iter()
                .filter_map(field)
                .map(|m| Extra {
                    metric: m,
                    prefix: None,
                })
                .collect();
            extras.extend(field("vram_used").map(|m| Extra {
                metric: m,
                prefix: Some("VRAM".into()),
            }));
            Some(Component {
                title: device_title("gpu", device, &list),
                icon: PageKind::Category(Category::Gpu).icon(),
                page: PageKind::Category(Category::Gpu),
                main: Some(main),
                extras,
                meter: false,
                state: field("state"),
            })
        })
        .collect()
}

fn disks(metrics: &[Metric]) -> Vec<Component<'_>> {
    let list = devices(metrics, "disk");
    list.iter()
        .filter_map(|device| {
            let field = |f: &str| {
                metrics
                    .iter()
                    .find(|m| m.id == format!("disk.{device}.{f}"))
            };
            // Activity when the disk reports it; otherwise its temperature.
            let main = field("busy").or_else(|| field("temp"))?;
            let extras = [("temp", None), ("read", Some("↓")), ("write", Some("↑"))]
                .into_iter()
                .filter_map(|(f, prefix)| field(f).map(|m| (m, prefix)))
                .filter(|(m, _)| m.id != main.id)
                .map(|(metric, prefix)| Extra {
                    metric,
                    prefix: prefix.map(str::to_owned),
                })
                .collect();
            Some(Component {
                title: device_title("disk", device, &list),
                icon: disk_icon(device),
                page: PageKind::Category(Category::Storage),
                main: Some(main),
                extras,
                meter: false,
                state: None,
            })
        })
        .collect()
}

/// Device names (`nvidia0`, `nvme0n1`) of `group`, in metric order.
pub(crate) fn devices(metrics: &[Metric], group: &str) -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    for metric in metrics {
        let mut parts = metric.id.split('.');
        if parts.next() == Some(group)
            && let Some(device) = parts.next()
            && !list.iter().any(|d| d == device)
        {
            list.push(device.to_owned());
        }
    }
    list
}

/// "NVIDIA GPU", "Intel iGPU", "AMD GPU 2", "SSD", "Disk sda"… `all` are
/// the devices of the same group, to number or name them when there are
/// several of a kind.
pub(crate) fn device_title(group: &str, device: &str, all: &[String]) -> String {
    let vendor = device.trim_end_matches(|c: char| c.is_ascii_digit());
    match group {
        "gpu" => {
            let name = match vendor {
                "nvidia" => tr("NVIDIA GPU"),
                "amd" => tr("AMD GPU"),
                "intel" => tr("Intel iGPU"),
                _ => "GPU",
            };
            let same = all
                .iter()
                .filter(|d| d.trim_end_matches(|c: char| c.is_ascii_digit()) == vendor)
                .count();
            match device[vendor.len()..].parse::<u32>() {
                Ok(n) if same > 1 => format!("{name} {}", n + 1),
                _ => name.to_owned(),
            }
        }
        "disk" => {
            let name = if device.starts_with("nvme") {
                "SSD"
            } else {
                tr("Disk")
            };
            if all.len() > 1 {
                format!("{name} {device}")
            } else {
                name.to_owned()
            }
        }
        _ => device.to_owned(),
    }
}

/// The device a label of the daemon names after a colon ("Battery: MX
/// Keys" → "MX Keys"), whatever the language of the label.
pub(crate) fn device_of(label: &str) -> &str {
    label.split_once(": ").map_or(label, |(_, device)| device)
}

/// Words that say nothing about which device it is.
const FILLER_WORDS: [&str; 9] = [
    "logitech",
    "wireless",
    "gaming",
    "mouse",
    "keyboard",
    "lightspeed",
    "bluetooth",
    "receiver",
    "combo",
];

/// "G304 Lightspeed Wireless Gaming Mouse" → "G304"; names that would be
/// left empty stay as they are.
pub(crate) fn short_device_name(name: &str) -> String {
    let kept: Vec<&str> = name
        .split_whitespace()
        .filter(|w| !FILLER_WORDS.contains(&w.to_lowercase().as_str()))
        .collect();
    if kept.is_empty() {
        name.to_owned()
    } else {
        kept.join(" ")
    }
}

/// Whether a secondary value carries no information: a battery that is
/// not discharging has no rate.
pub(crate) fn hides_when_zero(metric: &Metric) -> bool {
    metric.id.starts_with("battery.") && metric.unit == Unit::Watts
}

#[cfg(test)]
mod tests {
    use hwpulse_core::Tier;

    use super::*;

    fn metric(id: &str, unit: Unit, label: &str) -> Metric {
        Metric {
            id: id.into(),
            label: label.into(),
            unit,
            category: None,
            tier: Tier::Fast,
        }
    }

    fn sample() -> Vec<Metric> {
        [
            ("cpu.usage", Unit::Percent, ""),
            ("cpu.package.temp", Unit::Celsius, ""),
            ("cpu.load.1", Unit::None, ""),
            ("memory.usage", Unit::Percent, ""),
            ("memory.used", Unit::Bytes, ""),
            ("memory.swap.usage", Unit::Percent, ""),
            ("gpu.intel0.busy", Unit::Percent, ""),
            ("gpu.nvidia0.state", Unit::None, ""),
            ("gpu.nvidia0.usage", Unit::Percent, ""),
            ("gpu.nvidia0.temp", Unit::Celsius, ""),
            ("gpu.nvidia0.vram_used", Unit::Bytes, ""),
            ("disk.nvme0n1.read", Unit::BytesPerSecond, ""),
            ("disk.nvme0n1.busy", Unit::Percent, ""),
            ("disk.nvme0n1.temp", Unit::Celsius, ""),
            ("hwmon.hp.fan1", Unit::Rpm, ""),
            ("hwmon.hp.fan2", Unit::Rpm, ""),
            ("battery.bat0.percent", Unit::Percent, ""),
            ("battery.bat0.rate", Unit::Watts, ""),
            (
                "peripheral.g304.battery",
                Unit::Percent,
                "Battery: G304 Lightspeed Wireless Gaming Mouse",
            ),
        ]
        .into_iter()
        .map(|(id, unit, label)| metric(id, unit, label))
        .collect()
    }

    #[test]
    fn one_card_per_component() {
        let metrics = sample();
        let cards = components(&metrics);
        let titles: Vec<&str> = cards.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Processor",
                "Memory",
                "Intel iGPU",
                "NVIDIA GPU",
                "SSD",
                "Battery",
                "Fans",
                "Peripherals"
            ]
        );
        let nvidia = &cards[3];
        assert_eq!(
            nvidia.main.map(|m| m.id.as_str()),
            Some("gpu.nvidia0.usage")
        );
        assert_eq!(
            nvidia.state.map(|m| m.id.as_str()),
            Some("gpu.nvidia0.state")
        );
        assert_eq!(nvidia.extras[1].prefix.as_deref(), Some("VRAM"));
        let ssd = &cards[4];
        assert_eq!(ssd.main.map(|m| m.id.as_str()), Some("disk.nvme0n1.busy"));
        let ssd_extras: Vec<&str> = ssd.extras.iter().map(|e| e.metric.id.as_str()).collect();
        assert_eq!(ssd_extras, ["disk.nvme0n1.temp", "disk.nvme0n1.read"]);
        assert_eq!(cards[1].extras[1].prefix.as_deref(), Some("Swap"));
        assert_eq!(cards[6].extras.len(), 1); // the second fan
        assert!(cards[5].meter, "the battery is a meter");
        assert!(!cards[0].meter && !cards[6].meter);
        let peripherals = &cards[7];
        assert!(peripherals.main.is_none());
        assert_eq!(peripherals.extras[0].prefix.as_deref(), Some("G304"));
        assert_eq!(peripherals.page, PageKind::Category(Category::Peripherals));
    }

    #[test]
    fn device_titles() {
        let two = ["amd0".to_owned(), "amd1".to_owned()];
        assert_eq!(device_title("gpu", "amd1", &two), "AMD GPU 2");
        assert_eq!(
            device_title(
                "gpu",
                "nvidia0",
                &["nvidia0".to_owned(), "intel0".to_owned()]
            ),
            "NVIDIA GPU"
        );
        assert_eq!(
            device_title("disk", "nvme0n1", &["nvme0n1".to_owned()]),
            "SSD"
        );
        assert_eq!(
            device_title("disk", "sda", &["nvme0n1".to_owned(), "sda".to_owned()]),
            "Disk sda"
        );
    }

    #[test]
    fn short_names() {
        assert_eq!(
            short_device_name("G304 Lightspeed Wireless Gaming Mouse"),
            "G304"
        );
        assert_eq!(short_device_name("MX Keys Mini"), "MX Keys Mini");
        assert_eq!(short_device_name("Wireless Mouse"), "Wireless Mouse");
        // The daemon's label, in either language.
        assert_eq!(device_of("Battery: MX Keys Mini"), "MX Keys Mini");
        assert_eq!(device_of("Batería: MX Keys Mini"), "MX Keys Mini");
        assert_eq!(device_of("MX Keys Mini"), "MX Keys Mini");
    }
}
