// SPDX-License-Identifier: GPL-3.0-or-later

//! Minimal, read-only HID++ 2.0 client for Logitech devices, over
//! Bluetooth or behind a USB receiver (Unifying, Bolt, Lightspeed).
//!
//! Each device has its own hidraw node (driver `logitech-hidpp-device`).
//! Requests go out with device index `0xFF`; behind a receiver the kernel
//! rewrites it to the device's slot, and replies come back with that slot.
//! Since the node belongs to a single device, replies are matched on the
//! feature, function and software id only.
//!
//! Reads use "get" functions only. The few "set" functions HwPulse sends
//! (DPI, report rate, onboard mode, `SmartShift`, wheel direction, Fn keys)
//! are issued only when the user changes a setting in the app (ADR 0011).
//! Framing and parsing are pure functions, tested without hardware;
//! [`Device`] adds the I/O with per-request timeouts so a sleeping device
//! can never block the caller for long.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use hwpulse_i18n::{tr, trc, trf};

/// Long HID++ report: id, device index, feature index, function/sw id, 16
/// parameter bytes.
const LONG_REPORT: u8 = 0x11;
const REPORT_LEN: usize = 20;
/// Device index sent in requests (the kernel rewrites it behind a
/// receiver).
const DIRECT: u8 = 0xFF;
/// Software id in the low nibble of byte 3, to recognise our replies among
/// those of other programs sharing the device. Taken (solaar's list, ADR
/// 0019): 0x01 the kernel, 0x07 `OpenRGB`, 0x0A `LGSTrayEx`, 0x0B solaar,
/// 0x0D G HUB, 0x0F the firmware. With a shared id, a reply to another program
/// could be taken for ours: a feature index from it would send our next
/// "get" to another feature, where the same function number may be a set.
const SOFTWARE_ID: u8 = 0x0C;
/// Error replies carry this in the feature-index position.
const ERROR: u8 = 0xFF;
/// A receiver's error about one of its devices (short report, HID++ 1.0),
/// such as "device unreachable" when the device is off.
const RECEIVER_ERROR: u8 = 0x8F;

/// Feature ids used by HwPulse.
pub(crate) mod feature {
    pub(crate) const FIRMWARE: u16 = 0x0003;
    pub(crate) const NAME: u16 = 0x0005;
    pub(crate) const CHANGE_HOST: u16 = 0x1814;
    pub(crate) const HOSTS_INFO: u16 = 0x1815;
    pub(crate) const BACKLIGHT2: u16 = 0x1982;
    pub(crate) const HAPTIC: u16 = 0x19B0;
    pub(crate) const SMART_SHIFT_ENHANCED: u16 = 0x2111;
    pub(crate) const HIRES_WHEEL: u16 = 0x2121;
    pub(crate) const ADJUSTABLE_DPI: u16 = 0x2201;
    pub(crate) const FN_INVERSION: u16 = 0x40A3;
    pub(crate) const REPORT_RATE: u16 = 0x8060;
    pub(crate) const ONBOARD_PROFILES: u16 = 0x8100;
}

/// Builds a request for `function` of the feature at `index`.
pub(crate) fn request(index: u8, function: u8, params: &[u8]) -> [u8; REPORT_LEN] {
    let mut report = [0_u8; REPORT_LEN];
    report[0] = LONG_REPORT;
    report[1] = DIRECT;
    report[2] = index;
    report[3] = (function << 4) | SOFTWARE_ID;
    for (slot, byte) in report[4..].iter_mut().zip(params) {
        *slot = *byte;
    }
    report
}

/// What a report read from the device means for a pending request.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Reply<'a> {
    /// The answer: its 16 parameter bytes.
    Answer(&'a [u8]),
    /// The device rejected the request (unsupported function, busy…).
    Error(u8),
    /// The receiver says the device cannot be reached (off, out of range).
    Unreachable,
    /// Something else (mouse movement, another program's reply…).
    Unrelated,
}

/// Classifies a report read while waiting for `request`.
pub(crate) fn classify<'a>(report: &'a [u8], request: &[u8; REPORT_LEN]) -> Reply<'a> {
    // Byte 1 (device index) is not compared: behind a receiver the reply
    // carries the slot number instead of 0xFF.
    if report.len() < 7 || !matches!(report[0], 0x10 | 0x11) {
        return Reply::Unrelated;
    }
    if report[2] == ERROR && report[3] == request[2] && report[4] == request[3] {
        return Reply::Error(report[5]);
    }
    if report[0] == 0x10
        && report[2] == RECEIVER_ERROR
        && report[3] == request[2]
        && report[4] == request[3]
    {
        return Reply::Unreachable;
    }
    if report[2] == request[2] && report[3] == request[3] {
        return Reply::Answer(&report[4..]);
    }
    Reply::Unrelated
}

