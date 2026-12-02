"""Bounded, exact transfer adapted from the reviewed Downloads 85573df helper."""
import hashlib
import os
from pathlib import Path
import re
import sys
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

sys.path.insert(0, str(Path(__file__).resolve().parent))
from hosted import artifact_admission, downloads

HERE = Path(__file__).resolve().parent
URL = "https://api.github.com/repos/anaxonda/burrata/actions/artifacts/15628904070/zip"


class HttpsRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        target = urlsplit(newurl)
        if target.scheme != "https" or not target.hostname or target.username or target.password:
            raise ValueError("unexpected artifact redirect")
        redirected = super().redirect_request(req, fp, code, msg, headers, newurl)
        if redirected is not None and redirected.has_header("Authorization"):
            raise ValueError("credentialed artifact redirect")
        return redirected


def transfer(archive, token, envelope, *, opener=None):
    if not isinstance(token, str) or not token or any(char.isspace() for char in token):
        raise ValueError("artifact credential absent")
    request = Request(URL, headers={"Accept": "application/vnd.github+json", "User-Agent": "burrata-hosted-track-info"})
    request.add_unredirected_header("Authorization", "Bearer " + token)
    count = 0
    digest = hashlib.sha256()
    expected_size = envelope["zipBytes"]
    expected_digest = envelope["zipSha256"]
    if not re.fullmatch(r"[0-9a-f]{64}", expected_digest):
        raise ValueError("artifact archive pin")
    opener = build_opener(HttpsRedirect()) if opener is None else opener
    created = False
    try:
        with opener.open(request, timeout=30) as response:
            if response.status != 200:
                raise ValueError("unexpected artifact response")
            length = response.headers.get("Content-Length")
            if length is not None and length != str(expected_size):
                raise ValueError("artifact content length")
            with archive.open("xb") as output:
                created = True
                while block := response.read(min(1024**2, expected_size - count + 1)):
                    count += len(block)
                    if count > expected_size:
                        raise ValueError("oversized artifact transfer")
                    digest.update(block)
                    output.write(block)
        if count != expected_size or digest.hexdigest() != expected_digest:
            raise ValueError("artifact archive mismatch")
    except BaseException:
        if created:
            archive.unlink(missing_ok=True)
        raise


if __name__ == "__main__":
    try:
        metadata, destination = map(Path, sys.argv[1:])
        envelope = downloads.load(HERE / "artifact-envelope.json", 8192)
        artifact_admission(downloads.load(metadata, 8192), envelope)
        transfer(destination, os.environ.get("GH_TOKEN"), envelope)
    except (OSError, ValueError, KeyError, TypeError):
        raise SystemExit("hosted-artifact-transfer") from None
