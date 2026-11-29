// SPDX-License-Identifier: GPL-3.0-or-later

//! What a metric is: unit, category, sampling tier and value.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use crate::MetricId;

/// Physical unit of a metric value.
///
/// The string form ([`Unit::as_str`]) is part of the D-Bus contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unit {
    /// Degrees Celsius.
    Celsius,
    /// Percentage, 0–100.
    Percent,
    /// Megahertz.
    Megahertz,
    /// Memory transfer rate, in megatransfers per second.
    MegatransfersPerSecond,
    /// Watts.
    Watts,
    /// Watt-hours.
    WattHours,
    /// Volts.
    Volts,
    /// Amperes.
    Amperes,
    /// Bytes.
    Bytes,
    /// Bytes per second.
    BytesPerSecond,
    /// Link speed, in megabits per second.
    MegabitsPerSecond,
    /// Radio signal level, in dBm.
    Dbm,
    /// Revolutions per minute.
    Rpm,
    /// Seconds.
    Seconds,
    /// A plain count (cycles, processes, a performance state number…).
    Count,
    /// Text or a dimensionless value.
    None,
}

impl Unit {
    const ALL: [Unit; 16] = [
        Unit::Celsius,
        Unit::Percent,
        Unit::Megahertz,
        Unit::MegatransfersPerSecond,
        Unit::Watts,
        Unit::WattHours,
        Unit::Volts,
        Unit::Amperes,
        Unit::Bytes,
        Unit::BytesPerSecond,
        Unit::MegabitsPerSecond,
        Unit::Dbm,
        Unit::Rpm,
        Unit::Seconds,
        Unit::Count,
        Unit::None,
    ];

    /// Stable wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Unit::Celsius => "celsius",
            Unit::Percent => "percent",
            Unit::Megahertz => "megahertz",
            Unit::MegatransfersPerSecond => "megatransfers_per_second",
            Unit::Watts => "watts",
            Unit::WattHours => "watt_hours",
            Unit::Volts => "volts",
            Unit::Amperes => "amperes",
            Unit::Bytes => "bytes",
            Unit::BytesPerSecond => "bytes_per_second",
            Unit::MegabitsPerSecond => "megabits_per_second",
            Unit::Dbm => "dbm",
            Unit::Rpm => "rpm",
            Unit::Seconds => "seconds",
            Unit::Count => "count",
            Unit::None => "none",
        }
    }

    /// Parses a wire name produced by [`Unit::as_str`].
    pub fn from_wire(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|u| u.as_str() == name)
    }

    /// Formats a value for people, with the unit symbol and a sensible
    /// precision (bytes are scaled to KiB/MiB/GiB).
    ///
    /// ```
    /// use hwpulse_core::Unit;
    /// assert_eq!(Unit::Celsius.format(61.0), "61 °C");
    /// assert_eq!(Unit::Bytes.format(16.0 * 1024.0 * 1024.0 * 1024.0), "16.0 GiB");
    /// assert_eq!(Unit::Percent.format(4.26), "4.3 %");
    /// ```
    pub fn format(self, value: f64) -> String {
        match self {
            Unit::Celsius => format!("{value:.0} °C"),
            // Small shares (the daemon's own CPU) need two decimals.
            Unit::Percent if value > 0.0 && value < 1.0 => format!("{value:.2} %"),
            Unit::Percent => format!("{value:.1} %"),
            // "3.49 GHz" reads faster than "3494 MHz".
            Unit::Megahertz if value >= 1000.0 => format!("{:.2} GHz", value / 1000.0),
            Unit::Megahertz => format!("{value:.0} MHz"),
            Unit::MegatransfersPerSecond => format!("{value:.0} MT/s"),
            Unit::Watts => format!("{value:.1} W"),
            Unit::WattHours => format!("{value:.2} Wh"),
            Unit::Volts => format!("{value:.2} V"),
            Unit::Amperes => format!("{value:.2} A"),
            Unit::Bytes => format_bytes(value, ""),
            Unit::BytesPerSecond => format_bytes(value, "/s"),
            Unit::MegabitsPerSecond if value >= 1000.0 => format!("{:.1} Gb/s", value / 1000.0),
            Unit::MegabitsPerSecond => format!("{value:.0} Mb/s"),
            Unit::Dbm => format!("{value:.0} dBm"),
            Unit::Rpm => format!("{value:.0} RPM"),
            Unit::Seconds => format_duration(value),
            Unit::Count | Unit::None => {
                if value.fract() == 0.0 {
                    format!("{value:.0}")
                } else {
                    format!("{value:.2}")
                }
            }
        }
    }
}

