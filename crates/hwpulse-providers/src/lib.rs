// SPDX-License-Identifier: GPL-3.0-or-later

//! Hardware data providers.
//!
//! Each provider reads one source (for example `coretemp` in sysfs, NVML or
//! UPower) and turns it into `hwpulse-core` metrics. Providers never spawn
//! processes and read every path relative to a configurable root, so tests
//! can run them against the captured fixtures in `fixtures/`.
