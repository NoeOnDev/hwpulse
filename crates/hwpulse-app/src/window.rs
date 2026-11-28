// SPDX-License-Identifier: GPL-3.0-or-later

//! Main window: sidebar of pages, the visible page, and the subscription
//! that follows it.
//!
//! Only the page on screen is subscribed, at the interval chosen in the
//! preferences (0.5 s by default). Switching
//! pages moves the subscription; minimizing the window cancels it; closing
//! the app disconnects from the bus, which makes the daemon drop it.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;
use futures_util::StreamExt;
use gtk::{gdk, gio, glib};

use hwpulse_core::export::{Format, Series};
use hwpulse_core::{Category, Unit};

use crate::chart::WINDOW_SECONDS;
use crate::client::{Client, Metric};
use crate::page::{Page, PageKind};
use crate::peripherals;
use crate::prefs::{self, AppSettings};
use crate::processes::{self, ProcessesView};

/// How far back "Exportar historial" goes (the daemon keeps 600 samples).
const EXPORT_SECONDS: u32 = 600;

const CSS: &str = "
.hwpulse-card { min-width: 240px; }
.hwpulse-chart { margin-top: 6px; }
/* The data wears the accent colour; text keeps the text colours. */
.hwpulse-plot { color: @accent_color; }
/* Battery meters: a bar thick enough to compare at a glance. */
.hwpulse-meter trough, .hwpulse-meter block { min-height: 8px; border-radius: 4px; }
.hwpulse-column { padding: 2px 6px; min-height: 0; }
";

#[derive(Default)]
struct State {
    client: Option<Client>,
    metrics: Vec<Metric>,
    pages: Vec<(PageKind, &'static str)>,
    current: Option<PageKind>,
    page: Option<Rc<Page>>,
    subscription: Option<u32>,
    /// Bumped on every page change, so late async results are discarded.
    generation: u64,
    paused: bool,
    /// Why the daemon is saving power (intervals doubled), if it is.
    saving: Option<&'static str>,
    /// Title of the visible page, whose subtitle shows the refresh rate.
    title: Option<adw::WindowTitle>,
    /// The Processes page, while it is the visible one.
    processes: Option<Rc<ProcessesView>>,
    /// Page asked for on the command line before the sidebar was built.
    requested: Option<PageKind>,
}

struct MainWindow {
    root: adw::ApplicationWindow,
    settings: AppSettings,
    toasts: adw::ToastOverlay,
    split: adw::NavigationSplitView,
    sidebar: gtk::ListBox,
    content: adw::NavigationPage,
    state: RefCell<State>,
}

thread_local! {
    /// The open window, if any (it keeps itself alive until destroyed).
    static WINDOW: RefCell<Weak<MainWindow>> = const { RefCell::new(Weak::new()) };
}

/// The component icons (`hwpulse-cpu-symbolic`…) are those of the GNOME
/// Shell extension, installed with it; a development build also finds them
/// in the repository. That directory is laid out as an icon theme
/// (`icons/hicolor/scalable/status/`): GTK only recolours symbolic icons it
/// finds through a theme, so icons placed directly in a search path stay
/// dark on a dark background.
fn add_icon_paths(display: &gdk::Display) {
    let theme = gtk::IconTheme::for_display(display);
    let extension = std::path::Path::new("gnome-shell/extensions/hwpulse@hwpulse.dev/icons");
    let mut candidates: Vec<std::path::PathBuf> = std::iter::once(glib::user_data_dir())
        .chain(glib::system_data_dirs())
        .map(|dir| dir.join(extension))
        .collect();
    if cfg!(debug_assertions) {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        candidates.push(manifest.join("../../extension/hwpulse@hwpulse.dev/icons"));
        // The app's own icons (well-known tools of the process list),
        // installed in the system's icon theme otherwise.
        candidates.push(manifest.join("icons"));
    }
    for dir in candidates.into_iter().filter(|d| d.is_dir()) {
        theme.add_search_path(dir);
    }
}

/// Shows the existing window or creates it, on `page` if given.
pub(crate) fn present(app: &adw::Application, page: Option<PageKind>) {
    if let Some(window) = WINDOW.with(|window| window.borrow().upgrade()) {
        if let Some(page) = page {
            window.open(page);
        }
        window.root.present();
        return;
    }
    load_css();
    let window = Rc::new(MainWindow::build(app));
    window.state.borrow_mut().requested = page;
    WINDOW.with(|cell| *cell.borrow_mut() = Rc::downgrade(&window));
    window.connect_signals();
    // Signal handlers only hold weak references; the GTK window keeps the
    // controller alive until it is destroyed (which drops this handler).
    let keep_alive = Rc::clone(&window);
    window.root.connect_destroy(move |_| {
        let _ = &keep_alive;
    });
    window.root.present();
    glib::spawn_future_local(start(Rc::clone(&window)));
}

fn load_css() {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    add_icon_paths(&display);
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

fn toolbar(
    title: &adw::WindowTitle,
    end: Option<&gtk::Widget>,
    child: &impl IsA<gtk::Widget>,
) -> adw::ToolbarView {
    let header = adw::HeaderBar::builder().title_widget(title).build();
    if let Some(end) = end {
        header.pack_end(end);
    }
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(child));
    view
}

fn refresh_text(interval_ms: u32, saving: Option<&str>) -> String {
    match saving {
        Some(reason) => format!(
            "{reason}: se actualiza cada {}",
            prefs::seconds_text(interval_ms * 2)
        ),
        None => format!("Se actualiza cada {}", prefs::seconds_text(interval_ms)),
    }
}

/// Why intervals are doubled, from `GetPowerState`.
fn saving_reason((on_battery, saver, power_saver): (bool, bool, bool)) -> Option<&'static str> {
    match (saver, on_battery, power_saver) {
        (true, true, _) => Some("Con batería"),
        (true, false, true) => Some("Ahorro de energía"),
        _ => None,
    }
}

