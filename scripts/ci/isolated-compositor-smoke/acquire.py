"""Fetch only the exact Ubuntu archive bytes in the held signed manifest."""
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
from pathlib import Path
import re
import sys
import time
from urllib.error import HTTPError
from urllib.parse import quote, unquote, urlsplit
from urllib.request import build_opener, HTTPRedirectHandler, Request

ARCHIVE = "https://archive.ubuntu.com/ubuntu/"
FROZEN_SNAPSHOT = "https://snapshot.ubuntu.com/ubuntu/20261201T000000Z/"
MAX_BYTES = 120_000_000
WORKERS = 4


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def exact_url(row):
    path = row["filename"]
    if (not re.fullmatch(r"pool/[a-zA-Z0-9.+_~/-]+\.deb", path)
            or any(part in ("", ".", "..") for part in path.split("/"))):
        raise ValueError("archive-filename")
    pinned = row.get("librarian_url")
    if pinned is None:
        return ARCHIVE + quote(path, safe="/")
    url = urlsplit(pinned)
    if (url.scheme != "https" or url.netloc != "launchpadlibrarian.net" or url.query or url.fragment
            or not re.fullmatch(r"/[0-9]+/[^/]+", url.path)
            or unquote(url.path.split("/")[-1]) != Path(path).name):
        raise ValueError("archive-origin")
    return pinned


def acquire(row, target, deadline, *, opener=None, now=time.monotonic, frozen_snapshot=False):
    url = exact_url(row)
    try:
        download(row, url, target, deadline, opener=opener, now=now)
    except HTTPError as error:
        if not frozen_snapshot or error.code not in (404, 410):
            raise
        error.close()
        url = FROZEN_SNAPSHOT + quote(row["filename"], safe="/")
        print(f"Using frozen snapshot for {row['filename']} after HTTP {error.code}", flush=True)
        download(row, url, target, deadline, opener=opener, now=now)


def download(row, url, target, deadline, *, opener, now):
    size = row["size"]
    digest = row["sha256"]
    if type(size) is not int or not 0 < size <= MAX_BYTES or not re.fullmatch(r"[a-f0-9]{64}", digest):
        raise ValueError("archive-pin")
    remaining = deadline - now()
    if remaining <= 0:
        raise TimeoutError("archive-deadline")
    request = Request(url, headers={"Accept-Encoding": "identity"})
    opener = opener or build_opener(NoRedirect())
    output = target / (digest + ".deb") if target is not None else None
    partial = output.with_suffix(".part") if output is not None else None
    try:
        with opener.open(request, timeout=min(20, remaining)) as response:
            if response.url != url or response.status != 200:
                raise ValueError("archive-origin")
            if response.headers.get("Content-Encoding", "identity") != "identity":
                raise ValueError("archive-content-encoding")
            length = response.headers.get("Content-Length")
            if length is not None and int(length) != size:
                raise ValueError("archive-size")
            state = sha256()
            handle = partial.open("xb") if partial is not None else None
            try:
                while size:
                    if now() >= deadline:
                        raise TimeoutError("archive-deadline")
                    data = response.read(min(size, 64 * 1024))
                    if not data:
                        raise ValueError("archive-truncated")
                    size -= len(data)
                    state.update(data)
                    if handle is not None:
                        handle.write(data)
                if response.read(1) or state.hexdigest() != digest:
                    raise ValueError("archive-hash")
                if now() >= deadline:
                    raise TimeoutError("archive-deadline")
            finally:
                if handle is not None:
                    handle.close()
        if partial is not None:
            partial.rename(output)
    finally:
        if partial is not None:
            partial.unlink(missing_ok=True)


def bind_signed_rows(rows, signed_map):
    signed = [tuple(line.split("\t")) for line in signed_map.read_text().splitlines()]
    wanted = {(row["filename"], str(row["size"]), row["sha256"]) for row in rows}
    if len(signed) != len(wanted) or set(signed) != wanted:
        raise ValueError("signed archive map differs from verified origins")


def main():
    manifest, output, *signed = sys.argv[1:]
    if len(signed) > 1:
        raise ValueError("unexpected archive intake arguments")
    rows = json.loads(Path(manifest).read_text())
    if (len(rows) != 184 or len({row["filename"] for row in rows}) != 184
            or len({row["sha256"] for row in rows}) != 184
            or sum(row["size"] for row in rows) > MAX_BYTES
            or sum("librarian_url" in row for row in rows) != 4):
        raise ValueError("archive-inventory")
    if signed:
        bind_signed_rows(rows, Path(signed[0]))
    target = None if output == "--verify-only" else Path(output)
    if target is not None:
        target.mkdir(mode=0o700)
    deadline = time.monotonic() + 720
    with ThreadPoolExecutor(max_workers=WORKERS) as pool:
        for row, result in zip(rows, pool.map(lambda row: acquire(row, target, deadline, frozen_snapshot=bool(signed)), rows)):
            print(f"Verified archive {row['package']} {row['version']} {row['architecture']}", flush=True)
    print("PASS 184 exact archive bytes")


if __name__ == "__main__":
    main()
