// SPDX-License-Identifier: GPL-3.0-or-later

//! A small line chart of recent samples, drawn with Cairo.
//!
//! It keeps only the samples inside its time window and redraws only when a
//! sample arrives, so an open page costs a few redraws per second.
//!
//! Fast sources draw a line between samples and leave a gap where nobody
//! read them. Slow and event sources (battery, SMART, a fan read every few
//! seconds) report a value that holds until the next one, so they draw
//! steps that reach the present.
//!
//! Small captions give the top of the scale and the time span, and the
//! value under the pointer.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{cairo, gdk};
use hwpulse_core::{Tier, Unit};

/// Seconds of history shown.
pub(crate) const WINDOW_SECONDS: u32 = 120;

#[derive(Debug)]
struct Series {
    /// `(milliseconds since epoch, value)`, oldest first.
    points: VecDeque<(u64, f64)>,
    /// Fixed vertical range (percentages); `None` scales to the data.
    fixed: Option<(f64, f64)>,
    /// Each value holds until the next one (steps, never gaps).
    hold: bool,
    /// Latest time the page received a sample, so held values reach it.
    now_ms: u64,
}

impl Series {
    fn new(unit: Unit, tier: Tier) -> Self {
        Self {
            points: VecDeque::new(),
            fixed: (unit == Unit::Percent).then_some((0.0, 100.0)),
            hold: matches!(tier, Tier::Slow | Tier::Event),
            now_ms: 0,
        }
    }

    fn push(&mut self, timestamp_ms: u64, value: f64) {
        self.advance(timestamp_ms);
        if self.points.back().is_some_and(|(t, _)| *t >= timestamp_ms) {
            return; // duplicate or out of order (history overlapping live data)
        }
        // A held value that did not change adds nothing.
        if self.hold
            && self
                .points
                .back()
                .is_some_and(|(_, v)| v.to_bits() == value.to_bits())
        {
            return;
        }
        self.points.push_back((timestamp_ms, value));
        self.trim();
    }

    /// Moves the right edge of the chart to `now_ms`.
    fn advance(&mut self, now_ms: u64) {
        self.now_ms = self.now_ms.max(now_ms);
        self.trim();
    }

    fn trim(&mut self) {
        let oldest = self.now_ms.saturating_sub(u64::from(WINDOW_SECONDS) * 1000);
        // A held series keeps the last value before the window: it is
        // still the value at the window's start.
        let keep = usize::from(self.hold);
        while self.points.len() > keep && self.points.get(keep).is_some_and(|(t, _)| *t < oldest) {
            self.points.pop_front();
        }
    }

    /// Runs of `(time, value)` to draw: held series as steps up to now,
    /// others split where samples are missing.
    fn runs(&self) -> Vec<Vec<(u64, f64)>> {
        if !self.hold {
            return segments(&self.points);
        }
        let mut steps = Vec::with_capacity(self.points.len() * 2 + 1);
        for (i, &(t, v)) in self.points.iter().enumerate() {
            if i > 0 {
                steps.push((t, self.points[i - 1].1));
            }
            steps.push((t, v));
        }
        if let Some(&(t, v)) = self.points.back()
            && self.now_ms > t
        {
            steps.push((self.now_ms, v));
        }
        vec![steps]
    }

    fn range(&self) -> (f64, f64) {
        if let Some(range) = self.fixed {
            return range;
        }
        let (min, max) = self
            .points
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), (_, v)| {
                (lo.min(*v), hi.max(*v))
            });
        if !min.is_finite() {
            return (0.0, 1.0);
        }
        // Leave some air so a flat line is not glued to an edge.
        let span = (max - min).max(max.abs() * 0.05).max(1.0);
        ((min - span * 0.2).max(0.0), max + span * 0.2)
    }
}

