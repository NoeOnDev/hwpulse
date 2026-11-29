// SPDX-License-Identifier: GPL-3.0-or-later

//! Logitech settings the user can change from the app (ADR 0011): DPI,
//! report rate, onboard profiles, `SmartShift`, wheel direction and Fn keys.
//!
//! Each setting is read with the device's "get" function, validated against
//! what the device itself reports (DPI range, supported rates…), written
//! with the matching "set" function and read back to confirm. Writes only
//! happen when the user asks for them.

use hwpulse_i18n::{mark, tr, trc};

use crate::hidpp::{self, Device, DpiChoices, feature};

/// How a setting is edited.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingKind {
    /// A whole number in `min..=max`, multiple of `step` from `min`.
    Number { min: f64, max: f64, step: f64 },
    /// One of these texts.
    Choice(Vec<String>),
    /// `true` or `false`.
    Toggle,
}

/// One changeable setting of one device, with its current value.
#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    /// Peripheral id segment (`mx_master_4`), as in `peripheral.<id>.*`.
    pub device: String,
    pub device_name: String,
    pub key: &'static str,
    pub label: &'static str,
    pub kind: SettingKind,
    /// `"3200"`, `"1000 Hz"`, `"true"`…
    pub value: String,
    /// Why it cannot be changed right now; `None` when it can.
    pub locked: Option<&'static str>,
    /// Short help shown under the label.
    pub note: &'static str,
}

/// Why a setting was not changed.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SettingError {
    #[error("unknown device {0}")]
    UnknownDevice(String),
    #[error("{0} has no setting {1}")]
    UnknownSetting(String, String),
    #[error("invalid value {0:?}")]
    InvalidValue(String),
    #[error("{0}")]
    Locked(&'static str),
    #[error("the device did not answer (asleep or out of range)")]
    NoAnswer,
    #[error("the device did not keep the new value")]
    NotApplied,
    #[error("HwPulse is not watching Logitech devices")]
    Unavailable,
}

const LOCKED_BY_PROFILES: &str = mark("Turn off the onboard profiles to change it");

/// The two modes of a `SmartShift` wheel, as the choices of its setting.
fn ratchet() -> &'static str {
    tr("Ratchet")
}

fn free() -> &'static str {
    trc("wheel", "Free")
}

/// The changeable settings a device offers.
pub(crate) fn read_settings(device: &mut Device, id: &str, name: &str) -> Vec<Setting> {
    let mut found = Found {
        id,
        name,
        list: Vec::new(),
    };
    read_pointer(device, &mut found);
    read_wheel(device, &mut found);
    read_keys(device, &mut found);
    found.list
}

/// Collects the settings of one device.
struct Found<'a> {
    id: &'a str,
    name: &'a str,
    list: Vec<Setting>,
}

impl Found<'_> {
    fn add(
        &mut self,
        key: &'static str,
        label: &'static str,
        kind: SettingKind,
        value: String,
        locked: Option<&'static str>,
        note: &'static str,
    ) {
        self.list.push(Setting {
            device: self.id.to_owned(),
            device_name: self.name.to_owned(),
            key,
            label,
            kind,
            value,
            locked,
            note,
        });
    }
}

/// Onboard profiles, DPI and report rate.
fn read_pointer(device: &mut Device, found: &mut Found<'_>) {
    let onboard = device
        .feature_call(feature::ONBOARD_PROFILES, 2, &[])
        .and_then(|mode| mode.first().copied());
    if let Some(mode) = onboard {
        found.add(
            "onboard_profiles",
            tr("Onboard profiles"),
            SettingKind::Toggle,
            (mode == 1).to_string(),
            None,
            tr("Active: the mouse uses the sensitivity and the rate stored in its memory"),
        );
    }
    if let (Some(choices), Some(current)) = (
        device
            .feature_call(feature::ADJUSTABLE_DPI, 1, &[0])
            .as_deref()
            .and_then(hidpp::parse_dpi_list),
        device
            .feature_call(feature::ADJUSTABLE_DPI, 2, &[0])
            .as_deref()
            .and_then(hidpp::parse_dpi),
    ) {
        let kind = match choices {
            DpiChoices::Range { min, max, step } => SettingKind::Number {
                min: f64::from(min),
                max: f64::from(max),
                step: f64::from(step),
            },
            DpiChoices::List(values) => {
                SettingKind::Choice(values.iter().map(ToString::to_string).collect())
            }
        };
        found.add(
            "dpi",
            tr("Sensitivity (DPI)"),
            kind,
            current.to_string(),
            None,
            tr("More DPI moves the pointer farther with the same movement"),
        );
    }
    if let Some(index) = device.feature(feature::REPORT_RATE)
        && let Some(current) = device
            .call(index, 1, &[])
            .as_deref()
            .and_then(hidpp::parse_report_rate)
    {
        let rates = device
            .call(index, 0, &[])
            .map_or_else(Vec::new, |reply| hidpp::parse_report_rates(&reply));
        found.add(
            "report_rate",
            tr("Polling rate"),
            SettingKind::Choice(rates.iter().map(|hz| format!("{hz} Hz")).collect()),
            format!("{current} Hz"),
            (onboard == Some(1)).then(|| tr(LOCKED_BY_PROFILES)),
            tr("Higher: faster response and somewhat more battery use"),
        );
    }
}

