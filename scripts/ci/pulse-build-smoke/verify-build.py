"""Offline build input and product checks inside the held worker."""
import hashlib
import json
from pathlib import Path
import sys

PINS = Path("/pins")
PREFIX = Path("/work/prefix")


def digest(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(65536), b""):
            digest.update(block)
    return digest.hexdigest()


def check(path, expected):
    if digest(path) != expected:
        raise ValueError("content-mismatch")


def elf(path):
    with path.open("rb") as stream:
        ident = stream.read(20)
    if len(ident) != 20 or ident[:6] != b"\x7fELF\x02\x01" or ident[18:20] != b"\x3e\x00":
        raise ValueError("not-amd64-elf")
    return digest(path)


def product():
    required = {
        "server": "bin/pulseaudio", "writer": "bin/pacat",
        "nullSink": "module-null-sink.so", "nativeUnix": "module-native-protocol-unix.so",
        "simpleUnix": "module-simple-protocol-unix.so",
    }
    elfs = {}
    for name, relative in required.items():
        matches = list(PREFIX.rglob(relative)) if "/" not in relative else [PREFIX / relative]
        if len(matches) != 1:
            raise ValueError("required-output")
        elfs[name] = elf(matches[0])
    closure = []
    for path in sorted(PREFIX.rglob("*")):
        if path.is_symlink():
            if not path.resolve().is_relative_to(PREFIX):
                raise ValueError("prefix-link-escape")
            closure.append([str(path.relative_to(PREFIX)), "link", str(path.readlink())])
        elif path.is_file():
            closure.append([str(path.relative_to(PREFIX)), "sha256", digest(path)])
    closure_sha = hashlib.sha256(json.dumps(closure, separators=(",", ":")).encode()).hexdigest()
    helpers = {p: digest(PINS / p) for p in (
        "mi_gente_private_monitor_reader.py", "mige_hosted_combined_observer.py",
        "s8_streaming_monitor.py", "mige_sink_lifecycle_verify.py", "mi_gente_typed_wire_capture.py",
    )}
    return {"schema": "burrata.pulse-build-product.v1", "buildInputSha256": digest(PINS / "held-build-input.json"),
            "rolePreflightSha256": digest(Path("/out/role-preflight.json")), "prefixSha256": closure_sha, "elfSha256": elfs, "helperSha256": helpers,
            "pythonSha256": elf(Path(sys.executable).resolve()), "smokePassed": False}


def main(stage):
    if stage == "source":
        manifest = json.loads((PINS / "mige-hosted-upstream-source-intake.json").read_bytes())
        check(Path("/intake/pulse.tar.gz"), manifest["archiveSha256"])
    elif stage == "patched":
        manifest = json.loads((PINS / "mige-hosted-combined-patch-receipt.json").read_bytes())
        for name, expected in manifest["projectedOutputs"].items():
            check(Path("/work/source") / name, expected)
    elif stage == "product":
        print(json.dumps(product(), sort_keys=True))
    else:
        raise ValueError("stage")


if __name__ == "__main__":
    main(sys.argv[1])
