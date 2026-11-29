// SPDX-License-Identifier: GPL-3.0-or-later
// Unit tests for format.js (pure JavaScript, run with `node --test`).

import assert from 'node:assert/strict';
import {existsSync} from 'node:fs';
import {test} from 'node:test';

import {
    ICON_DIR, alertClass, candidateLabel, chosenFields, colourThresholds, columnClass, fitsPanel, foldText, formatValue,
    gpuStateOf, groupForPanel, groupsThatFit, layoutValue, matches, menuCandidates, menuLayout, panelGroupKey, resolve,
    shortDeviceName, shortTag, summaryRows, summaryText, tagIcon, toggleField,
} from '../hwpulse@hwpulse.dev/format.js';

const metric = (id, unit, label = '') => ({id, unit, label});

test('formats values like the Rust core', () => {
    assert.equal(formatValue(metric('cpu.package.temp', 'celsius'), 61.4), '61 °C');
    assert.equal(formatValue(metric('cpu.usage', 'percent'), 4.26), '4.3 %');
    assert.equal(formatValue(metric('hwpulse.self.cpu', 'percent'), 0.083), '0.08 %');
    assert.equal(formatValue(metric('memory.used', 'bytes'), 16 * 1024 ** 3), '16.0 GiB');
    assert.equal(formatValue(metric('disk.nvme0n1.write', 'bytes_per_second'), 1536), '1.5 KiB/s');
    assert.equal(formatValue(metric('battery.bat0.time_to_empty', 'seconds'), 5400), '1 h 30 min');
    // Rounded before splitting into hours and minutes.
    assert.equal(formatValue(metric('battery.bat0.time_to_empty', 'seconds'), 7180), '2 h 0 min');
    assert.equal(formatValue(metric('battery.bat0.time_to_empty', 'seconds'), 59.6), '1 min');
    assert.equal(formatValue(metric('memory.module.1.speed', 'megatransfers_per_second'), 3200), '3200 MT/s');
    assert.equal(formatValue(metric('cpu.freq', 'megahertz'), 3494), '3.49 GHz');
    assert.equal(formatValue(metric('gpu.intel0.freq', 'megahertz'), 350), '350 MHz');
});

test('compact panel form', () => {
    assert.equal(formatValue(metric('cpu.package.temp', 'celsius'), 61.6, true), '62°');
    assert.equal(formatValue(metric('cpu.usage', 'percent'), 11.6, true), '12%');
    assert.equal(formatValue(metric('cpu.freq', 'megahertz'), 3187, true), '3.2 GHz');
    assert.equal(formatValue(metric('gpu.nvidia0.power', 'watts'), 21.7, true), '22 W');
});

test('states and missing values', () => {
    assert.equal(formatValue(metric('battery.bat0.state', 'none'), 'fully_charged'), 'Completa');
    assert.equal(formatValue(metric('gpu.nvidia0.state', 'none'), 'suspended'), 'En reposo');
    assert.equal(formatValue(metric('power.adp1.online', 'none'), 1), 'Conectado');
    assert.equal(formatValue(metric('cpu.usage', 'percent'), undefined), '—');
});

test('patterns match like pattern_matches', () => {
    assert.ok(matches('cpu.*', 'cpu.core.0.temp'));
    assert.ok(matches('*.temp', 'gpu.nvidia0.temp'));
    assert.ok(matches('gpu.*.temp', 'gpu.nvidia0.temp'));
    assert.ok(!matches('cpu.usage', 'cpu.usage.max'));
    assert.ok(!matches('gpu.*', 'cpu.usage'));
});

test('a compiled pattern answers the same the next time', () => {
    for (let i = 0; i < 2; i++) {
        assert.ok(matches('disk.*.temp', 'disk.nvme0n1.temp'));
        assert.ok(!matches('disk.*.temp', 'diskXnvme0n1Xtemp'), 'dots are literal');
        assert.ok(!matches('disk.*.temp', 'disk.nvme0n1.temp.max'));
    }
});

