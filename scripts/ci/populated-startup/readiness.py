"""Bounded standalone DEB custody and a single populated readiness observation."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile

from staging import ARCHIVES, PRODUCT, receive, select_deb, verify_metadata

MAX_EXPANDED = 2 * 1024**3
MAX_ELF = 256 * 1024**2


def package_elf(deb, timeout):
    process = subprocess.Popen(["/usr/bin/timeout", "--kill-after=3s", f"{timeout}s",
                                "/usr/bin/dpkg-deb", "--fsys-tarfile", str(deb)],
                               stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                               env={"PATH": "/usr/bin:/bin", "LANG": "C"})
    digest = None
    try:
        total = 0
        with tarfile.open(fileobj=process.stdout, mode="r|") as contents:
            for member in contents:
                total += member.size
                if total > MAX_EXPANDED:
                    raise ValueError("oversized DEB payload")
                if member.name.removeprefix("./") != "usr/bin/burrata":
                    continue
                if digest is not None or not member.isfile() or not member.mode & 0o111 or not 64 <= member.size <= MAX_ELF:
                    raise ValueError("invalid Burrata ELF member")
                stream = contents.extractfile(member)
                head = stream.read(64)
                if head[:6] != b"\x7fELF\x02\x01" or head[18:20] != b"\x3e\0":
                    raise ValueError("expected x86-64 ELF")
                hashed = hashlib.sha256(head)
                while block := stream.read(1024 * 1024):
                    hashed.update(block)
                digest = hashed.hexdigest()
        while process.stdout.read(1024 * 1024):
            pass
        if process.wait(timeout=5) or digest is None:
            raise ValueError("incomplete DEB ELF attestation")
        return digest
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
        process.stdout.close()


def coordinate(ports, scratch, *, run_id, job_id):
    pin = ARCHIVES["S"]
    receipt = dict(schemaVersion=1, scope="populated-first-launch-readiness", runId=run_id, jobId=job_id,
                   productSha=PRODUCT, producerRun=pin.run, artifactId=pin.artifact,
                   archiveSha256=pin.digest, archiveBytes=pin.size, scopeCleanup=False,
                   packageCleanup=False, profileCleanup=False)
    root = Path(tempfile.mkdtemp(prefix="populated-startup-", dir=scratch))
    scope = lease = None
    stage = "runner-admission"
    try:
        image, version = ports.preflight(root)
        receipt["runner"] = {"image": image, "version": version}
        stage = "standalone-deb-custody"
        verify_metadata(pin, ports.metadata(pin.artifact))
        archive, deb = root / "package.zip", root / "package.deb"
        with ports.stream(pin.artifact) as stream:
            receive(stream, archive, pin.size, pin.digest)
        receipt["debSha256"] = select_deb(archive, deb)
        archive.unlink()
        receipt["elfSha256"] = package_elf(deb, min(30, ports.check_budget()))
        stage = "package-install"
        lease = ports.package_lease(deb)
        executable = lease.install_and_verify_tuple()
        with executable.open("rb") as consumed:
            if hashlib.file_digest(consumed, "sha256").hexdigest() != receipt["elfSha256"]:
                raise ValueError("installed ELF mismatch")
        stage = "private-startup"
        scope = ports.sample_scope(root, 1, "S")
        sample = scope.run(executable, receipt["elfSha256"])
        allowed = {"outcome", "readyBracketMs", "runnerMonotonicMsSinceLaunchCall",
                   "webviewNavigationMs", "webviewEpochOffsetFromAutomationCreationMs",
                   "profileSeedSha256", "fixtureRows", "functionalAction", "nativeProcessMs"}
        if not sample.keys() <= allowed:
            raise ValueError("unexpected worker receipt")
        receipt["sample"] = sample
        receipt["status"] = ("observed" if sample["outcome"] == "ready-observed"
                             and sample["functionalAction"] is True else "incomplete")
    except Exception:
        receipt.update(status="incomplete", failedStage=stage)
    finally:
        try:
            receipt["scopeCleanup"] = scope is None or scope.close_and_verify_empty()
        except Exception:
            pass
        if receipt["scopeCleanup"]:
            try:
                receipt["packageCleanup"] = lease is None or lease.remove_and_verify_absent()
            except Exception:
                pass
        if receipt["scopeCleanup"] and receipt["packageCleanup"]:
            try:
                shutil.rmtree(root)
                receipt["profileCleanup"] = not root.exists()
            except OSError:
                pass
        if not all(receipt[key] for key in ("scopeCleanup", "packageCleanup", "profileCleanup")):
            receipt.update(status="incomplete", failedStage="cleanup")
        raw = json.dumps(receipt, allow_nan=False, separators=(",", ":"))
        if len(raw.encode()) > 8192:
            raise ValueError("readiness receipt exceeds cap")
        with (scratch / "populated-startup-readiness.json").open("x") as out:
            out.write(raw + "\n")
    return 0 if receipt["status"] == "observed" else 1