fn main_menu() -> gtk::MenuButton {
    let menu = gio::Menu::new();
    menu.append(Some("Preferencias"), Some("win.preferences"));
    menu.append(Some("Acerca de HwPulse"), Some("win.about"));
    gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .tooltip_text("Menú principal")
        .menu_model(&menu)
        .primary(true)
        .build()
}

fn show_about(parent: &adw::ApplicationWindow) {
    adw::AboutDialog::builder()
        .application_name("HwPulse")
        .application_icon("utilities-system-monitor")
        .version(env!("CARGO_PKG_VERSION"))
        .comments("Temperaturas, uso, consumo y baterías de tu hardware en tiempo real, sin perjudicarlo.")
        .license_type(gtk::License::Gpl30)
        .developer_name("HwPulse")
        .build()
        .present(Some(parent));
}

impl MainWindow {
    fn build(app: &adw::Application) -> Self {
        let sidebar = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .build();
        // A small heading where a new group starts (Hardware, Sistema…).
        sidebar.set_header_func(|row, before| {
            let section = row.widget_name();
            let same = before.is_some_and(|b| b.widget_name() == section);
            if section.is_empty() || same {
                row.set_header(None::<&gtk::Widget>);
                return;
            }
            row.set_header(Some(
                &gtk::Label::builder()
                    .label(section.as_str())
                    .xalign(0.0)
                    .margin_top(12)
                    .margin_bottom(4)
                    .margin_start(12)
                    .css_classes(["caption-heading", "dim-label"])
                    .build(),
            ));
        });
        let sidebar_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&sidebar)
            .build();
        let sidebar_page = adw::NavigationPage::builder()
            .title("HwPulse")
            .child(&toolbar(
                &adw::WindowTitle::new("HwPulse", ""),
                Some(main_menu().upcast_ref()),
                &sidebar_scroll,
            ))
            .build();

        let spinner = gtk::Spinner::builder()
            .spinning(true)
            .width_request(32)
            .height_request(32)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        let content = adw::NavigationPage::builder()
            .title("Resumen")
            .child(&toolbar(
                &adw::WindowTitle::new("Conectando…", ""),
                None,
                &spinner,
            ))
            .build();