/// An open hidraw node of a HID++ device.
pub(crate) struct Device {
    file: File,
    /// Feature indices already asked for, so each costs one request per
    /// device read instead of one per use.
    features: Vec<(u16, Option<u8>)>,
    /// The device stopped answering (timeout, unreachable): no request is
    /// sent any more, each would only wait out its timeout.
    lost: bool,
}

impl std::fmt::Debug for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Device").finish_non_exhaustive()
    }
}

/// Longest wait for one reply; a sleeping device simply times out.
const TIMEOUT: Duration = Duration::from_millis(1500);

impl Device {
    pub(crate) fn open(path: &Path) -> std::io::Result<Self> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)?;
        Ok(Self {
            file,
            features: Vec::new(),
            lost: false,
        })
    }

    /// The device stopped answering during this session.
    pub(crate) fn lost(&self) -> bool {
        self.lost
    }

    /// Sends a request and waits for its answer.
    pub(crate) fn call(&mut self, index: u8, function: u8, params: &[u8]) -> Option<Vec<u8>> {
        if self.lost {
            return None;
        }
        let request = request(index, function, params);
        if self.file.write_all(&request).is_err() {
            self.lost = true;
            return None;
        }
        let deadline = Instant::now() + TIMEOUT;
        let mut buffer = [0_u8; 64];
        loop {
            let left = deadline.checked_duration_since(Instant::now())?;
            let timeout = rustix::event::Timespec::try_from(left).ok()?;
            let mut fds = [rustix::event::PollFd::new(
                &self.file,
                rustix::event::PollFlags::IN,
            )];
            if rustix::event::poll(&mut fds, Some(&timeout)).ok()? == 0 {
                self.lost = true; // timed out: asleep or gone
                return None;
            }
            let read = self.file.read(&mut buffer).ok()?;
            match classify(&buffer[..read], &request) {
                Reply::Answer(params) => return Some(params.to_vec()),
                Reply::Error(code) => {
                    tracing::debug!(index, function, code, "HID++ error reply");
                    return None;
                }
                Reply::Unreachable => {
                    tracing::debug!(index, function, "HID++ device unreachable");
                    self.lost = true;
                    return None;
                }
                Reply::Unrelated => {}
            }
        }
    }

    /// Index of a feature (root feature, function 0); `None` if unsupported.
    pub(crate) fn feature(&mut self, id: u16) -> Option<u8> {
        if let Some((_, index)) = self.features.iter().find(|(known, _)| *known == id) {
            return *index;
        }
        let [hi, lo] = id.to_be_bytes();
        let reply = self.call(0, 0, &[hi, lo])?;
        let index = reply.first().copied().filter(|index| *index != 0);
        self.features.push((id, index));
        index
    }

    /// Calls `function` of feature `id`, if the device has it.
    pub(crate) fn feature_call(&mut self, id: u16, function: u8, params: &[u8]) -> Option<Vec<u8>> {
        let index = self.feature(id)?;
        self.call(index, function, params)
    }

    /// Device name (`DEVICE_NAME`), read in chunks.
    pub(crate) fn name(&mut self) -> Option<String> {
        let index = self.feature(feature::NAME)?;
        let length = usize::from(*self.call(index, 0, &[])?.first()?);
        let mut name = Vec::with_capacity(length);
        while name.len() < length {
            let offset = u8::try_from(name.len()).ok()?;
            let chunk = self.call(index, 1, &[offset])?;
            name.extend(chunk.iter().take(length - name.len()));
        }
        Some(
            String::from_utf8_lossy(&name)
                .trim_end_matches('\0')
                .trim()
                .to_owned(),
        )
    }

    /// Main firmware (`DEVICE_FW_VERSION`), e.g. `RBM 27.03.B0019`; the
    /// last application entity is reported, as tools such as solaar do.
    pub(crate) fn firmware(&mut self) -> Option<String> {
        let index = self.feature(feature::FIRMWARE)?;
        let count = *self.call(index, 0, &[])?.first()?;
        (0..count)
            .filter_map(|entity| parse_firmware(&self.call(index, 1, &[entity])?))
            .last()
    }

    /// Names of the paired hosts (`HOSTS_INFO`), in channel order.
    pub(crate) fn host_names(&mut self) -> Option<Vec<String>> {
        let index = self.feature(feature::HOSTS_INFO)?;
        let state = self.call(index, 0, &[])?;
        let (capabilities, count) = (*state.first()?, *state.get(2)?);
        if capabilities & 0x01 == 0 {
            return None; // the device cannot report host names
        }
        let mut names = Vec::new();
        for host in 0..count {
            let info = self.call(index, 1, &[host])?;
            let length = usize::from(*info.get(4)?);
            let mut name = Vec::new();
            while name.len() < length {
                let offset = u8::try_from(name.len()).ok()?;
                let piece = self.call(index, 3, &[host, offset])?;
                let take = (length - name.len()).min(14);
                name.extend(piece.get(2..2 + take)?);
            }
            names.push(String::from_utf8_lossy(&name).into_owned());
        }
        Some(names)
    }
}

