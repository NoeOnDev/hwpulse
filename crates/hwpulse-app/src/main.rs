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

use std::io::Write;
use std::ops::ControlFlow;

use adw::prelude::*;
use gtk::{gio, glib};
use hwpulse_i18n::tr;

use crate::page::PageKind;

pub(crate) const APP_ID: &str = "io.github.NoeOnDev.HwPulse";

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
    // Declared, so `--help` lists them and a mistyped option is an error
    // instead of a window that opens as if nothing had been asked.
    app.add_main_option(
        "page",
        glib::Char::from(b'p'),
        glib::OptionFlags::NONE,
        glib::OptionArg::String,
        tr("Open on this page (overview, cpu, memory, gpu, storage…)"),
        Some(tr("PAGE")),
    );
    app.add_main_option(
        "version",
        glib::Char::from(b'v'),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        tr("Show the version and exit"),
        None,
    );
    app.connect_handle_local_options(|_, options| {
        if options.contains("version") {
            // Nothing else to do if it cannot be written.
            writeln!(
                std::io::stdout(),
                "hwpulse-app {}",
                env!("CARGO_PKG_VERSION")
            )
            .ok();
            return ControlFlow::Break(glib::ExitCode::SUCCESS);
        }
        ControlFlow::Continue(())
    });
    // A second launch (e.g. from the panel menu) reaches this instance: it
    // presents the open window, on the requested page if there is one.
    app.connect_command_line(|app, command_line| {
        // The environment of the launch that sent the command line, not
        // this (first) instance's.
        let page = requested_page(&command_line.options_dict()).or_else(|| {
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
fn requested_page(options: &glib::VariantDict) -> Option<PageKind> {
    let name = options.lookup::<String>("page").ok().flatten()?;
    PageKind::from_slug(&name)
}

#[cfg(test)]
mod tests {
    use hwpulse_core::Category;

    use super::*;

    /// The options as `GLib` hands them over once it has parsed the command
    /// line: `--page=gpu` and `--page gpu` are both `page` → `gpu`.
    fn page(name: Option<&str>) -> Option<PageKind> {
        let options = glib::VariantDict::new(None);
        if let Some(name) = name {
            options.insert("page", name);
        }
        requested_page(&options)
    }

    #[test]
    fn page_option() {
        assert_eq!(page(None), None);
        assert_eq!(page(Some("gpu")), Some(PageKind::Category(Category::Gpu)));
        assert_eq!(page(Some("cpu")), Some(PageKind::Category(Category::Cpu)));
        // The process list is gone (ADR 0024).
        assert_eq!(page(Some("processes")), None);
        assert_eq!(page(Some("overview")), Some(PageKind::Overview));
        assert_eq!(page(Some("nothing")), None);
    }
}
