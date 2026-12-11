#!/usr/bin/env python3
"""Real-UI qualification of desktop remote mode (U5) and daemon speakers output (U6).

Usage: real-ui-remote-check.py APP_APPIMAGE [--daemon-dir TARGET_DIR] [--shots DIR] [--keep] [--hold]

Everything runs in a private sandbox and never touches the user's Burrata, data dir, keyring,
display or audio volume:
  * a private Xvnc display (xdotool is only ever pointed at it),
  * an isolated profile (own HOME/XDG dirs, BURRATA_MULTI_INSTANCE=1, UI control on),
  * a private D-Bus session bus with scripts/dev/fake-secret-service.py as its secret service, so the
    remote token never reaches a real keyring,
  * a loopback burrata-daemon on a temp data dir seeded with 3 silent tracks,
  * a throwaway PulseAudio/PipeWire null sink (module unloaded at the end) as the output of both the app
    and the daemon, plus a private XDG_RUNTIME_DIR.
Only PIDs/modules this script started are signalled or unloaded. Exit 0 when every check passes.
"""
import argparse, base64, http.client, json, os, pathlib, re, shutil, signal, subprocess, sys, tempfile, time

ROOT = pathlib.Path(__file__).resolve().parents[2]
TRACKS = [  # (file stem, artist, title, seconds)
    ("rq-one", "Remote Quartet", "First Silence", 90),
    ("rq-two", "Remote Quartet", "Second Silence", 90),
    ("rq-three", "Other Ensemble", "Third Silence", 90),
]
BASE_ENV = {"PATH": "/usr/bin:/bin:/usr/local/bin"}


def sh(cmd, **kw):
    return subprocess.run([str(c) for c in cmd], capture_output=True, text=True, **kw)


