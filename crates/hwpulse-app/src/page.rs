// SPDX-License-Identifier: GPL-3.0-or-later

//! One page of the app: the metrics of a category laid out as chart cards,
//! compact tiles (per thread / per core) and a details list.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use hwpulse_core::{Category, Unit, Value};
use hwpulse_i18n::{tr, trc, trf};

use crate::chart::Chart;
use crate::client::{Metric, Values};
use crate::format::value_text;
use crate::gpu_processes::GpuProcessList;
use crate::overview::{self, Component};
use hwpulse_proto::GpuProcessInfo;

/// Icon of one disk: an M.2 stick for an NVMe drive, the theme's drive for
/// the others.
pub(crate) fn disk_icon(device: &str) -> &'static str {
    if device.starts_with("nvme") {
        "hwpulse-ssd-symbolic"
    } else {
        "drive-harddisk-symbolic"
    }
}

/// Pages listed in the sidebar, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum PageKind {
    Overview,
    Category(Category),
}

impl PageKind {
    /// Parses a [`PageKind::slug`] (`--page` on the command line).
    pub(crate) fn from_slug(name: &str) -> Option<Self> {
        match name {
            "overview" => Some(PageKind::Overview),
            _ => Category::from_wire(name).map(PageKind::Category),
        }
    }

    /// Symbolic icon of the page. The `hwpulse-*` icons ship with the GNOME
    /// Shell extension (see `window::add_icon_paths`).
    pub(crate) fn icon(self) -> &'static str {
        match self {
            PageKind::Overview => "view-grid-symbolic",
            PageKind::Category(category) => match category {
                Category::Cpu => "hwpulse-cpu-symbolic",
                Category::Memory => "hwpulse-memory-symbolic",
                Category::Gpu => "hwpulse-gpu-symbolic",
                Category::Storage => "drive-harddisk-symbolic",
                Category::Sensors => "hwpulse-temperature-symbolic",
                Category::Power => "battery-full-symbolic",
                Category::HwPulse => "hwpulse-pulse-symbolic",
            },
        }
    }

    /// The page's icon in the sidebar: [`PageKind::icon`], except that
    /// storage shows what its first disk is.
    pub(crate) fn sidebar_icon(self, metrics: &[Metric]) -> &'static str {
        match self {
            PageKind::Category(Category::Storage) => overview::devices(metrics, "disk")
                .first()
                .map_or(self.icon(), |device| disk_icon(device)),
            _ => self.icon(),
        }
    }

    /// Sidebar section the page belongs to; `None` for the overview, which
    /// stands alone at the top.
    pub(crate) fn section(self) -> Option<&'static str> {
        match self {
            PageKind::Overview => None,
            PageKind::Category(Category::HwPulse) => Some(tr("Tools")),
            PageKind::Category(_) => Some(tr("Hardware")),
        }
    }

    /// ASCII name for file names and `--page` (`cpu`, `overview`).
    pub(crate) fn slug(self) -> &'static str {
        match self {
            PageKind::Overview => "overview",
            PageKind::Category(category) => category.as_str(),
        }
    }
}

/// The categories with a page, in the order of the sidebar.
const CATEGORIES: [Category; 7] = [
    Category::Cpu,
    Category::Memory,
    Category::Gpu,
    Category::Storage,
    Category::Sensors,
    Category::Power,
    Category::HwPulse,
];

/// Title of the page of a category.
fn category_title(category: Category) -> &'static str {
    match category {
        Category::Cpu => tr("Processor"),
        Category::Memory => tr("Memory"),
        Category::Gpu => tr("Graphics"),
        Category::Storage => tr("Storage"),
        Category::Sensors => tr("Sensors"),
        Category::Power => power_title(),
        Category::HwPulse => "HwPulse",
    }
}

/// "Power", the category: batteries and what feeds the computer. Other
/// languages have another word for the power a component draws, hence the
/// context.
pub(crate) fn power_title() -> &'static str {
    trc("category", "Power")
}

/// Last id segments of values that rarely change: listed, not charted.
const STATIC_FIELDS: [&str; 10] = [
    "total",
    "freq_max",
    "vram_total",
    "power_limit",
    "energy_full",
    "energy_full_design",
    "cycles",
    "health",
    "voltage",
    "energy",
];

impl PageKind {
    /// Sidebar entries that have at least one metric, in order.
    pub(crate) fn available(metrics: &[Metric]) -> Vec<(PageKind, &'static str)> {
        let mut pages = vec![(PageKind::Overview, tr("Overview"))];
        for category in CATEGORIES {
            if metrics.iter().any(|m| m.category == Some(category)) {
                pages.push((PageKind::Category(category), category_title(category)));
            }
        }
        pages
    }

    fn select(self, metrics: &[Metric]) -> Vec<&Metric> {
        // The overview is built from overview::components.
        match self {
            PageKind::Category(category) => metrics
                .iter()
                .filter(|m| m.category == Some(category))
                .collect(),
            PageKind::Overview => Vec::new(),
        }
    }
}

