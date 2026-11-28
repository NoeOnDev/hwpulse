// SPDX-License-Identifier: GPL-3.0-or-later
//
// HwPulse GNOME Shell extension (GNOME 46, ESM).
//
// The extension only renders values pushed by the hwpulsed daemon over
// D-Bus; it never reads hardware or computes anything itself, because it
// runs inside the compositor and any heavy work would stall the desktop.
// It subscribes to the panel metrics while enabled and to the summary only
// while the menu is open. The menu shows one row per component with its key
// values; clicking a row opens that page of the app, where the details live. GNOME disables extensions on the lock screen, so
// locking cancels every subscription.

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import {DaemonClient} from './dbus.js';
import {
    ICON_DIR, alertClass, colourThresholds, tagIcon, formatValue, gpuStateOf, groupForPanel, panelGroupKey, resolve, shortTag, summaryRows, summaryText,
} from './format.js';

const APP_ID = 'dev.hwpulse.HwPulse.desktop';
const SUMMARY_INTERVAL_MS = 1000;
const ALERT_CLASSES = ['hwpulse-warning', 'hwpulse-critical', 'hwpulse-dim'];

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
        this._panelStates = new Map();
        this._summaryValues = new Map();
        this._summaryStates = new Map();
        this._summaryBars = new Map();
        this._panelSubscription = null;
        this._summarySubscription = null;
        this._colours = colourThresholds(null);
        this._destroyed = false;

        this._box = new St.BoxLayout({style_class: 'panel-status-menu-box hwpulse-panel'});
        this._idleIcon = new St.Icon({
            gicon: this._icon({name: 'hwpulse-pulse-symbolic', custom: true}),
            style_class: 'system-status-icon',
        });
        this._box.add_child(this._idleIcon);
        this.add_child(this._box);

        this._client = new DaemonClient({
            onMetricsChanged: () => this._reload(),
            onAlertsChanged: () => this._loadColours(),
            onAvailabilityChanged: available => {
                if (available)
                    this._reload();
                else
                    this._showUnavailable();
            },
        });

        this._settingsIds = ['panel-metrics', 'panel-interval', 'tag-style'].map(key =>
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
            this._loadColours();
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
        this._panelStates.clear();
    }

    _rebuildPanel() {
        this._client.unsubscribe(this._panelSubscription);
        this._panelSubscription = null;
        this._clearPanel();

        const selected = groupForPanel(resolve(this._settings.get_strv('panel-metrics'), this._metrics));
        const tagStyle = this._settings.get_string('tag-style');
        this._idleIcon.visible = selected.length === 0;
        // The metrics of one component share one tag:
        // "CPU 9% 68°" instead of "CPU 9% CPU 68°".
        let group = null;
        let groupKey = null;
        let sleep = null;
        for (const metric of selected) {
            const key = panelGroupKey(metric);
            if (group === null || key !== groupKey) {
                group = new St.BoxLayout({style_class: 'hwpulse-panel-item'});
                groupKey = key;
                // A sleeping GPU shows "reposo" instead of dashes.
                const state = gpuStateOf(metric, this._metrics);
                sleep = state ? {items: [], suspended: false} : null;
                if (state)
                    this._panelStates.set(state.id, sleep);
                const tag = this._tag(metric, tagStyle);
                if (tag)
                    group.add_child(tag);
                this._box.add_child(group);
                this._panelGroups.push(group);
            }
            const value = new St.Label({
                text: '—',
                style_class: 'hwpulse-value',
                y_align: Clutter.ActorAlign.CENTER,
            });
            group.add_child(value);
            const item = {metric, value, text: '—', sleep};
            sleep?.items.push(item);
            this._panelItems.set(metric.id, item);
        }
        if (selected.length === 0)
            return;

        const ids = [...new Set([...selected.map(m => m.id), ...this._panelStates.keys()])];
        const intervalMs = this._settings.get_uint('panel-interval') * 1000;
        this._client.subscribe(ids, intervalMs, values => this._updatePanel(values))
            .then(subscription => {
                if (this._destroyed)
                    this._client.unsubscribe(subscription);
                else
                    this._panelSubscription = subscription;
            })
            .catch(error => this._showUnavailable(error));
    }

    /** The actor in front of a component's values, or null for none. */
    _tag(metric, style) {
        if (style === 'none')
            return null;
        if (style === 'text') {
            return new St.Label({
                text: shortTag(metric),
                style_class: 'hwpulse-tag',
                y_align: Clutter.ActorAlign.CENTER,
            });
        }
        return new St.Icon({
            gicon: this._icon(tagIcon(metric)),
            style_class: 'hwpulse-tag-icon',
            y_align: Clutter.ActorAlign.CENTER,
        });
    }

    /** A Gio.Icon for a tagIcon() result. */
    _icon({name, custom}) {
        if (!custom)
            return Gio.ThemedIcon.new(name);
        return Gio.FileIcon.new(this._extension.dir.resolve_relative_path(`${ICON_DIR}/${name}.svg`));
    }

    /** Colour thresholds from the daemon's alert rules. */
    async _loadColours() {
        try {
            const rules = await this._client.listAlertRules();
            if (this._destroyed)
                return;
            this._colours = colourThresholds(rules);
            // Recolour the panel on the next sample even if no text changes
            // (the menu is rebuilt each time it opens).
            for (const item of this._panelItems.values())
                item.text = null;
        } catch (error) {
            console.debug(`HwPulse: alert rules unavailable: ${error.message}`);
        }
    }

    _thresholds() {
        return this._colours;
    }

    _updatePanel(values) {
        const thresholds = this._thresholds();
        for (const [id, sleep] of this._panelStates) {
            const suspended = values[id] === 'suspended';
            if (!(id in values) || suspended === sleep.suspended)
                continue;
            sleep.suspended = suspended;
            sleep.items.forEach((item, index) => {
                item.value.visible = !suspended || index === 0;
                item.text = suspended && index === 0 ? 'reposo' : '—';
                item.value.text = item.text;
                setAlert(item.value, suspended && index === 0 ? 'hwpulse-dim' : null);
            });
        }
        for (const [id, item] of this._panelItems) {
            if (item.sleep?.suspended)
                continue;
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
        // The summary scrolls when it does not fit (a small screen, many
        // peripherals or disks); the menu itself is capped at the screen.
        this._summarySection = new PopupMenu.PopupMenuSection();
        const scroll = this._scroll = new St.ScrollView({
            style_class: 'hwpulse-summary',
            hscrollbar_policy: St.PolicyType.NEVER,
            vscrollbar_policy: St.PolicyType.AUTOMATIC,
            overlay_scrollbars: true,
            y_expand: true,
        });
        scroll.set_child(this._summarySection.actor);
        const holder = new PopupMenu.PopupMenuSection();
        holder.actor.add_child(scroll);
        holder.addMenuItem(this._summarySection);
        this.menu.addMenuItem(holder);

        this._statusItem = new PopupMenu.PopupMenuItem('', {reactive: false});
        this._statusItem.visible = false;
        this.menu.addMenuItem(this._statusItem);

        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        // Shown only while the app is installed (checked each time the menu opens).
        this._openAppItem = this.menu.addAction('Abrir HwPulse', () => this._openApp(null));
        this._openAppItem.visible = false;
        this.menu.addAction('Preferencias', () => this._extension.openPreferences());
    }

    /** Opens the app, on the page of `category` if given (`--page`). */
    _openApp(category) {
        const app = Gio.DesktopAppInfo.new(APP_ID);
        if (app === null)
            return;
        const context = global.create_app_launch_context(0, -1);
        try {
            if (category === null) {
                app.launch([], context);
                return;
            }
            const command = `${GLib.shell_quote(app.get_executable())} --page=${GLib.shell_quote(category)}`;
            Gio.AppInfo.create_from_commandline(command, 'HwPulse', Gio.AppInfoCreateFlags.NONE)
                .launch([], context);
        } catch (error) {
            console.warn(`HwPulse: cannot open the app: ${error.message}`);
        }
    }

    _onMenuToggled(open) {
        this._client.unsubscribe(this._summarySubscription);
        this._summarySubscription = null;
        if (!open)
            return;
        this._openAppItem.visible = Gio.DesktopAppInfo.new(APP_ID) !== null;

        this._summarySection.removeAll();
        // Each opening starts at the top (St 46 has `vadjustment`, older `vscroll`).
        (this._scroll.vadjustment ?? this._scroll.vscroll?.adjustment)?.set_value(0);
        this._summaryValues.clear();
        this._summaryStates.clear();
        this._summaryBars.clear();
        const ids = [];
        for (const row of summaryRows(this._metrics)) {
            const item = new PopupMenu.PopupBaseMenuItem({style_class: 'hwpulse-summary-row'});
            const page = row.items[0].category;
            item.connect('activate', () => this._openApp(page));
            item.add_child(new St.Icon({
                gicon: this._icon(row.icon),
                style_class: 'popup-menu-icon',
                y_align: Clutter.ActorAlign.CENTER,
            }));
            const heading = new St.BoxLayout({
                vertical: true,
                x_expand: true,
                y_align: Clutter.ActorAlign.CENTER,
                style_class: 'hwpulse-summary-heading',
            });
            heading.add_child(new St.Label({text: row.title, style_class: 'hwpulse-summary-title'}));
            if (row.bar) {
                // Same width in every row, whatever the values beside it.
                const track = new St.Widget({style_class: 'hwpulse-bar', x_align: Clutter.ActorAlign.START});
                const fill = new St.Widget({style_class: 'hwpulse-bar-fill'});
                track.add_child(fill);
                heading.add_child(track);
                this._summaryBars.set(row.bar.id, {track, fill});
            }
            item.add_child(heading);
            const box = new St.BoxLayout({style_class: 'hwpulse-summary-values', x_align: Clutter.ActorAlign.END});
            row.items.forEach(metric => {
                const value = new St.Label({
                    text: '—',
                    style_class: 'hwpulse-menu-value',
                    y_align: Clutter.ActorAlign.CENTER,
                });
                box.add_child(value);
                const text = summaryText(metric, undefined);
                value.visible = text !== null;
                const entry = {metric, value, text, stateId: row.state?.id ?? null};
                this._summaryValues.set(metric.id, entry);
                ids.push(metric.id);
            });
            if (row.state) {
                const sleeping = new St.Label({
                    text: 'En reposo',
                    style_class: 'hwpulse-menu-value hwpulse-dim',
                    visible: false,
                    y_align: Clutter.ActorAlign.CENTER,
                });
                box.add_child(sleeping);
                this._summaryStates.set(row.state.id, {sleeping, suspended: false});
                ids.push(row.state.id);
            }
            item.add_child(box);
            this._summarySection.addMenuItem(item);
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
        for (const [id, state] of this._summaryStates) {
            if (id in values) {
                state.suspended = values[id] === 'suspended';
                state.sleeping.visible = state.suspended;
            }
        }
        for (const [id, entry] of this._summaryValues) {
            if (id in values) {
                const text = summaryText(entry.metric, values[id]);
                if (text !== null && text !== entry.text) {
                    entry.value.text = text;
                    setAlert(entry.value, alertClass(entry.metric, values[id], thresholds));
                }
                entry.text = text;
            }
            const suspended = entry.stateId !== null && this._summaryStates.get(entry.stateId).suspended;
            entry.value.visible = entry.text !== null && !suspended;
        }
        for (const [id, {track, fill}] of this._summaryBars) {
            const value = values[id];
            if (typeof value !== 'number')
                continue;
            // The track's width comes from the stylesheet (it is laid out
            // by the time samples arrive).
            const width = Math.round(track.width * Math.min(Math.max(value, 0), 100) / 100);
            fill.set_size(width, track.height);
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
        this._summaryStates.clear();
        this._summaryBars.clear();
        this._panelStates.clear();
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
