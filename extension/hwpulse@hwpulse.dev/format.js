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
    // Rounded before splitting: 7180 s is "2 h 0 min", not "1 h 60 min".
    if (Math.round(seconds) < 60)
        return `${Math.round(seconds)} s`;
    const minutes = Math.round(seconds / 60);
    if (minutes < 60)
        return `${minutes} min`;
    return `${Math.floor(minutes / 60)} h ${minutes % 60} min`;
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
        if (value >= 1000)
            return `${(value / 1000).toFixed(compact ? 1 : 2)} GHz`;
        return `${Math.round(value)} MHz`;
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

/** Words that say nothing about which device it is. */
const FILLER_WORDS = new Set([
    'logitech', 'wireless', 'gaming', 'mouse', 'keyboard', 'lightspeed', 'bluetooth', 'receiver', 'combo',
]);

/**
 * A device name without marketing words: "G304 Lightspeed Wireless Gaming
 * Mouse" → "G304". Names that would be left empty stay as they are.
 *
 * @param {string} name
 * @returns {string}
 */
export function shortDeviceName(name) {
    const kept = name.split(/\s+/).filter(word => !FILLER_WORDS.has(word.toLowerCase()));
    return kept.length > 0 ? kept.join(' ') : name;
}

/**
 * Where the extension's own icons are, relative to its directory. They are
 * laid out as an icon theme so the app, which adds `icons/` to its theme
 * search path, gets them recoloured as symbolic icons: GTK does not
 * recolour icons that sit directly in a search path.
 */
export const ICON_DIR = 'icons/hicolor/scalable/status';

/**
 * Icon of each kind of Bluetooth device, by the noun the daemon puts after
 * its name: "Crusher ANC 2 (auriculares)".
 */
const KIND_ICONS = {
    'ratón': 'input-mouse-symbolic',
    'teclado': 'input-keyboard-symbolic',
    'mando': 'input-gaming-symbolic',
    'tableta': 'input-tablet-symbolic',
    'auriculares': 'audio-headphones-symbolic',
    'altavoz': 'audio-speakers-symbolic',
    'teléfono': 'phone-symbolic',
    'ordenador': 'computer-symbolic',
};

/**
 * Icon of a peripheral with a battery. Bluetooth says what the device is
 * (`bluetooth.device.<device>.state`); one behind a USB receiver is told by
 * its name, and is a mouse unless the name says otherwise.
 */
function peripheralIcon(metric, metrics) {
    const device = metric.id.split('.')[1];
    const bluetooth = metrics.find(m => m.id === `bluetooth.device.${device}.state`);
    const kind = bluetooth?.label.match(/\(([^()]+)\)$/)?.[1];
    if (kind in KIND_ICONS)
        return KIND_ICONS[kind];
    if (/\bkeys?\b|keyboard|teclado/i.test(metric.label))
        return 'input-keyboard-symbolic';
    if (/head(set|phones?)|earbuds|\bbuds\b|auricular/i.test(metric.label))
        return 'audio-headphones-symbolic';
    return 'input-mouse-symbolic';
}

/**
 * Icon of the component a metric belongs to. `custom` icons ship with the
 * extension (ICON_DIR/<name>.svg); the others come from the icon theme.
 *
 * @param {object} metric `{id, label}`
 * @param {object[]} [metrics] from ListMetrics, to tell what a peripheral is
 * @returns {{name: string, custom: boolean}}
 */
export function tagIcon(metric, metrics = []) {
    const [group, device, field] = metric.id.split('.');
    const custom = name => ({name, custom: true});
    const themed = name => ({name, custom: false});
    switch (group) {
    case 'cpu':
        return custom('hwpulse-cpu-symbolic');
    case 'memory':
        return custom('hwpulse-memory-symbolic');
    case 'gpu':
        return custom('hwpulse-gpu-symbolic');
    case 'disk':
        // An M.2 stick for NVMe drives; the theme's drive for the others.
        return device?.startsWith('nvme') ? custom('hwpulse-ssd-symbolic') : themed('drive-harddisk-symbolic');
    case 'hwmon':
        return custom(field?.startsWith('fan') ? 'hwpulse-fan-symbolic' : 'hwpulse-temperature-symbolic');
    case 'battery':
    case 'power':
        return themed('battery-full-symbolic');
    case 'net':
        return themed(device?.startsWith('wl') ? 'network-wireless-symbolic' : 'network-wired-symbolic');
    case 'peripheral':
        return themed(peripheralIcon(metric, metrics));
    default:
        return custom('hwpulse-pulse-symbolic');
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
        return device?.startsWith('nvme') ? 'SSD' : 'Disco';
    case 'net':
        return 'Red';
    case 'hwmon':
        return field?.startsWith('fan') ? 'Fan' : 'Temp';
    case 'battery':
    case 'power':
        return 'Bat';
    case 'peripheral':
        return shortDeviceName(metric.label.replace(/^Batería: /, ''));
    case 'hwpulse':
        return 'HwPulse';
    default:
        return group;
    }
}

