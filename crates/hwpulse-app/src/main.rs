// SPDX-License-Identifier: GPL-3.0-or-later

//! HwPulse desktop app.

mod chart;
mod client;
mod format;
mod page;
mod peripherals;
mod prefs;
mod processes;
mod window;

use adw::prelude::*;
use gtk::glib;

const APP_ID: &str = "dev.hwpulse.HwPulse";

fn main() -> glib::ExitCode {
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

    let app = adw::Application::builder().application_id(APP_ID).build();
    // A second launch (e.g. from the panel menu) presents the open window.
    app.connect_activate(window::present);
    app.run()
}
