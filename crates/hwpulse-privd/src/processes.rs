// SPDX-License-Identifier: GPL-3.0-or-later

//! Disk I/O of every process, for the process list (ADR 0012).
//!
//! `/proc/<pid>/io` of another user's process needs `CAP_SYS_PTRACE`, and
//! `CAP_DAC_READ_SEARCH` to open it (it is `0400`). The unit grants both,
//! but the service gives them up at start-up (`capset`, which can only
//! drop) unless the administrator enabled "system processes" with
//! [`STATE_FILE`]. Enabling asks polkit for the administrator password;
//! after the change the service exits so the next start applies it.

use std::io::Read;
use std::path::{Path, PathBuf};

use rustix::thread::{CapabilitySet, CapabilitySets};

/// Present (and containing `enabled`) when the option is on. In the
/// service's `StateDirectory`, writable only by the `hwpulse` user.
pub(crate) const STATE_FILE: &str = "/var/lib/hwpulse/root-processes";

/// polkit action that guards enabling the option.
pub(crate) const POLKIT_ACTION: &str = "dev.hwpulse.root-processes";

/// Whether the administrator enabled reading other users' processes.
pub(crate) fn enabled_on_disk(state: &Path) -> bool {
    std::fs::read_to_string(state).is_ok_and(|text| text.trim() == "enabled")
}

/// Records the choice. Disabling removes the file.
pub(crate) fn store(state: &Path, enabled: bool) -> std::io::Result<()> {
    if enabled {
        std::fs::write(state, "enabled\n")
    } else {
        match std::fs::remove_file(state) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

/// Gives up the capabilities the service no longer needs once its sources
/// are open: `CAP_PERFMON` always (the counters are open), and
/// `CAP_DAC_READ_SEARCH` with `CAP_SYS_PTRACE` unless the system processes'
/// disk I/O is enabled: another user's `/proc/<pid>/io` is `0400` and needs
/// both. Called before any other thread exists, since each thread has its
/// own capabilities. Returns whether the service can read every process.
pub(crate) fn keep_needed_capabilities(root_processes: bool) -> bool {
    let Ok(current) = rustix::thread::capabilities(None) else {
        return false;
    };
    let for_processes = CapabilitySet::DAC_READ_SEARCH | CapabilitySet::SYS_PTRACE;
    let served = root_processes && current.permitted.contains(for_processes);
    let mut unneeded = CapabilitySet::PERFMON;
    if !served {
        unneeded |= for_processes;
    }
    let without = |set: CapabilitySet| set.difference(unneeded);
    let kept = CapabilitySets {
        effective: without(current.effective),
        permitted: without(current.permitted),
        inheritable: without(current.inheritable),
    };
    if let Err(error) = rustix::thread::set_capabilities(None, kept) {
        // Without capset they stay, but nothing uses them: the counters are
        // open, and the process list is only served when enabled.
        tracing::warn!(%error, "cannot drop unneeded capabilities");
    }
    served
}

/// `(pid, read_bytes, write_bytes)` of every process whose counters can be
/// read.
pub(crate) fn io_all(proc_root: &Path) -> Vec<(u32, u64, u64)> {
    let Ok(entries) = std::fs::read_dir(proc_root) else {
        return Vec::new();
    };
    let mut path = PathBuf::new();
    let mut buffer = [0_u8; 512];
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let pid: u32 = name.to_str()?.parse().ok()?;
            path.clear();
            path.push(proc_root);
            path.push(&name);
            path.push("io");
            let (read, write) = parse_io(read_small(&path, &mut buffer)?)?;
            Some((pid, read, write))
        })
        .collect()
}

/// One `read` of a small procfs file, which hands its record over whole
/// (`open`, `read`, `close`, without the `statx`, `lseek` and second
/// `read` of `read_to_string`). `None` if it does not fit.
fn read_small<'a>(path: &Path, buffer: &'a mut [u8]) -> Option<&'a str> {
    let n = std::fs::File::open(path).ok()?.read(buffer).ok()?;
    if n == buffer.len() {
        return None;
    }
    std::str::from_utf8(&buffer[..n]).ok()
}

fn parse_io(text: &str) -> Option<(u64, u64)> {
    let value = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key))
            .and_then(|v| v.trim().parse().ok())
    };
    Some((value("read_bytes:")?, value("write_bytes:")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_the_choice() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("root-processes");
        assert!(!enabled_on_disk(&state));
        store(&state, true).unwrap();
        assert!(enabled_on_disk(&state));
        store(&state, false).unwrap();
        assert!(!enabled_on_disk(&state));
        store(&state, false).unwrap(); // already off
    }

    #[test]
    fn reads_io_counters() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("7")).unwrap();
        std::fs::create_dir_all(dir.path().join("self")).unwrap();
        std::fs::write(
            dir.path().join("7/io"),
            "rchar: 1\nread_bytes: 4096\nwrite_bytes: 512\n",
        )
        .unwrap();
        assert_eq!(io_all(dir.path()), [(7, 4096, 512)]);
    }
}
