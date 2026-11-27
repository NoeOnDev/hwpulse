// SPDX-License-Identifier: GPL-3.0-or-later

//! The Processes page (ADR 0012): the busiest processes, refreshed every
//! 2 s while the page is on screen, with a search box, columns that sort
//! when their heading is clicked, the icon of the application each
//! process belongs to, and the switch for the system processes' disk I/O.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use hwpulse_core::Unit;
use hwpulse_proto::ProcessInfo;

use crate::client::Client;

/// Refresh interval of the list.
pub(crate) const INTERVAL: Duration = Duration::from_secs(2);
/// Rows shown.
const ROWS: usize = 40;
/// Grid columns after the icon, with their heading.
const COLUMNS: [&str; 8] = [
    "Proceso",
    "Usuario",
    "CPU",
    "Memoria",
    "Lectura",
    "Escritura",
    "GPU",
    "VRAM",
];
/// Column sorted by default (CPU).
const DEFAULT_SORT: usize = 2;
/// Icon of processes that belong to no installed application.
const GENERIC_ICON: &str = "application-x-executable-symbolic";

/// What a column sorts by.
fn sort_key(column: usize, p: &ProcessInfo) -> Key {
    match column {
        0 => Key::Text(p.1.to_lowercase()),
        1 => Key::Text(p.2.to_lowercase()),
        3 => Key::Number(p.4 as f64),
        4 => Key::Number(p.5.max(0.0)),
        5 => Key::Number(p.6.max(0.0)),
        6 => Key::Number(p.7.max(0.0)),
        7 => Key::Number(p.8 as f64),
        _ => Key::Number(p.3),
    }
}

#[derive(Debug)]
enum Key {
    Number(f64),
    Text(String),
}

impl Key {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (Key::Number(a), Key::Number(b)) => a.total_cmp(b),
            (Key::Text(a), Key::Text(b)) => a.cmp(b),
            _ => std::cmp::Ordering::Equal,
        }
    }
}

/// Whether a process matches the search: its name, user or PID.
fn matches_query(p: &ProcessInfo, query: &str) -> bool {
    query.is_empty()
        || p.1.to_lowercase().contains(query)
        || p.2.to_lowercase().contains(query)
        || p.0.to_string().starts_with(query)
}

/// The names a process of an application may run under: the executable,
/// the desktop id (`org.gnome.Nautilus` → `nautilus`) and its first word
/// (`brave-browser` → `brave`), all in lower case.
fn app_keys(executable: &str, desktop_id: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let exe = executable
        .rsplit('/')
        .next()
        .unwrap_or(executable)
        .to_lowercase();
    keys.push(exe);
    let id = desktop_id.trim_end_matches(".desktop").to_lowercase();
    let last = id.rsplit('.').next().unwrap_or(&id).to_owned();
    if let Some((first, _)) = last.split_once('-') {
        keys.push(first.to_owned());
    }
    keys.push(last);
    keys.retain(|k| !k.is_empty());
    keys
}

/// Icons of the installed applications by the names their processes use.
fn app_icons() -> HashMap<String, gio::Icon> {
    let mut icons = HashMap::new();
    for info in gio::AppInfo::all() {
        let Some(icon) = info.icon() else { continue };
        let executable = info
            .executable()
            .map_or_else(String::new, |path| path.to_string_lossy().into_owned());
        let id = info.id().map_or_else(String::new, |s| s.to_string());
        for key in app_keys(&executable, &id) {
            // The first application to claim a name keeps it.
            icons.entry(key).or_insert_with(|| icon.clone());
        }
    }
    icons
}

pub(crate) struct ProcessesView {
    root: gtk::ScrolledWindow,
    icons: Vec<gtk::Image>,
    cells: Vec<[gtk::Label; 8]>,
    headings: Vec<gtk::Button>,
    search: gtk::SearchEntry,
    system: adw::SwitchRow,
    /// Set while the switch is changed by code, not by the user.
    quiet: Cell<bool>,
    sort_column: Cell<usize>,
    descending: Cell<bool>,
    last: RefCell<Vec<ProcessInfo>>,
    /// Built on first use: listing the applications takes a few ms.
    app_icons: OnceCell<HashMap<String, gio::Icon>>,
    client: Client,
    toasts: adw::ToastOverlay,
}

