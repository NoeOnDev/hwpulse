// SPDX-License-Identifier: GPL-3.0-or-later

//! Alert rules: which metric conditions deserve a desktop notification.
//!
//! Pure logic without I/O. The daemon resolves the rules against the current
//! metrics ([`Alerts::resolve`]), keeps the returned metrics subscribed, and
//! after every scheduler cycle hands the latest values to
//! [`Alerts::evaluate`], which returns the notifications to send.
//!
//! Each rule fires once when its condition starts (after holding for a
//! while, so a short spike is not reported), and is re-armed only when the
//! value is clearly back to normal (hysteresis) and a cool-down passed.
//! "Once" survives a daemon restart and a peripheral reconnecting: the
//! alerts that fired are saved with the counters (ADR 0021).
//!
//! Times are those of the scheduler's monotonic clock, so a clock change
//! (NTP, a manual one) neither silences nor fires an alert.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use hwpulse_core::{MetricDescriptor, MetricId, Unit, Value, pattern_matches};
use hwpulse_i18n::{mark, tr, trf};
use serde::{Deserialize, Serialize};

/// How often the metrics watched only by alerts are read.
pub(crate) const ALERT_INTERVAL_MS: u32 = 10_000;

/// After a notification, the same alert stays quiet at least this long.
const COOLDOWN_MS: u64 = 10 * 60 * 1000;

/// A condition must hold over readings no further apart than this: two
/// hot readings an hour apart do not make "hot for a minute".
const MAX_GAP_MS: u64 = 30_000;

/// What makes a rule fire.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Condition {
    /// The number reaches the threshold or goes above it.
    Above,
    /// The number reaches the threshold or goes below it.
    Below,
    /// The text differs from the healthy value (its English text: the
    /// provider reports it translated, and so it is compared).
    TextNot(&'static str),
    /// The counter grew since it was last seen (remembered across restarts).
    Increase,
}

/// One built-in alert rule. Its texts are the English ones, translated
/// when shown.
#[derive(Debug)]
pub(crate) struct Rule {
    pub(crate) id: &'static str,
    label: &'static str,
    patterns: &'static [&'static str],
    condition: Condition,
    /// Unit of the watched metrics and of the threshold.
    pub(crate) unit: Unit,
    /// `None` for rules without an adjustable threshold.
    pub(crate) default_threshold: Option<f64>,
    /// Accepted threshold range.
    pub(crate) range: (f64, f64),
    /// How far back past the threshold the value must go to re-arm.
    hysteresis: f64,
    /// How long the condition must hold before notifying.
    sustain_ms: u64,
    /// Watch only while something else already reads the metric, because
    /// keeping it read would cost too much (NVML keeps ~19 MB loaded).
    pub(crate) passive: bool,
    summary: &'static str,
    /// Empty for rules that need no advice.
    advice: &'static str,
    urgent: bool,
}

impl Rule {
    /// The name of the rule, in the user's language.
    pub(crate) fn label(&self) -> &'static str {
        tr(self.label)
    }
}

/// What the SMART provider reports for a drive without warnings.
const HEALTHY: &str = mark("Healthy");