/** Compiled wildcard patterns: alertClass() runs on every sample. */
const PATTERNS = new Map();
const MAX_PATTERNS = 256;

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
    let regexp = PATTERNS.get(pattern);
    if (!regexp) {
        // A handful of patterns (the rules' and the user's): never many.
        if (PATTERNS.size >= MAX_PATTERNS)
            PATTERNS.clear();
        const escaped = pattern.split('*').map(part => part.replace(/[.+?^${}()|[\]\\]/g, '\\$&'));
        regexp = new RegExp(`^${escaped.join('.*')}$`);
        PATTERNS.set(pattern, regexp);
    }
    return regexp.test(id);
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

/** How far below an alert's temperature the value turns amber. */
const WARNING_MARGIN = 10;

/**
 * Which metrics each alert rule of the daemon watches, and in which
 * direction. The colours follow the same thresholds as the notifications,
 * so the panel never disagrees with an alert.
 */
const COLOURED_RULES = [
    // The same patterns as the daemon's rules (alerts.rs), and no more: a
    // core or junction temperature runs hotter than the one the alert
    // watches, and would turn red with no alert (ADR 0014).
    {rule: 'cpu_temp', patterns: ['cpu.package.temp'], high: true, fallback: 95},
    {rule: 'gpu_temp', patterns: ['gpu.*.temp'], high: true, fallback: 87},
    {rule: 'ssd_temp', patterns: ['disk.*.temp'], high: true, fallback: 70},
    {rule: 'peripheral_battery', patterns: ['peripheral.*.battery'], high: false, fallback: 15},
];

/** The laptop battery has no HwPulse alert (GNOME warns); amber at 15 %. */
const LAPTOP_BATTERY_LOW = 15;

/**
 * Colour thresholds from the daemon's rules (`ListAlertRules`); without
 * them (an older daemon), the rules' defaults. A disabled rule colours
 * nothing.
 *
 * @param {Array<{id: string, enabled: boolean, threshold: number}>|null} rules
 * @returns {object[]} pass it to alertClass()
 */
export function colourThresholds(rules) {
    return COLOURED_RULES.flatMap(spec => {
        const rule = rules?.find(r => r.id === spec.rule);
        if (rule && !rule.enabled)
            return [];
        return [{patterns: spec.patterns, high: spec.high, threshold: rule ? rule.threshold : spec.fallback}];
    });
}

/**
 * Style class for a value near or past its alert threshold, or null:
 * temperatures turn amber 10 °C before the alert and red at it; batteries
 * turn amber at or below it.
 *
 * @param {object} metric `{id, unit}`
 * @param {number|string|undefined} value
 * @param {object[]} thresholds from colourThresholds()
 * @returns {string|null}
 */
export function alertClass(metric, value, thresholds) {
    if (typeof value !== 'number')
        return null;
    for (const {patterns, high, threshold} of thresholds) {
        if (!patterns.some(p => matches(p, metric.id)))
            continue;
        if (!high)
            return value <= threshold ? 'hwpulse-warning' : null;
        if (value >= threshold)
            return 'hwpulse-critical';
        return value >= threshold - WARNING_MARGIN ? 'hwpulse-warning' : null;
    }
    if (matches('battery.*.percent', metric.id) && value <= LAPTOP_BATTERY_LOW)
        return 'hwpulse-warning';
    return null;
}

/** Groups whose devices each get their own tag in the panel. */
const PER_DEVICE_GROUPS = new Set(['gpu', 'disk', 'net']);

