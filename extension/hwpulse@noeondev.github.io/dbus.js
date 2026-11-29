// SPDX-License-Identifier: GPL-3.0-or-later
//
// Client for the hwpulsed daemon (interface io.github.NoeOnDev.HwPulse.Daemon1, defined in
// crates/hwpulse-proto). Used by both the extension and its preferences, so
// it must not import anything from GNOME Shell.

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

export const BUS_NAME = 'io.github.NoeOnDev.HwPulse.Daemon';
export const OBJECT_PATH = '/io/github/NoeOnDev/HwPulse/Daemon';

const INTERFACE_XML = `
<node>
  <interface name="io.github.NoeOnDev.HwPulse.Daemon1">
    <method name="ListMetrics">
      <arg type="a(sssss)" direction="out" name="metrics"/>
    </method>
    <method name="Subscribe">
      <arg type="as" direction="in" name="metrics"/>
      <arg type="u" direction="in" name="interval_ms"/>
      <arg type="u" direction="out" name="id"/>
    </method>
    <method name="Unsubscribe">
      <arg type="u" direction="in" name="id"/>
    </method>
    <method name="GetSnapshot">
      <arg type="as" direction="in" name="metrics"/>
      <arg type="a{sv}" direction="out" name="values"/>
    </method>
    <signal name="Sample">
      <arg type="u" name="id"/>
      <arg type="t" name="timestamp_ms"/>
      <arg type="a{sv}" name="values"/>
    </signal>
    <signal name="MetricsChanged"/>
    <method name="ListAlertRules">
      <arg type="a(ssbbsdddd)" direction="out" name="rules"/>
    </method>
    <signal name="AlertsChanged"/>
  </interface>
</node>`;

const DaemonProxy = Gio.DBusProxy.makeProxyWrapper(INTERFACE_XML);

/** `a{sv}` as received from GJS → plain `{id: number|string}`. */
function unpackValues(values) {
    const unpacked = {};
    for (const [id, value] of Object.entries(values))
        unpacked[id] = value instanceof GLib.Variant ? value.recursiveUnpack() : value;
    return unpacked;
}

/**
 * A subscription survives daemon restarts: the client subscribes it again
 * when the daemon comes back on the bus.
 */
class Subscription {
    constructor(ids, intervalMs, callback) {
        this.ids = ids;
        this.intervalMs = intervalMs;
        this.callback = callback;
        this.remoteId = null;
        // A Subscribe call is on its way: no second one for the same.
        this.pending = false;
    }
}

export class DaemonClient {
    /**
     * @param {object} handlers
     * @param {Function} [handlers.onMetricsChanged] metrics were added or removed
     * @param {Function} [handlers.onAvailabilityChanged] called with true/false
     * @param {Function} [handlers.onAlertsChanged] alert rules or active alerts changed
     */
    constructor({onMetricsChanged = null, onAvailabilityChanged = null, onAlertsChanged = null} = {}) {
        this._onMetricsChanged = onMetricsChanged;
        this._onAlertsChanged = onAlertsChanged;
        this._onAvailabilityChanged = onAvailabilityChanged;
        this._cancellable = new Gio.Cancellable();
        this._subscriptions = new Set();
        this._byRemoteId = new Map();
        this._proxy = null;
        this._signalIds = [];
        this._ownerId = 0;
    }

    /** Connects to the session bus. Does not start the daemon by itself. */
    async start() {
        this._proxy = await new Promise((resolve, reject) => {
            // eslint-disable-next-line no-new
            new DaemonProxy(
                Gio.DBus.session,
                BUS_NAME,
                OBJECT_PATH,
                (proxy, error) => (error ? reject(error) : resolve(proxy)),
                this._cancellable,
                // Building the proxy must not start the daemon: a daemon
                // stopped by hand stays stopped (ADR 0021).
                Gio.DBusProxyFlags.DO_NOT_LOAD_PROPERTIES |
                    Gio.DBusProxyFlags.DO_NOT_AUTO_START_AT_CONSTRUCTION);
        });
        this._signalIds = [
            this._proxy.connectSignal('Sample',
                (_proxy, _sender, [id, _timestamp, values]) => this._onSample(id, values)),
            this._proxy.connectSignal('MetricsChanged', () => this._onMetricsChanged?.()),
            this._proxy.connectSignal('AlertsChanged', () => this._onAlertsChanged?.()),
        ];
        this._ownerId = this._proxy.connect('notify::g-name-owner', () => this._onOwnerChanged());
    }