/// Range shared by every series of a chart (two series share a unit).
fn combined_range(series: &[Series]) -> (f64, f64) {
    if let Some(range) = series.first().and_then(|s| s.fixed) {
        return range;
    }
    let mut points = series.iter().flat_map(|s| s.points.iter()).peekable();
    if points.peek().is_none() {
        return (0.0, 1.0);
    }
    let merged = Series {
        points: points.copied().collect(),
        fixed: None,
        hold: false,
        now_ms: 0,
    };
    merged.range()
}

/// What a chart draws: one or two series and where the pointer is.
#[derive(Debug)]
struct Plot {
    series: Vec<Series>,
    /// Pointer position over the chart (pixels from the left), if any.
    hover_x: Option<f64>,
}

impl Plot {
    /// Right edge of the chart: the newest sample or the latest tick.
    fn newest(&self) -> Option<u64> {
        self.series
            .iter()
            .filter_map(|s| s.points.back().map(|(t, _)| (*t).max(s.now_ms)))
            .max()
    }

    /// The value of each series at `time_ms` (the sample closest in time;
    /// for held series, the one in force then).
    fn values_at(&self, time_ms: u64) -> Vec<Option<f64>> {
        self.series
            .iter()
            .map(|s| {
                if s.hold {
                    s.points
                        .iter()
                        .take_while(|(t, _)| *t <= time_ms)
                        .last()
                        .map(|(_, v)| *v)
                } else {
                    s.points
                        .iter()
                        .min_by_key(|(t, _)| t.abs_diff(time_ms))
                        .filter(|(t, _)| t.abs_diff(time_ms) <= MAX_GAP_MS)
                        .map(|(_, v)| *v)
                }
            })
            .collect()
    }
}

/// Line chart widget: the drawing, the top of its scale (top left), how
/// far back it goes (bottom left) and, under the pointer, the value then.
#[derive(Debug, Clone)]
pub(crate) struct Chart {
    root: gtk::Overlay,
    area: gtk::DrawingArea,
    plot: Rc<RefCell<Plot>>,
    unit: Unit,
    /// Names of the two series ("↓", "↑"); empty for a single one.
    names: Vec<&'static str>,
    scale: gtk::Label,
    hover: gtk::Label,
}

impl Chart {
    pub(crate) fn new(unit: Unit, tier: Tier) -> Self {
        Self::build(unit, tier, Vec::new())
    }

