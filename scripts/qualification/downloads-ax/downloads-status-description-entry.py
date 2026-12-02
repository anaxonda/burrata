"""Held packaged actor entry, used only after the validated Downloads route."""
import json
from pathlib import Path
import sys


def load(name):
    path = Path("/input") / name
    module = {"__name__": "private_downloads_description"}
    exec(compile(path.read_bytes(), str(path), "exec"), module)
    return module


def run(pid):
    outcome = "bind"
    try:
        owner = load("panel-owner.py")
        pins = load("description-package-pins.py")["parse"](Path("/input/package-pins.json").read_bytes())
        owner["WEBKIT_PIN"] = pins["files"][owner["WEBKIT"].relative_to("/pkg").as_posix()]
        actor = load("downloads-render-actor.py")["DownloadActor"](pid, owner)
        outcome = "open-activity"
        actor.activate("Open download activity")
        outcome = "view-all"
        actor.activate("View all downloads")
        outcome = "jobs-observer"
        observer = load("downloads-status-description.py")["observe"]
        def ready():
            region = actor.region(True)
            if region is None:
                return False
            actor.owned(region)
            return len(actor.job_rows(region)) == 2

        actor.owner["wait"](ready, seconds=5)
        return observer(actor)
    except Exception:
        return {"passed": False, "outcome": outcome}


if __name__ == "__main__":
    print(json.dumps(run(int(sys.argv[1])), separators=(",", ":")))