fn format_bytes(value: f64, suffix: &str) -> String {
    const STEPS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut scaled = value;
    let mut step = 0;
    while scaled.abs() >= 1024.0 && step < STEPS.len() - 1 {
        scaled /= 1024.0;
        step += 1;
    }
    if step == 0 {
        format!("{scaled:.0} {}{suffix}", STEPS[step])
    } else {
        format!("{scaled:.1} {}{suffix}", STEPS[step])
    }
}

fn format_duration(seconds: f64) -> String {
    // Rounded before splitting: 7180 s is "2 h 0 min", not "1 h 60 min".
    if seconds.round() < 60.0 {
        return format!("{seconds:.0} s");
    }
    let minutes = (seconds / 60.0).round();
    if minutes < 60.0 {
        return format!("{minutes:.0} min");
    }
    let hours = (minutes / 60.0).floor();
    if hours < 48.0 {
        return format!("{hours:.0} h {:.0} min", minutes % 60.0);
    }
    // Days of uptime, years of an SSD powered on: minutes say nothing.
    format!("{:.0} d {:.0} h", (hours / 24.0).floor(), hours % 24.0)
}

/// Group a metric belongs to, used to organize the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Category {
    /// Processor.
    Cpu,
    /// RAM and swap.
    Memory,
    /// Graphics processors.
    Gpu,
    /// Disks and SSDs.
    Storage,
    /// Board temperatures and fans.
    Sensors,
    /// System battery and power adapters.
    Power,
    /// Wireless peripherals (mice, keyboards, headsets) and Bluetooth.
    Peripherals,
    /// Network interfaces.
    Network,
    /// Audio devices and streams.
    Audio,
    /// Monitors and the built-in panel.
    Displays,
    /// USB and PCI devices.
    Devices,
    /// Machine, operating system and firmware.
    System,
    /// HwPulse itself.
    HwPulse,
}

impl Category {
    const ALL: [Category; 13] = [
        Category::Cpu,
        Category::Memory,
        Category::Gpu,
        Category::Storage,
        Category::Sensors,
        Category::Power,
        Category::Peripherals,
        Category::Network,
        Category::Audio,
        Category::Displays,
        Category::Devices,
        Category::System,
        Category::HwPulse,
    ];

    /// Stable wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Category::Cpu => "cpu",
            Category::Memory => "memory",
            Category::Gpu => "gpu",
            Category::Storage => "storage",
            Category::Sensors => "sensors",
            Category::Power => "power",
            Category::Peripherals => "peripherals",
            Category::Network => "network",
            Category::Audio => "audio",
            Category::Displays => "displays",
            Category::Devices => "devices",
            Category::System => "system",
            Category::HwPulse => "hwpulse",
        }
    }

    /// Parses a wire name produced by [`Category::as_str`].
    pub fn from_wire(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == name)
    }
}

/// How often a metric may be read. Each tier has a minimum interval that
/// subscribers cannot go below, which protects slow or wake-sensitive
/// sources (see `docs/adr/0004-performance-rules.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Tier {
    /// Cheap kernel counters and NVML: read at the subscriber's pace, down
    /// to 250 ms (the app); the panel subscribes at 1 s.
    Fast,
    /// What the panel shows, about once per second.
    Bar,
    /// Slow sources such as ACPI or WMI.
    Medium,
    /// Sources that wake hardware (NVMe temperature) or change rarely.
    Slow,
    /// Cached values pushed by system services (UPower).
    Event,
}

