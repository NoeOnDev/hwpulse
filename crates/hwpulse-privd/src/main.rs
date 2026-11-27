// SPDX-License-Identifier: GPL-3.0-or-later

//! HwPulse privileged service.
//!
//! Runs as the dedicated `hwpulse` system user with the minimum capabilities
//! it needs, and only ever exposes read-only data.

use tracing_subscriber::EnvFilter;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        bus_name = hwpulse_proto::PRIVILEGED_BUS_NAME,
        "hwpulse-privd skeleton: no sources yet"
    );
}
