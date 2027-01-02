#!/usr/bin/env python3
"""Measure the one-program app against window plus separate player, on a packaged Linux build.

Everything runs in one bubblewrap sandbox: its own HOME and XDG directories, no network but its
own loopback, its own process list, a headless compositor and a silent audio sink. The owner's
profile and running app cannot be reached from inside.

    split_measure.py --app Burrata.AppImage --out DIR          # or an extracted AppDir
    split_measure.py --selftest --out DIR                      # the sandbox alone, no build

Per mode (single, split): start to painted list, memory of window and player separately, idle
processor use over 60 s, both again with the window closed while music plays, and reopen time.
Software rendering: compare the two modes with each other, not with a desktop.
"""
from pathlib import Path
import argparse
import json
import os
import shutil
import signal
import sqlite3
import statistics
import subprocess
import sys
import time
import urllib.request
import wave

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
MARK = 'BURRATA_MEASURE_APP'
APP_ID = 'org.burrata.discovery'
# The part of the 1365x840 output that shows the list and nothing that moves while playing.
LIST = (230, 90, 1340, 660)


def sandbox(args):
    """Run this script again inside bubblewrap."""
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    command = ['bwrap', '--unshare-all', '--die-with-parent', '--new-session', '--clearenv',
               '--ro-bind', '/usr', '/usr', '--ro-bind', '/etc', '/etc',
               '--symlink', 'usr/bin', '/bin', '--symlink', 'usr/lib', '/lib',
               '--symlink', 'usr/lib', '/lib64', '--symlink', 'usr/bin', '/sbin',
               '--ro-bind', '/sys', '/sys', '--proc', '/proc', '--dev', '/dev',
               '--tmpfs', '/tmp', '--tmpfs', '/run', '--tmpfs', '/var',
               '--ro-bind', str(ROOT), '/repo', '--bind', str(out), '/work']
    if args.app:
        command += ['--ro-bind', str(args.app.resolve()), '/build' if args.app.is_dir() else '/build.AppImage']
    inside = ['dbus-run-session', '--', 'python3', '-B', '/repo/scripts/performance/split_measure.py',
              '--inside', '--out', '/work', '--runs', str(args.runs), '--tracks', str(args.tracks),
              '--idle', str(args.idle)]
    if args.app:
        inside += ['--app', '/build' if args.app.is_dir() else '/build.AppImage']
    if args.selftest:
        inside.append('--selftest')
    command += ['--setenv', 'PATH', '/usr/bin', '--setenv', 'LANG', 'C.UTF-8'] + inside
    return subprocess.run(command).returncode


def wait_for(what, check, seconds=60, every=0.02):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = check()
        if value:
            return value
        time.sleep(every)
    raise SystemExit(f'timed out: {what}')


class Desktop:
    """The compositor and the silent sound system."""

    def __init__(self):
        self.runtime = Path('/run/measure')
        self.runtime.mkdir(mode=0o700)
        config = Path('/tmp/sway.conf')
        config.write_text('output * resolution 1365x840\ndefault_border none\nfocus_follows_mouse no\n')
        self.env = {'PATH': '/usr/bin', 'LANG': 'C.UTF-8', 'XDG_RUNTIME_DIR': str(self.runtime),
                    'HOME': '/tmp', 'DBUS_SESSION_BUS_ADDRESS': os.environ['DBUS_SESSION_BUS_ADDRESS']}
        sway_env = dict(self.env, WLR_BACKENDS='headless', WLR_RENDERER='pixman',
                        WLR_LIBINPUT_NO_DEVICES='1')
        self.children = [self._start(['sway', '-c', str(config)], sway_env, 'sway')]
        display = wait_for('compositor', lambda: sorted(p.name for p in self.runtime.glob('wayland-*')
                                                          if p.is_socket()))[0]
        self.env['WAYLAND_DISPLAY'] = display
        self.env['SWAYSOCK'] = str(wait_for('sway socket', lambda: list(self.runtime.glob('sway-ipc.*')))[0])
        self.children.append(self._start(['pipewire'], self.env, 'pipewire'))
        wait_for('pipewire', lambda: (self.runtime / 'pipewire-0').exists())
        self.children.append(self._start(['wireplumber'], self.env, 'wireplumber'))
        self.children.append(self._start(['pipewire-pulse'], self.env, 'pipewire-pulse'))
        wait_for('pulse', lambda: (self.runtime / 'pulse/native').exists())
        subprocess.run(['pw-cli', 'create-node', 'adapter',
                        '{ factory.name=support.null-audio-sink node.name=silent media.class=Audio/Sink '
                        'object.linger=true audio.position=[FL FR] priority.session=2000 }'],
                       env=self.env, check=True, stdout=subprocess.DEVNULL)

    def _start(self, command, env, name):
        log = open(f'/work/{name}.log', 'w')
        return subprocess.Popen(command, env=env, stdout=log, stderr=log)

    def frame(self):
        """The list region as raw rows."""
        data = subprocess.run(['grim', '-t', 'ppm', '-'], env=self.env, check=True,
                              stdout=subprocess.PIPE).stdout
        _, size, _, pixels = data.split(b'\n', 3)
        width = int(size.split()[0])
        left, top, right, bottom = LIST
        return b''.join(pixels[(y * width + left) * 3:(y * width + right) * 3]
                        for y in range(top, bottom, 3))

    def screenshot(self, path):
        subprocess.run(['grim', str(path)], env=self.env, check=True)

    def close_window(self):
        subprocess.run(['swaymsg', '-q', '[app_id=".*"]', 'kill'], env=self.env, check=False)

    def stop(self):
        for child in reversed(self.children):
            child.terminate()


