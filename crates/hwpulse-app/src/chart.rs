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

/// Line chart widget.
#[derive(Debug, Clone)]
pub(crate) struct Chart {
    area: gtk::DrawingArea,
    series: Rc<RefCell<Series>>,
}

impl Chart {
    pub(crate) fn new(unit: Unit, tier: Tier) -> Self {
        let series = Rc::new(RefCell::new(Series::new(unit, tier)));
        let area = gtk::DrawingArea::builder()
            .content_height(72)
            .hexpand(true)
            .css_classes(["hwpulse-chart"])
            .build();
        let drawn = Rc::clone(&series);
        area.set_draw_func(move |area, cr, width, height| {
            draw(
                &drawn.borrow(),
                &area.color(),
                cr,
                f64::from(width),
                f64::from(height),
            );
        });
        Self { area, series }
    }

    pub(crate) fn widget(&self) -> &gtk::DrawingArea {
        &self.area
    }

    pub(crate) fn set_history(&self, samples: &[(u64, f64)]) {
        {
            let mut series = self.series.borrow_mut();
            for &(t, v) in samples {
                series.push(t, v);
            }
        }
        self.area.queue_draw();
    }

    pub(crate) fn push(&self, timestamp_ms: u64, value: f64) {
        self.series.borrow_mut().push(timestamp_ms, value);
        self.area.queue_draw();
    }

    /// A sample without this metric arrived: held values extend to it.
    pub(crate) fn advance(&self, timestamp_ms: u64) {
        let mut series = self.series.borrow_mut();
        if series.hold && !series.points.is_empty() {
            series.advance(timestamp_ms);
            self.area.queue_draw();
        }
    }
}

fn draw(series: &Series, color: &gdk::RGBA, cr: &cairo::Context, width: f64, height: f64) {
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

    let Some(&(newest, _)) = series.points.back() else {
        return;
    };
    let newest = newest.max(series.now_ms);
    if series.points.len() < 2 && !series.hold {
        return;
    }
    let window_ms = f64::from(WINDOW_SECONDS) * 1000.0;
    let (low, high) = series.range();
    let x_of = |t: u64| width - (newest.saturating_sub(t) as f64 / window_ms) * width;
    let y_of = |v: f64| {
        let fraction = ((v - low) / (high - low)).clamp(0.0, 1.0);
        height - 2.0 - fraction * (height - 4.0)
    };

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

        // Area under the line.
        trace(cr);
        cr.line_to(last_x, height);
        cr.line_to(first_x, height);
        cr.close_path();
        cr.set_source_rgba(r, g, b, 0.12);
        let _ = cr.fill();

        trace(cr);
        cr.set_source_rgba(r, g, b, 0.85);
        cr.set_line_width(1.5);
        cr.set_line_join(cairo::LineJoin::Round);
        let _ = cr.stroke();
    }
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
    fn a_single_held_value_draws_a_line() {
        let mut series = Series::new(Unit::Celsius, Tier::Event);
        series.push(5_000, 42.0);
        series.advance(9_000);
        assert_eq!(series.runs(), [vec![(5_000, 42.0), (9_000, 42.0)]]);
    }
}
