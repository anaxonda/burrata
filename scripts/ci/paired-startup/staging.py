"""Pure staging controls for the held disposable job. No network or installer."""
from dataclasses import dataclass
from hashlib import sha256
from pathlib import Path, PurePosixPath
from stat import S_IFDIR, S_IFMT, S_IFREG
from typing import BinaryIO
from zipfile import ZipFile
import re


@dataclass(frozen=True)
class Archive:
    run: int
    artifact: int
    commit: str
    size: int
    digest: str
    branch: str


ARCHIVES = {
    "B": Archive(
        46923819472,
        15635610606,
        "7c0865bb84ec856632c3641a02fe6f15b8e5a9da",
        923994899,
        "8fb8e4a5bc37709d93b9fe8fb9ebad145c4e8b51249d22a5957014d1f223d816",
        "codex4-step-b-reader-qualification",
    ),
    "C": Archive(
        47197833839,
        15775066803,
        "abb62185e8f1325647a497a9db7a89bbb18bd409",
        924079467,
        "964d8fb46fd0ff433b2c4d20f6ef96e1385b28f9a469c44d0dace3a738eb2754",
        "codex4-step-c-wire-qualification",
    ),
}
DEB_LIMIT = 1024 ** 3
MANIFEST_LIMIT = 16 * 1024


def verify_metadata(pin: Archive, meta: dict) -> None:
    run = meta.get("workflow_run") if isinstance(meta, dict) else None
    if not isinstance(run, dict) or meta.get("expired") is not False:
        raise ValueError("artifact identity mismatch")
    identifiers = (meta.get("id"), run.get("id"), meta.get("size_in_bytes"))
    if (any(type(value) is not int for value in identifiers)
            or identifiers != (pin.artifact, pin.run, pin.size)
            or run.get("head_sha") != pin.commit
            or run.get("head_branch") != pin.branch
            or any(type(run.get(key)) is not int or run[key] != 1418340341
                   for key in ("repository_id", "head_repository_id"))
            or meta.get("name") != f"burrata-linux-{pin.commit}"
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
    """Only write one regular DEB to an explicitly chosen owned path."""
    with ZipFile(archive) as members:
        seen = set()
        for member in members.infolist():
            name = member.orig_filename
            clean = name.removesuffix("/")
            parts = PurePosixPath(clean).parts
            kind = S_IFMT(member.external_attr >> 16)
            if (not parts or "/".join(parts) != clean or ".." in parts or "\\" in name
                    or any(ord(char) < 32 for char in name) or clean in seen
                    or kind not in (0, S_IFDIR if member.is_dir() else S_IFREG)):
                raise ValueError("unsafe or duplicate archive member")
            seen.add(clean)
        debs = [m for m in members.infolist() if m.filename.lower().endswith(".deb")]
        if len(debs) != 1 or "/" in debs[0].filename or not 0 < debs[0].file_size <= DEB_LIMIT:
            raise ValueError("ambiguous or oversized DEB")
        deb = debs[0]
        manifest = members.getinfo("SHA256SUMS.txt")
        if not 0 < manifest.file_size <= MANIFEST_LIMIT:
            raise ValueError("invalid manifest size")
        with members.open(manifest) as stream:
            raw = stream.read(MANIFEST_LIMIT + 1)
        if len(raw) != manifest.file_size:
            raise ValueError("manifest length mismatch")
        hashes = []
        for line in raw.decode("utf-8").splitlines():
            match = re.fullmatch(r"([0-9a-f]{64}) [ *](.+)", line)
            if not match:
                raise ValueError("invalid manifest record")
            if match[2] == deb.filename:
                hashes.append(match[1])
        if len(hashes) != 1:
            raise ValueError("missing or ambiguous DEB digest")
        with members.open(deb) as stream:
            receive(stream, destination, deb.file_size, hashes[0])
        return hashes[0]
