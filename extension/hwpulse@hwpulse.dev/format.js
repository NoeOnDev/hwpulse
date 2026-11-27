// SPDX-License-Identifier: GPL-3.0-or-later
//
// Value formatting and metric selection. Mirrors `Unit::format` and
// `pattern_matches` in crates/hwpulse-core so the CLI, the app and the panel
// show the same text.

const STATES = {
    charging: 'Cargando',
    discharging: 'Descargando',
    fully_charged: 'Completa',
    empty: 'Vacía',
    pending_charge: 'Carga pendiente',
    pending_discharge: 'Descarga pendiente',
    unknown: 'Desconocido',
    active: 'Activa',
    suspended: 'En reposo',
};

function formatBytes(value, suffix, decimals) {
    const steps = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
    let scaled = value;
    let step = 0;
    while (Math.abs(scaled) >= 1024 && step < steps.length - 1) {
        scaled /= 1024;
        step++;
    }
    const digits = step === 0 ? 0 : decimals;
    return `${scaled.toFixed(digits)} ${steps[step]}${suffix}`;
}

function formatDuration(seconds) {
    if (seconds < 60)
        return `${Math.round(seconds)} s`;
    const minutes = seconds / 60;
    if (minutes < 60)
        return `${Math.round(minutes)} min`;
    return `${Math.floor(minutes / 60)} h ${Math.round(minutes % 60)} min`;
}

/**
 * Formats a metric value for people.
 *
 * @param {object} metric `{id, unit}` from ListMetrics
 * @param {number|string|undefined} value
 * @param {boolean} [compact] shorter form for the panel
 * @returns {string}
 */
export function formatValue(metric, value, compact = false) {
    if (value === undefined || value === null)
        return '—';
    if (typeof value === 'string')
        return STATES[value] ?? value;
    if (metric.id.endsWith('.online'))
        return value ? 'Conectado' : 'Desconectado';

    switch (metric.unit) {
    case 'celsius':
        return compact ? `${Math.round(value)}°` : `${Math.round(value)} °C`;
    case 'percent':
        if (compact)
            return `${Math.round(value)}%`;
        return value > 0 && value < 1 ? `${value.toFixed(2)} %` : `${value.toFixed(1)} %`;
    case 'megahertz':
        return compact && value >= 1000 ? `${(value / 1000).toFixed(1)} GHz` : `${Math.round(value)} MHz`;
    case 'watts':
        return compact ? `${Math.round(value)} W` : `${value.toFixed(1)} W`;
    case 'megatransfers_per_second':
        return `${Math.round(value)} MT/s`;
    case 'watt_hours':
        return `${value.toFixed(2)} Wh`;
    case 'volts':
        return `${value.toFixed(2)} V`;
    case 'amperes':
        return `${value.toFixed(2)} A`;
    case 'bytes':
        return formatBytes(value, '', 1);
    case 'bytes_per_second':
        return formatBytes(value, '/s', 1);
    case 'megabits_per_second':
        return value >= 1000 ? `${(value / 1000).toFixed(1)} Gb/s` : `${Math.round(value)} Mb/s`;
    case 'dbm':
        return `${Math.round(value)} dBm`;
    case 'rpm':
        return `${Math.round(value)} RPM`;
    case 'seconds':
        return formatDuration(value);
    default:
        return Number.isInteger(value) ? `${value}` : value.toFixed(2);
    }
}

/**
 * Short tag shown before a value in the panel, e.g. "CPU" or "GPU".
 *
 * @param {object} metric `{id, label}`
 * @returns {string}
 */
export function shortTag(metric) {
    const [group, device, field] = metric.id.split('.');
    switch (group) {
    case 'cpu':
        return 'CPU';
    case 'memory':
        return device === 'swap' ? 'Swap' : 'RAM';
    case 'gpu':
        return device.startsWith('intel') ? 'iGPU' : 'GPU';
    case 'disk':
        return 'SSD';
    case 'hwmon':
        return field?.startsWith('fan') ? 'Fan' : 'Temp';
    case 'battery':
    case 'power':
        return 'Bat';
    case 'peripheral':
        return metric.label.replace(/^Batería: /, '').split(' ').slice(0, 2).join(' ');
    case 'hwpulse':
        return 'HwPulse';
    default:
        return group;
    }
}

/**
 * Whether `id` matches `pattern`, where `*` matches any run of characters.
 *
 * @param {string} pattern
 * @param {string} id
 * @returns {boolean}
 */
export function matches(pattern, id) {
    if (!pattern.includes('*'))
        return pattern === id;
    const escaped = pattern.split('*').map(part => part.replace(/[.+?^${}()|[\]\\]/g, '\\$&'));
    return new RegExp(`^${escaped.join('.*')}$`).test(id);
}

/**
 * Metrics matching the patterns, in pattern order, without duplicates.
 *
 * @param {string[]} patterns
 * @param {object[]} metrics from ListMetrics
 * @returns {object[]}
 */
export function resolve(patterns, metrics) {
    const seen = new Set();
    const result = [];
    for (const pattern of patterns) {
        for (const metric of metrics) {
            if (!seen.has(metric.id) && matches(pattern, metric.id)) {
                seen.add(metric.id);
                result.push(metric);
            }
        }
    }
    return result;
}

/**
 * Style class for a value that crosses a warning threshold, or null.
 *
 * @param {object} metric `{id, unit}`
 * @param {number|string|undefined} value
 * @param {{warning: number, critical: number}} temperature thresholds in °C
 * @returns {string|null}
 */
export function alertClass(metric, value, temperature) {
    if (typeof value !== 'number')
        return null;
    if (metric.unit === 'celsius') {
        if (value >= temperature.critical)
            return 'hwpulse-critical';
        if (value >= temperature.warning)
            return 'hwpulse-warning';
    }
    const isBattery = metric.id.startsWith('peripheral.') || metric.id.endsWith('.percent');
    if (isBattery && metric.unit === 'percent' && value <= 15)
        return 'hwpulse-warning';
    return null;
}
