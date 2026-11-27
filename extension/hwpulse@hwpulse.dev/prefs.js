// SPDX-License-Identifier: GPL-3.0-or-later
//
// Preferences window (runs in its own process, not inside GNOME Shell).

import Adw from 'gi://Adw';
import Gtk from 'gi://Gtk';

import {ExtensionPreferences} from 'resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js';

import {DaemonClient} from './dbus.js';
import {resolve} from './format.js';

const POSITIONS = [['left', 'Izquierda'], ['center', 'Centro'], ['right', 'Derecha']];

export default class HwPulsePreferences extends ExtensionPreferences {
    fillPreferencesWindow(window) {
        const settings = this.getSettings();
        window.set_default_size(640, 720);
        const page = new Adw.PreferencesPage({title: 'HwPulse', icon_name: 'utilities-system-monitor-symbolic'});
        window.add(page);

        const metricsGroup = new MetricsGroup(settings);
        page.add(metricsGroup.group);
        page.add(metricsGroup.addGroup);
        page.add(behaviorGroup(settings));
        page.add(alertsGroup(settings));

        // The daemon list is only needed to show labels and offer metrics.
        const client = new DaemonClient();
        client.start()
            .then(() => client.listMetrics())
            .then(metrics => metricsGroup.setAvailable(metrics))
            .catch(() => metricsGroup.setAvailable(null))
            .finally(() => client.destroy());
    }
}

/** Ordered list of panel metrics with add, move and remove. */
class MetricsGroup {
    constructor(settings) {
        this._settings = settings;
        this._available = [];
        this._rows = [];
        this.group = new Adw.PreferencesGroup({
            title: 'Métricas de la barra',
            description: 'Se muestran en este orden. Admiten patrones con *, por ejemplo gpu.*.temp.',
        });

        this.addGroup = new Adw.PreferencesGroup();
        this._picker = new Adw.ComboRow({title: 'Añadir métrica', subtitle: 'Consultando al daemon…'});
        const addButton = new Gtk.Button({
            icon_name: 'list-add-symbolic',
            valign: Gtk.Align.CENTER,
            css_classes: ['flat'],
            tooltip_text: 'Añadir',
        });
        addButton.connect('clicked', () => {
            const metric = this._available[this._picker.selected];
            if (metric)
                this._add(metric.id);
        });
        this._picker.add_suffix(addButton);

        this._entry = new Adw.EntryRow({title: 'Añadir patrón (por ejemplo cpu.core.*.temp)', show_apply_button: true});
        this._entry.connect('apply', () => {
            const text = this._entry.text.trim();
            if (text)
                this._add(text);
            this._entry.text = '';
        });
        this.addGroup.add(this._picker);
        this.addGroup.add(this._entry);

        this._settings.connect('changed::panel-metrics', () => this._rebuild());
        this._rebuild();
    }

    /** @param {object[]|null} metrics daemon metrics, or null if it is not running */
    setAvailable(metrics) {
        this._available = metrics ?? [];
        this._picker.model = Gtk.StringList.new(this._available.map(m => `${m.label} · ${m.id}`));
        this._picker.subtitle = metrics ? '' : 'El daemon de HwPulse no responde';
        this._picker.sensitive = this._available.length > 0;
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

    _rebuild() {
        for (const row of this._rows)
            this.group.remove(row);
        this._rows = [];

        const patterns = this._patterns();
        patterns.forEach((pattern, index) => {
            const matched = resolve([pattern], this._available);
            let subtitle = matched.map(m => m.label).join(', ');
            if (this._available.length > 0 && matched.length === 0)
                subtitle = 'Sin coincidencias en este equipo';
            const row = new Adw.ActionRow({title: pattern, subtitle});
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
            };
            button('go-up-symbolic', 'Subir', index > 0, () => this._move(index, -1));
            button('go-down-symbolic', 'Bajar', index < patterns.length - 1, () => this._move(index, 1));
            button('user-trash-symbolic', 'Quitar', true, () =>
                this._save(patterns.filter((_, i) => i !== index)));
            this.group.add(row);
            this._rows.push(row);
        });
    }

    _move(index, delta) {
        const patterns = this._patterns();
        const target = index + delta;
        [patterns[index], patterns[target]] = [patterns[target], patterns[index]];
        this._save(patterns);
    }
}

function behaviorGroup(settings) {
    const group = new Adw.PreferencesGroup({title: 'Barra'});

    const interval = Adw.SpinRow.new_with_range(1, 10, 1);
    interval.title = 'Actualizar cada (segundos)';
    interval.value = settings.get_uint('panel-interval');
    interval.connect('notify::value', () => settings.set_uint('panel-interval', Math.round(interval.value)));
    group.add(interval);

    const tags = new Adw.SwitchRow({title: 'Mostrar etiquetas', subtitle: 'CPU, RAM, GPU… delante de cada valor'});
    tags.active = settings.get_boolean('show-tags');
    tags.connect('notify::active', () => settings.set_boolean('show-tags', tags.active));
    group.add(tags);

    const position = new Adw.ComboRow({
        title: 'Posición en la barra',
        model: Gtk.StringList.new(POSITIONS.map(([, label]) => label)),
    });
    position.selected = Math.max(0, POSITIONS.findIndex(([nick]) => nick === settings.get_string('panel-position')));
    position.connect('notify::selected', () =>
        settings.set_string('panel-position', POSITIONS[position.selected][0]));
    group.add(position);
    return group;
}

function alertsGroup(settings) {
    const group = new Adw.PreferencesGroup({
        title: 'Avisos',
        description: 'Las temperaturas se resaltan al superar estos valores. Las baterías, al bajar del 15 %.',
    });
    for (const [key, title, min, max] of [
        ['temp-warning', 'Temperatura de aviso (°C)', 40, 110],
        ['temp-critical', 'Temperatura crítica (°C)', 40, 120],
    ]) {
        const row = Adw.SpinRow.new_with_range(min, max, 1);
        row.title = title;
        row.value = settings.get_int(key);
        row.connect('notify::value', () => settings.set_int(key, Math.round(row.value)));
        group.add(row);
    }
    return group;
}
