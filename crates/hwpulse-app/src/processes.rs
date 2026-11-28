// SPDX-License-Identifier: GPL-3.0-or-later

//! The Processes page (ADR 0012): the busiest processes, refreshed every
//! 2 s while the page is on screen, with a search box, columns that sort
//! when their heading is clicked, the icon of the application each
//! process belongs to (ADR 0016), and the switch for the system processes'
//! disk I/O.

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

/// The first `rows` processes that match `query`, sorted by `column`. Each
/// key is made once (not twice per comparison), and only the rows shown
/// are put in order. Equal keys go by PID, so rows keep their place from
/// one refresh to the next.
fn top_rows<'a>(
    all: &'a [ProcessInfo],
    query: &str,
    column: usize,
    descending: bool,
    rows: usize,
) -> Vec<&'a ProcessInfo> {
    if rows == 0 {
        return Vec::new();
    }
    let order = |a: &(Key, &ProcessInfo), b: &(Key, &ProcessInfo)| {
        let order = a.0.cmp(&b.0);
        if descending { order.reverse() } else { order }.then_with(|| a.1.0.cmp(&b.1.0))
    };
    let mut list: Vec<(Key, &ProcessInfo)> = all
        .iter()
        .filter(|p| matches_query(p, query))
        .map(|p| (sort_key(column, p), p))
        .collect();
    if list.len() > rows {
        list.select_nth_unstable_by(rows - 1, order);
        list.truncate(rows);
    }
    list.sort_unstable_by(order);
    list.into_iter().map(|(_, p)| p).collect()
}

/// Whether a process matches the search: its name, user or PID.
fn matches_query(p: &ProcessInfo, query: &str) -> bool {
    query.is_empty()
        || p.1.to_lowercase().contains(query)
        || p.2.to_lowercase().contains(query)
        || p.0.to_string().starts_with(query)
}

/// The names a process of an application may run under, in lower case,
/// and whether each is only a guess: the executable and the desktop id
/// (`org.gnome.Nautilus` → `nautilus`) are its names; the first word of
/// the id (`brave-browser` → `brave`) is a guess.
fn app_keys(executable: &str, desktop_id: &str) -> Vec<(String, bool)> {
    let mut keys = Vec::new();
    let exe = executable
        .rsplit('/')
        .next()
        .unwrap_or(executable)
        .to_lowercase();
    keys.push((exe, false));
    let id = desktop_id.trim_end_matches(".desktop").to_lowercase();
    let last = id.rsplit('.').next().unwrap_or(&id).to_owned();
    if let Some((first, _)) = last.split_once('-') {
        keys.push((first.to_owned(), true));
    }
    keys.push((last, false));
    keys.retain(|(key, _)| !key.is_empty());
    keys
}

/// How good an application's claim to a process name is; the smallest
/// wins. A name beats a guess, and then the shortest desktop id: the
/// application itself (`brave-browser`) rather than one of its variants
/// (a web app installed from it, `brave-<id>-Default`).
type Claim = (bool, usize, String);

/// Icon of a well-known command-line tool, which no installed application
/// stands for: language runtimes, their build tools, databases, shells.
/// The `hwpulse-tool-*` icons ship with the app (see its `icons/`
/// directory and `CREDITS.md`); the terminal comes from the icon theme.
///
/// The name is the first word of the process's (`npm exec …` → `npm`),
/// and versioned binaries count (`python3.12`, `php8.4`, `php-fpm8.4`).
fn tool_icon(name: &str) -> Option<&'static str> {
    let name = name.split_whitespace().next()?.to_lowercase();
    // "python3.12" → "python", "php-fpm8.4" → "php-fpm".
    let base = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    Some(match base {
        "python" | "pip" | "ipython" | "uvicorn" | "gunicorn" => "hwpulse-tool-python-symbolic",
        "php" | "php-fpm" | "php-cgi" | "composer" => "hwpulse-tool-php-symbolic",
        "node" | "nodejs" | "npm" | "npx" | "yarn" | "pnpm" => "hwpulse-tool-node-symbolic",
        "go" | "gopls" | "gofmt" | "dlv" => "hwpulse-tool-go-symbolic",
        "java" | "javac" | "jshell" => "hwpulse-tool-java-symbolic",
        "cargo" | "rustc" | "rustup" | "rustfmt" | "rust-analyzer" | "clippy-driver" => {
            "hwpulse-tool-rust-symbolic"
        }
        "docker" | "dockerd" | "docker-proxy" | "docker-compose" => "hwpulse-tool-docker-symbolic",
        "mysql" | "mysqld" | "mysqld_safe" => "hwpulse-tool-mysql-symbolic",
        "mariadb" | "mariadbd" => "hwpulse-tool-mariadb-symbolic",
        "postgres" | "postmaster" | "psql" => "hwpulse-tool-postgresql-symbolic",
        "ffmpeg" | "ffprobe" | "ffplay" => "hwpulse-tool-ffmpeg-symbolic",
        "bash" | "zsh" | "sh" | "fish" | "dash" | "ksh" | "tmux" => "utilities-terminal-symbolic",
        _ => return None,
    })
}

