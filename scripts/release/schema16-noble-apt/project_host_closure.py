"""Offline no-Recommends closure projection for the exact two Noble inventories."""
from collections import defaultdict
import hashlib
import json
import lzma
from pathlib import Path
import re
import subprocess

SEEDS = (
    "at-spi2-core", "bubblewrap", "dbus-daemon", "gir1.2-atspi-2.0",
    "gir1.2-gtk-3.0", "libxcb-res0", "libxres1", "pulseaudio",
    "pulseaudio-utils", "weston", "x11-utils", "xauth", "xdotool", "xwayland",
)
POCKETS = ("noble", "noble-updates", "noble-security")
FPR = "F6ECB3762474EDA9D21B7022871920D1991BC93C"
SNAPSHOT = "20261129T000000Z"
RELATION = re.compile(r"([a-z0-9][a-z0-9+.-]*)(?::(?:any|amd64|native))?(?: \((<<|<=|=|>=|>>) ([^ )]+)\))?")


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def canonical(value):
    return (json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n").encode()


def term(raw):
    result = RELATION.fullmatch(raw.strip())
    if not result:
        raise ValueError(f"unsupported relation: {raw}")
    return result.groups()


def meets(version, op, bound):
    return op is None or subprocess.run(["/usr/bin/dpkg", "--compare-versions", version, op, bound],
                                        timeout=4).returncode == 0


def fields(raw):
    return dict(line.split(": ", 1) for line in raw.splitlines()
                if line and not line[0].isspace() and ": " in line)


def catalog(root):
    candidates = defaultdict(list)
    pins = []
    signed = root / "signed"
    for pocket in POCKETS:
        release_file = signed / f"{pocket}.InRelease"
        result = subprocess.run(
            ["/usr/bin/gpgv", "--homedir", str(root / "gnupg"), "--keyring",
             str(root / "ubuntu-archive-2018.gpg"), "--status-fd", "2", "--output", "-", str(release_file)],
            capture_output=True, check=True, timeout=10,
        )
        assert f"[GNUPG:] VALIDSIG {FPR} ".encode() in result.stderr
        release = result.stdout.decode()
        header = fields(release)
        assert (header["Origin"], header["Suite"], header["Codename"]) == ("Ubuntu", pocket, "noble")
        sha_section = release.split("\nSHA256:\n", 1)[1]
        for component in ("main", "universe"):
            index = f"{component}/binary-amd64/Packages.xz"
            checksum, length, _ = next(x.split() for x in sha_section.splitlines()
                                       if x.startswith(" ") and x.split()[-1] == index)
            cache = signed / (f"{pocket}.Packages.xz" if component == "main" else f"{pocket}.universe.Packages.xz")
            raw = cache.read_bytes()
            assert len(raw) == int(length) and digest(raw) == checksum
            with lzma.open(cache, "rb") as f:
                plain = f.read(128 * 1024**2 + 1)
            assert len(plain) <= 128 * 1024**2
            for stanza in plain.decode().split("\n\n"):
                row = fields(stanza)
                if row.get("Architecture") in ("amd64", "all"):
                    row.update(pocket=pocket, component=component)
                    candidates[row["Package"]].append(row)
            pins.append(dict(pocket=pocket, component=component, index=index, bytes=int(length),
                             sha256=checksum, inReleaseSha256=digest(release_file.read_bytes())))
    return candidates, pins


def projected_state(rows, selected):
    result = rows.copy()
    existing = {name for name, _ in rows}
    for name, row in selected.items():
        if name in existing:
            raise ValueError(f"would overwrite existing package row: {name}")
        arch = row["Architecture"]
        result[name, arch] = [name, row["Version"], arch, "ii "]
    return digest(canonical([result[key] for key in sorted(result)]))


def solve(candidates, baseline):
    selected = {}
    used = {}
    virtual = defaultdict(list)
    for name, rows in candidates.items():
        for row in rows:
            for relation in filter(None, row.get("Provides", "").split(", ")):
                provided, _, version = term(relation)
                virtual[provided].append((row, version))

    def have(name, op, version, exclude=None):
        if name != exclude and name in baseline and meets(baseline[name], op, version):
            used[name] = baseline[name]
            return True
        if name != exclude and name in selected and meets(selected[name]["Version"], op, version):
            return True
        for row, supplied in virtual.get(name, ()):
            provider = row["Package"]
            if provider == exclude:
                continue
            if op is not None and (supplied is None or not meets(supplied, op, version)):
                continue
            if baseline.get(provider) == row["Version"]:
                used[provider] = row["Version"]
                return True
            if provider in selected and selected[provider]["SHA256"] == row["SHA256"]:
                return True
        return False

    def choose(name, op, version):
        if name in baseline:
            return None
        options = [row for row in candidates.get(name, ()) if meets(row["Version"], op, version)]
        if not options:
            options = [row for row, supplied in virtual.get(name, ())
                       if row["Package"] not in baseline
                       and (op is None or supplied is not None and meets(supplied, op, version))]
            providers = {r["Package"] for r in options}
            if len(providers) > 1:
                raise ValueError(f"ambiguous provider {name}: {sorted(providers)}")
        best = None
        for row in options:
            if best is None or meets(row["Version"], ">>", best["Version"]):
                best = row
            elif row["Version"] == best["Version"] and row["SHA256"] != best["SHA256"]:
                raise ValueError(f"ambiguous package bytes for {name}")
        return best

    def demand(group):
        atoms = [term(x) for x in group.split("|")]
        if any(have(*atom) for atom in atoms):
            return
        row = next((candidate for atom in atoms if (candidate := choose(*atom)) is not None), None)
        if row is None:
            raise ValueError(f"would change installed state for {group}")
        name = row["Package"]
        if name in selected:
            raise ValueError(f"incompatible dependency for {group}")
        selected[name] = row
        for key in ("Pre-Depends", "Depends"):
            for dependency in filter(None, row.get(key, "").split(",")):
                demand(dependency)

    for seed in SEEDS:
        demand(seed)
    for name, row in selected.items():
        for key in ("Breaks", "Conflicts"):
            for relation in filter(None, row.get(key, "").split(",")):
                peer, comparison, version = term(relation)
                if have(peer, comparison, version, exclude=name):
                    raise ValueError(f"{name} {key} {relation}")
    return selected, used
