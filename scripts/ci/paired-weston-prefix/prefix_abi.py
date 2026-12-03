"""Bind a private prefix and repeat loader resolution in its future consumer."""
from hashlib import sha256
import json
from pathlib import Path
import re
import stat
import subprocess
import sys

PREFIX = Path("/workspace-build/prefix")
LOADER = Path("/lib64/ld-linux-x86-64.so.2")
IMAGE = "sha256:b682e31336cc8e0a73ed91ab32b7a95e32591c5ff09994490a20accf9b3600f9"
SYSTEM = (Path("/usr/lib"), Path("/lib"), Path("/lib64"), Path("/usr/lib64"))
CAP = 128 * 1024


def require(condition, message):
    if not condition:
        raise ValueError(message)


def hash_file(path):
    digest = sha256()
    with path.open("rb") as source:
        while chunk := source.read(1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def command(*args, libdir=None):
    env = {"PATH": "/usr/bin:/bin", "LANG": "C", "LC_ALL": "C"}
    if libdir is not None:
        env["LD_LIBRARY_PATH"] = str(libdir)
    result = subprocess.run(args, env=env, check=True, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, timeout=10)
    require(len(result.stdout) <= CAP and not result.stderr, "unexpected loader or ELF diagnostic")
    return result.stdout.decode("ascii")


def resolved_path(text, prefix):
    path = Path(text)
    require(path.is_absolute(), "relative loader dependency")
    actual = path.resolve(strict=True)
    allowed = actual.is_relative_to(prefix) or any(actual.is_relative_to(root) for root in SYSTEM)
    require(allowed and actual.is_file(), "dependency outside the admitted prefix and system")
    return path, actual


def parse_loader(output, prefix):
    rows = {}
    for line in output.splitlines():
        entry = line.strip()
        if re.fullmatch(r"linux-vdso\.so\.1 \(0x[0-9a-fA-F]+\)", entry):
            continue
        match = re.fullmatch(r"(?:(\S+) => )?(/\S+) \(0x[0-9a-fA-F]+\)", entry)
        require(match is not None, "missing or unrecognized loader dependency")
        name, declared = match.groups()
        path, actual = resolved_path(declared, prefix)
        key = name or str(path)
        require(key not in rows, "duplicate loader dependency")
        rows[key] = {"loadedAs": str(path), "resolved": str(actual), "sha256": hash_file(actual)}
    require(bool(rows), "empty loader dependency list")
    return rows


def inventory(prefix):
    rows = {}
    total = 0
    for path in sorted(prefix.rglob("*")):
        rel = path.relative_to(prefix).as_posix()
        require(re.fullmatch(r"[A-Za-z0-9_.+/@-]+", rel) is not None, "unsafe prefix member")
        info = path.lstat()
        mode = stat.S_IMODE(info.st_mode)
        require(path.is_symlink() or not mode & 0o6022, "privileged or externally writable prefix member")
        if path.is_symlink():
            target = path.readlink()
            require(not target.is_absolute() and path.resolve(strict=True).is_relative_to(prefix),
                    "escaping or broken prefix symlink")
            rows[rel] = {"link": str(target)}
        elif path.is_file():
            total += info.st_size
            require(total <= 128 * 1024 * 1024 and info.st_nlink == 1, "oversized or hardlinked prefix")
            rows[rel] = {"size": info.st_size, "mode": mode, "sha256": hash_file(path)}
        else:
            require(path.is_dir(), "unexpected prefix member type")
            rows[rel] = {"directoryMode": mode}
        require(len(rows) <= 1024, "too many prefix members")
    return rows


def identify(prefix):
    require(prefix == PREFIX and prefix.resolve(strict=True) == PREFIX,
            "wrong fixed consumer prefix")
    roles = {"weston": prefix / "bin/weston"}
    for role, pattern in (
        ("headless", "headless-backend.so"), ("kiosk", "kiosk-shell.so"), ("libweston", "libweston-10.so.*"),
    ):
        files = [file for file in (prefix / "lib").rglob(pattern) if file.is_file() and not file.is_symlink()]
        require(len(files) == 1, f"missing or ambiguous {role}")
        roles[role] = files[0]
    evidence = {}
    for role, path in roles.items():
        header = command("/usr/bin/readelf", "-hW", path)
        require("ELF64" in header and "Advanced Micro Devices X86-64" in header, "incorrect prefix architecture")
        program = command("/usr/bin/readelf", "-lW", path)
        if role == "weston":
            require(f"[Requesting program interpreter: {LOADER}]" in program, "unexpected Weston interpreter")
        resolved = parse_loader(command(LOADER, "--list", path, libdir=prefix / "lib"), prefix)
        if role in {"weston", "headless", "kiosk"}:
            private_core = [row for key, row in resolved.items() if key == "libweston-10.so.0"]
            require(len(private_core) == 1 and Path(private_core[0]["resolved"]) == roles["libweston"],
                    "loader selected a foreign libweston")
        evidence[role] = {
            "member": path.relative_to(prefix).as_posix(),
            "sha256": hash_file(path),
            "dynamicSha256": sha256(command("/usr/bin/readelf", "-dW", path).encode()).hexdigest(),
            "symbolVersionsSha256": sha256(command("/usr/bin/readelf", "-VW", path).encode()).hexdigest(),
            "resolvedDependencies": resolved,
        }
    return {
        "schemaVersion": 1,
        "scope": "paired-weston-prefix-loader",
        "builderImage": IMAGE,
        "fixedPrefix": str(PREFIX),
        "loaderPath": str(LOADER),
        "loaderSha256": hash_file(LOADER.resolve(strict=True)),
        "members": inventory(prefix),
        "roles": evidence,
    }


if __name__ == "__main__":
    require(len(sys.argv) in (2, 3), "expected fixed prefix and optional admitted receipt")
    result = identify(Path(sys.argv[1]))
    if len(sys.argv) == 3:
        with Path(sys.argv[2]).open("rb") as source:
            raw = source.read(CAP + 1)
        require(len(raw) <= CAP and json.loads(raw) == result, "consumer prefix/loader binding differs")
    else:
        data = json.dumps(result, sort_keys=True, separators=(",", ":"))
        require(len(data.encode()) + 1 <= CAP, "prefix receipt exceeds bound")
        print(data)
