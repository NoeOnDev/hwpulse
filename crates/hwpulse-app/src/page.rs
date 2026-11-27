// SPDX-License-Identifier: GPL-3.0-or-later

//! One page of the app: the metrics of a category laid out as chart cards,
//! compact tiles (per thread / per core) and a details list.

use std::collections::HashMap;

use adw::prelude::*;
use hwpulse_core::{Category, Unit, Value, pattern_matches};

use crate::chart::Chart;
use crate::client::{Metric, Values};
use crate::format::value_text;

/// Pages listed in the sidebar, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum PageKind {
    Overview,
    Category(Category),
    /// The process list (not built from metrics).
    Processes,
}

impl PageKind {
    /// Parses a [`PageKind::slug`] (`--page` on the command line).
    pub(crate) fn from_slug(name: &str) -> Option<Self> {
        match name {
            "resumen" => Some(PageKind::Overview),
            "procesos" => Some(PageKind::Processes),
            _ => Category::from_wire(name).map(PageKind::Category),
        }
    }

    /// ASCII name for file names and `--page` (`cpu`, `resumen`).
    pub(crate) fn slug(self) -> &'static str {
        match self {
            PageKind::Overview => "resumen",
            PageKind::Category(category) => category.as_str(),
            PageKind::Processes => "procesos",
        }
    }
}

const CATEGORIES: [(Category, &str); 13] = [
    (Category::Cpu, "Procesador"),
    (Category::Memory, "Memoria"),
    (Category::Gpu, "Gráficos"),
    (Category::Storage, "Almacenamiento"),
    (Category::Sensors, "Sensores"),
    (Category::Power, "Energía"),
    (Category::Network, "Red"),
    (Category::Audio, "Audio"),
    (Category::Displays, "Pantallas"),
    (Category::Peripherals, "Periféricos"),
    (Category::Devices, "Dispositivos"),
    (Category::System, "Sistema"),
    (Category::HwPulse, "HwPulse"),
];

/// Metrics charted on the overview page.
const OVERVIEW: [&str; 15] = [
    "cpu.usage",
    "cpu.package.temp",
    "cpu.freq",
    "cpu.power",
    "memory.usage",
    "gpu.*.usage",
    "gpu.*.busy",
    "gpu.*.temp",
    "gpu.*.power",
    "disk.*.temp",
    "disk.*.read",
    "disk.*.write",
    "hwmon.*.fan*",
    "battery.*.percent",
    "peripheral.*.battery",
];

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
        let mut pages = vec![(PageKind::Overview, "Resumen")];
        for (category, title) in CATEGORIES {
            if category == Category::HwPulse {
                // Processes go before HwPulse's own page, always present.
                pages.push((PageKind::Processes, "Procesos"));
            }
            if metrics.iter().any(|m| m.category == Some(category)) {
                pages.push((PageKind::Category(category), title));
            }
        }
        pages
    }

    fn select(self, metrics: &[Metric]) -> Vec<&Metric> {
        match self {
            PageKind::Overview => {
                let mut selected: Vec<&Metric> = Vec::new();
                for pattern in OVERVIEW {
                    for metric in metrics {
                        if pattern_matches(pattern, &metric.id)
                            && !selected.iter().any(|m| m.id == metric.id)
                        {
                            selected.push(metric);
                        }
                    }
                }
                selected
            }
            PageKind::Category(category) => metrics
                .iter()
                .filter(|m| m.category == Some(category))
                .collect(),
            PageKind::Processes => Vec::new(),
        }
    }
}

/// How a metric is shown.
enum Layout {
    Card,
    Tile { group: String, name: String },
    Detail,
}

