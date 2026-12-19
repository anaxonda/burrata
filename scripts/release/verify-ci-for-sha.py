#!/usr/bin/env python3
"""Require a successful ci.yml run for an exact commit before a release build starts.

release.yml used to rebuild and retest everything ci.yml had already proven for the same SHA.
This gate (a) refuses to start the expensive release build unless ci.yml succeeded for the exact
commit and (b) reports whether that run covered the full matrix, in which case the release build
skips its duplicate test steps (the installers are still built, signed and smoke-tested there).

Outputs (to $GITHUB_OUTPUT when set, always to stdout):
  ci_run_id   the ci.yml run that satisfied the gate (empty when skipped)
  ci_full     true when Linux, macOS, Windows checks and the Linux frontend tests all succeeded

Exit codes: 0 gate satisfied or skipped, 1 no successful CI run for the SHA, 2 usage or API error.
A run that is still in progress is waited for (--wait-minutes) so a tag push, which starts ci.yml
and release.yml together, does not need a manual re-dispatch.
"""
import argparse
import json
import os
import subprocess
import sys
import time

FULL_JOB_PREFIXES = ("Checks (ubuntu", "Checks (macos", "Checks (windows", "Frontend tests (ubuntu")


def gh_api(path):
    proc = subprocess.run(["gh", "api", path], capture_output=True, text=True)
    if proc.returncode != 0:
        raise RuntimeError(f"gh api {path} failed: {proc.stderr.strip()[:300]}")
    return json.loads(proc.stdout)


def list_runs(repo, sha, workflow, api=gh_api):
    data = api(f"repos/{repo}/actions/workflows/{workflow}/runs?head_sha={sha}&per_page=50")
    return [run for run in data.get("workflow_runs", []) if run.get("head_sha") == sha]


def is_full(jobs):
    """True when every full-matrix job family has at least one job and all of them succeeded."""
    for prefix in FULL_JOB_PREFIXES:
        family = [job for job in jobs if job.get("name", "").startswith(prefix)]
        if not family or any(job.get("conclusion") != "success" for job in family):
            return False
    return True


def evaluate(repo, sha, workflow, api=gh_api):
    """Return (state, run, full). state is 'success', 'pending' or 'missing'."""
    runs = list_runs(repo, sha, workflow, api)
    ok = [run for run in runs if run.get("status") == "completed" and run.get("conclusion") == "success"]
    best = None
    best_full = False
    # Prefer a run that proves the full matrix; fall back to the newest green run.
    for run in sorted(ok, key=lambda r: r.get("created_at", ""), reverse=True):
        jobs = api(f"repos/{repo}/actions/runs/{run['id']}/jobs?per_page=100").get("jobs", [])
        full = is_full(jobs)
        if best is None or (full and not best_full):
            best, best_full = run, full
        if best_full:
            break
    if best is not None:
        return "success", best, best_full
    if any(run.get("status") != "completed" for run in runs):
        return "pending", None, False
    return "missing", None, False


def emit(run_id, full):
    lines = [f"ci_run_id={run_id}", f"ci_full={'true' if full else 'false'}"]
    for line in lines:
        print(line)
    path = os.environ.get("GITHUB_OUTPUT")
    if path:
        with open(path, "a", encoding="utf-8") as handle:
            handle.write("\n".join(lines) + "\n")


def main(argv=None, api=gh_api, sleep=time.sleep, now=time.monotonic):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--repo", required=True)
    parser.add_argument("--sha", required=True)
    parser.add_argument("--workflow", default="ci.yml")
    parser.add_argument("--wait-minutes", type=float, default=0, help="wait this long for an in-progress run")
    parser.add_argument("--skip", action="store_true", help="explicit escape: do not require CI (printed as a warning)")
    args = parser.parse_args(argv)
    if len(args.sha) != 40 or any(c not in "0123456789abcdef" for c in args.sha):
        print("verify-ci-for-sha: --sha must be a full lowercase commit hash", file=sys.stderr)
        return 2
    if args.skip:
        print("::warning::CI gate skipped explicitly; this release build is not backed by a green ci.yml run", file=sys.stderr)
        emit("", False)
        return 0
    deadline = now() + args.wait_minutes * 60
    while True:
        try:
            state, run, full = evaluate(args.repo, args.sha, args.workflow, api)
        except RuntimeError as error:
            print(f"verify-ci-for-sha: {error}", file=sys.stderr)
            return 2
        if state == "success":
            print(f"CI run {run['id']} succeeded for {args.sha} (full matrix: {full}): {run.get('html_url', '')}", file=sys.stderr)
            emit(run["id"], full)
            return 0
        if state == "pending" and now() < deadline:
            print(f"ci.yml for {args.sha} still running; waiting", file=sys.stderr)
            sleep(60)
            continue
        reason = "is still running" if state == "pending" else "has no successful run"
        print(f"verify-ci-for-sha: ci.yml {reason} for {args.sha}. Push the commit and let CI go green first, "
              f"or dispatch release.yml with skip_ci_gate=true (emergency only).", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