test('resolve keeps pattern order without duplicates', () => {
    const metrics = [metric('cpu.usage', 'percent'), metric('cpu.package.temp', 'celsius'), metric('gpu.nvidia0.temp', 'celsius')];
    const ids = resolve(['*.temp', 'cpu.*'], metrics).map(m => m.id);
    assert.deepEqual(ids, ['cpu.package.temp', 'gpu.nvidia0.temp', 'cpu.usage']);
});

test('short tags', () => {
    assert.equal(shortTag(metric('gpu.intel0.busy', 'percent')), 'iGPU');
    assert.equal(shortTag(metric('gpu.nvidia0.temp', 'celsius')), 'GPU');
    assert.equal(shortTag(metric('memory.swap.usage', 'percent')), 'Swap');
    assert.equal(shortTag(metric('peripheral.mx_master_4.battery', 'percent', 'Batería: MX Master 4')), 'MX Master 4');
    assert.equal(shortTag(metric('peripheral.g304.battery', 'percent', 'Batería: G304 Lightspeed Wireless Gaming Mouse')), 'G304');
    assert.equal(shortTag(metric('disk.nvme0n1.temp', 'celsius')), 'SSD');
    assert.equal(shortTag(metric('disk.sda.temp', 'celsius')), 'Disco');
    assert.equal(shortTag(metric('net.eno1.rx', 'bytes_per_second')), 'Red');
});

test('colours follow the alert rules', () => {
    const rules = [
        {id: 'cpu_temp', enabled: true, threshold: 95},
        {id: 'gpu_temp', enabled: false, threshold: 87},
        {id: 'peripheral_battery', enabled: true, threshold: 20},
    ];
    const thresholds = colourThresholds(rules);
    const temp = metric('cpu.package.temp', 'celsius');
    assert.equal(alertClass(temp, 80, thresholds), null);
    assert.equal(alertClass(temp, 85, thresholds), 'hwpulse-warning');
    assert.equal(alertClass(temp, 95, thresholds), 'hwpulse-critical');
    // A disabled rule colours nothing.
    assert.equal(alertClass(metric('gpu.nvidia0.temp', 'celsius'), 99, thresholds), null);
    // Rules missing from the list keep their defaults (SSD at 70 °C).
    assert.equal(alertClass(metric('disk.nvme0n1.temp', 'celsius'), 70, thresholds), 'hwpulse-critical');
    assert.equal(alertClass(metric('peripheral.mx_keys_mini.battery', 'percent'), 20, thresholds), 'hwpulse-warning');
    assert.equal(alertClass(metric('peripheral.mx_keys_mini.battery', 'percent'), 21, thresholds), null);
    assert.equal(alertClass(metric('battery.bat0.percent', 'percent'), 12, thresholds), 'hwpulse-warning');
    assert.equal(alertClass(metric('cpu.usage', 'percent'), 99, thresholds), null);
    // Only what the alert watches: a hot core or junction alone is no alert.
    assert.equal(alertClass(metric('cpu.core.0.temp', 'celsius'), 99, thresholds), null);
    assert.equal(alertClass(metric('gpu.amd0.temp_junction', 'celsius'), 99, thresholds), null);
    // Without the daemon's rules: the defaults.
    assert.equal(alertClass(metric('gpu.nvidia0.temp', 'celsius'), 80, colourThresholds(null)), 'hwpulse-warning');
});

