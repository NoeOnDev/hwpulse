// SPDX-License-Identifier: GPL-3.0-or-later

//! The machine and its software: model, BIOS, operating system, kernel,
//! Secure Boot, NVIDIA PRIME mode and uptime. All read once at discovery
//! from public files, except the uptime.

use hwpulse_core::{Category, MetricDescriptor, Tier, Unit, Value};
use hwpulse_i18n::tr;

use crate::sysfs::{CachedFile, read_trimmed};
use crate::{ProviderError, Readings, SysRoot, descriptor, is_wanted};

const SECURE_BOOT_VAR: &str =
    "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";

/// Machine and software facts.
#[derive(Debug)]
pub struct SystemProvider {
    metrics: Vec<MetricDescriptor>,
    values: Vec<Option<Value>>,
    uptime: Option<(usize, CachedFile)>,
}

impl SystemProvider {
    pub fn discover(root: &SysRoot) -> Result<Option<Self>, ProviderError> {
        let mut metrics = Vec::new();
        let mut values = Vec::new();
        let dmi = |file: &str| {
            read_trimmed(&root.path(&format!("/sys/class/dmi/id/{file}"))).filter(|v| !v.is_empty())
        };
        let facts: [(&str, &str, Option<String>); 8] = [
            ("vendor", tr("Manufacturer"), dmi("sys_vendor")),
            ("model", tr("Model"), dmi("product_name")),
            ("board", tr("Motherboard"), dmi("board_name")),
            (
                "bios",
                "BIOS",
                dmi("bios_version").map(|v| match dmi("bios_date") {
                    Some(date) => format!("{v} ({date})"),
                    None => v,
                }),
            ),
            ("os", tr("Operating system"), os_name(root)),
            (
                "kernel",
                tr("Kernel"),
                read_trimmed(&root.path("/proc/sys/kernel/osrelease")),
            ),
            ("secure_boot", "Secure Boot", secure_boot(root)),
            ("prime", tr("Graphics mode (PRIME)"), prime_mode(root)),
        ];
        for (field, label, value) in facts {
            if let Some(value) = value
                && let Some(m) = descriptor(
                    &["system", field],
                    label.to_owned(),
                    Unit::None,
                    Category::System,
                    Tier::Slow,
                )
            {
                metrics.push(m);
                values.push(Some(Value::Text(value.into())));
            }
        }
        let uptime = CachedFile::open_optional(root.path("/proc/uptime")).and_then(|file| {
            let m = descriptor(
                &["system", "uptime"],
                tr("Uptime").into(),
                Unit::Seconds,
                Category::System,
                Tier::Slow,
            )?;
            metrics.push(m);
            values.push(None);
            Some((metrics.len() - 1, file))
        });
        if metrics.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            metrics,
            values,
            uptime,
        }))
    }
}

fn os_name(root: &SysRoot) -> Option<String> {
    let text = std::fs::read_to_string(root.path("/etc/os-release")).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim_matches('"').to_owned())
}

/// The EFI variable holds 4 attribute bytes and then 1 (on) or 0 (off).
fn secure_boot(root: &SysRoot) -> Option<String> {
    let bytes = std::fs::read(root.path(SECURE_BOOT_VAR)).ok()?;
    let enabled = *bytes.get(4)? == 1;
    Some(
        if enabled {
            tr("Enabled")
        } else {
            tr("Disabled")
        }
        .to_owned(),
    )
}

/// Ubuntu's `prime-select` stores the mode in `/etc/prime-discrete`.
fn prime_mode(root: &SysRoot) -> Option<String> {
    let mode = read_trimmed(&root.path("/etc/prime-discrete"))?;
    Some(
        match mode.as_str() {
            "on" => tr("NVIDIA (performance)"),
            "off" => tr("Intel (power saving)"),
            "on-demand" => tr("On demand"),
            other => other,
        }
        .to_owned(),
    )
}

impl crate::Provider for SystemProvider {
    fn name(&self) -> &'static str {
        "system"
    }

    fn tier(&self) -> Tier {
        Tier::Slow
    }

    fn metrics(&self) -> &[MetricDescriptor] {
        &self.metrics
    }

    fn read(&mut self, wanted: &[bool], out: &mut Readings) -> Result<(), ProviderError> {
        for (index, value) in self.values.iter().enumerate() {
            if is_wanted(wanted, Some(index))
                && let Some(value) = value
            {
                out.push(index, value.clone());
            }
        }
        if let Some((index, file)) = &mut self.uptime
            && is_wanted(wanted, Some(*index))
            && let Some(seconds) = file
                .read_str()?
                .split_ascii_whitespace()
                .next()
                .and_then(|v| v.parse::<f64>().ok())
        {
            out.number(*index, seconds);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{read_all, victus};

    #[test]
    fn reads_machine_facts() {
        let mut provider = SystemProvider::discover(&victus()).unwrap().unwrap();
        let values = read_all(&mut provider);
        let text = |id: &str| {
            values
                .iter()
                .find(|(i, _)| i == id)
                .map(|(_, v)| v.to_string())
        };
        assert_eq!(text("system.vendor").as_deref(), Some("HP"));
        assert_eq!(
            text("system.model").as_deref(),
            Some("Victus by HP Laptop 16-d0xxx")
        );
        assert_eq!(text("system.bios").as_deref(), Some("F.30 (07/28/2025)"));
    }

    #[test]
    fn secure_boot_and_prime() {
        let dir = tempfile::tempdir().unwrap();
        let root = SysRoot::new(dir.path());
        let var = root.path(SECURE_BOOT_VAR);
        std::fs::create_dir_all(var.parent().unwrap()).unwrap();
        std::fs::write(&var, [6, 0, 0, 0, 1]).unwrap();
        std::fs::create_dir_all(root.path("/etc")).unwrap();
        std::fs::write(root.path("/etc/prime-discrete"), "on-demand\n").unwrap();
        assert_eq!(secure_boot(&root).as_deref(), Some("Enabled"));
        assert_eq!(prime_mode(&root).as_deref(), Some("On demand"));
    }
}