/// How a metric is shown.
enum Layout {
    Card,
    Tile {
        group: String,
        name: String,
    },
    Detail,
    /// A row with a meter: the charge of a battery, which moves too
    /// slowly for a chart of two minutes to be anything but a flat line.
    Meter,
}

fn layout(metric: &Metric, overview: bool) -> Layout {
    let segments: Vec<&str> = metric.id.split('.').collect();
    let field = segments.last().copied().unwrap_or_default();
    // cpu.thread.3.usage, cpu.core.2.temp, cpu.ccd.1.temp → compact tiles.
    if !overview && let [_, kind @ ("thread" | "core" | "ccd"), number, _] = segments.as_slice() {
        let what = match field {
            "usage" => tr("Usage"),
            "freq" => tr("Frequency"),
            "temp" => tr("Temperature"),
            other => other,
        };
        let (group, name) = match *kind {
            // The usage of a thread and its frequency share one tile.
            "thread" if field == "usage" => (tr("Threads").to_owned(), trf("Thread {}", &[number])),
            "thread" => (trf("{} per thread", &[&what]), trf("Thread {}", &[number])),
            "ccd" => (trf("{} per CCD", &[&what]), trf("CCD {}", &[number])),
            _ => (trf("{} per core", &[&what]), trf("Core {}", &[number])),
        };
        return Layout::Tile { group, name };
    }
    // The charge of the battery.
    let charge = matches!(segments.as_slice(), ["battery", _, "percent"]);
    if charge && metric.unit == Unit::Percent {
        return Layout::Meter;
    }
    // Slowly-changing health data reads better as a list.
    if metric.id.contains(".smart.") {
        return Layout::Detail;
    }
    let chartable = matches!(
        metric.unit,
        Unit::Percent
            | Unit::Celsius
            | Unit::Megahertz
            | Unit::Watts
            | Unit::BytesPerSecond
            | Unit::Rpm
    ) || (metric.unit == Unit::Bytes
        && matches!(field, "used" | "available" | "cached" | "vram_used"));
    // What the cores draw is nearly all of what the processor draws: a
    // second chart of the same curve says less than the number in the list.
    let repeated = metric.id == "cpu.power_cores";
    if chartable && !repeated && !STATIC_FIELDS.contains(&field) {
        Layout::Card
    } else {
        Layout::Detail
    }
}

struct Card {
    metric: Metric,
    /// The card's place in the grid: hidden until the metric has a value,
    /// so a sensor that never reports leaves no empty card.
    slot: gtk::Widget,
    value: gtk::Label,
    chart: Chart,
    /// The text of its last value.
    text: RefCell<String>,
    /// A GPU card shows "Asleep" while its power state says so.
    asleep: RefCell<bool>,
}

/// A secondary value on an overview card.
struct Chip {
    metric: Metric,
    prefix: Option<String>,
    label: gtk::Label,
}

struct Tile {
    metric: Metric,
    value: gtk::Label,
    level: Option<gtk::LevelBar>,
    /// A second, smaller value under the meter (a thread's frequency
    /// under its usage); hidden unless the tile has one.
    extra: gtk::Label,
}

struct Detail {
    metric: Metric,
    value: gtk::Label,
    /// The meter of a battery's charge.
    level: Option<gtk::LevelBar>,
}

/// The chart cards of one device, under its heading.
struct Section {
    heading: gtk::Label,
    flow: gtk::FlowBox,
    /// The places of its cards in the grid.
    cards: Vec<gtk::Widget>,
    /// Whether it has a heading to show when it is not the only one.
    titled: bool,
}

/// Shows the sections that have a card to show, and their headings when
/// there are several of them: a grid without cards still takes its spacing
/// on the page, and a heading over the only charts of a page (a battery
/// whose computer gives no total power) says nothing.
fn show_sections(sections: &[Section]) {
    // Their own flag, not `is_visible`: that one is false for a card whose
    // grid is still hidden.
    let shown: Vec<bool> = sections
        .iter()
        .map(|section| section.cards.iter().any(gtk::Widget::get_visible))
        .collect();
    let several = shown.iter().filter(|shown| **shown).count() > 1;
    for (section, shown) in sections.iter().zip(shown) {
        section.flow.set_visible(shown);
        section
            .heading
            .set_visible(shown && several && section.titled);
    }
}

/// A built page and the widgets to update.
pub(crate) struct Page {
    root: gtk::ScrolledWindow,
    content: gtk::Box,
    ids: Vec<String>,
    cards: HashMap<String, Card>,
    tiles: HashMap<String, Tile>,
    /// Second value of a tile → id of the tile's metric.
    tile_extras: HashMap<String, String>,
    /// Threshold of the alert that watches the processor's temperature, if
    /// it is on: the temperatures of its cores are coloured by it.
    cpu_temp_alert: Cell<Option<f64>>,
    details: HashMap<String, Detail>,
    /// Secondary values of the overview cards.
    chips: HashMap<String, Chip>,
    /// GPU power state → the card it puts to sleep.
    sleepers: HashMap<String, String>,
    /// The chart cards by device (`gpu.nvidia0`, `disk.nvme0n1`), each under
    /// its heading; see [`show_sections`].
    section_parts: Rc<Vec<Section>>,
    /// Overview cards and the page each one opens.
    targets: Rc<Vec<(gtk::FlowBoxChild, PageKind)>>,
    overview: Option<gtk::FlowBox>,
    /// The process list of each NVIDIA GPU, by device (`nvidia0`).
    gpu_processes: Vec<(String, GpuProcessList)>,
}