test('panel groups split GPUs by device', () => {
    assert.equal(panelGroupKey(metric('gpu.nvidia0.usage', 'percent')), panelGroupKey(metric('gpu.nvidia0.temp', 'celsius')));
    assert.notEqual(panelGroupKey(metric('gpu.amd0.temp', 'celsius')), panelGroupKey(metric('gpu.nvidia0.temp', 'celsius')));
    assert.equal(panelGroupKey(metric('cpu.usage', 'percent')), 'CPU');
    // Two disks or two network interfaces never share a tag either.
    assert.equal(panelGroupKey(metric('disk.nvme0n1.temp', 'celsius')), panelGroupKey(metric('disk.nvme0n1.read', 'bytes_per_second')));
    assert.notEqual(panelGroupKey(metric('disk.nvme0n1.temp', 'celsius')), panelGroupKey(metric('disk.nvme1n1.temp', 'celsius')));
    assert.notEqual(panelGroupKey(metric('net.eno1.rx', 'bytes_per_second')), panelGroupKey(metric('net.wlo1.rx', 'bytes_per_second')));
    const metrics = [metric('gpu.nvidia0.state', 'none'), metric('gpu.nvidia0.temp', 'celsius')];
    assert.equal(gpuStateOf(metrics[1], metrics).id, 'gpu.nvidia0.state');
    assert.equal(gpuStateOf(metric('cpu.usage', 'percent'), metrics), null);
});

test('summary has one row per component', () => {
    const metrics = [
        metric('cpu.usage', 'percent'), metric('cpu.load.1', 'none'), metric('cpu.package.temp', 'celsius'),
        metric('memory.usage', 'percent'), metric('memory.used', 'bytes'), metric('memory.available', 'bytes'),
        metric('gpu.intel0.busy', 'percent'), metric('gpu.intel0.freq', 'megahertz'),
        metric('gpu.nvidia0.state', 'none'), metric('gpu.nvidia0.temp', 'celsius'), metric('gpu.nvidia0.usage', 'percent'),
        metric('disk.nvme0n1.read', 'bytes_per_second'), metric('disk.nvme0n1.smart.health', 'none'),
        metric('hwmon.acpitz.temp1', 'celsius'), metric('hwmon.hp.fan1', 'rpm'), metric('hwmon.hp.fan2', 'rpm'),
        metric('peripheral.mx_master_4.battery', 'percent', 'Batería: MX Master 4'),
        metric('peripheral.mx_master_4.dpi', 'none'),
    ];
    const rows = summaryRows(metrics);
    assert.deepEqual(rows.map(r => r.title), ['Procesador', 'Memoria', 'iGPU Intel', 'GPU NVIDIA', 'SSD', 'Ventiladores', 'MX Master 4']);
    assert.equal(rows[0].bar.id, 'cpu.usage');
    assert.equal(rows[4].bar, null); // SSD: temperature first, no bar
    assert.equal(rows[5].icon.name, 'hwpulse-fan-symbolic');
    assert.deepEqual(rows[0].items.map(m => m.id), ['cpu.usage', 'cpu.package.temp']);
    assert.deepEqual(rows[3].items.map(m => m.id), ['gpu.nvidia0.usage', 'gpu.nvidia0.temp']);
    assert.equal(rows[3].state.id, 'gpu.nvidia0.state');
    assert.equal(rows[2].state, null);
    assert.deepEqual(rows[5].items.map(m => m.id), ['hwmon.hp.fan1', 'hwmon.hp.fan2']);
});

test('a disk that reports its activity gets a bar, like the app', () => {
    const metrics = [
        metric('disk.nvme0n1.read', 'bytes_per_second'), metric('disk.nvme0n1.write', 'bytes_per_second'),
        metric('disk.nvme0n1.busy', 'percent'), metric('disk.nvme0n1.temp', 'celsius'),
    ];
    const [row] = summaryRows(metrics);
    assert.equal(row.bar.id, 'disk.nvme0n1.busy');
    assert.deepEqual(row.items.map(m => m.id), ['disk.nvme0n1.busy', 'disk.nvme0n1.temp', 'disk.nvme0n1.read', 'disk.nvme0n1.write']);
    assert.deepEqual(row.icon, {name: 'hwpulse-ssd-symbolic', custom: true});
});

