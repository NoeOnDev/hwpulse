// SPDX-License-Identifier: GPL-3.0-or-later

//! D-Bus contract between the HwPulse processes.
//!
//! The daemon, the CLI and the app depend on this crate instead of on each
//! other, so the wire format is defined in exactly one place. The GNOME Shell
//! extension mirrors these names in JavaScript.

/// Well-known name of the user daemon on the session bus.
pub const DAEMON_BUS_NAME: &str = "dev.hwpulse.Daemon";

/// Object path where the user daemon exports its interface.
pub const DAEMON_OBJECT_PATH: &str = "/dev/hwpulse/Daemon";

/// Well-known name of the privileged service on the system bus.
pub const PRIVILEGED_BUS_NAME: &str = "dev.hwpulse.Privileged";

/// Object path where the privileged service exports its interface.
pub const PRIVILEGED_OBJECT_PATH: &str = "/dev/hwpulse/Privileged";