/// The built-in rules, in the order clients show them.
pub(crate) const RULES: &[Rule] = &[
    Rule {
        id: "cpu_temp",
        label: mark("Processor temperature"),
        patterns: &["cpu.package.temp"],
        condition: Condition::Above,
        unit: Unit::Celsius,
        default_threshold: Some(95.0),
        range: (40.0, 110.0),
        hysteresis: 5.0,
        sustain_ms: 60_000,
        passive: false,
        summary: mark("The processor is very hot"),
        advice: "",
        urgent: false,
    },
    Rule {
        id: "gpu_temp",
        label: mark("GPU temperature"),
        patterns: &["gpu.*.temp"],
        condition: Condition::Above,
        unit: Unit::Celsius,
        default_threshold: Some(87.0),
        range: (40.0, 110.0),
        hysteresis: 5.0,
        sustain_ms: 60_000,
        passive: true,
        summary: mark("The GPU is very hot"),
        advice: "",
        urgent: false,
    },
    Rule {
        id: "ssd_temp",
        label: mark("SSD temperature"),
        patterns: &["disk.*.temp"],
        condition: Condition::Above,
        unit: Unit::Celsius,
        default_threshold: Some(70.0),
        range: (40.0, 100.0),
        hysteresis: 5.0,
        sustain_ms: 60_000,
        passive: false,
        summary: mark("The SSD is very hot"),
        advice: "",
        urgent: false,
    },
    Rule {
        id: "ssd_health",
        label: mark("SSD health"),
        patterns: &["disk.*.smart.health"],
        condition: Condition::TextNot(HEALTHY),
        unit: Unit::None,
        default_threshold: None,
        range: (0.0, 0.0),
        hysteresis: 0.0,
        sustain_ms: 0,
        passive: false,
        summary: mark("The SSD reports a problem"),
        advice: mark("Back up your data as soon as possible."),
        urgent: true,
    },
    Rule {
        id: "ssd_wear",
        label: mark("SSD wear"),
        patterns: &["disk.*.smart.percent_used"],
        condition: Condition::Above,
        unit: Unit::Percent,
        default_threshold: Some(90.0),
        range: (10.0, 100.0),
        hysteresis: 0.0,
        sustain_ms: 0,
        passive: false,
        summary: mark("The SSD is nearing the end of its life"),
        advice: mark("Keep backups and plan its replacement."),
        urgent: false,
    },
    Rule {
        id: "peripheral_battery",
        label: mark("Low peripheral battery"),
        patterns: &["peripheral.*.battery"],
        condition: Condition::Below,
        unit: Unit::Percent,
        default_threshold: Some(15.0),
        range: (1.0, 50.0),
        hysteresis: 5.0,
        sustain_ms: 0,
        passive: false,
        summary: mark("Low battery on a peripheral"),
        advice: "",
        urgent: false,
    },
    Rule {
        id: "unsafe_shutdowns",
        label: mark("Unsafe shutdowns"),
        patterns: &["disk.*.smart.unsafe_shutdowns"],
        condition: Condition::Increase,
        unit: Unit::Count,
        default_threshold: None,
        range: (0.0, 0.0),
        hysteresis: 0.0,
        sustain_ms: 0,
        passive: false,
        summary: mark("The computer shut down unexpectedly"),
        advice: mark(
            "It is usually caused by a power cut, a drained battery or a \
             shutdown forced with the power button.",
        ),
        urgent: false,
    },
];

/// User choices for one rule; `None` keeps the default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct RuleSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) threshold: Option<f64>,
}

/// User choices for every rule, as stored in the configuration file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Settings {
    #[serde(default)]
    pub(crate) rules: BTreeMap<String, RuleSettings>,
}

/// What the alerts remember across restarts: the last values of the
/// [`Condition::Increase`] counters, by metric id, and the alerts that
/// fired and have not recovered, as `rule:metric`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Baseline {
    #[serde(default)]
    pub(crate) counters: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) fired: BTreeSet<String>,
}

/// A notification to send.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Notice {
    /// Stable per rule and metric, so a repeat replaces the old bubble.
    pub(crate) key: String,
    pub(crate) summary: String,
    pub(crate) body: String,
    pub(crate) urgent: bool,
}

/// An alert whose condition is still present.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Active {
    pub(crate) rule: &'static str,
    pub(crate) metric: String,
    pub(crate) body: String,
}