test('panel keeps each group together', () => {
    const metrics = ['gpu.amd0.usage', 'gpu.amd1.usage', 'cpu.usage', 'gpu.amd0.temp', 'gpu.amd1.temp', 'cpu.package.temp']
        .map(id => metric(id, 'percent'));
    assert.deepEqual(groupForPanel(metrics).map(m => m.id), [
        'gpu.amd0.usage', 'gpu.amd0.temp', 'gpu.amd1.usage', 'gpu.amd1.temp', 'cpu.usage', 'cpu.package.temp',
    ]);
});

test('devices of the same kind are numbered', () => {
    const metrics = [
        metric('gpu.amd0.usage', 'percent'), metric('gpu.amd1.usage', 'percent'), metric('gpu.intel0.busy', 'percent'),
        metric('disk.nvme0n1.temp', 'celsius'), metric('disk.sda.temp', 'celsius'),
    ];
    assert.deepEqual(summaryRows(metrics).map(r => r.title), ['GPU AMD 1', 'GPU AMD 2', 'iGPU Intel', 'SSD nvme0n1', 'Disco sda']);
});

test('summary values', () => {
    assert.equal(summaryText(metric('disk.nvme0n1.read', 'bytes_per_second'), 2048), '↓ 2.0 KiB/s');
    assert.equal(summaryText(metric('disk.nvme0n1.write', 'bytes_per_second'), 0), '↑ 0 B/s');
    assert.equal(summaryText(metric('battery.bat0.rate', 'watts'), 0), null);
    assert.equal(summaryText(metric('battery.bat0.time_to_empty', 'seconds'), 0), null);
    assert.equal(summaryText(metric('battery.bat0.rate', 'watts'), undefined), null);
    assert.equal(summaryText(metric('cpu.usage', 'percent'), undefined), '—');
    assert.equal(summaryText(metric('battery.bat0.rate', 'watts'), 12.4), '12 W');
    assert.equal(summaryText(metric('cpu.package.temp', 'celsius'), 71.2), '71°');
});

test('short device names drop filler words', () => {
    assert.equal(shortDeviceName('G304 Lightspeed Wireless Gaming Mouse'), 'G304');
    assert.equal(shortDeviceName('MX Keys Mini'), 'MX Keys Mini');
    assert.equal(shortDeviceName('Wireless Mouse'), 'Wireless Mouse');
});

test('icons by component', () => {
    assert.deepEqual(tagIcon(metric('cpu.package.temp', 'celsius')), {name: 'hwpulse-cpu-symbolic', custom: true});
    assert.deepEqual(tagIcon(metric('memory.swap.usage', 'percent')), {name: 'hwpulse-memory-symbolic', custom: true});
    assert.deepEqual(tagIcon(metric('hwmon.hp.fan1', 'rpm')), {name: 'hwpulse-fan-symbolic', custom: true});
    assert.deepEqual(tagIcon(metric('hwmon.acpitz.temp1', 'celsius')), {name: 'hwpulse-temperature-symbolic', custom: true});
    // An M.2 stick for NVMe drives, the theme's drive for the others.
    assert.deepEqual(tagIcon(metric('disk.nvme0n1.temp', 'celsius')), {name: 'hwpulse-ssd-symbolic', custom: true});
    assert.deepEqual(tagIcon(metric('disk.sda.temp', 'celsius')), {name: 'drive-harddisk-symbolic', custom: false});
    assert.equal(tagIcon(metric('net.wlo1.rx', 'bytes_per_second')).name, 'network-wireless-symbolic');
    assert.equal(tagIcon(metric('net.eno1.rx', 'bytes_per_second')).name, 'network-wired-symbolic');
    assert.equal(tagIcon(metric('peripheral.mx_keys_mini.battery', 'percent', 'Batería: MX Keys Mini')).name, 'input-keyboard-symbolic');
    assert.equal(tagIcon(metric('peripheral.mx_master_4.battery', 'percent', 'Batería: MX Master 4')).name, 'input-mouse-symbolic');
    assert.equal(tagIcon(metric('peripheral.arctis_7.battery', 'percent', 'Batería: Arctis 7 Headset')).name, 'audio-headphones-symbolic');
});

