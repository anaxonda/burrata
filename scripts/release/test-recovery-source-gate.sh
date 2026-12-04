#!/usr/bin/env bash
set -euo pipefail
focused_fixtures=(
    supervisor recovery_supervisor_linux::tests::launcher_authenticates_a_direct_child_and_rejects_missing_lock
    seek recovery_package_trace::tests::fixture_seek_forwards_the_observed_owner_and_keeps_failure_categories_bounded
    scratch youtube_support::tests::profile_scratch_keeps_helper_archives_outside_reset_inventory
    witness_cutoff recovery_witness_linux::tests::exact_cutoff_stale_work_and_abrupt_exit_never_grant_proof
    witness_transport recovery_witness_linux::tests::transport_rejects_wrong_peer_truncated_oversized_and_expired_frames
    witness_lock recovery_witness_linux::tests::lock_evidence_requires_exclusive_original_inode_and_peer_owner
    lidarr artists::tests::lidarr_release_group_reuses_validated_response_and_searches_in_parallel
    delayed_work recovery_witness_linux::tests::work_frame_can_arrive_after_socket_limit_but_before_exit_cutoff
    restore_samples native_output::restore_sample_seal_does_not_advance_an_active_source
    restore_ingress graceful_exit::tests::restore_quiescence_reopens_only_before_adoption
    restore_cancel backup_manager::tests::qualified_restore_cancel_and_adoption_have_one_winner
    restore_checkpoint storage::tests::qualified_restore_checkpoint_commits_both_rows_before_freeze
    restore_grant recovery_witness_linux::tests::qualified_restore_proof_is_bound_to_exact_grant
    restore_claim backup_manager::qualified_restore_swap::tests::qualified_draft_applies_only_with_exact_successor_authority
    restore_prefixes backup_manager::qualified_restore_swap::tests::qualified_swap_fault_prefixes_recover_before_open
    restore_legacy_exclusion backup_manager::qualified_restore_swap::tests::qualified_publication_refuses_pending_legacy_restore_and_reset
    restore_foreign_live backup_manager::qualified_restore_swap::tests::qualified_swap_refuses_foreign_live_role_before_replacing_the_other
    restore_bad_rollback backup_manager::qualified_restore_swap::tests::qualified_swap_refuses_corrupt_rollback_copy_before_touching_live_pair
    restore_durability backup_manager::qualified_restore_swap::tests::qualified_restore_durability_reopens_exact_wal_or_committed_pair
)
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

for ((i=0; i<${#focused_fixtures[@]}; i+=2)); do
    run_focused "${focused_fixtures[i]}" "${focused_fixtures[i+1]}"
done

emit_receipt() {
python3 - "$scratch" "$1" "${focused_fixtures[@]}" <<'PYTHON'
import json
import os
from pathlib import Path
import re
import sys

scratch, workspace_state, *fixture_pairs = sys.argv[1:]
root = Path(scratch)
fixtures = dict(zip(fixture_pairs[::2], fixture_pairs[1::2], strict=True))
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


stages = {stage: result(stage, [fixture], focused=True)
          for stage, fixture in fixtures.items()}
stages["workspace"] = result("workspace", list(fixtures.values()))
if workspace_state == "focused_done":
    workspace_state = ("workspace_pending"
                       if all(stages[key]["status"] == "passed" for key in fixtures)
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