impl ProcessesView {
    pub(crate) fn new(client: Client, toasts: adw::ToastOverlay) -> Rc<Self> {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(24)
            .margin_end(24)
            .build();

        let options = adw::PreferencesGroup::new();
        let system = adw::SwitchRow::builder()
            .title("E/S de disco de los procesos del sistema")
            .subtitle("Pide la contraseña de administrador una vez")
            .sensitive(false)
            .build();
        options.add(&system);
        content.append(&options);

        let search = gtk::SearchEntry::builder()
            .placeholder_text("Buscar por nombre, usuario o PID")
            .build();
        content.append(&search);

        let grid = gtk::Grid::builder()
            .column_spacing(18)
            .row_spacing(6)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        let mut headings = Vec::with_capacity(COLUMNS.len());
        for (column, title) in (1..).zip(COLUMNS) {
            let label = gtk::Label::builder()
                .label(title)
                .xalign(if column < 3 { 0.0 } else { 1.0 })
                .css_classes(["heading"])
                .build();
            let button = gtk::Button::builder()
                .child(&label)
                .css_classes(["flat", "hwpulse-column"])
                .tooltip_text("Ordenar por esta columna")
                .build();
            grid.attach(&button, column, 0, 1, 1);
            headings.push(button);
        }
        let mut icons = Vec::with_capacity(ROWS);
        let mut cells = Vec::with_capacity(ROWS);
        for row in 1..=i32::try_from(ROWS).unwrap_or(40) {
            let icon = gtk::Image::builder().pixel_size(16).build();
            grid.attach(&icon, 0, row, 1, 1);
            icons.push(icon);
            let labels: [gtk::Label; 8] = std::array::from_fn(|column| {
                let label = gtk::Label::builder()
                    .xalign(if column < 2 { 0.0 } else { 1.0 })
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["numeric"])
                    .margin_start(if column < 2 { 10 } else { 0 })
                    .margin_end(if column < 2 { 0 } else { 10 })
                    .build();
                if column == 0 {
                    label.set_hexpand(true);
                    label.set_max_width_chars(28);
                }
                label
            });
            for (column, label) in (1..).zip(&labels) {
                grid.attach(label, column, row, 1, 1);
            }
            cells.push(labels);
        }
        let card = gtk::Frame::builder()
            .css_classes(["card"])
            .child(&grid)
            .build();
        content.append(&card);

