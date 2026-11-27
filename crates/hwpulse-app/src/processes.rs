// SPDX-License-Identifier: GPL-3.0-or-later

//! The Processes page (ADR 0012): the busiest processes by CPU, memory,
//! disk or GPU, refreshed every 2 s while the page is on screen, and the
//! switch for the system processes' disk I/O.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use hwpulse_core::Unit;
use hwpulse_proto::ProcessInfo;

use crate::client::Client;

/// Refresh interval of the list.
pub(crate) const INTERVAL: Duration = Duration::from_secs(2);
/// Rows shown.
const ROWS: usize = 40;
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
const SORTS: [&str; 4] = ["CPU", "Memoria", "Disco", "GPU"];

pub(crate) struct ProcessesView {
    root: gtk::ScrolledWindow,
    cells: Vec<[gtk::Label; 8]>,
    sort: gtk::DropDown,
    system: adw::SwitchRow,
    /// Set while the switch is changed by code, not by the user.
    quiet: Cell<bool>,
    last: RefCell<Vec<ProcessInfo>>,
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
        let sort = gtk::DropDown::from_strings(&SORTS);
        sort.set_valign(gtk::Align::Center);
        let sort_row = adw::ActionRow::builder().title("Ordenar por").build();
        sort_row.add_suffix(&sort);
        options.add(&system);
        options.add(&sort_row);
        content.append(&options);

        let grid = gtk::Grid::builder()
            .column_spacing(18)
            .row_spacing(6)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        for (column, title) in (0..).zip(COLUMNS) {
            let label = gtk::Label::builder()
                .label(title)
                .xalign(if column < 2 { 0.0 } else { 1.0 })
                .css_classes(["heading"])
                .build();
            grid.attach(&label, column, 0, 1, 1);
        }
        let mut cells = Vec::with_capacity(ROWS);
        for row in 1..=i32::try_from(ROWS).unwrap_or(40) {
            let labels: [gtk::Label; 8] = std::array::from_fn(|column| {
                let label = gtk::Label::builder()
                    .xalign(if column < 2 { 0.0 } else { 1.0 })
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["numeric"])
                    .build();
                if column == 0 {
                    label.set_hexpand(true);
                    label.set_max_width_chars(28);
                }
                label
            });
            for (column, label) in (0..).zip(&labels) {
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
            cells,
            sort,
            system,
            quiet: Cell::new(false),
            last: RefCell::new(Vec::new()),
            client,
            toasts,
        });
        view.connect();
        view
    }

    pub(crate) fn widget(&self) -> &gtk::ScrolledWindow {
        &self.root
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.sort.connect_selected_notify(move |_| {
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

    /// Sorts the last list and fills the rows.
    fn render(&self) {
        let mut list = self.last.borrow().clone();
        let key: fn(&ProcessInfo) -> f64 = match self.sort.selected() {
            1 => |p: &ProcessInfo| p.4 as f64,
            2 => |p: &ProcessInfo| p.5.max(0.0) + p.6.max(0.0),
            3 => |p: &ProcessInfo| p.7.max(0.0) * 1e12 + p.8 as f64,
            _ => |p: &ProcessInfo| p.3,
        };
        list.sort_by(|a, b| key(b).total_cmp(&key(a)));
        for (index, labels) in self.cells.iter().enumerate() {
            let Some((pid, name, user, cpu, rss, read, write, gpu, vram)) = list.get(index) else {
                for label in labels {
                    label.set_visible(false);
                }
                continue;
            };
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
