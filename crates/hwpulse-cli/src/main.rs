// SPDX-License-Identifier: GPL-3.0-or-later

//! HwPulse terminal client.

use clap::Parser;

/// Inspect the hardware metrics served by the HwPulse daemon.
#[derive(Debug, Parser)]
#[command(name = "hwpulse", version, about)]
struct Cli {}

fn main() {
    let _cli = Cli::parse();
}