/// `SmartShift` and wheel direction.
fn read_wheel(device: &mut Device, found: &mut Found<'_>) {
    if let Some(reply) = device.feature_call(feature::SMART_SHIFT_ENHANCED, 1, &[])
        && let [mode, threshold, force, ..] = reply.as_slice()
    {
        let mode = if *mode == 2 { ratchet() } else { free() };
        found.add(
            "smartshift_mode",
            tr("Wheel mode"),
            SettingKind::Choice(vec![ratchet().to_owned(), free().to_owned()]),
            mode.to_owned(),
            None,
            tr("Ratchet: with steps; free: spins without resistance"),
        );
        found.add(
            "smartshift_threshold",
            tr("SmartShift: speed to switch to free spin"),
            SettingKind::Number {
                min: 1.0,
                max: 50.0,
                step: 1.0,
            },
            threshold.min(&50).to_string(),
            None,
            tr("Lower: switches to free spin with a gentler push"),
        );
        if *force > 0 {
            found.add(
                "smartshift_force",
                tr("Ratchet force (%)"),
                SettingKind::Number {
                    min: 1.0,
                    max: 100.0,
                    step: 1.0,
                },
                force.to_string(),
                None,
                tr("Resistance of each step of the wheel"),
            );
        }
    }
    if let Some(mode) = device
        .feature_call(feature::HIRES_WHEEL, 1, &[])
        .and_then(|reply| reply.first().copied())
    {
        found.add(
            "scroll_invert",
            tr("Invert scrolling"),
            SettingKind::Toggle,
            (mode & 0x04 != 0).to_string(),
            None,
            tr("“Natural” scrolling, as on a touchpad"),
        );
    }
}

/// Fn keys (stored per Easy-Switch channel).
fn read_keys(device: &mut Device, found: &mut Found<'_>) {
    if let Some(host) = current_host(device)
        && let Some(state) = device
            .feature_call(feature::FN_INVERSION, 0, &[host])
            .and_then(|reply| reply.get(1).copied())
    {
        found.add(
            "fn_direct",
            tr("F1–F12 without pressing Fn"),
            SettingKind::Toggle,
            (state == 0).to_string(),
            None,
            tr("Off: the keys do their special functions (brightness, volume…)"),
        );
    }
}

/// The Easy-Switch channel in use (0-based), where per-host settings live.
fn current_host(device: &mut Device) -> Option<u8> {
    device
        .feature_call(feature::CHANGE_HOST, 0, &[])
        .and_then(|reply| reply.get(1).copied())
}

/// What a valid new value means, before it is written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Parsed {
    Number(u16),
    /// Index in the setting's choices.
    Choice(usize),
    Toggle(bool),
}

/// Checks `value` against what the setting accepts.
pub(crate) fn validate(setting: &Setting, value: &str) -> Result<Parsed, SettingError> {
    if let Some(reason) = setting.locked {
        return Err(SettingError::Locked(reason));
    }
    let invalid = || SettingError::InvalidValue(value.to_owned());
    match &setting.kind {
        SettingKind::Number { min, max, step } => {
            let number: u16 = value.trim().parse().map_err(|_| invalid())?;
            let n = f64::from(number);
            let on_step = ((n - min) / step).fract() == 0.0;
            if n < *min || n > *max || !on_step {
                return Err(invalid());
            }
            Ok(Parsed::Number(number))
        }
        SettingKind::Choice(choices) => choices
            .iter()
            .position(|c| c == value)
            .map(Parsed::Choice)
            .ok_or_else(invalid),
        SettingKind::Toggle => match value {
            "true" => Ok(Parsed::Toggle(true)),
            "false" => Ok(Parsed::Toggle(false)),
            _ => Err(invalid()),
        },
    }
}