/**
 * Key that groups consecutive panel metrics under one tag. GPUs, disks and
 * network interfaces also group by device, so two of them never share a
 * tag (their values could not be told apart).
 *
 * @param {object} metric `{id, label}`
 * @returns {string}
 */
export function panelGroupKey(metric) {
    const [group, device] = metric.id.split('.');
    return PER_DEVICE_GROUPS.has(group) ? `${shortTag(metric)}|${device}` : shortTag(metric);
}

/**
 * Panel metrics with each group's metrics together, in the order each
 * group first appears: `gpu.*.usage, gpu.*.temp` with two GPUs gives
 * "GPU 3% 45° GPU 10% 50°" instead of alternating tags.
 *
 * @param {object[]} metrics resolved panel metrics
 * @returns {object[]}
 */
export function groupForPanel(metrics) {
    const groups = new Map();
    for (const metric of metrics) {
        const key = panelGroupKey(metric);
        if (!groups.has(key))
            groups.set(key, []);
        groups.get(key).push(metric);
    }
    return [...groups.values()].flat();
}

/**
 * The power-state metric of the GPU that `metric` belongs to, if any.
 *
 * @param {object} metric `{id}`
 * @param {object[]} metrics from ListMetrics
 * @returns {object|null}
 */
export function gpuStateOf(metric, metrics) {
    const [group, device] = metric.id.split('.');
    if (group !== 'gpu')
        return null;
    return metrics.find(m => m.id === `gpu.${device}.state`) ?? null;
}

const VENDORS = {nvidia: 'GPU NVIDIA', amd: 'GPU AMD', intel: 'iGPU Intel'};

/**
 * Rows of the menu summary: one per component, each with a few key values.
 * `fields` are the parts of the id after `<group>.<device>.` for per-device
 * rows, or whole patterns for fixed rows.
 */
const SUMMARY_ROWS = [
    {title: 'Procesador', fields: ['cpu.usage', 'cpu.package.temp', 'cpu.power', 'cpu.freq']},
    {title: 'Memoria', fields: ['memory.usage', 'memory.used']},
    {title: 'Swap', fields: ['memory.swap.usage']},
    {group: 'gpu', fields: ['usage', 'busy', 'temp', 'power', 'vram_used']},
    {group: 'disk', fields: ['busy', 'temp', 'read', 'write']},
    {group: 'battery', fields: ['percent', 'state', 'rate', 'time_to_empty']},
    {title: 'Ventiladores', fields: ['hwmon.*.fan*']},
    {group: 'peripheral', fields: ['battery']},
];

function deviceTitle(group, device, metric, count) {
    const suffix = count > 1 ? ` ${device}` : '';
    switch (group) {
    case 'gpu': {
        const vendor = device.replace(/\d+$/, '');
        const number = Number(device.slice(vendor.length)) + 1;
        return `${VENDORS[vendor] ?? 'GPU'}${count > 1 ? ` ${number}` : ''}`;
    }
    case 'disk':
        return `${device.startsWith('nvme') ? 'SSD' : 'Disco'}${suffix}`;
    case 'battery':
        return `Batería${suffix}`;
    case 'peripheral':
        return shortDeviceName(metric.label.replace(/^Batería: /, ''));
    default:
        return device;
    }
}

function deviceRows(spec, metrics) {
    const devices = new Map();
    for (const metric of metrics) {
        const [group, device, ...rest] = metric.id.split('.');
        if (group !== spec.group)
            continue;
        if (!devices.has(device))
            devices.set(device, new Map());
        devices.get(device).set(rest.join('.'), metric);
    }
    const rows = [];
    for (const [device, fields] of devices) {
        const items = spec.fields.map(field => fields.get(field)).filter(Boolean);
        if (items.length === 0)
            continue;
        // GPUs of the same vendor are told apart by number ("GPU AMD 2"),
        // other devices by name when there are several.
        const vendor = device.replace(/\d+$/, '');
        const sameKind = spec.group === 'gpu'
            ? [...devices.keys()].filter(d => d.replace(/\d+$/, '') === vendor).length
            : devices.size;
        rows.push({
            title: deviceTitle(spec.group, device, items[0], sameKind),
            items,
            state: fields.get('state') && spec.group === 'gpu' ? fields.get('state') : null,
            icon: tagIcon(items[0], metrics),
            bar: items[0].unit === 'percent' ? items[0] : null,
        });
    }
    return rows;
}

