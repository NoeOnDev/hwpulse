// SPDX-License-Identifier: GPL-3.0-or-later

//! HwPulse user daemon.

use tracing_subscriber::EnvFilter;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        bus_name = hwpulse_proto::DAEMON_BUS_NAME,
        "hwpulsed skeleton: no providers yet"
    );
}