test('Bluetooth says what a peripheral is', () => {
    const metrics = [
        metric('peripheral.crusher_anc_2.battery', 'percent', 'Batería: Crusher ANC 2'),
        metric('bluetooth.device.crusher_anc_2.state', 'none', 'Crusher ANC 2 (auriculares)'),
        metric('peripheral.mx_keys_mini.battery', 'percent', 'Batería: MX Keys Mini'),
        metric('bluetooth.device.mx_keys_mini.state', 'none', 'MX Keys Mini (teclado)'),
        metric('peripheral.pad.battery', 'percent', 'Batería: Pad'),
        metric('bluetooth.device.pad.state', 'none', 'Pad (mando)'),
        metric('peripheral.thing.battery', 'percent', 'Batería: Thing'),
        metric('bluetooth.device.thing.state', 'none', 'Thing'),
    ];
    const icon = id => tagIcon(metrics.find(m => m.id === id), metrics).name;
    assert.equal(icon('peripheral.crusher_anc_2.battery'), 'audio-headphones-symbolic');
    assert.equal(icon('peripheral.mx_keys_mini.battery'), 'input-keyboard-symbolic');
    assert.equal(icon('peripheral.pad.battery'), 'input-gaming-symbolic');
    // A kind Bluetooth does not give: by name, a mouse by default.
    assert.equal(icon('peripheral.thing.battery'), 'input-mouse-symbolic');
    // The menu row gets it too.
    const row = summaryRows(metrics).find(r => r.title === 'Crusher ANC 2');
    assert.equal(row.icon.name, 'audio-headphones-symbolic');
});

test('own icons are files in the icon theme layout', () => {
    // The app finds them as theme icons under icons/ (see ICON_DIR).
    assert.equal(ICON_DIR, 'icons/hicolor/scalable/status');
    const ids = ['cpu.usage', 'memory.usage', 'gpu.nvidia0.usage', 'hwmon.hp.fan1', 'hwmon.acpitz.temp1', 'disk.nvme0n1.temp'];
    for (const id of ids) {
        const {name, custom} = tagIcon(metric(id, 'percent'));
        assert.ok(custom, id);
        const file = new URL(`../hwpulse@hwpulse.dev/${ICON_DIR}/${name}.svg`, import.meta.url);
        assert.ok(existsSync(file), `${name}.svg`);
    }
});

test('menu values of one kind share a column', () => {
    assert.equal(columnClass(metric('cpu.usage', 'percent')), columnClass(metric('peripheral.g304.battery', 'percent')));
    assert.equal(columnClass(metric('cpu.freq', 'megahertz')), columnClass(metric('gpu.nvidia0.vram_used', 'bytes')));
    assert.notEqual(columnClass(metric('cpu.package.temp', 'celsius')), columnClass(metric('cpu.power', 'watts')));
    assert.equal(columnClass(metric('battery.bat0.state', 'none')), null);
});

test('the picker offers numbers and short states only', () => {
    assert.ok(fitsPanel(metric('cpu.package.temp', 'celsius')));
    assert.ok(fitsPanel(metric('net.wlo1.signal', 'dbm')));
    assert.ok(fitsPanel(metric('cpu.load.1', 'none')));
    assert.ok(fitsPanel(metric('battery.bat0.state', 'none')));
    assert.ok(fitsPanel(metric('power.adp1.online', 'none')));
    assert.ok(!fitsPanel(metric('disk.nvme0n1.model', 'none')));
    assert.ok(!fitsPanel(metric('firmware.tpm', 'none')));
    assert.ok(!fitsPanel(metric('peripheral.mx_master_4.dpi', 'none')));
    assert.ok(!fitsPanel(metric('disk.nvme0n1.smart.unsafe_shutdowns', 'count')));
});

test('search ignores case and accents', () => {
    assert.equal(foldText('Temperatura del Núcleo 3'), 'temperatura del nucleo 3');
    assert.ok(foldText('Batería: MX Keys Mini').includes(foldText('BATERIA')));
});

