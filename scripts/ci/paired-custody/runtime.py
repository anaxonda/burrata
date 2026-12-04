"""Resolve signed dependencies and verify loader mappings in an extract-only image."""
from hashlib import sha256
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys

from custody import admit_abi, need
from prefix_abi import PREFIX, LOADER, command, hash_file, parse_loader

DPKG = "/usr/bin/dpkg-deb"
STATUS = Path("/var/lib/dpkg/status")
MATCH = re.compile(r"^Inst ([a-z0-9][a-z0-9+.-]*)(?::amd64)? \((\S+) .* \[(amd64|all)\]\)$")


def output(*args, timeout=30):
    result = subprocess.run(args, check=True, timeout=timeout, text=True,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    need(len(result.stdout) <= 4 * 1024**2, "oversized command output")
    return result.stdout


def identity(deb):
    return tuple(output(DPKG, "-f", deb, field).strip() for field in ("Package", "Version", "Architecture"))


def installed_names(status):
    return set(re.findall(r"^Package: (\S+)$", status, re.M))


def suite_plan(text, app_version):
    need(not any(line.startswith(("Remv ", "Purg ")) for line in text.splitlines()),
         "consumer dependency removal")
    deps = set()
    seen_app = 0
    for line in text.splitlines():
        if not line.startswith("Inst "):
            continue
        match = MATCH.fullmatch(line)
        need(match is not None, "consumer dependency replacement or unsupported transaction")
        name, version, arch = match.groups()
        if name == "burrata":
            need(version == app_version and arch == "amd64", "unexpected application version")
            seen_app += 1
        else:
            need((name, version, arch) not in deps, "duplicate consumer dependency")
            deps.add((name, version, arch))
    need(seen_app == 1, "missing exact application transaction")
    names = {item[0] for item in deps}
    need(len(names) == len(deps) <= 256, "ambiguous or oversized consumer transaction")
    return sorted(deps)


def signed_pin(apt, item):
    name, version, architecture = item
    records = output("apt-cache", *apt, "show", f"{name}={version}").strip().split("\n\n")
    pins = set()
    for record in records:
        fields = dict(line.split(": ", 1) for line in record.splitlines()
                      if re.match(r"^[A-Za-z][A-Za-z0-9-]*: ", line))
        if (fields.get("Package"), fields.get("Version"), fields.get("Architecture")) != item:
            continue
        checksum, size, filename = (fields.get(key, "") for key in ("SHA256", "Size", "Filename"))
        if (re.fullmatch(r"[a-f0-9]{64}", checksum) and size.isdecimal()
                and re.fullmatch(r"pool/[A-Za-z0-9.+_~/-]+\.deb", filename)
                and ".." not in Path(filename).parts):
            pins.add((checksum, int(size)))
    need(len(pins) == 1, "consumer dependency missing an unambiguous signed digest")
    digest, size = next(iter(pins))
    need(0 < size <= 300_000_000, "consumer dependency exceeds bound")
    return digest, size


def passive_extract(deb, dest):
    # dpkg-deb --extract does not update dpkg state or run scripts/triggers.
    subprocess.run([DPKG, "--extract", deb, dest], check=True, timeout=60,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def projected_status(closure):
    base = STATUS.read_text().strip()
    names = installed_names(base)
    stanzas = [base]
    for deb in closure:
        name, _, _ = identity(deb)
        need(name not in names, "closure would replace a base package")
        names.add(name)
        control = output(DPKG, "-f", deb).strip()
        need(not re.search(r"^Status:", control, re.M), "unexpected status field")
        stanzas.append(control + "\nStatus: install ok installed")
    need(len(names) == 285, "projected builder closure differs")
    return "\n\n".join(stanzas) + "\n", names


def runtime(staged, apt):
    original_status = hash_file(STATUS)
    base_closure = sorted(Path("/scratch/cache/archives").glob("*.deb"))
    need(len(base_closure) == 184, "incomplete signed prefix closure")
    snapshot, names = projected_status(base_closure)
    database = Path("/scratch/projected-dpkg")
    database.mkdir()
    fake = database / "status"
    fake.write_text(snapshot)
    rows = output("/usr/bin/dpkg-query", "--admindir", database, "-W",
                  "-f=${Package}\t${Version}\t${Architecture}\t${db:Status-Abbrev}\n")
    projected = []
    for row in rows.splitlines():
        name, version, arch, state_code = row.split("\t")
        need(state_code == "ii ", "uninstalled package in projected closure")
        projected.append(f"{name}\t{version}\t{arch}\n")
    need("".join(sorted(projected)).encode() == Path("/smoke/expected-final-dpkg.tsv").read_bytes(),
         "projected builder inventory differs from exact prefix receipt")
    state = [*apt, "-o", f"Dir::State::status={fake}"]
    package_paths = {arm: staged / f"arm-{arm}.deb" for arm in ("A", "B")}
    plans = {}
    for arm, deb in package_paths.items():
        need(identity(deb) == ("burrata", "0.1.66", "amd64"), "unexpected app control identity")
        plans[arm] = suite_plan(output("apt-get", *state, "--simulate", "--no-remove",
                                      "--no-install-recommends", "install", deb), "0.1.66")
    need(plans["A"] == plans["B"], "A/B signed dependency plans differ")
    need(not names.intersection(row[0] for row in plans["A"]), "consumer needs a base replacement")
    expected = {row: signed_pin(apt, row) for row in plans["A"]}
    need(sum(size for _, size in expected.values()) <= 600_000_000, "consumer download exceeds bound")
    app_cache = Path("/scratch/consumer-cache/archives")
    (app_cache / "partial").mkdir(parents=True)
    if expected:
        subprocess.run(["apt-get", *state, "-o", f"Dir::Cache::archives={app_cache}",
                        "--download-only", "--no-remove", "--no-install-recommends", "-y",
                        "install", package_paths["A"]], check=True, timeout=450)
    found = {}
    for deb in app_cache.glob("*.deb"):
        row = identity(deb)
        need(row in expected and row not in found, "unexpected dependency download")
        digest, size = expected[row]
        need(deb.stat().st_size == size and hash_file(deb) == digest, "signed consumer dependency mismatch")
        found[row] = deb
    need(found.keys() == expected.keys(), "missing signed consumer dependencies")
    print("PASS signed same-arm dependency plan and archive digests", file=sys.stderr, flush=True)
    for row in plans["A"]:
        subprocess.run(["/bin/bash", "/custody/extract-runtime.sh", "/", found[row], expected[row][0]],
                       check=True, timeout=150)
    # Build only loader metadata. There is no init, package install, hook or service.
    subprocess.run(["/sbin/ldconfig", "-X"], check=True, timeout=30)
    pins = json.loads(Path(__file__).with_name("pins.json").read_bytes())
    admit_abi(staged / "prefix-receipt.json", pins["prefix"], Path(__file__).with_name("prefix_abi.py"))
    cheap = json.loads((staged / "cheap.json").read_bytes())
    loader_proofs = {}
    for arm, deb in package_paths.items():
        dest = Path("/workspace-build") / f"app-{arm}"
        dest.mkdir()
        try:
            passive_extract(deb, dest)
            exe = dest / "usr/bin/burrata"
            need(exe.resolve(strict=True) == exe and hash_file(exe) == cheap["arms"][arm]["elfSha256"],
                 "extracted app ELF identity changed")
            header = command("/usr/bin/readelf", "-lW", exe)
            need(f"[Requesting program interpreter: {LOADER}]" in header, "unexpected app interpreter")
            # No private Weston LD_LIBRARY_PATH is inherited by either app.
            resolved = parse_loader(command(LOADER, "--list", exe), dest)
            loader_proofs[arm] = sha256(json.dumps(resolved, sort_keys=True).encode()).hexdigest()
        finally:
            shutil.rmtree(dest)
    need(loader_proofs["A"] == loader_proofs["B"], "A/B app loader maps differ")
    need(hash_file(STATUS) == original_status, "dpkg status changed during extraction-only check")
    return {
        "status": "pass", "scope": "extract-only-consumer-abi", "packageParity": True,
        "producerParityArchiveSha256": cheap["producerParityArchiveSha256"],
        "passiveControlMembers": cheap["controlMembers"], "arms": cheap["arms"],
        "signedDependencyPlanSha256": sha256(json.dumps(
            [[*row, *expected[row]] for row in plans["A"]], separators=(",", ":")
        ).encode()).hexdigest(),
        "dependencyCount": len(expected), "prefixLoaderMatch": True, "appLoaderSha256": loader_proofs,
        "dpkgStatusUnchanged": True, "appProcessesStarted": 0, "servicesStarted": 0,
    }


if __name__ == "__main__":
    print(json.dumps(runtime(Path(sys.argv[1]), sys.argv[2:]), sort_keys=True))
