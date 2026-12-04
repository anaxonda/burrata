"""Read bounded dpkg-deb tar streams and hash only the canonical DEB members."""
from hashlib import sha256
import json
import os
from pathlib import Path, PurePosixPath
import re
import stat
import subprocess
import sys
import tarfile

from deb_zip import hash_stream
from payload_tree import inspect

CONTROL = {"Package": "burrata", "Version": "0.1.66", "Architecture": "amd64"}
ROOT = "usr/lib/Burrata/resources"
TOOLS = f"{ROOT}/tools/x86_64-unknown-linux-gnu"
APP = "usr/bin/burrata"
MCP = f"{ROOT}/mcp/server.cjs"
NATIVE = {APP, f"{TOOLS}/burrata-mcp", f"{TOOLS}/node"}
MEMBERS = NATIVE | {MCP}
ANC = {str(parent) for name in MEMBERS for parent in PurePosixPath(name).parents if str(parent) != "."}
DATA_LIMIT = 2 * 1024**3
ENTRY_LIMIT = 16_384
FILE_LIMIT = 400 * 1024**2
CHUNK = 64 * 1024


class Bounded:
    def __init__(self, source, limit):
        self.source, self.left = source, limit
        self.total = 0
        self.tail = b""

    def read(self, size):
        if type(size) is not int or size < 0:
            raise ValueError("Explicit bounded read required")
        data = self.source.read(min(size, self.left + 1))
        self.left -= len(data)
        if self.left < 0:
            raise ValueError("Expanded DEB stream exceeds bound")
        self.total += len(data)
        self.tail = (self.tail + data)[-2 * CHUNK:]
        return data


def name_of(raw):
    if raw in {".", "./"}:
        return "."
    name = raw.removeprefix("./")
    parts = name.split("/")
    if (not name or len(name.encode("utf-8", "strict")) > 4096 or not 1 <= len(parts) <= 64
            or any(part in {"", ".", ".."} for part in parts)
            or "\\" in name or any(ord(char) < 32 or ord(char) == 127 for char in name)):
        raise ValueError("Noncanonical DEB member")
    return name


def tar_entries(source, limit, max_entries, inspect):
    reader = Bounded(source, limit)
    index = {}
    with tarfile.open(fileobj=reader, mode="r|", bufsize=CHUNK) as tar:
        for entry in tar:
            if len(index) >= max_entries or entry.pax_headers or entry.issparse():
                raise ValueError("Unsupported DEB tar metadata or entry bound")
            name = name_of(entry.name)
            if name in index:
                raise ValueError("Duplicate canonical DEB path")
            if (not 0 <= entry.size <= FILE_LIMIT
                    or (not entry.isfile() and entry.size != 0)
                    or not (entry.isfile() or entry.isdir() or entry.issym() or entry.islnk())):
                raise ValueError("Unsupported DEB member type or size")
            if name == "." and not entry.isdir():
                raise ValueError("Invalid DEB archive root")
            index[name] = entry
            inspect(tar, entry, name)
        end = tar.offset
    # Reject incomplete end markers and any second archive or hidden member.
    available = reader.total - end
    if not 0 <= available <= len(reader.tail) or any(reader.tail[len(reader.tail) - available:]):
        raise ValueError("Unexpected DEB archive tail")
    while chunk := reader.read(CHUNK):
        if any(chunk):
            raise ValueError("Unexpected DEB archive tail")
    if reader.total < end + 1024 or reader.total % 512:
        raise ValueError("Truncated DEB archive terminator")
    return index


def read_control(source):
    values = {}

    def inspect(tar, entry, name):
        if name == "control":
            if not entry.isfile() or not 0 < entry.size <= 32_768:
                raise ValueError("Invalid DEB control member")
            with tar.extractfile(entry) as stream:
                text = stream.read(32_769).decode("utf-8", "strict")
            for line in text.splitlines():
                match = re.fullmatch(r"(Package|Version|Architecture):[ \t]+([^\s]+)", line)
                if match:
                    key, value = match.groups()
                    if key in values:
                        raise ValueError("Duplicate DEB control field")
                    values[key] = value

    tar_entries(source, 1024**2, 64, inspect)
    if values != CONTROL:
        raise ValueError("Wrong DEB control identity")
    return values


def link_destination(index, name):
    entry = index[name]
    target = entry.linkname
    if (not target or len(target) > 4096 or "\\" in target
            or any(ord(char) < 32 or ord(char) == 127 for char in target)):
        raise ValueError("Unsupported DEB link target")
    base = [] if entry.islnk() or target.startswith("/") else name.split("/")[:-1]
    pending = target.split("/")
    seen = {name}
    for _ in range(256):
        if not pending:
            return "/".join(base)
        item = pending.pop(0)
        if item in {"", "."}:
            continue
        if item == "..":
            if not base:
                raise ValueError("Escaping DEB link target")
            base.pop()
            continue
        base.append(item)
        candidate = "/".join(base)
        next_link = index.get(candidate)
        if next_link is None or not (next_link.issym() or next_link.islnk()):
            continue
        if candidate in seen or len(seen) >= 32:
            raise ValueError("DEB link traversal limit")
        seen.add(candidate)
        next_target = next_link.linkname
        if (not next_target or len(next_target) > 4096 or "\\" in next_target
                or any(ord(char) < 32 or ord(char) == 127 for char in next_target)):
            raise ValueError("Unsupported DEB link target")
        base = [] if next_target.startswith("/") or next_link.islnk() else base[:-1]
        pending = next_target.split("/") + pending
    raise ValueError("DEB link traversal limit")


