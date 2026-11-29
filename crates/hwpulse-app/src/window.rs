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

use adw::prelude::*;
use futures_util::StreamExt;
use gtk::{gdk, gio, glib};

use hwpulse_core::export::{Format, Series};
use hwpulse_core::{Category, Unit};
use hwpulse_i18n::{tr, trf, trnf};

use crate::chart::WINDOW_SECONDS;
use crate::client::{Client, Metric};
use crate::gpu_processes;
use crate::page::{Page, PageKind};
use crate::peripherals;
use crate::prefs::{self, AppSettings};

/// How far back "Export history" goes (the daemon keeps 600 samples).
const EXPORT_SECONDS: u32 = 600;
/// How long a daemon that left the bus is waited for before saying so:
/// a restart (an upgrade, systemd after a crash) takes less.
const DAEMON_GRACE: std::time::Duration = std::time::Duration::from_secs(4);

const CSS: &str = "
.hwpulse-card { min-width: 240px; }
.hwpulse-chart { margin-top: 6px; }
/* The data wears the accent colour; text keeps the text colours. */
.hwpulse-plot { color: @accent_color; }
/* Battery meters: a bar thick enough to compare at a glance. */
.hwpulse-meter trough, .hwpulse-meter block { min-height: 8px; border-radius: 4px; }
/* The meters of the tiles (usage per thread, temperature per core). */
.hwpulse-level trough, .hwpulse-level block { min-height: 5px; border-radius: 3px; }
/* A temperature near its alert, and at it: the meter and the number.
   Some themes (Zorin) paint the meter with an image over its colour. */
levelbar.hwpulse-warning block.filled { background-color: @warning_bg_color; background-image: none; }
levelbar.hwpulse-critical block.filled { background-color: @error_bg_color; background-image: none; }
label.hwpulse-warning { color: @warning_color; }
label.hwpulse-critical { color: @error_color; }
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
    /// Page asked for on the command line before the sidebar was built.
    requested: Option<PageKind>,
    /// The fastest the visible page's data can change, whatever the
    /// interval asked for (fans are read every 2 s at most).
    page_interval_ms: u32,
    /// Whether the listeners of the daemon's signals are running: they
    /// are started once, however many times the connection is retried.
    listening: bool,
    /// Whether the daemon is on the bus, as far as its name says.
    daemon_gone: bool,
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

/// The component icons (`hwpulse-cpu-symbolic`…) come with the app's
/// package, in `hwpulse/icons` of the data directories. An installation
/// for development has them in the extension's directory instead, and a
/// development build also finds them in the repository. Each of those
/// directories is laid out as an icon theme
/// (`icons/hicolor/scalable/status/`): GTK only recolours symbolic icons it
/// finds through a theme, so icons placed directly in a search path stay
/// dark on a dark background.
fn add_icon_paths(display: &gdk::Display) {
    const EXTENSION: &str = "gnome-shell/extensions/hwpulse@noeondev.github.io/icons";
    let theme = gtk::IconTheme::for_display(display);
    let data_dirs: Vec<std::path::PathBuf> = std::iter::once(glib::user_data_dir())
        .chain(glib::system_data_dirs())
        .collect();
    let mut candidates: Vec<std::path::PathBuf> = ["hwpulse/icons", EXTENSION]
        .into_iter()
        .flat_map(|icons| data_dirs.iter().map(move |dir| dir.join(icons)))
        .collect();
    if cfg!(debug_assertions) {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        candidates.push(manifest.join("../../extension/hwpulse@noeondev.github.io/icons"));
        // The app's own icon, which a package installs in the icon theme.
        candidates.push(manifest.join("../../packaging/icons"));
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
    // The icon of the window where the desktop file is not looked at (X11).
    gtk::Window::set_default_icon_name(crate::APP_ID);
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
        Some(reason) => trf(
            "{}: updates every {} s",
            &[&reason, &prefs::seconds_text(interval_ms * 2)],
        ),
        None => trf("Updates every {} s", &[&prefs::seconds_text(interval_ms)]),
    }
}

