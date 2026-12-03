"""Verify and retain the AppImage from one exact GitHub release artifact ZIP."""
import hashlib
import json
from pathlib import Path
import re
import shutil
import stat
import sys
import tempfile
import zipfile

COMMIT = "f58bf0bb8b16873a454aa0bb55eff043695fa513"
LABEL = "linux-x64"
RESERVE = 4 * 1024**3
METADATA = ("SHA256SUMS.txt", "artifact-inventory.json", "appimage-smoke-evidence.json")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def verify(archive, metadata, output, reserve=RESERVE):
    require(metadata["name"] == f"burrata-{LABEL}-{COMMIT}", "Unexpected artifact name")
    require(metadata["workflow_run"]["head_sha"] == COMMIT, "Wrong workflow SHA")
    require(not metadata["expired"], "Expired artifact")
    require(metadata["size_in_bytes"] == archive.stat().st_size, "Archive size mismatch")
    require(not output.exists(), "Output already exists")
    with archive.open("rb") as source:
        archive_hash = hashlib.file_digest(source, "sha256").hexdigest()
        require(metadata["digest"] == f"sha256:{archive_hash}", "GitHub archive digest mismatch")
        source.seek(0)
        with zipfile.ZipFile(source) as bundle:
            candidates = [member for member in bundle.infolist() if member.filename.lower().endswith(".appimage")]
            require(len(candidates) == 1, "Expected exactly one AppImage member")
            image = candidates[0]
            match = re.fullmatch(r"installers/([A-Za-z0-9_.+-]+\.AppImage)", image.filename)
            require(match is not None, "Unexpected AppImage member path")
            filename = match[1]
            retained = {name: bundle.getinfo(name) for name in METADATA}
            for member in (*retained.values(), image):
                require(bundle.namelist().count(member.filename) == 1, "Duplicate retained member")
                kind = stat.S_IFMT(member.external_attr >> 16)
                require(not member.is_dir() and kind in (0, stat.S_IFREG), "Nonregular retained member")
            require(all(member.file_size <= 1024**2 for member in retained.values()), "Oversized receipt metadata")
            evidence = {name: bundle.read(member) for name, member in retained.items()}
            manifest = evidence["SHA256SUMS.txt"].decode()
            entries = [
                line for line in manifest.splitlines()
                if line[66:] == image.filename and line[64:66] in ("  ", " *")
            ]
            require(len(entries) == 1 and re.fullmatch(r"[0-9a-f]{64}", entries[0][:64]), "Missing or ambiguous AppImage manifest entry")
            expected = entries[0][:64]
            inventory = json.loads(evidence["artifact-inventory.json"])
            require((inventory["commit"], inventory["label"], inventory["target"]) == (COMMIT, LABEL, "x86_64-unknown-linux-gnu"), "Inventory provenance mismatch")
            packages = [item for item in inventory["artifacts"] if item["file"].lower().endswith(".appimage")]
            require(len(packages) == 1 and (packages[0]["file"], packages[0]["sha256"], packages[0]["bytes"]) == (filename, expected, image.file_size), "Inventory AppImage mismatch")
            require(json.loads(evidence["appimage-smoke-evidence.json"])["status"] == "passed", "AppImage smoke did not pass")
            require(shutil.disk_usage(output.parent).free >= reserve + image.file_size + sum(map(len, evidence.values())) + 65536, "Insufficient disk reserve")
            with tempfile.TemporaryDirectory(dir=output.parent) as scratch:
                staged = Path(scratch) / "verified"
                staged.mkdir(mode=0o700)
                digest = hashlib.sha256()
                with bundle.open(image) as member, (staged / filename).open("xb") as dest:
                    for chunk in iter(lambda: member.read(1024**2), b""):
                        digest.update(chunk)
                        dest.write(chunk)
                require(digest.hexdigest() == expected, "AppImage publisher digest mismatch")
                for name, content in evidence.items():
                    (staged / name).write_bytes(content)
                receipt = {
                    "sourceCommit": COMMIT, "runId": metadata["workflow_run"]["id"],
                    "artifactId": metadata["id"], "artifactName": metadata["name"],
                    "githubArchiveSha256": archive_hash, "githubArchiveBytes": archive.stat().st_size,
                    "appImage": filename, "appImageSha256": expected, "appImageBytes": image.file_size,
                }
                (staged / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
                staged.rename(output)
    return receipt


if __name__ == "__main__":
    archive, metadata, output = map(Path, sys.argv[1:])
    print(json.dumps(verify(archive, json.loads(metadata.read_text()), output), indent=2))
