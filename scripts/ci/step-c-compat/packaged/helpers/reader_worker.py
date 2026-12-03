"""Run only inside a controller-bound systemd user service."""
import json
from pathlib import Path
import sys
import time

from adapter import load_harness
from preflight import FAILURE


def run(root, case, elf, source):
    limit = time.monotonic() + 8
    while not (root / "go").is_file():
        if time.monotonic() >= limit:
            raise TimeoutError("scope handshake missing")
        time.sleep(.05)
    if case not in ("bootstrap", "positive", "negative"):
        raise ValueError("unknown case")
    harness = load_harness(source)
    home = root / "home"
    (home / "tmp").mkdir(parents=True)
    profile = root / "profile"
    profile.mkdir(exist_ok=True)
    env = harness.platform_environment(home, profile)
    harness.start_linux_audio(env, root)
    harness.start_headless_weston(env, root)
    started = harness.time.monotonic()
    app = harness.launch_app(elf, env, root, headless_weston=True)
    discovery = profile / "automation.json"
    harness.wait_for_interactive(app, discovery, started)
    result = {"ready": True}
    if case != "bootstrap":
        data = harness.private_automation(discovery, "playback_state", {"offset": 0, "limit": 2}, 0.5)
        keys = ("status", "currentIndex", "entryId", "position", "queueRevision", "queueEntryIds",
                "queueTotal", "queue", "track")
        result = {key: data.get(key) for key in keys}
        result["playerMessage"] = FAILURE if data.get("playerMessage") == FAILURE else None
    tmp = root / "result.tmp"
    with tmp.open("x") as stream:
        json.dump(result, stream, allow_nan=False)
    tmp.rename(root / "result.json")


if __name__ == "__main__":
    root, case, elf, source = sys.argv[1:]
    run(Path(root), case, Path(elf), Path(source))
