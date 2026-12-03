"""Audit replay of exactly nine Ubuntu snapshot metadata objects. Runs no APT."""
import hashlib
import shutil
import subprocess

CLOSURE = "593ec0e0265b53337f5e1b06b32b90c73dd4ffd013a44bcc2f812b88feb1cf53"
SNAPSHOT = "https://snapshot.ubuntu.com/ubuntu/20261129T000000Z/dists"
RELEASE_SIZES = {"noble": 255850, "noble-updates": 126125, "noble-security": 126127}
COMPONENTS = ("main", "universe")


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def metadata_files(closure):
    for pocket, size in RELEASE_SIZES.items():
        rows = [row for row in closure["indexes"] if row["pocket"] == pocket]
        if sorted(row["component"] for row in rows) != sorted(COMPONENTS):
            raise ValueError("snapshot index set")
        release_hash, = {row["inReleaseSha256"] for row in rows}
        yield f"{pocket}/InRelease", f"{pocket}.InRelease", size, release_hash
        for row in rows:
            component = row["component"]
            if row["index"] != f"{component}/binary-amd64/Packages.xz":
                raise ValueError("snapshot index path")
            name = f"{pocket}{'.universe' if component == 'universe' else ''}.Packages.xz"
            yield f"{pocket}/{row['index']}", name, row["bytes"], row["sha256"]


def materialize(root, keyring, closure, command=subprocess.run):
    for sub in ("gnupg", "signed"):
        (root / sub).mkdir(mode=0o700)
    shutil.copyfile(keyring, root / "ubuntu-archive-2018.gpg")
    for remote, local, size, digest in metadata_files(closure):
        target = root / "signed" / local
        command(["/usr/bin/curl", "-q", "--silent", "--show-error", "--fail",
                 "--proto", "=https", "--max-time", "30", "--max-filesize", str(size),
                 "--output", str(target), f"{SNAPSHOT}/{remote}"],
                check=True, timeout=32, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL, env={"PATH": "/usr/bin:/bin", "LC_ALL": "C"})
        if not target.is_file() or target.stat().st_size != size or sha(target.read_bytes()) != digest:
            raise ValueError("snapshot metadata bytes")
