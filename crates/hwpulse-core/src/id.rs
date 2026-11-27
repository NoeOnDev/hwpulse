// SPDX-License-Identifier: GPL-3.0-or-later

//! Metric identifiers.

use std::fmt;
use std::sync::Arc;

/// Stable, hierarchical identifier of a metric, such as `cpu.core.3.temp`.
///
/// Identifiers are dot-separated segments of lowercase ASCII letters, digits
/// and underscores. They are part of the public D-Bus contract, so a metric
/// keeps its identifier across releases. Cloning is cheap (shared string).
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MetricId(Arc<str>);

/// Error returned when a string is not a valid [`MetricId`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid metric id {0:?}: expected dot-separated segments of [a-z0-9_]")]
pub struct InvalidMetricId(pub String);

impl MetricId {
    /// Parses and validates an identifier.
    pub fn new(id: &str) -> Result<Self, InvalidMetricId> {
        let valid = !id.is_empty()
            && id.split('.').all(|segment| {
                !segment.is_empty()
                    && segment
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            });
        if valid {
            Ok(Self(Arc::from(id)))
        } else {
            Err(InvalidMetricId(id.to_owned()))
        }
    }

    /// Builds an identifier from segments, sanitizing each one with
    /// [`sanitize_segment`]. Empty segments are skipped.
    pub fn from_segments<'a>(
        segments: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, InvalidMetricId> {
        let joined = segments
            .into_iter()
            .map(sanitize_segment)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(".");
        Self::new(&joined)
    }

    /// The identifier as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for MetricId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for MetricId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MetricId({})", self.0)
    }
}

/// Turns arbitrary text (a sensor label, a device model) into a valid id
/// segment: lowercase ASCII, other characters collapsed into single `_`.
///
/// ```
/// assert_eq!(hwpulse_core::sanitize_segment("Package id 0"), "package_id_0");
/// assert_eq!(hwpulse_core::sanitize_segment("MX Master 4"), "mx_master_4");
/// ```
pub fn sanitize_segment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_owned()
}

/// Matches an identifier against a pattern where `*` matches any run of
/// characters (including dots). A pattern without `*` must match exactly.
///
/// ```
/// use hwpulse_core::pattern_matches;
/// assert!(pattern_matches("cpu.*", "cpu.core.0.temp"));
/// assert!(pattern_matches("*.temp", "gpu.nvidia0.temp"));
/// assert!(!pattern_matches("cpu.usage", "cpu.usage.max"));
/// ```
pub fn pattern_matches(pattern: &str, id: &str) -> bool {
    let mut parts = pattern.split('*');
    let Some(first) = parts.next() else {
        return id.is_empty();
    };
    let Some(mut rest) = id.strip_prefix(first) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else {
        // No `*` in the pattern: exact match.
        return rest.is_empty();
    };
    for part in middle {
        match rest.find(part) {
            Some(pos) => rest = &rest[pos + part.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_ids() {
        for id in [
            "cpu",
            "cpu.usage",
            "cpu.core.10.temp",
            "disk.nvme0.temp_sensor_2",
        ] {
            assert!(MetricId::new(id).is_ok(), "{id}");
        }
    }

    #[test]
    fn rejects_invalid_ids() {
        for id in [
            "",
            "Cpu",
            "cpu..temp",
            ".cpu",
            "cpu.",
            "cpu temp",
            "cpu-temp",
            "cpú",
        ] {
            assert!(MetricId::new(id).is_err(), "{id}");
        }
    }

    #[test]
    fn builds_from_sanitized_segments() {
        let id = MetricId::from_segments(["hwmon", "ucsi_source_psy_USBC000:001", "in0"]).unwrap();
        assert_eq!(id.as_str(), "hwmon.ucsi_source_psy_usbc000_001.in0");
    }

    #[test]
    fn sanitize_collapses_and_trims() {
        assert_eq!(sanitize_segment("  Sensor  2 "), "sensor_2");
        assert_eq!(sanitize_segment("---"), "");
    }

    #[test]
    fn patterns() {
        assert!(pattern_matches("*", "anything.here"));
        assert!(pattern_matches("cpu.*.temp", "cpu.core.3.temp"));
        assert!(!pattern_matches("cpu.*.temp", "cpu.core.3.freq"));
        assert!(pattern_matches("cpu.usage", "cpu.usage"));
        assert!(!pattern_matches("gpu.*", "cpu.usage"));
    }
}