/// DPI values a sensor accepts (`ADJUSTABLE_DPI` function 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DpiChoices {
    Range { min: u16, max: u16, step: u16 },
    List(Vec<u16>),
}

/// `[sensor, v1_hi, v1_lo, …, 0, 0]`; an entry `0xE000 | step` between two
/// values means "every `step` from the previous to the next". A list may
/// mix single values and several ranges (`400, 800, 0xE000|100, 1600,
/// 0xE000|200, 3200`), as solaar reads it.
pub(crate) fn parse_dpi_list(reply: &[u8]) -> Option<DpiChoices> {
    let entries: Vec<u16> = reply
        .get(1..)?
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_be_bytes(*pair))
        .take_while(|v| *v != 0)
        .collect();
    let is_step = |v: u16| v & 0xE000 == 0xE000;
    // The plain "every step from min to max": the app offers a slider.
    if let [min, step, max] = entries.as_slice()
        && is_step(*step)
        && !is_step(*min)
        && !is_step(*max)
    {
        let step = step & 0x1FFF;
        return (step > 0 && max > min).then_some(DpiChoices::Range {
            min: *min,
            max: *max,
            step,
        });
    }
    let mut values: Vec<u16> = Vec::new();
    for (position, &entry) in entries.iter().enumerate() {
        if !is_step(entry) {
            if values.last() != Some(&entry) {
                values.push(entry);
            }
            continue;
        }
        // Expand between the value before and the one after.
        let step = entry & 0x1FFF;
        let (Some(&from), Some(&to)) = (values.last(), entries.get(position + 1)) else {
            continue;
        };
        if step == 0 || is_step(to) || to <= from {
            continue;
        }
        let mut next = from;
        while let Some(value) = next.checked_add(step).filter(|v| *v < to) {
            values.push(value);
            next = value;
        }
    }
    (!values.is_empty()).then_some(DpiChoices::List(values))
}

/// Report rates the device accepts (`REPORT_RATE` function 0: bit `n` set
/// means an interval of `n + 1` ms), in Hz, slowest first.
pub(crate) fn parse_report_rates(reply: &[u8]) -> Vec<u16> {
    let Some(mask) = reply.first() else {
        return Vec::new();
    };
    let mut rates: Vec<u16> = (0..8_u16)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| 1000 / (bit + 1))
        .collect();
    rates.sort_unstable();
    rates
}

/// Report rate (`REPORT_RATE` function 1: interval in ms) in Hz.
pub(crate) fn parse_report_rate(reply: &[u8]) -> Option<u16> {
    let ms = u16::from(*reply.first()?);
    (ms > 0).then(|| 1000 / ms)
}

/// Onboard profiles (`ONBOARD_PROFILES` function 2: mode, function 4:
/// active profile). In onboard mode the mouse uses the DPI and rate stored
/// in its memory.
pub(crate) fn describe_onboard(mode: &[u8], profile: Option<&[u8]>) -> Option<String> {
    match *mode.first()? {
        1 => Some(match profile.and_then(|p| p.get(1)) {
            Some(n) if *n > 0 => trf("Active (profile {})", &[n]),
            _ => trc("onboard profiles", "Active").to_owned(),
        }),
        2 => Some(tr("Disabled: the settings of the computer apply").to_owned()),
        _ => None,
    }
}