/// Writes a validated value and reads it back.
pub(crate) fn apply(
    device: &mut Device,
    setting: &Setting,
    value: &str,
) -> Result<(), SettingError> {
    let parsed = validate(setting, value)?;
    let answer = |reply: Option<Vec<u8>>| reply.ok_or(SettingError::NoAnswer);
    let confirm = |ok: bool| {
        if ok {
            Ok(())
        } else {
            Err(SettingError::NotApplied)
        }
    };
    match (setting.key, parsed) {
        ("dpi", _) => {
            // A range or a list of numbers: either way `value` is the DPI.
            let dpi: u16 = value
                .trim()
                .parse()
                .map_err(|_| SettingError::InvalidValue(value.to_owned()))?;
            let [hi, lo] = dpi.to_be_bytes();
            answer(device.feature_call(feature::ADJUSTABLE_DPI, 3, &[0, hi, lo]))?;
            let now = answer(device.feature_call(feature::ADJUSTABLE_DPI, 2, &[0]))?;
            confirm(hidpp::parse_dpi(&now) == Some(dpi))
        }
        ("report_rate", Parsed::Choice(_)) => {
            let hz: u16 = value
                .trim_end_matches(" Hz")
                .parse()
                .map_err(|_| SettingError::InvalidValue(value.to_owned()))?;
            let ms = u8::try_from(1000 / hz.max(1))
                .map_err(|_| SettingError::InvalidValue(value.to_owned()))?;
            answer(device.feature_call(feature::REPORT_RATE, 2, &[ms]))?;
            let now = answer(device.feature_call(feature::REPORT_RATE, 1, &[]))?;
            confirm(now.first() == Some(&ms))
        }
        ("onboard_profiles", Parsed::Toggle(on)) => {
            let mode = if on { 1 } else { 2 };
            answer(device.feature_call(feature::ONBOARD_PROFILES, 1, &[mode]))?;
            let now = answer(device.feature_call(feature::ONBOARD_PROFILES, 2, &[]))?;
            confirm(now.first() == Some(&mode))
        }
        ("smartshift_mode", Parsed::Choice(index)) => {
            // 0 leaves a field unchanged.
            let mode = if index == 0 { 2 } else { 1 };
            smart_shift(device, [mode, 0, 0], 0, mode)
        }
        ("smartshift_threshold", Parsed::Number(n)) => {
            let n = u8::try_from(n).map_err(|_| SettingError::InvalidValue(value.to_owned()))?;
            smart_shift(device, [0, n, 0], 1, n)
        }
        ("smartshift_force", Parsed::Number(n)) => {
            let n = u8::try_from(n).map_err(|_| SettingError::InvalidValue(value.to_owned()))?;
            smart_shift(device, [0, 0, n], 2, n)
        }
        ("scroll_invert", Parsed::Toggle(on)) => {
            // Keep the other bits (resolution, HID++ reporting) as they are.
            let mode = *answer(device.feature_call(feature::HIRES_WHEEL, 1, &[]))?
                .first()
                .ok_or(SettingError::NoAnswer)?;
            let wanted = if on { mode | 0x04 } else { mode & !0x04 };
            answer(device.feature_call(feature::HIRES_WHEEL, 2, &[wanted]))?;
            let now = answer(device.feature_call(feature::HIRES_WHEEL, 1, &[]))?;
            confirm(now.first() == Some(&wanted))
        }
        ("fn_direct", Parsed::Toggle(direct)) => {
            let host = current_host(device).ok_or(SettingError::NoAnswer)?;
            let state = u8::from(!direct);
            answer(device.feature_call(feature::FN_INVERSION, 1, &[host, state]))?;
            let now = answer(device.feature_call(feature::FN_INVERSION, 0, &[host]))?;
            confirm(now.get(1) == Some(&state))
        }
        _ => Err(SettingError::UnknownSetting(
            setting.device.clone(),
            setting.key.to_owned(),
        )),
    }
}

/// `SMART_SHIFT_ENHANCED` set (function 2) and check of one field.
fn smart_shift(
    device: &mut Device,
    params: [u8; 3],
    field: usize,
    expected: u8,
) -> Result<(), SettingError> {
    device
        .feature_call(feature::SMART_SHIFT_ENHANCED, 2, &params)
        .ok_or(SettingError::NoAnswer)?;
    let now = device
        .feature_call(feature::SMART_SHIFT_ENHANCED, 1, &[])
        .ok_or(SettingError::NoAnswer)?;
    if now.get(field) == Some(&expected) {
        Ok(())
    } else {
        Err(SettingError::NotApplied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setting(key: &'static str, kind: SettingKind) -> Setting {
        Setting {
            device: "g304".into(),
            device_name: "G304".into(),
            key,
            label: "x",
            kind,
            value: String::new(),
            locked: None,
            note: "",
        }
    }

    #[test]
    fn validates_against_what_the_device_accepts() {
        let dpi = setting(
            "dpi",
            SettingKind::Number {
                min: 200.0,
                max: 12000.0,
                step: 50.0,
            },
        );
        assert_eq!(validate(&dpi, "3250"), Ok(Parsed::Number(3250)));
        assert!(validate(&dpi, "3260").is_err(), "not on a 50 step");
        assert!(validate(&dpi, "100").is_err());
        assert!(validate(&dpi, "13000").is_err());
        assert!(validate(&dpi, "abc").is_err());

        let rate = setting(
            "report_rate",
            SettingKind::Choice(vec!["125 Hz".into(), "1000 Hz".into()]),
        );
        assert_eq!(validate(&rate, "1000 Hz"), Ok(Parsed::Choice(1)));
        assert!(validate(&rate, "2000 Hz").is_err());

        let toggle = setting("fn_direct", SettingKind::Toggle);
        assert_eq!(validate(&toggle, "true"), Ok(Parsed::Toggle(true)));
        assert!(validate(&toggle, "yes").is_err());

        let locked = Setting {
            locked: Some(LOCKED_BY_PROFILES),
            ..rate
        };
        assert_eq!(
            validate(&locked, "125 Hz"),
            Err(SettingError::Locked(LOCKED_BY_PROFILES))
        );
    }
}