def alike(a, b):
    """Nearly the same picture: a caret or a highlighted row may differ."""
    step = 97
    pairs = list(zip(a[::step], b[::step]))
    return sum(abs(x - y) > 12 for x, y in pairs) <= len(pairs) * 0.02


def app_processes():
    found = {}
    for entry in Path('/proc').iterdir():
        if not entry.name.isdigit():
            continue
        try:
            if (MARK + '=1').encode() not in (entry / 'environ').read_bytes().split(b'\0'):
                continue
            stat = (entry / 'stat').read_text().rsplit(') ', 1)[1].split()
            found[int(entry.name)] = {
                'parent': int(stat[1]), 'ticks': int(stat[11]) + int(stat[12]),
                'argv': (entry / 'cmdline').read_bytes().split(b'\0'),
                'name': (entry / 'comm').read_text().strip(),
            }
        except (OSError, IndexError):
            continue
    return found


def side(pid, processes):
    """`player` for the player and all it started, else `window` (or the one program)."""
    while pid in processes:
        if b'--player' in processes[pid]['argv']:
            return 'player'
        pid = processes[pid]['parent']
    return 'window'


def pss(pid):
    try:
        for line in Path(f'/proc/{pid}/smaps_rollup').read_text().splitlines():
            if line.startswith('Pss:'):
                return int(line.split()[1]) / 1024
    except OSError:
        pass
    return 0.0


def memory():
    processes = app_processes()
    sides, names = {'window': 0.0, 'player': 0.0}, {}
    for pid, process in processes.items():
        mib = pss(pid)
        key = side(pid, processes)
        sides[key] += mib
        names[f"{key}:{process['name']}"] = round(names.get(f"{key}:{process['name']}", 0) + mib, 1)
    return {'mib': {k: round(v, 1) for k, v in sides.items()} | {'total': round(sum(sides.values()), 1)},
            'processes': names}


def processor(seconds):
    """Percent of one core, by side, over `seconds`."""
    before = app_processes()
    time.sleep(seconds)
    after = app_processes()
    used = {'window': 0, 'player': 0}
    for pid, process in after.items():
        used[side(pid, after)] += process['ticks'] - before.get(pid, {'ticks': 0})['ticks']
    hertz = os.sysconf('SC_CLK_TCK')
    result = {k: round(v / hertz / seconds * 100, 2) for k, v in used.items()}
    return result | {'total': round(sum(result.values()), 2)}