/**
 * The menu summary for the available metrics: `[{title, items, state, icon,
 * bar}]`, where `items` are the metrics shown in the row, `state`, for GPUs,
 * the power-state metric (a sleeping GPU shows "En reposo" instead), `icon`
 * the row's icon (see tagIcon) and `bar` the percentage drawn as a bar.
 *
 * @param {object[]} metrics from ListMetrics
 * @returns {object[]}
 */
export function summaryRows(metrics) {
    const rows = [];
    for (const spec of SUMMARY_ROWS) {
        if (spec.group) {
            rows.push(...deviceRows(spec, metrics));
            continue;
        }
        const items = resolve(spec.fields, metrics);
        if (items.length > 0) {
            rows.push({
                title: spec.title,
                items,
                state: null,
                icon: tagIcon(items[0], metrics),
                bar: items[0].unit === 'percent' ? items[0] : null,
            });
        }
    }
    return rows;
}

/**
 * Text of one value in a summary row, or null to hide it (a battery that
 * is not discharging has no rate or time left).
 *
 * @param {object} metric `{id, unit}`
 * @param {number|string|undefined} value
 * @returns {string|null}
 */
export function summaryText(metric, value) {
    const optional = metric.id.startsWith('battery.') && (metric.unit === 'watts' || metric.unit === 'seconds');
    if (optional && !value)
        return null;
    const text = formatValue(metric, value, true);
    if (metric.id.startsWith('disk.') && metric.unit === 'bytes_per_second')
        return `${metric.id.endsWith('.read') ? '↓' : '↑'} ${text}`;
    return text;
}

/** Style class that gives a summary value the width of its column. */
const COLUMN_CLASSES = {
    percent: 'hwpulse-col-percent',
    celsius: 'hwpulse-col-temp',
    watts: 'hwpulse-col-power',
    megahertz: 'hwpulse-col-amount',
    bytes: 'hwpulse-col-amount',
    bytes_per_second: 'hwpulse-col-rate',
    rpm: 'hwpulse-col-rpm',
};

/**
 * Style class of a value in the menu summary, or null. Values of the same
 * kind are as wide in every row, so the columns line up and the menu keeps
 * its width while the numbers change.
 *
 * @param {object} metric `{unit}`
 * @returns {string|null}
 */
export function columnClass(metric) {
    return COLUMN_CLASSES[metric.unit] ?? null;
}

/** Values without a unit that are still short enough for the panel. */
const SHORT_TEXT = ['cpu.load.*', '*.state', '*.online'];

/**
 * Whether a metric is worth offering for the panel: a number with a unit,
 * or a short state. Names, models, versions and counters are left out of
 * the picker (they can still be added by id).
 *
 * @param {object} metric `{id, unit}`
 * @returns {boolean}
 */
export function fitsPanel(metric) {
    if (metric.unit !== 'none' && metric.unit !== 'count')
        return true;
    return SHORT_TEXT.some(pattern => matches(pattern, metric.id));
}

/**
 * Text ready to compare in a search: lower case and without accents, so
 * "nucleo" finds "Núcleo".
 *
 * @param {string} text
 * @returns {string}
 */
export function foldText(text) {
    return text.normalize('NFD').replace(/\p{Diacritic}/gu, '').toLowerCase();
}

/**
 * How many leading groups of the panel fit in `available` pixels. Groups
 * are dropped from the end, never the first one, and a "+N" marker takes
 * their place.
 *
 * @param {number[]} widths width of each group, in panel order
 * @param {number} spacing pixels between two children of the panel box
 * @param {number} marker width of the "+N" marker
 * @param {number} available pixels for the groups and the marker
 * @returns {number} groups to show, at least 1 (0 when there are none)
 */
export function groupsThatFit(widths, spacing, marker, available) {
    const total = widths.reduce((sum, width) => sum + width, 0) + spacing * Math.max(widths.length - 1, 0);
    if (total <= available)
        return widths.length;
    let used = marker;
    let shown = 0;
    for (const width of widths) {
        if (used + width + spacing > available)
            break;
        used += width + spacing;
        shown++;
    }
    return Math.min(Math.max(shown, 1), widths.length);
}
