// SPDX-License-Identifier: GPL-3.0-or-later
//
// Value formatting and metric selection. Mirrors `Unit::format` and
// `pattern_matches` in crates/hwpulse-core so the CLI, the app and the panel
// show the same text.
//
// The module is shared by the shell and the preferences, and tested with
// plain Node, so it cannot import gettext: whoever loads it hands it the
// translation functions with setTranslator(). Without them every text is
// the English one of the code.

const untranslated = text => text;
const untranslatedPlural = (singular, plural, n) => (n === 1 ? singular : plural);

let _ = untranslated;
let ngettext = untranslatedPlural;

/** Marks a text of a table for translation; it is translated when used. */
const N_ = text => text;

/**
 * Sets the functions that translate this module's texts; without
 * arguments, back to the English text of the code. The extension must do
 * the latter when it is disabled, so nothing of it stays alive here.
 *
 * @param {Function} [gettext] `text => translation`
 * @param {Function} [ngettextFunction] `(singular, plural, n) => translation`
 */
export function setTranslator(gettext = null, ngettextFunction = null) {
    _ = gettext ?? untranslated;
    ngettext = ngettextFunction ?? untranslatedPlural;
    // Nothing kept from one use to the next when the extension is disabled.
    if (gettext === null)
        PATTERNS.clear();
}

/**
 * `template` with its `{}` replaced by `value`, like the daemon fills its
 * messages.
 *
 * @param {string} template
 * @param {string|number} value
 * @returns {string}
 */
export function fill(template, value) {
    // A function: a `$` in the value is not a replacement pattern.
    return template.replace('{}', () => `${value}`);
}

/**
 * What filled the `{}` of `template` to give `text`, or null if `text` is
 * not that template filled.
 */
function unfill(template, text) {
    const at = template.indexOf('{}');
    if (at < 0)
        return null;
    const before = template.slice(0, at);
    const after = template.slice(at + 2);
    if (text.length < before.length + after.length || !text.startsWith(before) || !text.endsWith(after))
        return null;
    return text.slice(before.length, text.length - after.length);
}

/** Text of the states the daemon sends as ids. */
const STATES = new Map([
    ['charging', N_('Charging')],
    ['discharging', N_('Discharging')],
    ['fully_charged', N_('Fully charged')],
    ['empty', N_('Empty')],
    ['pending_charge', N_('Pending charge')],
    ['pending_discharge', N_('Pending discharge')],
    ['unknown', N_('Unknown')],
    ['active', N_('Active')],
    ['suspended', N_('Asleep')],
]);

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
    const hours = Math.floor(minutes / 60);
    if (hours < 48)
        return `${hours} h ${minutes % 60} min`;
    // Days of uptime: minutes say nothing (as the daemon's clients do).
    return `${Math.floor(hours / 24)} d ${hours % 24} h`;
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
    if (typeof value === 'string') {
        // Any other text comes from the daemon in the user's language.
        const state = STATES.get(value);
        return state ? _(state) : value;
    }
    if (metric.id.endsWith('.online'))
        return value ? _('Connected') : _('Disconnected');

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
 * its name: "Crusher ANC 2 (headphones)". The daemon sends the noun in the
 * user's language, so these are the same messages as the daemon's.
 */
const KIND_ICONS = [
    // Translators: kinds of Bluetooth device. They must be the same words
    // as in the daemon's catalogue, which names the devices with them.
    [N_('mouse'), 'input-mouse-symbolic'],
    [N_('keyboard'), 'input-keyboard-symbolic'],
    [N_('controller'), 'input-gaming-symbolic'],
    [N_('tablet'), 'input-tablet-symbolic'],
    [N_('headphones'), 'audio-headphones-symbolic'],
    [N_('speaker'), 'audio-speakers-symbolic'],
    [N_('phone'), 'phone-symbolic'],
    [N_('computer'), 'computer-symbolic'],
];

/**
 * The label of a peripheral's battery, as the daemon words it: the same
 * message as the daemon's, to find the device's name in it.
 */
// Translators: {} is the name of a device. It must be the same text as in
// the daemon's catalogue.
const BATTERY_LABEL = N_('Battery: {}');

/**
 * The device a battery label names ("Battery: MX Master 4" → "MX Master
 * 4"), or null if `label` is not one. The label is tried in this process's
 * language and in English: the daemon may run without a translation.
 */
