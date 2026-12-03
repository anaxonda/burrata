"""Bind APT print-URI rows to a reviewed signed archive closure without fetching."""
import re
import shlex
from urllib.parse import unquote, urlsplit

ORIGIN = "snapshot.ubuntu.com"
PREFIX = "/ubuntu/20261201T000000Z/"
MAX_ROWS = 256
MAX_BYTES = 128 * 1024


def decode(value):
    for match in re.finditer("%", value):
        escape = value[match.end():match.end() + 2]
        if not re.fullmatch(r"[0-9A-Fa-f]{2}", escape):
            raise ValueError("percent-encoding")
        byte = int(escape, 16)
        if byte < 32 or byte >= 127 or byte in (47, 92):
            raise ValueError("encoded-separator")
    return unquote(value, errors="strict")


def bind(output, reviewed):
    if len(output.encode()) > MAX_BYTES or not 0 < len(reviewed) <= MAX_ROWS:
        raise ValueError("bounded-input")
    by_path = {}
    tuples = set()
    for row in reviewed:
        path = row["filename"]
        key = (row["package"], row["version"], row["architecture"])
        if (path in by_path or key in tuples or not re.fullmatch(r"pool/[A-Za-z0-9+._~/:-]+\.deb", path)
                or any(part in ("", ".", "..") for part in path.split("/"))
                or row["architecture"] not in ("amd64", "all")
                or not re.fullmatch(r"[0-9a-f]{64}", row["sha256"])
                or type(row["size"]) is not int or row["size"] <= 0):
            raise ValueError("invalid-signed-record")
        by_path[path] = row
        tuples.add(key)

    result = {}
    used_names = set()
    for line in output.splitlines():
        if not line.lstrip().startswith(("'", '"', "https://", "http://")):
            continue
        uri, cache_name, size, _ = shlex.split(line)
        address = urlsplit(uri)
        if (address.scheme != "https" or address.netloc != ORIGIN
                or address.query or address.fragment or not address.path.startswith(PREFIX)):
            raise ValueError("unbound-origin")
        path = decode(address.path.removeprefix(PREFIX))
        if path not in by_path or not size.isascii() or not size.isdecimal():
            raise ValueError("unbound-archive")
        row = by_path.pop(path)
        basename = decode(cache_name)
        expected = f'{row["package"]}_{row["version"]}_{row["architecture"]}.deb'
        version_without_epoch = row["version"].split(":", 1)[-1]
        expected_without_epoch = f'{row["package"]}_{version_without_epoch}_{row["architecture"]}.deb'
        if (basename not in (expected, expected_without_epoch)
                or not re.fullmatch(r"[A-Za-z0-9+._~%:-]+\.deb", cache_name)
                or basename in used_names or int(size) != row["size"]):
            raise ValueError("unbound-cache-name")
        used_names.add(basename)
        result[cache_name] = row["sha256"]
    if by_path:
        raise ValueError("missing-archive")
    return result
