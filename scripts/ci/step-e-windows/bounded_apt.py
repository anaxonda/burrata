"""Provision the existing CI package lists with bounded signed Jammy acquisition."""

import argparse
import os
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

BUILD_DOWNLOAD_SECONDS = 720  # Original E resolver downloaded 161 MB in 508 seconds.
LIVE_DOWNLOAD_SECONDS = 150   # Preserve the existing 15-minute live job budget.
KEYRING = Path("/usr/share/keyrings/ubuntu-archive-keyring.gpg")
OPTIONS = [
    "-o", "Acquire::Retries=0",
    "-o", "Acquire::http::Timeout=15",
    "-o", "Acquire::https::Timeout=15",
    "-o", "APT::Update::Error-Mode=any",
    "-o", "Acquire::AllowInsecureRepositories=false",
    "-o", "Acquire::AllowDowngradeToInsecureRepositories=false",
]
TRANSPORT = re.compile(
    r"Could not (?:connect|resolve)|Temporary failure resolving|"
    r"Connection (?:timed out|refused|reset|failed)|"
    r"Network is unreachable", re.I
)
TRUST = re.compile(
    r"signatur|NO_PUBKEY|EXPKEYSIG|BADSIG|GPG error|not signed|certificate|"
    r"does not have a Release file|Hash Sum mismatch|unexpected size|"
    r"Release file .*expired|unauthenticated|untrusted", re.I
)


HARD_HTTP = re.compile(r"(?:^|\s)[45][0-9]{2}(?:\s+[A-Za-z]|\s*$)")


def transport_diagnostic(line):
    return TRANSPORT.search(line) is not None and HARD_HTTP.search(line) is None


def transport_only(output):
    if TRUST.search(output):
        return False

    harmless = {
        "E: Some index files failed to download. They have been ignored, or old ones used instead.",
        "E: Unable to fetch some archives, maybe run apt-get update or try with --fix-missing?",
    }
    lines = output.splitlines()
    fetch_failed = False
    for index, line in enumerate(lines):
        if line.startswith("Err:"):
            number, _, location = line.partition(" ")
            if not re.fullmatch(r"Err:[0-9]+", number) or not location or HARD_HTTP.search(location):
                return False
            details = []
            for following in lines[index + 1:]:
                if not following.startswith((" ", "\t")):
                    break
                if detail := following.strip():
                    details.append(detail)
            if not details or not all(map(transport_diagnostic, details)):
                return False
        elif line.startswith("E: Failed to fetch "):
            if not transport_diagnostic(line):
                return False
            fetch_failed = True
        elif line.startswith(("E:", "W:")) and line not in harmless:
            return False
    return fetch_failed


def apt(route, stage, seconds, source_options, args):
    started = time.monotonic()
    command = ["sudo", "timeout", "--kill-after=5s", f"{seconds}s", "env", "LC_ALL=C",
               "DEBIAN_FRONTEND=noninteractive", "apt-get", *OPTIONS, *source_options, *args]
    result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            check=False, text=True, errors="replace")
    sys.stdout.write(result.stdout)
    exit_code = result.returncode
    state = ("pass" if exit_code == 0 else "trust" if TRUST.search(result.stdout) else
             "timeout" if exit_code in {124, 137} else
             "transport" if transport_only(result.stdout) else "other")
    print(f"apt_result route={route} stage={stage} category={state} exit={exit_code} "
          f"elapsed_seconds={time.monotonic() - started:.1f}", flush=True)
    return state, exit_code


def acquire(route, options, packages, download_seconds):
    state, status = apt(route, "update", 90, options, ["update"])
    if status:
        return state, status
    return apt(route, "download", download_seconds, options, ["--download-only", "install", "-y", *packages])


def fallback_sources():
    return "".join(
        f"deb [signed-by={KEYRING}] https://{host}/ubuntu {suite} main restricted universe multiverse\n"
        for host, suite in (("archive.ubuntu.com", "jammy"), ("archive.ubuntu.com", "jammy-updates"),
                            ("archive.ubuntu.com", "jammy-backports"), ("security.ubuntu.com", "jammy-security"))
    )


def provision(packages, download_seconds=BUILD_DOWNLOAD_SECONDS):
    route = "runner"
    options = []
    state, status = acquire(route, options, packages, download_seconds)
    with TemporaryDirectory(prefix="burrata-apt-") as scratch:
        if state == "transport":
            if not KEYRING.is_file():
                raise ValueError("fallback Ubuntu archive keyring missing")
            source = Path(scratch) / "ubuntu.list"
            source.write_text(fallback_sources())
            options = ["-o", f"Dir::Etc::sourcelist={source}", "-o", "Dir::Etc::sourceparts=-",
                       "-o", "APT::Get::List-Cleanup=0"]
            route = "ubuntu-https"
            state, status = acquire(route, options, packages, download_seconds)
        if status:
            return status
        _, status = apt(route, "install", 240, options, ["--no-download", "install", "-y", *packages])
        return status


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--live-smoke", action="store_true")
    parser.add_argument("packages", nargs="+")
    args = parser.parse_args()
    packages = args.packages
    if not packages or any(not re.fullmatch(r"[a-z0-9][a-z0-9+.-]*", package) for package in packages):
        raise SystemExit("expected existing package names")
    os.umask(0o022)
    download_seconds = LIVE_DOWNLOAD_SECONDS if args.live_smoke else BUILD_DOWNLOAD_SECONDS
    return provision(packages, download_seconds)


if __name__ == "__main__":
    raise SystemExit(main())
