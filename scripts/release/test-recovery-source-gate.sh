#!/usr/bin/env bash
set -euo pipefail
supervisor=recovery_supervisor_linux::tests::launcher_authenticates_a_direct_child_and_rejects_missing_lock
seek=recovery_package_trace::tests::fixture_seek_forwards_the_observed_owner_and_keeps_failure_categories_bounded
scratch="$(mktemp -d "${RUNNER_TEMP:?}/recovery-source.XXXXXX")"
trap 'rm -rf -- "$scratch"' EXIT
mkdir -p .cache
run_test() {
    local stage="$1"
    shift
    local -a codes
    if cargo test "$@" 2>&1 | tee "$scratch/$stage.log"; then
        codes=(0 0)
    else
        codes=("${PIPESTATUS[@]}")
    fi
    printf '%s\n%s\n' "${codes[@]}" > "$scratch/$stage.exit"
}

run_test supervisor --locked -p burrata --lib --features recovery-package-qualification --color never "$supervisor" -- --exact --test-threads=1
run_test seek --locked -p burrata --lib --features recovery-package-qualification --color never "$seek" -- --exact --test-threads=1
one_pass() {
    [[ "$(<"$scratch/$1.exit")" == $'0\n0' ]] &&
        [[ "$(grep -Fxc "test $2 ... ok" "$scratch/$1.log")" == 1 ]]
}

emit_receipt() {
python3 - "$scratch" "$supervisor" "$seek" "$1" <<'PYTHON'
import json
import os
from pathlib import Path
import re
import sys

scratch, supervisor, seek, workspace_state = sys.argv[1:]
root = Path(scratch)
diagnostic = re.compile(
    r"role=(?:staged|owns-lock|failed|missing-lock) reopen=(?:true|false) "
    r"successor=(?:true|false) expected=(?:true|false) "
    r"outcome=(?:child-success|child-unsuccessful|io-[A-Za-z]+) "
    r"staged_progress=[a-zA-Z0-9 ,=()\->]{0,384}"
)


def result(stage, fixtures):
    exit_path = root / (stage + ".exit")
    if not exit_path.exists():
        return {"status": workspace_state}
    code, log_code = map(int, exit_path.read_text().splitlines())
    counts = {fixture: 0 for fixture in fixtures}
    failures = set()
    saw_test_failure = False
    details = []
    with (root / (stage + ".log")).open(errors="replace") as stream:
        for line in stream:
            line = line.rstrip("\n")
            for fixture in fixtures:
                if line == f"test {fixture} ... ok":
                    counts[fixture] += 1
                if line == f"test {fixture} ... FAILED":
                    failures.add(fixture)
            saw_test_failure |= line.startswith("test result: FAILED.")
            if len(details) < 4 and diagnostic.fullmatch(line):
                details.append(line)
    if log_code:
        status = "log_capture_failed"
    elif code:
        status = "test_failed" if saw_test_failure or failures else "cargo_failed"
    elif any(count != 1 for count in counts.values()):
        status = "fixture_pass_count_invalid"
    else:
        status = "passed"
    return {"status": status, "cargoExit": code, "logExit": log_code, "passCounts": counts,
            "failedNamedFixtures": sorted(failures), "supervisorDiagnostics": details}


stages = {
    "supervisor": result("supervisor", [supervisor]),
    "seek": result("seek", [seek]),
    "workspace": result("workspace", [supervisor, seek]),
}
passed = all(stage["status"] == "passed" for stage in stages.values())
receipt = {
    "schema": 1,
    "scope": "recovery-source-only",
    "sourceCommit": os.environ["GITHUB_SHA"],
    "runId": os.environ["GITHUB_RUN_ID"],
    "attempt": int(os.environ["GITHUB_RUN_ATTEMPT"]),
    "status": "passed" if passed else "pending" if workspace_state == "workspace_pending" else "failed",
    "stages": stages,
}
receipt_path = Path(".cache/recovery-source-result.json")
tmp = receipt_path.with_suffix(".tmp")
tmp.write_text(json.dumps(receipt, indent=2) + "\n")
tmp.replace(receipt_path)
sys.exit(0 if passed or workspace_state == "workspace_pending" else 1)
PYTHON
}

if one_pass supervisor "$supervisor" && one_pass seek "$seek"; then
    emit_receipt workspace_pending
    run_test workspace --workspace --locked --features burrata/recovery-package-qualification --color never
    emit_receipt workspace_incomplete
else
    emit_receipt skipped_focused_red
fi