        let split = adw::NavigationSplitView::builder()
            .sidebar(&sidebar_page)
            .content(&content)
            .min_sidebar_width(180.0)
            .max_sidebar_width(240.0)
            .build();

        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&split));
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("HwPulse")
            .default_width(1100)
            .default_height(780)
            .width_request(360)
            .height_request(420)
            .content(&toasts)
            .build();

        // Narrow windows show one pane at a time.
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            600.0,
            adw::LengthUnit::Sp,
        ));
        narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
        window.add_breakpoint(narrow);

        Self {
            root: window,
            settings: AppSettings::load(),
            toasts,
            split,
            sidebar,
            content,
            state: RefCell::new(State::default()),
        }
    }

    fn connect_signals(self: &Rc<Self>) {
        let preferences = gio::SimpleAction::new("preferences", None);
        let weak = Rc::downgrade(self);
        preferences.connect_activate(move |_, _| {
            let Some(window) = weak.upgrade() else { return };
            let Some(client) = window.state.borrow().client.clone() else {
                return;
            };
            let weak = Rc::downgrade(&window);
            let on_interval: Rc<dyn Fn()> = Rc::new(move || {
                if let Some(window) = weak.upgrade() {
                    window.update_subtitle();
                    glib::spawn_future_local(resubscribe(window));
                }
            });
            prefs::present(&window.root, client, window.settings.clone(), on_interval);
        });
        self.root.add_action(&preferences);
        let about = gio::SimpleAction::new("about", None);
        let weak = Rc::downgrade(self);
        about.connect_activate(move |_, _| {
            if let Some(window) = weak.upgrade() {
                show_about(&window.root);
            }
        });
        self.root.add_action(&about);
        if let Some(app) = self.root.application() {
            app.set_accels_for_action("win.preferences", &["<Control>comma"]);
        }

        let weak = Rc::downgrade(self);
        self.sidebar.connect_row_selected(move |_, row| {
            let (Some(window), Some(row)) = (weak.upgrade(), row) else {
                return;
            };
            let index = usize::try_from(row.index()).unwrap_or(usize::MAX);
            let Some(&(kind, title)) = window.state.borrow().pages.get(index) else {
                return;
            };
            window.split.set_show_content(true);
            glib::spawn_future_local(show(window, kind, title));
        });

        // Stop reading while nothing of the page is on screen; resume (with
        // history) when it is again (ADR 0020).
        let weak = Rc::downgrade(self);
        self.root.connect_realize(move |widget| {
            let Some(toplevel) = widget.surface().and_downcast::<gdk::Toplevel>() else {
                return;
            };
            let weak = Weak::clone(&weak);
            toplevel.connect_state_notify(move |_| {
                if let Some(window) = weak.upgrade() {
                    window.update_paused();
                }
            });
        });
        let weak = Rc::downgrade(self);
        self.root.connect_suspended_notify(move |_| {
            if let Some(window) = weak.upgrade() {
                window.update_paused();
            }
        });
        for property in ["collapsed", "show-content"] {
            let weak = Rc::downgrade(self);
            self.split
                .connect_notify_local(Some(property), move |_, _| {
                    if let Some(window) = weak.upgrade() {
                        window.update_paused();
                    }
                });
        }
    }

    /// Whether the page is out of sight:
    /// - minimized (X11; Wayland has no such state);
    /// - suspended, which GTK reports on Wayland for a minimized window, one
    ///   on another workspace or fully covered;
    /// - narrow, with the sidebar shown instead of the page.
    fn hidden(&self) -> bool {
        let minimized = self
            .root
            .surface()
            .and_downcast::<gdk::Toplevel>()
            .is_some_and(|t| t.state().contains(gdk::ToplevelState::MINIMIZED));
        let sidebar_only = self.split.is_collapsed() && !self.split.shows_content();
        minimized || self.root.is_suspended() || sidebar_only
    }

    fn update_paused(self: &Rc<Self>) {
        glib::spawn_future_local(set_paused(Rc::clone(self), self.hidden()));
    }

    /// Shows `child` as the content; live pages get the refresh rate as
    /// subtitle and an export button.
    fn set_content(self: &Rc<Self>, title: &str, live: bool, child: &impl IsA<gtk::Widget>) {
        let subtitle = if live {
            refresh_text(self.settings.interval_ms(), self.state.borrow().saving)
        } else {
            String::new()
        };
        let heading = adw::WindowTitle::new(title, &subtitle);
        let export = live.then(|| {
            let button = gtk::Button::builder()
                .icon_name("document-save-symbolic")
                .tooltip_text("Exportar historial")
                .build();
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(window) = weak.upgrade() {
                    glib::spawn_future_local(export(window));
                }
            });
            button.upcast::<gtk::Widget>()
        });
        self.content.set_title(title);
        self.content
            .set_child(Some(&toolbar(&heading, export.as_ref(), child)));
        self.state.borrow_mut().title = live.then_some(heading);
    }

    /// Shows the Processes page (polled, not subscribed: no export).
    fn set_processes_content(&self, title: &str, child: &impl IsA<gtk::Widget>) {
        let heading = adw::WindowTitle::new(
            title,
            &format!(
                "Se actualiza cada {}",
                prefs::seconds_text(u32::try_from(processes::INTERVAL.as_millis()).unwrap_or(2000))
            ),
        );
        self.content.set_title(title);
        self.content
            .set_child(Some(&toolbar(&heading, None, child)));
        self.state.borrow_mut().title = None;
    }

    fn update_subtitle(&self) {
        let (title, saving) = {
            let state = self.state.borrow();
            (state.title.clone(), state.saving)
        };
        if let Some(title) = title {
            title.set_subtitle(&refresh_text(self.settings.interval_ms(), saving));
        }
    }

    fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(text));
    }

    fn rebuild_sidebar(&self) {
        while let Some(row) = self.sidebar.row_at_index(0) {
            self.sidebar.remove(&row);
        }
        let pages = PageKind::available(&self.state.borrow().metrics);
        for (kind, title) in &pages {
            let icon = kind.sidebar_icon(&self.state.borrow().metrics);
            let entry = gtk::Box::builder()
                .spacing(12)
                .margin_top(6)
                .margin_bottom(6)
                .margin_start(6)
                .build();
            entry.append(&gtk::Image::from_icon_name(icon));
            entry.append(&gtk::Label::builder().label(*title).xalign(0.0).build());
            // The row's name carries its group, for the headings below.
            let row = gtk::ListBoxRow::builder()
                .child(&entry)
                .name(kind.section().unwrap_or_default())
                .build();
            self.sidebar.append(&row);
        }
        self.state.borrow_mut().pages = pages;
    }

    /// Shows `page`, now or once the sidebar is built.
    fn open(&self, page: PageKind) {
        if self.state.borrow().pages.is_empty() {
            self.state.borrow_mut().requested = Some(page);
        } else {
            self.select(Some(page));
        }
    }

    /// Selects the row of `kind` (or the first one), which shows its page.
    fn select(&self, kind: Option<PageKind>) {
        let index = kind
            .and_then(|kind| {
                self.state
                    .borrow()
                    .pages
                    .iter()
                    .position(|(k, _)| *k == kind)
            })
            .unwrap_or(0);
        let row = i32::try_from(index)
            .ok()
            .and_then(|i| self.sidebar.row_at_index(i));
        self.sidebar.select_row(row.as_ref());
    }

    fn show_error(self: &Rc<Self>, error: &zbus::Error) {
        glib::g_warning!("hwpulse", "daemon unavailable: {error}");
        let retry = gtk::Button::builder()
            .label("Reintentar")
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .build();
        let weak = Rc::downgrade(self);
        retry.connect_clicked(move |_| {
            if let Some(window) = weak.upgrade() {
                glib::spawn_future_local(start(window));
            }
        });
        let status = adw::StatusPage::builder()
            .icon_name("dialog-warning-symbolic")
            .title("El daemon de HwPulse no responde")
            .description(
                "Comprueba que está instalado (scripts/dev-install.sh) y vuelve a intentarlo.",
            )
            .child(&retry)
            .build();
        self.set_content("HwPulse", false, &status);
    }
}