impl Page {
    pub(crate) fn build(kind: PageKind, metrics: &[Metric]) -> Self {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(24)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(24)
            .margin_end(24)
            .build();
        let mut page = Self {
            content: content.clone(),
            root: gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .child(
                    &adw::Clamp::builder()
                        .maximum_size(1200)
                        .child(&content)
                        .build(),
                )
                .build(),
            ids: Vec::new(),
            cards: HashMap::new(),
            tiles: HashMap::new(),
            tile_extras: HashMap::new(),
            cpu_temp_alert: Cell::new(None),
            details: HashMap::new(),
            chips: HashMap::new(),
            sleepers: HashMap::new(),
            section_parts: Rc::new(Vec::new()),
            targets: Rc::new(Vec::new()),
            overview: None,
            gpu_processes: Vec::new(),
        };
        if kind == PageKind::Overview {
            page.build_overview(metrics);
        } else {
            page.build_category(kind, metrics);
        }
        if page.ids.is_empty() {
            content.append(
                &adw::StatusPage::builder()
                    .title(tr("No data"))
                    .description(tr("This computer has no metrics in this category."))
                    .build(),
            );
        }
        page
    }

    /// One card per component; each opens its page (see `connect_open`).
    fn build_overview(&mut self, metrics: &[Metric]) {
        let flow = flow_box(3, 12);
        flow.set_activate_on_single_click(true);
        // The charts expand to sit at the bottom of their cards. That must
        // stop at the card: left to propagate, a tall window would stretch
        // every row and leave the cards half empty.
        flow.set_vexpand(false);
        flow.set_valign(gtk::Align::Start);
        let mut targets = Vec::new();
        for component in overview::components(metrics) {
            let widget = self.build_component(&component);
            flow.insert(&widget, -1);
            if let Some(child) = widget.parent().and_downcast::<gtk::FlowBoxChild>() {
                child.set_cursor_from_name(Some("pointer"));
                targets.push((child, component.page));
            }
        }
        self.content.append(&flow);
        self.targets = Rc::new(targets);
        self.overview = Some(flow);
    }

