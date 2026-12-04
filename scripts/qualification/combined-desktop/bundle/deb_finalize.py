"""Validate bounded inner evidence before independently collected host publication."""
import json
from pathlib import Path
import re
import sys

from deb_runtime import MCP_SHA
from observe import load_driver
from startup_diagnostic import validate


def read(path, limit):
    with path.open("rb") as source:
        data = source.read(limit + 1)
    if not 0 < len(data) <= limit:
        raise ValueError("DEB receipt bounds")
    return json.loads(data)


def finish(startup, config, deb, installed, codes):
    startup = validate(startup, config["provenance"], codes)
    if (set(deb) != {"member", "bytes", "sha256"} or type(deb["bytes"]) is not int
            or not 0 < deb["bytes"] <= 400 * 1024**2 or re.fullmatch(r"[0-9a-f]{64}", deb["sha256"]) is None):
        raise ValueError("DEB member receipt")
    if startup["innerClose"] not in {"closed", "no-app-child"}:
        return {"schema": "burrata.deb-startup-failure.v1",
                "provenance": startup["provenance"], "failure": "inner-close-unconfirmed",
                "reportedInnerClose": startup["innerClose"]}
    return {"schema": "burrata.deb-startup-diagnostic.v1", "startup": startup,
            "deb": deb, "installedMembers": installed["paths"],
            "package": {key: installed[key] for key in ("package", "version", "architecture")}}


if __name__ == "__main__":
    files = list(map(Path, sys.argv[1:]))
    mcp = load_driver(Path(__file__).with_name("mcp-client.py"), MCP_SHA)
    print(json.dumps(finish(*(read(path, limit) for path, limit in zip(files, (8192, 16384, 1024, 4096), strict=True)),
                            mcp.SAFE_TOOL_CODES), sort_keys=True))