    /** Whether the daemon currently owns its bus name. */
    get available() {
        return Boolean(this._proxy?.g_name_owner);
    }

    /**
     * Every metric the daemon offers. Calling it starts the daemon through
     * D-Bus activation if it is not running.
     *
     * @returns {Promise<Array<{id: string, label: string, unit: string, category: string, tier: string}>>}
     */
    async listMetrics() {
        const [list] = await this._proxy.ListMetricsAsync();
        return list.map(([id, label, unit, category, tier]) => ({id, label, unit, category, tier}));
    }

    /**
     * The daemon's alert rules, whose thresholds also colour the values.
     *
     * @returns {Promise<Array<{id: string, enabled: boolean, threshold: number}>>}
     */
    async listAlertRules() {
        const [list] = await this._proxy.ListAlertRulesAsync();
        return list.map(([id, _label, enabled, _passive, _unit, threshold]) => ({id, enabled, threshold}));
    }

    /**
     * Latest value of each metric (read now by the daemon if stale).
     *
     * @param {string[]} ids
     * @returns {Promise<object>} `{id: value}`
     */
    async getSnapshot(ids) {
        const [values] = await this._proxy.GetSnapshotAsync(ids);
        return unpackValues(values);
    }

    /**
     * Receives `callback({id: value})` every `intervalMs` for `ids`. The
     * subscription is returned at once, before the daemon answers, so the
     * caller can cancel it at any moment: one kept only once the answer
     * arrived could not be cancelled meanwhile, and a second one would be
     * started next to it (ADR 0020).
     *
     * @param {string[]} ids metric ids
     * @param {number} intervalMs pace
     * @param {Function} callback receives `{id: value}`
     * @param {Function} [onError] hears why the daemon refused it
     * @returns {Subscription} pass it to unsubscribe()
     */
    subscribe(ids, intervalMs, callback, onError = null) {
        const subscription = new Subscription(ids, intervalMs, callback);
        this._subscriptions.add(subscription);
        // Kept on failure: it is subscribed again when the daemon returns.
        this._activate(subscription).catch(error => onError?.(error));
        return subscription;
    }

    unsubscribe(subscription) {
        if (!subscription)
            return;
        this._subscriptions.delete(subscription);
        if (subscription.remoteId !== null) {
            this._byRemoteId.delete(subscription.remoteId);
            this._proxy?.UnsubscribeAsync(subscription.remoteId).catch(() => {});
            subscription.remoteId = null;
        }
    }

    destroy() {
        for (const subscription of [...this._subscriptions])
            this.unsubscribe(subscription);
        this._cancellable.cancel();
        if (this._proxy) {
            for (const id of this._signalIds)
                this._proxy.disconnectSignal(id);
            if (this._ownerId)
                this._proxy.disconnect(this._ownerId);
        }
        this._signalIds = [];
        this._ownerId = 0;
        this._proxy = null;
    }

    async _activate(subscription) {
        // The proxy the call goes through: after destroy() this._proxy is
        // gone, and the late answer must still be undone on the daemon.
        const proxy = this._proxy;
        if (!proxy || subscription.ids.length === 0 || subscription.pending)
            return;
        subscription.pending = true;
        let remoteId;
        try {
            [remoteId] = await proxy.SubscribeAsync(subscription.ids, subscription.intervalMs);
        } finally {
            subscription.pending = false;
        }
        if (!this._subscriptions.has(subscription) || proxy !== this._proxy) {
            // Cancelled, or the client destroyed, while the call was in flight.
            proxy.UnsubscribeAsync(remoteId).catch(() => {});
            return;
        }
        subscription.remoteId = remoteId;
        this._byRemoteId.set(remoteId, subscription);
    }

    _onSample(remoteId, values) {
        const subscription = this._byRemoteId.get(remoteId);
        if (!subscription)
            return;
        subscription.callback(unpackValues(values));
    }

    _onOwnerChanged() {
        // Ids from a previous daemon instance mean nothing to the new one.
        this._byRemoteId.clear();
        for (const subscription of this._subscriptions)
            subscription.remoteId = null;

        const available = this.available;
        this._onAvailabilityChanged?.(available);
        if (!available)
            return;
        for (const subscription of this._subscriptions) {
            this._activate(subscription).catch(error =>
                console.warn(`HwPulse: cannot resubscribe: ${error.message}`));
        }
    }
}
