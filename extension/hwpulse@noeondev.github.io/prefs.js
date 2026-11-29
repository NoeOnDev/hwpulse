// SPDX-License-Identifier: GPL-3.0-or-later
//
// Preferences window (runs in its own process, not inside GNOME Shell).
//
// Two pages. Top bar: a live preview of the panel on top, then the panel
// metrics by name (the ids stay as subtitles), a picker grouped by
// component with search, and the panel options. Menu: the menu's rows,
// shown or hidden, with their values and order (ADR 0025).

import Adw from 'gi://Adw';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Gtk from 'gi://Gtk';

import {ExtensionPreferences, gettext as _} from 'resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js';

import {DaemonClient} from './dbus.js';
import {
    ICON_DIR, candidateLabel, chosenFields, fill, fitsPanel, foldText, formatValue, groupForPanel, layoutValue, matches,
    menuCandidates, menuLayout, panelGroupKey, resolve, setTranslator, shortTag, tagIcon, toggleField,
} from './format.js';

/** Marks a text of a table for translation; it is translated when used. */
const N_ = text => text;

const POSITIONS = [['left', N_('Left')], ['center', N_('Center')], ['right', N_('Right')]];
const TAG_STYLES = [
    ['icons', N_('Icons')], ['text', N_('Text (CPU, RAM, GPU…)')], ['none', N_('Nothing, only the values')],
];
const PREVIEW_INTERVAL_S = 2;

/** Section titles of the metric picker, in order, by daemon category. */
const CATEGORIES = [
    ['cpu', N_('Processor')], ['memory', N_('Memory')], ['gpu', N_('Graphics')], ['storage', N_('Storage')],
    ['sensors', N_('Sensors')], ['power', N_('Power')], ['peripherals', N_('Peripherals')],
    ['network', N_('Network')], ['audio', N_('Audio')], ['displays', N_('Displays')], ['devices', N_('Devices')],
    ['system', N_('System')], ['hwpulse', 'HwPulse'],
];
const CATEGORY_TITLES = new Map(CATEGORIES);

/** The title of a daemon category, or undefined for one this list lacks. */
function categoryTitle(category) {
    const title = CATEGORY_TITLES.get(category);
    return title && _(title);
}

export default class HwPulsePreferences extends ExtensionPreferences {
    fillPreferencesWindow(window) {
        const settings = this.getSettings();
        // format.js cannot import gettext: the shell and the tests load it too.
        setTranslator(
            text => this.gettext(text),
            (singular, plural, n) => this.ngettext(singular, plural, n));
        // Fits a 768 px screen under the top bar; the page scrolls.
        window.set_default_size(680, 700);
        // An icon every theme has: Adwaita ships no `utilities-system-monitor`.
        const page = new Adw.PreferencesPage({title: _('Top bar'), icon_name: 'computer-symbolic'});
        window.add(page);
        const menu = new MenuPage(settings, this.dir);
        window.add(menu.page);

        const client = new DaemonClient();
        const preview = new Preview(settings, client, this.dir);
        const metricsGroup = new MetricsGroup(settings, window);
        page.add(preview.group);
        page.add(metricsGroup.group);
        page.add(behaviorGroup(settings));
        page.add(alertsGroup());

        // The daemon's list gives names and the picker; its values feed the preview.
        client.start()
            .then(() => client.listMetrics())
            .then(metrics => {
                metricsGroup.setAvailable(metrics);
                preview.setAvailable(metrics);
                menu.setAvailable(metrics);
            })
            .catch(() => {
                metricsGroup.setAvailable(null);
                preview.setAvailable(null);
                menu.setAvailable(null);
            });
        window.connect('close-request', () => {
            preview.destroy();
            menu.destroy();
            client.destroy();
            return false;
        });
    }
}

/** A copy of the panel with the current values, refreshed while open. */
class Preview {
    constructor(settings, client, dir) {
        this._settings = settings;
        this._client = client;
        this._dir = dir;
        this._metrics = [];
        this._values = {};
        this._timer = 0;
        this.group = new Adw.PreferencesGroup({title: _('Preview')});
        this._box = new Gtk.Box({
            spacing: 12,
            halign: Gtk.Align.CENTER,
            margin_top: 12,
            margin_bottom: 12,
            margin_start: 12,
            margin_end: 12,
        });
        const frame = new Gtk.Frame({child: this._box, css_classes: ['card']});
        this.group.add(frame);
        this._settingsId = settings.connect('changed', () => this._render());
    }