/// Why intervals are doubled, from `GetPowerState`.
fn saving_reason((on_battery, saver, power_saver): (bool, bool, bool)) -> Option<&'static str> {
    match (saver, on_battery, power_saver) {
        (true, true, _) => Some(tr("On battery")),
        // The power profile of the desktop.
        (true, false, true) => Some(tr("Power saver")),
        _ => None,
    }
}

fn main_menu() -> gtk::MenuButton {
    let menu = gio::Menu::new();
    menu.append(Some(tr("Preferences")), Some("win.preferences"));
    menu.append(Some(tr("About HwPulse")), Some("win.about"));
    gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .tooltip_text(tr("Main menu"))
        .menu_model(&menu)
        .primary(true)
        .build()
}

fn show_about(parent: &adw::ApplicationWindow) {
    adw::AboutDialog::builder()
        .application_name("HwPulse")
        .application_icon(crate::APP_ID)
        .version(env!("CARGO_PKG_VERSION"))
        .comments(tr(
            "Temperatures, usage, power and batteries of your hardware in real time, without wearing it down.",
        ))
        .license_type(gtk::License::Gpl30)
        .developer_name("NoeOnDev")
        .website(env!("CARGO_PKG_REPOSITORY"))
        .issue_url(concat!(env!("CARGO_PKG_REPOSITORY"), "/issues"))
        .build()
        .present(Some(parent));
}