function batteryDevice(label) {
    return unfill(_(BATTERY_LABEL), label) ?? unfill(BATTERY_LABEL, label);
}

/**
 * Icon of a peripheral with a battery. Bluetooth says what the device is
 * (`bluetooth.device.<device>.state`); one behind a USB receiver is told by
 * its name, and is a mouse unless the name says otherwise.
 */
function peripheralIcon(metric, metrics) {
    const device = metric.id.split('.')[1];
    const bluetooth = metrics.find(m => m.id === `bluetooth.device.${device}.state`);
    const kind = bluetooth?.label.match(/\(([^()]+)\)$/)?.[1];
    // The noun in this process's language, or in English.
    const known = kind && KIND_ICONS.find(([noun]) => kind === _(noun) || kind === noun);
    if (known)
        return known[1];
    // Words of product names, in whatever language the maker chose.
    if (/\bkeys?\b|keyboard|teclado/i.test(metric.label))
        return 'input-keyboard-symbolic';
    if (/head(set|phones?)|earbuds|\bbuds\b|aud[ií]fono|auricular/i.test(metric.label))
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
        // Translators: short tag before the values of a disk in the top
        // bar, like "CPU" or "SSD"; also the name of a disk in the menu.
        return device?.startsWith('nvme') ? 'SSD' : _('Disk');
    case 'net':
        // Translators: short tag before the values of a network interface
        // in the top bar, like "CPU" or "RAM".
        return _('Net');
    case 'hwmon':
        // Translators: short tags before the speed of a fan and before a
        // temperature of the board in the top bar, like "CPU" or "RAM".
        return field?.startsWith('fan') ? _('Fan') : _('Temp');
    case 'battery':
    case 'power':
        // Translators: short tag before the charge of the battery in the
        // top bar, like "CPU" or "RAM".
        return _('Bat');
    case 'peripheral':
        return shortDeviceName(batteryDevice(metric.label) ?? metric.label);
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

const VENDORS = new Map([
    ['nvidia', N_('NVIDIA GPU')],
    ['amd', N_('AMD GPU')],
    ['intel', N_('Intel iGPU')],
]);

/**
 * The rows the menu can show, in their default order, with the values each
 * shows by default (`fields`). `kind` says which metrics are a row's:
 *
 * - `fixed`: one row, of the metrics `owns` accepts; fields are ids or
 *   patterns.
 * - `device`: one row per device of `group` (`gpu.nvidia0`, `disk.sda`),
 *   each arranged on its own; fields are what follows `<group>.<device>.`.
 * - `group`: one row per device of `group`, all arranged together
 *   (batteries, peripherals); fields as for `device`.
 *
 * The rows of different kinds never share a metric.
 */
const MENU_ROWS = [
    {
        key: 'cpu', kind: 'fixed', title: N_('Processor'),
        fields: ['cpu.usage', 'cpu.package.temp', 'cpu.power', 'cpu.freq'],
        // Not each thread, core or CCD (cpu.thread.3.usage).
        owns: id => id.startsWith('cpu.') && !/\.\d+\./.test(id),
    },
    {
        key: 'memory', kind: 'fixed', title: N_('Memory'),
        fields: ['memory.usage', 'memory.used'],
        owns: id => id.startsWith('memory.') && !id.startsWith('memory.swap.') && !id.startsWith('memory.module.'),
    },
    {
        key: 'swap', kind: 'fixed', title: N_('Swap'),
        fields: ['memory.swap.usage'],
        owns: id => id.startsWith('memory.swap.'),
    },
    {key: 'gpu', kind: 'device', group: 'gpu', fields: ['usage', 'busy', 'temp', 'power', 'vram_used']},
    {key: 'disk', kind: 'device', group: 'disk', fields: ['busy', 'temp', 'read', 'write']},
    {
        key: 'battery', kind: 'group', group: 'battery', title: N_('Battery'),
        fields: ['percent', 'state', 'rate', 'time_to_empty'],
    },
    {
        key: 'fans', kind: 'fixed', title: N_('Fans'),
        fields: ['hwmon.*.fan*'],
        owns: id => matches('hwmon.*.fan*', id),
    },
    {key: 'peripheral', kind: 'group', group: 'peripheral', title: N_('Peripherals'), fields: ['battery']},
];

function deviceTitle(group, device, metric, count) {
    const suffix = count > 1 ? ` ${device}` : '';
    switch (group) {
    case 'gpu': {
        const vendor = device.replace(/\d+$/, '');
        const number = Number(device.slice(vendor.length)) + 1;
        const name = VENDORS.has(vendor) ? _(VENDORS.get(vendor)) : 'GPU';
        return count > 1 ? `${name} ${number}` : name;
    }
    case 'disk': {
        const name = device.startsWith('nvme') ? 'SSD' : _('Disk');
        return `${name}${suffix}`;
    }
    case 'battery': {
        const name = _('Battery');
        return `${name}${suffix}`;
    }
    case 'peripheral':
        // "Battery: MX Master 4" or "MX Master 4: connection".
        return shortDeviceName((batteryDevice(metric.label) ?? metric.label).replace(/: .*$/, ''));
    default:
        return device;
    }
}

/** The devices of `group`: `device → (field → metric)`, in list order. */
function devicesOf(group, metrics) {
    const devices = new Map();
    for (const metric of metrics) {
        const [first, device, ...rest] = metric.id.split('.');
        if (first !== group || device === undefined || rest.length === 0)
            continue;
        if (!devices.has(device))
            devices.set(device, new Map());
        devices.get(device).set(rest.join('.'), metric);
    }
    return devices;
}

/**
 * How many devices of the same kind as `device` there are: GPUs of the same
 * vendor are told apart by number ("GPU AMD 2"), other devices by name.
 */
function sameKind(group, device, devices) {
    if (group !== 'gpu')
        return devices.size;
    const vendor = device.replace(/\d+$/, '');
    return [...devices.keys()].filter(d => d.replace(/\d+$/, '') === vendor).length;
}

/**
 * The menu's rows for the available metrics, arranged as the `menu-rows`
 * setting says: `[{key, spec, device, title, shown, fields}]`, in menu
 * order. `key` names the row in the setting (`cpu`, `gpu.nvidia0`,
 * `peripheral`); `device` is set for a row of one device. Rows the setting
 * does not name (every row by default, a device plugged in later) are shown
 * with their default values, after the named ones and in their default
 * order.
 *
 * @param {object[]} metrics from ListMetrics
 * @param {Array} [saved] the setting: `[key, shown, fields]` entries
 * @returns {object[]}
 */
export function menuLayout(metrics, saved = []) {
    const rows = [];
    for (const spec of MENU_ROWS) {
        if (spec.kind === 'fixed') {
            if (metrics.some(m => spec.owns(m.id)))
                rows.push({key: spec.key, spec, device: null, title: _(spec.title)});
            continue;
        }
        const devices = devicesOf(spec.group, metrics);
        if (spec.kind === 'group') {
            if (devices.size > 0)
                rows.push({key: spec.key, spec, device: null, title: _(spec.title)});
            continue;
        }
        for (const [device, fields] of devices) {
            const first = fields.values().next().value;
            rows.push({
                key: `${spec.group}.${device}`,
                spec,
                device,
                title: deviceTitle(spec.group, device, first, sameKind(spec.group, device, devices)),
            });
        }
    }
    const named = new Map(saved.map(([key, shown, fields], index) => [key, {shown, fields, index}]));
    return rows
        .map((row, index) => {
            const entry = named.get(row.key);
            return {
                row: {...row, shown: entry?.shown ?? true, fields: entry?.fields ?? row.spec.fields},
                order: entry?.index ?? saved.length + index,
            };
        })
        .sort((a, b) => a.order - b.order)
        .map(({row}) => row);
}

/**
 * The values a menu row can offer in the preferences, `[{field, metric}]`:
 * numbers and short states, as in the panel's picker. Those it shows by
 * default come first. A GPU's power state is not one: the row says "Asleep"
 * by itself.
 *
 * @param {object} row from menuLayout
 * @param {object[]} metrics from ListMetrics
 * @returns {object[]}
 */
export function menuCandidates(row, metrics) {
    let found;
    if (row.spec.kind === 'fixed') {
        found = metrics.filter(m => row.spec.owns(m.id) && fitsPanel(m)).map(m => [m.id, m]);
    } else {
        const devices = devicesOf(row.spec.group, metrics);
        const lists = row.device === null ? [...devices.values()] : [devices.get(row.device) ?? new Map()];
        const fields = new Map();
        for (const list of lists) {
            for (const [field, metric] of list) {
                const powerState = row.spec.group === 'gpu' && field === 'state';
                if (!powerState && fitsPanel(metric) && !fields.has(field))
                    fields.set(field, metric);
            }
        }
        found = [...fields];
    }
    const rank = ([field]) => {
        const index = row.spec.fields.findIndex(pattern => matches(pattern, field));
        return index < 0 ? row.spec.fields.length : index;
    };
    return found
        .map((entry, index) => ({entry, index}))
        .sort((a, b) => rank(a.entry) - rank(b.entry) || a.index - b.index)
        .map(({entry: [field, metric]}) => ({field, metric}));
}

/**
 * The name of a value in the preferences. A peripheral's metrics name the
 * device ("Battery: MX Master 4"), but the row stands for all of them.
 *
 * @param {object} row from menuLayout
 * @param {object} metric `{label}`
 * @returns {string}
 */
export function candidateLabel(row, metric) {
    if (row.spec.key !== 'peripheral')
        return metric.label;
    if (batteryDevice(metric.label) !== null)
        return _('Battery');
    const rest = metric.label.split(': ').slice(1).join(': ');
    return rest ? rest[0].toUpperCase() + rest.slice(1) : metric.label;
}

/**
 * The values a row shows, as candidate fields in its order (its patterns
 * are expanded).
 *
 * @param {object} row from menuLayout
 * @param {object[]} candidates from menuCandidates
 * @returns {string[]}
 */
export function chosenFields(row, candidates) {
    const chosen = [];
    for (const pattern of row.fields) {
        for (const {field} of candidates) {
            if (matches(pattern, field) && !chosen.includes(field))
                chosen.push(field);
        }
    }
    return chosen;
}

/**
 * A row's values with `field` added at the end, or taken out.
 *
 * @param {object} row from menuLayout
 * @param {object[]} candidates from menuCandidates
 * @param {string} field
 * @returns {string[]}
 */
export function toggleField(row, candidates, field) {
    const chosen = chosenFields(row, candidates);
    return chosen.includes(field) ? chosen.filter(f => f !== field) : [...chosen, field];
}

/**
 * The `menu-rows` value for `layout`. Rows of devices that are not here now
 * (an external disk, a peripheral) keep what was saved for them.
 *
 * @param {object[]} layout from menuLayout, possibly rearranged
 * @param {Array} [saved] the setting it came from
 * @returns {Array} `[key, shown, fields]` entries
 */
export function layoutValue(layout, saved = []) {
    const here = new Set(layout.map(row => row.key));
    return [
        ...layout.map(row => [row.key, row.shown, row.fields]),
        ...saved.filter(([key]) => !here.has(key)),
    ];
}

/**
 * The menu summary for the available metrics: `[{title, items, state, icon,
 * bar}]`, where `items` are the metrics shown in the row, `state`, for GPUs,
 * the power-state metric (a sleeping GPU shows "Asleep" instead), `icon`
 * the row's icon (see tagIcon) and `bar` the percentage drawn as a bar.
 *
 * @param {object[]} metrics from ListMetrics
 * @param {Array} [saved] the `menu-rows` setting (see menuLayout)
 * @returns {object[]}
 */
export function summaryRows(metrics, saved = []) {
    const out = [];
    const push = (title, items, state) => {
        if (items.length > 0) {
            out.push({
                title,
                items,
                state,
                icon: tagIcon(items[0], metrics),
                bar: items[0].unit === 'percent' ? items[0] : null,
            });
        }
    };
    for (const row of menuLayout(metrics, saved)) {
        if (!row.shown)
            continue;
        const {spec} = row;
        if (spec.kind === 'fixed') {
            push(row.title, resolve(row.fields, metrics).filter(m => spec.owns(m.id)), null);
            continue;
        }
        const devices = devicesOf(spec.group, metrics);
        const shown = row.device === null ? [...devices.keys()] : [row.device];
        for (const device of shown) {
            const fields = devices.get(device);
            const items = row.fields.map(field => fields.get(field)).filter(Boolean);
            const title = row.device === null && items.length > 0
                ? deviceTitle(spec.group, device, items[0], sameKind(spec.group, device, devices))
                : row.title;
            push(title, items, spec.group === 'gpu' ? fields.get('state') ?? null : null);
        }
    }
    return out;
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
 * What the menu says about the values the top bar had no room for.
 *
 * @param {number} count values hidden behind the "+N" marker
 * @returns {string}
 */
export function overflowText(count) {
    const text = ngettext('One value does not fit in the top bar', '{} values do not fit in the top bar', count);
    return fill(text, count);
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
