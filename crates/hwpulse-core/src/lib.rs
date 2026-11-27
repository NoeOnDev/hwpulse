// SPDX-License-Identifier: GPL-3.0-or-later

//! Core domain model of HwPulse.
//!
//! This crate defines what a metric *is* (identifier, unit, value, sampling
//! tier) and the in-memory history buffers. It performs no I/O and has no
//! knowledge of D-Bus, sysfs or GTK, so every other crate can depend on it
//! and it can be tested in isolation.

pub mod export;
mod history;
mod id;
mod metric;

pub use history::{History, Sample};
pub use id::{InvalidMetricId, MetricId, pattern_matches, sanitize_segment};
pub use metric::{Category, MetricDescriptor, Tier, Unit, Value};