/// `[type, 'R','B','M', 0x27, 0x03, 0x00, 0x19, …]` → `RBM 27.03.B0019`.
pub(crate) fn parse_firmware(info: &[u8]) -> Option<String> {
    let level = info.first()? & 0x0F;
    if level > 1 {
        return None; // hardware revision or other entities
    }
    let name = std::str::from_utf8(info.get(1..4)?)
        .ok()?
        .trim_matches('\0');
    let (major, minor) = (info.get(4)?, info.get(5)?);
    let build = u16::from_be_bytes([*info.get(6)?, *info.get(7)?]);
    let mut version = format!("{name} {major:02X}.{minor:02X}");
    if build != 0 {
        let _ = write!(version, ".B{build:04X}");
    }
    Some(version)
}

/// `ADJUSTABLE_DPI` function 2 reply → current DPI of the sensor.
pub(crate) fn parse_dpi(reply: &[u8]) -> Option<u16> {
    let dpi = u16::from_be_bytes([*reply.get(1)?, *reply.get(2)?]);
    (dpi > 0).then_some(dpi)
}

/// `SMART_SHIFT_ENHANCED` function 1 reply → description.
pub(crate) fn describe_smart_shift(reply: &[u8]) -> Option<String> {
    let mode = match reply.first()? {
        1 => tr("Free spin"),
        2 => tr("Ratchet"),
        _ => return None,
    };
    let mut text = mode.to_owned();
    match reply.get(1) {
        Some(255) => {}
        Some(0) | None => {
            let _ = write!(text, ", {}", tr("SmartShift off"));
        }
        Some(threshold) => {
            let _ = write!(text, ", {}", trf("free spin from speed {}", &[threshold]));
        }
    }
    if let Some(torque) = reply.get(2).filter(|t| **t > 0) {
        let _ = write!(text, ", {}", trf("force {} %", &[torque]));
    }
    Some(text)
}

/// `HIRES_WHEEL` function 1 reply → description.
pub(crate) fn describe_wheel(reply: &[u8]) -> Option<String> {
    let flags = *reply.first()?;
    let resolution = if flags & 0x02 != 0 {
        tr("High resolution")
    } else {
        tr("Normal resolution")
    };
    let direction = if flags & 0x04 != 0 {
        tr("inverted direction")
    } else {
        tr("normal direction")
    };
    Some(format!("{resolution}, {direction}"))
}

/// `HAPTIC` function 1 reply → level in percent (0 when disabled).
pub(crate) fn parse_haptic(reply: &[u8]) -> Option<u8> {
    let enabled = reply.first()? & 0x01 != 0;
    Some(if enabled { *reply.get(1)? } else { 0 })
}

/// `BACKLIGHT2` function 0 reply → description.
pub(crate) fn describe_backlight(reply: &[u8]) -> Option<String> {
    let (enabled, options) = (*reply.first()?, *reply.get(1)?);
    if enabled == 0 {
        return Some(trc("backlight", "Off").to_owned());
    }
    let level = reply.get(5).copied().unwrap_or(0);
    Some(match (options >> 3) & 0x03 {
        1 => trf("Automatic, level {}", &[&level]),
        2 => trf("Manual, level {}", &[&level]),
        _ => trf("On, level {}", &[&level]),
    })
}