/// What stands for a process in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown<'a, T> {
    /// An installed application, and how the process relates to it.
    App(&'a T, Belongs),
    /// A well-known tool, by the name of its icon.
    Tool(&'static str),
}

/// How a process relates to the application whose icon it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Belongs {
    /// It is the application: it runs under its name.
    Is,
    /// It runs under it: a helper process, or something started from it
    /// (a compiler in an editor's terminal). Its icon is dimmed.
    Under,
}

/// How far up its ancestors a process looks for an application.
const MAX_ANCESTORS: usize = 16;

/// The installed applications, by the ways a process is matched to one.
/// `T` is what is kept of each (its icon).
#[derive(Debug)]
struct AppTable<T> {
    /// Applications shown in the menus, by the names their processes use
    /// (see [`app_keys`]).
    shown: HashMap<String, (Claim, T)>,
    /// The same for the hidden ones (helpers, interpreters, services): a
    /// weaker hint than the process's own unit.
    hidden: HashMap<String, (Claim, T)>,
    /// Every application by its desktop file id, in lower case.
    by_id: HashMap<String, T>,
}

impl<T> Default for AppTable<T> {
    fn default() -> Self {
        Self {
            shown: HashMap::new(),
            hidden: HashMap::new(),
            by_id: HashMap::new(),
        }
    }
}

impl<T: Clone> AppTable<T> {
    fn add(&mut self, executable: &str, desktop_id: &str, shown: bool, value: &T) {
        let names = if shown {
            &mut self.shown
        } else {
            &mut self.hidden
        };
        let id = desktop_id.trim_end_matches(".desktop").to_lowercase();
        for (key, guess) in app_keys(executable, desktop_id) {
            let claim = (guess, id.len(), id.clone());
            // The best claim to a name keeps it, whatever the order the
            // applications are listed in.
            if names.get(&key).is_none_or(|(held, _)| claim < *held) {
                names.insert(key, (claim, value.clone()));
            }
        }
        if !id.is_empty() {
            self.by_id.entry(id).or_insert_with(|| value.clone());
        }
    }

    /// The application a systemd unit is named after: the daemon sends
    /// `org.gnome.Nautilus`, or `gnome-org.gnome.Nautilus` when the unit
    /// also names its launcher.
    fn by_unit(&self, unit_app: &str) -> Option<&T> {
        if unit_app.is_empty() {
            return None;
        }
        let unit_app = unit_app.to_lowercase();
        self.by_id.get(&unit_app).or_else(|| {
            let (_launcher, id) = unit_app.split_once('-')?;
            self.by_id.get(id)
        })
    }