    fn build_component(&mut self, component: &Component<'_>) -> gtk::Box {
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["card", "hwpulse-card"])
            .build();
        let inner = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(14)
            .margin_end(14)
            .build();
        // The hint is on the heading only: over the chart it would cover
        // the data the pointer is reading.
        let heading = gtk::Box::builder()
            .spacing(8)
            .tooltip_text(tr("Open its page"))
            .build();
        heading.append(&gtk::Image::from_icon_name(component.icon));
        heading.append(
            &gtk::Label::builder()
                .label(component.title.as_str())
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["heading"])
                .build(),
        );
        inner.append(&heading);

        // The main value, then the secondary ones on a line of their own.
        let main = component.main;
        let value = gtk::Label::builder()
            .label("—")
            .xalign(0.0)
            .css_classes(["title-2", "numeric"])
            .build();
        inner.append(&value);
        inner.append(&self.build_extras(component));
        if component.meter {
            // A level that barely moves: a meter says more than a flat line.
            let level = meter();
            level.set_margin_top(6);
            inner.append(&level);
            self.ids.push(main.id.clone());
            self.tiles.insert(
                main.id.clone(),
                Tile {
                    metric: main.clone(),
                    value,
                    level: Some(level),
                    // The overview's battery has nothing under its meter.
                    extra: gtk::Label::new(None),
                },
            );
        } else {
            let chart = Chart::new(main.unit, main.tier);
            // The value under the pointer, in the heading: off the data.
            heading.append(chart.readout());
            // At the bottom of the card, so the charts of a row line up
            // whether or not the card has secondary values.
            chart.widget().set_vexpand(true);
            chart.widget().set_valign(gtk::Align::End);
            inner.append(chart.widget());
            self.ids.push(main.id.clone());
            if let Some(state) = component.state {
                self.ids.push(state.id.clone());
                self.sleepers.insert(state.id.clone(), main.id.clone());
            }
            self.cards.insert(
                main.id.clone(),
                Card {
                    metric: main.clone(),
                    slot: card.clone().upcast(),
                    value,
                    chart,
                    text: RefCell::default(),
                    asleep: RefCell::new(false),
                },
            );
        }
        card.append(&inner);
        card
    }

    /// The secondary values of a card, on one line under the main value.
    fn build_extras(&mut self, component: &Component<'_>) -> gtk::Box {
        let chips = gtk::Box::builder().spacing(12).build();
        for extra in &component.extras {
            let label = gtk::Label::builder()
                .label("—")
                .xalign(0.0)
                .css_classes(["numeric", "dim-label"])
                .build();
            chips.append(&label);
            self.ids.push(extra.metric.id.clone());
            self.chips.insert(
                extra.metric.id.clone(),
                Chip {
                    metric: extra.metric.clone(),
                    prefix: extra.prefix.clone(),
                    label,
                },
            );
        }
        chips
    }

    /// The metrics of one category: chart cards (by device when there are
    /// several), tiles per thread or core, and lists of details.
    fn build_category(&mut self, kind: PageKind, metrics: &[Metric]) {
        let selected = kind.select(metrics);
        let mut sections: Vec<(String, String, gtk::FlowBox)> = Vec::new();
        let mut tile_groups: Vec<(String, gtk::FlowBox)> = Vec::new();
        // Detail rows grouped by the first id segment (disk.*, battery.*…).
        let mut detail_groups: Vec<(String, adw::PreferencesGroup)> = Vec::new();
        for metric in &selected {
            match layout(metric, false) {
                Layout::Card => {
                    let (key, title) = section_of(metric, &selected);
                    let flow =
                        if let Some((_, _, flow)) = sections.iter().find(|(k, _, _)| *k == key) {
                            flow.clone()
                        } else {
                            let flow = flow_box(3, 12);
                            sections.push((key, title, flow.clone()));
                            flow
                        };
                    let (widget, mut card) = build_card(metric);
                    flow.insert(&widget, -1);
                    if let Some(slot) = widget.parent() {
                        slot.set_visible(false);
                        card.slot = slot;
                    }
                    self.ids.push(metric.id.clone());
                    self.cards.insert(metric.id.clone(), card);
                }
                Layout::Tile { group, name } => {
                    self.add_tile(metric, group, &name, &mut tile_groups);
                }
                Layout::Meter => {
                    let (row, detail) = build_meter(metric);
                    detail_group(&mut detail_groups, &metric.id).add(&row);
                    self.ids.push(metric.id.clone());
                    self.details.insert(metric.id.clone(), detail);
                }
                Layout::Detail => {
                    let (row, detail) = build_detail(metric);
                    detail_group(&mut detail_groups, &metric.id).add(&row);
                    self.ids.push(metric.id.clone());
                    self.details.insert(metric.id.clone(), detail);
                }
            }
        }

        self.append_sections(sections);
        for (group, flow) in tile_groups {
            self.content.append(
                &gtk::Label::builder()
                    .label(group)
                    .xalign(0.0)
                    .css_classes(["heading"])
                    .build(),
            );
            self.content.append(&flow);
        }
        for (_, group) in &detail_groups {
            self.content.append(group);
        }
    }

    /// Adds the tile of `metric` to its group, or, for the frequency of a
    /// thread, its value to the tile of that thread's usage.
    fn add_tile(
        &mut self,
        metric: &Metric,
        group: String,
        name: &str,
        tile_groups: &mut Vec<(String, gtk::FlowBox)>,
    ) {
        self.ids.push(metric.id.clone());
        if let Some(usage) = thread_usage_id(&metric.id)
            && let Some(tile) = self.tiles.get(&usage)
        {
            tile.extra.set_visible(true);
            self.tile_extras.insert(metric.id.clone(), usage);
            return;
        }
        let flow = if let Some((_, flow)) = tile_groups.iter().find(|(g, _)| *g == group) {
            flow.clone()
        } else {
            let flow = flow_box(12, 6);
            tile_groups.push((group, flow.clone()));
            flow
        };
        let (widget, tile) = build_tile(metric, name);
        flow.insert(&widget, -1);
        self.tiles.insert(metric.id.clone(), tile);
    }

    /// The chart cards of each device, under its heading when there are
    /// several, and the process list of each NVIDIA GPU under its charts.
    fn append_sections(&mut self, sections: Vec<(String, String, gtk::FlowBox)>) {
        // Headings only tell devices apart: one device needs none.
        let headed = sections.len() > 1;
        let mut parts = Vec::new();
        for (key, title, flow) in sections {
            let heading = gtk::Label::builder()
                .label(&title)
                .xalign(0.0)
                .css_classes(["title-4"])
                .build();
            // Four charts read better as two rows of two than as three
            // and one alone.
            if std::iter::successors(flow.first_child(), gtk::Widget::next_sibling).count() == 4 {
                flow.set_max_children_per_line(2);
            }
            self.content.append(&heading);
            self.content.append(&flow);
            if let Some(device) = key.strip_prefix("gpu.")
                && device.starts_with("nvidia")
            {
                let list = GpuProcessList::new(&title);
                self.content.append(list.widget());
                self.gpu_processes.push((device.to_owned(), list));
            }
            parts.push(Section {
                // A section of no device has no title: an empty heading
                // would only leave a gap.
                titled: headed && !title.is_empty(),
                heading,
                cards: std::iter::successors(flow.first_child(), gtk::Widget::next_sibling)
                    .collect(),
                flow,
            });
        }
        // Cards stay hidden until their metric has a value, so what a
        // section shows is only known as values arrive: each card that
        // appears has the headings looked at again. The page owns the
        // sections; the cards only know them weakly.
        let parts = Rc::new(parts);
        show_sections(&parts);
        for card in parts.iter().flat_map(|section| &section.cards) {
            let parts = Rc::downgrade(&parts);
            card.connect_visible_notify(move |_| {
                if let Some(parts) = parts.upgrade() {
                    show_sections(&parts);
                }
            });
        }
        self.section_parts = parts;
    }

    pub(crate) fn widget(&self) -> &gtk::ScrolledWindow {
        &self.root
    }

    /// Every metric shown on the page.
    pub(crate) fn ids(&self) -> &[String] {
        &self.ids
    }

    /// Whether the page lists the processes of a GPU.
    pub(crate) fn has_gpu_processes(&self) -> bool {
        !self.gpu_processes.is_empty()
    }

    /// Shows each GPU's processes, from all of them.
    pub(crate) fn show_gpu_processes(&self, all: &[GpuProcessInfo]) {
        for (device, list) in &self.gpu_processes {
            let mine: Vec<&GpuProcessInfo> = all.iter().filter(|p| p.0 == *device).collect();
            list.show(&mine);
        }
    }

    /// Sets the threshold of the processor's temperature alert (`None`
    /// when the rule is off): the temperatures of the cores turn amber and
    /// red by it from their next value on.
    pub(crate) fn set_cpu_temp_alert(&self, threshold: Option<f64>) {
        self.cpu_temp_alert.set(threshold);
    }

    /// The alert threshold that colours `metric`, if any. The rule watches
    /// the temperature of the whole processor, which is never below that
    /// of its hottest core: a core in red means the alert is at hand too.
    fn alert_for(&self, metric: &Metric) -> Option<f64> {
        let part_of_cpu = metric.unit == Unit::Celsius
            && (metric.id.starts_with("cpu.core.") || metric.id.starts_with("cpu.ccd."));
        self.cpu_temp_alert.get().filter(|_| part_of_cpu)
    }

    /// The shortest interval any of the page's live data is read at, in
    /// milliseconds: asking for less changes nothing on screen.
    pub(crate) fn fastest_interval_ms(&self) -> u32 {
        let fastest = self
            .cards
            .values()
            .map(|card| &card.metric)
            .chain(self.tiles.values().map(|tile| &tile.metric))
            .map(|metric| metric.tier.min_interval())
            .min();
        fastest.map_or(0, |interval| {
            u32::try_from(interval.as_millis()).unwrap_or(u32::MAX)
        })
    }

    /// Whether the page shows changing data (charts or tiles). A page of
    /// details only has no refresh rate to show and no history to export.
    pub(crate) fn is_live(&self) -> bool {
        !self.cards.is_empty() || !self.tiles.is_empty()
    }

    /// Calls `open` with the page of an overview card when it is clicked.
    pub(crate) fn connect_open(&self, open: impl Fn(PageKind) + 'static) {
        let Some(flow) = &self.overview else { return };
        let targets = Rc::clone(&self.targets);
        flow.connect_child_activated(move |_, child| {
            if let Some((_, page)) = targets.iter().find(|(c, _)| c == child) {
                open(*page);
            }
        });
    }

    /// Metrics drawn as charts (they need history).
    pub(crate) fn chart_ids(&self) -> Vec<String> {
        self.cards.keys().cloned().collect()
    }

    pub(crate) fn set_history(&self, id: &str, samples: &[(u64, f64)]) {
        if let Some(card) = self.cards.get(id) {
            card.chart.set_history(samples);
            if !samples.is_empty() {
                card.slot.set_visible(true);
            }
        }
    }

    /// Shows new values; `timestamp_ms` is `None` for a snapshot (values
    /// are shown but not added to the charts).
    pub(crate) fn apply(&self, timestamp_ms: Option<u64>, values: &Values) {
        if let Some(t) = timestamp_ms {
            for (id, card) in &self.cards {
                if !values.contains_key(id) {
                    card.chart.advance(t);
                }
            }
        }
        for (id, value) in values {
            if let Some(card) = self.cards.get(id) {
                card.slot.set_visible(true);
                *card.text.borrow_mut() = value_text(&card.metric, Some(value));
                card.show();
                if let (Some(t), Value::Number(n)) = (timestamp_ms, value) {
                    card.chart.push(t, *n);
                }
            } else if let Some(chip) = self.chips.get(id) {
                let hidden = overview::hides_when_zero(&chip.metric)
                    && matches!(value, Value::Number(n) if *n == 0.0);
                chip.label.set_visible(!hidden);
                let text = value_text(&chip.metric, Some(value));
                set_text(
                    &chip.label,
                    &chip
                        .prefix
                        .as_ref()
                        .map_or(text.clone(), |p| format!("{p} {text}")),
                );
            } else if let Some(card) = self.sleepers.get(id).and_then(|main| self.cards.get(main)) {
                *card.asleep.borrow_mut() = matches!(value, Value::Text(t) if &**t == "suspended");
                card.show();
            } else if let Some(tile) = self.tiles.get(id) {
                set_text(&tile.value, &value_text(&tile.metric, Some(value)));
                if let (Some(level), Value::Number(n)) = (&tile.level, value) {
                    level.set_value(n.clamp(0.0, level.max_value()));
                }
                if let Value::Number(n) = value {
                    tile.colour(self.alert_for(&tile.metric), *n);
                }
            } else if let Some(tile) = self
                .tile_extras
                .get(id)
                .and_then(|main| self.tiles.get(main))
            {
                if let Value::Number(megahertz) = value {
                    set_text(&tile.extra, &gigahertz_text(*megahertz));
                }
            } else if let Some(detail) = self.details.get(id) {
                set_text(&detail.value, &value_text(&detail.metric, Some(value)));
                if let (Some(level), Value::Number(n)) = (&detail.level, value) {
                    level.set_value(n.clamp(0.0, level.max_value()));
                }
            }
        }
    }
}

