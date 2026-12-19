"""Exercise the built gram add-on through fcitx5's D-Bus input frontend."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from gi.repository import Gio, GLib

ADDON = ('org.gram.Addon', '/org/gram/Addon', 'org.gram.Addon3')
BUS = ('org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus')
FCITX = 'org.fcitx.Fcitx5'
DAEMON = 'org.gram.Gram'
CTRL = 1 << 2
SHIFT = 1 << 0
ALT_GR = 1 << 7
REPEAT = 1 << 31
SURROUNDING_TEXT = 1 << 6
FIXED = 'the dog\nand receive it'
ORIGINAL = 'teh dog\nand recieve it'


def connect(address):
    return Gio.DBusConnection.new_for_address_sync(
        address,
        Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
        | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
        None, None,
    )


def call(bus, endpoint, method, signature='', *args):
    return bus.call_sync(
        *endpoint, method, GLib.Variant(f'({signature})', args), None,
        Gio.DBusCallFlags.NO_AUTO_START, 3000, None,
    ).unpack()


def signals(bus, endpoint, member):
    received = []
    service, path, interface = endpoint
    bus.signal_subscribe(
        service, interface, member, path, None, Gio.DBusSignalFlags.NONE,
        lambda _bus, _sender, _path, _interface, _member, args: received.append(args.unpack()),
    )
    return received


def drain_signals():
    context = GLib.MainContext.default()
    while context.pending():
        context.iteration(False)


def wait_for_owner(bus, name):
    for _ in range(200):
        if call(bus, BUS, 'NameHasOwner', 's', name) == (True,):
            return
        time.sleep(0.05)
    raise AssertionError(f'{name} did not start')


def claim_daemon(address):
    daemon = connect(address)
    assert call(daemon, BUS, 'RequestName', 'su', DAEMON, 4) == (1,)
    return daemon


class Field:
    def __init__(self, app):
        self.app = app
        factory = (FCITX, '/org/freedesktop/portal/inputmethod', 'org.fcitx.Fcitx.InputMethod1')
        path, _uuid = call(app, factory, 'CreateInputContext', 'a(ss)', [('program', 'gram-test')])
        self.endpoint = (FCITX, path, 'org.fcitx.Fcitx.InputContext1')
        self.commits = signals(app, self.endpoint, 'CommitString')
        self.send('SetCapability', 't', SURROUNDING_TEXT)

    def send(self, method, signature='', *args):
        return call(self.app, self.endpoint, method, signature, *args)

    def select(self, text, start, end):
        self.send('SetSurroundingText', 'suu', text, end, start)

    def key(self, symbol='z', code=52, mods=CTRL, release=False):
        return self.send('ProcessKeyEvent', 'uuubu', ord(symbol), code, mods, release, 0) == (True,)


def arm(daemon):
    (target,) = call(daemon, ADDON, 'FocusedId')
    assert target
    assert call(daemon, ADDON, 'ArmIn', 'sast', target, ['undo'], 0)[0][0]


def capture(daemon, field, disarm=True):
    arm(daemon)
    assert field.key(), 'the armed Ctrl+Z must be caught'
    if disarm:
        call(daemon, ADDON, 'Disarm')


def begin(daemon):
    ((token, reason),) = call(daemon, ADDON, 'BeginWrite')
    assert token, reason
    return token


def commit(daemon, token, revision, start, end, expected, replacement):
    return call(
        daemon, ADDON, 'GuardedCommit', 'ttuuuuss', token, revision,
        len(expected), 0, start, end, expected, replacement,
    )[0]


def restores_both_paragraphs(daemon, field):
    caught = signals(daemon, ADDON, 'KeyCaught')
    field.select(FIXED, 0, 3)
    capture(daemon, field, disarm=False)
    token = begin(daemon)
    assert field.key(mods=CTRL | REPEAT), 'repeat escaped while capture was armed'
    assert call(daemon, ADDON, 'WriteRevision', 't', token) == ((1, ''),), (
        'the held Ctrl+Z must leave the Undo write token valid'
    )
    assert commit(daemon, token, 1, 0, 3, 'the dog', 'teh') == (True, '')

    call(daemon, ADDON, 'Disarm')
    restored = 'teh' + FIXED[3:]
    field.select(restored, 12, 19)
    assert field.key(mods=CTRL | REPEAT), 'repeat escaped after Disarm'
    assert commit(daemon, token, 2, 4, 11, 'and receive it', 'recieve') == (True, '')
    assert commit(daemon, token, 2, 4, 11, 'and receive it', 'recieve') == (
        False, 'surrounding text pending',
    )
    # The app's call reply follows earlier CommitString signals on its connection.
    call(field.app, ADDON, 'CanCatch')
    drain_signals()
    assert caught == [('undo',)], caught
    assert field.commits == [('teh',), ('recieve',)], field.commits
    assert restored[:12] + field.commits[1][0] + restored[19:] == ORIGINAL

    # Control can be up before the physical Z release arrives.
    field.key(mods=0, release=True)
    assert not field.key(mods=CTRL | REPEAT), 'Z release must clear the held key'
    assert not field.key(), 'a new unarmed Ctrl+Z must reach the app'
    assert not field.key(mods=CTRL | REPEAT), 'an unarmed Ctrl+Z repeat must reach the app'
    field.key(release=True)


def leaves_other_keys_alone(daemon, field):
    assert not field.key(), 'unarmed Ctrl+Z must reach the app'
    arm(daemon)
    assert not field.key(mods=CTRL | REPEAT), 'arming must leave an earlier press with the app'
    field.key(release=True)
    for symbol, code, mods in [
        ('z', 52, CTRL | SHIFT | REPEAT), ('z', 52, CTRL | ALT_GR | REPEAT),
        ('x', 53, CTRL | REPEAT), ('z', 53, CTRL | REPEAT), ('z', 52, REPEAT),
    ]:
        capture(daemon, field)
        token = begin(daemon)
        assert not field.key(symbol, code, mods), (symbol, code, mods)
        assert call(daemon, ADDON, 'WriteRevision', 't', token) == ((0, 'write interrupted'),)
        field.key(release=True)


def focus_loss_clears_hold(daemon, field, other):
    field.select(FIXED, 0, 3)
    other.select(FIXED, 0, 3)
    capture(daemon, field)
    token = begin(daemon)
    field.send('FocusOut')
    other.send('FocusIn')
    assert commit(daemon, token, 1, 0, 3, 'the dog', 'teh') == (False, 'write interrupted')
    assert not other.key(mods=CTRL | REPEAT), 'same text must not make another context swallow keys'
    drain_signals()
    assert not other.commits
    other.send('FocusOut')
    field.send('FocusIn')
    assert not field.key(mods=CTRL | REPEAT), 'returning to the original context must not revive the hold'


def disconnect_clears_hold(address, daemon, field):
    capture(daemon, field)
    token = begin(daemon)
    daemon.close_sync(None)
    replacement = claim_daemon(address)
    assert commit(replacement, token, 1, 0, 3, 'the dog', 'teh') == (False, 'write interrupted')
    assert not field.key(mods=CTRL | REPEAT), 'the held state outlived its daemon'
    assert not field.key(), 'the disconnected daemon no longer catches Ctrl+Z'
    replacement.close_sync(None)


def run(build):
    with tempfile.TemporaryDirectory(prefix='gram-held-undo-') as name:
        scratch = Path(name)
        config = scratch / 'bus.conf'
        # Match the Rust add-on fixture's private bus. With no service
        # directories, D-Bus cannot activate any other applications.
        config.write_text('''<busconfig>
<type>session</type><listen>unix:tmpdir=/tmp</listen>
<policy context="default">
<allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/>
</policy></busconfig>
''')
        with subprocess.Popen(
            ['dbus-daemon', f'--config-file={config}', '--nofork', '--print-address=1'],
            stdout=subprocess.PIPE, text=True,
        ) as bus:
            try:
                address = bus.stdout.readline().strip()
                assert address, 'the private D-Bus did not start'
                check_addon(build, scratch, address)
            finally:
                bus.terminate()


def check_addon(build, scratch, address):
    env = os.environ.copy()
    for key in ('DISPLAY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'FCITX_ADDON_DIRS',
                'XDG_CONFIG_DIRS', 'XDG_DATA_DIRS'):
        env.pop(key, None)
    env.update(HOME=str(scratch), DBUS_SESSION_BUS_ADDRESS=address,
               DBUS_SYSTEM_BUS_ADDRESS=f'unix:path={scratch / "no-system-bus"}',
               XDG_RUNTIME_DIR=str(scratch / 'run'),
               XDG_CONFIG_HOME=str(scratch / 'config'), XDG_DATA_HOME=str(scratch / 'data'),
               XDG_CACHE_HOME=str(scratch / 'cache'), XDG_STATE_HOME=str(scratch / 'state'))
    (scratch / 'run').mkdir(mode=0o700)
    addons = scratch / 'data/fcitx5/addon'
    addons.mkdir(parents=True)
    descriptor = (build / 'gram.conf').read_text()
    library = build / 'libgramaddon'
    (addons / 'gram.conf').write_text('\n'.join(
        f'Library={library}' if line.startswith('Library=') else line
        for line in descriptor.splitlines()
    ) + '\n')
    with (scratch / 'fcitx.log').open('w+') as log, subprocess.Popen(
        ['fcitx5', '--disable',
         'clipboard,notificationitem,superwhisper,wayland,waylandim,xcb,xim,kimpanel'],
        env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
    ) as fcitx:
        try:
            app = connect(address)
            wait_for_owner(app, FCITX)
            wait_for_owner(app, ADDON[0])
            daemon = claim_daemon(address)
            field = Field(app)
            field.send('FocusIn')
            restores_both_paragraphs(daemon, field)
            leaves_other_keys_alone(daemon, field)
            focus_loss_clears_hold(daemon, field, Field(app))
            disconnect_clears_hold(address, daemon, field)
        except Exception:
            log.seek(0)
            print(''.join(log.readlines()[-8:]), file=sys.stderr, end='')
            raise
        finally:
            fcitx.terminate()
    print('PASS: held Ctrl+Z, guarded writes, release, pass-through, focus and disconnect')


if __name__ == '__main__':
    if len(sys.argv) != 2:
        sys.exit('Usage: python3 addon/tests/held-undo.py <add-on build directory>')
    build = Path(sys.argv[1]).resolve()
    if not (build / 'libgramaddon.so').is_file():
        sys.exit(f'Build the fcitx5 add-on first: {build}')
    run(build)
