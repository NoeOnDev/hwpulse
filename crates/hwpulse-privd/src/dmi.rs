// SPDX-License-Identifier: GPL-3.0-or-later

//! Memory modules from the SMBIOS/DMI table (`/sys/firmware/dmi/tables/DMI`,
//! readable only by root). Read once at start-up: it never changes while the
//! machine runs. Serial numbers are deliberately not parsed.

use std::path::Path;

/// SMBIOS "Physical Memory Array" (type 16).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MemoryArray {
    pub(crate) max_capacity_bytes: Option<u64>,
    pub(crate) slots: Option<u16>,
    pub(crate) error_correction: Option<&'static str>,
}

/// SMBIOS "Memory Device" (type 17) with a module installed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MemoryModule {
    pub(crate) locator: String,
    pub(crate) bank: String,
    pub(crate) size_bytes: u64,
    pub(crate) kind: Option<&'static str>,
    pub(crate) form_factor: Option<&'static str>,
    pub(crate) speed_mts: Option<u32>,
    pub(crate) configured_speed_mts: Option<u32>,
    pub(crate) manufacturer: String,
    pub(crate) part_number: String,
    pub(crate) rank: Option<u8>,
    pub(crate) configured_voltage_mv: Option<u16>,
}

/// Memory information found in the table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Memory {
    pub(crate) array: MemoryArray,
    pub(crate) modules: Vec<MemoryModule>,
}

/// Reads and parses the DMI table; empty when it cannot be read.
pub(crate) fn read_memory(table: &Path) -> Memory {
    match std::fs::read(table) {
        Ok(bytes) => parse_memory(&bytes),
        Err(error) => {
            tracing::warn!(%error, path = %table.display(), "cannot read the DMI table");
            Memory::default()
        }
    }
}

/// One SMBIOS structure: its formatted area and its strings.
struct Structure<'a> {
    kind: u8,
    data: &'a [u8],
    strings: Vec<&'a [u8]>,
}

impl Structure<'_> {
    fn byte(&self, offset: usize) -> Option<u8> {
        self.data.get(offset).copied()
    }

    fn word(&self, offset: usize) -> Option<u16> {
        let bytes = self.data.get(offset..offset + 2)?;
        Some(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn dword(&self, offset: usize) -> Option<u32> {
        let bytes = self.data.get(offset..offset + 4)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn qword(&self, offset: usize) -> Option<u64> {
        let bytes: [u8; 8] = self.data.get(offset..offset + 8)?.try_into().ok()?;
        Some(u64::from_le_bytes(bytes))
    }

    /// String referenced by the index byte at `offset` (1-based, 0 = none).
    fn string(&self, offset: usize) -> String {
        let index = usize::from(self.byte(offset).unwrap_or(0));
        index
            .checked_sub(1)
            .and_then(|i| self.strings.get(i))
            .map_or_else(String::new, |s| {
                String::from_utf8_lossy(s).trim().to_owned()
            })
    }
}

/// Splits a raw table into structures, stopping at the end-of-table marker.
fn structures(table: &[u8]) -> Vec<Structure<'_>> {
    let mut result = Vec::new();
    let mut offset = 0;
    while offset + 4 <= table.len() {
        let kind = table[offset];
        let length = usize::from(table[offset + 1]);
        if length < 4 || offset + length > table.len() {
            break;
        }
        let data = &table[offset..offset + length];
        // Strings follow the formatted area and end with a double NUL.
        let mut end = offset + length;
        let mut strings = Vec::new();
        let mut start = end;
        while end + 1 < table.len() {
            if table[end] == 0 {
                if end > start {
                    strings.push(&table[start..end]);
                }
                if table[end + 1] == 0 {
                    end += 2;
                    break;
                }
                start = end + 1;
            }
            end += 1;
        }
        result.push(Structure {
            kind,
            data,
            strings,
        });
        if kind == 127 {
            break;
        }
        offset = end;
    }
    result
}

pub(crate) fn parse_memory(table: &[u8]) -> Memory {
    let mut memory = Memory::default();
    for structure in structures(table) {
        match structure.kind {
            16 => memory.array = parse_array(&structure),
            17 => {
                if let Some(module) = parse_module(&structure) {
                    memory.modules.push(module);
                }
            }
            _ => {}
        }
    }
    memory
}

fn parse_array(s: &Structure<'_>) -> MemoryArray {
    let max_kib = s.dword(0x07);
    let max_capacity_bytes = match max_kib {
        Some(0x8000_0000) => s.qword(0x0F),
        Some(kib) => Some(u64::from(kib) * 1024),
        None => None,
    };
    let error_correction = s.byte(0x06).map(|v| match v {
        3 => "Ninguna",
        4 => "Paridad",
        5 => "ECC de un bit",
        6 => "ECC multibit",
        7 => "CRC",
        _ => "Desconocida",
    });
    MemoryArray {
        max_capacity_bytes,
        slots: s.word(0x0D),
        error_correction,
    }
}

fn parse_module(s: &Structure<'_>) -> Option<MemoryModule> {
    let size = s.word(0x0C)?;
    let size_bytes = match size {
        0 | 0xFFFF => return None, // empty slot or unknown
        0x7FFF => u64::from(s.dword(0x1C)? & 0x7FFF_FFFF) * 1024 * 1024,
        kib if kib & 0x8000 != 0 => u64::from(kib & 0x7FFF) * 1024,
        mib => u64::from(mib) * 1024 * 1024,
    };
    let speed = |offset: usize, extended: usize| match s.word(offset) {
        Some(0 | 0xFFFF) | None => s.dword(extended).filter(|v| *v != 0),
        Some(0xFFFE) => s.dword(extended),
        Some(v) => Some(u32::from(v)),
    };
    Some(MemoryModule {
        locator: s.string(0x10),
        bank: s.string(0x11),
        size_bytes,
        kind: s.byte(0x12).and_then(memory_type),
        form_factor: s.byte(0x0E).and_then(form_factor),
        speed_mts: speed(0x15, 0x54),
        configured_speed_mts: speed(0x20, 0x58),
        manufacturer: s.string(0x17),
        part_number: s.string(0x1A),
        rank: s.byte(0x1B).map(|a| a & 0x0F).filter(|r| *r != 0),
        configured_voltage_mv: s.word(0x26).filter(|v| *v != 0),
    })
}

fn memory_type(code: u8) -> Option<&'static str> {
    Some(match code {
        0x18 => "DDR3",
        0x1A => "DDR4",
        0x1B => "LPDDR",
        0x1C => "LPDDR2",
        0x1D => "LPDDR3",
        0x1E => "LPDDR4",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        _ => return None,
    })
}

