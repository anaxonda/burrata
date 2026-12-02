"""Transfer and verify the pinned hosted artifact before exposing its two members."""
import os
from pathlib import Path
import runpy
import shutil
import stat
import sys
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener
from zipfile import BadZipFile, ZipFile

from urllib.error import HTTPError

PROVENANCE = runpy.run_path(str(Path(__file__).with_name("provenance.py")))
ARCHIVE_SIZE = PROVENANCE["ARCHIVE_SIZE"]
ARCHIVE_DIGEST = PROVENANCE["ARCHIVE_DIGEST"]
REPOSITORY = "anaxonda/burrata"
MEMBER_LIMITS = {"burrata.AppImage": 512 * 1024**2, "package.json": 8192}


class HttpsRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        target = urlsplit(newurl)
        if target.scheme != "https" or not target.hostname or target.username or target.password:
            raise ValueError("unexpected artifact redirect")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def transfer(archive, token):
    url = f"https://api.github.com/repos/{REPOSITORY}/actions/artifacts/{PROVENANCE['PACKAGE_ARTIFACT']}/zip"
    request = Request(url, headers={"Accept": "application/vnd.github+json", "User-Agent": "burrata-hosted-ax"})
    request.add_unredirected_header("Authorization", "Bearer " + token)
    count = 0
    with build_opener(HttpsRedirect()).open(request, timeout=30) as response, archive.open("xb") as output:
        if response.status != 200:
            raise ValueError("unexpected artifact response")
        while block := response.read(1024**2):
            count += len(block)
            if count > ARCHIVE_SIZE:
                raise ValueError("oversized artifact transfer")
            output.write(block)
    if count != ARCHIVE_SIZE:
        raise ValueError("short artifact transfer")


def extract_verified(archive, destination):
    if archive.stat().st_size != ARCHIVE_SIZE:
        raise ValueError("wrong archive size")
    if f"sha256:{PROVENANCE['digest'](archive)}" != ARCHIVE_DIGEST:
        raise ValueError("wrong archive digest")
    with ZipFile(archive) as package:
        members = package.infolist()
        if len(members) != len(MEMBER_LIMITS) or {item.filename for item in members} != MEMBER_LIMITS.keys():
            raise ValueError("unexpected archive members")
        for item in members:
            mode = stat.S_IFMT(item.external_attr >> 16)
            if item.is_dir() or mode not in (0, stat.S_IFREG) or not 0 < item.file_size <= MEMBER_LIMITS[item.filename]:
                raise ValueError("unexpected archive member type or size")
        for item in members:
            with package.open(item) as source, (destination / item.filename).open("xb") as output:
                shutil.copyfileobj(source, output)


def main():
    metadata, path = sys.argv[1:]
    token = os.environ["GH_TOKEN"]
    if not token:
        raise ValueError("artifact credential absent")
    destination = Path(path)
    if not destination.is_dir() or destination.is_symlink() or any(destination.iterdir()):
        raise ValueError("artifact stage must be an empty owned directory")
    info = destination.stat()
    if info.st_uid != os.getuid() or stat.S_IMODE(info.st_mode) != 0o700:
        raise ValueError("artifact stage permissions invalid")
    PROVENANCE["verify_artifact"](PROVENANCE["read_json"](metadata), PROVENANCE["PACKAGE_ARTIFACT"])
    archive = destination / "package.zip"
    try:
        transfer(archive, token)
        extract_verified(archive, destination)
    finally:
        archive.unlink(missing_ok=True)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError, AssertionError, BadZipFile, HTTPError):
        raise SystemExit("hosted artifact transfer or verification failed") from None