test('the panel drops its last groups when they do not fit', () => {
    // Three groups of 100 px, 10 px apart, a 30 px "+N" marker.
    const fit = available => groupsThatFit([100, 100, 100], 10, 30, available);
    assert.equal(fit(320), 3);
    assert.equal(fit(319), 2); // 100 + 10 + 100 + 10 + 30
    assert.equal(fit(250), 2);
    assert.equal(fit(249), 1);
    // The first group stays even when not even it fits.
    assert.equal(fit(50), 1);
    assert.equal(groupsThatFit([], 10, 30, 0), 0);
    assert.equal(groupsThatFit([100], 10, 30, 100), 1);
});

/** A machine like the reference one, for the menu settings. */
const machine = () => [
    metric('cpu.usage', 'percent', 'Uso total'), metric('cpu.freq', 'megahertz', 'Frecuencia media'),
    metric('cpu.package.temp', 'celsius', 'Temperatura del paquete'), metric('cpu.load.1', 'none', 'Carga media (1 min)'),
    metric('cpu.thread.0.usage', 'percent', 'Uso del hilo 0'), metric('cpu.core.0.temp', 'celsius', 'Núcleo 0'),
    metric('memory.usage', 'percent', 'Uso de RAM'), metric('memory.used', 'bytes', 'RAM usada'),
    metric('memory.swap.usage', 'percent', 'Uso de swap'), metric('memory.module.0.size', 'bytes', 'Módulo 0'),
    metric('gpu.intel0.busy', 'percent', 'Actividad de la iGPU'), metric('gpu.intel0.freq', 'megahertz', 'Frecuencia'),
    metric('gpu.nvidia0.state', 'none', 'Estado'), metric('gpu.nvidia0.usage', 'percent', 'Uso de la GPU'),
    metric('gpu.nvidia0.temp', 'celsius', 'Temperatura de la GPU'), metric('gpu.nvidia0.pstate', 'count', 'Estado P'),
    metric('gpu.nvidia0.clock_graphics', 'megahertz', 'Frecuencia del núcleo'),
    metric('disk.nvme0n1.busy', 'percent', 'Actividad del SSD'), metric('disk.nvme0n1.model', 'none', 'Modelo'),
    metric('hwmon.hp.fan1', 'rpm', 'Ventilador 1'), metric('hwmon.hp.fan2', 'rpm', 'Ventilador 2'),
    metric('hwmon.acpitz.temp1', 'celsius', 'Placa'),
    metric('peripheral.mx_master_4.battery', 'percent', 'Batería: MX Master 4'),
    metric('peripheral.mx_master_4.connection', 'none', 'MX Master 4: conexión'),
    metric('peripheral.mx_keys_mini.battery', 'percent', 'Batería: MX Keys Mini'),
];

test('the menu layout has a row per component, and one per GPU and disk', () => {
    const layout = menuLayout(machine());
    assert.deepEqual(layout.map(r => r.key), [
        'cpu', 'memory', 'swap', 'gpu.intel0', 'gpu.nvidia0', 'disk.nvme0n1', 'fans', 'peripheral',
    ]);
    assert.deepEqual(layout.map(r => r.title), [
        'Procesador', 'Memoria', 'Swap', 'iGPU Intel', 'GPU NVIDIA', 'SSD', 'Ventiladores', 'Periféricos',
    ]);
    assert.ok(layout.every(r => r.shown));
    // Without settings, the menu is the default one.
    assert.deepEqual(summaryRows(machine()).map(r => r.title), [
        'Procesador', 'Memoria', 'Swap', 'iGPU Intel', 'GPU NVIDIA', 'SSD', 'Ventiladores', 'MX Master 4', 'MX Keys Mini',
    ]);
});