fn form_factor(code: u8) -> Option<&'static str> {
    Some(match code {
        0x09 => "DIMM",
        0x0D => "SODIMM",
        0x0F => "FB-DIMM",
        0x10 => "Die",
        0x11 => "CAMM",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds one structure: formatted area (header included) + strings.
    fn structure(kind: u8, mut data: Vec<u8>, strings: &[&str]) -> Vec<u8> {
        data[0] = kind;
        data[1] = u8::try_from(data.len()).unwrap();
        let mut bytes = data;
        for s in strings {
            bytes.extend_from_slice(s.as_bytes());
            bytes.push(0);
        }
        if strings.is_empty() {
            bytes.push(0);
        }
        bytes.push(0);
        bytes
    }

    fn put16(data: &mut [u8], offset: usize, value: u16) {
        data[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn module(size_mib: u16, slot: &str) -> Vec<u8> {
        let mut data = vec![0_u8; 0x28];
        put16(&mut data, 0x0C, size_mib);
        data[0x0E] = 0x0D; // SODIMM
        data[0x10] = 1; // locator
        data[0x11] = 2; // bank
        data[0x12] = 0x1A; // DDR4
        put16(&mut data, 0x15, 3200);
        data[0x17] = 3; // manufacturer
        data[0x18] = 4; // serial (must be ignored)
        data[0x1A] = 5; // part number
        data[0x1B] = 1; // rank 1
        put16(&mut data, 0x20, 3200);
        put16(&mut data, 0x26, 1200);
        structure(
            17,
            data,
            &[
                slot,
                "BANK 0",
                "Kingston",
                "SECRET-SERIAL",
                "KF3200C20S4/16G",
            ],
        )
    }

    fn reference_table() -> Vec<u8> {
        let mut array = vec![0_u8; 0x0F];
        array[0x06] = 3; // no ECC
        array[0x07..0x0B].copy_from_slice(&(32_u32 * 1024 * 1024).to_le_bytes());
        put16(&mut array, 0x0D, 2);
        let mut table = structure(16, array, &[]);
        table.extend(module(16 * 1024, "Bottom - Slot 1 (left)"));
        table.extend(module(16 * 1024, "Bottom - Slot 2 (right)"));
        table.extend(module(0, "Empty slot"));
        table.extend(structure(127, vec![0_u8; 4], &[]));
        table
    }

    #[test]
    fn parses_modules_like_dmidecode() {
        let memory = parse_memory(&reference_table());
        assert_eq!(
            memory.array.max_capacity_bytes,
            Some(32 * 1024 * 1024 * 1024)
        );
        assert_eq!(memory.array.slots, Some(2));
        assert_eq!(memory.array.error_correction, Some("Ninguna"));
        assert_eq!(memory.modules.len(), 2, "the empty slot is skipped");
        let first = &memory.modules[0];
        assert_eq!(first.locator, "Bottom - Slot 1 (left)");
        assert_eq!(first.size_bytes, 16 * 1024 * 1024 * 1024);
        assert_eq!(first.kind, Some("DDR4"));
        assert_eq!(first.form_factor, Some("SODIMM"));
        assert_eq!(first.speed_mts, Some(3200));
        assert_eq!(first.manufacturer, "Kingston");
        assert_eq!(first.part_number, "KF3200C20S4/16G");
        assert_eq!(first.rank, Some(1));
        assert_eq!(first.configured_voltage_mv, Some(1200));
    }

    #[test]
    fn truncated_tables_do_not_panic() {
        let table = reference_table();
        for cut in 0..table.len() {
            let _ = parse_memory(&table[..cut]);
        }
    }
}
