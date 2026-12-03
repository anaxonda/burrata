"""Validate the reviewed extraction and execution pins before allocating a stage."""
import hashlib
import json
import os
from pathlib import Path
import sys

from jsonschema import Draft7Validator
from observe import SCHEMA


def verify(payload, config, env):
    if set(config) not in ({"provenance", "members"}, {"provenance", "members", "actors"}):
        raise ValueError("Pin shape")
    pins = config["provenance"]
    actors = config.get("actors", {})
    if "historyTiming" in actors and actors["historyTiming"] != {'module': 'history_timing.py', 'sha256': '36b90146d219ca0a7058d7578c10325d4c494a9007761c8192a54064beb7a786', 'fixture': 'history.fixture.json', 'fixtureSha256': '82f7de7ee9050e38fe9e3bd8c712056e1e76a50aecba27da12e734cec4a62d7f', 'seconds': 35}:
        raise ValueError("History observer pins")
    if "navigationTiming" in actors and (actors["navigationTiming"] != {'module': 'navigation_timing.py', 'sha256': '0660bda93890c51b996a6768296ea2a36dbb09145cb5b6c0e718f51fb4db54c8', 'fixture': 'search.fixture.json', 'fixtureSha256': 'd24ea0d34a1ceed30636cd6f2d03c1e64943cbcfde29a3e68846dbec68cf63f1', 'seconds': 40} or actors.get("search") != {'module': 'search_lane.py', 'sha256': 'b5d45b02e463610949d3e85e57401fc02c6518669fc1b77ff7551154abd558c3', 'fixture': 'search.fixture.json', 'fixtureSha256': 'd24ea0d34a1ceed30636cd6f2d03c1e64943cbcfde29a3e68846dbec68cf63f1', 'seconds': 55}):
        raise ValueError("Navigation timing requires exact Search seed and observer pins")
    if pins.get("productSha") != "ad043f60dbf4db211c30eed909511eb315ee4752" or config.get("actors", {}).get("youtubeDescription") != {'module': 'description_lane.py', 'fixture': 'description.fixture.json', 'sha256': 'efa717f71abebd1d73c45d165b6c871eec08e17945f10d167c826cb4be619afe', 'fixtureSha256': 'dedc262a2c5bc72706fe810a0c5f45db873c96bea6652b76099794f4b04bf91d', 'seconds': 55}:
        raise ValueError("Description admission pins")
    Draft7Validator(SCHEMA["properties"]["provenance"]).validate(pins)
    if (env["GITHUB_SHA"], env["GITHUB_WORKFLOW_SHA"], env["GITHUB_RUN_ID"]) != (
        pins["observerHead"], pins["observerHead"], str(pins["observerRun"])
    ):
        raise ValueError("Observer invocation mismatch")
    members = config["members"]
    exact_binary = "usr/bin/burrata"
    if not 1 <= len(members) <= 128 or members.get(exact_binary) != pins["executableSha256"]:
        raise ValueError("Required payload members")
    for name, expected in members.items():
        member = payload / name
        if (not member.is_relative_to(payload) or member.resolve(strict=True) != member
                or not member.is_file()):
            raise ValueError("Payload path outside reviewed mount")
        with member.open("rb") as stream:
            hasher = hashlib.sha256()
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                hasher.update(chunk)
            actual = hasher.hexdigest()
        if actual != expected:
            raise ValueError("Payload member digest")


if __name__ == "__main__":
    payload, path = map(Path, sys.argv[1:])
    with path.open("rb") as stream:
        verify(payload, json.loads(stream.read(65_537)), os.environ)
