// SPDX-License-Identifier: GPL-3.0-or-later

//! Text shown for a value (mirrors the extension's `format.js`).

use hwpulse_core::Value;
use hwpulse_i18n::{tr, trc};

use crate::client::Metric;

/// Human text for a metric value.
pub(crate) fn value_text(metric: &Metric, value: Option<&Value>) -> String {
    match value {
        None => "—".to_owned(),
        Some(Value::Text(text)) => state_text(text).to_owned(),
        Some(Value::Number(n)) if metric.id.ends_with(".online") => if *n > 0.0 {
            tr("Connected")
        } else {
            tr("Disconnected")
        }
        .to_owned(),
        Some(Value::Number(n)) => metric.unit.format(*n),
    }
}

/// Text for the states the daemon sends as codes (a battery's, a GPU's);
/// any other text is the daemon's own, already in the user's language.
fn state_text(code: &str) -> &str {
    match code {
        "charging" => tr("Charging"),
        "discharging" => tr("Discharging"),
        "fully_charged" => tr("Fully charged"),
        // Adjectives that agree with their noun in other languages: the
        // context tells them from the same word said of something else.
        "empty" => trc("battery", "Empty"),
        "pending_charge" => tr("Pending charge"),
        "pending_discharge" => tr("Pending discharge"),
        "unknown" => tr("Unknown"),
        "active" => trc("GPU", "Active"),
        "suspended" => tr("Asleep"),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use hwpulse_core::Unit;

    use super::*;

    fn metric(id: &str, unit: Unit) -> Metric {
        Metric {
            id: id.into(),
            label: String::new(),
            unit,
            category: None,
            tier: hwpulse_core::Tier::Fast,
        }
    }

    #[test]
    fn texts() {
        let temp = metric("cpu.package.temp", Unit::Celsius);
        assert_eq!(value_text(&temp, Some(&Value::Number(61.6))), "62 °C");
        assert_eq!(value_text(&temp, None), "—");
        let state = metric("gpu.nvidia0.state", Unit::None);
        assert_eq!(
            value_text(&state, Some(&Value::Text("suspended".into()))),
            "Asleep"
        );
        let online = metric("power.adp1.online", Unit::None);
        assert_eq!(value_text(&online, Some(&Value::Number(1.0))), "Connected");
    }
}