def read_data(source):
    result = {}

    def inspect(tar, entry, name):
        if name in ANC and not entry.isdir():
            raise ValueError("Non-directory protected DEB ancestor")
        if name not in MEMBERS:
            return
        if not entry.isfile() or not entry.size:
            raise ValueError("Protected DEB member must be a nonempty regular file")
        with tar.extractfile(entry) as stream:
            header = stream.read(min(64, entry.size))
            if name in NATIVE and (len(header) < 64 or header[:7] != b"\x7fELF\x02\x01\x01"
                                   or header[16:18] not in (b"\x02\x00", b"\x03\x00")
                                   or header[18:20] != b"\x3e\x00" or not entry.mode & 0o111):
                raise ValueError("Protected DEB executable is not x86-64 ELF")
            digest = sha256(header)
            remaining = entry.size - len(header)
            while remaining:
                part = stream.read(min(remaining, CHUNK))
                if not part:
                    raise ValueError("Truncated protected DEB member")
                digest.update(part)
                remaining -= len(part)
            result[name] = {"size": entry.size, "sha256": digest.hexdigest()}

    index = tar_entries(source, DATA_LIMIT, ENTRY_LIMIT, inspect)
    if set(result) != MEMBERS or not ANC <= index.keys():
        raise ValueError("Incomplete canonical DEB evidence inventory")
    for name, entry in index.items():
        if entry.islnk() or entry.issym():
            destination = link_destination(index, name)
            if destination in MEMBERS | ANC | {""}:
                raise ValueError("Alias involving protected DEB member")
    return result


def materialize_payload(source, output):
    """Materialize only canonical executable and resources into the exclusive output tree."""
    exact = {}

    def visit(tar, entry, name):
        if name != APP and name != ROOT and not name.startswith(ROOT + "/"):
            return
        target = output / name
        if entry.isdir() and name != APP:
            target.mkdir(mode=0o700, parents=True, exist_ok=True)
            return
        if not entry.isfile() or name == ROOT:
            raise ValueError("Unsupported extracted DEB payload shape")
        target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        digest = sha256()
        mode = 0o700 if entry.mode & 0o111 else 0o600
        fd = os.open(target, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, mode)
        with os.fdopen(fd, "wb") as sink, tar.extractfile(entry) as stream:
            left = entry.size
            while left:
                chunk = stream.read(min(CHUNK, left))
                if not chunk:
                    raise ValueError("Short extracted DEB payload")
                left -= len(chunk)
                sink.write(chunk)
                digest.update(chunk)
        if name in MEMBERS:
            exact[name] = {"size": entry.size, "sha256": digest.hexdigest()}

    tar_entries(source, DATA_LIMIT, ENTRY_LIMIT, visit)
    return exact


def package_identity(source, expected):
    original = os.fstat(source.fileno())
    if (not stat.S_ISREG(original.st_mode) or original.st_nlink != 1
            or not 1 <= original.st_size <= FILE_LIMIT or original.st_size != expected["bytes"]):
        raise ValueError("Unbounded or foreign DEB input")
    source.seek(0)
    if hash_stream(source, original.st_size) != expected["sha256"]:
        raise ValueError("Exact DEB member digest mismatch")
    after = os.fstat(source.fileno())
    if (after.st_size, after.st_mtime_ns, after.st_ctime_ns) != (original.st_size, original.st_mtime_ns, original.st_ctime_ns):
        raise ValueError("DEB member changed while hashing")
    return original.st_dev, original.st_ino, original.st_size, original.st_mtime_ns, original.st_ctime_ns


def stream_from_dpkg(source, argument, reader):
    source.seek(0)
    fd = source.fileno()
    with subprocess.Popen(["/usr/bin/dpkg-deb", argument, f"/proc/self/fd/{fd}"],
                          pass_fds=(fd,), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE) as process:
        try:
            result = reader(process.stdout)
            if process.wait(timeout=5) != 0:
                raise ValueError("DEB stream reader failed")
            return result
        finally:
            if process.poll() is None:
                process.kill()


def main(package, expected, scope_name):
    if (os.geteuid() == 0 or not re.fullmatch(r"burrata-deb-extract-[0-9a-f-]{36}\.service", scope_name)
            or Path("/proc/self/cgroup").read_text().splitlines() != [f"0::/system.slice/{scope_name}"]
            or {line.split(":", 1)[0].strip() for line in Path("/proc/net/dev").read_text().splitlines()[2:]} != {"lo"}):
        raise ValueError("Exact private custody scope required")
    if not os.statvfs(package).f_flag & os.ST_RDONLY:
        raise ValueError("DEB custody input is not mounted read-only")
    with Path("/out/scope-entered").open("x") as mark:
        mark.write(scope_name + "\n")
    pin = json.loads(Path(expected).read_bytes())
    fd = os.open(package, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as source:
        original = package_identity(source, pin)
        control = stream_from_dpkg(source, "--ctrl-tarfile", read_control)
        members = stream_from_dpkg(source, "--fsys-tarfile", read_data)
        output = Path("/out/payload")
        output.mkdir(mode=0o700)
        projected = stream_from_dpkg(source, "--fsys-tarfile", lambda data: materialize_payload(data, output))
        if projected != members:
            raise ValueError("Projected DEB members changed")
        if package_identity(source, pin) != original:
            raise ValueError("DEB descriptor changed across custody")
    tree = inspect(output)
    with (Path("/out") / "payload-tree.json").open("xb") as target:
        target.write(tree)
    print(json.dumps(dict(control=control, members=members, treeSha256=sha256(tree).hexdigest()), sort_keys=True))


if __name__ == "__main__":
    main(*sys.argv[1:])