/// Errors returned to D-Bus clients, which show them: their text is in the
/// user's language.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AlertError {
    #[error("{}", trf("unknown alert rule {}", &[.0]))]
    UnknownRule(String),
    #[error("{}", trf("threshold of {} must be between {} and {}", &[.rule, .min, .max]))]
    OutOfRange {
        rule: &'static str,
        min: f64,
        max: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Track {
    Normal,
    /// Condition present since this time, not yet for long enough.
    Pending(u64),
    /// Notified; waiting for the value to go back to normal.
    Fired,
}

#[derive(Debug)]
struct Watched {
    rule: usize,
    id: MetricId,
    /// `rule:metric`, how it is saved when fired; made once, not per value.
    key: String,
    label: String,
    /// Timestamp of the last value evaluated.
    seen_ms: Option<u64>,
    track: Track,
    last_fired_ms: Option<u64>,
    body: String,
}

/// The alert engine.
#[derive(Debug, Default)]
pub(crate) struct Alerts {
    settings: Settings,
    baseline: Baseline,
    baseline_dirty: bool,
    /// The set of active alerts changed since the last check.
    active_dirty: bool,
    watched: Vec<Watched>,
}

fn rule_index(id: &str) -> Option<usize> {
    RULES.iter().position(|r| r.id == id)
}

impl Alerts {
    pub(crate) fn new(settings: Settings, baseline: Baseline) -> Self {
        Self {
            settings,
            baseline,
            baseline_dirty: false,
            active_dirty: false,
            watched: Vec::new(),
        }
    }

    pub(crate) fn settings(&self) -> &Settings {
        &self.settings
    }

    pub(crate) fn enabled(&self, rule: &Rule) -> bool {
        self.settings
            .rules
            .get(rule.id)
            .and_then(|s| s.enabled)
            .unwrap_or(true)
    }

    pub(crate) fn threshold(&self, rule: &Rule) -> Option<f64> {
        let default = rule.default_threshold?;
        let chosen = self.settings.rules.get(rule.id).and_then(|s| s.threshold);
        // A hand-edited file may hold anything: fall back to the default.
        Some(
            chosen
                .filter(|t| t.is_finite() && (rule.range.0..=rule.range.1).contains(t))
                .unwrap_or(default),
        )
    }

    /// Changes a rule; `threshold` is ignored for rules without one.
    pub(crate) fn set(
        &mut self,
        id: &str,
        enabled: bool,
        threshold: f64,
    ) -> Result<(), AlertError> {
        let index = rule_index(id).ok_or_else(|| AlertError::UnknownRule(id.to_owned()))?;
        let rule = &RULES[index];
        let threshold = match rule.default_threshold {
            Some(_) => {
                let (min, max) = rule.range;
                if !threshold.is_finite() || !(min..=max).contains(&threshold) {
                    return Err(AlertError::OutOfRange {
                        rule: rule.id,
                        min,
                        max,
                    });
                }
                Some(threshold)
            }
            None => None,
        };
        let entry = self.settings.rules.entry(rule.id.to_owned()).or_default();
        entry.enabled = Some(enabled);
        entry.threshold = threshold;
        // The new threshold applies from a clean state.
        for watched in &mut self.watched {
            if watched.rule == index {
                self.active_dirty |= watched.track == Track::Fired;
                watched.track = Track::Normal;
                watched.seen_ms = None;
            }
        }
        let prefix = format!("{}:", rule.id);
        let before = self.baseline.fired.len();
        self.baseline.fired.retain(|key| !key.starts_with(&prefix));
        self.baseline_dirty |= self.baseline.fired.len() != before;
        Ok(())
    }

    /// Matches the enabled rules against the current metrics. Returns the
    /// metrics that must be kept read for the alerts (passive rules excluded).
    pub(crate) fn resolve<'a>(
        &mut self,
        descriptors: impl Iterator<Item = &'a MetricDescriptor>,
    ) -> Vec<MetricId> {
        let descriptors: Vec<&MetricDescriptor> = descriptors.collect();
        let mut old: Vec<Watched> = std::mem::take(&mut self.watched);
        let mut subscribe = Vec::new();
        for (index, rule) in RULES.iter().enumerate() {
            if !self.enabled(rule) {
                continue;
            }
            for descriptor in &descriptors {
                let id = descriptor.id.as_str();
                if descriptor.unit != rule.unit
                    || !rule.patterns.iter().any(|p| pattern_matches(p, id))
                {
                    continue;
                }
                let kept = old
                    .iter()
                    .position(|w| w.rule == index && w.id == descriptor.id)
                    .map(|i| old.swap_remove(i));
                // Fired before the restart, or before the peripheral went
                // away, and not recovered since: it stays fired, unrepeated.
                let key = fired_key(rule, &descriptor.id);
                let fired = self.baseline.fired.contains(&key);
                let watched = kept.unwrap_or_else(|| Watched {
                    rule: index,
                    id: descriptor.id.clone(),
                    key,
                    label: descriptor.label.clone(),
                    seen_ms: None,
                    track: if fired { Track::Fired } else { Track::Normal },
                    last_fired_ms: None,
                    body: String::new(),
                });
                if !rule.passive && !subscribe.contains(&descriptor.id) {
                    subscribe.push(descriptor.id.clone());
                }
                self.watched.push(watched);
            }
        }
        // Alerts of removed devices or disabled rules are no longer active.
        self.active_dirty |= old.iter().any(|w| w.track == Track::Fired);
        subscribe
    }

    /// Evaluates the values read since the last call. `latest` returns a
    /// metric's last value and when it was read (monotonic ms).
    pub(crate) fn evaluate(
        &mut self,
        latest: impl Fn(&MetricId) -> Option<(u64, Value)>,
    ) -> Vec<Notice> {
        let mut notices = Vec::new();
        for index in 0..self.watched.len() {
            let Some((at_ms, value)) = latest(&self.watched[index].id) else {
                continue;
            };
            let previous = self.watched[index].seen_ms;
            if previous.is_some_and(|seen| at_ms <= seen) {
                continue;
            }
            self.watched[index].seen_ms = Some(at_ms);
            if let Some(notice) = self.observe(index, at_ms, previous, &value) {
                notices.push(notice);
            }
        }
        notices
    }

    fn observe(
        &mut self,
        index: usize,
        at_ms: u64,
        previous_ms: Option<u64>,
        value: &Value,
    ) -> Option<Notice> {
        let rule = &RULES[self.watched[index].rule];
        let threshold = self.threshold(rule);
        if rule.condition == Condition::Increase {
            return self.observe_counter(index, value);
        }
        let (bad, recovered) = match (rule.condition, value, threshold) {
            (Condition::Above, Value::Number(n), Some(t)) => (*n >= t, *n < t - rule.hysteresis),
            (Condition::Below, Value::Number(n), Some(t)) => (*n <= t, *n > t + rule.hysteresis),
            (Condition::TextNot(healthy), Value::Text(text), _) => {
                let healthy = tr(healthy);
                (&**text != healthy, &**text == healthy)
            }
            _ => return None,
        };
        let watched = &mut self.watched[index];
        match watched.track {
            Track::Fired => {
                if recovered {
                    watched.track = Track::Normal;
                    self.active_dirty = true;
                    self.baseline_dirty |= self.baseline.fired.remove(&watched.key);
                }
                None
            }
            Track::Normal | Track::Pending(_) if !bad => {
                watched.track = Track::Normal;
                None
            }
            Track::Normal | Track::Pending(_) => {
                // A gap in the readings breaks the wait: nobody knows what
                // happened meanwhile.
                let gap = previous_ms.is_some_and(|p| at_ms.saturating_sub(p) > MAX_GAP_MS);
                let since = match watched.track {
                    Track::Pending(since) if !gap => since,
                    _ => at_ms,
                };
                if at_ms.saturating_sub(since) < rule.sustain_ms {
                    watched.track = Track::Pending(since);
                    return None;
                }
                watched.track = Track::Fired;
                self.active_dirty = true;
                self.baseline_dirty |= self.baseline.fired.insert(watched.key.clone());
                watched.body = body(rule, &watched.label, value, threshold, None);
                let quiet = watched
                    .last_fired_ms
                    .is_some_and(|last| at_ms.saturating_sub(last) < COOLDOWN_MS);
                if quiet {
                    return None;
                }
                watched.last_fired_ms = Some(at_ms);
                Some(notice(rule, watched))
            }
        }
    }

    fn observe_counter(&mut self, index: usize, value: &Value) -> Option<Notice> {
        let Value::Number(count) = *value else {
            return None;
        };
        let watched = &mut self.watched[index];
        let rule = &RULES[watched.rule];
        // The key is copied only the first time the counter is seen.
        let previous = if let Some(saved) = self.baseline.counters.get_mut(watched.id.as_str()) {
            Some(std::mem::replace(saved, count))
        } else {
            self.baseline.counters.insert(watched.id.to_string(), count);
            None
        };
        if previous != Some(count) {
            self.baseline_dirty = true;
        }
        // First sighting, or the counter went down (another drive): no alert.
        let previous = previous.filter(|p| count > *p)?;
        watched.body = body(rule, &watched.label, value, None, Some(count - previous));
        Some(notice(rule, watched))
    }

    /// Alerts whose condition is still present.
    pub(crate) fn active(&self) -> Vec<Active> {
        self.watched
            .iter()
            .filter(|w| w.track == Track::Fired)
            .map(|w| Active {
                rule: RULES[w.rule].id,
                metric: w.id.to_string(),
                body: w.body.clone(),
            })
            .collect()
    }

    /// Whether the active alerts changed since the last call.
    pub(crate) fn take_active_change(&mut self) -> bool {
        std::mem::take(&mut self.active_dirty)
    }

    /// The counters to save, once after each change.
    pub(crate) fn take_baseline_change(&mut self) -> Option<&Baseline> {
        if std::mem::take(&mut self.baseline_dirty) {
            Some(&self.baseline)
        } else {
            None
        }
    }
}