impl MainWindow {
    fn build(app: &adw::Application) -> Self {
        let sidebar = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .build();
        // A small heading where a new group starts (Hardware, System…).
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
            .title(tr("Overview"))
            .child(&toolbar(
                &adw::WindowTitle::new(tr("Connecting…"), ""),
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
                // They are the daemon's to keep: say why nothing opens.
                window.toast(tr("The HwPulse daemon is not responding"));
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
            // One window: closing it is quitting.
            app.set_accels_for_action("window.close", &["<Control>w", "<Control>q"]);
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
        // In a narrow window, going back to the list and choosing the same
        // page again selects nothing new: show it all the same.
        let weak = Rc::downgrade(self);
        self.sidebar.connect_row_activated(move |_, _| {
            if let Some(window) = weak.upgrade() {
                window.split.set_show_content(true);
            }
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
            refresh_text(self.interval_shown(), self.state.borrow().saving)
        } else {
            String::new()
        };
        let heading = adw::WindowTitle::new(title, &subtitle);
        let export = live.then(|| {
            let button = gtk::Button::builder()
                .icon_name("document-save-symbolic")
                .tooltip_text(tr("Export history"))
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

    fn update_subtitle(&self) {
        let (title, saving) = {
            let state = self.state.borrow();
            (state.title.clone(), state.saving)
        };
        if let Some(title) = title {
            title.set_subtitle(&refresh_text(self.interval_shown(), saving));
        }
    }

    /// The interval the visible page really refreshes at: the one of the
    /// preferences, or the page's own when its data cannot come that often.
    fn interval_shown(&self) -> u32 {
        self.settings
            .interval_ms()
            .max(self.state.borrow().page_interval_ms)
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
        self.show_unavailable();
    }

    /// The page shown instead of data that nobody is sending.
    fn show_unavailable(self: &Rc<Self>) {
        // Whatever was being read is over; a late answer must not bring
        // the old page back.
        {
            let mut state = self.state.borrow_mut();
            state.generation += 1;
            state.subscription = None;
            state.page = None;
        }
        let retry = gtk::Button::builder()
            .label(tr("Retry"))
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
            .title(tr("The HwPulse daemon is not responding"))
            .description(tr(
                "Check that the hwpulse-daemon package is installed and that its service is running (systemctl --user status hwpulsed), then try again.",
            ))
            .child(&retry)
            .build();
        self.set_content("HwPulse", false, &status);
    }
}

async fn start(window: Rc<MainWindow>) {
    // A retry keeps the connection it has: the listeners started with it
    // are the ones the daemon's signals reach.
    let existing = window.state.borrow().client.clone();
    let client = match existing {
        Some(client) => client,
        None => match Client::connect().await {
            Ok(client) => client,
            Err(error) => return window.show_error(&error),
        },
    };
    let metrics = match client.metrics().await {
        Ok(metrics) => metrics,
        Err(error) => return window.show_error(&error),
    };
    let listening = {
        let mut state = window.state.borrow_mut();
        state.client = Some(client.clone());
        state.metrics = metrics;
        state.daemon_gone = false;
        std::mem::replace(&mut state.listening, true)
    };
    if !listening {
        glib::spawn_future_local(listen_samples(Rc::downgrade(&window), client.clone()));
        glib::spawn_future_local(listen_changes(Rc::downgrade(&window), client.clone()));
        glib::spawn_future_local(listen_restarts(Rc::downgrade(&window), client.clone()));
        glib::spawn_future_local(listen_alerts(Rc::downgrade(&window), client.clone()));
        glib::spawn_future_local(listen_power(Rc::downgrade(&window), client));
    }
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
    let page = Rc::new(Page::build(kind, &metrics));
    window.state.borrow_mut().page_interval_ms = page.fastest_interval_ms();
    window.set_content(title, page.is_live(), page.widget());
    let weak = Rc::downgrade(&window);
    page.connect_open(move |kind| {
        if let Some(window) = weak.upgrade() {
            window.select(Some(kind));
        }
    });
    if kind == PageKind::Category(Category::Cpu) {
        glib::spawn_future_local(set_cpu_temp_alert(Rc::clone(&window), Rc::clone(&page)));
    }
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
/// A page with GPU process lists also polls them.
async fn activate(window: &Rc<MainWindow>, page: &Rc<Page>, client: &Client, generation: u64) {
    if page.has_gpu_processes() {
        glib::spawn_future_local(poll_gpu_processes(
            Rc::downgrade(window),
            Rc::clone(page),
            client.clone(),
            generation,
        ));
    }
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

/// Id of the alert rule that watches the processor's temperature.
const CPU_TEMP_RULE: &str = "cpu_temp";

/// Tells the Processor page the threshold of its temperature alert, which
/// colours the temperatures of the cores.
async fn set_cpu_temp_alert(window: Rc<MainWindow>, page: Rc<Page>) {
    let Some(client) = window.state.borrow().client.clone() else {
        return;
    };
    match client.alert_rules().await {
        Ok(rules) => {
            let threshold = rules
                .iter()
                .find(|rule| rule.0 == CPU_TEMP_RULE && rule.2)
                .map(|rule| rule.5);
            page.set_cpu_temp_alert(threshold);
        }
        Err(error) => glib::g_warning!("hwpulse", "cannot read the alert rules: {error}"),
    }
}

/// Adds "Configure peripherals" to the Peripherals page.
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
    let (client, subscription, page, generation, paused) = {
        let mut state = window.state.borrow_mut();
        state.generation += 1;
        (
            state.client.clone(),
            state.subscription.take(),
            state.page.clone(),
            state.generation,
            state.paused,
        )
    };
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
        Ok(()) => window.toast(tr("Self-test started: it takes a few minutes")),
        Err(error) => {
            button.set_sensitive(true);
            let text = error.to_string();
            glib::g_warning!("hwpulse", "self-test not started: {text}");
            // The name of the D-Bus error and the daemon's own error text,
            // which is not translated.
            window.toast(if text.contains("AccessDenied") {
                tr("Self-test canceled: the password was not given")
            } else if text.contains("already running") {
                tr("A self-test is already running")
            } else {
                tr("Could not start the self-test")
            });
        }
    }
}

/// Refreshes the page's GPU process lists every
/// [`gpu_processes::INTERVAL`] until the page changes, the window is
/// minimized or the refresh interval changes (all bump the generation).
async fn poll_gpu_processes(
    window: Weak<MainWindow>,
    page: Rc<Page>,
    client: Client,
    generation: u64,
) {
    let current = || {
        window
            .upgrade()
            .is_some_and(|w| w.state.borrow().generation == generation)
    };
    while current() {
        match client.gpu_processes().await {
            Ok(list) if current() => page.show_gpu_processes(&list),
            Ok(_) => break,
            Err(error) => {
                // The next activation (another page, a restarted daemon)
                // tries again.
                glib::g_warning!("hwpulse", "cannot read the GPU processes: {error}");
                break;
            }
        }
        glib::timeout_future(gpu_processes::INTERVAL).await;
    }
}

async fn set_paused(window: Rc<MainWindow>, paused: bool) {
    let (client, subscription, page, generation) = {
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
        )
    };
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

/// A threshold changed in the preferences (or from the terminal): the
/// Processor page, if it is the one on screen, colours by the new one.
async fn listen_alerts(window: Weak<MainWindow>, client: Client) {
    let Ok(mut changes) = client.alerts_changed().await else {
        return;
    };
    while changes.next().await.is_some() {
        let Some(window) = window.upgrade() else {
            break;
        };
        let page = {
            let state = window.state.borrow();
            (state.current == Some(PageKind::Category(Category::Cpu)))
                .then(|| state.page.clone())
                .flatten()
        };
        if let Some(page) = page {
            set_cpu_temp_alert(window, page).await;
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
        .map_or_else(|_| "history".to_owned(), |s| s.to_string());
    let dialog = gtk::FileDialog::builder()
        .title(tr("Export history"))
        .accept_label(tr("Export"))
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
        window.toast(tr("There is no history to export on this page"));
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
    let count = u64::try_from(series.len()).unwrap_or(u64::MAX);
    let written = file
        .replace_contents_future(text, None, false, gio::FileCreateFlags::REPLACE_DESTINATION)
        .await;
    match written {
        Ok(_) => window.toast(&trnf(
            "History of {} metric exported",
            "History of {} metrics exported",
            count,
            &[&count],
        )),
        Err((_, error)) => {
            glib::g_warning!("hwpulse", "cannot export: {error}");
            window.toast(tr("Could not save the file"));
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
    while let Some(present) = restarts.next().await {
        let Some(window) = window.upgrade() else {
            break;
        };
        window.state.borrow_mut().daemon_gone = !present;
        if !present {
            // It left. An upgrade or a crash brings it back in a moment;
            // if it does not come back, the values on screen are not live
            // and must not stay as if they were.
            let weak = Rc::downgrade(&window);
            glib::spawn_future_local(async move {
                glib::timeout_future(DAEMON_GRACE).await;
                if let Some(window) = weak.upgrade()
                    && window.state.borrow().daemon_gone
                {
                    window.show_unavailable();
                }
            });
            continue;
        }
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

/// What the page in `kind` is built from: its metrics, as listed.
fn page_inputs(kind: Option<PageKind>, metrics: &[Metric]) -> Vec<(&str, &str)> {
    metrics
        .iter()
        .filter(|metric| match kind {
            Some(PageKind::Category(category)) => metric.category == Some(category),
            // The overview picks from every group.
            Some(PageKind::Overview) | None => true,
        })
        .map(|metric| (metric.id.as_str(), metric.label.as_str()))
        .collect()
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
        // A device plugged in elsewhere (a USB stick while the processor
        // is on screen) changes neither the list of pages nor this page:
        // rebuilding it would lose its place and reload its charts.
        let (current, untouched) = {
            let state = window.state.borrow();
            let untouched = PageKind::available(&metrics) == state.pages
                && page_inputs(state.current, &metrics)
                    == page_inputs(state.current, &state.metrics);
            (state.current, untouched)
        };
        window.state.borrow_mut().metrics = metrics;
        if untouched {
            continue;
        }
        window.rebuild_sidebar();
        window.select(current);
    }
}