async fn start(window: Rc<MainWindow>) {
    let client = match Client::connect().await {
        Ok(client) => client,
        Err(error) => return window.show_error(&error),
    };
    let metrics = match client.metrics().await {
        Ok(metrics) => metrics,
        Err(error) => return window.show_error(&error),
    };
    {
        let mut state = window.state.borrow_mut();
        state.client = Some(client.clone());
        state.metrics = metrics;
    }
    glib::spawn_future_local(listen_samples(Rc::downgrade(&window), client.clone()));
    glib::spawn_future_local(listen_changes(Rc::downgrade(&window), client.clone()));
    glib::spawn_future_local(listen_restarts(Rc::downgrade(&window), client.clone()));
    glib::spawn_future_local(listen_power(Rc::downgrade(&window), client));
    window.rebuild_sidebar();
    let requested = window.state.borrow_mut().requested.take();
    let current = requested.or(window.state.borrow().current);
    window.select(current);
}

/// Builds `kind`'s page and moves the subscription to it.
async fn show(window: Rc<MainWindow>, kind: PageKind, title: &'static str) {
    let (client, generation, previous, metrics) = {
        let mut state = window.state.borrow_mut();
        state.generation += 1;
        state.current = Some(kind);
        (
            state.client.clone(),
            state.generation,
            state.subscription.take(),
            state.metrics.clone(),
        )
    };
    let Some(client) = client else { return };
    if let Some(id) = previous {
        client.unsubscribe(id).await.ok();
    }
    // Another page was chosen meanwhile: it is that one's to show.
    if window.state.borrow().generation != generation {
        return;
    }
    window.state.borrow_mut().processes = None;
    if kind == PageKind::Processes {
        let view = ProcessesView::new(client, window.toasts.clone());
        window.set_processes_content(title, view.widget());
        let paused = {
            let mut state = window.state.borrow_mut();
            state.page = None;
            state.processes = Some(Rc::clone(&view));
            state.paused
        };
        if !paused {
            glib::spawn_future_local(poll_processes(Rc::downgrade(&window), view, generation));
        }
        return;
    }
    let page = Rc::new(Page::build(kind, &metrics));
    window.set_content(title, page.is_live(), page.widget());
    let weak = Rc::downgrade(&window);
    page.connect_open(move |kind| {
        if let Some(window) = weak.upgrade() {
            window.select(Some(kind));
        }
    });
    if kind == PageKind::Category(Category::Peripherals) {
        glib::spawn_future_local(add_peripheral_settings(
            Rc::clone(&window),
            Rc::clone(&page),
            generation,
        ));
    }
    for (disk, button) in page.self_test_buttons() {
        let weak = Rc::downgrade(&window);
        let disk = disk.clone();
        button.connect_clicked(move |button| {
            if let Some(window) = weak.upgrade() {
                glib::spawn_future_local(start_self_test(window, disk.clone(), button.clone()));
            }
        });
    }
    window.state.borrow_mut().page = Some(Rc::clone(&page));
    if !window.state.borrow().paused {
        activate(&window, &page, &client, generation).await;
    }
}

