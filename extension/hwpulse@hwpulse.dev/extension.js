// SPDX-License-Identifier: GPL-3.0-or-later
//
// HwPulse GNOME Shell extension (GNOME 46, ESM).
//
// The extension only renders values pushed by the hwpulsed daemon over
// D-Bus; it never reads hardware or computes anything itself, because it
// runs inside the compositor and any heavy work would stall the desktop.
// It subscribes to the panel metrics while enabled and to the summary only
// while the menu is open. GNOME disables extensions on the lock screen, so
// locking cancels every subscription.

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GObject from 'gi://GObject';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import {DaemonClient} from './dbus.js';
import {alertClass, formatValue, resolve, shortTag} from './format.js';

const APP_ID = 'dev.hwpulse.HwPulse.desktop';
const SUMMARY_INTERVAL_MS = 1000;
const ALERT_CLASSES = ['hwpulse-warning', 'hwpulse-critical'];

/** Sections of the menu summary, in order. */
const SUMMARY = [
    {title: 'Procesador', patterns: ['cpu.usage', 'cpu.freq', 'cpu.package.temp', 'cpu.power', 'cpu.load.1']},
    {title: 'Memoria', patterns: ['memory.usage', 'memory.used', 'memory.available', 'memory.swap.usage']},
    {
        title: 'Gráficos',
        patterns: [
            'gpu.*.state', 'gpu.*.usage', 'gpu.*.busy', 'gpu.*.render', 'gpu.*.video',
            'gpu.*.temp', 'gpu.*.power', 'gpu.*.vram_used',
        ],
    },
    {
        title: 'Almacenamiento',
        patterns: ['disk.*.smart.health', 'disk.*.smart.percent_used', 'disk.*.temp', 'disk.*.read', 'disk.*.write'],
    },
    {title: 'Sensores', patterns: ['hwmon.*']},
    {
        title: 'Energía',
        patterns: [
            'power.system', 'battery.*.percent', 'battery.*.state', 'battery.*.rate',
            'battery.*.health', 'power.*.online',
        ],
    },
    {title: 'Audio', patterns: ['audio.playing', 'audio.recording']},
    {title: 'Periféricos', patterns: ['peripheral.*.battery']},
];

function setAlert(actor, className) {
    for (const name of ALERT_CLASSES) {
        if (name === className)
            actor.add_style_class_name(name);
        else
            actor.remove_style_class_name(name);
    }
}