    /// What says most about a process on its own, strongest first: it is
    /// named like an application of the menus (it *is* that application,
    /// even when started from another one's terminal); its systemd unit
    /// belongs to an application (its helper processes, and whatever is
    /// run from it, under any name); it is named like a hidden application.
    fn own<'a>(&'a self, name: &str, unit_app: &str) -> Option<(&'a T, Belongs)> {
        let name = name.to_lowercase();
        let named = |names: &'a HashMap<String, (Claim, T)>| {
            names.get(&name).map(|(_, app)| (app, Belongs::Is))
        };
        named(&self.shown)
            .or_else(|| self.by_unit(unit_app).map(|app| (app, Belongs::Under)))
            .or_else(|| named(&self.hidden))
    }

    /// What stands for process `pid`. What the process *is* comes before
    /// whose it is: an application of the menus by its name, then a
    /// well-known tool (`php` started by an editor is PHP), and only then
    /// the application it runs under.
    fn shown(&self, pid: u32, processes: &HashMap<u32, &ProcessInfo>) -> Option<Shown<'_, T>> {
        let process = processes.get(&pid)?;
        if let Some((_, app)) = self.shown.get(&process.1.to_lowercase()) {
            return Some(Shown::App(app, Belongs::Is));
        }
        tool_icon(&process.1).map(Shown::Tool).or_else(|| {
            self.resolve(pid, processes)
                .map(|(app, belongs)| Shown::App(app, belongs))
        })
    }

    /// The application of process `pid`: its own, or that of the closest
    /// ancestor in the same unit. That covers what the unit does not: the
    /// helpers of a browser started from a terminal tab, which have their
    /// own names and share the tab's unit.
    fn resolve(&self, pid: u32, processes: &HashMap<u32, &ProcessInfo>) -> Option<(&T, Belongs)> {
        let mut process = processes.get(&pid)?;
        for generation in 0..MAX_ANCESTORS {
            if let Some((app, belongs)) = self.own(&process.1, &process.10) {
                let belongs = if generation == 0 {
                    belongs
                } else {
                    Belongs::Under
                };
                return Some((app, belongs));
            }
            let parent = processes.get(&process.9)?;
            if parent.0 == process.0 || parent.10 != process.10 {
                return None;
            }
            process = parent;
        }
        None
    }
}

