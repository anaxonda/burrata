"""Pure staging controls for the held disposable job. No network or installer."""
from dataclasses import dataclass
from hashlib import sha256
from pathlib import Path
from stat import S_IFMT, S_IFREG
from typing import BinaryIO
from zipfile import ZipFile


@dataclass(frozen=True)
class Archive:
    run: int
    artifact: int
    commit: str
    size: int
    digest: str


PRODUCT = "bdc1de64e03d770214338cc7bcd04fb7a6e973c3"
ARCHIVES = {
    "S": Archive(47191042340, 15772336929, "e26703b194c6b28a04cdb8edf01fc36f49db3300",
                 265542278, "93462ad6fa4bf92adbdffd8e6a2721437f19c5e427403d570a355206fc887332")
}
MEMBER = "Burrata_0.1.66_amd64.deb"
DEB_LIMIT = 1024 ** 3


def verify_metadata(pin: Archive, meta: dict) -> None:
    run = meta.get("workflow_run") if isinstance(meta, dict) else None
    if not isinstance(run, dict) or meta.get("expired") is not False:
        raise ValueError("artifact identity mismatch")
    identifiers = (meta.get("id"), run.get("id"), meta.get("size_in_bytes"))
    if (any(type(value) is not int for value in identifiers)
            or identifiers != (pin.artifact, pin.run, pin.size)
            or run.get("head_sha") != pin.commit
            or meta.get("name") != f"native-playback-deb-{PRODUCT}"
            or meta.get("digest") != f"sha256:{pin.digest}"):
        raise ValueError("artifact identity mismatch")


def receive(stream: BinaryIO, path: Path, expected_size: int, expected_digest: str) -> None:
    """Write at most expected_size bytes, reading one extra byte to detect overflow."""
    remaining = expected_size
    digest = sha256()
    with path.open("xb") as target:
        try:
            while remaining:
                chunk = stream.read(min(remaining, 1024 * 1024))
                if not chunk:
                    raise ValueError("truncated stream")
                target.write(chunk)
                digest.update(chunk)
                remaining -= len(chunk)
            if stream.read(1) or digest.hexdigest() != expected_digest:
                raise ValueError("stream size or digest mismatch")
        except BaseException:
            path.unlink()
            raise


def select_deb(archive: Path, destination: Path) -> str:
    """This standalone artifact contains one exact, regular DEB."""
    with ZipFile(archive) as members:
        entries = members.infolist()
        if len(entries) != 1:
            raise ValueError("unexpected standalone archive inventory")
        member = entries[0]
        if (member.orig_filename != MEMBER or S_IFMT(member.external_attr >> 16) not in (0, S_IFREG)
                or not 0 < member.file_size <= DEB_LIMIT):
            raise ValueError("unexpected standalone DEB member")
        digest = sha256()
        remaining = member.file_size
        with members.open(member) as source, destination.open("xb") as target:
            while remaining:
                chunk = source.read(min(remaining, 1024 * 1024))
                if not chunk:
                    raise ValueError("truncated standalone DEB")
                target.write(chunk)
                digest.update(chunk)
                remaining -= len(chunk)
            if source.read(1):
                raise ValueError("oversized standalone DEB")
        return digest.hexdigest()
