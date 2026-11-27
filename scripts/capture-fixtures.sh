#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Capture the sysfs/procfs files HwPulse providers read, so they can be
# tested against real data without the hardware.
#
# Usage: scripts/capture-fixtures.sh [machine-name]
#
# Only small, readable text files are copied. Serial numbers, UUIDs and MAC
# addresses are replaced with "REDACTED" before anything is written. Files
# that need root are skipped (they will simply be absent from the fixture).

set -euo pipefail
shopt -s nullglob

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

default_name="$(tr '[:upper:] ' '[:lower:]-' </sys/class/dmi/id/product_name 2>/dev/null \
    | tr -cd 'a-z0-9-' | sed 's/-\{2,\}/-/g; s/-$//')"
name="${1:-${default_name:-unknown-machine}}"
out="$repo_root/fixtures/$name"

max_bytes=16384
count=0

# Files whose contents identify this specific machine or its owner.
is_sensitive() {
    case "$(basename "$1")" in
        *serial* | *uuid* | address | product_serial | board_serial | chassis_serial) return 0 ;;
        *) return 1 ;;
    esac
}

capture() {
    local src dest
    for src in "$@"; do
        [[ -f "$src" && -r "$src" ]] || continue
        dest="$out$src"
        mkdir -p "$(dirname "$dest")"
        if is_sensitive "$src"; then
            echo "REDACTED" >"$dest"
        elif ! head -c "$max_bytes" "$src" >"$dest" 2>/dev/null; then
            rm -f "$dest"
            continue
        fi
        count=$((count + 1))
    done
}

rm -rf "$out"
mkdir -p "$out"

# procfs
capture /proc/{stat,meminfo,diskstats,loadavg,uptime,cpuinfo} /proc/net/dev /proc/pressure/{cpu,memory,io}

# CPU topology, frequency and driver state
capture /sys/devices/system/cpu/{online,present,possible}
capture /sys/devices/system/cpu/cpu[0-9]*/topology/{core_id,physical_package_id,thread_siblings_list}
capture /sys/devices/system/cpu/cpu[0-9]*/cpufreq/{scaling_cur_freq,scaling_min_freq,scaling_max_freq,cpuinfo_min_freq,cpuinfo_max_freq,base_frequency,scaling_governor,scaling_driver,energy_performance_preference}
capture /sys/devices/system/cpu/intel_pstate/*
capture /sys/firmware/acpi/{platform_profile,platform_profile_choices}

# hwmon sensors (temperatures, fans, voltages, currents, power)
for dir in /sys/class/hwmon/hwmon*; do
    capture "$dir"/name "$dir"/{temp,fan,in,curr,power}*_{input,label,max,min,crit,lowest,highest,alarm}
done

# Thermal zones
capture /sys/class/thermal/thermal_zone*/{type,temp}

# GPUs: Intel frequencies/RC6, connectors, runtime PM of every display device
capture /sys/class/drm/card[0-9]/gt_{act,cur,min,max,boost,RP0,RP1,RPn}_freq_mhz
capture /sys/class/drm/card[0-9]/power/rc6_residency_ms
capture /sys/class/drm/card[0-9]/device/{vendor,device}
capture /sys/class/drm/card[0-9]-*/{status,enabled,modes}
for dev in /sys/bus/pci/devices/*; do
    [[ "$(cat "$dev/class" 2>/dev/null)" == 0x03* ]] || continue
    capture "$dev"/{vendor,device,class} "$dev"/power/{runtime_status,control}
done

# Power supplies (battery, AC adapter, USB-C, HID++ peripherals)
capture /sys/class/power_supply/*/{type,status,online,present,capacity,capacity_level,energy_now,energy_full,energy_full_design,charge_now,charge_full,charge_full_design,cycle_count,voltage_now,voltage_min_design,current_now,power_now,technology,manufacturer,model_name,serial_number}

# Storage
capture /sys/class/nvme/nvme*/{model,firmware_rev,serial}
capture /sys/block/nvme*/stat /sys/block/nvme*/queue/rotational

# RAPL metadata (energy counters themselves need root and are skipped)
capture /sys/class/powercap/intel-rapl:*/{name,max_energy_range_uj,energy_uj}
capture /sys/class/powercap/intel-rapl:*/constraint_*_{name,power_limit_uw}

# Network interfaces (state and speed only; MAC addresses are redacted)
capture /proc/net/wireless /sys/class/net/*/{operstate,speed,address}

# Operating system and boot
capture /etc/os-release /etc/prime-discrete /proc/sys/kernel/osrelease
capture /sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c
capture /sys/class/backlight/*/{brightness,max_brightness}

# USB and PCI devices (serial numbers are redacted; EDID is not captured
# because it contains the monitor's serial number)
capture /sys/bus/usb/devices/*/{idVendor,idProduct,manufacturer,product,speed,version,bDeviceClass,serial}
capture /sys/bus/pci/devices/*/{vendor,device,class}

# Public DMI identification (serials and UUID are redacted)
capture /sys/class/dmi/id/{sys_vendor,product_name,product_version,board_vendor,board_name,bios_vendor,bios_version,bios_date,chassis_type,product_serial,product_uuid}

cat >"$out/MANIFEST" <<EOF
machine: $name
captured: $(date -u +%Y-%m-%dT%H:%M:%SZ)
kernel: $(uname -r)
files: $count
redacted: serial numbers, UUIDs and MAC addresses
EOF

echo "Captured $count files into ${out#"$repo_root"/}"