    /// A chart of two series of the same unit, named in the pointer label
    /// (download and upload: `["↓", "↑"]`). The second one is dashed.
    pub(crate) fn pair(unit: Unit, tier: Tier, names: [&'static str; 2]) -> Self {
        Self::build(unit, tier, names.to_vec())
    }

    fn build(unit: Unit, tier: Tier, names: Vec<&'static str>) -> Self {
        let count = names.len().max(1);
        let plot = Rc::new(RefCell::new(Plot {
            series: (0..count).map(|_| Series::new(unit, tier)).collect(),
            hover_x: None,
        }));
        let area = gtk::DrawingArea::builder()
            .content_height(72)
            .hexpand(true)
            .css_classes(["hwpulse-chart"])
            .build();
        let drawn = Rc::clone(&plot);
        area.set_draw_func(move |area, cr, width, height| {
            draw(
                &drawn.borrow(),
                &area.color(),
                cr,
                f64::from(width),
                f64::from(height),
            );
        });
        let caption = |halign, valign| {
            gtk::Label::builder()
                .halign(halign)
                .valign(valign)
                .css_classes(["caption", "dim-label", "numeric", "hwpulse-chart-label"])
                .can_target(false)
                .build()
        };
        let scale = caption(gtk::Align::Start, gtk::Align::Start);
        let hover = caption(gtk::Align::End, gtk::Align::Start);
        hover.set_visible(false);
        let since = caption(gtk::Align::Start, gtk::Align::End);
        since.set_label(&format!("hace {} min", WINDOW_SECONDS / 60));
        let root = gtk::Overlay::builder().child(&area).build();
        for label in [&scale, &hover, &since] {
            root.add_overlay(label);
        }
        let chart = Self {
            root,
            area,
            plot,
            unit,
            names,
            scale,
            hover,
        };
        chart.track_pointer();
        chart.update_scale();
        chart
    }

    pub(crate) fn widget(&self) -> &gtk::Overlay {
        &self.root
    }

    pub(crate) fn set_history(&self, samples: &[(u64, f64)]) {
        self.set_series_history(0, samples);
    }

    pub(crate) fn set_second_history(&self, samples: &[(u64, f64)]) {
        self.set_series_history(1, samples);
    }

    fn set_series_history(&self, index: usize, samples: &[(u64, f64)]) {
        if let Some(series) = self.plot.borrow_mut().series.get_mut(index) {
            for &(t, v) in samples {
                series.push(t, v);
            }
        }
        self.changed();
    }

    pub(crate) fn push(&self, timestamp_ms: u64, value: f64) {
        self.push_series(0, timestamp_ms, value);
    }

    pub(crate) fn push_second(&self, timestamp_ms: u64, value: f64) {
        self.push_series(1, timestamp_ms, value);
    }

    fn push_series(&self, index: usize, timestamp_ms: u64, value: f64) {
        if let Some(series) = self.plot.borrow_mut().series.get_mut(index) {
            series.push(timestamp_ms, value);
        }
        self.changed();
    }

    /// A sample without this metric arrived: held values extend to it.
    pub(crate) fn advance(&self, timestamp_ms: u64) {
        let mut moved = false;
        for series in &mut self.plot.borrow_mut().series {
            if series.hold && !series.points.is_empty() {
                series.advance(timestamp_ms);
                moved = true;
            }
        }
        if moved {
            self.area.queue_draw();
        }
    }

    fn changed(&self) {
        self.update_scale();
        self.update_hover();
        self.area.queue_draw();
    }

    /// The value at the top of the chart.
    fn update_scale(&self) {
        let (_, high) = combined_range(&self.plot.borrow().series);
        let text = if self.unit == Unit::Percent {
            format!("{high:.0} %")
        } else {
            self.unit.format(high)
        };
        if self.scale.label() != text {
            self.scale.set_label(&text);
        }
    }

    fn track_pointer(&self) {
        let motion = gtk::EventControllerMotion::new();
        let chart = self.clone();
        motion.connect_motion(move |_, x, _| {
            chart.plot.borrow_mut().hover_x = Some(x);
            chart.update_hover();
            chart.area.queue_draw();
        });
        let chart = self.clone();
        motion.connect_leave(move |_| {
            chart.plot.borrow_mut().hover_x = None;
            chart.update_hover();
            chart.area.queue_draw();
        });
        self.area.add_controller(motion);
    }

    /// "61 °C · hace 34 s" (or "↓ 2.0 KiB/s ↑ 1.0 KiB/s · …") under the pointer.
    fn update_hover(&self) {
        let plot = self.plot.borrow();
        let width = f64::from(self.area.width());
        let (Some(x), Some(newest)) = (plot.hover_x, plot.newest()) else {
            self.hover.set_visible(false);
            return;
        };
        if width <= 0.0 {
            return;
        }
        let window_ms = f64::from(WINDOW_SECONDS) * 1000.0;
        let ago_ms = whole_ms((width - x) / width * window_ms);
        let values = plot.values_at(newest.saturating_sub(ago_ms));
        let mut parts: Vec<String> = Vec::new();
        for (i, value) in values.iter().enumerate() {
            let text = value.map_or_else(|| "—".to_owned(), |v| self.unit.format(v));
            match self.names.get(i) {
                Some(name) => parts.push(format!("{name} {text}")),
                None => parts.push(text),
            }
        }
        let seconds = ago_ms / 1000;
        let when = if seconds == 0 {
            "ahora".to_owned()
        } else {
            format!("hace {seconds} s")
        };
        self.hover
            .set_label(&format!("{} · {when}", parts.join("  ")));
        self.hover.set_visible(true);
    }
}

fn draw(plot: &Plot, color: &gdk::RGBA, cr: &cairo::Context, width: f64, height: f64) {
    let (r, g, b) = (
        f64::from(color.red()),
        f64::from(color.green()),
        f64::from(color.blue()),
    );

    // Faint guide lines at 0, 50 and 100 % of the range.
    cr.set_source_rgba(r, g, b, 0.08);
    cr.set_line_width(1.0);
    for fraction in [0.0, 0.5, 1.0] {
        let y = (height - 1.0) * fraction + 0.5;
        cr.move_to(0.0, y);
        cr.line_to(width, y);
    }
    let _ = cr.stroke();

    let Some(newest) = plot.newest() else {
        return;
    };
    let window_ms = f64::from(WINDOW_SECONDS) * 1000.0;
    let (low, high) = combined_range(&plot.series);
    let x_of = |t: u64| width - (newest.saturating_sub(t) as f64 / window_ms) * width;
    let y_of = |v: f64| {
        let fraction = ((v - low) / (high - low)).clamp(0.0, 1.0);
        height - 2.0 - fraction * (height - 4.0)
    };

    for (index, series) in plot.series.iter().enumerate() {
        if series.points.len() < 2 && !series.hold {
            continue;
        }
        let second = index > 0;
        // A gap in the data (nobody watched this metric) breaks the line
        // instead of drawing a straight segment through values that never were.
        for run in series.runs() {
            let points: Vec<(f64, f64)> = run.iter().map(|&(t, v)| (x_of(t), y_of(v))).collect();
            let (Some(&(first_x, _)), Some(&(last_x, _))) = (points.first(), points.last()) else {
                continue;
            };
            let trace = |cr: &cairo::Context| {
                for (i, &(x, y)) in points.iter().enumerate() {
                    if i == 0 {
                        cr.move_to(x, y);
                    } else {
                        cr.line_to(x, y);
                    }
                }
            };

            // Area under the first series only, so two series stay legible.
            if !second {
                trace(cr);
                cr.line_to(last_x, height);
                cr.line_to(first_x, height);
                cr.close_path();
                cr.set_source_rgba(r, g, b, 0.12);
                let _ = cr.fill();
            }

            trace(cr);
            cr.set_source_rgba(r, g, b, if second { 0.6 } else { 0.85 });
            cr.set_line_width(1.5);
            cr.set_line_join(cairo::LineJoin::Round);
            cr.set_dash(if second { &[3.0, 2.0] } else { &[] }, 0.0);
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
        }
    }

    // The pointer's position.
    if let Some(x) = plot.hover_x {
        cr.set_source_rgba(r, g, b, 0.35);
        cr.set_line_width(1.0);
        cr.move_to(x.round() + 0.5, 0.0);
        cr.line_to(x.round() + 0.5, height);
        let _ = cr.stroke();
    }
}

/// Milliseconds as an integer; `ms` is clamped to the chart's window first,
/// so it is never negative nor too large.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn whole_ms(ms: f64) -> u64 {
    ms.clamp(0.0, f64::from(WINDOW_SECONDS) * 1000.0).round() as u64
}

