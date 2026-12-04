"""Pure paired-custody helpers. The held package has no launch or dispatch path."""
from hashlib import sha256
import json
from pathlib import Path, PurePosixPath
import re
import stat
import tarfile
from zipfile import ZipFile

import matched_startup_receipt as package
import prefix_abi

PREFIX_LIMIT = 32 * 1024**2
ELF_DEB_LIMIT = 512 * 1024**2
RECEIPT_LIMIT = 128 * 1024


def need(condition, message):
    if not condition:
        raise ValueError(message)


def terminal(run, jobs, pin, expected):
    for key, value in {
        "id": pin["run"], "head_sha": pin["head"], "workflow_id": pin["workflow"],
        "run_attempt": pin["attempt"], "status": "completed", "conclusion": "success",
        "event": "workflow_dispatch",
    }.items():
        need(run.get(key) == value, f"producer {key} mismatch")
    ids = {job["id"] for job in jobs}
    need(len(ids) == len(jobs) == pin["jobsExpected"] and expected <= ids,
         "unexpected producer job inventory")
    for job in jobs:
        want = "success" if job["id"] in expected else "skipped"
        need(job["run_id"] == pin["run"] and job["head_sha"] == pin["head"]
             and job["run_attempt"] == pin["attempt"] and job["status"] == "completed"
             and job["conclusion"] == want, "unexpected producer job outcome")


def artifact(meta, pin, producer):
    need(type(pin["artifact"]) is int and meta["id"] == pin["artifact"], "artifact remains unbound")
    need(meta["expired"] is False and meta["name"] == pin["name"]
         and meta["size_in_bytes"] == pin["archiveBytes"]
         and meta["digest"] == "sha256:" + pin["archiveSha256"]
         and meta["workflow_run"]["id"] == producer["run"]
         and meta["workflow_run"]["head_sha"] == producer["head"]
         and meta["workflow_run"]["repository_id"] == 1418340341
         and meta["workflow_run"]["head_repository_id"] == 1418340341,
         "artifact metadata does not match the approved producer")


def open_zip(path, pin, limits):
    need(path.is_file() and not path.is_symlink() and path.stat().st_size == pin["archiveBytes"]
         and prefix_abi.hash_file(path) == pin["archiveSha256"], "outer archive mismatch")
    bundle = ZipFile(path)
    try:
        entries = bundle.infolist()
        need(len(entries) == len(limits) and {member.orig_filename for member in entries} == limits.keys(),
             "unexpected ZIP members")
        for member in entries:
            need(stat.S_IFMT(member.external_attr >> 16) in (0, stat.S_IFREG)
                 and 0 < member.file_size <= limits[member.orig_filename], "unsafe ZIP member")
    except Exception:
        bundle.close()
        raise
    return bundle


def copy_member(source, destination, size, expected):
    digest = sha256()
    remaining = size
    with destination.open("xb") as target:
        while remaining:
            block = source.read(min(remaining, 1024 * 1024))
            need(bool(block), "truncated archive member")
            remaining -= len(block)
            digest.update(block)
            target.write(block)
        need(not source.read(1) and digest.hexdigest() == expected, "archive member digest mismatch")


def prefix_bundle(path, pin, private):
    with open_zip(path, pin, {"prefix.tar.gz": PREFIX_LIMIT, "prefix-receipt.json": RECEIPT_LIMIT}) as bundle:
        for name, digest in (("prefix.tar.gz", pin["prefixSha256"]), ("prefix-receipt.json", pin["receiptSha256"])):
            with bundle.open(name) as source:
                copy_member(source, private / name, bundle.getinfo(name).file_size, digest)
    receipt = json.loads((private / "prefix-receipt.json").read_bytes())
    need(receipt["builderImage"] == prefix_abi.IMAGE and receipt["fixedPrefix"] == str(prefix_abi.PREFIX),
         "prefix receipt describes a different runtime")
    return receipt


def extract_prefix(tar_path, root, receipt):
    members = receipt["members"]
    need(root.is_dir() and not root.is_symlink() and not any(root.iterdir())
         and 0 < len(members) <= 1024, "expected empty owned prefix root")
    seen = set()
    links = []
    total = 0
    with tarfile.open(tar_path, mode="r|gz") as archive:
        for entry in archive:
            name = entry.name.rstrip("/")
            if name == "prefix" and entry.isdir() and not seen:
                seen.add("")
                continue
            path = PurePosixPath(name)
            need(path.parts and path.parts[0] == "prefix" and path.as_posix() == name
                 and ".." not in path.parts, "unsafe prefix path")
            rel = PurePosixPath(*path.parts[1:]).as_posix()
            need(rel in members and rel not in seen and re.fullmatch(r"[A-Za-z0-9_.+/@-]+", rel),
                 "unknown or duplicate prefix member")
            seen.add(rel)
            target = root / rel
            spec = members[rel]
            need(target.parent.is_dir() and not target.parent.is_symlink(), "invalid prefix member parent")
            if entry.isdir():
                need(spec == {"directoryMode": entry.mode}, "prefix directory metadata mismatch")
                target.mkdir()
                target.chmod(entry.mode)
            elif entry.isfile():
                total += entry.size
                need(total <= 128 * 1024**2 and spec["mode"] == entry.mode and spec["size"] == entry.size,
                     "prefix member exceeds admitted bytes or mode")
                with archive.extractfile(entry) as source:
                    copy_member(source, target, entry.size, spec["sha256"])
                target.chmod(entry.mode)
            elif entry.issym():
                need(spec == {"link": entry.linkname} and not Path(entry.linkname).is_absolute(),
                     "prefix symlink mismatch")
                links.append((target, entry.linkname))
            else:
                raise ValueError("forbidden prefix member type")
    need(seen == members.keys() | {""}, "prefix inventory incomplete")
    # Install links after regular files, so no archive write traverses a link.
    for path, link in links:
        path.symlink_to(link)
    need(prefix_abi.inventory(root) == members, "extracted prefix inventory mismatch")