/// The installed applications that have an icon.
fn app_table() -> AppTable<gio::Icon> {
    let mut table = AppTable::default();
    for info in gio::AppInfo::all() {
        let Some(icon) = info.icon() else { continue };
        let executable = info
            .executable()
            .map_or_else(String::new, |path| path.to_string_lossy().into_owned());
        let id = info.id().map_or_else(String::new, |s| s.to_string());
        table.add(&executable, &id, info.should_show(), &icon);
    }
    table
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
    apps: OnceCell<AppTable<gio::Icon>>,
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
            apps: OnceCell::new(),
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

    /// Filters and sorts the last list and fills the rows.
    fn render(&self) {
        let query = self.search.text().trim().to_lowercase();
        let column = self.sort_column.get();
        let all = self.last.borrow();
        // Every process, not only the ones that match: an icon may come
        // from an ancestor that is not listed.
        let by_pid: HashMap<u32, &ProcessInfo> = all.iter().map(|p| (p.0, p)).collect();
        let apps = self.apps.get_or_init(app_table);
        let theme = gtk::IconTheme::for_display(&self.root.display());
        let list = top_rows(&all, &query, column, self.descending.get(), ROWS);
        for (index, labels) in self.cells.iter().enumerate() {
            let icon = &self.icons[index];
            let Some((pid, name, user, cpu, rss, read, write, gpu, vram, ..)) =
                list.get(index).copied()
            else {
                icon.set_visible(false);
                for label in labels {
                    label.set_visible(false);
                }
                continue;
            };
            // Full colour for what the process is (an application or a
            // known tool); dimmed for the application it only runs under
            // and for the generic icon.
            let shown = apps
                .shown(*pid, &by_pid)
                // A tool icon that is not installed is no icon.
                .filter(|shown| !matches!(shown, Shown::Tool(name) if !theme.has_icon(name)));
            match shown {
                Some(Shown::App(gicon, _)) => icon.set_from_gicon(gicon),
                Some(Shown::Tool(name)) => icon.set_icon_name(Some(name)),
                None => icon.set_icon_name(Some(GENERIC_ICON)),
            }
            if matches!(shown, Some(Shown::App(_, Belongs::Is) | Shown::Tool(_))) {
                icon.remove_css_class("dim-label");
            } else {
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
        (
            pid,
            name.into(),
            user.into(),
            cpu,
            0,
            -1.0,
            -1.0,
            -1.0,
            0,
            1,
            String::new(),
        )
    }

    /// `(pid, name, parent, unit application)`.
    fn family(list: &[(u32, &str, u32, &str)]) -> Vec<ProcessInfo> {
        list.iter()
            .map(|&(pid, name, ppid, app)| {
                let mut p = process(pid, name, "noe", 0.0);
                p.9 = ppid;
                p.10 = app.into();
                p
            })
            .collect()
    }

    fn table() -> AppTable<&'static str> {
        let mut table = AppTable::default();
        table.add("/usr/bin/firefox", "firefox.desktop", true, &"firefox");
        table.add("/usr/bin/code", "code.desktop", true, &"code");
        table.add("nautilus", "org.gnome.Nautilus.desktop", true, &"files");
        table.add(
            "/usr/bin/python3.12",
            "python3.12.desktop",
            false,
            &"python",
        );
        table.add("gnome-shell", "org.gnome.Shell.desktop", false, &"shell");
        table.add(
            "/snap/bin/spotify",
            "spotify_spotify.desktop",
            true,
            &"spotify",
        );
        table
    }

    #[test]
    fn icons_by_name_unit_and_ancestor() {
        let table = table();
        let list = family(&[
            (1, "systemd", 0, ""),
            (10, "gnome-shell", 1, "org.gnome.Shell"),
            // Started by the desktop: one unit for the application.
            (20, "nautilus", 1, "gnome-org.gnome.Nautilus"),
            (30, "firefox", 1, "gnome-firefox"),
            (31, "Web Content", 30, "gnome-firefox"),
            // A script run by an application: the unit, not the interpreter.
            (40, "code", 1, "gnome-code"),
            (41, "python3.12", 40, "gnome-code"),
            // The same browser started from VS Code's terminal is itself.
            (42, "firefox", 40, "gnome-code"),
            // A snap whose process is not named like its desktop file.
            (50, "spotify-bin", 1, "spotify_spotify"),
            // A terminal tab: its unit names no application.
            (60, "gnome-terminal-", 1, "gnome-terminal-server"),
            (61, "bash", 60, ""),
            (62, "firefox", 61, ""),
            (63, "Isolated Web Co", 62, ""),
            (64, "python3.12", 61, ""),
            (65, "vim", 61, ""),
        ]);
        let by_pid: HashMap<u32, &ProcessInfo> = list.iter().map(|p| (p.0, p)).collect();
        let icon = |pid: u32| {
            table
                .resolve(pid, &by_pid)
                .map(|(app, belongs)| (*app, belongs))
        };
        let (is, under) = (Belongs::Is, Belongs::Under);
        assert_eq!(icon(10), Some(("shell", under)));
        assert_eq!(icon(20), Some(("files", is)));
        assert_eq!(icon(30), Some(("firefox", is)));
        assert_eq!(icon(31), Some(("firefox", under)), "a helper, by its unit");
        assert_eq!(
            icon(41),
            Some(("code", under)),
            "the unit before a hidden name"
        );
        assert_eq!(
            icon(42),
            Some(("firefox", is)),
            "a shown name before the unit"
        );
        assert_eq!(icon(50), Some(("spotify", under)));
        assert_eq!(icon(62), Some(("firefox", is)));
        assert_eq!(
            icon(63),
            Some(("firefox", under)),
            "a helper, by its parent"
        );
        assert_eq!(
            icon(64),
            Some(("python", is)),
            "a hidden name, with no unit"
        );
        // Nothing to go by: the shell and the editor of a terminal tab do
        // not take the icon of another unit's process.
        assert_eq!(icon(61), None);
        assert_eq!(icon(65), None);
        assert_eq!(icon(1), None);
        assert_eq!(icon(999), None);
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
    fn only_the_rows_shown_are_sorted_and_ties_go_by_pid() {
        let all: Vec<ProcessInfo> = [(5, 1.0), (3, 7.0), (9, 1.0), (1, 4.0), (7, 1.0)]
            .iter()
            .map(|&(pid, cpu)| process(pid, "x", "noe", cpu))
            .collect();
        let pids = |list: Vec<&ProcessInfo>| list.iter().map(|p| p.0).collect::<Vec<_>>();
        assert_eq!(pids(top_rows(&all, "", 2, true, 3)), [3, 1, 5]);
        assert_eq!(pids(top_rows(&all, "", 2, false, 4)), [5, 7, 9, 1]);
        assert_eq!(pids(top_rows(&all, "", 2, true, 10)), [3, 1, 5, 7, 9]);
        assert_eq!(pids(top_rows(&all, "", 2, true, 0)), [] as [u32; 0]);
    }

    #[test]
    fn well_known_tools() {
        assert_eq!(tool_icon("python3"), Some("hwpulse-tool-python-symbolic"));
        assert_eq!(
            tool_icon("python3.12"),
            Some("hwpulse-tool-python-symbolic")
        );
        assert_eq!(tool_icon("php"), Some("hwpulse-tool-php-symbolic"));
        assert_eq!(tool_icon("php-fpm8.4"), Some("hwpulse-tool-php-symbolic"));
        assert_eq!(
            tool_icon("npm exec @playw"),
            Some("hwpulse-tool-node-symbolic")
        );
        assert_eq!(tool_icon("gopls"), Some("hwpulse-tool-go-symbolic"));
        assert_eq!(tool_icon("mysqld"), Some("hwpulse-tool-mysql-symbolic"));
        assert_eq!(tool_icon("dockerd"), Some("hwpulse-tool-docker-symbolic"));
        assert_eq!(tool_icon("zsh"), Some("utilities-terminal-symbolic"));
        // Not these: another project (containerd), a name that only
        // starts alike, nothing at all.
        assert_eq!(tool_icon("containerd"), None);
        assert_eq!(tool_icon("phpstorm"), None);
        assert_eq!(tool_icon("gnome-shell"), None);
        assert_eq!(tool_icon(""), None);
    }

    #[test]
    fn what_a_process_is_comes_before_whose_it_is() {
        let mut table = table();
        table.add("/usr/bin/docker", "docker.desktop", true, &"docker desktop");
        let list = family(&[
            (40, "code", 1, "gnome-code"),
            // Tools started by an application: themselves, not its helpers.
            (41, "php", 40, "gnome-code"),
            (42, "gopls", 40, "gnome-code"),
            // No identity of its own: the application it runs under.
            (43, "MainThread", 40, "gnome-code"),
            // An application named like a tool keeps its own icon.
            (50, "docker", 1, "gnome-docker"),
            // A shell is a tool; what it runs does not inherit from it.
            (60, "bash", 1, ""),
            (61, "sleep", 60, ""),
        ]);
        let by_pid: HashMap<u32, &ProcessInfo> = list.iter().map(|p| (p.0, p)).collect();
        let shown = |pid: u32| table.shown(pid, &by_pid);
        assert_eq!(shown(40), Some(Shown::App(&"code", Belongs::Is)));
        assert_eq!(shown(41), Some(Shown::Tool("hwpulse-tool-php-symbolic")));
        assert_eq!(shown(42), Some(Shown::Tool("hwpulse-tool-go-symbolic")));
        assert_eq!(shown(43), Some(Shown::App(&"code", Belongs::Under)));
        assert_eq!(shown(50), Some(Shown::App(&"docker desktop", Belongs::Is)));
        assert_eq!(shown(60), Some(Shown::Tool("utilities-terminal-symbolic")));
        assert_eq!(shown(61), None);
    }

    #[test]
    fn application_names() {
        let keys = |executable: &str, id: &str| app_keys(executable, id);
        assert_eq!(
            keys("/usr/bin/brave-browser-stable", "brave-browser.desktop"),
            [
                ("brave-browser-stable".to_owned(), false),
                ("brave".to_owned(), true),
                ("brave-browser".to_owned(), false)
            ]
        );
        assert_eq!(
            keys("nautilus", "org.gnome.Nautilus.desktop"),
            [
                ("nautilus".to_owned(), false),
                ("nautilus".to_owned(), false)
            ]
        );
    }

    #[test]
    fn the_best_claim_to_a_name_wins() {
        // Whatever the order: a web app installed from the browser also
        // guesses "brave", and a variant shares the executable.
        for reversed in [false, true] {
            let mut entries = [
                (
                    "/opt/brave/brave-browser",
                    "brave-kippjfof-Default.desktop",
                    "web app",
                ),
                (
                    "/usr/bin/brave-browser-stable",
                    "brave-browser.desktop",
                    "brave",
                ),
                ("gnome-software", "org.gnome.Software.desktop", "software"),
                (
                    "gnome-software",
                    "gnome-software-local-file.desktop",
                    "variant",
                ),
            ];
            if reversed {
                entries.reverse();
            }
            let mut table = AppTable::default();
            for (executable, id, value) in entries {
                table.add(executable, id, true, &value);
            }
            let named = |name: &str| table.own(name, "").map(|(app, _)| *app);
            assert_eq!(named("brave"), Some("brave"));
            assert_eq!(named("gnome-software"), Some("software"));
            // An exact name is not displaced by a guess.
            assert_eq!(named("brave-browser"), Some("brave"));
        }
    }
}