/// Longest pause between two samples still drawn as one line.
const MAX_GAP_MS: u64 = 5_000;

/// Splits the samples into runs without gaps longer than [`MAX_GAP_MS`].
fn segments(points: &VecDeque<(u64, f64)>) -> Vec<Vec<(u64, f64)>> {
    let mut runs: Vec<Vec<(u64, f64)>> = Vec::new();
    let mut previous: Option<u64> = None;
    for &(t, v) in points {
        if previous.is_none_or(|p| t.saturating_sub(p) > MAX_GAP_MS) {
            runs.push(Vec::new());
        }
        if let Some(run) = runs.last_mut() {
            run.push((t, v));
        }
        previous = Some(t);
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_the_window() {
        let mut series = Series::new(Unit::Celsius, Tier::Fast);
        series.push(0, 1.0);
        series.push(60_000, 2.0);
        series.push(200_000, 3.0);
        assert_eq!(series.points, [(200_000, 3.0)]);
    }

    #[test]
    fn ignores_out_of_order_samples() {
        let mut series = Series::new(Unit::Celsius, Tier::Fast);
        series.push(2_000, 1.0);
        series.push(1_000, 9.0);
        series.push(2_000, 9.0);
        assert_eq!(series.points, [(2_000, 1.0)]);
    }

    #[test]
    fn gaps_split_the_line() {
        let points: VecDeque<(u64, f64)> = [(0, 1.0), (1_000, 2.0), (20_000, 3.0), (21_000, 4.0)]
            .into_iter()
            .collect();
        let runs = segments(&points);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[1], [(20_000, 3.0), (21_000, 4.0)]);
    }

    #[test]
    fn percentages_use_a_fixed_range() {
        let series = Series::new(Unit::Percent, Tier::Fast);
        assert_eq!(series.range(), (0.0, 100.0));
    }

    #[test]
    fn auto_range_surrounds_the_data() {
        let mut series = Series::new(Unit::Celsius, Tier::Fast);
        series.push(1, 60.0);
        series.push(2, 70.0);
        let (low, high) = series.range();
        assert!(low < 60.0 && high > 70.0, "{low} {high}");
    }

    #[test]
    fn held_values_draw_steps_up_to_now() {
        let mut series = Series::new(Unit::Percent, Tier::Event);
        series.push(1_000, 80.0);
        series.push(1_500, 80.0); // unchanged: not stored
        series.push(10_000, 90.0);
        series.advance(20_000);
        assert_eq!(series.points.len(), 2);
        assert_eq!(
            series.runs(),
            [vec![
                (1_000, 80.0),
                (10_000, 80.0),
                (10_000, 90.0),
                (20_000, 90.0)
            ]]
        );
    }

    #[test]
    fn held_series_keep_the_value_before_the_window() {
        let mut series = Series::new(Unit::Percent, Tier::Slow);
        series.push(0, 50.0);
        series.push(100_000, 60.0);
        series.advance(300_000);
        // Both older than the window, but 60 is still the current value.
        assert_eq!(series.points, [(100_000, 60.0)]);
        assert_eq!(series.runs(), [vec![(100_000, 60.0), (300_000, 60.0)]]);
    }

    #[test]
    fn values_under_the_pointer() {
        let mut fast = Series::new(Unit::Percent, Tier::Fast);
        fast.push(1_000, 10.0);
        fast.push(2_000, 20.0);
        let mut held = Series::new(Unit::Percent, Tier::Event);
        held.push(500, 80.0);
        held.push(1_800, 90.0);
        let plot = Plot {
            series: vec![fast, held],
            hover_x: None,
        };
        assert_eq!(plot.values_at(1_900), [Some(20.0), Some(90.0)]);
        assert_eq!(plot.values_at(1_400), [Some(10.0), Some(80.0)]);
        // Far from any fast sample: nothing.
        assert_eq!(plot.values_at(60_000)[0], None);
    }

    #[test]
    fn two_series_share_a_range() {
        let mut down = Series::new(Unit::BytesPerSecond, Tier::Fast);
        down.push(1, 100.0);
        let mut up = Series::new(Unit::BytesPerSecond, Tier::Fast);
        up.push(1, 1_000.0);
        let (low, high) = combined_range(&[down, up]);
        assert!(low <= 100.0 && high >= 1_000.0, "{low} {high}");
    }

    #[test]
    fn a_single_held_value_draws_a_line() {
        let mut series = Series::new(Unit::Celsius, Tier::Event);
        series.push(5_000, 42.0);
        series.advance(9_000);
        assert_eq!(series.runs(), [vec![(5_000, 42.0), (9_000, 42.0)]]);
    }
}
