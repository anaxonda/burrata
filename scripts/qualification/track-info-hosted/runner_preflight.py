"""Fail closed on the selected Jammy host before consuming any archive."""
import os
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from hosted import resources

BINARIES = ("bwrap", "systemctl", "systemd-run", "Xwayland", "weston", "xauth", "xdotool",
            "xwd", "xwininfo", "dbus-daemon", "dbus-send", "pactl", "pulseaudio", "tesseract")
import json
import tempfile

HERE = Path(__file__).resolve().parent


class Refused(ValueError):
    pass


def check(run=subprocess.run, *, os_release=Path("/etc/os-release"), executable=os.access,
          disk_gate=resources, product=None):
    values = dict(line.split("=", 1) for line in os_release.read_text().splitlines()
                  if "=" in line and not line.startswith("#"))
    if values.get("ID", "").strip('"') != "ubuntu" or values.get("VERSION_ID", "").strip('"') != "22.04":
        raise Refused("runner-os")
    if not all(executable("/usr/bin/" + name, os.X_OK) for name in BINARIES):
        raise Refused("runner-dependency")
    if not executable("/lib64/ld-linux-x86-64.so.2", os.X_OK):
        raise Refused("runner-loader")
    try:
        disk_gate()
    except (OSError, ValueError, subprocess.SubprocessError):
        raise Refused("runner-resources") from None

    def checked(command, category):
        try:
            result = run(command, check=True, capture_output=True, timeout=8)
        except (OSError, subprocess.SubprocessError):
            raise Refused(category) from None
        return result.stdout

    for package, suffix in (("at-spi2-core", "/at-spi2-registryd"),
                            ("tesseract-ocr-eng", "/eng.traineddata")):
        paths = checked(["/usr/bin/dpkg-query", "-L", package], "runner-dependency").splitlines()
        found = [os.fsdecode(item) for item in paths if item.endswith(suffix.encode())]
        if len(found) != 1 or not found[0].startswith("/usr/"):
            raise Refused("runner-dependency")
        mode = os.X_OK if package == "at-spi2-core" else os.R_OK
        if not executable(found[0], mode):
            raise Refused("runner-dependency")

    checked(["/usr/bin/systemctl", "--user", "show-environment"], "runner-user-manager")
    bwrap = ["/usr/bin/bwrap", "--unshare-all", "--die-with-parent", "--new-session", "--clearenv",
             "--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin",
             "--ro-bind", "/lib", "/lib", "--ro-bind", "/lib64", "/lib64",
             "--proc", "/proc", "--dev", "/dev", "--dir", "/run", "--dir", "/etc"]
    checked([*bwrap, "/usr/bin/true"], "runner-bwrap")
    if product is None:
        product = os.environ.get("TRACK_INFO_PRODUCT")
    if not product:
        raise Refused("runner-input-stage")
    with tempfile.TemporaryDirectory(prefix="track-info-preflight-") as scratch:
        stage = Path(scratch)
        inputs = stage / "input"
        inputs.mkdir(mode=0o700)
        pins = stage / "mock-pins.json"
        # Import-only fixture. Never passed to runtime or used as custody evidence.
        pins.write_text(json.dumps({"files": {
            "usr/bin/burrata": "0" * 64,
            "usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/WebKitWebProcess": "1" * 64,
        }}))
        checked(["/usr/bin/bash", str(HERE / "stage-python.sh"), str(stage), product, str(pins)],
                "runner-input-stage")
        checked([*bwrap, "--ro-bind", str(inputs), "/input", "/usr/bin/python3", "-I", "-B",
                 "/input/mounted_imports.py"], "runner-runtime-capability")


if __name__ == "__main__":
    try:
        check()
    except Refused as error:
        raise SystemExit(str(error)) from None
    except OSError:
        raise SystemExit("runner-preflight-unavailable") from None
