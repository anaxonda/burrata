"""Validate receipt parity, package scripts and triggers before loading a runtime."""
import json
from pathlib import Path
import subprocess
import sys
import tarfile

from custody import app_bundle, need, parity_bundle, prefix_abi
import matched_startup_receipt as package


def inspect_control(deb):
    """The exact Tauri package is admissible only with passive control members."""
    with subprocess.Popen(["/usr/bin/dpkg-deb", "--ctrl-tarfile", deb], stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL) as process:
        seen = set()
        size = 0
        try:
            with tarfile.open(fileobj=process.stdout, mode="r|") as archive:
                for member in archive:
                    name = member.name.removeprefix("./")
                    if member.isdir() and name in {"", "."}:
                        continue
                    need(member.isfile() and name in {"control", "md5sums", "conffiles"}
                         and name not in seen, "package maintainer script, trigger or unknown control member")
                    seen.add(name)
                    size += member.size
                    need(size <= 2 * 1024**2, "oversized package control")
            while process.stdout.read(1024**2):
                pass
            need(process.wait(timeout=5) == 0 and "control" in seen, "invalid control archive")
            return sorted(seen)
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()


def inspect(inputs, staged, pins):
    apps = pins["apps"]
    parity = parity_bundle(inputs / "parity.zip", apps)
    (inputs / "parity.zip").unlink()
    need(prefix_abi.hash_file(Path(package.__file__)) == apps["receiptSourceSha256"],
         "wrong app receipt verifier")
    receipts = {}
    control = {}
    for arm in ("A", "B"):
        archive = inputs / f"{arm}.zip"
        receipts[arm], deb = app_bundle(archive, apps[arm]["artifact"], apps, arm, staged)
        need(all(receipts[arm][key] == value for key, value in parity["arms"][arm].items()),
             "DEB receipt differs from green producer verdict")
        archive.unlink()
        control[arm] = inspect_control(deb)
        for field, expected in receipts[arm]["parity"]["package"].items():
            actual = prefix_abi.command("/usr/bin/dpkg-deb", "-f", deb, field).strip()
            need(actual == expected, "DEB control value differs from exact receipt")
    package.compare(receipts["A"], receipts["B"])
    need(control["A"] == control["B"], "package control members differ")
    return {
        "packageParity": True,
        "producerParityArchiveSha256": apps["parity"]["archiveSha256"],
        "controlMembers": control["A"],
        "arms": {arm: {key: receipts[arm][key] for key in ("sourceCommit", "sourceTree", "debSha256", "elfSha256")}
                 for arm in receipts},
    }


if __name__ == "__main__":
    inputs, staged = (Path(value) for value in sys.argv[1:])
    pins = json.loads(Path(__file__).with_name("pins.json").read_bytes())
    print(json.dumps(inspect(inputs, staged, pins), sort_keys=True))
