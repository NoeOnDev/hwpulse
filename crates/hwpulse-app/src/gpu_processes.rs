// SPDX-License-Identifier: GPL-3.0-or-later

//! The processes using a GPU (ADR 0024), under its charts on the Graphics
//! page: name, user, use and VRAM, with the icon of the application each
//! one belongs to (ADR 0016). Refreshed every [`INTERVAL`] while the page
//! is on screen.

use std::cell::{OnceCell, RefCell};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::time::Duration;

use adw::prelude::*;
use gtk::gio;
use hwpulse_core::Unit;
use hwpulse_i18n::{mark, tr, trf};
use hwpulse_proto::GpuProcessInfo;

/// Refresh interval of the list.
pub(crate) const INTERVAL: Duration = Duration::from_secs(2);
/// Icon of processes that belong to no installed application.
const GENERIC_ICON: &str = "application-x-executable-symbolic";
/// Grid columns after the icon, with their heading (translated where it
/// is shown; VRAM is the same everywhere).
const COLUMNS: [&str; 4] = [mark("Process"), mark("User"), mark("Usage"), "VRAM"];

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

/// How a process relates to the application whose icon it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Belongs {
    /// It is the application: it runs under its name.
    Is,
    /// It runs under it: a helper process. Its icon is dimmed.
    Under,
}

/// The installed applications, by the ways a process is matched to one.
/// `T` is what is kept of each (its icon).
#[derive(Debug)]
struct AppTable<T> {
    /// Applications shown in the menus, by the names their processes use
    /// (see [`app_keys`]).
    shown: HashMap<String, (Claim, T)>,
    /// The same for the hidden ones (helpers, services): a weaker hint
    /// than the process's own unit.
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