test('the setting hides, reorders and picks the values of rows', () => {
    const saved = [
        ['gpu.nvidia0', true, ['temp', 'clock_graphics']],
        ['cpu', true, ['cpu.package.temp', 'cpu.load.1']],
        ['gpu.intel0', false, ['busy']],
        ['swap', false, ['memory.swap.usage']],
        ['peripheral', false, ['battery']],
    ];
    const rows = summaryRows(machine(), saved);
    // Named rows first, in their order; the others after, in the default one.
    assert.deepEqual(rows.map(r => r.title), ['GPU NVIDIA', 'Procesador', 'Memoria', 'SSD', 'Ventiladores']);
    assert.deepEqual(rows[0].items.map(m => m.id), ['gpu.nvidia0.temp', 'gpu.nvidia0.clock_graphics']);
    // The first value is not a percentage: no bar. The power state stays.
    assert.equal(rows[0].bar, null);
    assert.equal(rows[0].state.id, 'gpu.nvidia0.state');
    assert.deepEqual(rows[1].items.map(m => m.id), ['cpu.package.temp', 'cpu.load.1']);
    // A row without values is not shown.
    assert.equal(summaryRows(machine(), [['cpu', true, []]])[0].title, 'Memoria');
    // A row never takes another's metrics: not a thread through a pattern.
    assert.deepEqual(summaryRows(machine(), [['cpu', true, ['cpu.*.usage', 'cpu.usage']]])[0].items.map(m => m.id),
        ['cpu.usage']);
});

test('each row offers its numbers and short states, defaults first', () => {
    const metrics = machine();
    const layout = menuLayout(metrics);
    const offered = key => menuCandidates(layout.find(r => r.key === key), metrics).map(c => c.field);
    // Not each thread or core; the load is a short state.
    assert.deepEqual(offered('cpu'), ['cpu.usage', 'cpu.package.temp', 'cpu.freq', 'cpu.load.1']);
    // The memory modules are details of the Memoria page, not values.
    assert.deepEqual(offered('memory'), ['memory.usage', 'memory.used']);
    // Neither the power state nor a counter.
    assert.deepEqual(offered('gpu.nvidia0'), ['usage', 'temp', 'clock_graphics']);
    assert.deepEqual(offered('disk.nvme0n1'), ['busy']);
    assert.deepEqual(offered('fans'), ['hwmon.hp.fan1', 'hwmon.hp.fan2']);
    assert.deepEqual(offered('peripheral'), ['battery']);
    const peripheral = layout.find(r => r.key === 'peripheral');
    assert.equal(candidateLabel(peripheral, metric('x', 'percent', 'Batería: MX Master 4')), 'Batería');
    assert.equal(candidateLabel(peripheral, metric('x', 'none', 'MX Master 4: conexión')), 'Conexión');
    assert.equal(candidateLabel(layout[0], metrics[0]), 'Uso total');
});

test('choosing values expands patterns and keeps their order', () => {
    const metrics = machine();
    const layout = menuLayout(metrics);
    const fans = layout.find(r => r.key === 'fans');
    const candidates = menuCandidates(fans, metrics);
    assert.deepEqual(chosenFields(fans, candidates), ['hwmon.hp.fan1', 'hwmon.hp.fan2']);
    // One fan out of the pattern.
    assert.deepEqual(toggleField(fans, candidates, 'hwmon.hp.fan1'), ['hwmon.hp.fan2']);
    const gpu = layout.find(r => r.key === 'gpu.nvidia0');
    const offered = menuCandidates(gpu, metrics);
    // Defaults the GPU does not have are dropped; a new value goes last.
    assert.deepEqual(toggleField(gpu, offered, 'clock_graphics'), ['usage', 'temp', 'clock_graphics']);
});

test('saving keeps the rows of devices that are not here now', () => {
    const metrics = machine();
    const saved = [['disk.sdb', false, ['temp']], ['cpu', false, ['cpu.usage']]];
    const layout = menuLayout(metrics, saved);
    const value = layoutValue(layout, saved);
    assert.deepEqual(value[0], ['cpu', false, ['cpu.usage']]);
    assert.deepEqual(value.at(-1), ['disk.sdb', false, ['temp']]);
    assert.equal(value.length, layout.length + 1);
});