    setAvailable(metrics) {
        this._metrics = metrics ?? [];
        this._refresh();
        if (metrics) {
            this._timer = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, PREVIEW_INTERVAL_S, () => {
                this._refresh();
                return GLib.SOURCE_CONTINUE;
            });
        }
    }

    destroy() {
        if (this._timer)
            GLib.source_remove(this._timer);
        this._timer = 0;
        this._settings.disconnect(this._settingsId);
    }

    _selected() {
        return groupForPanel(resolve(this._settings.get_strv('panel-metrics'), this._metrics));
    }

    async _refresh() {
        const ids = this._selected().map(m => m.id);
        if (ids.length > 0) {
            try {
                this._values = await this._client.getSnapshot(ids);
            } catch {
                this._values = {};
            }
        }
        this._render();
    }

    _render() {
        for (let child = this._box.get_first_child(); child; child = this._box.get_first_child())
            this._box.remove(child);
        const selected = this._selected();
        if (selected.length === 0) {
            this._box.append(new Gtk.Label({
                label: this._metrics.length
                    ? _('No metrics: the top bar shows only an icon')
                    : _('The HwPulse daemon is not responding'),
                css_classes: ['dim-label'],
            }));
            return;
        }
        const style = this._settings.get_string('tag-style');
        let group = null;
        let key = null;
        for (const metric of selected) {
            if (panelGroupKey(metric) !== key) {
                key = panelGroupKey(metric);
                group = new Gtk.Box({spacing: 5});
                if (style === 'icons') {
                    const {name, custom} = tagIcon(metric, this._metrics);
                    const image = custom
                        ? Gtk.Image.new_from_gicon(Gio.FileIcon.new(this._dir.resolve_relative_path(`${ICON_DIR}/${name}.svg`)))
                        : Gtk.Image.new_from_icon_name(name);
                    image.add_css_class('dim-label');
                    group.append(image);
                } else if (style === 'text') {
                    group.append(new Gtk.Label({label: shortTag(metric), css_classes: ['caption-heading']}));
                }
                this._box.append(group);
            }
            group.append(new Gtk.Label({
                label: formatValue(metric, this._values[metric.id], true),
                css_classes: ['heading', 'numeric'],
            }));
        }
    }
}

/** Ordered list of panel metrics with add, move and remove. */
class MetricsGroup {
    constructor(settings, window) {
        this._settings = settings;
        this._window = window;
        this._available = [];
        this._rows = [];
        // The button to focus after the list is rebuilt: {index, action}.
        this._refocus = null;
        this.group = new Adw.PreferencesGroup({
            title: _('Top bar metrics'),
            description: _('They are shown in this order, grouped by component. '
                + 'If they do not all fit, the top bar hides the last ones.'),
        });
        this._addButton = new Gtk.Button({
            child: new Adw.ButtonContent({icon_name: 'list-add-symbolic', label: _('Add')}),
            css_classes: ['flat'],
            sensitive: false,
            tooltip_text: _('Asking the daemon…'),
        });
        this._addButton.connect('clicked', () => this._pick());
        this.group.set_header_suffix(this._addButton);

        this._settings.connect('changed::panel-metrics', () => this._rebuild());
        this._rebuild();
    }

    /** @param {object[]|null} metrics daemon metrics, or null if it is not running */
    setAvailable(metrics) {
        this._available = metrics ?? [];
        this._addButton.sensitive = this._available.length > 0;
        this._addButton.tooltip_text = metrics
            ? _('Add a metric to the top bar')
            : _('The HwPulse daemon is not responding');
        this._rebuild();
    }

    _patterns() {
        return this._settings.get_strv('panel-metrics');
    }

    _save(patterns) {
        this._settings.set_strv('panel-metrics', patterns);
    }

    _add(pattern) {
        const patterns = this._patterns();
        if (!patterns.includes(pattern))
            this._save([...patterns, pattern]);
    }

    /** Adds `id`, or removes it if it is there. */
    _toggle(id) {
        const patterns = this._patterns();
        this._save(patterns.includes(id) ? patterns.filter(p => p !== id) : [...patterns, id]);
    }

