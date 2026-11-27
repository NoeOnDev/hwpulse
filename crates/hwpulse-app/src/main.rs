// SPDX-License-Identifier: GPL-3.0-or-later

//! HwPulse desktop app.

use adw::prelude::*;
use gtk::glib;

const APP_ID: &str = "dev.hwpulse.HwPulse";

fn main() -> glib::ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(build_window);
    app.run()
}

fn build_window(app: &adw::Application) {
    let status = adw::StatusPage::builder()
        .icon_name("utilities-system-monitor-symbolic")
        .title("HwPulse")
        .description(format!(
            "Esqueleto de la Fase 0 · daemon: {}",
            hwpulse_proto::DAEMON_BUS_NAME
        ))
        .build();

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&status));

    adw::ApplicationWindow::builder()
        .application(app)
        .title("HwPulse")
        .default_width(900)
        .default_height(600)
        .content(&toolbar)
        .build()
        .present();
}
