#!/usr/bin/env python3
"""Real-UI seek-bar drag test on a private Xvnc display and isolated profile.

Usage: real-ui-seek-drag.py APP_EXECUTABLE [--dev] [--shots DIR] [--keep]

Never touches the user's display, input, running Burrata or data dir: it starts its
own Xvnc display, seeds a temp profile with a 3 minute fixture track, launches
APP_EXECUTABLE (AppImage or binary) with BURRATA_MULTI_INSTANCE=1 and the UI bridge on,
drives real X pointer events with xdotool against that private Xvnc display only, and reads
playback_state through burrata-cli --data-dir <temp profile>. Only PIDs it started are
signalled. Exit 0 when every scenario passes.
"""
import argparse, hashlib, json, os, pathlib, re, shutil, signal, sqlite3, subprocess, sys, tempfile, time, uuid

ROOT = pathlib.Path(__file__).resolve().parents[2]
SCHEMA = ROOT / "crates" / "burrata-store" / "src" / "schema.sql"
DURATION = 180.0


def sh(cmd, **kw):
    return subprocess.run([str(c) for c in cmd], capture_output=True, text=True, **kw)


class Rig:
    def __init__(self, app, shots, keep):
        self.app, self.shots, self.keep = app, shots, keep
        self.temp = pathlib.Path(tempfile.mkdtemp(prefix="burrata-seekdrag-"))
        self.home = self.temp / "home"
        self.data = self.home / "appdata" / "org.burrata.discovery"
        self.procs = []
        self.env = {}
        self.display = None

    def start_display(self):
        """Private Xvnc (RFB only on a private unix socket): real XTEST pointer events reach X clients here.
        Weston headless + Xwayland has no pointer seat, so xdotool events never reach the app there."""
        n = 90 + os.getpid() % 900
        log = self.temp / "xvnc.log"
        p = subprocess.Popen(["Xvnc", f":{n}", "-geometry", "1600x1000", "-depth", "24", "-SecurityTypes", "None",
                              "-rfbunixpath", str(self.temp / "vnc.sock"), "-nolisten", "tcp", "-AlwaysShared"],
                             env={"PATH": "/usr/bin:/bin"}, stdin=subprocess.DEVNULL, stdout=log.open("wb"),
                             stderr=subprocess.STDOUT, start_new_session=True)
        self.procs.append(p)
        self.display = f":{n}"
        deadline = time.time() + 15
        while time.time() < deadline:
            if sh(["xdotool", "getdisplaygeometry"], env={"DISPLAY": self.display, "PATH": "/usr/bin:/bin"}).returncode == 0:
                return
            if p.poll() is not None:
                break
            time.sleep(0.2)
        raise SystemExit("private Xvnc did not start:\n" + log.read_text(errors="replace")[-1500:])

    def seed(self):
        (self.home / "tmp").mkdir(parents=True)
        self.data.mkdir(parents=True)
        wav = self.temp / "fixture.wav"
        sh(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", f"sine=frequency=220:sample_rate=22050:duration={DURATION}",
            "-ac", "1", wav], check=True)
        digest = hashlib.sha256(wav.read_bytes()).hexdigest()
        tid, aid = f"local:{digest}", str(uuid.uuid4())
        track = {"id": tid, "provider": "local", "providerId": digest, "sourceUrl": f"local:{digest}",
                 "artist": "Seek Drag", "title": "Fixture Sine", "version": None, "album": "Fixtures",
                 "albumArtist": None, "recordingDate": None, "trackNumber": None, "trackTotal": None,
                 "discNumber": None, "discTotal": None, "remixers": [], "label": None, "genre": None,
                 "normalizedGenre": None, "durationSeconds": DURATION, "bpm": None, "key": None,
                 "releaseDate": None, "artworkUrl": None, "isrc": None, "catalogNumber": None, "rank": None,
                 "previewUrl": None, "favorite": False, "disposition": None, "localPath": str(wav),
                 "localAvailability": "available", "assetId": aid, "provenance": {"synthetic": True}}
        asset = {"id": aid, "recordingId": tid, "path": str(wav), "hash": digest, "sourceCodec": "pcm", "finalCodec": "pcm",
                 "sourceBitrate": None, "finalBitrate": None, "sampleRate": 22050, "channels": 1, "bitDepth": None,
                 "durationSeconds": DURATION, "sizeBytes": wav.stat().st_size, "bitrateOrigin": "format",
                 "processing": "existing-local-file", "track": track}
        con = sqlite3.connect(self.data / "burrata.sqlite")
        con.executescript(SCHEMA.read_text())
        with con:
            con.execute("INSERT INTO works(id,title,artist) VALUES(?,?,?)", (f"work:{tid}", "Fixture Sine", "Seek Drag"))
            con.execute("INSERT INTO recordings(id,work_id,version) VALUES(?,?,?)", (tid, f"work:{tid}", None))
            con.execute("INSERT INTO catalog_listings(id,provider,provider_id,recording_id,source_url,metadata,updated_at) VALUES(?,?,?,?,?,?,?)",
                        (tid, "local", digest, tid, track["sourceUrl"], json.dumps(track), time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())))
            con.execute("INSERT INTO local_assets(id,recording_id,path,hash,payload) VALUES(?,?,?,?,?)", (aid, tid, str(wav), digest, json.dumps(asset)))
        con.close()
        self.track_id = tid

    def start_vite(self):
        """Dev binaries load http://localhost:1420: serve THIS worktree's src from a private vite."""
        if sh(["ss", "-ltn", "sport = :1420"]).stdout.count("\n") > 1:
            raise SystemExit("port 1420 is already in use; refusing to share another worktree's vite")
        log = (self.temp / "vite.log").open("wb")
        p = subprocess.Popen([str(ROOT / "node_modules/.bin/vite"), "--configLoader", "runner", "--host", "127.0.0.1",
                              "--port", "1420", "--strictPort"], cwd=ROOT, env=dict(os.environ, BURRATA_VITE_CACHE_DIR=str(self.temp / "vite-cache")),
                             stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        self.procs.append(p)
        deadline = time.time() + 60
        while time.time() < deadline and sh(["curl", "-s", "-o", "/dev/null", "http://127.0.0.1:1420/"]).returncode:
            time.sleep(0.5)

    def launch(self):
        env = {"PATH": "/usr/bin:/bin", "HOME": str(self.home), "TMPDIR": str(self.home / "tmp"),
               "XDG_DATA_HOME": str(self.data.parent), "XDG_CONFIG_HOME": str(self.home / ".config"),
               "XDG_CACHE_HOME": str(self.home / ".cache"), "BURRATA_APP_DATA": str(self.data),
               "BURRATA_MULTI_INSTANCE": "1", "BURRATA_AUTOMATION_UI_CONTROL": "1",
               "XDG_RUNTIME_DIR": os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}"),
               "GDK_BACKEND": "x11", "DISPLAY": self.display, "LIBGL_ALWAYS_SOFTWARE": "1",
               "WEBKIT_DISABLE_COMPOSITING_MODE": "1", "APPIMAGE_EXTRACT_AND_RUN": "1"}
        for key in ("PULSE_SERVER", "DBUS_SESSION_BUS_ADDRESS"):
            pass
        self.env = env
        out = (self.temp / "app.log").open("wb")
        p = subprocess.Popen(["dbus-run-session", "--", str(self.app)], env=env, stdin=subprocess.DEVNULL,
                             stdout=out, stderr=subprocess.STDOUT, start_new_session=True)
        self.procs.append(p)
        deadline = time.time() + 90
        while time.time() < deadline and not (self.data / "automation.json").exists():
            if p.poll() is not None:
                raise SystemExit("app exited early:\n" + (self.temp / "app.log").read_text(errors="replace")[-2000:])
            time.sleep(0.5)
        time.sleep(4)

    def cli(self, *args):
        r = sh(["burrata-cli", "--data-dir", self.data, "--format", "json", *args], timeout=60)
        try:
            return json.loads(r.stdout)
        except ValueError:
            return {"_raw": r.stdout, "_err": r.stderr}

    def tool(self, name, **args):
        return self.cli("call", name, "--json", json.dumps(args))

    def xdo(self, *args):
        return sh(["xdotool", *args], env={"DISPLAY": self.display, "PATH": "/usr/bin:/bin"})

    def shot(self, name):
        """Capture only the app WebView (capture_main_ui); the private X server needs no screen capture."""
        if not self.shots:
            return
        import base64
        self.shots.mkdir(parents=True, exist_ok=True)
        import http.client
        try:
            ep = json.loads((self.data / "automation.json").read_text())
            port = int(ep["url"].rsplit(":", 1)[1].split("/")[0])
            c = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
            c.request("POST", "/automation/call", body=json.dumps({"name": "capture_main_ui", "arguments": {}}),
                      headers={"Authorization": "Bearer " + ep["token"], "Content-Type": "application/json"})
            res = json.loads(c.getresponse().read(16 * 1024 * 1024))
            data = next(b["data"] for b in res["content"] if b.get("type") == "image")
            (self.shots / f"{name}.png").write_bytes(base64.b64decode(data))
        except Exception as error:  # evidence only
            print("screenshot failed:", type(error).__name__, error)

    def position(self):
        s = self.tool("playback_state")
        found = []
        def walk(o):
            if isinstance(o, dict):
                for k, v in o.items():
                    if k in ("positionSeconds", "position", "positionMs") and isinstance(v, (int, float)):
                        found.append((k, v))
                    else:
                        walk(v)
            elif isinstance(o, list):
                for v in o:
                    walk(v)
        walk(s)
        return found[0][1] if found else None, s

    def stop(self):
        for p in reversed(self.procs):
            try:
                os.killpg(p.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
        for p in self.procs:
            try:
                p.wait(10)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(p.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
        if not self.keep:
            shutil.rmtree(self.temp, ignore_errors=True)


def find_rect(layout):
    """Locate the seek input rect in an inspect_playback_layout reply."""
    best = []
    def walk(o, path=""):
        if isinstance(o, dict):
            if all(k in o for k in ("x", "y", "width", "height")) or all(k in o for k in ("left", "top", "width", "height")):
                best.append((path, o))
            for k, v in o.items():
                walk(v, path + "/" + k)
        elif isinstance(o, list):
            for i, v in enumerate(o):
                walk(v, f"{path}[{i}]")
    walk(layout)
    return best


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("app")
    ap.add_argument("--shots", type=pathlib.Path)
    ap.add_argument("--keep", action="store_true")
    ap.add_argument("--dev", action="store_true", help="APP is a debug binary: serve this worktree's frontend via vite on :1420")
    ap.add_argument("--dump-layout", action="store_true")
    a = ap.parse_args()
    rig = Rig(pathlib.Path(a.app).resolve(), a.shots, a.keep)
    results = []
    try:
        rig.start_display()
        rig.seed()
        if a.dev:
            rig.start_vite()
        rig.launch()
        print("display", rig.display, "profile", rig.temp)
        for _ in range(60):
            layout = rig.tool("inspect_playback_layout")
            if "elements" in layout:
                break
            time.sleep(1)
        time.sleep(3)
        print("play:", json.dumps(rig.tool("play_tracks", trackIds=[rig.track_id]))[:300])
        rig.tool("set_volume", volume=0)
        time.sleep(3)
        rig.tool("pause_playback")
        time.sleep(1)
        pos, state = rig.position()
        pos, state = rig.position()
        print("position key sample:", pos, sorted(k for k in state if "os" in k.lower() or "dur" in k.lower() or "status" in k.lower()))
        layout = rig.tool("inspect_playback_layout")
        scrub = next(e for e in layout["elements"] if e.get("role") == "scrubber")
        geo = rig.xdo("search", "--onlyvisible", "--name", "Burrata")
        wid = geo.stdout.split()[-1] if geo.stdout.split() else None
        off = (0, 0)
        if wid:
            g = rig.xdo("getwindowgeometry", "--shell", wid).stdout
            kv = dict(l.split("=") for l in g.split() if "=" in l)
            off = (int(kv.get("X", 0)), int(kv.get("Y", 0)))
        print("window offset", off, "scrubber", scrub)
        # The scrubber container also holds the time labels (about 42px each side); the range input is the rest.
        x0 = off[0] + scrub["x"] + 42; w = scrub["width"] - 84; y = off[1] + scrub["y"] + scrub["height"] / 2
        # First-run onboarding modal covers the player: dismiss it with a real click on "Skip for now".
        rig.xdo("mousemove", str(off[0] + 657), str(off[1] + 351)); time.sleep(0.3); rig.xdo("click", "1"); time.sleep(1)
        rig.shot("before")

        def settle(before, limit=4.0):
            """Poll until the reported position moves away from `before` (or the limit passes)."""
            end = time.time() + limit
            value = rig.position()[0]
            while time.time() < end and value is not None and before is not None and abs(value - before) < 1:
                time.sleep(0.25)
                value = rig.position()[0]
            time.sleep(0.5)
            return rig.position()[0]

        def at(frac):
            return int(x0 + w * frac)

        def drag(frac_from, frac_to, steps=12, release_y=None):
            rig.xdo("mousemove", str(at(frac_from)), str(int(y)))
            time.sleep(0.2)
            rig.xdo("mousedown", "1")
            time.sleep(0.15)
            for i in range(1, steps + 1):
                f = frac_from + (frac_to - frac_from) * i / steps
                rig.xdo("mousemove", str(at(f)), str(int(release_y if release_y is not None and i == steps else y)))
                time.sleep(0.05)
            mid, _ = rig.position()
            rig.shot("mid-drag")
            time.sleep(0.6)
            mid2, _ = rig.position()
            rig.xdo("mouseup", "1")
            after = settle(mid2)
            return mid, mid2, after

        def scenario(name, fn, expect_frac):
            rig.tool("seek_playback", position=5)
            rig.tool("pause_playback")
            time.sleep(0.8)
            before, _ = rig.position()
            rec = fn()
            ok = rec[-1] is not None and abs(rec[-1] - expect_frac * DURATION) < DURATION * 0.04
            print(f"{name}: before={before} observed={rec} expected~{expect_frac*DURATION:.1f} -> {'PASS' if ok else 'FAIL'}")
            results.append(ok)

        def click():
            rig.xdo("mousemove", str(at(0.5)), str(int(y)))
            time.sleep(0.2)
            before = rig.position()[0]
            rig.xdo("click", "1")
            return (settle(before),)
        scenario("click-50%", click, 0.5)
        scenario("drag-10%->75%", lambda: drag(0.10, 0.75), 0.75)
        scenario("drag-from-thumb-5s->60%", lambda: drag(5 / DURATION, 0.60), 0.60)
        scenario("drag-release-outside-bar", lambda: drag(0.3, 0.8, release_y=y - 150), 0.8)
        def drag_while_playing():
            rig.tool("resume_playback")
            time.sleep(1.5)
            out = drag(0.10, 0.75)
            rig.tool("pause_playback")
            return out
        scenario("drag-10%->75%-while-playing", drag_while_playing, 0.75)
        rig.shot("after")
        print("OVERALL", "PASS" if all(results) else "FAIL")
        sys.exit(0 if all(results) else 1)
    finally:
        rig.stop()


if __name__ == "__main__":
    main()