const HwPulseIndicator = GObject.registerClass(
class HwPulseIndicator extends PanelMenu.Button {
    _init(extension) {
        super._init(0.5, 'HwPulse');
        this._extension = extension;
        this._settings = extension.getSettings();
        this._metrics = [];
        this._panelItems = new Map();
        this._panelGroups = [];
        this._summaryValues = new Map();
        this._panelSubscription = null;
        this._summarySubscription = null;
        this._destroyed = false;

        this._box = new St.BoxLayout({style_class: 'panel-status-menu-box hwpulse-panel'});
        this._idleIcon = new St.Icon({
            icon_name: 'utilities-system-monitor-symbolic',
            style_class: 'system-status-icon',
        });
        this._box.add_child(this._idleIcon);
        this.add_child(this._box);

        this._client = new DaemonClient({
            onMetricsChanged: () => this._reload(),
            onAvailabilityChanged: available => {
                if (available)
                    this._reload();
                else
                    this._showUnavailable();
            },
        });

        this._settingsIds = ['panel-metrics', 'panel-interval', 'show-tags'].map(key =>
            this._settings.connect(`changed::${key}`, () => this._rebuildPanel()));
        this.menu.connect('open-state-changed', (_menu, open) => this._onMenuToggled(open));

        this._buildMenuFooter();
        this._start();
    }

    async _start() {
        try {
            await this._client.start();
            await this._reload();
        } catch (error) {
            if (!this._destroyed)
                this._showUnavailable(error);
        }
    }

    /** Fetches the metric list (starting the daemon if needed) and rebuilds. */
    async _reload() {
        try {
            const metrics = await this._client.listMetrics();
            if (this._destroyed)
                return;
            this._metrics = metrics;
            this._statusItem.visible = false;
            this._rebuildPanel();
            if (this.menu.isOpen)
                this._onMenuToggled(true);
        } catch (error) {
            if (!this._destroyed)
                this._showUnavailable(error);
        }
    }

    _showUnavailable(error = null) {
        if (error)
            console.warn(`HwPulse: daemon unavailable: ${error.message}`);
        this._client.unsubscribe(this._panelSubscription);
        this._panelSubscription = null;
        this._clearPanel();
        this._idleIcon.visible = true;
        this._statusItem.label.text = 'El daemon de HwPulse no responde';
        this._statusItem.visible = true;
    }

    _clearPanel() {
        for (const group of this._panelGroups)
            group.destroy();
        this._panelGroups = [];
        this._panelItems.clear();
    }

    _rebuildPanel() {
        this._client.unsubscribe(this._panelSubscription);
        this._panelSubscription = null;
        this._clearPanel();

        const selected = resolve(this._settings.get_strv('panel-metrics'), this._metrics);
        const showTags = this._settings.get_boolean('show-tags');
        this._idleIcon.visible = selected.length === 0;
        // Consecutive metrics of the same component share one tag:
        // "CPU 9% 68°" instead of "CPU 9% CPU 68°".
        let group = null;
        let groupTag = null;
        for (const metric of selected) {
            const tag = shortTag(metric);
            if (group === null || tag !== groupTag) {
                group = new St.BoxLayout({style_class: 'hwpulse-panel-item'});
                groupTag = tag;
                if (showTags) {
                    group.add_child(new St.Label({
                        text: tag,
                        style_class: 'hwpulse-tag',
                        y_align: Clutter.ActorAlign.CENTER,
                    }));
                }
                this._box.add_child(group);
                this._panelGroups.push(group);
            }
            const value = new St.Label({
                text: '—',
                style_class: 'hwpulse-value',
                y_align: Clutter.ActorAlign.CENTER,
            });
            group.add_child(value);
            this._panelItems.set(metric.id, {metric, value, text: '—'});
        }
        if (selected.length === 0)
            return;

        const intervalMs = this._settings.get_uint('panel-interval') * 1000;
        this._client.subscribe(selected.map(m => m.id), intervalMs, values => this._updatePanel(values))
            .then(subscription => {
                if (this._destroyed)
                    this._client.unsubscribe(subscription);
                else
                    this._panelSubscription = subscription;
            })
            .catch(error => this._showUnavailable(error));
    }

    _thresholds() {
        return {
            warning: this._settings.get_int('temp-warning'),
            critical: this._settings.get_int('temp-critical'),
        };
    }

    _updatePanel(values) {
        const thresholds = this._thresholds();
        for (const [id, item] of this._panelItems) {
            const text = formatValue(item.metric, values[id], true);
            // Only touch actors whose text changed: every change relayouts the panel.
            if (text !== item.text) {
                item.text = text;
                item.value.text = text;
                setAlert(item.value, alertClass(item.metric, values[id], thresholds));
            }
        }
    }

    _buildMenuFooter() {
        this._summarySection = new PopupMenu.PopupMenuSection();
        this.menu.addMenuItem(this._summarySection);

        this._statusItem = new PopupMenu.PopupMenuItem('', {reactive: false});
        this._statusItem.visible = false;
        this.menu.addMenuItem(this._statusItem);

        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        // Shown only while the app is installed (checked each time the menu opens).
        this._openAppItem = this.menu.addAction('Abrir HwPulse', () => {
            Gio.DesktopAppInfo.new(APP_ID)?.launch([], null);
        });
        this._openAppItem.visible = false;
        this.menu.addAction('Preferencias', () => this._extension.openPreferences());
    }

    _onMenuToggled(open) {
        this._client.unsubscribe(this._summarySubscription);
        this._summarySubscription = null;
        if (!open)
            return;
        this._openAppItem.visible = Gio.DesktopAppInfo.new(APP_ID) !== null;

        this._summarySection.removeAll();
        this._summaryValues.clear();
        const ids = [];
        for (const section of SUMMARY) {
            const metrics = resolve(section.patterns, this._metrics);
            if (metrics.length === 0)
                continue;
            this._summarySection.addMenuItem(new PopupMenu.PopupSeparatorMenuItem(section.title));
            for (const metric of metrics) {
                const row = new PopupMenu.PopupBaseMenuItem({reactive: false, can_focus: false});
                row.add_child(new St.Label({
                    text: metric.label,
                    x_expand: true,
                    y_align: Clutter.ActorAlign.CENTER,
                }));
                const value = new St.Label({
                    text: '—',
                    style_class: 'hwpulse-menu-value',
                    y_align: Clutter.ActorAlign.CENTER,
                });
                row.add_child(value);
                this._summarySection.addMenuItem(row);
                this._summaryValues.set(metric.id, {metric, value});
                ids.push(metric.id);
            }
        }
        if (ids.length === 0)
            return;

        // Show the latest known values at once instead of dashes until the
        // first sample arrives.
        this._client.getSnapshot(ids)
            .then(values => {
                if (this.menu.isOpen && !this._destroyed)
                    this._updateSummary(values);
            })
            .catch(() => {});

        this._client.subscribe(ids, SUMMARY_INTERVAL_MS, values => this._updateSummary(values))
            .then(subscription => {
                if (this._destroyed || !this.menu.isOpen)
                    this._client.unsubscribe(subscription);
                else
                    this._summarySubscription = subscription;
            })
            .catch(error => this._showUnavailable(error));
    }

    _updateSummary(values) {
        const thresholds = this._thresholds();
        for (const [id, {metric, value}] of this._summaryValues) {
            if (!(id in values))
                continue;
            const text = formatValue(metric, values[id]);
            if (value.text !== text) {
                value.text = text;
                setAlert(value, alertClass(metric, values[id], thresholds));
            }
        }
    }

    destroy() {
        this._destroyed = true;
        for (const id of this._settingsIds)
            this._settings.disconnect(id);
        this._settingsIds = [];
        this._client.destroy();
        this._panelItems.clear();
        this._summaryValues.clear();
        this._settings = null;
        super.destroy();
    }
});

export default class HwPulseExtension extends Extension {
    enable() {
        this._settings = this.getSettings();
        this._positionId = this._settings.connect('changed::panel-position', () => {
            this._removeIndicator();
            this._addIndicator();
        });
        this._addIndicator();
    }

    disable() {
        // Also runs when the screen locks: every subscription is cancelled.
        this._settings.disconnect(this._positionId);
        this._settings = null;
        this._removeIndicator();
    }

    _addIndicator() {
        this._indicator = new HwPulseIndicator(this);
        Main.panel.addToStatusArea(this.uuid, this._indicator, 0, this._settings.get_string('panel-position'));
    }

    _removeIndicator() {
        this._indicator?.destroy();
        this._indicator = null;
    }
}
