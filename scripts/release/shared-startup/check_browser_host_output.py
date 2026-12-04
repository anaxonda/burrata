"""Exercise the actual Cargo bin layout and replacement without building Burrata."""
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
    subprocess.run(["cargo", "build", "--offline", "--release", "--target", target,
                    "--target-dir", build], cwd=root, timeout=60, check=True)
    release = build / target / "release"
    binary = release / NAME
    file_row(binary, allow_cargo_hardlink=True)
    if binary.stat().st_nlink == 1:
        sibling = root / "scratch-cargo-sibling"
        os.link(binary, sibling)
        print("Cargo output was a singleton; added an inert scratch link for the replacement check")
    else:
        siblings = [path for path in (release / "deps").glob("burrata_browser_host-*")
                    if not path.is_symlink() and path.is_file() and os.path.samefile(path, binary)]
        require(bool(siblings), "Cargo output hardlink has no matching deps sibling")
        sibling = siblings[0]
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
