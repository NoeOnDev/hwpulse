// SPDX-License-Identifier: GPL-3.0-or-later

//! A small line chart of recent samples, drawn with Cairo.
//!
//! It keeps only the samples inside its time window and redraws only when a
//! sample arrives, so an open page costs a few redraws per second.
//!
//! Fast sources draw a line between samples and mark as "no reading" the
//! stretch where nobody read them. Slow and event sources (battery, SMART,
//! a fan read every few seconds) report a value that holds until the next
//! one, so they draw steps that reach the present.
//!
//! The data never shares its space with text: the scale (three clean
//! numbers) has its own column on the right and the time axis its own row
//! below. The line wears the accent colour, the text the text colours, and
//! a dot marks the current value. The value under the pointer goes to a
//! label the page places in the card's heading ([`Chart::readout`]).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{cairo, gdk};
use hwpulse_core::{Tier, Unit};
use hwpulse_i18n::{mark, tr, trf};

/// Seconds of history shown.
pub(crate) const WINDOW_SECONDS: u32 = 120;

/// Height of the data area, between the top and bottom grid lines.
const PLOT_HEIGHT: i32 = 84;
/// Space above and below the data area: half a caption, so the scale's
/// first and last numbers sit centred on their grid lines.
const PAD_Y: i32 = 8;
/// Space after the newest sample, so its dot is not cut.
const PAD_END: f64 = 6.0;
/// The dot of the current value and the ring that separates it from the
/// line it sits on.
const DOT_RADIUS: f64 = 4.0;
const DOT_RING: f64 = 2.0;
/// Written across a stretch without samples, when it fits (translated
/// where it is shown).
const GAP_TEXT: &str = mark("no reading");

#[derive(Debug)]
struct Series {
    /// `(milliseconds since epoch, value)`, oldest first.
    points: VecDeque<(u64, f64)>,
    /// Each value holds until the next one (steps, never gaps).
    hold: bool,
    /// Latest time the page received a sample, so held values reach it.
    now_ms: u64,
}

impl Series {
    fn new(tier: Tier) -> Self {
        Self {
            points: VecDeque::new(),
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

    /// Smallest and largest value in the window.
    fn extent(&self) -> Option<(f64, f64)> {
        let (min, max) = self
            .points
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), (_, v)| {
                (lo.min(*v), hi.max(*v))
            });
        min.is_finite().then_some((min, max))
    }
}

/// Smallest distance between two numbers of the scale worth showing.
fn smallest_step(unit: Unit) -> f64 {
    match unit {
        Unit::Celsius => 5.0,
        Unit::Watts => 0.5,
        Unit::Megahertz | Unit::Rpm => 500.0,
        Unit::BytesPerSecond => 512.0,
        Unit::Bytes => 1_048_576.0,
        _ => 1.0,
    }
}

/// The vertical range of a chart whose values span `extent`: its bottom,
/// middle and top are clean numbers (0 / 2500 / 5000 RPM, 40 / 60 / 80 °C,
/// 0 / 1 / 2 MiB/s). Percentages always go from 0 to 100. Rates, power,
/// speeds and frequencies start at zero, where the filled area is honest;
/// temperatures and amounts of memory zoom into the data, whose changes
/// would not show otherwise.
fn scale(unit: Unit, extent: Option<(f64, f64)>) -> (f64, f64) {
    if unit == Unit::Percent {
        return (0.0, 100.0);
    }
    let smallest = smallest_step(unit);
    let (min, max) = extent.unwrap_or((0.0, 0.0));
    let (min, max) = if matches!(unit, Unit::Celsius | Unit::Bytes) {
        // Some air, so a flat line is not glued to an edge.
        let air = (max - min).max(smallest) * 0.15;
        ((min - air).max(0.0), max + air)
    } else {
        (0.0, max.max(0.0))
    };
    let range_of = |step: f64| {
        let low = (min / step).floor() * step;
        (step >= smallest && low + 2.0 * step >= max).then_some((low, low + 2.0 * step))
    };
    let found = match unit {
        // Rates read in binary multiples: 512 KiB/s, 1 MiB/s, 2 MiB/s…
        Unit::BytesPerSecond => (9..=60).find_map(|power| range_of(2_f64.powi(power))),
        // Amounts read with one decimal of their multiple (17.2 GiB): the
        // scale goes up in tenths of it at least, so its three numbers
        // are never the same one three times.
        Unit::Bytes => {
            let (one, _) = byte_multiple(max);
            (-1..=3)
                .flat_map(|power| [1.0, 2.0, 5.0].map(|digit| digit * 10_f64.powi(power) * one))
                .find_map(range_of)
        }
        _ => (-1..=12)
            .flat_map(|power| [1.0, 2.0, 2.5, 5.0].map(|digit| digit * 10_f64.powi(power)))
            .find_map(range_of),
    };
    found.unwrap_or((min, max.max(min + smallest)))
}

