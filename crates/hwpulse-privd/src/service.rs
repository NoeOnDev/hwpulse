// SPDX-License-Identifier: GPL-3.0-or-later

//! The `io.github.NoeOnDev.HwPulse.Privileged1` interface on the system bus: read-only
//! data.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use hwpulse_proto::{MemoryArrayInfo, MemoryModuleInfo};
use zbus::interface;

use crate::dmi::Memory;
use crate::pmu::GpuEngines;
use crate::rapl::Rapl;

/// Hardware sources, opened once at start-up.
#[derive(Debug)]
pub(crate) struct Sources {
    pub(crate) rapl: Rapl,
    pub(crate) engines: GpuEngines,
    pub(crate) memory: Memory,
}

pub(crate) struct Service {
    pub(crate) sources: Arc<Mutex<Sources>>,
    /// Time of the last call, to exit when nobody uses the service.
    pub(crate) last_call: Arc<Mutex<Instant>>,
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every update is a plain assignment; a panic cannot leave it half-done.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Service {
    fn touch(&self) -> MutexGuard<'_, Sources> {
        *lock(&self.last_call) = Instant::now();
        lock(&self.sources)
    }
}

#[interface(name = "io.github.NoeOnDev.HwPulse.Privileged1")]
impl Service {
    fn get_capabilities(&self) -> (Vec<String>, Vec<String>, u32) {
        let sources = self.touch();
        (
            sources
                .rapl
                .domains()
                .into_iter()
                .map(str::to_owned)
                .collect(),
            sources
                .engines
                .engines()
                .into_iter()
                .map(str::to_owned)
                .collect(),
            u32::try_from(sources.memory.modules.len()).unwrap_or(u32::MAX),
        )
    }

    fn get_power(&self) -> HashMap<String, f64> {
        let now = Instant::now();
        self.touch()
            .rapl
            .power(now)
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect()
    }

    fn get_gpu_engines(&self) -> HashMap<String, f64> {
        let now = Instant::now();
        self.touch()
            .engines
            .busy(now)
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect()
    }

    fn get_memory(&self) -> (MemoryArrayInfo, Vec<MemoryModuleInfo>) {
        let sources = self.touch();
        let memory = &sources.memory;
        let array = (
            memory.array.max_capacity_bytes.unwrap_or(0),
            memory.array.slots.unwrap_or(0),
            memory.array.error_correction.unwrap_or_default().to_owned(),
        );
        let modules = memory
            .modules
            .iter()
            .map(|m| {
                (
                    m.locator.clone(),
                    m.bank.clone(),
                    m.size_bytes,
                    m.kind.unwrap_or_default().to_owned(),
                    m.form_factor.unwrap_or_default().to_owned(),
                    m.speed_mts.unwrap_or(0),
                    m.configured_speed_mts.unwrap_or(0),
                    m.manufacturer.clone(),
                    m.part_number.clone(),
                    m.rank.unwrap_or(0),
                    m.configured_voltage_mv.unwrap_or(0),
                )
            })
            .collect();
        (array, modules)
    }
}
