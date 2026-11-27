// SPDX-License-Identifier: GPL-3.0-or-later

//! Main window: sidebar of pages, the visible page, and the subscription
//! that follows it.
//!
//! Only the page on screen is subscribed, at [`PAGE_INTERVAL_MS`]. Switching
//! pages moves the subscription; minimizing the window cancels it; closing
//! the app disconnects from the bus, which makes the daemon drop it.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use futures_util::StreamExt;
use gtk::{gdk, glib};

use hwpulse_core::Category;

use crate::chart::WINDOW_SECONDS;
use crate::client::{Client, Metric};
use crate::page::{Page, PageKind};

/// Refresh interval of the visible page.
const PAGE_INTERVAL_MS: u32 = 500;

const CSS: &str = "
.hwpulse-card { min-width: 240px; }
.hwpulse-chart { margin-top: 6px; }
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
}

struct MainWindow {
    root: adw::ApplicationWindow,
    split: adw::NavigationSplitView,
    sidebar: gtk::ListBox,
    content: adw::NavigationPage,
    state: RefCell<State>,
}

/// Shows the existing window or creates it.
pub(crate) fn present(app: &adw::Application) {
    if let Some(window) = app.active_window() {
        window.present();
        return;
    }
    load_css();
    let window = Rc::new(MainWindow::build(app));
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
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

fn toolbar(title: &str, subtitle: &str, child: &impl IsA<gtk::Widget>) -> adw::ToolbarView {
    let header = adw::HeaderBar::builder()
        .title_widget(&adw::WindowTitle::new(title, subtitle))
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(child));
    view
}

impl MainWindow {
    fn build(app: &adw::Application) -> Self {
        let sidebar = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .build();
        let sidebar_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&sidebar)
            .build();
        let sidebar_page = adw::NavigationPage::builder()
            .title("HwPulse")
            .child(&toolbar("HwPulse", "", &sidebar_scroll))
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
            .child(&toolbar("Conectando…", "", &spinner))
            .build();

        let split = adw::NavigationSplitView::builder()
            .sidebar(&sidebar_page)
            .content(&content)
            .min_sidebar_width(180.0)
            .max_sidebar_width(240.0)
            .build();

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("HwPulse")
            .default_width(1100)
            .default_height(780)
            .width_request(360)
            .height_request(420)
            .content(&split)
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
            split,
            sidebar,
            content,
            state: RefCell::new(State::default()),
        }
    }

    fn connect_signals(self: &Rc<Self>) {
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

        // Stop reading while minimized; resume (with history) when restored.
        let weak = Rc::downgrade(self);
        self.root.connect_realize(move |widget| {
            let Some(toplevel) = widget.surface().and_downcast::<gdk::Toplevel>() else {
                return;
            };
            let weak = Weak::clone(&weak);
            toplevel.connect_state_notify(move |toplevel| {
                let minimized = toplevel.state().contains(gdk::ToplevelState::MINIMIZED);
                if let Some(window) = weak.upgrade() {
                    glib::spawn_future_local(set_paused(window, minimized));
                }
            });
        });
    }

    fn set_content(&self, title: &str, child: &impl IsA<gtk::Widget>) {
        self.content.set_title(title);
        self.content
            .set_child(Some(&toolbar(title, "Se actualiza cada 0,5 s", child)));
    }

    fn rebuild_sidebar(&self) {
        while let Some(row) = self.sidebar.row_at_index(0) {
            self.sidebar.remove(&row);
        }
        let pages = PageKind::available(&self.state.borrow().metrics);
        for (_, title) in &pages {
            let label = gtk::Label::builder()
                .label(*title)
                .xalign(0.0)
                .margin_top(6)
                .margin_bottom(6)
                .margin_start(6)
                .build();
            self.sidebar.append(&label);
        }
        self.state.borrow_mut().pages = pages;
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
        self.set_content("HwPulse", &status);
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
    glib::spawn_future_local(listen_changes(Rc::downgrade(&window), client));
    window.rebuild_sidebar();
    // HWPULSE_PAGE=cpu (a category wire name) opens that page first; used to
    // take screenshots of a given page during development.
    let requested = std::env::var("HWPULSE_PAGE")
        .ok()
        .and_then(|name| Category::from_wire(&name))
        .map(PageKind::Category);
    let current = window.state.borrow().current.or(requested);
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
    let page = Rc::new(Page::build(kind, &metrics));
    window.set_content(title, page.widget());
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
    match client.subscribe(page.ids(), PAGE_INTERVAL_MS).await {
        Ok(id) if stale() => {
            client.unsubscribe(id).await.ok();
        }
        Ok(id) => window.state.borrow_mut().subscription = Some(id),
        Err(error) => glib::g_warning!("hwpulse", "cannot subscribe: {error}"),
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
