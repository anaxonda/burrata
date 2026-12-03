"""Outer launcher imports this inside its read-only private mounts."""
import json
from pathlib import Path
import sys

INPUT = Path("/input")
sys.path.insert(0, str(INPUT))
from actor_admission import load_actor_bindings
from observe import SCHEMA, load_driver, run
from owned_session import OwnedSession
from description_input import PrivateKeyboard
from owned_paint import bind as bind_paint
from packaged_driver import create_driver, STARTUP_PROJECTOR
from private_actor import PrivateActor
from jsonschema import Draft7Validator


def bootstrap(env, weston, registry):
    config = json.loads((INPUT / "combined-pins.json").read_text())
    pin = config["provenance"]
    Draft7Validator(SCHEMA["properties"]["provenance"]).validate(pin)
    members = {Path("/pkg") / relative: digest for relative, digest in config["members"].items()}
    common = load_driver(INPUT / "bootstrap-primitives.py",
        "6d8cf0d8273a59fb1d15a3258a04f4675921ded00d654f14325dcce9368c5870")
    mcp = load_driver(INPUT / "mcp-client.py",
        "53c6d96f44aa994e4e7d35121614d3567358a5957db24021e145188253cf9905")
    panel = load_driver(INPUT / "panel-owner.py",
        "e5364b9033fd9bedc0d804ea66598c6ae3408c049274e807cc5fdc5027e53c62")
    renderer = load_driver(INPUT / "downloads-render-actor.py",
        "aadcc3b76b26a9ed09d0dff8282a33bc8bc7d0a564efab69905a058982bc6773")
    projector = load_driver(INPUT / "startup-projector.py", STARTUP_PROJECTOR)
    actor = PrivateActor(vars(panel), vars(renderer), projector, members)
    session = OwnedSession(env, pin, members, common, mcp, actor)
    session.description_keyboard = PrivateKeyboard(weston, env, registry)
    session.route_actors = load_actor_bindings(session, INPUT / "routes", config.get("actors", {}))
    scroll = {"musicbrainzOverview", "musicbrainzDiscography", "spotifyOverview",
              "spotifyDiscography", "playlistControl"}
    if session.route_actors.keys() & scroll:
        session.paint_frame, session.paint_classifier = bind_paint(session, INPUT)
    driver = create_driver(pin, session=session, projector_path=INPUT / "startup-projector.py",
                           downloads_directory=INPUT)
    def checkpoint(name, readiness, surfaces):
        frame = {"schema": "burrata.desktop-observer.v1", "provenance": pin,
                 "readiness": readiness, "surfaces": surfaces,
                 "cleanup": {"ownerVerified": True, "collected": False, "scratchRemoved": False}}
        print(json.dumps({"phase": "checkpoint", "lane": name, "receipt": frame}), flush=True)

    ready, surfaces, cleanup = run(driver, pin, pending_outer_cleanup=True, checkpoint=checkpoint)
    return {"schema": "burrata.desktop-observer.v1", "provenance": pin,
            "readiness": ready, "surfaces": surfaces, "cleanup": cleanup}
