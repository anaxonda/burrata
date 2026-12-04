"""Held loader-only admission in the qualified installer runner."""
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import subprocess
import sys

from custody import admit_abi, extract_prefix, need, prefix_abi, prefix_bundle
from inspect_inputs import inspect

HERE = Path(__file__).resolve().parent
STATUS = Path("/var/lib/dpkg/status")
RUNNER_VERSION = "20261129.378.1"
REQUIRED = {
    "libgtk-3-0", "libwebkit2gtk-4.1-0", "libasound2", "gstreamer1.0-plugins-good",
    "gstreamer1.0-plugins-bad", "gstreamer1.0-libav",
}


def verify_runner(env):
    need(env.get("ImageOS") == "ubuntu22" and env.get("ImageVersion") == RUNNER_VERSION
         and env.get("RUNNER_OS") == "Linux" and env.get("RUNNER_ARCH") == "X64",
         "unqualified installer runner image")


def inventory_digest(rows):
    packages = {}
    for row in rows.splitlines():
        name, version, architecture = row.split("\t")
        need(name and version and architecture and (name, architecture) not in packages,
             "invalid installer dependency inventory")
        packages[name, architecture] = version
    need(all((name, "amd64") in packages for name in REQUIRED), "missing installer runtime dependency")
    return sha256("\n".join(sorted(rows.splitlines())).encode()).hexdigest()


def reject_system_preload(path=Path("/etc/ld.so.preload")):
    try:
        path.lstat()
    except FileNotFoundError:
        return
    raise ValueError("system loader preload path is present")


def passive_elf(path):
    reject_system_preload()
    dynamic = prefix_abi.command("/usr/bin/readelf", "-dW", path)
    need("Dynamic section at offset" in dynamic, "missing ELF dynamic table")
    need(re.search(r"^\s*0x0*(?:6ffffefb|6ffffefc)\s", dynamic, re.MULTILINE | re.IGNORECASE) is None,
         "ELF dynamic audit tag refused")


def passive_weston(staged, pins):
    reject_system_preload()
    receipt_path = staged / "prefix-receipt.json"
    prefix = prefix_abi.PREFIX
    need(prefix_abi.hash_file(receipt_path) == pins["prefix"]["receiptSha256"], "wrong prefix receipt")
    receipt = json.loads(receipt_path.read_bytes())
    need(prefix_abi.inventory(prefix) == receipt["members"], "wrong prefix inventory before loader")
    roles = receipt["roles"]
    need(set(roles) == {"weston", "headless", "kiosk", "libweston"}, "wrong prefix role inventory")
    for row in roles.values():
        elf = prefix / row["member"]
        need(elf.resolve(strict=True) == elf and elf.is_relative_to(prefix)
             and prefix_abi.hash_file(elf) == row["sha256"], "wrong prefix ELF before loader")
        passive_elf(elf)
    admit_abi(receipt_path, pins["prefix"], HERE / "prefix_abi.py")


def environment():
    reject_system_preload()
    verify_runner(os.environ)
    query = subprocess.run(
        ["/usr/bin/dpkg-query", "-W", "-f=${Package}\t${Version}\t${Architecture}\t${db:Status-Abbrev}\n"],
        env={"PATH": "/usr/bin:/bin", "LC_ALL": "C"}, capture_output=True, check=True, timeout=15,
    )
    need(len(query.stdout) <= 1024 * 1024 and not query.stderr, "invalid stock inventory output")
    rows = query.stdout.decode("ascii")
    installed = []
    for row in rows.splitlines():
        package, version, arch, status = row.split("\t")
        if status == "ii ":
            installed.append("\t".join((package, version, arch)))
    return {"imageVersion": RUNNER_VERSION, "dpkgStatusSha256": prefix_abi.hash_file(STATUS),
            "inventorySha256": inventory_digest("\n".join(installed)),
            "loaderSha256": prefix_abi.hash_file(prefix_abi.LOADER)}


def stage_prefix(inputs, staged, pins):
    need(not (inputs / "prefix-abi.sha256").exists(), "prefix admission already attempted")
    receipt = prefix_bundle(inputs / "prefix.zip", pins["prefix"], staged)
    extract_prefix(staged / "prefix.tar.gz", prefix_abi.PREFIX, receipt)
    passive_weston(staged, pins)
    (inputs / "prefix-abi.sha256").write_text(pins["prefix"]["receiptSha256"] + "\n")


def compare_app_loaders(inputs, staged, pins):
    need((inputs / "prefix-abi.sha256").read_text().strip() == pins["prefix"]["receiptSha256"],
         "missing exact prefix ABI")
    passive_weston(staged, pins)
    cheap = inspect(inputs, staged, pins)
    executables = {}
    for arm, bound in cheap["arms"].items():
        root = staged / arm
        root.mkdir(mode=0o700)
        subprocess.run(["/usr/bin/dpkg-deb", "--extract", staged / f"arm-{arm}.deb", root],
                       check=True, timeout=90)
        exe = root / "usr/bin/burrata"
        need(exe.resolve(strict=True) == exe and prefix_abi.hash_file(exe) == bound["elfSha256"],
             "wrong extracted ELF")
        header = prefix_abi.command("/usr/bin/readelf", "-lW", exe)
        need(f"[Requesting program interpreter: {prefix_abi.LOADER}]" in header,
             "unexpected Burrata interpreter")
        passive_elf(exe)
        executables[arm] = exe
    maps = {}
    for arm, exe in executables.items():
        reject_system_preload()
        maps[arm] = prefix_abi.parse_loader(prefix_abi.command(prefix_abi.LOADER, "--list", exe),
                                            prefix_abi.PREFIX)
        need(all(not Path(row["resolved"]).is_relative_to(prefix_abi.PREFIX)
                 for row in maps[arm].values()), "app resolved private Weston libraries")
    need(maps["A"] == maps["B"], "app loader maps differ")
    cheap["appLoaderSha256"] = sha256(json.dumps(maps["A"], sort_keys=True).encode()).hexdigest()
    return cheap


if __name__ == "__main__":
    phase, *args = sys.argv[1:]
    pins = json.loads((HERE / "pins.json").read_bytes())
    if phase == "runner":
        verify_runner(os.environ)
    elif phase == "environment":
        print(json.dumps(environment(), sort_keys=True))
    elif phase == "prefix":
        stage_prefix(*map(Path, args), pins)
    elif phase == "apps":
        print(json.dumps(compare_app_loaders(*map(Path, args), pins), sort_keys=True))
    else:
        raise ValueError("unexpected stock custody phase")