/// The binary multiple an amount of bytes reads in, as [`Unit::format`]
/// picks it, with its symbol: MiB at least, the smallest step of a scale.
fn byte_multiple(bytes: f64) -> (f64, &'static str) {
    const GIB: f64 = 1_073_741_824.0;
    if bytes >= 1024.0 * GIB {
        (1024.0 * GIB, "TiB")
    } else if bytes >= GIB {
        (GIB, "GiB")
    } else {
        (1_048_576.0, "MiB")
    }
}

/// A number of a scale that reaches `top`: no decimals where they would
/// all be zero, and one unit for the whole scale (0 / 2 / 4 GHz, not
/// "0 MHz" under "4.00 GHz").
fn tick_label(unit: Unit, value: f64, top: f64) -> String {
    match unit {
        Unit::Percent => format!("{value:.0} %"),
        Unit::Watts if value.fract() == 0.0 => format!("{value:.0} W"),
        Unit::Megahertz if top >= 1000.0 => {
            let ghz = value / 1000.0;
            if ghz.fract() == 0.0 {
                format!("{ghz:.0} GHz")
            } else {
                format!("{ghz:.1} GHz")
            }
        }
        // Rates start at zero and go up in powers of two: whole numbers.
        Unit::BytesPerSecond => unit.format(value).replacen(".0 ", " ", 1),
        // One multiple for the whole scale: 0.9 / 1.0 / 1.1 GiB.
        Unit::Bytes => {
            let (one, symbol) = byte_multiple(top);
            format!("{:.1} {symbol}", value / one)
        }
        _ => unit.format(value),
    }
}

/// Width reserved for the numbers of a scale, in average characters: room
/// for its longest usual label ("512 MiB/s", "10000 RPM", "100 %"), whose
/// spaces and dots are narrower than that average. The column keeps that
/// width whatever the data, so a scale that changes (KiB/s to MiB/s) never
/// makes the card wider and the page reflow, and the plots of the cards of
/// one kind are as wide as each other.
fn tick_chars(unit: Unit) -> i32 {
    match unit {
        Unit::Percent | Unit::Watts | Unit::Volts | Unit::Amperes => 5,
        Unit::Celsius => 6,
        Unit::Megahertz | Unit::Dbm => 7,
        Unit::Rpm | Unit::Bytes | Unit::MegabitsPerSecond | Unit::WattHours => 9,
        _ => 8,
    }
}

/// "2 min ago", "90 s ago".
fn ago_label(seconds: u32) -> String {
    if seconds >= 60 && seconds.is_multiple_of(60) {
        trf("{} min ago", &[&(seconds / 60)])
    } else {
        trf("{} s ago", &[&seconds])
    }
}

/// What a chart draws: one or two series of a unit and where the pointer is.
#[derive(Debug)]
struct Plot {
    unit: Unit,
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

