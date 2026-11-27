// SPDX-License-Identifier: GPL-3.0-or-later
//
// HwPulse GNOME Shell extension (GNOME 46, ESM).
//
// The extension only renders values pushed by the hwpulsed daemon over
// D-Bus; it never reads hardware or computes anything itself, because it
// runs inside the compositor and any heavy work would stall the desktop.

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

export const DAEMON_BUS_NAME = 'dev.hwpulse.Daemon';
export const DAEMON_OBJECT_PATH = '/dev/hwpulse/Daemon';

export default class HwPulseExtension extends Extension {
    enable() {
        // Phase 2: create the panel indicator and subscribe to the daemon.
    }

    disable() {
        // Phase 2: unsubscribe and destroy the indicator.
    }
}