    _rebuild() {
        for (const row of this._rows)
            this.group.remove(row);
        this._rows = [];

        const patterns = this._patterns();
        patterns.forEach((pattern, index) => {
            const matched = resolve([pattern], this._available);
            // The name people know first, the id (or pattern) underneath.
            let title = [...new Set(matched.map(m => m.label))].join(', ');
            if (matched.length > 1)
                title = `${title} (${matched.length})`;
            if (!title)
                title = this._available.length > 0 ? _('No matches on this computer') : pattern;
            // The component too: "Total usage" alone does not say of what.
            const component = categoryTitle(matched[0]?.category);
            const subtitle = component ? `${component} · ${pattern}` : pattern;
            // Names are not markup: "Bowers & Wilkins" has an ampersand.
            const row = new Adw.ActionRow({title, subtitle, use_markup: false});
            const button = (icon, tooltip, sensitive, action) => {
                const b = new Gtk.Button({
                    icon_name: icon,
                    tooltip_text: tooltip,
                    sensitive,
                    valign: Gtk.Align.CENTER,
                    css_classes: ['flat'],
                });
                b.connect('clicked', action);
                row.add_suffix(b);
                return b;
            };
            row._buttons = {
                up: button('go-up-symbolic', _('Move up'), index > 0, () => this._move(index, -1)),
                down: button('go-down-symbolic', _('Move down'), index < patterns.length - 1, () => this._move(index, 1)),
                remove: button('user-trash-symbolic', _('Remove'), true, () => this._remove(index)),
            };
            this.group.add(row);
            this._rows.push(row);
        });
        if (patterns.length === 0) {
            const row = new Adw.ActionRow({title: _('The top bar shows no metrics, only an icon')});
            this.group.add(row);
            this._rows.push(row);
        }

        // Rebuilding the rows drops the keyboard focus: put it back on the
        // button that was used, in the row's new place.
        const focus = this._refocus;
        this._refocus = null;
        const buttons = focus && this._rows[focus.index]?._buttons;
        if (buttons)
            [buttons[focus.action], buttons.up, buttons.down, buttons.remove].find(b => b.sensitive)?.grab_focus();
    }

    _move(index, delta) {
        const patterns = this._patterns();
        const target = index + delta;
        [patterns[index], patterns[target]] = [patterns[target], patterns[index]];
        this._refocus = {index: target, action: delta < 0 ? 'up' : 'down'};
        this._save(patterns);
    }

    _remove(index) {
        const patterns = this._patterns().filter((_pattern, i) => i !== index);
        this._refocus = {index: Math.min(index, patterns.length - 1), action: 'remove'};
        this._save(patterns);
    }

    /**
     * A dialog with the metrics that suit the panel, grouped by component,
     * with search. A row adds its metric or takes it out again, and the
     * dialog stays open to pick several.
     */
    _pick() {
        const dialog = new Adw.Dialog({title: _('Add to the top bar'), content_width: 520, content_height: 640});
        const search = new Gtk.SearchEntry({placeholder_text: _('Search by name or identifier')});
        const list = new Gtk.ListBox({css_classes: ['boxed-list'], selection_mode: Gtk.SelectionMode.NONE});
        list.set_placeholder(new Gtk.Label({
            label: _('No metric matches'),
            margin_top: 24,
            margin_bottom: 24,
            css_classes: ['dim-label'],
        }));
        const order = new Map(CATEGORIES.map(([id], i) => [id, i]));
        const metrics = this._available.filter(fitsPanel).sort((a, b) =>
            (order.get(a.category) ?? 99) - (order.get(b.category) ?? 99));
        const rows = metrics.map(metric => {
            const row = new Adw.ActionRow({title: metric.label, activatable: true, use_markup: false});
            row._metric = metric;
            row._search = foldText(`${metric.label} ${metric.id}`);
            row._check = new Gtk.Image({icon_name: 'object-select-symbolic'});
            row.add_suffix(row._check);
            row.connect('activated', () => this._toggle(metric.id));
            list.append(row);
            return row;
        });
        // A check on what the bar shows. A metric that is there through a
        // pattern (gpu.*.temp) cannot be taken out on its own.
        const includedBy = _('included by {}');
        const mark = () => {
            const patterns = this._patterns();
            for (const row of rows) {
                const id = row._metric.id;
                const own = patterns.includes(id);
                const pattern = own ? null : patterns.find(p => matches(p, id));
                row._check.visible = own || Boolean(pattern);
                row._check.opacity = pattern ? 0.5 : 1;
                row.activatable = !pattern;
                row.subtitle = pattern ? `${id} · ${fill(includedBy, pattern)}` : id;
            }
        };
        mark();
        const markId = this._settings.connect('changed::panel-metrics', mark);
        dialog.connect('closed', () => this._settings.disconnect(markId));

        list.set_header_func((row, before) => {
            const category = row._metric.category;
            if (before && before._metric.category === category) {
                row.set_header(null);
                return;
            }
            row.set_header(new Gtk.Label({
                label: categoryTitle(category) ?? category,
                xalign: 0,
                margin_top: before ? 18 : 6,
                margin_bottom: 6,
                css_classes: ['heading'],
            }));
        });
        list.set_filter_func(row => row._search.includes(foldText(search.text.trim())));
        search.connect('search-changed', () => {
            list.invalidate_filter();
            list.invalidate_headers();
        });
        // Escape closes the dialog from the search box too.
        search.connect('stop-search', () => dialog.close());

        // Any id, or a pattern for a group of metrics (cpu.core.*.temp):
        // always in view under the list, not at the end of it.
        const pattern = new Adw.EntryRow({
            title: _('Identifier or pattern with * (cpu.core.*.temp)'),
            show_apply_button: true,
        });
        pattern.connect('apply', () => {
            const text = pattern.text.trim();
            if (text) {
                this._add(text);
                pattern.text = '';
            }
        });
        const patternList = new Gtk.ListBox({
            css_classes: ['boxed-list'],
            selection_mode: Gtk.SelectionMode.NONE,
            margin_top: 6,
            margin_bottom: 12,
            margin_start: 18,
            margin_end: 18,
        });
        patternList.append(pattern);

        const content = new Gtk.Box({
            orientation: Gtk.Orientation.VERTICAL,
            spacing: 12,
            margin_top: 12,
            margin_bottom: 18,
            margin_start: 18,
            margin_end: 18,
        });
        content.append(search);
        content.append(list);
        const view = new Adw.ToolbarView({
            content: new Gtk.ScrolledWindow({child: content, hscrollbar_policy: Gtk.PolicyType.NEVER, vexpand: true}),
        });
        view.add_top_bar(new Adw.HeaderBar());
        view.add_bottom_bar(patternList);
        dialog.child = view;
        dialog.present(this._window);
        search.grab_focus();
    }
}