    /// Vertical range shared by every series (two series share a unit).
    fn range(&self) -> (f64, f64) {
        let extent = self
            .series
            .iter()
            .filter_map(Series::extent)
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
        scale(self.unit, extent)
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

    /// How long before the newest sample the pointer is, for a data area
    /// that ends `right` pixels from the left.
    fn pointer_ago_ms(&self, right: f64) -> Option<u64> {
        let x = self.hover_x?;
        (right > 0.0)
            .then(|| whole_ms((right - x.min(right)) / right * f64::from(WINDOW_SECONDS) * 1000.0))
    }

    /// "61 °C · 34 s ago" (or "↓ 2.0 KiB/s  ↑ 1.0 KiB/s · …") under the
    /// pointer; `None` while the pointer is elsewhere.
    fn readout(&self, right: f64, names: &[&'static str]) -> Option<String> {
        let ago_ms = self.pointer_ago_ms(right)?;
        let values = self.values_at(self.newest()?.saturating_sub(ago_ms));
        let seconds = ago_ms / 1000;
        let when = if seconds == 0 {
            tr("now").to_owned()
        } else {
            trf("{} s ago", &[&seconds])
        };
        if values.iter().all(Option::is_none) {
            return Some(format!("{} · {when}", tr(GAP_TEXT)));
        }
        let parts: Vec<String> = values
            .iter()
            .enumerate()
            .map(|(i, value)| {
                let text = value.map_or_else(|| "—".to_owned(), |v| self.unit.format(v));
                names
                    .get(i)
                    .map_or(text.clone(), |name| format!("{name} {text}"))
            })
            .collect();
        Some(format!("{} · {when}", parts.join("  ")))
    }
}

/// Line chart widget: the drawing, its scale (right) and its time axis
/// (below). The value under the pointer goes to [`Chart::readout`].
#[derive(Debug, Clone)]
pub(crate) struct Chart {
    root: gtk::Grid,
    area: gtk::DrawingArea,
    plot: Rc<RefCell<Plot>>,
    /// Names of the two series ("↓", "↑"); empty for a single one.
    names: Rc<[&'static str]>,
    /// Top, middle and bottom of the scale.
    ticks: [gtk::Label; 3],
    readout: gtk::Label,
}

impl Chart {
    pub(crate) fn new(unit: Unit, tier: Tier) -> Self {
        Self::build(unit, tier, &[])
    }

    /// A chart of two series of the same unit, named in the pointer label
    /// (download and upload: `["↓", "↑"]`). The second one is dashed.
    pub(crate) fn pair(unit: Unit, tier: Tier, names: [&'static str; 2]) -> Self {
        Self::build(unit, tier, &names)
    }

    fn build(unit: Unit, tier: Tier, names: &[&'static str]) -> Self {
        let plot = Rc::new(RefCell::new(Plot {
            unit,
            series: (0..names.len().max(1)).map(|_| Series::new(tier)).collect(),
            hover_x: None,
        }));
        let caption = |text: &str| {
            gtk::Label::builder()
                .label(text)
                .css_classes(["caption", "dim-label", "numeric"])
                .build()
        };
        let ticks = [caption(""), caption(""), caption("")];
        let scale = gtk::CenterBox::builder()
            .orientation(gtk::Orientation::Vertical)
            .margin_start(6)
            .build();
        for tick in &ticks {
            tick.set_xalign(0.0);
            tick.set_width_chars(tick_chars(unit));
        }
        scale.set_start_widget(Some(&ticks[0]));
        scale.set_center_widget(Some(&ticks[1]));
        scale.set_end_widget(Some(&ticks[2]));
        // The middle label keeps its distance from the other two however
        // narrow the plot gets.
        let time = gtk::CenterBox::new();
        let half = caption(&ago_label(WINDOW_SECONDS / 2));
        half.set_margin_start(8);
        half.set_margin_end(8);
        time.set_start_widget(Some(&caption(&ago_label(WINDOW_SECONDS))));
        time.set_center_widget(Some(&half));
        time.set_end_widget(Some(&caption(tr("now"))));

        let area = gtk::DrawingArea::builder()
            .content_height(PLOT_HEIGHT + 2 * PAD_Y)
            .hexpand(true)
            .css_classes(["hwpulse-plot"])
            .build();
        let drawn = Rc::clone(&plot);
        // Grid lines and the gap text wear the colour of the captions; the
        // area's own colour (CSS) is the accent, for the data.
        let ink = ticks[0].downgrade();
        area.set_draw_func(move |area, cr, width, height| {
            let Some(ink) = ink.upgrade() else { return };
            let description = area.pango_context().font_description();
            let family = description.as_ref().and_then(pango_family);
            let family = family.as_deref().unwrap_or("sans-serif");
            let paint = Paint {
                mark: area.color(),
                ink: ink.color(),
                family,
            };
            draw(
                &drawn.borrow(),
                &paint,
                cr,
                f64::from(width),
                f64::from(height),
            );
        });

        let root = gtk::Grid::builder().css_classes(["hwpulse-chart"]).build();
        root.attach(&area, 0, 0, 1, 1);
        root.attach(&scale, 1, 0, 1, 1);
        root.attach(&time, 0, 1, 1, 1);
        // The readout comes and goes under the pointer, so it must not ask
        // the card for room: a card that grows reflows the page and takes
        // the chart from under the pointer, which hides the readout, and
        // round again. It gets what the heading has left and cuts the rest.
        let readout = caption("");
        readout.set_ellipsize(gtk::pango::EllipsizeMode::End);
        readout.set_max_width_chars(1);
        readout.set_hexpand(true);
        readout.set_xalign(1.0);
        readout.set_visible(false);
        let chart = Self {
            root,
            area,
            plot,
            names: names.into(),
            ticks,
            readout,
        };
        chart.track_pointer();
        chart.update_ticks();
        chart
    }

    pub(crate) fn widget(&self) -> &gtk::Grid {
        &self.root
    }

    /// The value under the pointer, shown only while it is over the
    /// chart. The page places it, away from the data (a card's heading).
    pub(crate) fn readout(&self) -> &gtk::Label {
        &self.readout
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
        self.update_ticks();
        show_readout(&self.plot.borrow(), &self.area, &self.readout, &self.names);
        self.area.queue_draw();
    }

    /// The numbers of the scale: top, middle and bottom.
    fn update_ticks(&self) {
        let plot = self.plot.borrow();
        let (low, high) = plot.range();
        for (label, value) in self.ticks.iter().zip([high, f64::midpoint(low, high), low]) {
            let text = tick_label(plot.unit, value, high);
            if label.label() != text {
                label.set_label(&text);
            }
        }
    }

    fn track_pointer(&self) {
        // Weak references: the controller belongs to the area, so a strong
        // one to it here would keep the whole chart alive forever.
        let plot = Rc::clone(&self.plot);
        let area = self.area.downgrade();
        let readout = self.readout.downgrade();
        let names = Rc::clone(&self.names);
        let moved = Rc::new(move |x: Option<f64>| {
            let (Some(area), Some(readout)) = (area.upgrade(), readout.upgrade()) else {
                return;
            };
            plot.borrow_mut().hover_x = x;
            show_readout(&plot.borrow(), &area, &readout, &names);
            area.queue_draw();
        });
        let motion = gtk::EventControllerMotion::new();
        let over = Rc::clone(&moved);
        motion.connect_motion(move |_, x, _| over(Some(x)));
        motion.connect_leave(move |_| moved(None));
        self.area.add_controller(motion);
    }
}

fn show_readout(
    plot: &Plot,
    area: &gtk::DrawingArea,
    readout: &gtk::Label,
    names: &[&'static str],
) {
    match plot.readout(f64::from(area.width()) - PAD_END, names) {
        Some(text) => {
            if readout.label() != text {
                readout.set_label(&text);
            }
            readout.set_visible(true);
        }
        None => readout.set_visible(false),
    }
}

/// The first family of a font description ("Inter" for "Inter, sans").
fn pango_family(font: &gtk::pango::FontDescription) -> Option<String> {
    let family = font.family()?;
    let first = family.split(',').next()?.trim();
    (!first.is_empty()).then(|| first.to_owned())
}

/// Colours and font of a drawing.
struct Paint<'a> {
    /// The data: line, area and dots.
    mark: gdk::RGBA,
    /// Everything else: grid lines, the pointer's line, the gap text.
    ink: gdk::RGBA,
    family: &'a str,
}

impl Paint<'_> {
    fn set_mark(&self, cr: &cairo::Context, alpha: f64) {
        set_colour(cr, &self.mark, alpha);
    }

    fn set_ink(&self, cr: &cairo::Context, alpha: f64) {
        set_colour(cr, &self.ink, alpha);
    }
}

fn set_colour(cr: &cairo::Context, colour: &gdk::RGBA, alpha: f64) {
    cr.set_source_rgba(
        f64::from(colour.red()),
        f64::from(colour.green()),
        f64::from(colour.blue()),
        alpha,
    );
}

/// Where the data goes inside the drawing, and how times and values map
/// to it.
#[derive(Debug, Clone, Copy)]
struct Frame {
    top: f64,
    bottom: f64,
    /// Where the newest sample is drawn.
    right: f64,
    newest: u64,
    low: f64,
    high: f64,
}

impl Frame {
    fn x(&self, time_ms: u64) -> f64 {
        let ago = self.newest.saturating_sub(time_ms) as f64;
        self.right - ago / (f64::from(WINDOW_SECONDS) * 1000.0) * self.right
    }

    fn y(&self, value: f64) -> f64 {
        let fraction = ((value - self.low) / (self.high - self.low)).clamp(0.0, 1.0);
        self.bottom - fraction * (self.bottom - self.top)
    }
}

fn draw(plot: &Plot, paint: &Paint<'_>, cr: &cairo::Context, width: f64, height: f64) {
    let (top, bottom) = (f64::from(PAD_Y), height - f64::from(PAD_Y));
    // Hairlines at the bottom, middle and top of the scale.
    paint.set_ink(cr, 0.1);
    cr.set_line_width(1.0);
    for y in [top, f64::midpoint(top, bottom), bottom] {
        cr.move_to(0.0, y.round() + 0.5);
        cr.line_to(width, y.round() + 0.5);
    }
    let _ = cr.stroke();

    let right = width - PAD_END;
    let Some(newest) = plot.newest().filter(|_| right > 0.0) else {
        return;
    };
    let (low, high) = plot.range();
    let frame = Frame {
        top,
        bottom,
        right,
        newest,
        low,
        high,
    };
    // A held value from before the window starts left of the drawing.
    let _ = cr.save();
    cr.rectangle(0.0, 0.0, width, height);
    cr.clip();
    for (index, series) in plot.series.iter().enumerate() {
        let runs = series.runs();
        if index == 0 {
            draw_gaps(&runs, &frame, paint, cr);
        }
        for run in &runs {
            draw_run(run, index > 0, &frame, paint, cr);
        }
    }
    // The current value of the first series, when it is current.
    if let Some(&(time, value)) = plot
        .series
        .first()
        .and_then(|s| s.runs().pop()?.pop())
        .as_ref()
        && newest.saturating_sub(time) <= MAX_GAP_MS
    {
        draw_dot(frame.x(time), frame.y(value), paint, cr);
    }
    // The pointer: a hairline and a dot on each series.
    if let (Some(x), Some(ago_ms)) = (plot.hover_x, plot.pointer_ago_ms(right)) {
        let x = x.min(right).round() + 0.5;
        paint.set_ink(cr, 0.35);
        cr.set_line_width(1.0);
        cr.move_to(x, top);
        cr.line_to(x, bottom);
        let _ = cr.stroke();
        for value in plot
            .values_at(newest.saturating_sub(ago_ms))
            .into_iter()
            .flatten()
        {
            draw_dot(x, frame.y(value), paint, cr);
        }
    }
    let _ = cr.restore();
}

/// One unbroken stretch of a series: a 2 px line and, for the first
/// series only (so two stay legible), a faint area under it. The second
/// series is dashed: never told apart by colour alone.
fn draw_run(
    run: &[(u64, f64)],
    second: bool,
    frame: &Frame,
    paint: &Paint<'_>,
    cr: &cairo::Context,
) {
    let (Some(&(first, _)), Some(&(last, _))) = (run.first(), run.last()) else {
        return;
    };
    if run.len() < 2 {
        return;
    }
    let trace = |cr: &cairo::Context| {
        for (i, &(time, value)) in run.iter().enumerate() {
            if i == 0 {
                cr.move_to(frame.x(time), frame.y(value));
            } else {
                cr.line_to(frame.x(time), frame.y(value));
            }
        }
    };
    if !second {
        trace(cr);
        cr.line_to(frame.x(last), frame.bottom);
        cr.line_to(frame.x(first), frame.bottom);
        cr.close_path();
        paint.set_mark(cr, 0.12);
        let _ = cr.fill();
    }
    trace(cr);
    paint.set_mark(cr, if second { 0.7 } else { 1.0 });
    cr.set_line_width(2.0);
    cr.set_line_join(cairo::LineJoin::Round);
    if second {
        cr.set_line_cap(cairo::LineCap::Butt);
        cr.set_dash(&[4.0, 3.0], 0.0);
    } else {
        cr.set_line_cap(cairo::LineCap::Round);
    }
    let _ = cr.stroke();
    cr.set_dash(&[], 0.0);
}

/// The stretches between two runs, where nobody read the metric: a faint
/// band, named when the name fits, instead of a hole that looks broken.
fn draw_gaps(runs: &[Vec<(u64, f64)>], frame: &Frame, paint: &Paint<'_>, cr: &cairo::Context) {
    let gap_text = tr(GAP_TEXT);
    for pair in runs.windows(2) {
        let (Some(&(before, _)), Some(&(after, _))) = (pair[0].last(), pair[1].first()) else {
            continue;
        };
        let (start, end) = (frame.x(before), frame.x(after));
        paint.set_ink(cr, 0.05);
        cr.rectangle(start, frame.top, end - start, frame.bottom - frame.top);
        let _ = cr.fill();
        cr.select_font_face(
            paint.family,
            cairo::FontSlant::Normal,
            cairo::FontWeight::Normal,
        );
        cr.set_font_size(11.0);
        if let Ok(text) = cr.text_extents(gap_text)
            && text.width() + 8.0 <= end - start
        {
            paint.set_ink(cr, 0.5);
            cr.move_to(
                f64::midpoint(start, end) - text.width() / 2.0 - text.x_bearing(),
                f64::midpoint(frame.top, frame.bottom) - text.height() / 2.0 - text.y_bearing(),
            );
            let _ = cr.show_text(gap_text);
        }
    }
}

/// A dot in the data colour. Its ring is cut out of what is under it, so
/// the card shows through and the dot stays apart from the line.
fn draw_dot(x: f64, y: f64, paint: &Paint<'_>, cr: &cairo::Context) {
    cr.set_operator(cairo::Operator::Clear);
    cr.arc(x, y, DOT_RADIUS + DOT_RING, 0.0, std::f64::consts::TAU);
    let _ = cr.fill();
    cr.set_operator(cairo::Operator::Over);
    paint.set_mark(cr, 1.0);
    cr.arc(x, y, DOT_RADIUS, 0.0, std::f64::consts::TAU);
    let _ = cr.fill();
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
        let mut series = Series::new(Tier::Fast);
        series.push(0, 1.0);
        series.push(60_000, 2.0);
        series.push(200_000, 3.0);
        assert_eq!(series.points, [(200_000, 3.0)]);
    }

    #[test]
    fn ignores_out_of_order_samples() {
        let mut series = Series::new(Tier::Fast);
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
        assert_eq!(scale(Unit::Percent, None), (0.0, 100.0));
        assert_eq!(scale(Unit::Percent, Some((40.0, 45.0))), (0.0, 100.0));
    }

    #[test]
    fn scale_labels_fit_their_column() {
        // The column is measured in average characters and every label
        // has a space, a dot or a slash, which are narrower: two to spare.
        let fits = |unit: Unit, value: f64, top: f64| {
            let label = tick_label(unit, value, top);
            let room = usize::try_from(tick_chars(unit)).unwrap() + 2;
            assert!(label.chars().count() <= room, "{label:?} in {room}");
        };
        fits(Unit::Percent, 100.0, 100.0);
        fits(Unit::Celsius, 105.0, 105.0);
        fits(Unit::Watts, 250.0, 250.0);
        fits(Unit::Watts, 0.5, 1.0);
        fits(Unit::Megahertz, 2500.0, 5000.0);
        fits(Unit::Megahertz, 500.0, 1000.0);
        fits(Unit::Rpm, 10000.0, 10000.0);
        let mib = 1024.0 * 1024.0;
        fits(Unit::Bytes, 1023.5 * mib, 1024.0 * mib);
        fits(Unit::BytesPerSecond, 512.0 * mib, 512.0 * mib);
    }

    #[test]
    fn rate_scales_have_no_useless_decimals() {
        let mib = 1024.0 * 1024.0;
        let rate = |value: f64| tick_label(Unit::BytesPerSecond, value, 512.0 * mib);
        assert_eq!(rate(512.0 * mib), "512 MiB/s");
        assert_eq!(rate(8.0 * 1024.0), "8 KiB/s");
        assert_eq!(rate(1536.0), "1.5 KiB/s");
        assert_eq!(rate(0.0), "0 B/s");
    }

    #[test]
    fn scales_end_on_clean_numbers() {
        // Fans at 4000–4219 RPM: 0 / 2500 / 5000, not "4171 RPM".
        assert_eq!(scale(Unit::Rpm, Some((4000.0, 4219.0))), (0.0, 5000.0));
        assert_eq!(scale(Unit::Watts, Some((20.0, 57.6))), (0.0, 100.0));
        assert_eq!(scale(Unit::Watts, Some((0.1, 0.3))), (0.0, 1.0));
        // Temperatures zoom into the data, with some air around it.
        assert_eq!(scale(Unit::Celsius, Some((60.0, 70.0))), (40.0, 80.0));
        assert_eq!(scale(Unit::Celsius, Some((60.0, 60.0))), (55.0, 65.0));
        // Rates in binary multiples: 1.2 MiB/s fits under 2 MiB/s.
        let mib = 1_048_576.0;
        assert_eq!(
            scale(Unit::BytesPerSecond, Some((0.0, 1.2 * mib))),
            (0.0, 2.0 * mib)
        );
        // Nothing read yet: still a scale to show.
        assert_eq!(scale(Unit::Rpm, None), (0.0, 1000.0));
    }

    #[test]
    fn memory_scales_never_repeat_a_number() {
        let gib = 1_073_741_824.0;
        let mib = 1_048_576.0;
        let labels = |min: f64, max: f64| {
            let (low, high) = scale(Unit::Bytes, Some((min, max)));
            [low, f64::midpoint(low, high), high].map(|value| tick_label(Unit::Bytes, value, high))
        };
        // RAM in cache that barely moves: tenths of a GiB, not 9.7 / 9.7 / 9.7.
        assert_eq!(
            labels(9.70 * gib, 9.71 * gib),
            ["9.6 GiB", "9.7 GiB", "9.8 GiB"]
        );
        assert_eq!(
            labels(17.0 * gib, 17.3 * gib),
            ["16.5 GiB", "17.0 GiB", "17.5 GiB"]
        );
        // The daemon's own memory, in MiB.
        assert_eq!(
            labels(38.2 * mib, 38.6 * mib),
            ["38.0 MiB", "39.0 MiB", "40.0 MiB"]
        );
        // Across a multiple: one symbol for the three.
        let across = labels(1000.0 * mib, 1100.0 * mib);
        assert!(
            across.iter().all(|label| label.ends_with("GiB")),
            "{across:?}"
        );
    }

    #[test]
    fn scale_numbers_drop_useless_decimals() {
        assert_eq!(tick_label(Unit::Percent, 50.0, 100.0), "50 %");
        assert_eq!(tick_label(Unit::Watts, 50.0, 100.0), "50 W");
        assert_eq!(tick_label(Unit::Watts, 0.5, 1.0), "0.5 W");
        assert_eq!(tick_label(Unit::Rpm, 2500.0, 5000.0), "2500 RPM");
        // One unit for the whole scale.
        assert_eq!(tick_label(Unit::Megahertz, 0.0, 4000.0), "0 GHz");
        assert_eq!(tick_label(Unit::Megahertz, 2500.0, 5000.0), "2.5 GHz");
        assert_eq!(tick_label(Unit::Megahertz, 500.0, 1000.0), "0.5 GHz");
        assert_eq!(tick_label(Unit::Megahertz, 250.0, 500.0), "250 MHz");
        assert_eq!(ago_label(120), "2 min ago");
        assert_eq!(ago_label(90), "90 s ago");
    }

    #[test]
    fn held_values_draw_steps_up_to_now() {
        let mut series = Series::new(Tier::Event);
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
        let mut series = Series::new(Tier::Slow);
        series.push(0, 50.0);
        series.push(100_000, 60.0);
        series.advance(300_000);
        // Both older than the window, but 60 is still the current value.
        assert_eq!(series.points, [(100_000, 60.0)]);
        assert_eq!(series.runs(), [vec![(100_000, 60.0), (300_000, 60.0)]]);
    }

    #[test]
    fn values_under_the_pointer() {
        let mut fast = Series::new(Tier::Fast);
        fast.push(1_000, 10.0);
        fast.push(2_000, 20.0);
        let mut held = Series::new(Tier::Event);
        held.push(500, 80.0);
        held.push(1_800, 90.0);
        let mut plot = Plot {
            unit: Unit::Percent,
            series: vec![fast, held],
            hover_x: None,
        };
        assert_eq!(plot.values_at(1_900), [Some(20.0), Some(90.0)]);
        assert_eq!(plot.values_at(1_400), [Some(10.0), Some(80.0)]);
        // Far from any fast sample: nothing.
        assert_eq!(plot.values_at(60_000)[0], None);

        // The pointer at the right edge of a 240 px data area is "now"
        // (the newest sample, at 2 s); halfway, a minute before.
        assert_eq!(plot.readout(240.0, &["a", "b"]), None);
        plot.hover_x = Some(240.0);
        assert_eq!(
            plot.readout(240.0, &["a", "b"]).as_deref(),
            Some("a 20.0 %  b 90.0 % · now")
        );
        plot.series.truncate(1);
        plot.series[0].advance(62_000);
        plot.hover_x = Some(120.0);
        assert_eq!(
            plot.readout(240.0, &[]).as_deref(),
            Some("20.0 % · 60 s ago")
        );
        plot.hover_x = Some(180.0);
        assert_eq!(
            plot.readout(240.0, &[]).as_deref(),
            Some("no reading · 30 s ago")
        );
    }

    #[test]
    fn two_series_share_a_range() {
        let mut down = Series::new(Tier::Fast);
        down.push(1, 100.0);
        let mut up = Series::new(Tier::Fast);
        up.push(1, 1_000.0);
        let plot = Plot {
            unit: Unit::BytesPerSecond,
            series: vec![down, up],
            hover_x: None,
        };
        assert_eq!(plot.range(), (0.0, 1024.0));
    }

    #[test]
    fn a_single_held_value_draws_a_line() {
        let mut series = Series::new(Tier::Event);
        series.push(5_000, 42.0);
        series.advance(9_000);
        assert_eq!(series.runs(), [vec![(5_000, 42.0), (9_000, 42.0)]]);
    }
}