    /// The application of a process, strongest hint first: it is named
    /// like an application of the menus (it *is* that application); its
    /// systemd unit belongs to an application (one of its helpers); it is
    /// named like a hidden application.
    fn of(&self, name: &str, unit_app: &str) -> Option<(&T, Belongs)> {
        let name = name.to_lowercase();
        if let Some((_, app)) = self.shown.get(&name) {
            return Some((app, Belongs::Is));
        }
        if let Some(app) = self.by_unit(unit_app) {
            return Some((app, Belongs::Under));
        }
        self.hidden.get(&name).map(|(_, app)| (app, Belongs::Is))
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

/// The order of the list: most VRAM first, then most use, then by PID, so
/// rows keep their place from one refresh to the next.
fn order(a: &GpuProcessInfo, b: &GpuProcessInfo) -> Ordering {
    b.5.cmp(&a.5)
        .then_with(|| b.4.total_cmp(&a.4))
        .then_with(|| a.1.cmp(&b.1))
}

/// The widgets of one row.
struct Row {
    icon: gtk::Image,
    labels: [gtk::Label; 4],
}

/// The list of one GPU's processes.
pub(crate) struct GpuProcessList {
    root: gtk::Box,
    grid: gtk::Grid,
    empty: gtk::Label,
    /// Grown as needed, hidden when not used.
    rows: RefCell<Vec<Row>>,
    /// Built on first use: listing the applications takes a few ms.
    apps: OnceCell<AppTable<gio::Icon>>,
}

impl GpuProcessList {
    /// `title` names the GPU (`NVIDIA GPU`).
    pub(crate) fn new(title: &str) -> Self {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .build();
        root.append(
            &gtk::Label::builder()
                .label(trf("Processes on the {}", &[&title]))
                .xalign(0.0)
                .css_classes(["heading"])
                .build(),
        );
        let grid = gtk::Grid::builder()
            .column_spacing(18)
            .row_spacing(6)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .visible(false)
            .build();
        for (column, title) in (1..).zip(COLUMNS) {
            grid.attach(
                &gtk::Label::builder()
                    .label(tr(title))
                    .xalign(if column < 3 { 0.0 } else { 1.0 })
                    .margin_start(if column < 3 { 10 } else { 0 })
                    .margin_end(if column < 3 { 0 } else { 10 })
                    // Smaller and dimmer than the rows: the headings label
                    // the columns, the values are what is read.
                    .css_classes(["caption-heading", "dim-label"])
                    .build(),
                column,
                0,
                1,
                1,
            );
        }
        let empty = gtk::Label::builder()
            .label(tr("No process is using it."))
            .xalign(0.0)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .css_classes(["dim-label"])
            .build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        content.append(&grid);
        content.append(&empty);
        root.append(
            &gtk::Frame::builder()
                .css_classes(["card"])
                .child(&content)
                .build(),
        );
        Self {
            root,
            grid,
            empty,
            rows: RefCell::new(Vec::new()),
            apps: OnceCell::new(),
        }
    }

    pub(crate) fn widget(&self) -> &gtk::Box {
        &self.root
    }

    /// Adds the widgets of row `row` (1 is the first under the headings).
    fn add_row(&self, row: i32) -> Row {
        let icon = gtk::Image::builder().pixel_size(16).build();
        self.grid.attach(&icon, 0, row, 1, 1);
        let labels: [gtk::Label; 4] = std::array::from_fn(|column| {
            let text = column < 2;
            // Names give way in a narrow window; numbers are never cut.
            let label = gtk::Label::builder()
                .xalign(if text { 0.0 } else { 1.0 })
                .ellipsize(if text {
                    gtk::pango::EllipsizeMode::End
                } else {
                    gtk::pango::EllipsizeMode::None
                })
                .css_classes(["numeric"])
                .margin_start(if text { 10 } else { 0 })
                .margin_end(if text { 0 } else { 10 })
                .build();
            if column == 0 {
                label.set_hexpand(true);
                label.set_max_width_chars(28);
            }
            label
        });
        for (column, label) in (1..).zip(&labels) {
            self.grid.attach(label, column, row, 1, 1);
        }
        Row { icon, labels }
    }

    /// Shows this GPU's processes.
    pub(crate) fn show(&self, processes: &[&GpuProcessInfo]) {
        let mut list = processes.to_vec();
        list.sort_by(|a, b| order(a, b));
        self.empty.set_visible(list.is_empty());
        self.grid.set_visible(!list.is_empty());
        let mut rows = self.rows.borrow_mut();
        while rows.len() < list.len() {
            let row = i32::try_from(rows.len() + 1).unwrap_or(i32::MAX);
            rows.push(self.add_row(row));
        }
        let apps = self.apps.get_or_init(app_table);
        for (index, row) in rows.iter().enumerate() {
            let Some((_, pid, name, user, usage, vram, app)) = list.get(index).copied() else {
                row.icon.set_visible(false);
                for label in &row.labels {
                    label.set_visible(false);
                }
                continue;
            };
            // Full colour for an application the process is; dimmed for
            // the one it only runs under, and for the generic icon.
            let found = apps.of(name, app);
            match found {
                Some((gicon, _)) => row.icon.set_from_gicon(gicon),
                None => row.icon.set_icon_name(Some(GENERIC_ICON)),
            }
            if matches!(found, Some((_, Belongs::Is))) {
                row.icon.remove_css_class("dim-label");
            } else {
                row.icon.add_css_class("dim-label");
            }
            row.icon.set_visible(true);
            let texts = [
                name.clone(),
                user.clone(),
                format!("{usage:.0} %"),
                if *vram == 0 {
                    "—".to_owned()
                } else {
                    Unit::Bytes.format(*vram as f64)
                },
            ];
            for (label, text) in row.labels.iter().zip(texts) {
                label.set_visible(true);
                if label.label() != text {
                    label.set_label(&text);
                }
            }
            row.labels[0].set_tooltip_text(Some(&format!("{name} (PID {pid})")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> AppTable<&'static str> {
        let mut table = AppTable::default();
        table.add("/usr/bin/firefox", "firefox.desktop", true, &"firefox");
        table.add("nautilus", "org.gnome.Nautilus.desktop", true, &"files");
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
    fn icons_by_name_then_unit() {
        let table = table();
        let of = |name: &str, unit: &str| table.of(name, unit).map(|(app, b)| (*app, b));
        let (is, under) = (Belongs::Is, Belongs::Under);
        assert_eq!(of("firefox", "gnome-firefox"), Some(("firefox", is)));
        // A helper, by its unit (with or without the launcher).
        assert_eq!(of("Web Content", "gnome-firefox"), Some(("firefox", under)));
        assert_eq!(
            of("spotify-bin", "spotify_spotify"),
            Some(("spotify", under))
        );
        // A name of the menus is the application, whatever its unit.
        assert_eq!(
            of("firefox", "gnome-org.gnome.Nautilus"),
            Some(("firefox", is))
        );
        // A hidden application, by name, when the unit says nothing.
        assert_eq!(of("gnome-shell", ""), Some(("shell", is)));
        assert_eq!(of("Xorg", ""), None);
    }

    #[test]
    fn application_names() {
        assert_eq!(
            app_keys("/usr/bin/brave-browser-stable", "brave-browser.desktop"),
            [
                ("brave-browser-stable".to_owned(), false),
                ("brave".to_owned(), true),
                ("brave-browser".to_owned(), false)
            ]
        );
        assert_eq!(
            app_keys("nautilus", "org.gnome.Nautilus.desktop"),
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
            let named = |name: &str| table.of(name, "").map(|(app, _)| *app);
            assert_eq!(named("brave"), Some("brave"));
            assert_eq!(named("gnome-software"), Some("software"));
            // An exact name is not displaced by a guess.
            assert_eq!(named("brave-browser"), Some("brave"));
        }
    }

    #[test]
    fn most_vram_first_and_ties_by_pid() {
        let process = |pid: u32, usage: f64, vram: u64| -> GpuProcessInfo {
            (
                "nvidia0".into(),
                pid,
                "x".into(),
                "noe".into(),
                usage,
                vram,
                String::new(),
            )
        };
        let mut list = [
            process(9, 0.0, 10),
            process(3, 5.0, 300),
            process(7, 9.0, 10),
            process(5, 0.0, 10),
        ];
        list.sort_by(order);
        let pids: Vec<u32> = list.iter().map(|p| p.1).collect();
        assert_eq!(pids, [3, 7, 5, 9]);
    }
}