def admit_abi(receipt_path, prefix_pin, abi_path):
    need(prefix_abi.hash_file(receipt_path) == prefix_pin["receiptSha256"], "wrong prefix producer receipt")
    need(abi_path.resolve() == Path(prefix_abi.__file__).resolve()
         and prefix_abi.hash_file(abi_path) == prefix_pin["abiSourceSha256"], "wrong consumer loader verifier")
    needed = json.loads(receipt_path.read_bytes())
    need(prefix_abi.identify(prefix_abi.PREFIX) == needed, "final consumer ABI/loader mismatch")


def parity_bundle(path, apps):
    with open_zip(path, apps["parity"], {"matched-startup-verdict.json": 4096}) as bundle:
        verdict = json.loads(bundle.read("matched-startup-verdict.json"))
    need(verdict.get("status") == "passed" and verdict.get("runId") == apps["run"]
         and verdict.get("workflowSha") == apps["head"]
         and all(verdict.get(key) is True for key in ("receiptParity", "completeStagedParity",
                 "completeDebMemberParity", "appElfDifferenceOnly")), "producer parity verdict mismatch")
    seal = verdict.get("mediaSealSha256", "")
    need(isinstance(seal, str) and len(seal) == 64 and all(c in "0123456789abcdef" for c in seal),
         "invalid shared media seal")
    arms = verdict["arms"]
    need(set(arms) == {"A", "B"}, "unexpected verdict arm inventory")
    for arm in arms:
        row = arms[arm]
        need(set(row) == {"sourceCommit", "sourceTree", "debSha256", "elfSha256"}
             and row["sourceCommit"] == apps[arm]["source"] and row["sourceTree"] == apps[arm]["tree"],
             "wrong producer verdict arm")
        for key in ("debSha256", "elfSha256"):
            digest = row[key]
            need(isinstance(digest, str) and len(digest) == 64
                 and all(c in "0123456789abcdef" for c in digest), "invalid producer verdict digest")
    need(all(arms["A"][key] != arms["B"][key] for key in ("debSha256", "elfSha256")),
         "producer verdict arms alias")
    return verdict


def app_bundle(path, artifact_pin, arms, arm, private):
    member = "Burrata_0.1.66_amd64.deb"
    with open_zip(path, artifact_pin, {member: ELF_DEB_LIMIT, "receipt.json": 8192}) as bundle:
        receipt = json.loads(bundle.read("receipt.json"))
        pin = arms[arm]
        need(receipt["arm"] == arm and receipt["sourceCommit"] == pin["source"] and receipt["sourceTree"] == pin["tree"]
             and receipt["runId"] == arms["run"] and receipt["attempt"] == arms["attempt"]
             and receipt["parity"]["workflowSha"] == arms["head"] and receipt["debMember"] == member
             and receipt["debBytes"] == bundle.getinfo(member).file_size, "unbound app receipt")
        deb = private / f"arm-{arm}.deb"
        with bundle.open(member) as source:
            copy_member(source, deb, receipt["debBytes"], receipt["debSha256"])
    need(package.main_elf(deb) == receipt["elfSha256"], "unexpected app ELF identity")
    return receipt, deb


def admit_pair(plan, app_run, app_jobs, artifacts, archives, staged, prefix_receipt, abi_path):
    """Require staged custody and final-runtime loader proof before either arm is eligible."""
    need(plan["authority"] == "exact-authorized", "consumer remains held")
    apps = plan["apps"]
    need(prefix_abi.hash_file(Path(package.__file__)) == apps["receiptSourceSha256"], "wrong app receipt verifier")
    terminal(app_run, app_jobs, apps, {apps["prepareJob"], apps["sealJob"], apps["parityJob"],
                                         apps["A"]["job"], apps["B"]["job"]})
    need(set(artifacts) == set(archives) == {"A", "B"}, "incomplete app artifact inventory")
    receipts = {}
    for arm in ("A", "B"):
        pin = apps[arm].get("artifact")
        need(isinstance(pin, dict), "app artifact pin pending")
        need(pin["name"] == f"matched-startup-deb-{arm}-{apps[arm]['source']}", "wrong arm artifact name")
        artifact(artifacts[arm], pin, apps)
        receipts[arm], _ = app_bundle(archives[arm], pin, apps, arm, staged)
    need(apps["A"]["artifact"]["artifact"] != apps["B"]["artifact"]["artifact"], "app artifacts alias")
    package.compare(receipts["A"], receipts["B"])
    admit_abi(prefix_receipt, plan["prefix"], abi_path)
    return {"packageParity": True, "finalConsumerAbi": True, "scope": "nonexecuting-admission"}

def stage_prefix(plan, run, jobs, metadata, archive, private, extracted):
    """Verify original prefix producer and materialize the pinned member inventory."""
    need(plan["authority"] == "exact-authorized", "consumer remains held")
    pin = plan["prefix"]
    terminal(run, jobs, pin, {pin["job"]})
    artifact(metadata, pin, pin)
    receipt = prefix_bundle(archive, pin, private)
    extract_prefix(private / "prefix.tar.gz", extracted, receipt)
    return private / "prefix-receipt.json"