impl Tier {
    const ALL: [Tier; 5] = [Tier::Fast, Tier::Bar, Tier::Medium, Tier::Slow, Tier::Event];

    /// Minimum interval between two reads of a metric in this tier.
    pub fn min_interval(self) -> Duration {
        match self {
            Tier::Fast => Duration::from_millis(250),
            Tier::Bar | Tier::Event => Duration::from_secs(1),
            Tier::Medium => Duration::from_secs(2),
            Tier::Slow => Duration::from_secs(10),
        }
    }

    /// Stable wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Tier::Fast => "fast",
            Tier::Bar => "bar",
            Tier::Medium => "medium",
            Tier::Slow => "slow",
            Tier::Event => "event",
        }
    }

    /// Parses a wire name produced by [`Tier::as_str`].
    pub fn from_wire(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == name)
    }
}

/// Static description of a metric.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricDescriptor {
    /// Stable identifier.
    pub id: MetricId,
    /// Human-readable label (Spanish, shown in the UI).
    pub label: String,
    /// Unit of the values.
    pub unit: Unit,
    /// UI group.
    pub category: Category,
    /// Sampling tier.
    pub tier: Tier,
}

/// A metric value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// A numeric reading in the metric's unit.
    Number(f64),
    /// A textual state, such as `charging` or `suspended`.
    Text(Arc<str>),
}

impl Value {
    /// The numeric value, if this is a number.
    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            Value::Text(_) => None,
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Number(n) => write!(f, "{n}"),
            Value::Text(t) => f.write_str(t),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_names_round_trip() {
        for unit in Unit::ALL {
            assert_eq!(Unit::from_wire(unit.as_str()), Some(unit));
        }
        for category in Category::ALL {
            assert_eq!(Category::from_wire(category.as_str()), Some(category));
        }
        for tier in Tier::ALL {
            assert_eq!(Tier::from_wire(tier.as_str()), Some(tier));
        }
    }

    #[test]
    fn formats_values() {
        assert_eq!(Unit::BytesPerSecond.format(1536.0), "1.5 KiB/s");
        assert_eq!(Unit::Bytes.format(512.0), "512 B");
        assert_eq!(Unit::Seconds.format(5400.0), "1 h 30 min");
        // Rounded before splitting into hours and minutes.
        assert_eq!(Unit::Seconds.format(7180.0), "2 h 0 min");
        assert_eq!(Unit::Seconds.format(3580.0), "1 h 0 min");
        // Two days or more: days and hours, without minutes.
        assert_eq!(Unit::Seconds.format(47.0 * 3600.0), "47 h 0 min");
        assert_eq!(
            Unit::Seconds.format(94.0 * 3600.0 + 49.0 * 60.0),
            "3 d 22 h"
        );
        assert_eq!(Unit::Seconds.format(16_685.0 * 3600.0), "695 d 5 h");
        assert_eq!(Unit::Seconds.format(59.6), "1 min");
        assert_eq!(Unit::Count.format(26.0), "26");
        assert_eq!(Unit::Watts.format(19.58), "19.6 W");
        assert_eq!(Unit::Megahertz.format(800.0), "800 MHz");
        assert_eq!(Unit::Megahertz.format(3494.0), "3.49 GHz");
        assert_eq!(Unit::MegabitsPerSecond.format(1000.0), "1.0 Gb/s");
        assert_eq!(Unit::MegabitsPerSecond.format(480.0), "480 Mb/s");
        assert_eq!(Unit::Dbm.format(-61.0), "-61 dBm");
        assert_eq!(Unit::Percent.format(0.083), "0.08 %");
        assert_eq!(Unit::Percent.format(0.0), "0.0 %");
    }

    #[test]
    fn slow_tier_is_slower_than_bar() {
        assert!(Tier::Slow.min_interval() > Tier::Bar.min_interval());
    }
}
