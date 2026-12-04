#!/usr/bin/env python3
"""Check a verified Linux AppImage upgrade using only a private profile copy."""
import argparse
from contextlib import closing
import hashlib
import http.client
import json
import math
import os
from pathlib import Path
import shutil
import signal
import sqlite3
from statistics import median
import subprocess
import sys
import tarfile
import tempfile
import time
from urllib.parse import urlsplit

DATABASES = ("burrata.sqlite", "playback-history.sqlite")
MEMBERS = {name + suffix for name in DATABASES for suffix in ("", "-shm", "-wal")}
RESERVE = 4 * 1024**3
COUNTS = {
    "tracks": "SELECT id FROM catalog_listings WHERE in_library=1 AND id=recording_id ORDER BY id",
    "assets": "SELECT id FROM local_assets ORDER BY id",
    "playlists": "SELECT id FROM collections WHERE deleted_at IS NULL ORDER BY id",
}
IDENTITIES = {
    **COUNTS,
    "members": "SELECT collection_id, recording_id, position FROM collection_members ORDER BY 1, 2, 3",
    "ordered": "SELECT collection_id, listing_id, position FROM playlist_ordered_entries ORDER BY 1, 2, 3",
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def copy_profile(backup, profile):
    manifest = json.loads((backup / "manifest.json").read_text())
    members = manifest["members"]
    require(set(DATABASES) <= members.keys() <= MEMBERS, "unexpected backup member set")
    require(all(type(row["bytes"]) is int and row["bytes"] >= 0 for row in members.values()),
            "invalid backup member sizes")
    archive, = manifest["archive"].keys()
    require(archive == "profile.tar.zst", "unsupported backup archive")
    origin = backup / archive
    pin = manifest["archive"][archive]
    require(origin.is_file() and not origin.is_symlink() and origin.stat().st_size == pin["bytes"]
            and digest(origin) == pin["sha256"], "backup archive verification failed")
    with subprocess.Popen(["zstd", "-dc", "--", origin], stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL) as process:
        seen = set()
        try:
            with tarfile.open(fileobj=process.stdout, mode="r|") as bundle:
                for entry in bundle:
                    name = entry.name.removeprefix("./")
                    require(entry.isfile() and name in members and name not in seen
                            and entry.size == members[name]["bytes"], "invalid backup archive member")
                    seen.add(name)
                    with bundle.extractfile(entry) as source, (profile / name).open("xb") as dest:
                        shutil.copyfileobj(source, dest)
                    require(digest(profile / name) == members[name]["sha256"], "backup member digest mismatch")
            while process.stdout.read(1024 * 1024):
                pass
            require(process.wait() == 0 and seen == members.keys(), "incomplete backup copy")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()


def snapshot(profile):
    checks = {}
    for name in DATABASES:
        with closing(sqlite3.connect(f"{(profile / name).as_uri()}?mode=ro", uri=True)) as db:
            require(db.execute("PRAGMA quick_check").fetchall() == [("ok",)], "profile database integrity failed")
            checks[name] = db.execute("PRAGMA user_version").fetchone()[0]
            if name == DATABASES[0]:
                identities = {}
                for label, statement in IDENTITIES.items():
                    state = hashlib.sha256()
                    count = 0
                    for row in db.execute(statement):
                        state.update(json.dumps(row, separators=(",", ":")).encode() + b"\n")
                        count += 1
                    identities[label] = (count, state.hexdigest())
            else:
                # Track history session identities without another copy or output of user data.
                state = hashlib.sha256()
                count = 0
                for (identifier,) in db.execute("SELECT session_id FROM playback_history ORDER BY session_id"):
                    state.update(json.dumps(identifier).encode() + b"\n")
                    count += 1
                identities["history"] = (count, state.hexdigest())
    return checks, identities


def call(discovery, name, arguments):
    endpoint = json.loads(discovery.read_text())
    url = urlsplit(endpoint["url"])
    require(url.scheme == "http" and url.hostname == "127.0.0.1" and url.port, "unexpected automation host")
    with closing(http.client.HTTPConnection("127.0.0.1", url.port, timeout=2)) as connection:
        connection.request("POST", "/automation/call", json.dumps({"name": name, "arguments": arguments}),
                           {"Authorization": "Bearer " + endpoint["token"], "Content-Type": "application/json"})
        response = connection.getresponse()
        result = json.loads(response.read(512 * 1024))
        require(response.status == 200 and not result.get("isError"), f"{name} failed")
    return result["structuredContent"]["result"]


def inside(timeout, expected_schema):
    profile = Path("/tmp/burrata-upgrade/profile")
    before_versions, before = snapshot(profile)
    discovery = profile / "automation.json"
    env = os.environ.copy()
    env["WAYLAND_DISPLAY"] = "upgrade-wayland"
    desktop = subprocess.Popen(["weston", "--backend=headless-backend.so", "--shell=kiosk-shell.so",
                                "--socket=upgrade-wayland", "--idle-time=0"],
                               env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    app = None
    deadline = time.monotonic() + timeout
    try:
        socket = Path(env["XDG_RUNTIME_DIR"]) / env["WAYLAND_DISPLAY"]
        while not socket.exists() and desktop.poll() is None and time.monotonic() < deadline:
            time.sleep(0.1)
        require(socket.exists(), "private display did not start")
        app = subprocess.Popen(["/tmp/burrata-candidate.AppImage"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        counts = None
        while app.poll() is None and time.monotonic() < deadline:
            try:
                counts = call(discovery, "library_stats", {})
            except (OSError, ValueError, KeyError, http.client.HTTPException):
                time.sleep(0.2)
                continue
            break
        require(counts == {key: before[key][0] for key in COUNTS}, "migrated library counts differ or app not ready")
        if counts["tracks"]:
            page = call(discovery, "list_tracks_page", {"view": "library", "limit": 1})
            require(page["total"] == counts["tracks"] and bool(page["items"]),
                    "library did not return a track")
        playlists = call(discovery, "list_playlists", {"limit": 1})
        require(playlists["total"] == counts["playlists"], "playlist listing count differs")
        if playlists["total"]:
            identifier = playlists["items"][0]["playlist"]["id"]
            playlist = call(discovery, "get_playlist", {"playlistId": identifier, "limit": 1})
            require(playlist["playlist"]["id"] == identifier and isinstance(playlist["tracks"], list),
                    "playlist did not open")
        versions, after = snapshot(profile)
        require(versions[DATABASES[0]] == expected_schema and
                all(versions[key] >= value for key, value in before_versions.items()), "migration version mismatch")
        require(before == after, "library, playlist membership or history identities changed")
        print(json.dumps({"status": "pass", "beforeSchema": before_versions, "afterSchema": versions,
                          "counts": counts, "historySessions": after["history"][0]}))
    finally:
        for child in (app, desktop):
            if child is not None and child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=4)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()


def stop_launch(process):
    # A launcher may leave child processes after its own PID exits.
    try:
        os.killpg(process.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    try:
        process.wait(timeout=4)
    except subprocess.TimeoutExpired:
        pass
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    process.wait(timeout=4)


def startup_sample(profile, env, timeout, label):
    discovery = profile / "automation.json"
    discovery.unlink(missing_ok=True)
    start = time.monotonic()
    app = subprocess.Popen(["/tmp/burrata-candidate.AppImage"], env=env, start_new_session=True,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        while app.poll() is None and time.monotonic() - start < timeout:
            try:
                status = call(discovery, "get_app_status", {"detail": "full"})
                timings = status.get("startupTimings", {})
                interactive = timings.get("shell.interactive")
                if type(interactive) in (int, float) and math.isfinite(interactive) and interactive >= 0:
                    observed = round((time.monotonic() - start) * 1000)
                    break
            except (OSError, ValueError, KeyError, http.client.HTTPException):
                pass
            time.sleep(0.35)
        else:
            raise ValueError(f"{label}: interactive mark unavailable (process exit {app.poll()})")

        page = call(discovery, "list_tracks_page", {"view": "library", "limit": 1})
        first_page = round((time.monotonic() - start) * 1000)
        require(page["total"] > 0 and len(page["items"]) == 1, "library first page was empty")
        summary = call(discovery, "get_app_status", {"detail": "summary"})
        phases = summary.get("startupPhasesMs", status.get("startupPhasesMs", {}))
        finite = lambda x: type(x) in (int, float) and math.isfinite(x) and x >= 0
        return {
            "sample": label, "interactiveObservedMs": observed,
            "libraryFirstPageObservedMs": first_page,
            "startupTimings": {k: v for k, v in timings.items() if finite(v)},
            "startupPhasesMs": {k: v for k, v in phases.items() if finite(v)},
        }
    finally:
        stop_launch(app)


def measure_startup(timeout, expected_schema):
    profile = Path("/tmp/burrata-upgrade/profile")
    env = dict(os.environ, WAYLAND_DISPLAY="upgrade-wayland", GDK_BACKEND="wayland",
               LIBGL_ALWAYS_SOFTWARE="1")
    desktop = subprocess.Popen(
        ["weston", "--backend=headless", "--renderer=pixman", "--shell=kiosk-shell.so", "--no-config",
         "--socket=upgrade-wayland", "--idle-time=0"], env=env, start_new_session=True,
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    try:
        socket = Path(env["XDG_RUNTIME_DIR"]) / env["WAYLAND_DISPLAY"]
        deadline = time.monotonic() + 10
        while not socket.is_socket() and desktop.poll() is None and time.monotonic() < deadline:
            time.sleep(0.05)
        require(socket.is_socket() and desktop.poll() is None, "private display did not start")
        samples = []
        for label in ("cold", "warm-1", "warm-2"):
            with tempfile.TemporaryDirectory(prefix="launch-", dir=env["TMPDIR"]) as launch_tmp:
                sample = startup_sample(profile, dict(env, TMPDIR=launch_tmp), timeout, label)
            samples.append(sample)
            print(json.dumps(sample), flush=True)
        with closing(sqlite3.connect(f"{(profile / DATABASES[0]).as_uri()}?mode=ro", uri=True)) as db:
            require(db.execute("PRAGMA user_version").fetchone()[0] == expected_schema, "migration version mismatch")
        print(json.dumps({"status": "pass", "medianShellInteractiveMs":
                          median(row["startupTimings"]["shell.interactive"] for row in samples),
                          "medianLibraryFirstPageObservedMs":
                          median(row["libraryFirstPageObservedMs"] for row in samples)}), flush=True)
    finally:
        stop_launch(desktop)


def outer(args):
    require(args.timeout > 0 and args.schema > 0, "positive schema and timeout required")
    backup, image = args.backup.resolve(strict=True), args.appimage.resolve(strict=True)
    require(backup.is_dir() and backup.name.startswith("local-upgrade-") and backup.name.endswith("-backup"),
            "expected a local-upgrade backup directory")
    require(image.is_file() and os.access(image, os.X_OK) and digest(image) == args.sha256,
            "AppImage checksum or executable check failed")
    manifest = json.loads((backup / "manifest.json").read_text())
    parent = args.scratch.resolve(strict=True)
    profile_size = sum(row["bytes"] for row in manifest["members"].values())
    # The AppImage extracts privately, and SQLite needs room for a migration journal.
    require(args.unpacked_bytes is None or (args.startup and args.unpacked_bytes >= image.stat().st_size),
            "unpacked size is only accepted for startup measurement")
    required = RESERVE + 2 * profile_size + 4 * image.stat().st_size
    if args.unpacked_bytes is not None:
        required = RESERVE + profile_size + args.unpacked_bytes + 256 * 1024**2
    require(shutil.disk_usage(parent).free >= required,
            f"scratch needs {required} free bytes including the 4 GiB reserve")
    for program in ("bwrap", "weston", "dbus-run-session", "zstd"):
        require(shutil.which(program) is not None, f"required isolation tool missing: {program}")
    namespace = ["bwrap", "--unshare-all", "--die-with-parent", "--new-session", "--clearenv",
                 "--ro-bind", "/", "/", "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp",
                 "--tmpfs", "/run", "--tmpfs", "/home", "--tmpfs", "/root"]
    subprocess.run([*namespace, "--", "/usr/bin/true"], check=True, timeout=10, capture_output=True)
    with tempfile.TemporaryDirectory(prefix="burrata-upgrade-", dir=parent) as temporary:
        root = Path(temporary)
        for path in ("profile", "home", "config", "cache", "data", "state", "runtime", "tmp"):
            (root / path).mkdir(mode=0o700)
        copy_profile(backup, root / "profile")
        env = {
            "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "HOME": "/tmp/burrata-upgrade/home",
            "XDG_CONFIG_HOME": "/tmp/burrata-upgrade/config", "XDG_CACHE_HOME": "/tmp/burrata-upgrade/cache",
            "XDG_DATA_HOME": "/tmp/burrata-upgrade/data", "XDG_STATE_HOME": "/tmp/burrata-upgrade/state",
            "XDG_RUNTIME_DIR": "/tmp/burrata-upgrade/runtime", "TMPDIR": "/tmp/burrata-upgrade/tmp",
            "GDK_BACKEND": "wayland", "LIBGL_ALWAYS_SOFTWARE": "1",
            "BURRATA_APP_DATA": "/tmp/burrata-upgrade/profile", "BURRATA_MULTI_INSTANCE": "1",
            "APPIMAGE_EXTRACT_AND_RUN": "1",
        }
        command = [*namespace, "--bind", root, "/tmp/burrata-upgrade", "--ro-bind", image, "/tmp/burrata-candidate.AppImage",
                   "--ro-bind", Path(__file__).resolve(), "/tmp/check-profile-upgrade.py", "--chdir", "/tmp/burrata-upgrade"]
        for name, value in env.items():
            command.extend(("--setenv", name, value))
        invocation = [*command, "--", "/usr/bin/dbus-run-session", "--", "/usr/bin/python3", "-I",
                      "/tmp/check-profile-upgrade.py", "--inside-startup" if args.startup else "--inside",
                      str(args.timeout), str(args.schema)]
        if not args.startup:
            subprocess.run(invocation, check=True, timeout=args.timeout + 120)
            return
        deadline = time.monotonic() + 3 * args.timeout + 120
        with subprocess.Popen(invocation) as process:
            try:
                while process.poll() is None:
                    require(time.monotonic() < deadline, "startup test timed out")
                    require(shutil.disk_usage(parent).free >= RESERVE + 64 * 1024**2,
                            "isolated startup stopped at the scratch reserve")
                    time.sleep(0.2)
                require(process.returncode == 0, "isolated startup failed")
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    try:
        if len(sys.argv) == 4 and sys.argv[1] in ("--inside", "--inside-startup"):
            require(Path("/tmp/burrata-upgrade/profile").is_dir() and os.environ.get("BURRATA_APP_DATA") == "/tmp/burrata-upgrade/profile",
                    "inner mode requires the private profile")
            entry = measure_startup if sys.argv[1] == "--inside-startup" else inside
            entry(int(sys.argv[2]), int(sys.argv[3]))
        else:
            parser = argparse.ArgumentParser(description=__doc__)
            parser.add_argument("--appimage", type=Path, required=True)
            parser.add_argument("--sha256", required=True)
            parser.add_argument("--backup", type=Path, required=True)
            parser.add_argument("--scratch", type=Path, required=True)
            parser.add_argument("--schema", type=int, required=True)
            parser.add_argument("--timeout", type=int, default=90)
            parser.add_argument("--startup", action="store_true", help="measure one fresh and two warm launches")
            parser.add_argument("--unpacked-bytes", type=int, help="verified AppImage unpacked size from its archive listing")
            outer(parser.parse_args())
    except (ValueError, OSError, KeyError, sqlite3.Error, subprocess.SubprocessError) as error:
        # SQLite and OS exceptions may carry profile paths, so keep output typed.
        message = str(error) if type(error) is ValueError else type(error).__name__
        sys.exit(f"Upgrade check failed: {message}")
