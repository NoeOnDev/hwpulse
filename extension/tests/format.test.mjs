// SPDX-License-Identifier: GPL-3.0-or-later
// Unit tests for format.js (pure JavaScript, run with `node --test`).

import assert from 'node:assert/strict';
import {test} from 'node:test';

import {alertClass, formatValue, matches, resolve, shortTag} from '../hwpulse@hwpulse.dev/format.js';

const metric = (id, unit, label = '') => ({id, unit, label});

test('formats values like the Rust core', () => {
    assert.equal(formatValue(metric('cpu.package.temp', 'celsius'), 61.4), '61 °C');
    assert.equal(formatValue(metric('cpu.usage', 'percent'), 4.26), '4.3 %');
    assert.equal(formatValue(metric('hwpulse.self.cpu', 'percent'), 0.083), '0.08 %');
    assert.equal(formatValue(metric('memory.used', 'bytes'), 16 * 1024 ** 3), '16.0 GiB');
    assert.equal(formatValue(metric('disk.nvme0n1.write', 'bytes_per_second'), 1536), '1.5 KiB/s');
    assert.equal(formatValue(metric('battery.bat0.time_to_empty', 'seconds'), 5400), '1 h 30 min');
    assert.equal(formatValue(metric('memory.module.1.speed', 'megatransfers_per_second'), 3200), '3200 MT/s');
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

test('resolve keeps pattern order without duplicates', () => {
    const metrics = [metric('cpu.usage', 'percent'), metric('cpu.package.temp', 'celsius'), metric('gpu.nvidia0.temp', 'celsius')];
    const ids = resolve(['*.temp', 'cpu.*'], metrics).map(m => m.id);
    assert.deepEqual(ids, ['cpu.package.temp', 'gpu.nvidia0.temp', 'cpu.usage']);
});

test('short tags', () => {
    assert.equal(shortTag(metric('gpu.intel0.busy', 'percent')), 'iGPU');
    assert.equal(shortTag(metric('gpu.nvidia0.temp', 'celsius')), 'GPU');
    assert.equal(shortTag(metric('memory.swap.usage', 'percent')), 'Swap');
    assert.equal(shortTag(metric('peripheral.mx_master_4.battery', 'percent', 'Batería: MX Master 4')), 'MX Master');
});

test('alerts', () => {
    const thresholds = {warning: 80, critical: 90};
    const temp = metric('cpu.package.temp', 'celsius');
    assert.equal(alertClass(temp, 60, thresholds), null);
    assert.equal(alertClass(temp, 85, thresholds), 'hwpulse-warning');
    assert.equal(alertClass(temp, 95, thresholds), 'hwpulse-critical');
    assert.equal(alertClass(metric('peripheral.mx_keys_mini.battery', 'percent'), 10, thresholds), 'hwpulse-warning');
    assert.equal(alertClass(metric('cpu.usage', 'percent'), 10, thresholds), null);
});