/// How close a temperature is to its alert, as the top bar shows it
/// (ADR 0014): amber from [`WARNING_MARGIN`] degrees before the threshold,
/// red from the threshold on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heat {
    Normal,
    Warning,
    Critical,
}

/// Degrees before its alert at which a temperature turns amber.
const WARNING_MARGIN: f64 = 10.0;

fn heat(celsius: f64, threshold: Option<f64>) -> Heat {
    match threshold {
        Some(threshold) if celsius >= threshold => Heat::Critical,
        Some(threshold) if celsius >= threshold - WARNING_MARGIN => Heat::Warning,
        _ => Heat::Normal,
    }
}

impl Tile {
    /// Colours the value and its meter by how close it is to `threshold`.
    fn colour(&self, threshold: Option<f64>, value: f64) {
        let heat = heat(value, threshold);
        for (class, wanted) in [
            ("hwpulse-warning", Heat::Warning),
            ("hwpulse-critical", Heat::Critical),
        ] {
            let on = heat == wanted;
            if self.value.has_css_class(class) != on {
                let widgets: [&gtk::Widget; 2] = [
                    self.value.upcast_ref(),
                    self.level
                        .as_ref()
                        .map_or(self.value.upcast_ref(), |level| level.upcast_ref()),
                ];
                for widget in widgets {
                    if on {
                        widget.add_css_class(class);
                    } else {
                        widget.remove_css_class(class);
                    }
                }
            }
        }
    }
}

