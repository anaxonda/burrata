"""Admit one manifest DEB from a previously SHA-256-verified matrix ZIP."""
from hashlib import sha256
import re
from stat import S_IFMT, S_IFREG
from zipfile import ZipFile

MANIFEST_CAP = 64 * 1024
MEMBER_CAP = 64
DEB_NAME = re.compile(r"[A-Za-z0-9_.+~-]+\.deb")


def admit_package_member(path):
    with ZipFile(path) as archive:
        members = archive.infolist()
        if not 1 <= len(members) <= MEMBER_CAP:
            raise ValueError("archive inventory exceeds admission bound")
        manifests = [entry for entry in members if entry.orig_filename == "SHA256SUMS.txt"]
        debs = [entry for entry in members if entry.orig_filename.lower().endswith(".deb")]
        if len(manifests) != 1 or len(debs) != 1:
            raise ValueError("expected one manifest and one DEB")
        manifest, deb = manifests[0], debs[0]
        if (not DEB_NAME.fullmatch(deb.orig_filename) or not 0 < manifest.file_size <= MANIFEST_CAP
                or not all(S_IFMT(entry.external_attr >> 16) in (0, S_IFREG)
                           for entry in (manifest, deb))):
            raise ValueError("unsafe manifest or DEB")
        with archive.open(manifest) as stream:
            raw = stream.read(MANIFEST_CAP + 1)
        if len(raw) != manifest.file_size:
            raise ValueError("manifest length mismatch")
    rows = [re.fullmatch(r"([0-9a-f]{64}) [ *](.+)", line) for line in raw.decode("utf-8").splitlines()]
    if not rows or not all(rows):
        raise ValueError("invalid manifest records")
    matching = [row[1] for row in rows if row[2] == deb.orig_filename]
    if len(matching) != 1:
        raise ValueError("expected one exact DEB manifest record")
    return {"manifestSha256": sha256(raw).hexdigest(), "memberName": deb.orig_filename,
            "debSha256": matching[0], "memberBytes": deb.file_size}