/**
 * The menu's rows (`menu-rows`, see menuLayout in format.js): a switch
 * shows or hides each one, and opening it lists the values it can show.
 */
class MenuPage {
    constructor(settings, dir) {
        this._settings = settings;
        this._dir = dir;
        this._metrics = null;
        this._layout = [];
        this._rows = [];
        // The button to focus after the list is rebuilt: {key, action}.
        this._refocus = null;
        // Set while this page saves, so it does not rebuild what it shows.
        this._saving = false;
        this.page = new Adw.PreferencesPage({title: _('Menu'), icon_name: 'view-list-symbolic'});
        this.group = new Adw.PreferencesGroup({
            title: _('Menu rows'),
            description: _('The switch of each row shows or hides it; open it to choose its values. '
                + 'The menu follows this order, and if the first value is a percentage, it draws it as a bar.'),
        });
        const reset = new Gtk.Button({
            label: _('Reset'),
            css_classes: ['flat'],
            valign: Gtk.Align.CENTER,
            tooltip_text: _('Go back to the default rows and values'),
        });
        reset.connect('clicked', () => this._settings.reset('menu-rows'));
        this.group.set_header_suffix(reset);
        this.page.add(this.group);
        this._changedId = settings.connect('changed::menu-rows', () => {
            if (!this._saving)
                this._rebuild();
        });
        this._rebuild();
    }

    /** @param {object[]|null} metrics daemon metrics, or null if it is not running */
    setAvailable(metrics) {
        this._metrics = metrics ?? [];
        this._rebuild();
    }

    destroy() {
        this._settings.disconnect(this._changedId);
    }

    _saved() {
        return this._settings.get_value('menu-rows').deepUnpack();
    }

    /** Saves the layout; `rebuild` false when the rows on screen already show it. */
    _save(rebuild) {
        this._saving = !rebuild;
        try {
            this._settings.set_value('menu-rows', new GLib.Variant('a(sbas)', layoutValue(this._layout, this._saved())));
        } finally {
            this._saving = false;
        }
    }

    _icon(candidates) {
        if (candidates.length === 0)
            return null;
        const {name, custom} = tagIcon(candidates[0].metric, this._metrics);
        const image = custom
            ? Gtk.Image.new_from_gicon(Gio.FileIcon.new(this._dir.resolve_relative_path(`${ICON_DIR}/${name}.svg`)))
            : Gtk.Image.new_from_icon_name(name);
        image.add_css_class('dim-label');
        return image;
    }

    /** What a row shows, under its name. */
    _summary(entry, candidates) {
        if (!entry.shown)
            return _('Not shown in the menu');
        const chosen = chosenFields(entry, candidates);
        if (chosen.length === 0)
            return _('No values: not shown in the menu');
        return chosen.map(field => candidateLabel(entry, candidates.find(c => c.field === field).metric)).join(' · ');
    }

