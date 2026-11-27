// SPDX-License-Identifier: GPL-3.0-or-later

//! History export to CSV and JSON, shared by the CLI and the app.
//!
//! Pure text generation: callers fetch the samples (`GetHistory`) and write
//! the result wherever they like.

use std::fmt::Write;

use crate::Unit;

/// The samples of one metric.
#[derive(Debug, Clone, Copy)]
pub struct Series<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub unit: Unit,
    /// `(timestamp_ms, value)`, oldest first.
    pub samples: &'a [(u64, f64)],
}

/// Export formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Csv,
    Json,
}

impl Format {
    /// The format matching a file name (`.json`), CSV otherwise.
    pub fn for_file_name(name: &str) -> Self {
        if name.to_ascii_lowercase().ends_with(".json") {
            Format::Json
        } else {
            Format::Csv
        }
    }

    pub fn render(self, series: &[Series<'_>]) -> String {
        match self {
            Format::Csv => csv(series),
            Format::Json => json(series),
        }
    }
}

/// One row per sample: `time,timestamp_ms,metric,label,unit,value`, with
/// `time` in UTC (ISO 8601), sorted by time.
pub fn csv(series: &[Series<'_>]) -> String {
    let mut rows: Vec<(u64, usize, f64)> = series
        .iter()
        .enumerate()
        .flat_map(|(index, s)| s.samples.iter().map(move |&(t, v)| (t, index, v)))
        .collect();
    rows.sort_by_key(|&(t, index, _)| (t, index));
    let mut out = String::from("time,timestamp_ms,metric,label,unit,value\n");
    for (timestamp, index, value) in rows {
        let s = &series[index];
        let _ = writeln!(
            out,
            "{},{timestamp},{},{},{},{value}",
            utc_iso(timestamp),
            csv_field(s.id),
            csv_field(s.label),
            s.unit.as_str(),
        );
    }
    out
}

/// `{"metrics": [{"id", "label", "unit", "samples": [[timestamp_ms, value]]}]}`.
pub fn json(series: &[Series<'_>]) -> String {
    let mut out = String::from("{\"metrics\":[");
    for (index, s) in series.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "\n{{\"id\":{},\"label\":{},\"unit\":{},\"samples\":[",
            json_string(s.id),
            json_string(s.label),
            json_string(s.unit.as_str()),
        );
        for (i, (timestamp, value)) in s.samples.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            if value.is_finite() {
                let _ = write!(out, "[{timestamp},{value}]");
            } else {
                let _ = write!(out, "[{timestamp},null]");
            }
        }
        out.push_str("]}");
    }
    out.push_str("\n]}\n");
    out
}

fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_owned()
    }
}

fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `2026-11-27T17:23:37.399Z` for a Unix time in milliseconds.
pub fn utc_iso(timestamp_ms: u64) -> String {
    let millis = timestamp_ms % 1000;
    let seconds = timestamp_ms / 1000;
    let (days, of_day) = (seconds / 86_400, seconds % 86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60
    )
}

/// Date of a day count since 1970-01-01 (Howard Hinnant's algorithm,
/// restricted to dates after the epoch).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_series() -> [Series<'static>; 2] {
        [
            Series {
                id: "cpu.package.temp",
                label: "Temperatura del paquete",
                unit: Unit::Celsius,
                samples: &[(1_764_264_217_399, 61.0), (1_764_264_218_399, 62.5)],
            },
            Series {
                id: "peripheral.mx.battery",
                label: "Batería: MX, \"Master\"",
                unit: Unit::Percent,
                samples: &[(1_764_264_217_900, 45.0)],
            },
        ]
    }

    #[test]
    fn utc_dates() {
        assert_eq!(utc_iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(utc_iso(951_782_400_000), "2000-02-29T00:00:00.000Z");
        assert_eq!(utc_iso(1_764_264_217_399), "2025-11-27T17:23:37.399Z");
    }

    #[test]
    fn csv_is_sorted_by_time_and_quoted() {
        assert_eq!(
            csv(&sample_series()),
            "time,timestamp_ms,metric,label,unit,value\n\
             2025-11-27T17:23:37.399Z,1764264217399,cpu.package.temp,Temperatura del paquete,celsius,61\n\
             2025-11-27T17:23:37.900Z,1764264217900,peripheral.mx.battery,\"Batería: MX, \"\"Master\"\"\",percent,45\n\
             2025-11-27T17:23:38.399Z,1764264218399,cpu.package.temp,Temperatura del paquete,celsius,62.5\n"
        );
    }

    #[test]
    fn json_escapes_text() {
        let text = json(&sample_series());
        assert!(text.starts_with("{\"metrics\":[\n{\"id\":\"cpu.package.temp\""));
        assert!(text.contains("\"samples\":[[1764264217399,61],[1764264218399,62.5]]"));
        assert!(text.contains("\"label\":\"Batería: MX, \\\"Master\\\"\""));
        assert!(text.ends_with("]}\n"));
        assert_eq!(Format::for_file_name("a.JSON"), Format::Json);
        assert_eq!(Format::for_file_name("a.csv"), Format::Csv);
    }
}
