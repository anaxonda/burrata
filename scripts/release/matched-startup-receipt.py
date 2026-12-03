"""Record the unique private DEB and its main executable without installing it."""
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tarfile

MAX_DEB = 512 * 1024 * 1024
MAX_ELF = 256 * 1024 * 1024
MAX_EXPANDED = 2 * 1024 * 1024 * 1024


def need(condition, message):
    if not condition:
        raise ValueError(message)


def command(*args):
    return subprocess.check_output(args, text=True).strip()


def hash_file(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def main_elf(deb):
    with subprocess.Popen(["dpkg-deb", "--fsys-tarfile", deb], stdout=subprocess.PIPE) as proc:
        try:
            found, seen = None, 0
            with tarfile.open(fileobj=proc.stdout, mode="r|") as tar:
                for member in tar:
                    seen += member.size
                    need(seen <= MAX_EXPANDED, "expanded package exceeds bound")
                    if member.name.removeprefix("./") != "usr/bin/burrata":
                        continue
                    need(found is None and member.isfile() and member.mode & 0o111
                         and 64 <= member.size <= MAX_ELF, "invalid or duplicate Burrata executable")
                    stream = tar.extractfile(member)
                    header = stream.read(64)
                    need(header[:6] == b"\x7fELF\x02\x01" and struct.unpack_from("<H", header, 18)[0] == 62,
                         "Burrata executable is not x86-64 ELF")
                    digest = hashlib.sha256(header)
                    while chunk := stream.read(1024 * 1024):
                        digest.update(chunk)
                    found = digest.hexdigest()
            while proc.stdout.read(1024 * 1024):
                pass
            need(proc.wait() == 0 and found is not None, "incomplete package executable")
            return found
        finally:
            if proc.poll() is None:
                proc.kill()


TARGET = "x86_64-unknown-linux-gnu"
SOURCES = {
    "A": ("61476387a2f0d38ecc0bf2d7d21d1db6cb81eea1", "f377e72675599633cf9d42743efc11dbac71e1f4"),
    "B": ("395391d6dfd2850464c801b85f6b18230e3c048e", "8621884ab039ac1a109986dddc0b4195dca2e758"),
}


def digest_bytes(value):
    return hashlib.sha256(value).hexdigest()


def checked_identity(arm, commit, tree):
    need(SOURCES.get(arm) == (commit, tree), "wrong matched source")


def packaged_dependency_digest():
    """Hash actual staged runtime bytes, including resources used by the DEB."""
    root = Path("src-tauri/resources")
    entries = []
    for path in sorted(root.rglob("*")):
        if path.is_symlink():
            entries.append((path.relative_to(root).as_posix(), "symlink", str(path.readlink())))
        elif path.is_file():
            entries.append((path.relative_to(root).as_posix(), "file", hash_file(path)))
    need(bool(entries), "missing packaged runtime resources")
    return digest_bytes(json.dumps(entries, separators=(",", ":")).encode())


def select_deb(installer_dir):
    need(installer_dir.is_dir() and not installer_dir.is_symlink(), "unexpected DEB output directory")
    items = list(installer_dir.iterdir())
    need(not any(item.is_symlink() for item in items), "symlink in DEB output directory")
    candidates = [item for item in items if item.suffix.lower() == ".deb"]
    need(len(candidates) == 1, "expected exactly one DEB")
    deb = candidates[0]
    need(deb.name == "Burrata_0.1.66_amd64.deb" and deb.is_file()
         and 0 < deb.stat().st_size <= MAX_DEB, "unexpected DEB member")
    return deb


def write_receipt():
    arm, commit, tree = (os.environ[name] for name in ("ARM", "SOURCE_COMMIT", "SOURCE_TREE"))
    checked_identity(arm, commit, tree)
    need(command("git", "rev-parse", "HEAD") == commit and command("git", "rev-parse", "HEAD^{tree}") == tree,
         "wrong checkout")
    installer_dir = Path(f"src-tauri/target/{TARGET}/release/bundle/deb")
    deb = select_deb(installer_dir)
    package = {field: command("dpkg-deb", "-f", str(deb), field) for field in
               ("Package", "Version", "Architecture", "Depends", "Pre-Depends", "Recommends", "Conflicts", "Provides")}
    need((package["Package"], package["Version"], package["Architecture"]) == ("burrata", "0.1.66", "amd64")
         and bool(package["Depends"]), "unexpected DEB control")
    tools = {"rustc": command("rustc", "-Vv"), "cargo": command("cargo", "-V"),
             "node": command("node", "-v"), "npm": command("npm", "-v"),
             "python": sys.version.split()[0], "cc": command("cc", "--version").splitlines()[0],
             "ld": command("ld", "--version").splitlines()[0]}
    need(tools["rustc"].splitlines()[0] == "rustc 1.100.1 (20ddd0171 2026-11-25)"
         and tools["node"] == "v24.21.0" and tools["python"] == "3.13.11", "wrong compiler or build tool")
    source_manifest = Path(__file__).with_name("matched-startup-source.sha256")
    subprocess.run(["sha256sum", "--strict", "-c", source_manifest], check=True)
    inventory = command("dpkg-query", "-W", "-f=${db:Status-Abbrev}\t${Package}\t${Architecture}\t${Version}\n")
    installed = sorted(row for row in inventory.splitlines() if row.startswith("ii "))
    need(bool(installed), "missing dependency inventory")
    out = Path(os.environ["RUNNER_TEMP"]) / "matched-startup"
    parity = {
        "target": TARGET, "feature": "held-startup-observer", "profile": "release", "locked": True,
        "flags": {key: os.environ.get(key, "") for key in (
            "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_PROFILE_RELEASE_LTO",
            "CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "CARGO_PROFILE_RELEASE_OPT_LEVEL",
            "CARGO_INCREMENTAL", "CFLAGS", "CXXFLAGS", "LDFLAGS", "CC", "CXX", "AR",
        )},
        "tools": tools, "package": package, "sourceManifestSha256": hash_file(source_manifest),
        "installedDependenciesSha256": digest_bytes("\n".join(installed).encode()),
        "packagedDependenciesSha256": packaged_dependency_digest(),
        "workflowSha": os.environ["GITHUB_WORKFLOW_SHA"],
    }
    receipt = {"arm": arm, "sourceCommit": commit, "sourceTree": tree, "parity": parity,
               "runId": int(os.environ["GITHUB_RUN_ID"]), "attempt": int(os.environ["GITHUB_RUN_ATTEMPT"]),
               "imageVersion": os.environ.get("ImageVersion"), "debMember": deb.name,
               "debBytes": deb.stat().st_size, "debSha256": hash_file(deb), "elfSha256": main_elf(deb)}
    out.mkdir(mode=0o700)
    shutil.copyfile(deb, out / deb.name)
    need(hash_file(out / deb.name) == receipt["debSha256"], "staged DEB digest mismatch")
    (out / "receipt.json").write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n")


PARITY_FIELDS = {
    "target", "feature", "profile", "locked", "flags", "tools", "package", "sourceManifestSha256",
    "installedDependenciesSha256", "packagedDependenciesSha256", "workflowSha",
}


def compare(a, b):
    for arm, item in zip(("A", "B"), (a, b), strict=True):
        need(item["arm"] == arm and item["attempt"] == 1 and type(item["runId"]) is int
             and item["runId"] > 0 and item["parity"].keys() == PARITY_FIELDS,
             "wrong arm or build invocation")
        checked_identity(arm, item["sourceCommit"], item["sourceTree"])
        parity = item["parity"]
        need((parity["target"], parity["feature"], parity["profile"], parity["locked"])
             == (TARGET, "held-startup-observer", "release", True), "unexpected package build flags")
        need(re.fullmatch(r"[0-9a-f]{40}", parity["workflowSha"]) is not None
             and all(re.fullmatch(r"[0-9a-f]{64}", digest) is not None for digest in
                     (item["debSha256"], item["elfSha256"], parity["sourceManifestSha256"],
                      parity["installedDependenciesSha256"], parity["packagedDependenciesSha256"])),
             "unbound package or build input")
    need(a["runId"] == b["runId"], "different build runs")
    mismatches = sorted(key for key in a["parity"].keys() | b["parity"].keys()
                        if a["parity"].get(key) != b["parity"].get(key))
    need(not mismatches, "A/B parity mismatch in " + ", ".join(mismatches))
    need(a["debSha256"] != b["debSha256"] and a["elfSha256"] != b["elfSha256"], "aliased arm packages")


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--compare":
        compare(*(json.loads(Path(path).read_bytes()) for path in sys.argv[2:]))
    else:
        need(len(sys.argv) == 1, "expected zero arguments or --compare A B")
        write_receipt()
