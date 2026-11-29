// SPDX-License-Identifier: GPL-3.0-or-later

import Clutter from 'gi://Clutter';
import GLib from 'gi://GLib';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
// Unsafe mode (Eval, Screenshot) plus a virtual pointer and keyboard to
// drive the private session: nothing here touches the real desktop.
export default class TestHelper extends Extension {
    enable() {
        global.context.unsafe_mode = true;
        const seat = Clutter.get_default_backend().get_default_seat();
        const pointer = seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
        const keyboard = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
        const now = () => GLib.get_monotonic_time();
        let pos = [640, 360];
        const demo = {
            wait(ms) {
                return new Promise(done => GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
                    done();
                    return GLib.SOURCE_REMOVE;
                }));
            },
            move(x, y, ms = 700) {
                const [x0, y0] = pos;
                const steps = Math.max(1, Math.round(ms / 16));
                let i = 0;
                return new Promise(done => GLib.timeout_add(GLib.PRIORITY_DEFAULT, 16, () => {
                    i++;
                    const t = i / steps;
                    const e = t < 0.5 ? 2 * t * t : 1 - (-2 * t + 2) ** 2 / 2;
                    pointer.notify_absolute_motion(now(), x0 + (x - x0) * e, y0 + (y - y0) * e);
                    if (i < steps)
                        return GLib.SOURCE_CONTINUE;
                    pos = [x, y];
                    done();
                    return GLib.SOURCE_REMOVE;
                }));
            },
            async click(x, y, ms = 700) {
                if (x !== undefined)
                    await demo.move(x, y, ms);
                await demo.wait(120);
                pointer.notify_button(now(), 1, Clutter.ButtonState.PRESSED);
                await demo.wait(90);
                pointer.notify_button(now(), 1, Clutter.ButtonState.RELEASED);
                await demo.wait(120);
            },
            async scroll(amount, ms = 800) {
                const steps = Math.max(1, Math.round(ms / 16));
                for (let i = 0; i < steps; i++) {
                    pointer.notify_scroll_continuous(now(), 0, amount / steps,
                        Clutter.ScrollSource.FINGER, Clutter.ScrollFinishFlags.NONE);
                    await demo.wait(16);
                }
                pointer.notify_scroll_continuous(now(), 0, 0,
                    Clutter.ScrollSource.FINGER, Clutter.ScrollFinishFlags.VERTICAL);
            },
            key(keyval) {
                keyboard.notify_keyval(now(), keyval, Clutter.KeyState.PRESSED);
                keyboard.notify_keyval(now(), keyval, Clutter.KeyState.RELEASED);
            },
            async type(text, delay = 70) {
                for (const ch of text) {
                    demo.key(Clutter.unicode_to_keysym(ch.codePointAt(0)));
                    await demo.wait(delay);
                }
            },
        };
        globalThis.demo = demo;
    }

    disable() {
        global.context.unsafe_mode = false;
        delete globalThis.demo;
    }
}
