"""Outer launcher imports this inside its read-only private mounts."""
import json
from pathlib import Path
import sys

INPUT = Path("/input")
sys.path.insert(0, str(INPUT))
from observe import SCHEMA, load_driver
from owned_session import OwnedSession
from packaged_driver import STARTUP_PROJECTOR
from startup_diagnostic import run_startup
from private_actor import PrivateActor
from jsonschema import Draft7Validator


def bootstrap(env, _weston, _registry):
    config = json.loads((INPUT / "combined-pins.json").read_text())
    pin = config["provenance"]
    Draft7Validator(SCHEMA["properties"]["provenance"]).validate(pin)
    members = {Path("/pkg") / relative: digest for relative, digest in config["members"].items()}
    common = load_driver(INPUT / "bootstrap-primitives.py",
        "d3631f5fb992937ee4086f8240a8c1d5480e7141e18f5d64b222371ee1416520")
    mcp = load_driver(INPUT / "mcp-client.py",
        "53c6d96f44aa994e4e7d35121614d3567358a5957db24021e145188253cf9905")
    panel = load_driver(INPUT / "panel-owner.py",
        "e5364b9033fd9bedc0d804ea66598c6ae3408c049274e807cc5fdc5027e53c62")
    renderer = load_driver(INPUT / "downloads-render-actor.py",
        "aadcc3b76b26a9ed09d0dff8282a33bc8bc7d0a564efab69905a058982bc6773")
    projector = load_driver(INPUT / "startup-projector.py", STARTUP_PROJECTOR)
    actor = PrivateActor(vars(panel), vars(renderer), projector, members)
    session = OwnedSession({**env, "BURRATA_READINESS_DIAGNOSTIC": "1"}, pin, members, common, mcp, actor)
    return run_startup(session, projector, pin)
