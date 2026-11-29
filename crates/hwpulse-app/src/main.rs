// SPDX-License-Identifier: GPL-3.0-or-later

//! HwPulse desktop app.

mod chart;
mod client;
mod format;
mod gpu_processes;
mod overview;
mod page;
mod peripherals;
mod prefs;
mod window;

use std::ffi::OsString;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::page::PageKind;

const APP_ID: &str = "io.github.NoeOnDev.HwPulse";

fn main() -> glib::ExitCode {
    // Before any text is built: the language of the interface.
    hwpulse_i18n::init();
    // zbus runs on Tokio, while GTK owns the main thread. One background
    // Tokio worker does the D-Bus I/O; the UI awaits its futures from the
    // GLib main loop (their wakers are thread-safe).
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("hwpulse-dbus")
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            glib::g_critical!("hwpulse", "cannot start the Tokio runtime: {error}");
            return glib::ExitCode::FAILURE;
        }
    };
    let _context = runtime.enter();

    let app = adw::Application::builder()
        .application_id(APP_ID)
        // The environment travels with a second launch's command line only
        // with SEND_ENVIRONMENT: the panel menu names the page there.
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE | gio::ApplicationFlags::SEND_ENVIRONMENT)
        .build();
    // A second launch (e.g. from the panel menu) reaches this instance: it
    // presents the open window, on the requested page if there is one.
    app.connect_command_line(|app, command_line| {
        // The environment of the launch that sent the command line, not
        // this (first) instance's.
        let page = requested_page(&command_line.arguments()).or_else(|| {
            command_line
                .getenv("HWPULSE_PAGE")
                .and_then(|name| PageKind::from_slug(name.as_str()))
        });
        window::present(app, page);
        glib::ExitCode::SUCCESS
    });
    app.connect_activate(|app| window::present(app, None));
    app.run()
}

/// The page named by `--page=<slug>` or `--page <slug>`, if valid.
fn requested_page(arguments: &[OsString]) -> Option<PageKind> {
    let mut arguments = arguments.iter().skip(1).filter_map(|a| a.to_str());
    while let Some(argument) = arguments.next() {
        let name = match argument.strip_prefix("--page") {
            Some("") => arguments.next(),
            Some(rest) => rest.strip_prefix('='),
            None => None,
        };
        if let Some(page) = name.and_then(PageKind::from_slug) {
            return Some(page);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use hwpulse_core::Category;

    use super::*;

    fn page(arguments: &[&str]) -> Option<PageKind> {
        let arguments: Vec<OsString> = arguments.iter().map(OsString::from).collect();
        requested_page(&arguments)
    }

    #[test]
    fn page_argument() {
        assert_eq!(page(&["hwpulse-app"]), None);
        assert_eq!(
            page(&["hwpulse-app", "--page=gpu"]),
            Some(PageKind::Category(Category::Gpu))
        );
        assert_eq!(
            page(&["hwpulse-app", "--page", "cpu"]),
            Some(PageKind::Category(Category::Cpu))
        );
        // The process list is gone (ADR 0024).
        assert_eq!(page(&["hwpulse-app", "--page", "processes"]), None);
        assert_eq!(
            page(&["hwpulse-app", "--page=overview"]),
            Some(PageKind::Overview)
        );
        assert_eq!(page(&["hwpulse-app", "--page=nothing"]), None);
        assert_eq!(page(&["hwpulse-app", "--page"]), None);
        assert_eq!(page(&["hwpulse-app", "--pages=gpu"]), None);
    }
}