fn layout(metric: &Metric, overview: bool) -> Layout {
    let segments: Vec<&str> = metric.id.split('.').collect();
    let field = segments.last().copied().unwrap_or_default();
    // cpu.thread.3.usage, cpu.core.2.temp, cpu.ccd.1.temp → compact tiles.
    if !overview && let [_, kind @ ("thread" | "core" | "ccd"), number, _] = segments.as_slice() {
        let (noun, of) = match *kind {
            "thread" => ("Hilo", "por hilo"),
            "ccd" => ("CCD", "por CCD"),
            _ => ("Núcleo", "por núcleo"),
        };
        let what = match field {
            "usage" => "Uso",
            "freq" => "Frecuencia",
            "temp" => "Temperatura",
            other => other,
        };
        return Layout::Tile {
            group: format!("{what} {of}"),
            name: format!("{noun} {number}"),
        };
    }
    // Inventories and slowly-changing health data read better as a list.
    let listed = metric.id.contains(".smart.")
        // Peripheral settings (DPI, backlight…) rarely change; batteries are charted.
        || (metric.category == Some(Category::Peripherals) && !metric.id.ends_with(".battery"))
        || matches!(
            metric.category,
            Some(Category::Audio | Category::Displays | Category::Devices | Category::System)
        );
    if listed {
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
    if chartable && !STATIC_FIELDS.contains(&field) {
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
}

struct Tile {
    metric: Metric,
    value: gtk::Label,
    level: Option<gtk::LevelBar>,
}

struct Detail {
    metric: Metric,
    value: gtk::Label,
}

/// A built page and the widgets to update.
pub(crate) struct Page {
    root: gtk::ScrolledWindow,
    content: gtk::Box,
    ids: Vec<String>,
    cards: HashMap<String, Card>,
    tiles: HashMap<String, Tile>,
    details: HashMap<String, Detail>,
    /// "Iniciar" buttons of the SMART self-test rows, by drive name.
    self_tests: Vec<(String, gtk::Button)>,
}

impl Page {
    pub(crate) fn build(kind: PageKind, metrics: &[Metric]) -> Self {
        let overview = kind == PageKind::Overview;
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(24)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(24)
            .margin_end(24)
            .build();

        let cards_box = flow_box(3, 12);
        content.append(&cards_box);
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
            details: HashMap::new(),
            self_tests: Vec::new(),
        };

        let mut tile_groups: Vec<(String, gtk::FlowBox)> = Vec::new();
        // Detail rows grouped by the first id segment (system.*, firmware.*…).
        let mut detail_groups: Vec<(String, adw::PreferencesGroup)> = Vec::new();
        for metric in kind.select(metrics) {
            page.ids.push(metric.id.clone());
            match layout(metric, overview) {
                Layout::Card => {
                    let (widget, mut card) = build_card(metric);
                    cards_box.insert(&widget, -1);
                    if let Some(slot) = widget.parent() {
                        slot.set_visible(false);
                        card.slot = slot;
                    }
                    page.cards.insert(metric.id.clone(), card);
                }
                Layout::Tile { group, name } => {
                    let flow =
                        if let Some((_, flow)) = tile_groups.iter().find(|(g, _)| *g == group) {
                            flow.clone()
                        } else {
                            let flow = flow_box(12, 6);
                            tile_groups.push((group, flow.clone()));
                            flow
                        };
                    let (widget, tile) = build_tile(metric, &name);
                    flow.insert(&widget, -1);
                    page.tiles.insert(metric.id.clone(), tile);
                }
                Layout::Detail => {
                    let (row, detail) = build_detail(metric);
                    if let Some(disk) = self_test_disk(&metric.id) {
                        let button = gtk::Button::builder()
                            .label("Iniciar")
                            .tooltip_text(
                                "Autoprueba corta: unos minutos, sin afectar a los datos. \
                                 Pide la contraseña de administrador.",
                            )
                            .valign(gtk::Align::Center)
                            .build();
                        row.add_suffix(&button);
                        page.self_tests.push((disk.to_owned(), button));
                    }
                    detail_group(&mut detail_groups, &metric.id).add(&row);
                    page.details.insert(metric.id.clone(), detail);
                }
            }
        }

        for (group, flow) in tile_groups {
            content.append(
                &gtk::Label::builder()
                    .label(group)
                    .xalign(0.0)
                    .css_classes(["heading"])
                    .build(),
            );
            content.append(&flow);
        }
        for (_, group) in &detail_groups {
            content.append(group);
        }
        if page.ids.is_empty() {
            content.append(
                &adw::StatusPage::builder()
                    .title("Sin datos")
                    .description("Este equipo no ofrece métricas de esta categoría.")
                    .build(),
            );
        }
        page
    }

    pub(crate) fn widget(&self) -> &gtk::ScrolledWindow {
        &self.root
    }

    /// Every metric shown on the page.
    pub(crate) fn ids(&self) -> &[String] {
        &self.ids
    }

    /// Adds a section at the top of the page.
    pub(crate) fn prepend(&self, widget: &impl IsA<gtk::Widget>) {
        self.content.prepend(widget);
    }

    /// The self-test buttons, by drive name (`nvme0n1`).
    pub(crate) fn self_test_buttons(&self) -> &[(String, gtk::Button)] {
        &self.self_tests
    }

    /// Whether the page shows changing data (charts or tiles). A page of
    /// details only (Sistema, Dispositivos…) has no refresh rate to show
    /// and no history to export.
    pub(crate) fn is_live(&self) -> bool {
        !self.cards.is_empty() || !self.tiles.is_empty()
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
                set_text(&card.value, &value_text(&card.metric, Some(value)));
                if let (Some(t), Value::Number(n)) = (timestamp_ms, value) {
                    card.chart.push(t, *n);
                }
            } else if let Some(tile) = self.tiles.get(id) {
                set_text(&tile.value, &value_text(&tile.metric, Some(value)));
                if let (Some(level), Value::Number(n)) = (&tile.level, value) {
                    level.set_value(n.clamp(0.0, level.max_value()));
                }
            } else if let Some(detail) = self.details.get(id) {
                set_text(&detail.value, &value_text(&detail.metric, Some(value)));
                // No second test while one runs.
                if let (Some(disk), Value::Text(text)) = (self_test_disk(id), value)
                    && let Some((_, button)) = self.self_tests.iter().find(|(d, _)| d == disk)
                {
                    button.set_sensitive(!text.starts_with("En curso"));
                }
            }
        }
    }
}

