#!/usr/bin/env python3
"""Real-UI scenario runner on a private Xvnc display and isolated profile.

Usage: real-ui-check.py [--dev APP_DEBUG_BINARY | --app APP] [--shots DIR] [--keep] [--hold] [SCENARIO ...]

Generalises real-ui-seek-drag.py. Never touches the user's display, input, running Burrata or
data dir: it starts its own Xvnc display, seeds a temp profile (>=3 pages of local tracks, a
playlist, an album, a long seek fixture), launches the app with BURRATA_MULTI_INSTANCE=1 and the
UI bridge on, drives real X pointer/keyboard events with xdotool against that display only, and
reads state through burrata-cli --data-dir <temp profile> plus a DOM probe. The probe is injected
by a test-only vite config (scripts/dev/real-ui-probe.vite.config.ts) served on port 1420 for the
worktree frontend, so --dev is required for DOM measurements. Only PIDs it started are signalled.
Scenarios: paging, highlight, next-scroll, edition, notes, seek, dates (see SCENARIOS). Exit 0 when all pass.
"""
import argparse, re, hashlib, http.client, json, os, pathlib, shutil, signal, sqlite3, subprocess, sys, tempfile, time, uuid

ROOT = pathlib.Path(__file__).resolve().parents[2]
SCHEMA = ROOT / "crates" / "burrata-store" / "src" / "schema.sql"
SEEK_DURATION = 180.0
# MusicBrainz release group "Dummy / Portishead" (a 2-for-1 edition) lists these ten Dummy tracks first.
DUMMY_ALBUM = "2 for 1: Dummy + Portishead"
DUMMY = ["Mysterons", "Sour Times", "Strangers", "It Could Be Sweet", "Wandering Star", "Numb", "Roads", "Pedestal", "Biscuit", "Glory Box"]
BULK = 560  # > 2 pages of LOCAL_TRACK_PAGE_SIZE (200) so Library needs 3 pages


def sh(cmd, **kw):
    return subprocess.run([str(c) for c in cmd], capture_output=True, text=True, **kw)