/// `cpu.thread.3.usage` for `cpu.thread.3.freq`.
fn thread_usage_id(id: &str) -> Option<String> {
    let number = id.strip_prefix("cpu.thread.")?.strip_suffix(".freq")?;
    Some(format!("cpu.thread.{number}.usage"))
}

/// A frequency always in GHz ("0.80 GHz"), so a column of them compares at
/// a glance.
fn gigahertz_text(megahertz: f64) -> String {
    format!("{:.2} GHz", megahertz / 1000.0)
}

impl Card {
    /// Shows the latest text, or "Asleep" for a sleeping GPU.
    fn show(&self) {
        if *self.asleep.borrow() {
            set_text(&self.value, tr("Asleep"));
        } else {
            set_text(&self.value, &self.text.borrow());
        }
    }
}

/// The device a chart belongs to, as `(key, heading)`: `("gpu.nvidia0",
/// "NVIDIA GPU")`, `("disk.nvme0n1", "SSD")`. Metrics of no device share
/// the empty key.
fn section_of(metric: &Metric, selected: &[&Metric]) -> (String, String) {
    let mut parts = metric.id.split('.');
    let (Some(group), Some(device)) = (parts.next(), parts.next()) else {
        return (String::new(), String::new());
    };
    let owned: Vec<Metric> = selected.iter().map(|m| (*m).clone()).collect();
    let title = match group {
        "gpu" | "disk" => overview::device_title(group, device, &overview::devices(&owned, group)),
        "battery" => tr("Battery").to_owned(),
        // The draw of the whole machine, next to the battery's.
        "power" => tr("Computer").to_owned(),
        _ => return (String::new(), String::new()),
    };
    (format!("{group}.{device}"), title)
}

fn build_detail(metric: &Metric) -> (adw::ActionRow, Detail) {
    // A long text (the health a drive reports) gives way in a narrow
    // window instead of pushing the row out of it.
    let value = gtk::Label::builder()
        .label("—")
        .css_classes(["numeric"])
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    // The label is a name, not markup: one may have an ampersand.
    let row = adw::ActionRow::builder()
        .title(metric.label.as_str())
        .use_markup(false)
        .build();
    row.add_suffix(&value);
    (
        row,
        Detail {
            metric: metric.clone(),
            value,
            level: None,
        },
    )
}

