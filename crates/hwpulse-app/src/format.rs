// SPDX-License-Identifier: GPL-3.0-or-later

//! Text shown for a value (mirrors the extension's `format.js`).

use hwpulse_core::Value;

use crate::client::Metric;

/// Human text for a metric value.
pub(crate) fn value_text(metric: &Metric, value: Option<&Value>) -> String {
    match value {
        None => "—".to_owned(),
        Some(Value::Text(text)) => state_text(text).to_owned(),
        Some(Value::Number(n)) if metric.id.ends_with(".online") => if *n > 0.0 {
            "Conectado"
        } else {
            "Desconectado"
        }
        .to_owned(),
        Some(Value::Number(n)) => metric.unit.format(*n),
    }
}

/// Spanish text for the daemon's textual states.
fn state_text(code: &str) -> &str {
    match code {
        "charging" => "Cargando",
        "discharging" => "Descargando",
        "fully_charged" => "Completa",
        "empty" => "Vacía",
        "pending_charge" => "Carga pendiente",
        "pending_discharge" => "Descarga pendiente",
        "unknown" => "Desconocido",
        "active" => "Activa",
        "suspended" => "En reposo",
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
            "En reposo"
        );
        let online = metric("power.adp1.online", Unit::None);
        assert_eq!(value_text(&online, Some(&Value::Number(1.0))), "Conectado");
    }
}