class Rig:
    def __init__(self, app, target, shots, keep):
        self.app, self.target, self.shots, self.keep = app, pathlib.Path(target), shots, keep
        self.temp = pathlib.Path(tempfile.mkdtemp(prefix="burrata-remote-"))
        self.home = self.temp / "home"
        self.data = self.home / "appdata" / "org.burrata.discovery"
        self.run = self.temp / "run"
        self.procs, self.modules = [], []
        self.display = self.bus = self.sink = None
        self.daemon_dir = self.temp / "daemon"
        self.off = (0, 0)
        self.daemon_proc = None
        self.listen = "172.17.0.1:18792"
        self.results = []

    # ---- sandbox -----------------------------------------------------------------------------
    def start_display(self):
        n = 90 + os.getpid() % 900
        log = self.temp / "xvnc.log"
        p = subprocess.Popen(["Xvnc", f":{n}", "-geometry", "1600x1000", "-depth", "24", "-SecurityTypes", "None",
                              "-rfbunixpath", str(self.temp / "vnc.sock"), "-nolisten", "tcp", "-AlwaysShared"],
                             env=BASE_ENV, stdin=subprocess.DEVNULL, stdout=log.open("wb"), stderr=subprocess.STDOUT,
                             start_new_session=True)
        self.procs.append(p)
        self.display = f":{n}"
        deadline = time.time() + 15
        while time.time() < deadline:
            if sh(["xdotool", "getdisplaygeometry"], env={"DISPLAY": self.display, **BASE_ENV}).returncode == 0:
                return
            time.sleep(0.2)
        raise SystemExit("private Xvnc did not start")

    def start_bus(self):
        """Private session bus + in-memory secret service (never the user's keyring)."""
        self.run.mkdir(parents=True, mode=0o700)
        addr = f"unix:path={self.temp}/bus"
        p = subprocess.Popen(["dbus-daemon", "--session", "--nofork", f"--address={addr}"], env=BASE_ENV,
                             stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT, start_new_session=True)
        self.procs.append(p)
        self.bus = addr
        for _ in range(50):
            if (self.temp / "bus").exists():
                break
            time.sleep(0.1)
        log = (self.temp / "secrets.log").open("wb")
        s = subprocess.Popen([sys.executable, str(ROOT / "scripts/dev/fake-secret-service.py")],
                             env={**BASE_ENV, "DBUS_SESSION_BUS_ADDRESS": addr}, stdin=subprocess.DEVNULL, stdout=log,
                             stderr=subprocess.STDOUT, start_new_session=True)
        self.procs.append(s)
        time.sleep(1.5)

    def start_sink(self):
        """Null sink so nothing is audible; only the module we load is unloaded afterwards."""
        r = sh(["pactl", "load-module", "module-null-sink", f"sink_name=burrata_remote_qual_{os.getpid()}",
                "sink_properties=device.description=BurrataRemoteQual"])
        if r.returncode == 0 and r.stdout.strip().isdigit():
            self.modules.append(r.stdout.strip())
            self.sink = f"burrata_remote_qual_{os.getpid()}"
        else:
            print("null sink unavailable (tracks are silent anyway):", r.stderr.strip())

    def audio_env(self):
        # The audio server's sockets live in the user's runtime dir; the bus (and so the keyring) stays private.
        env = {"XDG_RUNTIME_DIR": os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")}
        if self.sink:
            env["PULSE_SINK"] = self.sink
            env["PIPEWIRE_NODE"] = self.sink
        return env

    # ---- daemon ------------------------------------------------------------------------------
    def seed_daemon(self):
        media = self.temp / "media"
        media.mkdir()
        specs = []
        for stem, artist, title, secs in TRACKS:
            path = media / f"{stem}.flac"
            sh(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", f"anullsrc=r=44100:cl=mono", "-t", secs, "-c:a", "flac", path], check=True)
            specs.append(f"{path}:flac:{artist}:{title}:{secs}")
        seed = self.target / "debug/examples/seed_local_tracks"
        r = sh([seed, self.daemon_dir, *specs], env=BASE_ENV)
        if r.returncode:
            raise SystemExit("seed failed: " + r.stderr[-800:])

    def start_daemon(self, speakers):
        self.stop_daemon()
        # HTTPS (pinned, self-signed) needs a non-loopback listen address. docker0 (172.17.0.1) is only reachable
        # from this machine and its containers, so the user's LAN never sees the test daemon.
        args = [self.target / "debug/burrata-daemon", "--data-dir", self.daemon_dir, "--listen", self.listen, "--allow-network"]
        if not speakers:
            args.append("--no-speakers")
        log = (self.temp / f"daemon-{'spk' if speakers else 'nospk'}.log").open("wb")
        self.daemon_proc = subprocess.Popen([str(a) for a in args], env={**BASE_ENV, **self.audio_env()},
                                           stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        self.procs.append(self.daemon_proc)
        end = time.time() + 40
        while time.time() < end and not (self.daemon_dir / "automation.json").exists():
            time.sleep(0.3)
        time.sleep(1.5)

    def stop_daemon(self):
        if self.daemon_proc and self.daemon_proc.poll() is None:
            os.killpg(self.daemon_proc.pid, signal.SIGTERM)
            try:
                self.daemon_proc.wait(10)
            except subprocess.TimeoutExpired:
                os.killpg(self.daemon_proc.pid, signal.SIGKILL)
        for f in ("automation.json",):
            (self.daemon_dir / f).unlink(missing_ok=True)

    def pair_output(self):
        r = sh([self.target / "debug/burrata-daemon", "--data-dir", self.daemon_dir, "pair"], env=BASE_ENV, timeout=60)
        return r.stdout + r.stderr

    def daemon_cli(self, *args):
        r = sh(["burrata-cli", "--data-dir", self.daemon_dir, "--format", "json", *args], timeout=60)
        try:
            return json.loads(r.stdout)
        except ValueError:
            return {"_raw": r.stdout, "_err": r.stderr}

    def daemon_tool(self, name, **args):
        return self.daemon_cli("call", name, "--json", json.dumps(args))

    # ---- app ---------------------------------------------------------------------------------
    def launch_app(self):
        (self.home / "tmp").mkdir(parents=True, exist_ok=True)
        self.data.mkdir(parents=True, exist_ok=True)
        env = {**BASE_ENV, "HOME": str(self.home), "TMPDIR": str(self.home / "tmp"),
               "XDG_DATA_HOME": str(self.data.parent), "XDG_CONFIG_HOME": str(self.home / ".config"),
               "XDG_CACHE_HOME": str(self.home / ".cache"), "BURRATA_APP_DATA": str(self.data),
               "BURRATA_MULTI_INSTANCE": "1", "BURRATA_AUTOMATION_UI_CONTROL": "1",
               "DBUS_SESSION_BUS_ADDRESS": self.bus,
               "GDK_BACKEND": "x11", "DISPLAY": self.display, "LIBGL_ALWAYS_SOFTWARE": "1",
               "WEBKIT_DISABLE_COMPOSITING_MODE": "1", "APPIMAGE_EXTRACT_AND_RUN": "1", **self.audio_env()}
        out = (self.temp / "app.log").open("ab")
        p = subprocess.Popen([str(self.app)], env=env, stdin=subprocess.DEVNULL, stdout=out, stderr=subprocess.STDOUT,
                             start_new_session=True)
        self.procs.append(p)
        self.app_proc = p
        end = time.time() + 120
        while time.time() < end and not (self.data / "automation.json").exists():
            if p.poll() is not None:
                raise SystemExit("app exited early:\n" + (self.temp / "app.log").read_text(errors="replace")[-2000:])
            time.sleep(0.5)
        time.sleep(5)
        g = self.xdo("search", "--onlyvisible", "--name", "Burrata").stdout.split()
        if g:
            kv = dict(l.split("=") for l in self.xdo("getwindowgeometry", "--shell", g[-1]).stdout.split() if "=" in l)
            self.off = (int(kv.get("X", 0)), int(kv.get("Y", 0)))

    def app_cli(self, *args):
        r = sh(["burrata-cli", "--data-dir", self.data, "--format", "json", *args], timeout=90)
        try:
            return json.loads(r.stdout)
        except ValueError:
            return {"_raw": r.stdout, "_err": r.stderr}

    def app_tool(self, name, **args):
        return self.app_cli("call", name, "--json", json.dumps(args))

    def xdo(self, *args):
        return sh(["xdotool", *args], env={"DISPLAY": self.display, **BASE_ENV})

    def click(self, x, y, button="1"):
        """Real pointer click at WebView coordinates (x, y)."""
        self.xdo("mousemove", str(int(self.off[0] + x)), str(int(self.off[1] + y)))
        time.sleep(0.2)
        self.xdo("click", button)
        time.sleep(0.5)

    def type(self, text):
        self.xdo("type", "--delay", "35", "--", text)
        time.sleep(0.4)

    def key(self, *keys):
        self.xdo("key", *keys)
        time.sleep(0.4)

    def shot(self, name):
        if not self.shots:
            return None
        self.shots.mkdir(parents=True, exist_ok=True)
        try:
            ep = json.loads((self.data / "automation.json").read_text())
            port = int(ep["url"].rsplit(":", 1)[1].split("/")[0])
            c = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
            c.request("POST", "/automation/call", body=json.dumps({"name": "capture_main_ui", "arguments": {}}),
                      headers={"Authorization": "Bearer " + ep["token"], "Content-Type": "application/json"})
            res = json.loads(c.getresponse().read(16 * 1024 * 1024))
            data = next(b["data"] for b in res["content"] if b.get("type") == "image")
            path = self.shots / f"{name}.png"
            path.write_bytes(base64.b64decode(data))
            return path
        except Exception as error:  # evidence only
            print("screenshot failed:", type(error).__name__, error)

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
        for m in self.modules:
            sh(["pactl", "unload-module", m])
        if not self.keep:
            shutil.rmtree(self.temp, ignore_errors=True)

    def check(self, name, ok, detail=""):
        self.results.append((name, bool(ok), detail))
        print(f"{'PASS' if ok else 'FAIL'}  {name}: {detail}", flush=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("app")
    ap.add_argument("--target", default=str(ROOT / "target"), help="cargo target dir holding debug/burrata-daemon and the seed example")
    ap.add_argument("--shots", type=pathlib.Path)
    ap.add_argument("--keep", action="store_true")
    ap.add_argument("--hold", action="store_true", help="set everything up, print the sandbox, wait for SIGTERM")
    a = ap.parse_args()
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))  # still run the cleanup below
    rig = Rig(pathlib.Path(a.app).resolve(), a.target, a.shots, a.keep)
    try:
        rig.start_display()
        rig.start_bus()
        rig.start_sink()
        rig.seed_daemon()
        rig.start_daemon(speakers=True)
        rig.launch_app()
        print("display", rig.display, "temp", rig.temp, "bus", rig.bus, "sink", rig.sink, flush=True)
        if a.hold:
            signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
            while True:
                time.sleep(1)
        run_checks(rig)
    finally:
        rig.stop()
    ok = rig.results and all(r[1] for r in rig.results)
    print("OVERALL", "PASS" if ok else "FAIL")
    sys.exit(0 if ok else 1)


# ---- UI helpers: the installed AppImage has no DOM probe, so elements are found by OCR of the capture ----
def ocr_words(path):
    """[(text, cx, cy)] of words on a screenshot (coordinates in WebView pixels)."""
    from PIL import Image
    big = pathlib.Path(str(path) + ".x2.png")
    img = Image.open(path)
    img.resize((img.width * 2, img.height * 2)).save(big)
    out = sh(["tesseract", big, "-", "--psm", "11", "tsv"]).stdout
    big.unlink(missing_ok=True)
    words = []
    for line in out.splitlines()[1:]:
        f = line.split("\t")
        if len(f) == 12 and f[11].strip() and float(f[10]) > 30:
            x, y, w, h = (int(v) / 2 for v in f[6:10])
            words.append((f[11].strip(), x + w / 2, y + h / 2))
    return words


def ocr_text(path, box=None, psm="6"):
    from PIL import Image
    img = Image.open(path)
    if box:
        img = img.crop(box)
    tmp = pathlib.Path(str(path) + ".c.png")
    img.resize((img.width * 3, img.height * 3)).save(tmp)
    out = sh(["tesseract", tmp, "-", "--psm", psm]).stdout
    tmp.unlink(missing_ok=True)
    return out


class Ui:
    def __init__(self, rig):
        self.rig = rig
        self.n = 0

    def snap(self, label):
        self.n += 1
        path = self.rig.shot(f"{self.n:02d}-{label}") or self.rig.shots and (self.rig.shots / f"{self.n:02d}-{label}.png")
        return path

    def screen(self, label="scratch"):
        """Screenshot (kept only when --shots is given) and its OCR words."""
        if not self.rig.shots:
            self.rig.shots = self.rig.temp / "shots"
        path = self.snap(label)
        return path, ocr_words(path)

    def find(self, words, text, nth=0, y_min=0):
        """The `nth` occurrence of a word or a short phrase on one line; returns (text, cx, cy)."""
        want = text.lower().split()
        norm = [w[0].lower().strip(":.,\u2019'\"") for w in words]
        hits = []
        for i in range(len(words) - len(want) + 1):
            if all(norm[i + k] == want[k].strip("'") for k in range(len(want))):
                seg = words[i:i + len(want)]
                if max(w[2] for w in seg) - min(w[2] for w in seg) < 8 and seg[0][2] >= y_min:
                    hits.append((text, (seg[0][1] + seg[-1][1]) / 2, seg[0][2]))
        return hits[nth] if len(hits) > nth else None

    def click_text(self, text, label=None, nth=0, dy=0, retries=3, y_min=0):
        """Real click on the first on-screen occurrence of `text` (a single OCR word)."""
        for _ in range(retries):
            path, words = self.screen(label or f"before-click-{text}")
            hit = self.find(words, text, nth, y_min)
            if hit:
                self.rig.click(hit[1], hit[2] + dy)
                return True
            time.sleep(1.5)
        return False

    def has_text(self, *needles, label="look", box=None):
        path, words = self.screen(label)
        if box:
            words = [w for w in words if box[0] <= w[1] <= box[2] and box[1] <= w[2] <= box[3]]
        text = " ".join(w[0] for w in words).lower()
        return all(n.lower() in text for n in needles), text

    def player_time(self):
        path, _ = self.screen("player-time")
        raw = ocr_text(path, (0, 860, 120, 900), psm="7").strip()
        m = re.search(r"(\d+):(\d\d)", raw)
        return int(m.group(1)) * 60 + int(m.group(2)) if m else None


def settings_playback(ui):
    rig = ui.rig
    rig.click(139, 39)  # gear in the sidebar header
    time.sleep(1.5)
    rig.click(343, 169)  # Playback tab (hosts "Connect to a Burrata server")
    time.sleep(1.5)


def type_into_pairing_box(rig, text):
    rig.click(525, 366)
    rig.key("ctrl+a", "BackSpace")
    rig.type(text)


def pairing_link(rig):
    out = rig.pair_output()
    m = re.search(r"^(burrata://pair\?\S+)$", out, re.M)
    if not m:
        raise SystemExit("burrata-daemon pair printed no app link:\n" + out[-800:])
    return m.group(1), out


def profile(rig):
    try:
        return json.loads((rig.data / "remote-server.json").read_text())
    except (OSError, ValueError):
        return None


def sink_input_on_null_sink(rig):
    out = sh(["pactl", "list", "sink-inputs"]).stdout
    return "alsa_playback.burrata" in out or "burrata" in out.lower()


def run_checks(rig):
    ui = Ui(rig)
    daemon_fp = sh([rig.target / "debug/burrata-daemon", "--data-dir", rig.daemon_dir, "fingerprint"], env=BASE_ENV).stdout.split()[-1]
    # First-run onboarding modal: real click on "Skip for now".
    rig.click(657, 351)  # "Skip for now" on the first-run onboarding modal
    time.sleep(1)

    # (0) server started with --no-speakers: the app hides the selector and says why (checked after pairing, below).
    rig.start_daemon(speakers=False)
    # (6) a pairing link with the wrong fingerprint must be refused, and must not burn the code
    link, _ = pairing_link(rig)
    bad = re.sub(r"(fp=SHA256(?:%3A[0-9A-F]{2}){31}%3A)([0-9A-F])", lambda m: m.group(1) + ("0" if m.group(2) != "0" else "1"), link)
    assert bad != link
    settings_playback(ui)
    type_into_pairing_box(rig, bad)
    rig.click(276, 590)  # Check
    time.sleep(2)
    shown, _ = ui.has_text("certificate", "fingerprint", label="wrong-fp-shown")
    rig.click(269, 692)  # Pair
    time.sleep(5)
    ok, text = ui.has_text("not the one", label="wrong-fp-refused")
    rig.check("6 wrong fingerprint refused", ok and profile(rig) is None, "refusal message on screen, nothing stored" if ok else text[-200:])

    # (1) the right link with the same, still unused code: fingerprint shown and pairing succeeds
    type_into_pairing_box(rig, link)
    rig.click(276, 590)  # Check
    time.sleep(2)
    path, _ = ui.screen("fingerprint-shown")
    shown_fp = ocr_text(path).replace(" ", "").replace("\n", "")
    fp_ok = daemon_fp.replace("SHA256:", "")[:20] in shown_fp.replace("O", "0") or "SHA256" in shown_fp
    rig.click(269, 692)  # Pair
    time.sleep(6)
    prof = profile(rig)
    paired = bool(prof) and prof.get("fingerprint") == daemon_fp and prof.get("address", "").startswith("https://")
    secrets_log = (rig.temp / "secrets.log").read_text(errors="replace")
    in_keyring = "remote-server:" in secrets_log
    no_token_on_disk = bool(prof) and "brt_" not in json.dumps(prof) and "token" not in json.dumps(prof).lower().replace("tier", "")
    rig.check("1 pair with fingerprint confirmation", paired and fp_ok and in_keyring and no_token_on_disk,
              f"fingerprint shown={fp_ok}, profile pinned={paired}, token in private keyring={in_keyring}, not on disk={no_token_on_disk}")

    # (2) Use this server: library shows the 3 tracks; server speakers hidden with a reason (--no-speakers)
    rig.click(301, 486)  # Use this server
    time.sleep(9)
    ok, text = ui.has_text("first silence", "second silence", "third silence", label="library-3-tracks")
    rig.check("2a library lists the 3 seeded tracks", ok, text.strip().replace("\n", " | ")[:160])
    ok, text = ui.has_text("speakers", "unavailable", label="speakers-hidden-no-speakers")
    rig.check("5x --no-speakers hides the selector with a reason", ok, text.strip().replace("\n", " | ")[-160:])
    rig.click(325, 85)  # Library > Artists
    time.sleep(3)
    ok, text = ui.has_text("remote quartet", "other ensemble", label="artists")
    rig.click(470, 295)  # artist card
    time.sleep(4)
    ok2, text2 = ui.has_text("qualification album", label="artist-page")
    rig.check("2b artist page opens", ok and ok2, "artists listed; artist page shows its album")
    rig.click(290, 723)  # album title
    time.sleep(4)
    ok, text = ui.has_text("qualification album", "first silence", "second silence", label="album-page")
    rig.check("2c album page opens", ok, "album page lists its tracks")

    # (3) native playback: position advances, seek, next
    rig.click(494, 367)  # Play saved tracks
    time.sleep(5)
    t1 = ui.player_time()
    time.sleep(4)
    t2 = ui.player_time()
    playing_stream = sink_input_on_null_sink(rig)
    rig.check("3a native playback position advances", t1 is not None and t2 is not None and t2 > t1, f"{t1}s -> {t2}s; audio stream on null sink={playing_stream}")
    rig.click(720, 880)  # scrubber at 50%
    time.sleep(4)
    ts = ui.player_time()
    time.sleep(3)
    ts2 = ui.player_time()
    rig.check("3b seek then keep advancing", ts is not None and 35 <= ts <= 55 and ts2 is not None and ts2 > ts, f"after seek {ts}s then {ts2}s")
    rig.click(724, 818)  # next
    time.sleep(4)
    ok, text = ui.has_text("second silence", label="after-next", box=(0, 780, 400, 900))
    t3 = ui.player_time()
    time.sleep(3)
    t4 = ui.player_time()
    rig.check("3c next plays the next track", ok and t3 is not None and t4 is not None and t4 > t3, f"{t3}s -> {t4}s")

    # (4) back to this computer
    settings_playback(ui)
    rig.click(337, 486)  # Use this computer's library
    time.sleep(9)
    ok, text = ui.has_text("no saved recordings", label="local-library")
    rig.check("4 Use this computer's library", ok and (profile(rig) or {}).get("enabled") is False, "empty local library, enabled=false")

    # (5) speakers on: handover to the server and take-back
    rig.start_daemon(speakers=True)
    settings_playback(ui)
    rig.click(301, 486)  # Use this server
    time.sleep(9)
    st = rig.daemon_tool("speakers_status")
    rig.check("5a speakers_status available on the daemon", st.get("available") is True, json.dumps(st)[:120])
    rig.click(264, 225)  # play the first row (Third Silence)
    time.sleep(5)
    rig.click(720, 880)
    time.sleep(3)
    t_local = ui.player_time()
    path, words = ui.screen("output-selector")
    hit = ui.find(words, "Output")
    if hit:
        rig.click(hit[1], hit[2] + 32)
        rig.key("Down", "Return")
    time.sleep(6)
    state = rig.daemon_tool("playback_state")
    d1 = state.get("position")
    time.sleep(3)
    state2 = rig.daemon_tool("playback_state")
    ok = state.get("status") == "playing" and state2.get("position", 0) > (d1 or 0) and "silence" in json.dumps(state).lower() or state.get("trackId", "").startswith("local:rq-")
    rig.check("5b handover: daemon plays the same track from the same position",
              state.get("status") == "playing" and state2.get("position", 0) > (d1 or 0) and (t_local is None or abs((d1 or 0) - t_local) < 15),
              f"app {t_local}s -> daemon {state.get('trackId')} {d1} -> {state2.get('position')} ({state2.get('status')})")
    ui.has_text("speakers", label="controlling-server-speakers")
    path, words = ui.screen("output-selector-daemon")
    hit = ui.find(words, "Output")
    if hit:
        rig.click(hit[1], hit[2] + 32)
        rig.key("Up", "Return")
    time.sleep(7)
    state3 = rig.daemon_tool("playback_state")
    t_back = ui.player_time()
    time.sleep(3)
    t_back2 = ui.player_time()
    rig.check("5c take back resumes locally from the daemon position",
              state3.get("paused") is True and t_back is not None and abs(t_back - state3.get("position", 0)) < 12 and t_back2 is not None and t_back2 > t_back,
              f"daemon paused at {state3.get('position')}, app {t_back}s -> {t_back2}s")


if __name__ == "__main__":
    main()