/// Fills a page with history and current values, then subscribes to it.
async fn activate(window: &MainWindow, page: &Page, client: &Client, generation: u64) {
    let stale = || window.state.borrow().generation != generation;
    for id in page.chart_ids() {
        if let Ok(samples) = client.history(&id, WINDOW_SECONDS).await {
            page.set_history(&id, &samples);
        }
    }
    if page.ids().is_empty() || stale() {
        return;
    }
    if let Ok(values) = client.snapshot(page.ids()).await {
        page.apply(None, &values);
    }
    match client
        .subscribe(page.ids(), window.settings.interval_ms())
        .await
    {
        Ok(id) if stale() => {
            client.unsubscribe(id).await.ok();
        }
        Ok(id) => window.state.borrow_mut().subscription = Some(id),
        Err(error) => glib::g_warning!("hwpulse", "cannot subscribe: {error}"),
    }
}

/// Adds "Configurar periféricos" to the Peripherals page.
async fn add_peripheral_settings(window: Rc<MainWindow>, page: Rc<Page>, generation: u64) {
    let Some(client) = window.state.borrow().client.clone() else {
        return;
    };
    let settings = match client.peripheral_settings().await {
        Ok(settings) => settings,
        Err(error) => {
            glib::g_warning!("hwpulse", "cannot read peripheral settings: {error}");
            return;
        }
    };
    if window.state.borrow().generation != generation {
        return; // the user moved to another page meanwhile
    }
    if let Some(group) = peripherals::group(&client, &settings) {
        page.prepend(&group);
    }
}