/// `CHANGE_HOST` function 0 reply → `(current channel, number of channels)`,
/// both 1-based.
pub(crate) fn parse_host(reply: &[u8]) -> Option<(u8, u8)> {
    let (count, current) = (*reply.first()?, *reply.get(1)?);
    (count > 0).then_some((current.checked_add(1)?, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_long_requests() {
        let r = request(0x00, 0, &[0x22, 0x01]);
        assert_eq!(&r[..6], &[0x11, 0xFF, 0x00, 0x0C, 0x22, 0x01]);
        assert_eq!(r.len(), 20);
        assert_eq!(request(0x05, 2, &[])[3], 0x2C);
    }

    #[test]
    fn recognises_our_replies_only() {
        let req = request(0x14, 1, &[]);
        let mut answer = [0_u8; 20];
        answer[..6].copy_from_slice(&[0x11, 0xFF, 0x14, 0x1C, 0x02, 0x0C]);
        assert_eq!(classify(&answer, &req), Reply::Answer(&answer[4..]));
        let error = [0x11, 0xFF, 0xFF, 0x14, 0x1C, 0x02, 0, 0];
        assert_eq!(classify(&error, &req), Reply::Error(0x02));
        let mouse_move = [0x02, 0x00, 0x05, 0x00, 0xFF, 0x0F, 0x00];
        assert_eq!(classify(&mouse_move, &req), Reply::Unrelated);
        // solaar's reply to the same function: its software id is 0x0B.
        let solaar = [0x11, 0xFF, 0x14, 0x1B, 0, 0, 0, 0];
        assert_eq!(classify(&solaar, &req), Reply::Unrelated);
        // Behind a receiver the reply carries the slot (here 1).
        let slot = [0x11, 0x01, 0x14, 0x1C, 0x02, 0x0C, 0, 0];
        assert_eq!(classify(&slot, &req), Reply::Answer(&slot[4..]));
        // The receiver says the device is off.
        let unreachable = [0x10, 0x01, 0x8F, 0x14, 0x1C, 0x09, 0x00];
        assert_eq!(classify(&unreachable, &req), Reply::Unreachable);
    }

    #[test]
    fn dpi_lists_with_single_values_and_ranges() {
        let reply = |entries: &[u16]| {
            let mut bytes = vec![0_u8];
            for entry in entries {
                bytes.extend(entry.to_be_bytes());
            }
            bytes.extend([0, 0]);
            bytes
        };
        // The plain range.
        assert_eq!(
            parse_dpi_list(&reply(&[200, 0xE000 | 0x32, 8000])),
            Some(DpiChoices::Range {
                min: 200,
                max: 8000,
                step: 50
            })
        );
        // Single values, then two ranges: no marker among the choices.
        assert_eq!(
            parse_dpi_list(&reply(&[
                400,
                800,
                0xE000 | 0xC8,
                1600,
                0xE000 | 0x320,
                3200
            ])),
            Some(DpiChoices::List(vec![
                400, 800, 1000, 1200, 1400, 1600, 2400, 3200
            ]))
        );
        assert_eq!(
            parse_dpi_list(&reply(&[800, 1600, 3200])),
            Some(DpiChoices::List(vec![800, 1600, 3200]))
        );
        assert_eq!(parse_dpi_list(&reply(&[])), None);
    }

    #[test]
    fn host_channel_of_a_garbled_reply() {
        assert_eq!(parse_host(&[3, 0]), Some((1, 3)));
        assert_eq!(parse_host(&[3, 255]), None, "no overflow");
    }

    #[test]
    fn parses_firmware_like_solaar() {
        let info = [0x00, b'R', b'B', b'M', 0x27, 0x03, 0x00, 0x19, 0, 0];
        assert_eq!(parse_firmware(&info).as_deref(), Some("RBM 27.03.B0019"));
        let hardware = [0x02, 72, 0, 0, 0, 0, 0, 0];
        assert_eq!(parse_firmware(&hardware), None);
    }

    #[test]
    fn describes_settings() {
        assert_eq!(parse_dpi(&[0, 0x03, 0xE8, 0x03, 0xE8]), Some(1000));
        assert_eq!(
            describe_smart_shift(&[2, 12, 75]).as_deref(),
            Some("Ratchet, free spin from speed 12, force 75 %")
        );
        assert_eq!(
            describe_wheel(&[0x03]).as_deref(),
            Some("High resolution, normal direction")
        );
        assert_eq!(parse_haptic(&[0x01, 60]), Some(60));
        assert_eq!(parse_haptic(&[0x00, 50]), Some(0));
        assert_eq!(
            describe_backlight(&[1, 0x08, 0x38, 0, 0, 4]).as_deref(),
            Some("Automatic, level 4")
        );
        assert_eq!(
            describe_backlight(&[0, 0, 0, 0, 0, 0]).as_deref(),
            Some("Off")
        );
        assert_eq!(parse_host(&[3, 0]), Some((1, 3)));
        // G304: 200–12000 DPI every 50; 125, 250, 500 and 1000 Hz.
        assert_eq!(
            parse_dpi_list(&[0, 0x00, 0xC8, 0xE0, 0x32, 0x2E, 0xE0, 0, 0]),
            Some(DpiChoices::Range {
                min: 200,
                max: 12000,
                step: 50
            })
        );
        assert_eq!(
            parse_dpi_list(&[0, 0x01, 0x90, 0x03, 0x20, 0, 0]),
            Some(DpiChoices::List(vec![400, 800]))
        );
        assert_eq!(parse_report_rates(&[0x8B]), [125, 250, 500, 1000]);
        // G304: 1 ms interval, onboard profile 1 active.
        assert_eq!(parse_report_rate(&[0x01]), Some(1000));
        assert_eq!(parse_report_rate(&[0x08]), Some(125));
        assert_eq!(
            describe_onboard(&[0x01, 0], Some(&[0x00, 0x01])).as_deref(),
            Some("Active (profile 1)")
        );
        assert_eq!(
            describe_onboard(&[0x02], None).as_deref(),
            Some("Disabled: the settings of the computer apply")
        );
    }
}