class Rig:
    def __init__(self, app, shots, keep, dev):
        self.app, self.shots, self.keep, self.dev = app, shots, keep, dev
        self.temp = pathlib.Path(tempfile.mkdtemp(prefix="burrata-uicheck-"))
        self.home = self.temp / "home"
        self.data = self.home / "appdata" / "org.burrata.discovery"
        self.procs = []
        self.env = {}
        self.display = None
        self.off = (0, 0)
        self.ids = {}

    # ---- environment -------------------------------------------------------------------------
    def start_display(self):
        """Private Xvnc (RFB only on a private unix socket): real XTEST events reach X clients here."""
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

    def track_row(self, tid, title, artist, album, duration, path, digest, track_no=None, album_artist=None):
        aid = str(uuid.uuid4())
        track = {"id": tid, "provider": "local", "providerId": digest, "sourceUrl": f"local:{digest}",
                 "artist": artist, "title": title, "version": None, "album": album, "albumArtist": album_artist,
                 "recordingDate": None, "trackNumber": track_no, "trackTotal": None, "discNumber": None, "discTotal": None,
                 "remixers": [], "label": None, "genre": None, "normalizedGenre": None, "durationSeconds": duration,
                 "bpm": None, "key": None, "releaseDate": None, "artworkUrl": None, "isrc": None, "catalogNumber": None,
                 "rank": None, "previewUrl": None, "favorite": False, "disposition": None, "localPath": str(path),
                 "localAvailability": "available", "assetId": aid, "provenance": {"synthetic": True}}
        asset = {"id": aid, "recordingId": tid, "path": str(path), "hash": digest, "sourceCodec": "pcm", "finalCodec": "pcm",
                 "sourceBitrate": None, "finalBitrate": None, "sampleRate": 22050, "channels": 1, "bitDepth": None,
                 "durationSeconds": duration, "sizeBytes": pathlib.Path(path).stat().st_size, "bitrateOrigin": "format",
                 "processing": "existing-local-file", "track": track}
        return tid, aid, track, asset

    def seed(self):
        """Local fixtures only: BULK paging tracks, a 3-track album, and a long seek fixture."""
        (self.home / "tmp").mkdir(parents=True)
        self.data.mkdir(parents=True)
        media = self.temp / "media"
        media.mkdir()
        def wav(name, seconds, freq):
            p = media / name
            sh(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", f"sine=frequency={freq}:sample_rate=22050:duration={seconds}", "-ac", "1", p], check=True)
            return p
        seek_wav, short_wav, album_wav = wav("seek.wav", SEEK_DURATION, 220), wav("short.wav", 3, 330), wav("album.wav", 25, 440)
        rows = []
        digest = lambda s: hashlib.sha256(s.encode()).hexdigest()
        h = digest("seek"); rows.append(self.track_row(f"local:{h}", "Fixture Sine", "Seek Drag", "Fixtures", SEEK_DURATION, seek_wav, h))
        self.ids["seek"] = f"local:{h}"
        self.ids["album"] = []
        for i in range(1, 4):
            h = digest(f"album{i}"); p = media / f"album{i}.wav"; os.link(album_wav, p)
            rows.append(self.track_row(f"local:{h}", f"Album Song {i}", "Album Artist", "Fixture Album", 25.0, p, h, i, "Album Artist"))
            self.ids["album"].append(f"local:{h}")
        # Local files of a real catalogue album (Portishead, Dummy): playing them while the artist page shows the
        # catalogue edition of that album exercises the cross-edition "playing row" matching (needs network).
        self.ids["dummy"] = []
        for i, title in enumerate(DUMMY, 1):
            h = digest(f"dummy{i}"); p = media / f"dummy{i}.wav"; os.link(album_wav, p)
            rows.append(self.track_row(f"local:{h}", title, "Portishead", DUMMY_ALBUM, 25.0, p, h, i, "Portishead"))
            self.ids["dummy"].append(f"local:{h}")
        self.ids["bulk"] = []
        for i in range(BULK):
            h = digest(f"bulk{i}"); p = media / f"bulk{i:04d}.wav"; os.link(short_wav, p)
            rows.append(self.track_row(f"local:{h}", f"Bulk Track {i:04d}", f"Bulk Artist {i % 7}", f"Bulk Album {i // 40}", 3.0, p, h))
            self.ids["bulk"].append(f"local:{h}")
        con = sqlite3.connect(self.data / "burrata.sqlite")
        con.executescript(SCHEMA.read_text())
        now = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
        with con:
            for tid, aid, track, asset in rows:
                con.execute("INSERT INTO works(id,title,artist) VALUES(?,?,?)", (f"work:{tid}", track["title"], track["artist"]))
                con.execute("INSERT INTO recordings(id,work_id,version) VALUES(?,?,?)", (tid, f"work:{tid}", None))
                con.execute("INSERT INTO catalog_listings(id,provider,provider_id,recording_id,source_url,metadata,updated_at) VALUES(?,?,?,?,?,?,?)",
                            (tid, "local", track["providerId"], tid, track["sourceUrl"], json.dumps(track), now))
                con.execute("INSERT INTO local_assets(id,recording_id,path,hash,payload) VALUES(?,?,?,?,?)", (aid, tid, asset["path"], asset["hash"], json.dumps(asset)))
        con.close()

    def start_vite(self):
        """Dev binaries load http://localhost:1420: serve THIS worktree's src (plus the DOM probe) from a private vite."""
        if sh(["ss", "-ltn", "sport = :1420"]).stdout.count("\n") > 1:
            raise SystemExit("port 1420 is already in use; refusing to share another worktree's vite")
        log = (self.temp / "vite.log").open("wb")
        p = subprocess.Popen([str(ROOT / "node_modules/.bin/vite"), "--configLoader", "runner", "--config", str(ROOT / "scripts/dev/real-ui-probe.vite.config.ts"),
                              "--host", "127.0.0.1", "--port", "1420", "--strictPort"], cwd=ROOT,
                             env=dict(os.environ, BURRATA_VITE_CACHE_DIR=str(self.temp / "vite-cache")),
                             stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        self.procs.append(p)
        deadline = time.time() + 60
        while time.time() < deadline and sh(["curl", "-s", "-o", "/dev/null", "http://127.0.0.1:1420/"]).returncode:
            time.sleep(0.5)

    def launch(self, extra_env=None):
        env = {"PATH": "/usr/bin:/bin", "HOME": str(self.home), "TMPDIR": str(self.home / "tmp"),
               "XDG_DATA_HOME": str(self.data.parent), "XDG_CONFIG_HOME": str(self.home / ".config"),
               "XDG_CACHE_HOME": str(self.home / ".cache"), "BURRATA_APP_DATA": str(self.data),
               "BURRATA_MULTI_INSTANCE": "1", "BURRATA_AUTOMATION_UI_CONTROL": "1",
               "XDG_RUNTIME_DIR": os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}"),
               "GDK_BACKEND": "x11", "DISPLAY": self.display, "LIBGL_ALWAYS_SOFTWARE": "1",
               "WEBKIT_DISABLE_COMPOSITING_MODE": "1", "APPIMAGE_EXTRACT_AND_RUN": "1", **(extra_env or {})}
        self.env = env
        out = (self.temp / "app.log").open("wb")
        p = subprocess.Popen(["dbus-run-session", "--", str(self.app)], env=env, stdin=subprocess.DEVNULL,
                             stdout=out, stderr=subprocess.STDOUT, start_new_session=True)
        self.procs.append(p)
        self.app_proc = p
        deadline = time.time() + 90
        while time.time() < deadline and not (self.data / "automation.json").exists():
            if p.poll() is not None:
                raise SystemExit("app exited early:\n" + (self.temp / "app.log").read_text(errors="replace")[-2000:])
            time.sleep(0.5)
        time.sleep(4)
        g = self.xdo("search", "--onlyvisible", "--name", "Burrata").stdout.split()
        if g:
            kv = dict(l.split("=") for l in self.xdo("getwindowgeometry", "--shell", g[-1]).stdout.split() if "=" in l)
            self.off = (int(kv.get("X", 0)), int(kv.get("Y", 0)))

    def relaunch(self, extra_env=None):
        """Quit the app (not vite, not the display) and start it again on the same profile."""
        try:
            os.killpg(self.app_proc.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            self.app_proc.wait(15)
        except subprocess.TimeoutExpired:
            os.killpg(self.app_proc.pid, signal.SIGKILL)
        (self.data / "automation.json").unlink(missing_ok=True)
        self.launch(extra_env)

    # ---- drivers -----------------------------------------------------------------------------
    def cli(self, *args):
        r = sh(["burrata-cli", "--data-dir", self.data, "--format", "json", *args], timeout=90)
        try:
            return json.loads(r.stdout)
        except ValueError:
            return {"_raw": r.stdout, "_err": r.stderr}

    def tool(self, _tool, **args):
        return self.cli("call", _tool, "--json", json.dumps(args))

    def xdo(self, *args):
        return sh(["xdotool", *args], env={"DISPLAY": self.display, "PATH": "/usr/bin:/bin"})

    def probe(self, fn, *args):
        """Run a DOM probe function inside the page (see real-ui-probe.vite.config.ts)."""
        c = http.client.HTTPConnection("127.0.0.1", 1420, timeout=20)
        c.request("POST", "/__probe/call", body=json.dumps({"fn": fn, "args": list(args)}))
        res = json.loads(c.getresponse().read())
        if not res.get("ok"):
            raise RuntimeError(f"probe {fn}{args}: {res.get('error')}")
        return res["value"]

    def wait_for(self, fn, *args, pred=bool, timeout=20, interval=0.4):
        end, value = time.time() + timeout, None
        while time.time() < end:
            try:
                value = self.probe(fn, *args)
                if pred(value):
                    return value
            except RuntimeError:
                pass
            time.sleep(interval)
        return value

    def center(self, el):
        r = el["rect"]
        return int(self.off[0] + r["x"] + r["w"] / 2), int(self.off[1] + r["y"] + r["h"] / 2)

    def click_xy(self, x, y, button="1"):
        self.xdo("mousemove", str(int(x)), str(int(y))); time.sleep(0.15); self.xdo("click", button); time.sleep(0.4)

    def click_el(self, el, button="1"):
        self.click_xy(*self.center(el), button=button)

    def click_text(self, sel, regex, nth=0, button="1"):
        found = [e for e in self.probe("qt", sel, regex) if e["visible"] and e["rect"]["w"]]
        if len(found) <= nth:
            raise RuntimeError(f"no visible {sel} matching /{regex}/ (found {len(found)})")
        self.click_el(found[nth], button)
        return found[nth]

    def wheel(self, x, y, clicks, down=True, delay=0.02):
        self.xdo("mousemove", str(int(x)), str(int(y)))
        for _ in range(clicks):
            self.xdo("click", "5" if down else "4"); time.sleep(delay)

    def type(self, text):
        self.xdo("type", "--delay", "40", text); time.sleep(0.3)

    def key(self, *keys):
        self.xdo("key", *keys); time.sleep(0.3)

    def dismiss_onboarding(self):
        """First-run onboarding modal: real click on "Skip for now" if present."""
        for _ in range(5):
            btns = [b for b in self.probe("qt", "button", "Skip for now") if b["visible"]]
            if not btns:
                return
            self.click_el(btns[0]); time.sleep(0.8)

    def shot(self, name):
        """Capture only the app WebView (capture_main_ui)."""
        if not self.shots:
            return
        import base64
        self.shots.mkdir(parents=True, exist_ok=True)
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
        self.kill_leftovers()
        if not self.keep:
            shutil.rmtree(self.temp, ignore_errors=True)

    def kill_leftovers(self):
        """Helpers the app spawned (e.g. the YouTube token server) can outlive it and hold build files open: stop the
        processes that carry this run's private profile in their environment."""
        marker = f"HOME={self.home}".encode()
        for entry in pathlib.Path("/proc").iterdir():
            if not entry.name.isdigit() or int(entry.name) == os.getpid():
                continue
            try:
                if marker in (entry / "environ").read_bytes().split(b"\0"):
                    os.kill(int(entry.name), signal.SIGTERM)
            except (OSError, PermissionError):
                pass


SCENARIOS = {}


def scenario(name):
    def register(fn):
        SCENARIOS[name] = fn
        return fn
    return register


def loaded_rows(rig):
    n = rig.probe("attr", ".track-scroll ol.shared-track-list", "data-loaded-logical-rows")
    return int(n) if n else 0


def library_tracks_tab(rig):
    """Open Library > Tracks with real clicks."""
    rig.dismiss_onboarding()
    try:
        rig.click_text("button, a, [role=button], [role=tab], li", r"Library$")
    except RuntimeError:
        pass  # already on Library (the default view)
    time.sleep(1.2)
    tabs = [e for e in rig.probe("qt", "[role=tab], button", r"^Tracks$") if e["visible"]]
    if tabs:
        rig.click_el(tabs[0]); time.sleep(1.0)


@scenario("paging")
def paging(rig):
    """Item 56: scrolling to the bottom pages automatically (no click), without scroll jumps; fast scroll to the end works."""
    library_tracks_tab(rig)
    total = len(rig.ids["bulk"]) + len(rig.ids["album"]) + len(rig.ids["dummy"]) + 1
    first = rig.wait_for("attr", ".track-scroll ol.shared-track-list", "data-loaded-logical-rows", pred=lambda v: v == "200", timeout=30)
    if first != "200":
        return False, f"expected first page of 200 rows, got {first}"
    rig.shot("paging-1-first-page")
    area = rig.probe("q", ".track-scroll", 1)[0]["rect"]
    cx, cy = area["x"] + area["w"] // 2, area["y"] + area["h"] // 2
    seen, jumps, last_top, stuck = [200], [], 0, 0
    # Real wheel scrolling toward the end; no click on "Load more tracks".
    for step in range(900):
        rig.wheel(cx, cy, 12, delay=0.01)
        n = loaded_rows(rig)
        if n != seen[-1]:
            seen.append(n)
            rig.shot(f"paging-{len(seen)}-after-auto-page")
        if n >= total:
            break
        # scroll-jump check: scrolling down must never move the list backwards (e.g. when rows are appended)
        sc = rig.probe("scroll", ".track-scroll")
        top = sc["top"]
        if top < last_top - 5:
            jumps.append((last_top, top))
        last_top = top
        stuck = stuck + 1 if top + sc["client"] >= sc["height"] - 2 else 0
        if stuck >= 6:  # parked at the bottom and nothing paged in: give up (the button would be needed)
            break
    auto_ok = seen[-1] == total and len(seen) >= 3
    top_before = rig.probe("scroll", ".track-scroll")["top"]
    time.sleep(1.0)
    top_after = rig.probe("scroll", ".track-scroll")["top"]
    if abs(top_after - top_before) > 2:
        jumps.append((top_before, top_after))
    # Fast scroll: reset the list, then slam to the end repeatedly.
    rig.click_text("[role=tab], button", r"^Artists$"); time.sleep(1.0)
    rig.click_text("[role=tab], button", r"^Tracks$"); time.sleep(1.5)
    rig.wait_for("attr", ".track-scroll ol.shared-track-list", "data-loaded-logical-rows", pred=lambda v: v == "200", timeout=20)
    rig.xdo("mousemove", str(int(cx)), str(int(cy)))
    fast = [loaded_rows(rig)]
    end = time.time() + 40
    while time.time() < end and fast[-1] < total:
        rig.wheel(cx, cy, 60, delay=0)
        rig.key("End")
        time.sleep(0.4)
        fast.append(loaded_rows(rig))
    rig.shot("paging-fast-end")
    fast_ok = fast[-1] == total
    detail = f"auto pages {seen} (want 200->..->{total}); fast-scroll {fast[0]}->{fast[-1]}; scroll jumps after paging: {jumps or 'none'}"
    return auto_ok and fast_ok and not jumps, detail



@scenario("relaunch")
def relaunch(rig):
    """The Library's last first page paints on the next launch while the live page is still loading (debug builds
    hold it back with BURRATA_DEV_DELAY_LIST_TRACKS_MS), then the live page replaces it."""
    library_tracks_tab(rig)
    if rig.wait_for("attr", ".track-scroll ol.shared-track-list", "data-loaded-logical-rows", pred=lambda v: v == "200", timeout=30) != "200":
        return False, "first page of 200 rows never loaded"
    if not rig.wait_for("cacheSize", pred=bool, timeout=10):
        return False, "no cached first page was stored"
    rig.probe("markCache")  # a title only the cache can show
    time.sleep(5)  # WebKit flushes localStorage to disk lazily; quitting at once would lose the mark
    rig.relaunch({"BURRATA_DEV_DELAY_LIST_TRACKS_MS": "8000"})
    rig.wait_for("count", "body", timeout=60)
    first = rig.wait_for("firstRows", pred=bool, timeout=60, interval=0.1)
    if not first:
        return False, "no Library rows after relaunch"
    rig.shot("relaunch-first-paint")
    from_cache = any("CACHED-MARKER" in text for text in first["texts"])
    live = rig.wait_for("texts", ".track-scroll ol.shared-track-list li", 3, 100, pred=lambda v: bool(v) and not any("CACHED-MARKER" in t for t in v), timeout=60, interval=0.2)
    replaced = bool(live) and not any("CACHED-MARKER" in t for t in live)
    return from_cache and replaced, f"first paint {first['n']} rows at {first['at']} ms {first['texts'][:1]!r}; from the cache: {from_cache}; replaced by the live page: {replaced}"


def fill(rig, selector, text):
    """Focus a visible input with a real click, replace its value, type `text`."""
    el = next(e for e in rig.probe("q", selector) if e["visible"])
    rig.click_el(el)
    rig.key("ctrl+a"); rig.key("BackSpace")
    rig.type(text)
    time.sleep(1.2)


def row_menu(rig, title, item):
    """Open the row's ⋯ menu with a real click and click `item` (regex). Raises when the item is absent."""
    btn = next(e for e in rig.probe("q", f'ol.shared-track-list button[aria-label="Actions for {title}"]') if e["visible"])
    rig.click_el(btn); time.sleep(0.6)
    items = [e["text"] for e in rig.probe("q", "[role=dialog] button, [role=menu] button, .track-menu button", 60) if e["visible"]]
    try:
        rig.click_text("button", item)
    except RuntimeError:
        raise RuntimeError(f'menu item /{item}/ missing from the row menu; items: {items}')


def save_note(rig, text, level=None):
    ta = next(e for e in rig.probe("q", 'dialog textarea[aria-label="Note text"]') if e["visible"])
    if level:
        rig.click_text("dialog label.level", level)
    rig.click_el(ta); rig.type(text)
    rig.click_text("dialog button", r"^Save$")
    time.sleep(1.2)


def open_sidebar_playlist(rig, name):
    """Scroll the sidebar with the real wheel until the playlist entry is on screen, then click it."""
    for _ in range(12):
        found = [e for e in rig.probe("qt", "button, a, li", name) if e["visible"] and e["rect"]["w"] and 0 < e["rect"]["y"] < 740 and e["rect"]["x"] < 200]
        if found:
            rig.click_el(found[-1]); return
        rig.wheel(100, 500, 6); time.sleep(0.3)
    raise RuntimeError(f"sidebar playlist {name!r} not found")


@scenario("notes")
def notes(rig):
    """Item 42: track note via row menu, marker, popover, playlist-entry note only in that playlist, Notes tab, Has note filter."""
    steps = []
    pl = rig.tool("create_playlist", name="Fixture List")
    pid = json.dumps(pl)
    import re
    pid = next(iter(re.findall(r'"(?:playlistId|id)"\s*:\s*"([^"]+)"', pid)), None)
    rig.tool("add_tracks_to_playlist", playlistId=pid, trackIds=[rig.ids["album"][0], rig.ids["album"][1], rig.ids["bulk"][0]])
    library_tracks_tab(rig)
    fill(rig, 'input[placeholder="Filter this view…"]', "Album Song 1")
    row_menu(rig, "Album Song 1", r"Add note")
    rig.shot("notes-1-editor")
    save_note(rig, "Hello track note")
    rig.shot("notes-2-saved")
    marks = [e for e in rig.probe("q", "ol.shared-track-list button.note-track") if e["visible"]]
    if not marks or "✎" not in marks[0]["text"]:
        return False, "no visible ✎ marker on the noted row after saving"
    steps.append("✎ marker")
    rig.click_el(marks[0]); time.sleep(1.0)
    pop = rig.probe("texts", ".note-popover")
    rig.shot("notes-3-popover")
    if not any("Hello track note" in t for t in pop):
        return False, f"popover does not show the note text: {pop}"
    steps.append("popover text")
    rig.key("Escape")
    # Playlist entry note: open the playlist from the sidebar.
    open_sidebar_playlist(rig, "Fixture List")
    time.sleep(2.0)
    rig.wait_for("count", "ol.shared-track-list > li", pred=lambda n: n >= 3, timeout=15)
    row_menu(rig, "Album Song 2", r"Add note")
    save_note(rig, "Only for this playlist", level=r"Only in this playlist")
    rig.shot("notes-4-playlist")
    entry = [e for e in rig.probe("q", "ol.shared-track-list button.note-entry") if e["visible"]]
    if not entry or "▣" not in entry[0]["text"]:
        return False, f"no ▣ marker in the playlist after adding an entry note ({steps})"
    steps.append("▣ in playlist")
    # The same track in Library must show no ▣.
    library_tracks_tab(rig)
    fill(rig, 'input[placeholder="Filter this view…"]', "Album Song 2")
    if rig.probe("count", "ol.shared-track-list button.note-entry"):
        return False, "▣ entry marker leaked into the Library list"
    steps.append("no ▣ in Library")
    # Notes tab.
    rig.click_text("[role=tab], button", r"^Notes$"); time.sleep(1.5)
    page = rig.probe("text", "body")
    rig.shot("notes-5-tab")
    if "Hello track note" not in page or "Only for this playlist" not in page:
        return False, f"Notes tab does not list both notes ({steps})"
    steps.append("Notes tab")
    # Has note filter (Library > Tracks > Filters).
    rig.click_text("[role=tab], button", r"^Tracks$"); time.sleep(1.5)
    fill(rig, 'input[placeholder="Filter this view…"]', "")
    rig.click_text("summary, button", r"^Filters")
    time.sleep(0.6)
    cb = next(e for e in rig.probe("q", 'input[aria-label="Has note"]') if e["visible"])
    rig.click_el(cb); time.sleep(2.0)
    rig.shot("notes-6-has-note")
    titles = rig.probe("texts", "ol.shared-track-list > li .track-title")
    if not (titles and all(t.startswith("Album Song") for t in titles) and len(titles) <= 2):
        return False, f"Has note filter shows {titles[:6]} ({steps})"
    steps.append("Has note filter")
    return True, ", ".join(steps)



@scenario("seek")
def seek(rig):
    """Item 47 regression: the seek bar follows real pointer drags and lets go on release (click, drag, drag from thumb, release off the bar, while playing)."""
    D = SEEK_DURATION
    rig.tool("play_tracks", trackIds=[rig.ids["seek"]])
    rig.tool("set_volume", volume=0)
    time.sleep(3)
    rig.tool("pause_playback")
    time.sleep(1)
    results = []
    for mode, selector in [("plain", "input.seek"), ("waveform", "input.waveform-range")]:
        toggle = 'button[aria-label^="Waveform seek bar"]'
        if rig.probe("attr", toggle, "aria-pressed") != ("true" if mode == "waveform" else "false"):
            rig.click_el(next(e for e in rig.probe("q", toggle) if e["visible"]))
        # Automatic local waveform analysis starts only during playback.
        if mode == "waveform":
            rig.tool("resume_playback")
        sliders = rig.wait_for("q", selector, pred=lambda rows: any(e["visible"] for e in rows), timeout=45)
        if mode == "waveform":
            rig.tool("pause_playback")
        slider = next((e for e in sliders or [] if e["visible"]), None)
        if not slider:
            return False, f"no visible {mode} range"
        results.append(seek_cases(rig, slider, mode, D))
    return all(ok for ok, _ in results), "; ".join(detail for _, detail in results)


def seek_cases(rig, slider, mode, D):
    x0, w = rig.off[0] + slider["rect"]["x"], slider["rect"]["w"]
    y = rig.off[1] + slider["rect"]["y"] + slider["rect"]["h"] / 2
    at = lambda frac: int(x0 + w * frac)
    rig.shot(f"seek-{mode}-before")

    def settle(before, limit=4.0):
        end = time.time() + limit
        value = rig.position()[0]
        while time.time() < end and value is not None and before is not None and abs(value - before) < 1:
            time.sleep(0.25)
            value = rig.position()[0]
        time.sleep(0.5)
        return rig.position()[0]

    def drag(a, b, steps=12, release_y=None):
        rig.xdo("mousemove", str(at(a)), str(int(y))); time.sleep(0.2)
        rig.xdo("mousedown", "1"); time.sleep(0.15)
        for i in range(1, steps + 1):
            f = a + (b - a) * i / steps
            rig.xdo("mousemove", str(at(f)), str(int(release_y if release_y is not None and i == steps else y))); time.sleep(0.05)
        mid = rig.position()[0]
        rig.shot(f"seek-{mode}-mid-drag")
        time.sleep(0.6)
        mid2 = rig.position()[0]
        rig.xdo("mouseup", "1")
        return mid, mid2, settle(mid2)

    def click():
        rig.xdo("mousemove", str(at(0.5)), str(int(y))); time.sleep(0.2)
        before = rig.position()[0]
        rig.xdo("click", "1")
        return (settle(before),)

    def while_playing():
        rig.tool("resume_playback"); time.sleep(1.5)
        out = drag(0.10, 0.75)
        rig.tool("pause_playback")
        return out

    cases = [("click-50%", click, 0.5), ("drag-10%->75%", lambda: drag(0.10, 0.75), 0.75),
             ("drag-from-thumb-5s->60%", lambda: drag(5 / D, 0.60), 0.60),
             ("drag-release-outside-bar", lambda: drag(0.3, 0.8, release_y=y - 150), 0.8),
             ("drag-10%->75%-while-playing", while_playing, 0.75)]
    verdicts = []
    for name, fn, expect in cases:
        rig.tool("seek_playback", position=5); rig.tool("pause_playback"); time.sleep(0.8)
        rec = fn()
        ok = rec[-1] is not None and abs(rec[-1] - expect * D) < D * 0.04
        verdicts.append((name, ok, rec[-1]))
    rig.shot(f"seek-{mode}-after")
    bad = [f"{n}={p}" for n, ok, p in verdicts if not ok]
    return not bad, f"{mode}: " + "; ".join(f"{n}:{'ok' if ok else 'FAIL'}({p})" for n, ok, p in verdicts)



def album_card(rig, title_re):
    return next((e for e in rig.probe("q", ".release-list > *", 80) if re.match(title_re, e["text"])), None)


def scroll_to(rig, find, lo=120, hi=420):
    """Real-wheel scroll the artist page until find(rig) has its top between lo and hi px."""
    for _ in range(80):
        el = find(rig)
        if el is None:
            raise RuntimeError("target not found while scrolling")
        y = el["rect"]["y"]
        if lo <= y <= hi:
            return el
        rig.wheel(800, 500, 4 if abs(y - lo) > 600 else 1, down=y > hi, delay=0.03)
        time.sleep(0.3)
    raise RuntimeError("could not scroll target into view")


def open_dummy_album(rig):
    """Portishead artist page (opened from a local row) > Discography > expand the MusicBrainz "Dummy / Portishead" card."""
    if rig.probe("count", ".release-list li") and album_card(rig, r"Dummy / Portishead"):
        return
    library_tracks_tab(rig)
    fill(rig, 'input[placeholder="Filter this view…"]', "Mysterons")
    rig.click_text("ol.shared-track-list > li button", r"^Portishead$")
    rig.wait_for("qt", "button, [role=tab]", r"^Discography$", pred=lambda v: bool(v), timeout=40)
    rig.click_text("button, [role=tab]", r"^Discography$")
    # The catalogue pages in from several sources and re-orders: wait until the list stops growing.
    last, stable = -1, 0
    for _ in range(60):
        n = rig.probe("count", ".release-list > *")
        stable = stable + 1 if n == last and n > 5 else 0
        last = n
        if stable >= 4 and album_card(rig, r"Dummy / Portishead"):
            break
        time.sleep(1.5)
    for attempt in range(5):
        card = scroll_to(rig, lambda r: album_card(r, r"Dummy / Portishead"))
        time.sleep(1.0)  # the catalogue may still be re-ordering: re-find the card right before clicking
        card = album_card(rig, r"Dummy / Portishead")
        tracks_btn = min((b for b in rig.probe("q", ".release-list > * button", 400) if b["text"] == "Tracks" and card["rect"]["y"] <= b["rect"]["y"] <= card["rect"]["y"] + card["rect"]["h"]),
                         key=lambda b: abs(b["rect"]["y"] - card["rect"]["y"] - 32))
        rig.click_el(tracks_btn)
        rig.wait_for("count", ".release-list li[data-track-index]", pred=lambda n: n >= 5, timeout=40)  # MusicBrainz is rate limited
        if any("Sour Times" in t for t in rig.probe("texts", ".release-list li[data-track-index]")):
            return
        rig.click_el(tracks_btn)  # a re-order expanded another card: collapse what was clicked and retry
        time.sleep(1.5)
    raise RuntimeError("could not expand the Dummy / Portishead card")


def current_rows(rig):
    return [t for t, c in zip(rig.probe("texts", ".release-list li[data-track-index]"), rig.probe("cls", ".release-list li[data-track-index]")) if re.search(r"\bcurrent\b", c)]


@scenario("edition")
def edition(rig):
    """Item 43: "Choose edition" is not left showing once a release group's editions are all loaded and dedupe to one."""
    open_dummy_album(rig)
    card = album_card(rig, r"Dummy / Portishead")
    selector = ".release-card:has(li[data-track-index])"
    lookup = selector + " .edition-discovery button"
    buttons = rig.probe("qt", lookup, r"^Check editions$")
    if buttons:
        rig.click_el(buttons[0])
        rig.wait_for("count", lookup, pred=lambda count: count == 0)
    rig.shot("edition-after-load")
    text = rig.probe("text", selector) or ""
    choices = rig.probe("count", selector + " .edition-select option")
    ok = bool(card and text) and "Could not load editions" not in text and not rig.probe("count", lookup)
    return ok and "Choose edition" not in text and choices <= 1, f"single-edition card has {choices} options"


@scenario("highlight")
def highlight(rig):
    """Item 45: playing a local copy of the album highlights the matching row in the artist-page release track list."""
    open_dummy_album(rig)
    rig.tool("play_tracks", trackIds=rig.ids["dummy"][1:])
    rig.tool("set_volume", volume=0)
    time.sleep(3)
    rig.wait_for("count", ".release-list li.current", pred=lambda n: n >= 1, timeout=10)
    rows = current_rows(rig)
    rig.shot("highlight")
    return len(rows) == 1 and "Sour Times" in rows[0], f"highlighted rows while playing 'Sour Times' (local copy, album '{DUMMY_ALBUM}'): {rows}"


@scenario("next-scroll")
def next_scroll(rig):
    """Item 44: Next does not scroll the artist page; the highlight advances."""
    open_dummy_album(rig)
    rig.tool("play_tracks", trackIds=rig.ids["dummy"][1:])
    rig.tool("set_volume", volume=0)
    time.sleep(3)
    card = scroll_to(rig, lambda r: album_card(r, r"Dummy / Portishead"), lo=250, hi=300)
    time.sleep(1)
    results = []
    for _ in range(3):
        before = rig.probe("scroll", ".artist-page")["top"]
        nxt = next(e for e in rig.probe("q", 'button[aria-label="Next recording"]') if e["visible"])
        rig.click_el(nxt)
        time.sleep(2.0)
        after = rig.probe("scroll", ".artist-page")["top"]
        results.append((before, after, current_rows(rig)))
    rig.shot("next-scroll")
    moved = [r for r in results if abs(r[1] - r[0]) > 2]
    return not moved, "; ".join(f"scrollTop {b}->{a} highlight {c}" for b, a, c in results)



def youtube_video_search(rig, query="fred again"):
    """Search > Online > Videos / Sets for a public YouTube query (needs network; no account)."""
    rig.dismiss_onboarding()
    rig.click_text("button", r"Search$")
    time.sleep(1.5)
    box = next(e for e in rig.probe("q", 'input[aria-label="Search music"]') if e["visible"])
    rig.click_el(box); rig.key("ctrl+a"); rig.type(query); rig.key("Return")
    time.sleep(3)
    rig.click_text("button", r"^Videos / Sets$")
    rig.wait_for("count", "article.result-row", pred=lambda n: n >= 5, timeout=60)


def result_rows(rig, limit=40, width=100):
    return rig.probe("texts", "article.result-row", limit, width)


@scenario("dates")
def dates(rig):
    """Item 48: YouTube video rows show an upload date/age and the Release date sort has data to sort by."""
    youtube_video_search(rig)
    rows = result_rows(rig, 400, 400)
    rig.shot("dates-rows")
    aged = [r for r in rows if re.search(r"\b(ago|today)\b", r)]
    option = next(o for o in rig.probe("q", 'select[aria-label="Sort loaded tracks"] option', 30) if o["text"] == "Release date")
    missing = [re.sub(r"^\d+\s+", "", r)[:160] for r in rows if r not in aged]
    return bool(aged), f"{len(aged)} of {len(rows)} video rows show an upload age; 'Release date' sort option disabled={option['disabled']}; without age: {missing}"


@scenario("uploaded")
def uploaded(rig):
    """Item 50: the Uploaded filter (server-side) narrows Videos / Sets to recent uploads."""
    youtube_video_search(rig)
    before = result_rows(rig, 6)
    rig.click_text("summary", r"Filters & playback"); time.sleep(0.8)
    sel = next(e for e in rig.probe("q", 'select[aria-label="Uploaded since"]') if e["visible"])
    rig.click_el(sel); time.sleep(0.6)
    for _ in range(3):
        rig.key("Down")            # Any > Last hour > Today > This week
    rig.key("Return")
    time.sleep(20)
    after = result_rows(rig, 6)
    rig.shot("uploaded-this-week")
    strip = lambda r: re.sub(r"^\d+\s+", "", r)[:40]
    shown = rig.probe("attr", 'select[aria-label="Uploaded since"]', "value")
    changed = [strip(r) for r in before] != [strip(r) for r in after]
    return changed and bool(after), f"filter={shown or 'This week'}; first rows changed: {changed}; now: {[strip(r) for r in after[:3]]}"



def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("scenarios", nargs="*", help=f"subset of: {', '.join(SCENARIOS)} (default all)")
    ap.add_argument("--dev", help="debug binary: serve this worktree's frontend (+DOM probe) via vite on :1420")
    ap.add_argument("--app", help="release binary/AppImage (no DOM probe; only the seek scenario works)")
    ap.add_argument("--shots", type=pathlib.Path)
    ap.add_argument("--keep", action="store_true")
    ap.add_argument("--hold", action="store_true", help="start everything, print the display and profile, wait for SIGTERM")
    a = ap.parse_args()
    app = pathlib.Path(a.dev or a.app).resolve()
    rig = Rig(app, a.shots, a.keep, bool(a.dev))
    outcome = {}
    try:
        rig.start_display()
        rig.seed()
        if a.dev:
            rig.start_vite()
        rig.launch()
        print("display", rig.display, "profile", rig.temp, flush=True)
        for _ in range(60):
            if "elements" in rig.tool("inspect_playback_layout"):
                break
            time.sleep(1)
        time.sleep(2)
        if a.dev:
            rig.wait_for("count", "body", timeout=40)
            rig.dismiss_onboarding()
        if a.hold:
            signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
            while True:
                time.sleep(1)
        for name in a.scenarios or list(SCENARIOS):
            try:
                ok, detail = SCENARIOS[name](rig)
            except Exception as error:  # a crashed scenario is a failure with its reason
                ok, detail = False, f"{type(error).__name__}: {error}"
                rig.shot(f"{name}-error")
            outcome[name] = (ok, detail)
            print(f"{'PASS' if ok else 'FAIL'}  {name}: {detail}", flush=True)
        print("OVERALL", "PASS" if all(ok for ok, _ in outcome.values()) else "FAIL")
    finally:
        rig.stop()
    sys.exit(0 if outcome and all(ok for ok, _ in outcome.values()) else 1)


if __name__ == "__main__":
    main()