/// Moves the visible page's subscription to the new refresh interval.
async fn resubscribe(window: Rc<MainWindow>) {
    let (client, subscription, page, generation, paused, processes) = {
        let mut state = window.state.borrow_mut();
        state.generation += 1;
        (
            state.client.clone(),
            state.subscription.take(),
            state.page.clone(),
            state.generation,
            state.paused,
            state.processes.clone(),
        )
    };
    // The Processes page polls instead of subscribing: the new generation
    // stopped its loop, so it starts again.
    if !paused && let Some(view) = processes {
        glib::spawn_future_local(poll_processes(Rc::downgrade(&window), view, generation));
        return;
    }
    let Some(client) = client else { return };
    if let Some(id) = subscription {
        client.unsubscribe(id).await.ok();
    }
    if !paused && let Some(page) = page {
        activate(&window, &page, &client, generation).await;
    }
}

/// Asks the daemon for a short SMART self-test (polkit shows the password
/// dialog meanwhile).
async fn start_self_test(window: Rc<MainWindow>, disk: String, button: gtk::Button) {
    let Some(client) = window.state.borrow().client.clone() else {
        return;
    };
    button.set_sensitive(false);
    match client.start_self_test(&disk).await {
        Ok(()) => window.toast("Autoprueba iniciada: tarda unos minutos"),
        Err(error) => {
            button.set_sensitive(true);
            let text = error.to_string();
            glib::g_warning!("hwpulse", "self-test not started: {text}");
            window.toast(if text.contains("AccessDenied") {
                "Autoprueba cancelada: no se dio la contraseña"
            } else if text.contains("already running") {
                "Ya hay una autoprueba en curso"
            } else {
                "No se pudo iniciar la autoprueba"
            });
        }
    }
}

/// Refreshes the Processes page every [`processes::INTERVAL`] until the
/// page changes or the window is minimized (both bump the generation).
async fn poll_processes(window: Weak<MainWindow>, view: Rc<ProcessesView>, generation: u64) {
    let current = |window: &Weak<MainWindow>| {
        window
            .upgrade()
            .is_some_and(|w| w.state.borrow().generation == generation)
    };
    view.load_system_state().await;
    view.refresh().await;
    // Rates need two scans: the second one comes sooner.
    let mut wait = Duration::from_secs(1);
    loop {
        glib::timeout_future(wait).await;
        wait = processes::INTERVAL;
        if !current(&window) {
            break;
        }
        view.refresh().await;
    }
}

async fn set_paused(window: Rc<MainWindow>, paused: bool) {
    let (client, subscription, page, generation, processes) = {
        let mut state = window.state.borrow_mut();
        if state.paused == paused {
            return;
        }
        state.paused = paused;
        state.generation += 1;
        (
            state.client.clone(),
            state.subscription.take(),
            state.page.clone(),
            state.generation,
            state.processes.clone(),
        )
    };
    if !paused && let Some(view) = processes {
        glib::spawn_future_local(poll_processes(Rc::downgrade(&window), view, generation));
        return;
    }
    let Some(client) = client else { return };
    if let Some(id) = subscription {
        client.unsubscribe(id).await.ok();
    }
    if !paused && let Some(page) = page {
        activate(&window, &page, &client, generation).await;
    }
}

async fn listen_samples(window: Weak<MainWindow>, client: Client) {
    let Ok(mut samples) = client.samples().await else {
        return;
    };
    while let Some((id, timestamp_ms, values)) = samples.next().await {
        let Some(window) = window.upgrade() else {
            break;
        };
        let page = {
            let state = window.state.borrow();
            if state.subscription == Some(id) {
                state.page.clone()
            } else {
                None
            }
        };
        if let Some(page) = page {
            page.apply(Some(timestamp_ms), &values);
        }
    }
}

