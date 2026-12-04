"""Exercise the actual Cargo bin layout and replacement without building Burrata."""
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
from tempfile import TemporaryDirectory

from browser_host import NAME, PINS, RESOURCE, admit, file_row


def require(condition, message):
    if not condition:
        raise ValueError(message)


def preflight(target, root):
    source = root / "src"
    source.mkdir()
    (source / "main.rs").write_text("fn main() {}\n", encoding="utf-8")
    (root / "Cargo.toml").write_text(
        f'[package]\nname = "{NAME}"\nversion = "0.0.0"\nedition = "2021"\n',
        encoding="utf-8",
    )
    build = root / "target"
    result = subprocess.run(
        ["cargo", "build", "--offline", "--release", "--target", target,
         "--target-dir", build, "--message-format=json"],
        cwd=root, timeout=60, check=True, stdout=subprocess.PIPE, text=True,
    )
    events = (json.loads(line) for line in result.stdout.splitlines())
    outputs = [Path(event["executable"]) for event in events
               if event["reason"] == "compiler-artifact" and event.get("executable")
               and event["target"]["name"] == NAME and "bin" in event["target"]["kind"]]
    release = build / target / "release"
    require(outputs == [release / NAME], "Cargo did not report the expected fixture executable")
    binary, = outputs
    file_row(binary, allow_cargo_hardlink=True)
    original_links = binary.stat().st_nlink
    deps = release / "deps"
    siblings = [path for path in deps.iterdir()
                if not path.is_symlink() and path.is_file() and os.path.samefile(path, binary)] \
        if original_links > 1 and deps.is_dir() else []
    if siblings:
        sibling = siblings[0]
        print(f"Cargo reported {original_links} links; found a release/deps sibling by inode")
    else:
        sibling = root / "scratch-cargo-sibling"
        os.link(binary, sibling)
        print(f"Cargo reported {original_links} links; added an inert scratch witness")
    before = binary.stat()
    original = sibling.read_bytes()
    original_mode = stat.S_IMODE(before.st_mode)

    resources = root / "resources"
    resource = resources / RESOURCE
    resource.parent.mkdir(parents=True)
    shutil.copy2(binary, resource)
    sealed = root / "sealed"
    sealed.mkdir()
    for role in PINS:
        path = sealed / role
        path.write_bytes(original + role.encode("ascii"))
        path.chmod(original_mode)
    pins = {role: file_row(sealed / role) for role in PINS}

    for path in (resource, sealed / "bin-browser-host"):
        extra_link = path.with_name(path.name + ".extra")
        os.link(path, extra_link)
        try:
            try:
                admit(sealed, resources, release, pins=pins)
            except ValueError as error:
                require(str(error).startswith("browser host is not a standalone regular file:"),
                        "unexpected refusal for fixture hardlink")
                require(os.path.samefile(sibling, binary), "admission wrote before rejecting input")
            else:
                raise ValueError("admission accepted shared resource or sealed input")
        finally:
            extra_link.unlink()

    admit(sealed, resources, release, pins=pins)
    require(file_row(binary) == pins["bin-browser-host"] and
            file_row(resource) == pins["resource-browser-host"], "wrong final singleton identity")
    after = sibling.stat()
    require((after.st_dev, after.st_ino, stat.S_IMODE(after.st_mode), after.st_nlink) ==
            (before.st_dev, before.st_ino, original_mode, before.st_nlink - 1), "Cargo deps sibling identity changed")
    require(sibling.read_bytes() == original, "Cargo deps sibling bytes changed")
    require(not os.path.samefile(sibling, binary), "bundle path still aliases Cargo deps")
    print("Cargo bundle path replaced with a verified singleton; original sibling preserved")


if __name__ == "__main__":
    target, = sys.argv[1:]
    require(target == "x86_64-unknown-linux-gnu", "unexpected target for matched Cargo preflight")
    with TemporaryDirectory(prefix="browser-host-output-") as name:
        preflight(target, Path(name))