        let root = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(
                &adw::Clamp::builder()
                    .maximum_size(1200)
                    .child(&content)
                    .build(),
            )
            .build();
        let view = Rc::new(Self {
            root,
            icons,
            cells,
            headings,
            search,
            system,
            quiet: Cell::new(false),
            sort_column: Cell::new(DEFAULT_SORT),
            descending: Cell::new(true),
            last: RefCell::new(Vec::new()),
            app_icons: OnceCell::new(),
            client,
            toasts,
        });
        view.connect();
        view.update_headings();
        view
    }

    pub(crate) fn widget(&self) -> &gtk::ScrolledWindow {
        &self.root
    }

    fn connect(self: &Rc<Self>) {
        for (column, button) in self.headings.iter().enumerate() {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(view) = weak.upgrade() {
                    view.sort_by(column);
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |_| {
            if let Some(view) = weak.upgrade() {
                view.render();
            }
        });
        let weak = Rc::downgrade(self);
        self.system.connect_active_notify(move |row| {
            let Some(view) = weak.upgrade() else { return };
            if view.quiet.get() {
                return;
            }
            glib::spawn_future_local(view.set_system(row.is_active()));
        });
    }

    /// The same column again reverses the order; a new one starts with
    /// the largest values first (or A to Z for names and users).
    fn sort_by(&self, column: usize) {
        if self.sort_column.get() == column {
            self.descending.set(!self.descending.get());
        } else {
            self.sort_column.set(column);
            self.descending.set(column >= 2);
        }
        self.update_headings();
        self.render();
    }

    /// An arrow on the sorted column's heading.
    fn update_headings(&self) {
        for (column, button) in self.headings.iter().enumerate() {
            let Some(label) = button.child().and_downcast::<gtk::Label>() else {
                continue;
            };
            let arrow = match (column == self.sort_column.get(), self.descending.get()) {
                (false, _) => "",
                (true, true) => " ↓",
                (true, false) => " ↑",
            };
            label.set_label(&format!("{}{arrow}", COLUMNS[column]));
        }
    }

    /// Reads whether the option exists and is on.
    pub(crate) async fn load_system_state(&self) {
        let state = self.client.root_processes().await;
        self.quiet.set(true);
        if let Ok((true, enabled)) = state {
            self.system.set_sensitive(true);
            self.system.set_active(enabled);
        } else {
            self.system.set_sensitive(false);
            self.system
                .set_subtitle("Necesita el servicio con privilegios de HwPulse (paquete .deb)");
        }
        self.quiet.set(false);
    }

    async fn set_system(self: Rc<Self>, enabled: bool) {
        self.system.set_sensitive(false);
        let result = self.client.set_root_processes(enabled).await;
        self.system.set_sensitive(true);
        match result {
            Ok(()) if enabled => self.toasts.add_toast(adw::Toast::new(
                "Activado: la E/S de los procesos del sistema aparece en unos segundos",
            )),
            Ok(()) => {}
            Err(error) => {
                let text = error.to_string();
                glib::g_warning!("hwpulse", "system processes option not changed: {text}");
                self.quiet.set(true);
                self.system.set_active(!enabled);
                self.quiet.set(false);
                self.toasts
                    .add_toast(adw::Toast::new(if text.contains("AccessDenied") {
                        "No se activó: no se dio la contraseña"
                    } else {
                        "No se pudo cambiar la opción"
                    }));
            }
        }
    }

    /// Asks the daemon for the list and shows it.
    pub(crate) async fn refresh(&self) {
        match self.client.processes().await {
            Ok(list) => {
                *self.last.borrow_mut() = list;
                self.render();
            }
            Err(error) => glib::g_warning!("hwpulse", "cannot read processes: {error}"),
        }
    }

    fn icon_for(&self, name: &str) -> Option<gio::Icon> {
        self.app_icons
            .get_or_init(app_icons)
            .get(&name.to_lowercase())
            .cloned()
    }

    /// Filters and sorts the last list and fills the rows.
    fn render(&self) {
        let query = self.search.text().trim().to_lowercase();
        let column = self.sort_column.get();
        let mut list: Vec<ProcessInfo> = self
            .last
            .borrow()
            .iter()
            .filter(|p| matches_query(p, &query))
            .cloned()
            .collect();
        list.sort_by(|a, b| {
            let order = sort_key(column, a).cmp(&sort_key(column, b));
            if self.descending.get() {
                order.reverse()
            } else {
                order
            }
        });
        for (index, labels) in self.cells.iter().enumerate() {
            let icon = &self.icons[index];
            let Some((pid, name, user, cpu, rss, read, write, gpu, vram)) = list.get(index) else {
                icon.set_visible(false);
                for label in labels {
                    label.set_visible(false);
                }
                continue;
            };
            // Dimmed when generic, so the applications stand out.
            if let Some(gicon) = self.icon_for(name) {
                icon.set_from_gicon(&gicon);
                icon.remove_css_class("dim-label");
            } else {
                icon.set_icon_name(Some(GENERIC_ICON));
                icon.add_css_class("dim-label");
            }
            icon.set_visible(true);
            let rate = |bps: f64| {
                if bps < 0.0 {
                    "—".to_owned()
                } else {
                    Unit::BytesPerSecond.format(bps)
                }
            };
            let texts = [
                name.clone(),
                user.clone(),
                format!("{cpu:.1} %"),
                Unit::Bytes.format(*rss as f64),
                rate(*read),
                rate(*write),
                if *gpu < 0.0 {
                    "—".to_owned()
                } else {
                    format!("{gpu:.0} %")
                },
                if *vram == 0 {
                    "—".to_owned()
                } else {
                    Unit::Bytes.format(*vram as f64)
                },
            ];
            for (label, text) in labels.iter().zip(texts) {
                label.set_visible(true);
                if label.label() != text {
                    label.set_label(&text);
                }
            }
            labels[0].set_tooltip_text(Some(&format!("{name} (PID {pid})")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, name: &str, user: &str, cpu: f64) -> ProcessInfo {
        (pid, name.into(), user.into(), cpu, 0, -1.0, -1.0, -1.0, 0)
    }

    #[test]
    fn search_by_name_user_or_pid() {
        let p = process(4242, "Brave", "noe", 1.0);
        assert!(matches_query(&p, ""));
        assert!(matches_query(&p, "bra"));
        assert!(matches_query(&p, "noe"));
        assert!(matches_query(&p, "42"));
        assert!(!matches_query(&p, "firefox"));
        assert!(!matches_query(&p, "24"));
    }

    #[test]
    fn columns_sort_by_their_value() {
        let a = process(1, "beta", "root", 5.0);
        let b = process(2, "Alpha", "noe", 9.0);
        assert_eq!(
            sort_key(2, &a).cmp(&sort_key(2, &b)),
            std::cmp::Ordering::Less
        );
        // Names ignore case.
        assert_eq!(
            sort_key(0, &b).cmp(&sort_key(0, &a)),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            sort_key(1, &b).cmp(&sort_key(1, &a)),
            std::cmp::Ordering::Less
        );
    }

    #[test]
    fn application_names() {
        assert_eq!(
            app_keys("/usr/bin/brave-browser-stable", "brave-browser.desktop"),
            ["brave-browser-stable", "brave", "brave-browser"]
        );
        assert_eq!(
            app_keys("nautilus", "org.gnome.Nautilus.desktop"),
            ["nautilus", "nautilus"]
        );
    }
}