/// A row for the charge of a battery: its name, a meter and the
/// percentage, like the desktop's own power settings list them.
fn build_meter(metric: &Metric) -> (adw::ActionRow, Detail) {
    let row = adw::ActionRow::builder()
        .title(metric.label.as_str())
        .use_markup(false)
        .build();
    let level = meter();
    level.set_hexpand(false);
    level.set_width_request(220);
    // As wide as "100.0 %", so the meters of a list line up.
    let value = gtk::Label::builder()
        .label("—")
        .xalign(1.0)
        .width_chars(7)
        .css_classes(["numeric"])
        .build();
    let suffix = gtk::Box::builder()
        .spacing(12)
        .valign(gtk::Align::Center)
        .build();
    suffix.append(&level);
    suffix.append(&value);
    row.add_suffix(&suffix);
    (
        row,
        Detail {
            metric: metric.clone(),
            value,
            level: Some(level),
        },
    )
}

/// The details group for a metric (by first id segment, or the whole of a
/// key without dots), created on first use.
fn detail_group(
    groups: &mut Vec<(String, adw::PreferencesGroup)>,
    id: &str,
) -> adw::PreferencesGroup {
    let key = id.split('.').next().unwrap_or_default();
    if let Some((_, group)) = groups.iter().find(|(k, _)| k == key) {
        return group.clone();
    }
    let group = adw::PreferencesGroup::builder()
        .title(detail_title(key))
        .build();
    groups.push((key.to_owned(), group.clone()));
    group
}

/// Title of a group of detail rows, from the first id segment.
fn detail_title(group: &str) -> &'static str {
    match group {
        "battery" => tr("Battery"),
        "power" => tr("Chargers"),
        _ => tr("Details"),
    }
}

/// Avoids relayouts when the text did not change.
fn set_text(label: &gtk::Label, text: &str) {
    if label.label() != text {
        label.set_label(text);
    }
}

fn flow_box(max_per_line: u32, spacing: u32) -> gtk::FlowBox {
    gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .max_children_per_line(max_per_line)
        .column_spacing(spacing)
        .row_spacing(spacing)
        .build()
}

fn build_card(metric: &Metric) -> (gtk::Box, Card) {
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .css_classes(["card", "hwpulse-card"])
        .build();
    let inner = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(14)
        .margin_end(14)
        .build();
    let title = gtk::Label::builder()
        .label(metric.label.as_str())
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["dim-label", "caption-heading"])
        .build();
    let value = gtk::Label::builder()
        .label("—")
        .xalign(0.0)
        .css_classes(["title-2", "numeric"])
        .build();
    let chart = Chart::new(metric.unit, metric.tier);
    // The value under the pointer, next to the title: off the data.
    // The title keeps its width; the readout takes the rest of the line.
    let heading = gtk::Box::builder().spacing(8).build();
    heading.append(&title);
    heading.append(chart.readout());
    inner.append(&heading);
    inner.append(&value);
    inner.append(chart.widget());
    card.append(&inner);
    let slot = card.clone().upcast();
    (
        card,
        Card {
            metric: metric.clone(),
            slot,
            value,
            chart,
            text: RefCell::new("—".to_owned()),
            asleep: RefCell::new(false),
        },
    )
}

/// A 0–100 meter for a percentage (a battery's charge).
fn meter() -> gtk::LevelBar {
    gtk::LevelBar::builder()
        .min_value(0.0)
        .max_value(100.0)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .css_classes(["hwpulse-meter"])
        .build()
}

