// SPDX-License-Identifier: GPL-3.0-or-later

//! Files the daemon keeps between runs (ADR 0006).
//!
//! - `$XDG_CONFIG_HOME/hwpulse/alerts.toml`: the user's alert choices,
//!   written only when a client changes a rule.
//! - `$XDG_CONFIG_HOME/hwpulse/daemon.toml`: daemon-wide choices (battery
//!   saver, ADR 0007), written only when a client changes one.
//! - `$XDG_STATE_HOME/hwpulse/counters.toml`: last values of the counters
//!   that alerts compare against (unexpected shutdowns), written only when
//!   one changes — a few times a year.
//!
//! Both are tiny TOML files written atomically (temporary file + rename). A
//! missing or unreadable file means defaults; it is never fatal.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::alerts::{Baseline, Settings};

/// Daemon-wide choices; `None` keeps the default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct DaemonSettings {
    /// Slower reads on battery (default: yes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) battery_saver: Option<bool>,
}

/// Where the daemon's files live.
#[derive(Debug, Clone)]
pub(crate) struct Paths {
    pub(crate) settings: PathBuf,
    pub(crate) daemon: PathBuf,
    pub(crate) baseline: PathBuf,
}

impl Paths {
    /// The XDG locations of the current user; `None` without `$HOME`.
    pub(crate) fn from_env() -> Option<Self> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let base = |variable: &str, fallback: &str| {
            std::env::var_os(variable)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| home.as_ref().map(|h| h.join(fallback)))
        };
        let config = base("XDG_CONFIG_HOME", ".config")?.join("hwpulse");
        Some(Self {
            settings: config.join("alerts.toml"),
            daemon: config.join("daemon.toml"),
            baseline: base("XDG_STATE_HOME", ".local/state")?.join("hwpulse/counters.toml"),
        })
    }

    pub(crate) fn load_settings(&self) -> Settings {
        load(&self.settings)
    }

    pub(crate) fn load_baseline(&self) -> Baseline {
        load(&self.baseline)
    }

    pub(crate) fn load_daemon(&self) -> DaemonSettings {
        load(&self.daemon)
    }

    pub(crate) fn save_daemon(&self, settings: &DaemonSettings) -> std::io::Result<()> {
        save(
            &self.daemon,
            "# HwPulse daemon settings. Edit with `hwpulse power` or the app.\n",
            settings,
        )
    }

    pub(crate) fn save_settings(&self, settings: &Settings) -> std::io::Result<()> {
        save(
            &self.settings,
            "# HwPulse alert settings. Edit with `hwpulse alerts set` or the app.\n",
            settings,
        )
    }

    pub(crate) fn save_baseline(&self, baseline: &Baseline) -> std::io::Result<()> {
        save(
            &self.baseline,
            "# Counters HwPulse compares against to detect new events.\n",
            baseline,
        )
    }
}

fn load<T: DeserializeOwned + Default>(path: &Path) -> T {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return T::default(),
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "cannot read; using defaults");
            return T::default();
        }
    };
    toml::from_str(&text).unwrap_or_else(|error| {
        tracing::warn!(%error, path = %path.display(), "invalid file; using defaults");
        T::default()
    })
}

fn save<T: Serialize>(path: &Path, header: &str, value: &T) -> std::io::Result<()> {
    let body = toml::to_string(value).map_err(std::io::Error::other)?;
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("path without a directory"))?;
    std::fs::create_dir_all(dir)?;
    let temporary = path.with_extension("toml.tmp");
    let mut file = std::fs::File::create(&temporary)?;
    file.write_all(header.as_bytes())?;
    file.write_all(body.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use crate::alerts::RuleSettings;

    use super::*;

    #[test]
    fn round_trips_and_tolerates_bad_files() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            settings: dir.path().join("config/hwpulse/alerts.toml"),
            daemon: dir.path().join("config/hwpulse/daemon.toml"),
            baseline: dir.path().join("state/hwpulse/counters.toml"),
        };
        assert_eq!(paths.load_settings(), Settings::default());

        let mut settings = Settings::default();
        settings.rules.insert(
            "cpu_temp".into(),
            RuleSettings {
                enabled: Some(true),
                threshold: Some(90.0),
            },
        );
        paths.save_settings(&settings).unwrap();
        assert_eq!(paths.load_settings(), settings);
        let text = std::fs::read_to_string(&paths.settings).unwrap();
        assert!(text.contains("[rules.cpu_temp]\nenabled = true\nthreshold = 90.0"));

        let mut baseline = Baseline::default();
        baseline
            .counters
            .insert("disk.nvme0n1.smart.unsafe_shutdowns".into(), 452.0);
        paths.save_baseline(&baseline).unwrap();
        assert_eq!(paths.load_baseline(), baseline);

        assert_eq!(paths.load_daemon(), DaemonSettings::default());
        let daemon = DaemonSettings {
            battery_saver: Some(false),
        };
        paths.save_daemon(&daemon).unwrap();
        assert_eq!(paths.load_daemon(), daemon);

        std::fs::write(&paths.settings, "rules = 3").unwrap();
        assert_eq!(paths.load_settings(), Settings::default());
    }
}
