// SPDX-License-Identifier: GPL-3.0-or-later
//
// HwPulse GNOME Shell extension (GNOME 46 to 50, ESM).
//
// The extension only renders values pushed by the hwpulsed daemon over
// D-Bus; it never reads hardware or computes anything itself, because it
// runs inside the compositor and any heavy work would stall the desktop.
// It subscribes to the panel metrics while enabled and to the summary only
// while the menu is open. The menu shows one row per component with its key
// values, the rows and values chosen in the preferences (ADR 0025);
// clicking a row opens that page of the app, where the details live.
// GNOME disables extensions on the lock screen, so locking cancels every
// subscription.

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import {Extension, gettext as _} from 'resource:///org/gnome/shell/extensions/extension.js';

import {DaemonClient} from './dbus.js';
import {
    ICON_DIR, alertClass, colourThresholds, columnClass, tagIcon, formatValue, gpuStateOf, groupForPanel, groupsThatFit,
    overflowText, panelGroupKey, resolve, setTranslator, shortTag, summaryRows, summaryText,
} from './format.js';

const APP_ID = 'io.github.NoeOnDev.HwPulse.desktop';
const SUMMARY_INTERVAL_MS = 1000;
const ALERT_CLASSES = ['hwpulse-warning', 'hwpulse-critical', 'hwpulse-dim'];
const BAR_CLASSES = {'hwpulse-warning': 'hwpulse-bar-warning', 'hwpulse-critical': 'hwpulse-bar-critical'};
// How long the last values stay, dimmed, after the daemon leaves the bus:
// systemd restarts it 5 s after a crash, and an upgrade restarts it at once.
const STALE_GRACE_S = 8;
const STALE_OPACITY = 128;
// Room that must be left over before a group hidden for lack of space comes
// back, so a value that changes width does not make it blink. In logical
// pixels: multiplied by the screen's scale, like the widths it is compared
// with.
const FIT_MARGIN_PX = 24;

function setAlert(actor, className) {
    for (const name of ALERT_CLASSES) {
        if (name === className)
            actor.add_style_class_name(name);
        else
            actor.remove_style_class_name(name);
    }
}

function valueLabel(styleClass) {
    return new St.Label({text: '—', style_class: styleClass, y_align: Clutter.ActorAlign.CENTER});
}

