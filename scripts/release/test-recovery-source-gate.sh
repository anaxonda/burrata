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

run_focused() {
    local stage="$1" fixture="$2" selected
    local -a args=(--locked -p burrata --lib --features recovery-package-qualification --color never "$fixture")
    run_test "$stage-list" "${args[@]}" -- --exact --list --format terse
    selected="$(grep -E ': (test|benchmark)$' "$scratch/$stage-list.log" || true)"
    if [[ "$(<"$scratch/$stage-list.exit")" == $'0\n0' &&
          "$selected" == "$fixture: test" ]]; then
        run_test "$stage" "${args[@]}" -- --exact --test-threads=1
    fi
}

run_focused supervisor "$supervisor"
run_focused seek "$seek"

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


def result(stage, fixtures, *, focused=False):
    exit_path = root / (stage + ".exit")
    selection = {}
    if focused:
        enumeration_code, enumeration_log_code = map(
            int, (root / (stage + "-list.exit")).read_text().splitlines()
        )
        selection = {"enumerationCargoExit": enumeration_code,
                     "enumerationLogExit": enumeration_log_code,
                     "exactEnumeration": exit_path.exists()}
        if not exit_path.exists():
            return {"status": "fixture_enumeration_invalid", **selection}
    elif not exit_path.exists():
        return {"status": workspace_state}
    code, log_code = map(int, exit_path.read_text().splitlines())
    counts = {fixture: 0 for fixture in fixtures}
    failures = set()
    saw_test_failure = False
    details = []
    lib_targets = 0
    test_targets = 0
    named_prefixes = 0
    named_failures = 0
    tail = []
    with (root / (stage + ".log")).open(errors="replace") as stream:
        for line in stream:
            line = line.rstrip("\n")
            if focused:
                line = line.rstrip()
                bare = line.strip()
                lib_targets += bare.startswith("Running unittests src/lib.rs (")
                test_targets += bare.startswith(("Running unittests ", "Running tests/", "Doc-tests "))
                named_prefixes += line == f"test {fixtures[0]} ..."
                named_failures += line == f"test {fixtures[0]} ... FAILED"
                if bare:
                    tail = [*tail[-1:], bare]
            for fixture in fixtures:
                if line == f"test {fixture} ... ok":
                    counts[fixture] += 1
                if line == f"test {fixture} ... FAILED":
                    failures.add(fixture)
            saw_test_failure |= line.startswith("test result: FAILED.")
            if len(details) < 4 and diagnostic.fullmatch(line):
                details.append(line)
    focused_verified = False
    if focused:
        aggregate = bool(tail and re.fullmatch(
            r"test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; [0-9]+ filtered out; finished in [0-9]+(?:\.[0-9]+)?s",
            tail[-1],
        ))
        complete = counts[fixtures[0]] == 1 and named_prefixes == 0
        split = counts[fixtures[0]] == 0 and named_prefixes == 1 and tail[:-1] == ["ok"]
        focused_verified = (test_targets == lib_targets == 1 and aggregate
                            and not named_failures and (complete or split))
        selection.update(verifiedSelectedPasses=int(code == log_code == 0 and focused_verified),
                         literalPassCount=counts[fixtures[0]])
        if code == log_code == 0 and focused_verified:
            counts[fixtures[0]] = 1
    if log_code:
        status = "log_capture_failed"
    elif code:
        status = "test_failed" if saw_test_failure or failures else "cargo_failed"
    elif focused and not focused_verified:
        status = "fixture_result_invalid"
    elif any(count != 1 for count in counts.values()):
        status = "fixture_pass_count_invalid"
    else:
        status = "passed"
    return {"status": status, "cargoExit": code, "logExit": log_code, "passCounts": counts,
            "failedNamedFixtures": sorted(failures), "supervisorDiagnostics": details, **selection}


stages = {
    "supervisor": result("supervisor", [supervisor], focused=True),
    "seek": result("seek", [seek], focused=True),
    "workspace": result("workspace", [supervisor, seek]),
}
if workspace_state == "focused_done":
    workspace_state = ("workspace_pending"
                       if all(stages[key]["status"] == "passed" for key in ("supervisor", "seek"))
                       else "skipped_focused_red")
    stages["workspace"]["status"] = workspace_state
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

if emit_receipt focused_done; then
    run_test workspace --workspace --locked --features burrata/recovery-package-qualification --color never
    emit_receipt workspace_incomplete
else
    exit 1
fi
