"""Seal one reviewed media payload and compare complete arm resource inventories."""
from contextlib import contextmanager
from hashlib import sha256
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
from zipfile import ZipFile

from browser_host import DEB_PATHS, PINS, RESOURCE, admit, file_row
from acquire import ARTIFACT, DIGEST, HEAD, JOB, RUN, SIZE, SOURCE, TREE, require

MEDIA_INVENTORY = "f3af07e6993300d1f83f9efd30a22ee6b22690179be6b033cd76ded7b71cad5b"
TARGET = "x86_64-unknown-linux-gnu"
MEDIA = f"tools/{TARGET}"
RESOURCES = "usr/lib/Burrata/resources"
DEB = "Burrata_0.1.66_amd64.deb"
APP = "usr/bin/burrata"
CAP = 2 * 1024**3
SEAL_CAP = 300_000_000
JSON_CAP = 4 * 1024**2
FILES = frozenset({
    "ffmpeg", "ffprobe", "node", "yt-dlp", "fpcalc", "LICENSE", "FFMPEG_LICENSE.txt",
    "FFMPEG_BUILD_INFO.txt", "FFMPEG_BUILD_CONFIGURATION.json", "MEDIA_SOURCE_INVENTORY.json",
    "LAME_LICENSE.txt", "OPUS_LICENSE.txt", "ZLIB_LICENSE.txt", "OPENSSL_LICENSE.txt",
    "LOCKED_TOOLS.json", "YT_DLP_LICENSE.txt", "YT_DLP_THIRD_PARTY_LICENSES.txt",
    "LOCKED_FPCALC.json", "CHROMAPRINT_LICENSE.md", "LGPL-2.1.txt",
    "sources/ffmpeg-8.1.3.tar.xz", "sources/lame-3.100.tar.gz", "sources/opus-1.6.1.tar.gz",
    "sources/zlib-1.3.2.tar.gz", "sources/openssl-3.5.9.tar.gz", "sources/chromaprint-1.5.1.tar.gz",
    "build-recipe/build-media-tools-common.py", "build-recipe/build-linux-media-tools.py",
    "build-recipe/test-media-tools.py", "build-recipe/locked-tools.json",
})
KNOWN_HELPERS = {"burrata-browser-host", "burrata-mcp", "burrata-recognize"}
PRODUCER = {"run": RUN, "job": JOB, "head": HEAD, "sourceCommit": SOURCE, "sourceTree": TREE,
            "artifact": ARTIFACT, "zipSha256": DIGEST, "zipBytes": SIZE}


def hash_stream(source, output=None):
    digest = sha256()
    while block := source.read(1024**2):
        digest.update(block)
        if output is not None:
            output.write(block)
    return digest.hexdigest()


def digest(path):
    with path.open("rb") as source:
        return hash_stream(source)


def read_json(path):
    require(path.is_file() and not path.is_symlink() and 0 < path.stat().st_size <= JSON_CAP,
            "invalid evidence JSON")
    return json.loads(path.read_bytes())


def write_json(path, value):
    data = json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n"
    require(len(data.encode()) <= JSON_CAP, "evidence JSON exceeds bound")
    with path.open("x") as target:
        target.write(data)


def safe_name(name):
    path = PurePosixPath(name)
    require(name and chr(92) not in name and all(ord(char) >= 32 and ord(char) != 127 for char in name) and path.as_posix() == name
            and not path.is_absolute() and ".." not in path.parts, "unsafe member path")
    return path