function naturalWidth(actor) {
    return actor.get_preferred_width(-1)[1];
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
        this._unavailable = false;
        this._staleId = 0;
        this._fitId = 0;
        this._destroyed = false;

        // The idle icon (no metrics chosen), the warning (no daemon), the
        // groups of values, and "+N" for the values that do not fit.
        this._box = new St.BoxLayout({style_class: 'panel-status-menu-box hwpulse-panel'});
        this._idleIcon = new St.Icon({
            gicon: this._icon({name: 'hwpulse-pulse-symbolic', custom: true}),
            style_class: 'system-status-icon',
        });
        this._warningIcon = new St.Icon({
            icon_name: 'dialog-warning-symbolic',
            style_class: 'system-status-icon',
            visible: false,
        });
        this._more = new St.Label({
            style_class: 'hwpulse-more',
            y_align: Clutter.ActorAlign.CENTER,
            visible: false,
        });
        this._box.add_child(this._idleIcon);
        this._box.add_child(this._warningIcon);
        this._box.add_child(this._more);
        this.add_child(this._box);

        this._client = new DaemonClient({
            onMetricsChanged: () => this._reload(),
            onAlertsChanged: () => this._loadColours(),
            onAvailabilityChanged: available => {
                if (available)
                    this._reload();
                else
                    this._onDaemonLost();
            },
        });

        this._settingsIds = ['panel-metrics', 'panel-interval', 'tag-style'].map(key =>
            this._settings.connect(`changed::${key}`, () => this._rebuildPanel()));
        // The menu is built each time it opens; an open one is rebuilt.
        this._settingsIds.push(this._settings.connect('changed::menu-rows', () => {
            if (this.menu.isOpen)
                this._onMenuToggled(true);
        }));
        this._menuId = this.menu.connect('open-state-changed', (_menu, open) => this._onMenuToggled(open));
        // A different screen changes how much fits.
        this._monitorsId = Main.layoutManager.connect('monitors-changed', () => this._queueFit());

        this._buildMenuFooter();
        this._start();
    }

    async _start() {
        try {
            await this._client.start();
            if (this._destroyed)
                return;
            // Not there yet (still starting with the session) or stopped:
            // wait for it instead of starting it. The session starts it,
            // and opening the menu asks for it.
            if (this._client.available)
                await this._reload();
            else
                this._onDaemonLost();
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
            this._clearStale();
            this._unavailable = false;
            this._warningIcon.visible = false;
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

    /**
     * The daemon left the bus. It may be restarting (an upgrade, systemd
     * after a crash), so the last values stay for a moment, dimmed, before
     * the panel gives up. Nothing here starts it again: stopping the
     * daemon by hand must not be undone behind the user's back.
     */
    _onDaemonLost() {
        if (this._unavailable || this._staleId)
            return;
        this._box.opacity = STALE_OPACITY;
        this._staleId = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, STALE_GRACE_S, () => {
            this._staleId = 0;
            this._showUnavailable();
            return GLib.SOURCE_REMOVE;
        });
    }

    _clearStale() {
        this._box.opacity = 255;
        if (this._staleId)
            GLib.source_remove(this._staleId);
        this._staleId = 0;
    }

    /** A warning in the panel; opening the menu tries the daemon again. */
    _showUnavailable(error = null) {
        if (error)
            console.warn(`HwPulse: daemon unavailable: ${error.message}`);
        this._clearStale();
        this._unavailable = true;
        this._client.unsubscribe(this._panelSubscription);
        this._panelSubscription = null;
        this._client.unsubscribe(this._summarySubscription);
        this._summarySubscription = null;
        this._clearPanel();
        this._summarySection.removeAll();
        this._idleIcon.visible = false;
        this._warningIcon.visible = true;
        // No service of that name at all: the extension was installed alone
        // (from extensions.gnome.org) and the daemon it reads from was not.
        const missing = error?.matches?.(Gio.DBusError, Gio.DBusError.SERVICE_UNKNOWN) ?? false;
        this._statusItem.label.text = missing
            ? _('The HwPulse daemon is not installed (package hwpulse-daemon)')
            : _('The HwPulse daemon is not responding');
        this._statusItem.visible = true;
    }

    _clearPanel() {
        for (const group of this._panelGroups)
            group.destroy();
        this._panelGroups = [];
        this._panelItems.clear();
        this._panelStates.clear();
        this._setHidden(0);
    }

    /** Shows "+N" in the panel and says why in the menu. */
    _setHidden(count) {
        this._more.text = `+${count}`;
        this._more.visible = count > 0;
        this._overflowItem.label.text = overflowText(count);
        this._overflowItem.visible = count > 0;
    }

    /** Fits the panel before the next frame (once, however many values changed). */
    _queueFit() {
        if (this._fitId || this._destroyed)
            return;
        this._fitId = global.compositor.get_laters().add(Meta.LaterType.BEFORE_REDRAW, () => {
            this._fitId = 0;
            this._fit();
            return GLib.SOURCE_REMOVE;
        });
    }

    /**
     * Pixels the top bar gives to the box this indicator is in, or null if
     * it is not laid out yet. Each side gets half of what the centre
     * leaves, and the centre what both sides leave; past that the system
     * indicators are pushed off the screen.
     */
    _boxRoom(box) {
        const panel = Main.panel;
        if (!box || panel.width === 0)
            return null;
        if (box === panel._centerBox)
            return panel.width - 2 * Math.max(naturalWidth(panel._leftBox), naturalWidth(panel._rightBox));
        // The same share as the panel's own layout (Ubuntu's, as on Ubuntu
        // 24.04 and Zorin 18): a fixed dock moves the centre, and the sides
        // get what that leaves.
        let centerOffset = 0;
        const monitor = Main.layoutManager.findMonitorForActor(panel);
        if (monitor) {
            const workArea = Main.layoutManager.getWorkAreaForMonitor(monitor.index);
            centerOffset = 2 * (workArea.x - monitor.x) + workArea.width - monitor.width;
        }
        return Math.max(0, Math.floor((panel.width - naturalWidth(panel._centerBox) + centerOffset) / 2));
    }

    /** Hides the last groups while the panel has no room for them. */
    _fit() {
        const groups = this._panelGroups;
        if (groups.length === 0)
            return;
        const box = this.container.get_parent();
        const room = this._boxRoom(box);
        if (room === null)
            return;
        const spacing = this._box.get_theme_node().get_length('spacing');
        const widths = groups.map(naturalWidth);
        const marker = naturalWidth(this._more);
        const shown = groups.filter(group => group.visible).length;
        // What the groups and the marker take now; the rest of the box
        // (other indicators, this button's padding) is not ours to shrink.
        let content = widths.slice(0, shown).reduce((sum, width) => sum + width + spacing, -spacing);
        if (this._more.visible)
            content += marker + spacing;
        const available = room - (naturalWidth(box) - content);
        let fit = groupsThatFit(widths, spacing, marker, available);
        if (fit > shown) {
            const scale = St.ThemeContext.get_for_stage(global.stage).scale_factor;
            fit = Math.max(shown, groupsThatFit(widths, spacing, marker, available - FIT_MARGIN_PX * scale));
        }
        if (fit === shown)
            return;
        let hidden = 0;
        groups.forEach((group, index) => {
            group.visible = index < fit;
            if (index >= fit)
                hidden += group._values;
        });
        this._setHidden(hidden);
        // What is read follows what is shown.
        this._subscribePanel();
    }

    _rebuildPanel() {
        this._client.unsubscribe(this._panelSubscription);
        this._panelSubscription = null;
        this._clearPanel();
        // Without a daemon there is nothing to show next to the warning,
        // whatever setting changed; the panel comes back with the daemon.
        if (this._unavailable)
            return;

        const selected = groupForPanel(resolve(this._settings.get_strv('panel-metrics'), this._metrics));
        const tagStyle = this._settings.get_string('tag-style');
        this._idleIcon.visible = selected.length === 0 && !this._unavailable;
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
                // A sleeping GPU shows "asleep" instead of dashes.
                const state = gpuStateOf(metric, this._metrics);
                sleep = state ? {items: [], suspended: false} : null;
                if (state)
                    this._panelStates.set(state.id, sleep);
                const tag = this._tag(metric, tagStyle);
                if (tag)
                    group.add_child(tag);
                group._values = 0;
                this._box.insert_child_below(group, this._more);
                this._panelGroups.push(group);
            }
            const value = valueLabel('hwpulse-value');
            if (metric.unit === 'percent')
                value.add_style_class_name('hwpulse-value-percent');
            group.add_child(value);
            group._values++;
            const item = {metric, value, text: '—', sleep};
            sleep?.items.push(item);
            this._panelItems.set(metric.id, item);
        }
        if (selected.length === 0)
            return;
        this._queueFit();
        this._subscribePanel();
    }

    /**
     * Subscribes to the values the panel shows. Groups hidden behind "+N"
     * are left out: nobody sees them, and one of them could be the only
     * reason a GPU is asked every second (ADR 0020).
     */
    _subscribePanel() {
        this._client.unsubscribe(this._panelSubscription);
        this._panelSubscription = null;
        if (this._destroyed || this._unavailable)
            return;
        const shown = [...this._panelItems.values()]
            .filter(item => item.value.get_parent()?.visible)
            .map(item => item.metric.id);
        if (shown.length === 0)
            return;
        const ids = [...new Set([...shown, ...this._panelStates.keys()])];
        const intervalMs = this._settings.get_uint('panel-interval') * 1000;
        this._panelSubscription = this._client.subscribe(ids, intervalMs,
            values => this._updatePanel(values),
            error => {
                if (!this._destroyed)
                    this._showUnavailable(error);
            });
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
            gicon: this._icon(tagIcon(metric, this._metrics)),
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
            // AlertsChanged also means an alert fired or recovered, which
            // changes no colour: only a changed rule recolours (and lays
            // out) the panel.
            const colours = colourThresholds(rules);
            if (JSON.stringify(colours) === JSON.stringify(this._colours))
                return;
            this._colours = colours;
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
        let changed = false;
        for (const [id, sleep] of this._panelStates) {
            const suspended = values[id] === 'suspended';
            if (!(id in values) || suspended === sleep.suspended)
                continue;
            changed = true;
            sleep.suspended = suspended;
            sleep.items.forEach((item, index) => {
                item.value.visible = !suspended || index === 0;
                // Translators: a sleeping GPU, in place of its values in the
                // top bar: as short as possible.
                item.text = suspended && index === 0 ? _('asleep') : '—';
                item.value.text = item.text;
                setAlert(item.value, suspended && index === 0 ? 'hwpulse-dim' : null);
            });
        }
        for (const [id, item] of this._panelItems) {
            if (item.sleep?.suspended)
                continue;
            // A hidden group is not subscribed: keep its last text, which
            // its width (to fit it back) is measured with.
            if (!(id in values) && !item.value.get_parent()?.visible)
                continue;
            const text = formatValue(item.metric, values[id], true);
            // Only touch actors whose text changed: every change relayouts the panel.
            if (text !== item.text) {
                changed = true;
                item.text = text;
                item.value.text = text;
                setAlert(item.value, alertClass(item.metric, values[id], thresholds));
            }
        }
        // A wider value may no longer fit; a narrower one may leave room.
        if (changed)
            this._queueFit();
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
        // The section joins the menu first (its rows close it and take part
        // in keyboard navigation), then its actor moves into the scroll view.
        const holder = new PopupMenu.PopupMenuSection();
        holder.addMenuItem(this._summarySection);
        holder.box.remove_child(this._summarySection.actor);
        scroll.set_child(this._summarySection.actor);
        holder.box.add_child(scroll);
        this.menu.addMenuItem(holder);

        this._statusItem = new PopupMenu.PopupMenuItem('', {reactive: false});
        this._statusItem.visible = false;
        this.menu.addMenuItem(this._statusItem);
        this._overflowItem = new PopupMenu.PopupMenuItem('', {reactive: false});
        this._overflowItem.visible = false;
        this.menu.addMenuItem(this._overflowItem);

        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        // Shown only while the app is installed (checked each time the menu opens).
        this._openAppItem = this.menu.addAction(_('Open HwPulse'), () => this._openApp(null));
        this._openAppItem.visible = false;
        this.menu.addAction(_('Preferences'), () => this._extension.openPreferences());
    }

    /**
     * The app's desktop file as the shell knows it, or null while the app
     * is not installed. Asked to the shell's own list of applications:
     * `Gio.DesktopAppInfo` moved to another namespace in newer GLib.
     */
    _appInfo() {
        return Shell.AppSystem.get_default().lookup_app(APP_ID)?.get_app_info() ?? null;
    }

    /**
     * Opens the app from its desktop file (its icon, its window in the
     * dash, startup notification), on the page of `category` if given. The
     * page goes in the launch's environment, which the app reads also when
     * it is already open.
     */
    _openApp(category) {
        const app = this._appInfo();
        if (app === null)
            return;
        const context = global.create_app_launch_context(0, -1);
        if (category !== null)
            context.setenv('HWPULSE_PAGE', category);
        try {
            app.launch([], context);
        } catch (error) {
            console.warn(`HwPulse: cannot open the app: ${error.message}`);
        }
    }

    _onMenuToggled(open) {
        this._client.unsubscribe(this._summarySubscription);
        this._summarySubscription = null;
        if (!open)
            return;
        const appInstalled = this._appInfo() !== null;
        this._openAppItem.visible = appInstalled;

        this._summarySection.removeAll();
        if (this._unavailable) {
            // Asking for the metrics starts the daemon (D-Bus activation).
            this._statusItem.label.text = _('Connecting to the HwPulse daemon…');
            this._reload();
            return;
        }
        // Each opening starts at the top (St 46 has `vadjustment`, older `vscroll`).
        (this._scroll.vadjustment ?? this._scroll.vscroll?.adjustment)?.set_value(0);
        this._summaryValues.clear();
        this._summaryStates.clear();
        this._summaryBars.clear();
        const ids = [];
        const saved = this._settings.get_value('menu-rows').deepUnpack();
        for (const row of summaryRows(this._metrics, saved)) {
            // Without the app there is no page to open: the row only informs.
            const item = new PopupMenu.PopupBaseMenuItem({
                style_class: 'hwpulse-summary-row',
                reactive: appInstalled,
                can_focus: appInstalled,
            });
            const page = row.items[0].category;
            item.connect('activate', () => this._openApp(page));
            item.add_child(new St.Icon({
                gicon: this._icon(row.icon),
                style_class: 'popup-menu-icon',
                y_align: Clutter.ActorAlign.CENTER,
            }));
            const heading = new St.BoxLayout({
                y_align: Clutter.ActorAlign.CENTER,
                style_class: 'hwpulse-summary-heading',
            });
            // Through the layout: the `vertical` property of the box is
            // deprecated in GNOME 50 and its `orientation` is not in 46.
            heading.layout_manager.orientation = Clutter.Orientation.VERTICAL;
            const title = new St.Label({text: row.title, style_class: 'hwpulse-summary-title'});
            heading.add_child(title);
            item.label_actor = title;
            if (row.bar) {
                // Same width in every row, whatever the values beside it.
                const track = new St.Widget({style_class: 'hwpulse-bar', x_align: Clutter.ActorAlign.START});
                const fill = new St.Widget({style_class: 'hwpulse-bar-fill'});
                track.add_child(fill);
                heading.add_child(track);
                this._summaryBars.set(row.bar.id, {
                    track, fill, metric: row.bar, alert: null, stateId: row.state?.id ?? null,
                });
            } else {
                // As tall as a row with a bar.
                heading.add_child(new St.Widget({style_class: 'hwpulse-bar-spacer'}));
            }
            item.add_child(heading);
            // The percentage of the bar goes next to it, in one column for
            // every row; the other values, by kind, line up on the right.
            const box = new St.BoxLayout({
                style_class: 'hwpulse-summary-values',
                x_expand: true,
                x_align: Clutter.ActorAlign.END,
            });
            row.items.forEach(metric => {
                const value = valueLabel('hwpulse-menu-value');
                const column = columnClass(metric);
                if (column)
                    value.add_style_class_name(column);
                if (metric === row.bar)
                    item.add_child(value);
                else
                    box.add_child(value);
                const text = summaryText(metric, undefined);
                value.visible = text !== null;
                const entry = {metric, value, text, stateId: row.state?.id ?? null};
                this._summaryValues.set(metric.id, entry);
                ids.push(metric.id);
            });
            if (row.state) {
                const sleeping = new St.Label({
                    text: _('Asleep'),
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

        this._summarySubscription = this._client.subscribe(ids, SUMMARY_INTERVAL_MS,
            values => this._updateSummary(values),
            error => {
                if (!this._destroyed)
                    this._showUnavailable(error);
            });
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
        for (const [id, bar] of this._summaryBars) {
            // A sleeping GPU has no current use: no bar of the last one.
            const asleep = bar.stateId !== null && this._summaryStates.get(bar.stateId)?.suspended;
            bar.track.visible = !asleep;
            const value = values[id];
            if (asleep || typeof value !== 'number')
                continue;
            // The track's width comes from the stylesheet (it is laid out
            // by the time samples arrive).
            const {track, fill} = bar;
            const width = Math.round(track.width * Math.min(Math.max(value, 0), 100) / 100);
            fill.set_size(width, track.height);
            // The bar takes the colour of its value's warning.
            const alert = BAR_CLASSES[alertClass(bar.metric, value, thresholds)] ?? null;
            if (alert !== bar.alert) {
                if (bar.alert)
                    fill.remove_style_class_name(bar.alert);
                if (alert)
                    fill.add_style_class_name(alert);
                bar.alert = alert;
            }
        }
    }

    destroy() {
        this._destroyed = true;
        for (const id of this._settingsIds)
            this._settings.disconnect(id);
        this._settingsIds = [];
        this.menu.disconnect(this._menuId);
        Main.layoutManager.disconnect(this._monitorsId);
        if (this._staleId)
            GLib.source_remove(this._staleId);
        this._staleId = 0;
        if (this._fitId)
            global.compositor.get_laters().remove(this._fitId);
        this._fitId = 0;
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
        // format.js cannot import gettext: the preferences and the tests
        // load it too. It gets the extension's own methods, not the
        // functions of the module, which look the extension up in the call
        // stack on every call: format.js translates with every sample.
        setTranslator(
            text => this.gettext(text),
            (singular, plural, n) => this.ngettext(singular, plural, n));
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
        // Nothing of the extension stays alive in the shared module.
        setTranslator();
    }

    _addIndicator() {
        this._indicator = new HwPulseIndicator(this);
        // On the right, before the system indicators. On the left and in
        // the centre, after what is already there: Activities and the
        // clock keep their place at the start of their boxes.
        const position = this._settings.get_string('panel-position');
        Main.panel.addToStatusArea(this.uuid, this._indicator, position === 'right' ? 0 : -1, position);
    }

    _removeIndicator() {
        this._indicator?.destroy();
        this._indicator = null;
    }
}
