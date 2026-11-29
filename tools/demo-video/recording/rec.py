#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""rec.py OUT.mp4 SECONDS — records the private session's monitor.

Asks Mutter for a screencast of the monitor (cursor embedded) and encodes
its PipeWire stream with GStreamer. Run with the private session's
environment (env.sh) sourced."""
import os
import signal
import subprocess
import sys

from gi.repository import Gio, GLib

out, seconds = sys.argv[1], float(sys.argv[2])
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)


def proxy(path, iface):
    return Gio.DBusProxy.new_sync(
        bus, Gio.DBusProxyFlags.NONE, None,
        'org.gnome.Mutter.ScreenCast', path, iface, None)


root = proxy('/org/gnome/Mutter/ScreenCast', 'org.gnome.Mutter.ScreenCast')
session_path = root.call_sync(
    'CreateSession', GLib.Variant('(a{sv})', ({},)), 0, -1, None).unpack()[0]
session = proxy(session_path, 'org.gnome.Mutter.ScreenCast.Session')
props = {'cursor-mode': GLib.Variant('u', 1)}
stream_path = session.call_sync(
    'RecordMonitor', GLib.Variant('(sa{sv})', ('', props)), 0, -1, None).unpack()[0]
stream = proxy(stream_path, 'org.gnome.Mutter.ScreenCast.Stream')
loop = GLib.MainLoop()
state = {}


def stop():
    state['gst'].send_signal(signal.SIGINT)
    try:
        state['gst'].wait(timeout=15)
    except subprocess.TimeoutExpired:
        state['gst'].kill()
    try:
        session.call_sync('Stop', None, 0, -1, None)
    except GLib.Error:
        pass
    loop.quit()
    return False


def on_signal(_proxy, _sender, name, params):
    if name != 'PipeWireStreamAdded' or 'gst' in state:
        return
    node = params.unpack()[0]
    env = dict(os.environ, PIPEWIRE_RUNTIME_DIR='/run/user/%d' % os.getuid())
    state['gst'] = subprocess.Popen([
        'gst-launch-1.0', '-e', '-q',
        'pipewiresrc', f'path={node}', 'do-timestamp=true', 'keepalive-time=33', '!',
        'videorate', '!', 'video/x-raw,framerate=30/1', '!', 'videoconvert', '!',
        'video/x-raw,format=I420', '!',
        'x264enc', 'pass=quant', 'quantizer=16', 'speed-preset=ultrafast', '!',
        'mp4mux', '!', 'filesink', f'location={out}',
    ], env=env)
    print('recording node', node, flush=True)
    GLib.timeout_add(int(seconds * 1000), stop)


def give_up():
    if 'gst' not in state:
        print('no stream', flush=True)
        loop.quit()
    return False


stream.connect('g-signal', on_signal)
session.call_sync('Start', None, 0, -1, None)
GLib.timeout_add(8000, give_up)
loop.run()
