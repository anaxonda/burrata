"""Held host-side acquisition. Only digest-verified bytes enter offline staging."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path, PurePosixPath

from verify_mige_jammy_preflight import verify
import re
import sys
import urllib.request
import urllib.parse

ROOT = Path(__file__).resolve().parent
PIN = ROOT / "held-build-input.json"


def archive_plan(manifest):
    rows = manifest["archiveClosure"]
    cache = manifest["cacheSha256"]
    if len(rows) != 86 or len(cache) != 86:
        raise ValueError("closure-count")
    by_hash = {digest: name for name, digest in cache.items()}
    output = []
    packages = set()
    for row in rows:
        relative = PurePosixPath(row["filename"])
        package, version, arch = (row[k] for k in ("package", "version", "architecture"))
        digest = row["sha256"]
        name = by_hash.pop(digest)
        allowed = {f"{package}_{version}_{arch}.deb", f"{package}_{version.split(':', 1)[-1]}_{arch}.deb"}
        if (relative.parts[0] != "pool" or ".." in relative.parts or str(relative) != row["filename"]
                or not re.fullmatch(r"pool/[A-Za-z0-9+._~/:-]+\.deb", str(relative))
                or not re.fullmatch(r"[0-9a-f]{64}", digest) or arch not in ("amd64", "all")
                or not re.fullmatch(r"[A-Za-z0-9+._~%:-]+\.deb", name)
                or urllib.parse.unquote(name) not in allowed or package in packages
                or type(row["bytes"]) is not int or not 0 < row["bytes"] <= 64 * 1024**2):
            raise ValueError("archive-member")
        packages.add(package)
        output.append((str(relative), name, row["bytes"], digest))
    if by_hash or sum(row[2] for row in output) > 256 * 1024**2:
        raise ValueError("archive-budget")
    return output


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def download(url, path, size, digest):
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
    h = hashlib.sha256()
    with opener.open(url, timeout=12) as response, path.open("xb") as out:
        remaining = size
        while remaining:
            chunk = response.read(min(65536, remaining))
            if not chunk:
                raise ValueError("short-archive")
            h.update(chunk)
            out.write(chunk)
            remaining -= len(chunk)
        if response.read(1) or h.hexdigest() != digest:
            raise ValueError("archive-identity")


def main(stage, mode="build"):
    if mode not in ("build", "role-only", "apt-diagnostic"):
        raise ValueError("worker-mode")
    manifest = json.loads(PIN.read_bytes())
    plan = archive_plan(manifest)
    if mode == "apt-diagnostic":
        raw = (ROOT / "signed-pulse-metadata.json").read_bytes()
        if hashlib.sha256(raw).hexdigest() != manifest["receiptSha256"]:
            raise ValueError("signed-receipt-digest")
        sections = json.loads(raw)["sections"]
        bound = verify(*(sections[name] for name in ("apt-plan", "apt-uris", "apt-records")))
        if bound != manifest["cacheSha256"] or bound != {name: digest for _, name, _, digest in plan}:
            raise ValueError("signed-cache-binding")
    cache = stage / "cache"
    cache.mkdir()
    snapshot = "https://snapshot.ubuntu.com/ubuntu/" + manifest["snapshot"] + "/"

    def package(item):
        relative, name, size, digest = item
        try:
            download(snapshot + relative, cache / name, size, digest)
        except Exception:
            (cache / name).unlink(missing_ok=True)
            raise

    with ThreadPoolExecutor(max_workers=2) as pool:
        list(pool.map(package, plan))
    if mode == "apt-diagnostic":
        return
    prerequisite = json.loads(
        (ROOT / "role-preflight" / "mige-bwrap-held-intake.json").read_bytes()
    )["package"]
    expected = ("pool/main/b/bubblewrap/bubblewrap_0.6.1-1ubuntu0.3_amd64.deb", 46314,
                "706763714e5d19fc7ab2572a6418506e3a4a5d5960e99309707b58117e6b40cb")
    if (prerequisite["Filename"], int(prerequisite["Size"]), prerequisite["SHA256"]) != expected:
        raise ValueError("bubblewrap-pin")
    relative, size, digest = expected
    download(snapshot + relative, stage / PurePosixPath(relative).name, size, digest)
    if mode == "role-only":
        return
    source = json.loads((ROOT / "mige-hosted-upstream-source-intake.json").read_bytes())
    download("https://codeload.github.com/pulseaudio/pulseaudio/tar.gz/" + source["commit"],
             stage / "pulse.tar.gz", source["archiveBytes"], source["archiveSha256"])


if __name__ == "__main__":
    main(Path(sys.argv[1]), sys.argv[2] if len(sys.argv) == 3 else "build")