@contextmanager
def deb_members(deb):
    env = {"PATH": "/usr/bin:/bin", "LANG": "C"}
    with subprocess.Popen(["/usr/bin/timeout", "--kill-after=3s", "90s",
                           "/usr/bin/dpkg-deb", "--fsys-tarfile", deb], env=env,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as process:
        try:
            with tarfile.open(fileobj=process.stdout, mode="r|") as tar:
                yield tar
            while process.stdout.read(1024**2):
                pass
            require(process.wait(timeout=5) == 0, "DEB payload stream failed")
        finally:
            if process.poll() is None:
                process.kill()


def scan_archive(tar, take=None):
    rows = {}
    total = 0
    for member in tar:
        name = member.name.removeprefix("./").rstrip("/")
        if name in ("", ".") and member.isdir():
            continue
        safe_name(name)
        require(name not in rows and len(rows) < 30_000, "duplicate or oversized member inventory")
        mode = member.mode
        require(member.issym() or not mode & 0o6002, "unsafe member permissions")
        if member.isdir():
            row = {"kind": "directory", "mode": mode}
        elif member.issym():
            link = member.linkname
            require(link and not PurePosixPath(link).is_absolute(), "unsafe symlink target")
            row = {"kind": "symlink", "mode": mode, "target": link}
        else:
            require(member.isfile(), "unsupported archive member type")
            total += member.size
            require(total <= CAP and member.size <= SEAL_CAP, "expanded member exceeds bound")
            dest = take(name) if take is not None else None
            with tar.extractfile(member) as source:
                if dest is not None:
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    with dest.open("xb") as output:
                        value = hash_stream(source, output)
                    dest.chmod(mode)
                else:
                    value = hash_stream(source)
            row = {"kind": "file", "mode": mode, "bytes": member.size, "sha256": value}
        rows[name] = row
    return rows


def media_entries(rows, prefix):
    return {name[len(prefix) + 1:]: row for name, row in rows.items()
            if name.startswith(prefix + "/") and row["kind"] != "directory"}


def verify_media(root, lock_path):
    lock = read_json(lock_path)
    record = read_json(root / "LOCKED_TOOLS.json")
    config = read_json(root / "FFMPEG_BUILD_CONFIGURATION.json")
    src_inventory = read_json(root / "MEDIA_SOURCE_INVENTORY.json")
    records = {item["name"]: item for item in src_inventory["sources"]}
    require(set(records) == {"ffmpeg", "lame", "opus", "zlib", "openssl"} and len(records) == len(src_inventory["sources"]),
            "unexpected corresponding-source inventory")
    for name, item in records.items():
        pinned = lock["ffmpeg"]["source"] if name == "ffmpeg" else lock[name]
        relative = f"sources/{item['file']}"
        require(relative in FILES and item["sha256"] == pinned["sha256"]
                and item["url"] == pinned["url"] and digest(root / relative) == pinned["sha256"],
                "corresponding-source mismatch")
    tls = lock["ffmpeg"]["tlsBackends"][TARGET]
    require(record["target"] == config["target"] == TARGET and config["version"] == lock["ffmpeg"]["version"]
            and config["tls"] == tls and set(lock["ffmpeg"]["configureCommon"] + [tls["flag"]]) <= set(config["configure"]),
            "locked media configuration mismatch")
    hashes = record["sha256"]
    for name, field in (("ffmpeg","ffmpegExecutable"), ("ffprobe","ffprobeExecutable"),
                        ("node","nodeExecutable"), ("yt-dlp","ytDlpExecutable"),
                        ("FFMPEG_BUILD_CONFIGURATION.json","ffmpegBuildConfiguration"),
                        ("MEDIA_SOURCE_INVENTORY.json","mediaSourceInventory")):
        require(digest(root / name) == hashes[field], "locked executable or provenance drift")
    require(digest(root / "yt-dlp") == lock["ytDlp"]["sha256"][TARGET], "yt-dlp upstream digest mismatch")
    for path in (name for name in FILES if name.startswith("build-recipe/")):
        recipe = Path(path).name
        require(digest(root / path) == hashes["buildRecipe"][recipe]
                and digest(root / path) == digest(lock_path.parent / recipe), "media build recipe mismatch")
    fpcalc = lock["fpcalc"]
    fp_asset = fpcalc["binaryAssets"][TARGET]
    fp_record = read_json(root / "LOCKED_FPCALC.json")
    require(fp_record["target"] == TARGET and fp_record["version"] == fpcalc["version"]
            and fp_record["binary"]["sha256"] == digest(root / "fpcalc") == fp_asset["binarySha256"]
            and fp_record["binary"]["archiveSha256"] == fp_asset["sha256"]
            and fp_record["source"]["archive"] == "sources/chromaprint-1.5.1.tar.gz"
            and fp_record["source"]["commit"] == fpcalc["sourceCommit"]
            and fp_record["source"]["url"] == fpcalc["sourceArchive"]["url"]
            and fp_record["source"]["sha256"] == digest(root / "sources/chromaprint-1.5.1.tar.gz") == fpcalc["sourceArchive"]["sha256"]
            and digest(root / fpcalc["licenseText"]["file"]) == fpcalc["licenseText"]["sha256"],
            "Linux fpcalc source, binary or license mismatch")


def seal(archive, out, lock):
    require(archive.stat().st_size == SIZE and digest(archive) == DIGEST, "Arm A ZIP mismatch")
    out.mkdir(mode=0o700)
    media_root = out / "media"
    media_root.mkdir()
    local_deb = out / DEB
    with ZipFile(archive) as bundle:
        items = bundle.infolist()
        require(len(items) == 2 and {entry.orig_filename for entry in items} == {DEB, "receipt.json"}
                and all(stat.S_IFMT(entry.external_attr >> 16) in (0, stat.S_IFREG) for entry in items),
                "unexpected Arm A ZIP inventory")
        require(0 < bundle.getinfo("receipt.json").file_size <= 8192
                and 0 < bundle.getinfo(DEB).file_size <= SEAL_CAP, "invalid Arm A member bounds")
        receipt = json.loads(bundle.read("receipt.json"))
        require(receipt["arm"] == "A" and receipt["runId"] == RUN and receipt["attempt"] == 1
                and receipt["sourceCommit"] == SOURCE and receipt["sourceTree"] == TREE
                and receipt["parity"]["workflowSha"] == HEAD and receipt["debMember"] == DEB
                and receipt["debBytes"] == bundle.getinfo(DEB).file_size, "wrong media origin receipt")
        with bundle.open(DEB) as source, local_deb.open("xb") as target:
            require(hash_stream(source,target) == receipt["debSha256"], "Arm A DEB digest mismatch")
    prefix = f"{RESOURCES}/{MEDIA}"
    def select(path):
        for role, original in DEB_PATHS.items():
            if path == original:
                return out / role
        if path.startswith(prefix + "/") and path[len(prefix)+1:] in FILES:
            return media_root / path[len(prefix)+1:]
        return None

    with deb_members(local_deb) as tar:
        rows = scan_archive(tar, select)
    require(rows[APP]["sha256"] == receipt["elfSha256"], "Arm A ELF mismatch")
    for role in PINS:
        require(rows[DEB_PATHS[role]] == browser_row(role) and file_row(out / role) == PINS[role],
                f"Arm A browser host mismatch: {role}")
    media = media_entries(rows, prefix)
    require(set(media) - KNOWN_HELPERS == FILES
            and all(media[name]["kind"] == "file" and media[name]["bytes"] > 0 for name in FILES),
            "missing or unexpected shared media inputs")
    pinned_media = {name: media[name] for name in sorted(FILES)}
    require(sha256(json.dumps(pinned_media, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
            == MEDIA_INVENTORY, "media differs from verified matched-run inventory")
    verify_media(media_root, lock)
    layer = out / "media.tar.gz"
    with tarfile.open(layer, "w:gz") as tar:
        for name in sorted(FILES):
            tar.add(media_root / name, arcname=name, recursive=False)
        for role in PINS:
            tar.add(out / role, arcname=role, recursive=False)
            (out / role).unlink()
    require(0 < layer.stat().st_size <= SEAL_CAP, "sealed archive exceeds bound")
    write_json(out / "seal.json", {
        "version":2, "producer": PRODUCER, "debSha256":receipt["debSha256"],
        "elfSha256":receipt["elfSha256"], "archiveSha256":digest(layer),
        "members":pinned_media,
        "browserHosts":{role:browser_row(role) for role in PINS},
    })
    shutil.rmtree(media_root)
    local_deb.unlink()


def browser_row(role):
    mode, size, digest_value = PINS[role]
    return {"kind": "file", "mode": mode, "bytes": size, "sha256": digest_value}


def sealed_manifest(sealed, expected):
    manifest = sealed / "seal.json"
    require(not manifest.is_symlink() and digest(manifest) == expected, "wrong runtime seal")
    evidence = read_json(manifest)
    require(evidence["version"] == 2 and evidence["producer"] == PRODUCER
            and evidence["browserHosts"] == {role: browser_row(role) for role in PINS},
            "wrong sealed runtime origin")
    return evidence


def consume(sealed, destination, expected, lock):
    layer = sealed / "media.tar.gz"
    require({p.name for p in sealed.iterdir()} == {"seal.json", "media.tar.gz"}
            and layer.is_file() and not layer.is_symlink() and 0 < layer.stat().st_size <= SEAL_CAP, "sealed media receipt mismatch")
    evidence = sealed_manifest(sealed, expected)
    require(set(evidence["members"]) == FILES and digest(layer) == evidence["archiveSha256"],
            "sealed media producer or archive mismatch")
    destination.mkdir(parents=True, exist_ok=False)
    with tarfile.open(layer, "r|gz") as tar:
        rows = scan_archive(tar, lambda name: destination / name if name in FILES else None)
    require(rows == evidence["members"] | evidence["browserHosts"], "sealed runtime member mismatch")
    verify_media(destination, lock)


def stage_inventory(root):
    rows = {}
    for path in sorted(root.rglob("*")):
        name = path.relative_to(root).as_posix()
        safe_name(name)
        mode = stat.S_IMODE(path.lstat().st_mode)
        require(len(rows) < 30_000 and (path.is_symlink() or not mode & 0o6002),
                "unsafe or oversized staged resources")
        if path.is_symlink():
            target = path.readlink()
            require(not target.is_absolute() and path.resolve(strict=True).is_relative_to(root.resolve()),
                    "escaping staged resource link")
            rows[name] = {"kind": "symlink", "mode": mode, "target": str(target)}
        elif path.is_file():
            rows[name] = {"kind": "file", "mode": mode, "bytes": path.stat().st_size, "sha256": digest(path)}
        else:
            require(path.is_dir(), "unexpected staged resource type")
            rows[name] = {"kind": "directory", "mode": mode}
    return rows


def arm_inventory(sealed, expected, resources, bundle, out):
    seal_doc = sealed_manifest(sealed, expected)
    receipt = read_json(bundle / "receipt.json")
    deb = bundle / DEB
    require(deb.stat().st_size == receipt["debBytes"] and digest(deb) == receipt["debSha256"],
            "arm package differs from provenance")
    staged = stage_inventory(resources)
    with deb_members(deb) as tar:
        members = scan_archive(tar)
    require(members[APP]["sha256"] == receipt["elfSha256"], "arm ELF provenance mismatch")
    require({k: v for k, v in media_entries(staged, MEDIA).items() if k in FILES} == seal_doc["members"]
            and {k: v for k, v in media_entries(members, f"{RESOURCES}/{MEDIA}").items() if k in FILES}
            == seal_doc["members"], "sealed media changed in staging or the DEB")
    require(staged.get(RESOURCE) == browser_row("resource-browser-host")
            and all(members.get(path) == browser_row(role) for role, path in DEB_PATHS.items()),
            "browser host role changed in staging or the DEB")
    require(bool(media_entries(members, RESOURCES)), "missing packaged resource tree")
    out.mkdir(mode=0o700)
    write_json(out / "inventory.json", {
        "receipt":receipt,"mediaSealSha256":expected,"stagedResources":staged,"debMembers":members,
    })


def compare_arms(left, right, seal_digest, receipt_comparator):
    for evidence in (left, right):
        require(evidence["mediaSealSha256"] == seal_digest, "wrong shared media seal")
    receipt_comparator(left["receipt"], right["receipt"])
    require(left["stagedResources"] == right["stagedResources"], "complete staged resources differ")
    a, b = (item["debMembers"] for item in (left, right))
    require(a.keys() == b.keys() and APP in a, "DEB member inventories differ")
    for name in a:
        if name == APP:
            for row, evidence in ((a[name], left), (b[name], right)):
                require(row["kind"] == "file" and row["sha256"] == evidence["receipt"]["elfSha256"],
                        "unbound distinct app executable")
            require(a[name]["mode"] == b[name]["mode"] and a[name]["sha256"] != b[name]["sha256"],
                    "app executable exception differs from intended scope")
        else:
            require(a[name] == b[name], f"DEB member mismatch: {name}")


if __name__ == "__main__":
    op, *paths = sys.argv[1:]
    if op == "seal":
        seal(*(Path(p) for p in paths))
    elif op == "consume":
        sealed, destination, expected, lock = paths
        consume(Path(sealed), Path(destination), expected, Path(lock))
    elif op == "admit-browser-host":
        sealed, expected, resources, release = paths
        seal_doc = sealed_manifest(Path(sealed), expected)
        layer = Path(sealed) / "media.tar.gz"
        require(layer.is_file() and not layer.is_symlink() and 0 < layer.stat().st_size <= SEAL_CAP
                and digest(layer) == seal_doc["archiveSha256"], "wrong runtime archive at admission")
        with TemporaryDirectory(prefix="browser-host-") as name:
            copies = Path(name)
            with tarfile.open(layer, "r|gz") as tar:
                rows = scan_archive(tar, lambda member: copies / member if member in PINS else None)
            require(rows == seal_doc["members"] | seal_doc["browserHosts"], "wrong runtime members at admission")
            admit(copies, Path(resources), Path(release))
    elif op == "arm":
        sealed, expected, resources, bundle, out = paths
        arm_inventory(Path(sealed), expected, Path(resources), Path(bundle), Path(out))
    elif op == "compare":
        import runpy
        left, right, expected, receipt_program, verdict = paths
        a, b = read_json(Path(left)), read_json(Path(right))
        run_id, workflow = int(os.environ["GITHUB_RUN_ID"]), os.environ["GITHUB_WORKFLOW_SHA"]
        require(all(row["receipt"]["runId"] == run_id and row["receipt"]["parity"]["workflowSha"] == workflow
                    for row in (a, b)), "wrong hosted arm run")
        try:
            compare_arms(a, b, expected, runpy.run_path(receipt_program)["compare"])
        except ValueError:
            write_json(Path(verdict), {"status":"failed", "runId":run_id, "workflowSha":workflow,
                                      "mediaSealSha256":expected, "reason":"matched-parity-refused"})
            raise
        write_json(Path(verdict), {"status":"passed", "runId":run_id,"workflowSha":workflow,
                                  "arms":{row["receipt"]["arm"]:{key:row["receipt"][key] for key in
                                          ("sourceCommit","sourceTree","debSha256","elfSha256")} for row in (a,b)}, "completeStagedParity":True, "completeDebMemberParity":True,
                                  "receiptParity":True, "appElfDifferenceOnly":True, "mediaSealSha256":expected})
    else:
        raise ValueError("unknown shared-runtime command")