fn build_tile(metric: &Metric, name: &str) -> (gtk::Box, Tile) {
    let tile = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .css_classes(["card"])
        .build();
    let inner = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(8)
        .margin_end(8)
        .build();
    inner.append(
        &gtk::Label::builder()
            .label(name)
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build(),
    );
    let value = gtk::Label::builder()
        .label("—")
        .xalign(0.0)
        .css_classes(["heading", "numeric"])
        .build();
    inner.append(&value);
    // Bars only where the scale is obvious.
    let max = match metric.unit {
        Unit::Percent | Unit::Celsius => Some(100.0),
        _ => None,
    };
    let level = max.map(|max| {
        gtk::LevelBar::builder()
            .min_value(0.0)
            .max_value(max)
            .css_classes(["hwpulse-level"])
            .build()
    });
    if let Some(level) = &level {
        inner.append(level);
    }
    let extra = gtk::Label::builder()
        .label("—")
        .xalign(0.0)
        .visible(false)
        .css_classes(["caption", "numeric", "dim-label"])
        .build();
    inner.append(&extra);
    tile.append(&inner);
    (
        tile,
        Tile {
            metric: metric.clone(),
            value,
            level,
            extra,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metric(id: &str, unit: Unit, category: Category) -> Metric {
        Metric {
            id: id.into(),
            label: id.into(),
            unit,
            category: Some(category),
            tier: hwpulse_core::Tier::Fast,
        }
    }

    #[test]
    fn temperatures_turn_amber_then_red_by_their_alert() {
        assert_eq!(heat(84.0, Some(95.0)), Heat::Normal);
        assert_eq!(heat(85.0, Some(95.0)), Heat::Warning);
        assert_eq!(heat(94.9, Some(95.0)), Heat::Warning);
        assert_eq!(heat(95.0, Some(95.0)), Heat::Critical);
        // A rule that is off colours nothing.
        assert_eq!(heat(105.0, None), Heat::Normal);
    }

    #[test]
    fn layouts() {
        let usage = metric("cpu.usage", Unit::Percent, Category::Cpu);
        assert!(matches!(layout(&usage, false), Layout::Card));
        let thread = metric("cpu.thread.3.usage", Unit::Percent, Category::Cpu);
        assert!(
            matches!(layout(&thread, false), Layout::Tile { ref group, ref name } if group == "Threads" && name == "Thread 3")
        );
        // Its frequency goes in that same tile.
        assert_eq!(
            thread_usage_id("cpu.thread.3.freq").as_deref(),
            Some("cpu.thread.3.usage")
        );
        assert_eq!(thread_usage_id("cpu.thread.3.usage"), None);
        assert_eq!(thread_usage_id("cpu.freq"), None);
        assert_eq!(gigahertz_text(800.0), "0.80 GHz");
        assert_eq!(gigahertz_text(4340.0), "4.34 GHz");
        // What the cores draw is listed, not charted a second time.
        let cores = metric("cpu.power_cores", Unit::Watts, Category::Cpu);
        assert!(matches!(layout(&cores, false), Layout::Detail));
        let package = metric("cpu.power", Unit::Watts, Category::Cpu);
        assert!(matches!(layout(&package, false), Layout::Card));
        let total = metric("memory.total", Unit::Bytes, Category::Memory);
        assert!(matches!(layout(&total, false), Layout::Detail));
        // The charge of a battery is a row with a meter, not a chart; what
        // it draws while discharging is still charted.
        let charge = metric("battery.bat0.percent", Unit::Percent, Category::Power);
        assert!(matches!(layout(&charge, false), Layout::Meter));
        let rate = metric("battery.bat0.rate", Unit::Watts, Category::Power);
        assert!(matches!(layout(&rate, false), Layout::Card));
        let health = metric("battery.bat0.health", Unit::Percent, Category::Power);
        assert!(matches!(layout(&health, false), Layout::Detail));
        let state = metric("battery.bat0.state", Unit::None, Category::Power);
        assert!(matches!(layout(&state, false), Layout::Detail));
        let limit = metric("gpu.nvidia0.power_limit", Unit::Watts, Category::Gpu);
        assert!(matches!(layout(&limit, false), Layout::Detail));
        let wear = metric(
            "disk.nvme0n1.smart.percent_used",
            Unit::Percent,
            Category::Storage,
        );
        assert!(matches!(layout(&wear, false), Layout::Detail));
        let read = metric("disk.nvme0n1.read", Unit::BytesPerSecond, Category::Storage);
        assert!(matches!(layout(&read, false), Layout::Card));
    }

    #[test]
    fn charts_are_grouped_by_device() {
        let gpu = metric("gpu.nvidia0.temp", Unit::Celsius, Category::Gpu);
        let igpu = metric("gpu.intel0.busy", Unit::Percent, Category::Gpu);
        let usage = metric("cpu.usage", Unit::Percent, Category::Cpu);
        let selected = [&gpu, &igpu, &usage];
        assert_eq!(
            section_of(&gpu, &selected),
            ("gpu.nvidia0".into(), "NVIDIA GPU".into())
        );
        assert_eq!(section_of(&igpu, &selected).1, "Intel iGPU");
        // A value of no device has no section of its own.
        assert_eq!(
            section_of(&usage, &selected),
            (String::new(), String::new())
        );
    }

    #[test]
    fn disks_show_what_they_are() {
        assert_eq!(disk_icon("nvme0n1"), "hwpulse-ssd-symbolic");
        assert_eq!(disk_icon("sda"), "drive-harddisk-symbolic");
        let storage = PageKind::Category(Category::Storage);
        let nvme = [metric(
            "disk.nvme0n1.temp",
            Unit::Celsius,
            Category::Storage,
        )];
        assert_eq!(storage.sidebar_icon(&nvme), "hwpulse-ssd-symbolic");
        assert_eq!(storage.sidebar_icon(&[]), "drive-harddisk-symbolic");
        let cpu = PageKind::Category(Category::Cpu);
        assert_eq!(cpu.sidebar_icon(&nvme), cpu.icon());
    }

    #[test]
    fn sidebar_lists_only_present_categories() {
        let metrics = vec![metric("cpu.usage", Unit::Percent, Category::Cpu)];
        let pages = PageKind::available(&metrics);
        assert_eq!(
            pages,
            [
                (PageKind::Overview, "Overview"),
                (PageKind::Category(Category::Cpu), "Processor"),
            ]
        );
    }
}