class Mode:
    def __init__(self, desktop, app, name, tracks):
        self.desktop, self.app, self.name = desktop, app, name
        self.base = Path('/work') / name
        shutil.rmtree(self.base, ignore_errors=True)
        seed_library(self.base, tracks)
        self.data = self.base / 'data' / APP_ID
        self.env = dict(desktop.env, HOME=str(self.base / 'home'), GDK_BACKEND='wayland',
                        XDG_DATA_HOME=str(self.base / 'data'), XDG_CONFIG_HOME=str(self.base / 'config'),
                        XDG_CACHE_HOME=str(self.base / 'cache'), XDG_STATE_HOME=str(self.base / 'state'),
                        LIBGL_ALWAYS_SOFTWARE='1', WEBKIT_DISABLE_DMABUF_RENDERER='1',
                        # Already inside a sandbox; WebKit's own cannot nest in it.
                        WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS='1', APPDIR=str(app), **{MARK: '1'})
        if name == 'split':
            self.env['BURRATA_SEPARATE_PLAYER'] = '1'
        (self.base / 'home').mkdir(exist_ok=True)

    def launch(self):
        log = open(self.base / 'app.log', 'a')
        started = time.monotonic()
        subprocess.Popen([str(self.app / 'AppRun')], env=self.env, stdout=log, stderr=log,
                         start_new_session=True)
        return started

    def call(self, tool, arguments=None):
        """One owner call, or None while nothing answers."""
        try:
            record = json.loads((self.data / 'automation.json').read_text())
            base = record['url'].removesuffix('/automation')
            path, token = (('/v1/window/call', record['windowToken']) if self.name == 'split'
                           else ('/v1/call', record['token']))
            request = urllib.request.Request(
                base + path, json.dumps({'name': tool, 'arguments': arguments or {}}).encode(),
                {'Authorization': f'Bearer {token}', 'Content-Type': 'application/json'})
            with urllib.request.urlopen(request, timeout=5) as reply:
                return json.load(reply)['structuredContent']
        except (OSError, ValueError, KeyError):
            return None

    def timings(self):
        status = self.call('get_automation_status') or {}
        timings = (status.get('result') or {}).get('startupTimings') or {}
        return timings if 'library.firstPage' in timings else None

    def cold_start(self):
        started = self.launch()
        timings = wait_for(f'{self.name}: the page reports its list', self.timings, 120)
        return (time.monotonic() - started) * 1000, timings

    def quit(self):
        for sent in (signal.SIGTERM, signal.SIGKILL):
            for pid in app_processes():
                try:
                    os.kill(pid, sent)
                except ProcessLookupError:
                    pass
            end = time.monotonic() + 10
            while app_processes() and time.monotonic() < end:
                time.sleep(0.1)
        (self.data / 'automation.json').unlink(missing_ok=True)

    def measure(self, runs, idle):
        self.cold_start()  # The first start of a profile does work that later ones do not.
        time.sleep(5)
        self.quit()
        starts = []
        for _ in range(runs):
            milliseconds, timings = self.cold_start()
            starts.append({'ms': round(milliseconds), 'page': timings})
            time.sleep(5)
            self.quit()
        self.cold_start()
        time.sleep(15)
        reference = self.desktop.frame()
        self.desktop.screenshot(self.base / 'open.png')
        result = {'startToPaintedList': {'medianMs': statistics.median(s['ms'] for s in starts),
                                         'runs': starts},
                  'open': memory() | {'idleCpuPercent': processor(idle)}}
        played = self.call('play_tracks', {'trackIds': ['fixture:matrix-000001']})
        time.sleep(8)
        state = (self.call('get_playback_snapshot') or {}).get('result') or {}
        result['playing'] = {'asked': played is not None, 'status': state.get('status')}
        self.desktop.close_window()
        time.sleep(15)
        self.desktop.screenshot(self.base / 'closed.png')
        result['closed'] = memory() | {'idleCpuPercent': processor(idle)}
        started = self.launch()
        wait_for(f'{self.name}: the list is painted again',
                 lambda: alike(self.desktop.frame(), reference), 60, 0.01)
        result['reopenMs'] = round((time.monotonic() - started) * 1000)
        self.desktop.screenshot(self.base / 'reopened.png')
        self.quit()
        return result


def seed_library(profile, tracks):
    """The synthetic library of the paging benchmark, one track long enough to keep playing."""
    sys.path.insert(0, str(HERE))
    import library_page_matrix as matrix
    matrix.seed(profile, tracks, 'asset-backed', 'configured-root')
    song = profile / 'fixture/Music/asset-000001.wav'
    song.unlink()  # A hard link shared with every other track.
    with wave.open(str(song), 'wb') as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(8000)
        out.writeframes(bytes(2 * 8000 * 900))
    database = sqlite3.connect(profile / 'data' / APP_ID / 'burrata.sqlite')
    with database:
        value = json.loads(database.execute("SELECT value FROM settings WHERE key='application'").fetchone()[0])
        value['keepPlayingWhenClosed'] = True
        database.execute("UPDATE settings SET value=? WHERE key='application'", (json.dumps(value),))
    database.close()


def inside(args):
    desktop = Desktop()
    try:
        if args.selftest:
            seed_library(Path('/work/selftest'), 50)
            desktop.screenshot(Path('/work/selftest.png'))
            assert alike(desktop.frame(), desktop.frame())
            home = [p.name for p in Path('/home').iterdir()] if Path('/home').exists() else []
            assert not home, home
            print('SELFTEST OK: sandbox, compositor, silent sink, library, screenshots')
            return 0
        app = args.app
        if app.is_file():
            # The AppImage runtime unpacks itself; the app is not started by this.
            subprocess.run([str(app), '--appimage-extract'], cwd='/tmp', check=True,
                           stdout=subprocess.DEVNULL)
            app = Path('/tmp/squashfs-root')
        report = {}
        for name in ('single', 'split'):
            mode = Mode(desktop, app, name, args.tracks)
            try:
                report[name] = mode.measure(args.runs, args.idle)
            finally:
                mode.quit()
            Path('/work/measure.json').write_text(json.dumps(report, indent=2))
        print(json.dumps(report, indent=2))
        return 0
    finally:
        desktop.stop()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--app', type=Path)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--runs', type=int, default=5)
    parser.add_argument('--tracks', type=int, default=5000)
    parser.add_argument('--idle', type=int, default=60)
    parser.add_argument('--selftest', action='store_true')
    parser.add_argument('--inside', action='store_true', help=argparse.SUPPRESS)
    args = parser.parse_args()
    if not args.selftest and not args.app:
        parser.error('--app or --selftest')
    return inside(args) if args.inside else sandbox(args)


if __name__ == '__main__':
    sys.exit(main())
