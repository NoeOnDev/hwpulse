// SPDX-License-Identifier: GPL-3.0-or-later

//! Minimal, read-only HID++ 2.0 client for Logitech devices connected
//! directly over Bluetooth (device index `0xFF`).
//!
//! Only "get" functions are ever sent: HwPulse never changes a setting on
//! the device. Framing and parsing are pure functions, tested without
//! hardware; [`Device`] adds the I/O with per-request timeouts so a sleeping
//! device can never block the caller for long.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

/// Long HID++ report: id, device index, feature index, function/sw id, 16
/// parameter bytes.
const LONG_REPORT: u8 = 0x11;
const REPORT_LEN: usize = 20;
/// Device index of a device paired directly (not through a receiver).
const DIRECT: u8 = 0xFF;
/// Software id in the low nibble of byte 3, to recognise our replies among
/// those of other programs (solaar uses others).
const SOFTWARE_ID: u8 = 0x0B;
/// Error replies carry this in the feature-index position.
const ERROR: u8 = 0xFF;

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
    /// Something else (mouse movement, another program's reply…).
    Unrelated,
}

/// Classifies a report read while waiting for `request`.
pub(crate) fn classify<'a>(report: &'a [u8], request: &[u8; REPORT_LEN]) -> Reply<'a> {
    if report.len() < 7 || !matches!(report[0], 0x10 | 0x11) || report[1] != request[1] {
        return Reply::Unrelated;
    }
    if report[2] == ERROR && report[3] == request[2] && report[4] == request[3] {
        return Reply::Error(report[5]);
    }
    if report[2] == request[2] && report[3] == request[3] {
        return Reply::Answer(&report[4..]);
    }
    Reply::Unrelated
}

/// An open hidraw node of a HID++ device.
pub(crate) struct Device {
    file: File,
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
        Ok(Self { file })
    }

    /// Sends a request and waits for its answer.
    pub(crate) fn call(&mut self, index: u8, function: u8, params: &[u8]) -> Option<Vec<u8>> {
        let request = request(index, function, params);
        self.file.write_all(&request).ok()?;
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
                return None; // timed out
            }
            let read = self.file.read(&mut buffer).ok()?;
            match classify(&buffer[..read], &request) {
                Reply::Answer(params) => return Some(params.to_vec()),
                Reply::Error(code) => {
                    tracing::debug!(index, function, code, "HID++ error reply");
                    return None;
                }
                Reply::Unrelated => {}
            }
        }
    }

    /// Index of a feature (root feature, function 0); `None` if unsupported.
    pub(crate) fn feature(&mut self, id: u16) -> Option<u8> {
        let [hi, lo] = id.to_be_bytes();
        let reply = self.call(0, 0, &[hi, lo])?;
        reply.first().copied().filter(|index| *index != 0)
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

/// `SMART_SHIFT_ENHANCED` function 1 reply → Spanish description.
pub(crate) fn describe_smart_shift(reply: &[u8]) -> Option<String> {
    let mode = match reply.first()? {
        1 => "Giro libre",
        2 => "Carraca",
        _ => return None,
    };
    let mut text = mode.to_owned();
    match reply.get(1) {
        Some(255) => {}
        Some(0) | None => text.push_str(", SmartShift desactivado"),
        Some(threshold) => {
            let _ = write!(text, ", libre desde la velocidad {threshold}");
        }
    }
    if let Some(torque) = reply.get(2).filter(|t| **t > 0) {
        let _ = write!(text, ", fuerza {torque} %");
    }
    Some(text)
}

/// `HIRES_WHEEL` function 1 reply → Spanish description.
pub(crate) fn describe_wheel(reply: &[u8]) -> Option<String> {
    let flags = *reply.first()?;
    let resolution = if flags & 0x02 != 0 {
        "Alta resolución"
    } else {
        "Resolución normal"
    };
    let direction = if flags & 0x04 != 0 {
        "sentido invertido"
    } else {
        "sentido normal"
    };
    Some(format!("{resolution}, {direction}"))
}

/// `HAPTIC` function 1 reply → level in percent (0 when disabled).
pub(crate) fn parse_haptic(reply: &[u8]) -> Option<u8> {
    let enabled = reply.first()? & 0x01 != 0;
    Some(if enabled { *reply.get(1)? } else { 0 })
}

/// `BACKLIGHT2` function 0 reply → Spanish description.
pub(crate) fn describe_backlight(reply: &[u8]) -> Option<String> {
    let (enabled, options) = (*reply.first()?, *reply.get(1)?);
    if enabled == 0 {
        return Some("Desactivada".to_owned());
    }
    let level = reply.get(5).copied().unwrap_or(0);
    Some(match (options >> 3) & 0x03 {
        1 => format!("Automática, nivel {level}"),
        2 => format!("Manual, nivel {level}"),
        _ => format!("Activada, nivel {level}"),
    })
}

/// `CHANGE_HOST` function 0 reply → `(current channel, number of channels)`,
/// both 1-based.
pub(crate) fn parse_host(reply: &[u8]) -> Option<(u8, u8)> {
    let (count, current) = (*reply.first()?, *reply.get(1)?);
    (count > 0).then_some((current + 1, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_long_requests() {
        let r = request(0x00, 0, &[0x22, 0x01]);
        assert_eq!(&r[..6], &[0x11, 0xFF, 0x00, 0x0B, 0x22, 0x01]);
        assert_eq!(r.len(), 20);
        assert_eq!(request(0x05, 2, &[])[3], 0x2B);
    }

    #[test]
    fn recognises_our_replies_only() {
        let req = request(0x14, 1, &[]);
        let mut answer = [0_u8; 20];
        answer[..6].copy_from_slice(&[0x11, 0xFF, 0x14, 0x1B, 0x02, 0x0C]);
        assert_eq!(classify(&answer, &req), Reply::Answer(&answer[4..]));
        let error = [0x11, 0xFF, 0xFF, 0x14, 0x1B, 0x02, 0, 0];
        assert_eq!(classify(&error, &req), Reply::Error(0x02));
        let mouse_move = [0x02, 0x00, 0x05, 0x00, 0xFF, 0x0F, 0x00];
        assert_eq!(classify(&mouse_move, &req), Reply::Unrelated);
        let solaar = [0x11, 0xFF, 0x14, 0x13, 0, 0, 0, 0]; // other software id
        assert_eq!(classify(&solaar, &req), Reply::Unrelated);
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
            Some("Carraca, libre desde la velocidad 12, fuerza 75 %")
        );
        assert_eq!(
            describe_wheel(&[0x03]).as_deref(),
            Some("Alta resolución, sentido normal")
        );
        assert_eq!(parse_haptic(&[0x01, 60]), Some(60));
        assert_eq!(parse_haptic(&[0x00, 50]), Some(0));
        assert_eq!(
            describe_backlight(&[1, 0x08, 0x38, 0, 0, 4]).as_deref(),
            Some("Automática, nivel 4")
        );
        assert_eq!(
            describe_backlight(&[0, 0, 0, 0, 0, 0]).as_deref(),
            Some("Desactivada")
        );
        assert_eq!(parse_host(&[3, 0]), Some((1, 3)));
    }
}