async fn listen_power(window: Weak<MainWindow>, client: Client) {
    let Ok(mut changes) = client.power_changed().await else {
        return;
    };
    loop {
        let saving = client.power_state().await.ok().and_then(saving_reason);
        let Some(window) = window.upgrade() else {
            break;
        };
        window.state.borrow_mut().saving = saving;
        window.update_subtitle();
        drop(window);
        if changes.next().await.is_none() {
            break;
        }
    }
}

/// Saves the history of the visible page's numeric metrics to a file the
/// user picks (CSV, or JSON when the name ends in `.json`).
async fn export(window: Rc<MainWindow>) {
    let (client, kind, ids, metrics) = {
        let state = window.state.borrow();
        let (Some(client), Some(kind), Some(page)) =
            (state.client.clone(), state.current, state.page.clone())
        else {
            return;
        };
        (client, kind, page.ids().to_vec(), state.metrics.clone())
    };
    let stamp = glib::DateTime::now_local()
        .and_then(|now| now.format("%Y-%m-%d_%H%M"))
        .map_or_else(|_| "historial".to_owned(), |s| s.to_string());
    let dialog = gtk::FileDialog::builder()
        .title("Exportar historial")
        .accept_label("Exportar")
        .initial_name(format!("hwpulse-{}-{stamp}.csv", kind.slug()))
        .modal(true)
        .build();
    let Ok(file) = dialog.save_future(Some(&window.root)).await else {
        return; // cancelled
    };
    let format = Format::for_file_name(
        &file
            .basename()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
    );

    let mut histories = Vec::new();
    for metric in metrics
        .iter()
        .filter(|m| m.unit != Unit::None && ids.contains(&m.id))
    {
        match client.history(&metric.id, EXPORT_SECONDS).await {
            Ok(samples) if !samples.is_empty() => histories.push((metric, samples)),
            Ok(_) => {}
            Err(error) => glib::g_warning!("hwpulse", "cannot read history: {error}"),
        }
    }
    if histories.is_empty() {
        window.toast("No hay historial que exportar en esta página");
        return;
    }
    let series: Vec<Series<'_>> = histories
        .iter()
        .map(|(metric, samples)| Series {
            id: &metric.id,
            label: &metric.label,
            unit: metric.unit,
            samples,
        })
        .collect();
    let text = format.render(&series).into_bytes();
    let count = series.len();
    let written = file
        .replace_contents_future(text, None, false, gio::FileCreateFlags::REPLACE_DESTINATION)
        .await;
    match written {
        Ok(_) => window.toast(&format!("Historial de {count} métricas exportado")),
        Err((_, error)) => {
            glib::g_warning!("hwpulse", "cannot export: {error}");
            window.toast("No se pudo guardar el archivo");
        }
    }
}

/// The daemon restarted (an upgrade, systemd after a crash): its
/// subscriptions are gone, so the page subscribes again, and the metrics
/// are listed again.
async fn listen_restarts(window: Weak<MainWindow>, client: Client) {
    let Ok(mut restarts) = client.restarts().await else {
        return;
    };
    while restarts.next().await.is_some() {
        let Some(window) = window.upgrade() else {
            break;
        };
        let Ok(metrics) = client.metrics().await else {
            continue;
        };
        {
            let mut state = window.state.borrow_mut();
            state.metrics = metrics;
            // That id belonged to the daemon that left.
            state.subscription = None;
        }
        let current = window.state.borrow().current;
        window.rebuild_sidebar();
        window.select(current);
    }
}

async fn listen_changes(window: Weak<MainWindow>, client: Client) {
    let Ok(mut changes) = client.metrics_changed().await else {
        return;
    };
    while changes.next().await.is_some() {
        let Some(window) = window.upgrade() else {
            break;
        };
        let Ok(metrics) = client.metrics().await else {
            continue;
        };
        window.state.borrow_mut().metrics = metrics;
        let current = window.state.borrow().current;
        window.rebuild_sidebar();
        window.select(current);
    }
}
