// SPDX-License-Identifier: GPL-3.0-or-later

//! Helpers to read sysfs and procfs cheaply.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use crate::ProviderError;

/// Root directory that absolute `/sys` and `/proc` paths are resolved
/// against: `/` on a real machine, a fixture directory in tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SysRoot(PathBuf);

impl SysRoot {
    /// The real filesystem.
    pub fn host() -> Self {
        Self(PathBuf::from("/"))
    }

    /// A directory that mirrors `/` (for example a captured fixture).
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self(dir.into())
    }

    /// Whether this is the real filesystem.
    pub fn is_host(&self) -> bool {
        self.0 == Path::new("/")
    }

    /// Resolves an absolute path such as `/proc/stat` under this root.
    pub fn path(&self, absolute: &str) -> PathBuf {
        self.0.join(absolute.trim_start_matches('/'))
    }
}

/// A file opened once and re-read from offset 0 on every read, so polling
/// does not pay for `open`/`close` each time. Works for sysfs attributes and
/// procfs `seq_file`s, which regenerate their content on a read at offset 0.
#[derive(Debug)]
pub(crate) struct CachedFile {
    path: PathBuf,
    file: File,
    buf: Vec<u8>,
}

impl CachedFile {
    pub(crate) fn open(path: impl Into<PathBuf>) -> Result<Self, ProviderError> {
        let path = path.into();
        match File::open(&path) {
            Ok(file) => Ok(Self {
                path,
                file,
                buf: Vec::with_capacity(256),
            }),
            Err(source) => Err(ProviderError::Io { path, source }),
        }
    }

    /// Opens the file only if it exists and can be read.
    pub(crate) fn open_optional(path: impl Into<PathBuf>) -> Option<Self> {
        Self::open(path).ok()
    }

    /// Reads the whole file and returns it as text.
    pub(crate) fn read_str(&mut self) -> Result<&str, ProviderError> {
        self.buf.clear();
        let mut chunk = [0_u8; 4096];
        let mut offset = 0_u64;
        loop {
            let n = self
                .file
                .read_at(&mut chunk, offset)
                .map_err(|source| ProviderError::Io {
                    path: self.path.clone(),
                    source,
                })?;
            if n == 0 {
                break;
            }
            self.buf.extend_from_slice(&chunk[..n]);
            offset += n as u64;
        }
        std::str::from_utf8(&self.buf).map_err(|_| ProviderError::Io {
            path: self.path.clone(),
            source: io::Error::new(io::ErrorKind::InvalidData, "not UTF-8"),
        })
    }

    /// Reads the file as one integer. Sysfs hands a whole attribute over in
    /// one read, so a short value costs one `pread` and no allocation; a
    /// value that fills the small buffer is read whole instead.
    pub(crate) fn read_i64(&mut self) -> Result<i64, ProviderError> {
        let mut small = [0_u8; 64];
        let n = self
            .file
            .read_at(&mut small, 0)
            .map_err(|source| ProviderError::Io {
                path: self.path.clone(),
                source,
            })?;
        let parsed = if n < small.len() {
            std::str::from_utf8(&small[..n])
                .ok()
                .and_then(|text| text.trim().parse().ok())
        } else {
            self.read_str()?.trim().parse().ok()
        };
        parsed.ok_or_else(|| ProviderError::Io {
            path: self.path.clone(),
            source: io::Error::new(io::ErrorKind::InvalidData, "not an integer"),
        })
    }

    /// Reads the file as one integer and converts it to `f64`.
    pub(crate) fn read_f64(&mut self) -> Result<f64, ProviderError> {
        self.read_i64().map(|v| v as f64)
    }

    /// Reads the file as trimmed text and compares it.
    pub(crate) fn read_equals(&mut self, expected: &str) -> Result<bool, ProviderError> {
        Ok(self.read_str()?.trim() == expected)
    }
}

/// Reads a small text file once (discovery time), trimmed.
pub(crate) fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
}

/// Lists the entries of a directory whose names satisfy `keep`, sorted by
/// name in natural order (`hwmon2` before `hwmon10`).
pub(crate) fn list_dir(dir: &Path, keep: impl Fn(&str) -> bool) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            keep(&name).then(|| (name, e.path()))
        })
        .collect();
    items.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    items
}

/// Compares names so that embedded numbers sort numerically.
pub(crate) fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn split(s: &str) -> (&str, u64) {
        let digits_start = s.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        let (prefix, digits) = s.split_at(digits_start);
        (prefix, digits.parse::<u64>().unwrap_or(0))
    }
    split(a).cmp(&split(b)).then_with(|| a.cmp(b))
}

/// Parses a sensor file name such as `temp3_input` into (`temp`, 3, `input`).
pub(crate) fn parse_sensor_file(name: &str) -> Option<(&str, u32, &str)> {
    let (sensor, attribute) = name.split_once('_')?;
    let digits_start = sensor.find(|c: char| c.is_ascii_digit())?;
    let (kind, number) = sensor.split_at(digits_start);
    Some((kind, number.parse().ok()?, attribute))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut names = vec!["hwmon10", "hwmon2", "hwmon1"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["hwmon1", "hwmon2", "hwmon10"]);
    }

    #[test]
    fn sensor_file_names() {
        assert_eq!(parse_sensor_file("temp3_input"), Some(("temp", 3, "input")));
        assert_eq!(parse_sensor_file("fan1_label"), Some(("fan", 1, "label")));
        assert_eq!(parse_sensor_file("name"), None);
    }

    #[test]
    fn cached_file_rereads_new_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("value");
        std::fs::write(&path, "41000\n").unwrap();
        let mut file = CachedFile::open(&path).unwrap();
        assert_eq!(file.read_i64().unwrap(), 41_000);
        std::fs::write(&path, "42000\n").unwrap();
        // `fs::write` truncates in place, so the same descriptor sees it.
        assert_eq!(file.read_i64().unwrap(), 42_000);
    }

    #[test]
    fn root_resolves_absolute_paths() {
        let root = SysRoot::new("/tmp/fixture");
        assert_eq!(
            root.path("/proc/stat"),
            PathBuf::from("/tmp/fixture/proc/stat")
        );
        assert!(SysRoot::host().is_host());
    }
}