/// `nvme0n1` for `disk.nvme0n1.smart.selftest`.
fn self_test_disk(id: &str) -> Option<&str> {
    id.strip_prefix("disk.")?.strip_suffix(".smart.selftest")
}

fn build_detail(metric: &Metric) -> (adw::ActionRow, Detail) {
    let value = gtk::Label::builder()
        .label("—")
        .css_classes(["numeric"])
        .build();
    let row = adw::ActionRow::builder()
        .title(metric.label.as_str())
        .build();
    row.add_suffix(&value);
    (
        row,
        Detail {
            metric: metric.clone(),
            value,
        },
    )
}

/// The details group for a metric (by first id segment), created on first use.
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
        "system" => "Equipo",
        "firmware" => "Firmware",
        "devices" => "Dispositivos",
        "audio" => "Audio",
        "display" => "Pantallas",
        "bluetooth" => "Bluetooth",
        "peripheral" => "Ajustes de los periféricos",
        _ => "Detalles",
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
    inner.append(&title);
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
        },
    )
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
        .margin_start(10)
        .margin_end(10)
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
            .build()
    });
    if let Some(level) = &level {
        inner.append(level);
    }
    tile.append(&inner);
    (
        tile,
        Tile {
            metric: metric.clone(),
            value,
            level,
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
    fn layouts() {
        let usage = metric("cpu.usage", Unit::Percent, Category::Cpu);
        assert!(matches!(layout(&usage, false), Layout::Card));
        let thread = metric("cpu.thread.3.usage", Unit::Percent, Category::Cpu);
        assert!(
            matches!(layout(&thread, false), Layout::Tile { ref group, ref name } if group == "Uso por hilo" && name == "Hilo 3")
        );
        let total = metric("memory.total", Unit::Bytes, Category::Memory);
        assert!(matches!(layout(&total, false), Layout::Detail));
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
        let volume = metric("audio.output.speaker", Unit::Percent, Category::Audio);
        assert!(matches!(layout(&volume, false), Layout::Detail));
        let download = metric("net.eno1.rx", Unit::BytesPerSecond, Category::Network);
        assert!(matches!(layout(&download, false), Layout::Card));
    }

    #[test]
    fn overview_follows_its_pattern_order() {
        let metrics = vec![
            metric("memory.usage", Unit::Percent, Category::Memory),
            metric("cpu.package.temp", Unit::Celsius, Category::Cpu),
            metric("cpu.usage", Unit::Percent, Category::Cpu),
            metric("cpu.thread.0.usage", Unit::Percent, Category::Cpu),
        ];
        let ids: Vec<&str> = PageKind::Overview
            .select(&metrics)
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(ids, ["cpu.usage", "cpu.package.temp", "memory.usage"]);
    }

    #[test]
    fn sidebar_lists_only_present_categories() {
        let metrics = vec![metric("cpu.usage", Unit::Percent, Category::Cpu)];
        let pages = PageKind::available(&metrics);
        assert_eq!(
            pages,
            [
                (PageKind::Overview, "Resumen"),
                (PageKind::Category(Category::Cpu), "Procesador"),
                // The process list does not depend on metrics.
                (PageKind::Processes, "Procesos")
            ]
        );
    }
}