    _rebuild() {
        // The rows that were open stay open.
        const open = new Set(this._rows.filter(row => row.expanded).map(row => row._key));
        for (const row of this._rows)
            this.group.remove(row);
        this._rows = [];
        this._layout = this._metrics ? menuLayout(this._metrics, this._saved()) : [];
        if (this._layout.length === 0) {
            const row = new Adw.ActionRow({
                title: this._metrics === null ? _('Asking the daemon…') : _('The HwPulse daemon is not responding'),
            });
            this.group.add(row);
            this._rows.push(row);
            return;
        }
        this._layout.forEach((entry, index) => {
            const candidates = menuCandidates(entry, this._metrics);
            const row = new Adw.ExpanderRow({
                title: entry.title,
                show_enable_switch: true,
                enable_expansion: entry.shown,
            });
            row._key = entry.key;
            row.subtitle = this._summary(entry, candidates);
            const icon = this._icon(candidates);
            if (icon)
                row.add_prefix(icon);
            const button = (iconName, tooltip, sensitive, delta) => {
                const b = new Gtk.Button({
                    icon_name: iconName,
                    tooltip_text: tooltip,
                    sensitive,
                    valign: Gtk.Align.CENTER,
                    css_classes: ['flat'],
                });
                b.connect('clicked', () => this._move(index, delta));
                row.add_suffix(b);
                return b;
            };
            // An expander row puts each suffix before the previous one:
            // "Move down" first leaves "Move up" on its left, as on the
            // Top bar page.
            const down = button('go-down-symbolic', _('Move down'), index < this._layout.length - 1, 1);
            const up = button('go-up-symbolic', _('Move up'), index > 0, -1);
            row._buttons = {up, down};
            const chosen = chosenFields(entry, candidates);
            for (const {field, metric} of candidates) {
                const value = new Adw.SwitchRow({
                    title: candidateLabel(entry, metric),
                    active: chosen.includes(field),
                    use_markup: false,
                });
                value.connect('notify::active', () => {
                    entry.fields = toggleField(entry, candidates, field);
                    this._save(false);
                    row.subtitle = this._summary(entry, candidates);
                });
                row.add_row(value);
            }
            row.connect('notify::enable-expansion', () => {
                entry.shown = row.enable_expansion;
                this._save(false);
                row.subtitle = this._summary(entry, candidates);
            });
            row.expanded = entry.shown && open.has(entry.key);
            this.group.add(row);
            this._rows.push(row);
        });

        // Rebuilding drops the keyboard focus: back to the arrow that was
        // used, in the row's new place.
        const focus = this._refocus;
        this._refocus = null;
        const buttons = focus && this._rows.find(row => row._key === focus.key)?._buttons;
        if (buttons)
            [buttons[focus.action], buttons.up, buttons.down].find(b => b.sensitive)?.grab_focus();
    }

    _move(index, delta) {
        const target = index + delta;
        [this._layout[index], this._layout[target]] = [this._layout[target], this._layout[index]];
        this._refocus = {key: this._layout[target].key, action: delta < 0 ? 'up' : 'down'};
        this._save(true);
    }
}

function behaviorGroup(settings) {
    const group = new Adw.PreferencesGroup({title: _('Top bar')});

    const tags = new Adw.ComboRow({
        title: _('Before each component'),
        model: Gtk.StringList.new(TAG_STYLES.map(([, label]) => _(label))),
    });
    tags.selected = Math.max(0, TAG_STYLES.findIndex(([nick]) => nick === settings.get_string('tag-style')));
    tags.connect('notify::selected', () => settings.set_string('tag-style', TAG_STYLES[tags.selected][0]));
    group.add(tags);

    const interval = Adw.SpinRow.new_with_range(1, 10, 1);
    interval.title = _('Update every (seconds)');
    interval.value = settings.get_uint('panel-interval');
    interval.connect('notify::value', () => settings.set_uint('panel-interval', Math.round(interval.value)));
    group.add(interval);

    const position = new Adw.ComboRow({
        title: _('Position in the top bar'),
        model: Gtk.StringList.new(POSITIONS.map(([, label]) => _(label))),
    });
    position.selected = Math.max(0, POSITIONS.findIndex(([nick]) => nick === settings.get_string('panel-position')));
    position.connect('notify::selected', () =>
        settings.set_string('panel-position', POSITIONS[position.selected][0]));
    group.add(position);
    return group;
}

function alertsGroup() {
    // The colours follow the daemon's alert thresholds, so the panel and the
    // notifications always agree; they are changed in one place, the app.
    return new Adw.PreferencesGroup({
        title: _('Warning colors'),
        description: _('Temperatures turn amber 10 °C before their alert and red on reaching it; '
            + 'peripheral batteries turn amber on dropping below theirs. '
            + 'The thresholds are changed in the HwPulse app: menu ☰ → Preferences → Alerts.'),
    });
}
