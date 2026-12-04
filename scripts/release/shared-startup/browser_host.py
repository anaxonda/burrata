"""Admit each original browser host in its corresponding bundle role."""
from hashlib import sha256
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
from tempfile import NamedTemporaryFile

NAME = "burrata-browser-host"
RESOURCE = "tools/x86_64-unknown-linux-gnu/" + NAME
DEB_PATHS = {
    "resource-browser-host": "usr/lib/Burrata/resources/" + RESOURCE,
    "bin-browser-host": "usr/bin/" + NAME,
}
PINS = {
    "resource-browser-host": (0o755, 7285240, "4e4a9506239ad85cb72a20633cd62cfe52912cb52ee8233c4662d89a62e13149"),
    "bin-browser-host": (0o755, 7287160, "cda112579ecfc4e7aeea691f9594b8518c4faf4b13b7e294c6f2b28bcd8bf21d"),
}


def file_row(path, *, allow_cargo_hardlink=False):
    info = path.lstat()
    if path.resolve(strict=True) != path.absolute() or not stat.S_ISREG(info.st_mode):
        raise ValueError(f"browser host is not a canonical regular file: {path}")
    if info.st_nlink != 1 and not allow_cargo_hardlink:
        raise ValueError(f"browser host is not a standalone regular file: {path} (links={info.st_nlink})")
    if not 0 < info.st_size <= 16 * 1024**2:
        raise ValueError("browser host exceeds size bound")
    with path.open("rb") as stream:
        digest = sha256()
        for block in iter(lambda: stream.read(1024**2), b""):
            digest.update(block)
    return stat.S_IMODE(info.st_mode), info.st_size, digest.hexdigest()


def loader_identity(path):
    dump = subprocess.run(
        ["/usr/bin/readelf", "-W", "-h", "-l", "-d", path],
        env={"LC_ALL": "C", "PATH": "/usr/bin:/bin"},
        stdout=subprocess.PIPE, text=True, check=True, timeout=10,
    ).stdout
    identity = tuple(
        line.strip() for line in dump.splitlines()
        if re.search(r"Class:|Data:|Machine:|Type:|Requesting program interpreter|\((NEEDED|RUNPATH|RPATH)\)", line)
    )
    if not all(any(field in line for line in identity) for field in (
        "ELF64", "little endian", "Advanced Micro Devices X86-64",
        "Requesting program interpreter: /lib64/ld-linux-x86-64.so.2", "(NEEDED)",
    )):
        raise ValueError("incorrect browser host ELF identity")
    return identity


def admit(sealed, resources, release, *, pins=PINS, inspect=loader_identity):
    destinations = {"resource-browser-host": resources / RESOURCE, "bin-browser-host": release / NAME}
    for role, destination in destinations.items():
        source = sealed / role
        if file_row(source) != pins[role]:
            raise ValueError(f"original browser host mode, size or hash differs for {role}")
        compiled_mode, _, _ = file_row(destination, allow_cargo_hardlink=(role == "bin-browser-host"))
        if compiled_mode != pins[role][0] or inspect(source) != inspect(destination):
            raise ValueError(f"compiled browser host mode or loader identity differs for {role}")

    for role, destination in destinations.items():
        with NamedTemporaryFile(dir=destination.parent, delete=False) as output:
            temporary = Path(output.name)
        try:
            shutil.copyfile(sealed / role, temporary)
            temporary.chmod(pins[role][0])
            if file_row(temporary) != pins[role]:
                raise ValueError(f"browser host copy failed verification for {role}")
            os.replace(temporary, destination)
        finally:
            temporary.unlink(missing_ok=True)
    for role, destination in destinations.items():
        if file_row(destination) != pins[role]:
            raise ValueError(f"post-compile browser host admission failed for {role}")