/// How a fired alert is remembered: `rule:metric`.
fn fired_key(rule: &Rule, id: &MetricId) -> String {
    format!("{}:{id}", rule.id)
}

fn notice(rule: &Rule, watched: &Watched) -> Notice {
    Notice {
        key: watched.key.clone(),
        summary: tr(rule.summary).to_owned(),
        body: watched.body.clone(),
        urgent: rule.urgent,
    }
}

/// Thresholds are whole numbers: "15 %", not "15.0 %".
fn threshold_text(unit: Unit, threshold: f64) -> String {
    match unit {
        Unit::Percent => format!("{threshold:.0} %"),
        other => other.format(threshold),
    }
}

fn body(
    rule: &Rule,
    label: &str,
    value: &Value,
    threshold: Option<f64>,
    growth: Option<f64>,
) -> String {
    let shown = match value {
        Value::Number(n) => rule.unit.format(*n),
        Value::Text(text) => text.to_string(),
    };
    // "Battery: MX Master 4" already has a colon.
    let separator = if label.contains(':') { " —" } else { ":" };
    let mut text = format!("{label}{separator} {shown}");
    match (rule.condition, threshold, growth) {
        (Condition::Above, Some(t), _) => {
            let limit = threshold_text(rule.unit, t);
            let _ = write!(text, " ({})", trf("alert at {} or above", &[&limit]));
        }
        (Condition::Below, Some(t), _) => {
            let limit = threshold_text(rule.unit, t);
            let _ = write!(text, " ({})", trf("alert at {} or below", &[&limit]));
        }
        (Condition::Increase, _, Some(growth)) => {
            let growth = format!("{growth:.0}");
            let _ = write!(text, ", {}", trf("{} more than last time", &[&growth]));
        }
        _ => {}
    }
    text.push('.');
    if !rule.advice.is_empty() {
        text.push(' ');
        text.push_str(tr(rule.advice));
    }
    text
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use hwpulse_core::{Category, Tier};

    use super::*;

    fn descriptor(id: &str, label: &str, unit: Unit) -> MetricDescriptor {
        MetricDescriptor {
            id: MetricId::new(id).unwrap(),
            label: label.to_owned(),
            unit,
            category: Category::Cpu,
            tier: Tier::Fast,
        }
    }

    fn machine() -> Vec<MetricDescriptor> {
        vec![
            descriptor("cpu.package.temp", "Package temperature", Unit::Celsius),
            descriptor("cpu.core.0.temp", "Core 0 temperature", Unit::Celsius),
            descriptor("gpu.nvidia0.temp", "GPU temperature", Unit::Celsius),
            descriptor("disk.nvme0n1.temp", "SSD temperature", Unit::Celsius),
            descriptor("disk.nvme0n1.smart.health", "Health status", Unit::None),
            descriptor(
                "disk.nvme0n1.smart.unsafe_shutdowns",
                "Unsafe shutdowns",
                Unit::Count,
            ),
            descriptor("peripheral.mouse.battery", "Battery: Mouse", Unit::Percent),
        ]
    }

    /// Feeds values one at a time, each with its own timestamp.
    struct Feed {
        alerts: Alerts,
        values: HashMap<String, (u64, Value)>,
    }

    impl Feed {
        fn new(settings: Settings, baseline: Baseline) -> (Self, Vec<MetricId>) {
            let mut alerts = Alerts::new(settings, baseline);
            let subscribed = alerts.resolve(machine().iter());
            let feed = Self {
                alerts,
                values: HashMap::new(),
            };
            (feed, subscribed)
        }

        fn push(&mut self, id: &str, at_s: u64, value: Value) -> Vec<Notice> {
            self.values.insert(id.to_owned(), (at_s * 1000, value));
            let values = &self.values;
            self.alerts.evaluate(|id| values.get(id.as_str()).cloned())
        }
    }

    #[test]
    fn subscribes_only_active_rules() {
        let (_, subscribed) = Feed::new(Settings::default(), Baseline::default());
        let ids: Vec<&str> = subscribed.iter().map(MetricId::as_str).collect();
        // The GPU is watched passively; core temperatures match no rule.
        assert_eq!(
            ids,
            [
                "cpu.package.temp",
                "disk.nvme0n1.temp",
                "disk.nvme0n1.smart.health",
                "peripheral.mouse.battery",
                "disk.nvme0n1.smart.unsafe_shutdowns",
            ]
        );
    }

    #[test]
    fn temperature_must_hold_before_notifying() {
        let (mut feed, _) = Feed::new(Settings::default(), Baseline::default());
        let id = "cpu.package.temp";
        assert_eq!(feed.push(id, 0, Value::Number(97.0)).len(), 0);
        assert_eq!(feed.push(id, 30, Value::Number(98.0)).len(), 0);
        // A dip below the threshold restarts the wait.
        assert_eq!(feed.push(id, 40, Value::Number(90.0)).len(), 0);
        assert_eq!(feed.push(id, 50, Value::Number(96.0)).len(), 0);
        assert_eq!(feed.push(id, 70, Value::Number(97.0)).len(), 0);
        assert_eq!(feed.push(id, 90, Value::Number(98.0)).len(), 0);
        let notices = feed.push(id, 110, Value::Number(99.0));
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].summary, "The processor is very hot");
        assert_eq!(
            notices[0].body,
            "Package temperature: 99 °C (alert at 95 °C or above)."
        );
        assert_eq!(feed.alerts.active().len(), 1);
        // Still hot: no repeat.
        assert_eq!(feed.push(id, 200, Value::Number(99.0)).len(), 0);
    }

    #[test]
    fn a_gap_in_the_readings_restarts_the_wait() {
        let (mut feed, _) = Feed::new(Settings::default(), Baseline::default());
        let id = "cpu.package.temp";
        assert_eq!(feed.push(id, 0, Value::Number(97.0)).len(), 0);
        // An hour later, hot again: not "hot for a minute".
        assert_eq!(feed.push(id, 3600, Value::Number(97.0)).len(), 0);
        assert_eq!(feed.push(id, 3630, Value::Number(97.0)).len(), 0);
        assert_eq!(feed.push(id, 3660, Value::Number(97.0)).len(), 1);
    }

    #[test]
    fn a_fired_alert_is_not_repeated_after_a_restart_or_a_reconnection() {
        let (mut feed, _) = Feed::new(Settings::default(), Baseline::default());
        let id = "peripheral.mouse.battery";
        assert_eq!(feed.push(id, 0, Value::Number(12.0)).len(), 1);
        let saved = feed.alerts.take_baseline_change().cloned().unwrap();
        assert!(
            saved
                .fired
                .contains("peripheral_battery:peripheral.mouse.battery")
        );

        // The daemon restarts (or the mouse reconnects): still low, quiet.
        let (mut feed, _) = Feed::new(Settings::default(), saved);
        assert_eq!(feed.alerts.active().len(), 1, "still an active alert");
        assert_eq!(feed.push(id, 0, Value::Number(11.0)).len(), 0);
        // Charged: forgotten, and saved so.
        assert_eq!(feed.push(id, 10, Value::Number(80.0)).len(), 0);
        let saved = feed.alerts.take_baseline_change().cloned().unwrap();
        assert!(saved.fired.is_empty());
    }

    #[test]
    fn rearms_after_hysteresis_and_cooldown() {
        let (mut feed, _) = Feed::new(Settings::default(), Baseline::default());
        let id = "peripheral.mouse.battery";
        assert_eq!(feed.push(id, 0, Value::Number(14.0)).len(), 1);
        // Charging a little is not enough to re-arm (15 + 5).
        assert_eq!(feed.push(id, 10, Value::Number(18.0)).len(), 0);
        assert_eq!(feed.push(id, 20, Value::Number(14.0)).len(), 0);
        assert_eq!(feed.alerts.active().len(), 1);
        // Charged, then low again within the cool-down: quiet.
        assert_eq!(feed.push(id, 30, Value::Number(60.0)).len(), 0);
        assert_eq!(feed.alerts.active().len(), 0);
        assert_eq!(feed.push(id, 60, Value::Number(10.0)).len(), 0);
        assert_eq!(feed.alerts.active().len(), 1);
        // Low again after the cool-down: notified.
        assert_eq!(feed.push(id, 700, Value::Number(80.0)).len(), 0);
        assert_eq!(feed.push(id, 1300, Value::Number(12.0)).len(), 1);
    }

    #[test]
    fn health_text_and_urgency() {
        let (mut feed, _) = Feed::new(Settings::default(), Baseline::default());
        let id = "disk.nvme0n1.smart.health";
        assert_eq!(feed.push(id, 0, Value::Text("Healthy".into())).len(), 0);
        let notices = feed.push(id, 10, Value::Text("Warning: low spare".into()));
        assert_eq!(notices.len(), 1);
        assert!(notices[0].urgent);
        assert!(
            notices[0]
                .body
                .starts_with("Health status: Warning: low spare. Back up")
        );
    }

    #[test]
    fn counter_increase_is_remembered() {
        let (mut feed, _) = Feed::new(Settings::default(), Baseline::default());
        let id = "disk.nvme0n1.smart.unsafe_shutdowns";
        // First sighting only records the value.
        assert_eq!(feed.push(id, 0, Value::Number(452.0)).len(), 0);
        let saved = feed.alerts.take_baseline_change().cloned().unwrap();
        assert_eq!(saved.counters.get(id), Some(&452.0));
        assert!(feed.alerts.take_baseline_change().is_none());

        // After a restart, a larger value is reported.
        let (mut feed, _) = Feed::new(Settings::default(), saved);
        let notices = feed.push(id, 0, Value::Number(454.0));
        assert_eq!(notices.len(), 1);
        assert!(
            notices[0]
                .body
                .starts_with("Unsafe shutdowns: 454, 2 more than last time.")
        );
        assert!(feed.alerts.take_baseline_change().is_some());
        assert_eq!(feed.push(id, 10, Value::Number(454.0)).len(), 0);
    }

    #[test]
    fn settings_disable_and_change_thresholds() {
        let mut settings = Settings::default();
        settings.rules.insert(
            "ssd_temp".into(),
            RuleSettings {
                enabled: Some(false),
                threshold: None,
            },
        );
        settings.rules.insert(
            "cpu_temp".into(),
            RuleSettings {
                enabled: None,
                // Out of range in the file: the default applies.
                threshold: Some(500.0),
            },
        );
        let (mut feed, subscribed) = Feed::new(settings, Baseline::default());
        assert!(
            !subscribed
                .iter()
                .any(|id| id.as_str() == "disk.nvme0n1.temp")
        );
        assert_eq!(feed.alerts.threshold(&RULES[0]), Some(95.0));

        feed.alerts.set("cpu_temp", true, 80.0).unwrap();
        assert_eq!(feed.alerts.threshold(&RULES[0]), Some(80.0));
        assert!(feed.alerts.set("cpu_temp", true, 5.0).is_err());
        assert!(feed.alerts.set("nope", true, 5.0).is_err());
        // Rules without a threshold accept any number.
        feed.alerts.set("ssd_health", false, f64::NAN).unwrap();
        assert_eq!(
            feed.alerts.settings().rules["ssd_health"],
            RuleSettings {
                enabled: Some(false),
                threshold: None
            }
        );
    }
}
