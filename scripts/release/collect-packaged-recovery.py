#!/usr/bin/env python3
"""Hosted, synthetic-only DEB Recovery collector. Raw records stay in case scratch."""
import argparse
from contextlib import closing, contextmanager, suppress
from enum import Enum
import hashlib
import importlib.util
import json
import math
import os
from pathlib import Path
import posixpath
import select
import signal
import sqlite3
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
from collections import defaultdict
import uuid
import zipfile

SOURCE_BRANCH = "refs/heads/codex3-recovery-package-proof"
MARKER = ".burrata-session-marker.json"
MAX_TRACE = 256 * 2048
TARGET = "x86_64-unknown-linux-gnu"
ACTOR_EXITED = object()
RESTORE_JOB_STATES = {"queued", "running", "complete", "failed", "canceled"}
RESTORE_JOB_TERMINAL = {"complete", "failed", "canceled"}



class EvidenceError(Exception):
    pass


class Inconclusive(EvidenceError):
    pass

class RestoreSuccessorTimeout(Inconclusive):
    def __init__(self, stage, certification, boundary, work_failure=None):
        super().__init__(stage)
        self.certification = certification
        self.boundary = boundary
        self.work_failure = work_failure


class ResetReadinessTimeout(Inconclusive):
    def __init__(self, stage, observations, certification=None):
        super().__init__(stage)
        self.observations = observations
        self.certification = certification


RESET_WAIT_STAGES = {
    "initial": "reset_initial_interactive",
    "successor": "reset_successor_interactive",
}
RESTORE_WAIT_STAGES = {
    "source_initial": "restore_source_initial_interactive",
    "target_initial": "restore_target_initial_interactive",
    "target_successor": "restore_target_successor_interactive",
}
RESET_CHILD_EVENTS = {
    "child_lock": "childLockSeen",
    "child_claim": "childClaimSeen",
    "child_arm": "childArmSeen",
}
RESET_PROCESS_EVENTS = {
    "startup_authority": "startupAuthoritySeen",
    "journal_begin": "journalBeginSeen",
    "journals_opened": "journalsOpenedSeen",
    "reset_finished": "resetFinishedSeen",
}


EXIT_CERTIFICATION_PHASES = {
    "request_poll_failed", "pre_request_exit", "no_readable_request",
    "request_processing_failed", "request_refused", "grant_write_failed",
    "work_processing_failed", "work_refused", "release_processing_failed",
    "release_refused", "exit_observation_failed", "exit_uncertified", "certified",
}
OS_EXIT_CLASSES = {"success", "nonzero", "signaled", "unavailable"}


def exit_certification(row, excluded, observed):
    if row["event"] != "exit_certification":
        return None
    facts = row.get("facts")
    if not isinstance(facts, dict) or facts.keys() != {"child", "phase", "osExit"}:
        return None
    child, phase, disposition = (facts[key] for key in ("child", "phase", "osExit"))
    if type(child) is not int or child not in excluded:
        return None
    owner = observed.get(child)
    if owner is None or row["pid"] != owner[0]["parent"]:
        return None
    if (not isinstance(phase, str) or phase not in EXIT_CERTIFICATION_PHASES
            or not isinstance(disposition, str) or disposition not in OS_EXIT_CLASSES):
        return None
    return {"phase": phase, "osExit": disposition}


RESTORE_PRODUCER_WORK_STAGES = {
    "grant", "drain", "history_freeze", "final_pair_commit", "draft_publication",
    "helper_shutdown", "prepared_marker", "work_report",
}
RESTORE_WITNESS_WORK_STAGES = {
    "frame_eof", "frame_cutoff", "frame_size", "frame_read", "frame_decode",
    "peer", "profile_lock", "prepared_marker", "qualified_draft",
}


def restore_work_failure(rows, excluded, observed, session, certification):
    if len(excluded) != 1 or certification is None or certification["phase"] != "work_processing_failed":
        return None
    child, = excluded
    owner = observed.get(child)
    if owner is None:
        return None
    parent = owner[0]["parent"]

    def owned_rows(event, pid):
        return [row for row in rows if row["event"] == event and row["pid"] == pid]

    def owned_child_rows(event):
        candidates = []
        for row in owned_rows(event, parent):
            facts = row.get("facts")
            subject = facts.get("child") if isinstance(facts, dict) else None
            if type(subject) is int and subject != child:
                continue
            candidates.append(row)
        return candidates

    witness = owned_child_rows("restore_witness_work_failure")
    terminal = owned_child_rows("exit_certification")
    if (len(witness) != 1 or len(terminal) != 1
            or exit_certification(terminal[0], excluded, observed) != certification
            or not ordered(witness[0], terminal[0])):
        return None
    facts = witness[0].get("facts")
    if not isinstance(facts, dict) or facts.keys() != {"child", "session", "attempt", "stage"}:
        return None
    attempt = facts["attempt"]
    try:
        token = uuid.UUID(attempt) if isinstance(attempt, str) else None
    except ValueError:
        return None
    if (type(facts["child"]) is not int or facts["child"] != child
            or not isinstance(session, str) or not session or facts["session"] != session
            or token is None or token.int == 0 or str(token) != attempt
            or not isinstance(facts["stage"], str) or facts["stage"] not in RESTORE_WITNESS_WORK_STAGES):
        return None
    result = {"witness": facts["stage"]}
    producer = owned_rows("restore_producer_work_failure", child)
    if len(producer) == 1 and ordered(producer[0], terminal[0]):
        source = producer[0].get("facts")
        if (isinstance(source, dict) and source.keys() == {"session", "attempt", "stage"}
                and source["session"] == session and source["attempt"] == attempt
                and isinstance(source["stage"], str) and source["stage"] in RESTORE_PRODUCER_WORK_STAGES):
            result["producer"] = source["stage"]
    return result


def restore_successor_boundary(rows, excluded, observed, old_session):
    if len(excluded) != 1 or not isinstance(old_session, str) or not old_session:
        return None
    old, = excluded
    owner = observed.get(old)
    if owner is None:
        return None
    parent = owner[0]["parent"]

    def owned_row(event, pid, *, subject=None, exclude_subject=None, **facts):
        candidates = []
        for row in rows:
            if row["event"] != event or row["pid"] != pid:
                continue
            actual = row.get("facts")
            require(isinstance(actual, dict), "restore_trace_facts")
            if subject is not None and actual.get("child") != subject:
                continue
            if exclude_subject is not None and actual.get("child") == exclude_subject:
                continue
            candidates.append(row)
        require(len(candidates) == 1, "restore_trace_uniqueness")
        row = candidates[0]
        actual = row["facts"]
        require(all(type(actual.get(key)) is type(value) and actual[key] == value
                    for key, value in facts.items()), "restore_trace_facts")
        return row

    def next_row(prior_row, event, pid, **facts):
        row = owned_row(event, pid, **facts)
        require(ordered(prior_row, row), "restore_trace_order")
        return row

    boundary = "staged_intent"
    try:
        staged = owned_row("staged_intent", old, intent="Restore", phase="prepared")
        boundary = "certified_predecessor_exit"
        exited = next_row(staged, "child_exit", parent, subject=old, child=old, session=old_session,
                          certified=True, success=True)
        boundary = "successor_lock"
        lock = next_row(exited, "child_lock", parent, exclude_subject=old, previous=old_session)
        child = lock["facts"].get("child")
        require(type(child) is int and child > 0 and child not in (old, parent),
                "restore_trace_child")
        boundary = "restore_claim"
        claim = next_row(lock, "child_claim", parent, subject=child)
        require(claim["facts"] == {"child": child, "previous": old_session,
                                   "claimed": True, "intent": "Restore"}, "restore_trace_claim")
        require(claim["facts"]["claimed"] is True, "restore_trace_claim")
        boundary = "successor_arm"
        arm = next_row(claim, "child_arm", parent, subject=child, child=child)
        session = arm["facts"].get("session")
        require(isinstance(session, str) and session and session != old_session,
                "restore_trace_session")
        boundary = "startup_authority"
        authority = next_row(arm, "startup_authority", child, session=session,
                             clean_previous=True, intent="Restore")
        boundary = "restore_admission"
        admitted = next_row(authority, "journal_begin", child, admit_reset=False, admit_restore=True)
        boundary = "archive_application"
        applied = next_row(admitted, "journals_opened", child, restored=True, reset=False)
        boundary = "interactive_trace"
        next_row(applied, "interactive", child, safe=False)
    except EvidenceError:
        return boundary
    return "interactive_qualification"


def observe_reset_trace(observations, row, excluded):
    observations["traceRowsSeen"] = True
    event, pid = row["event"], row["pid"]
    if not isinstance(event, str):
        return
    if event == "interactive":
        key = "excludedInteractiveSeen" if pid in excluded else "candidateInteractiveSeen"
        observations[key] = True
    elif event in RESET_PROCESS_EVENTS and pid not in excluded:
        observations[RESET_PROCESS_EVENTS[event]] = True
        facts = row.get("facts")
        if event == "journal_begin" and isinstance(facts, dict) and facts.get("admit_reset") is True:
            observations["resetAdmissionSeen"] = True
    elif event in RESET_CHILD_EVENTS or event == "child_exit":
        facts = row.get("facts")
        if not isinstance(facts, dict):
            return
        child = facts.get("child")
        if type(child) is not int or child <= 0:
            return
        if event == "child_exit" and child in excluded:
            observations["predecessorExitSeen"] = True
            if facts.get("certified") is True and facts.get("success") is True:
                observations["certifiedPredecessorExitSeen"] = True
        elif event in RESET_CHILD_EVENTS and child not in excluded:
            observations[RESET_CHILD_EVENTS[event]] = True
            if event == "child_claim" and facts.get("claimed") is True and facts.get("intent") == "Reset":
                observations["resetIntentClaimSeen"] = True


SEEK_FAILURES = {
    "seek_owner_missing", "seek_precondition", "seek_token_offer_failed",
    "seek_superseded", "seek_pending", "seek_retrying", "seek_status_missing", "seek_rejected",
}


RESET_FAILURES = {
    "reset_prepare", "reset_permit", "reset_job_reservation",
    "reset_pending_restore_probe",
    "reset_pending_restore_present",
    "reset_protected_destination",
    "reset_inventory",
    "reset_journal_read",
    "reset_journal_exists",
    "reset_journal_write",
}


RESET_INVENTORY_FILES = {
    "burrata.sqlite", "burrata.sqlite-wal", "burrata.sqlite-shm", "burrata.sqlite-journal",
    "playback-history.sqlite", "playback-history.sqlite-wal", "playback-history.sqlite-shm",
    "playback-history.sqlite-journal", "automation.json", "browser-bridge.json",
}
RESET_INVENTORY_DIRS = {"managed-provider-session", "youtube-support", "artwork", "subsonic", "jellyfin"}
RESET_INVENTORY_KINDS = {"regular", "directory", "symlink", "other"}


class InventoryRefusal(EvidenceError):
    def __init__(self, evidence):
        super().__init__("reset_inventory")
        self.evidence = evidence


def inventory_refusal(detail):
    if not isinstance(detail, dict) or detail.keys() != {"entry", "kind", "reason"}:
        return None
    entry, kind, reason = (detail[key] for key in ("entry", "kind", "reason"))
    if not all(isinstance(value, str) for value in (entry, kind, reason)):
        return None
    if entry not in RESET_INVENTORY_FILES | RESET_INVENTORY_DIRS:
        return None
    directory = entry in RESET_INVENTORY_DIRS
    if reason == "metadata":
        valid = kind == "unknown"
    elif reason == "wrong_type":
        valid = kind in RESET_INVENTORY_KINDS - {"directory" if directory else "regular"}
    elif not directory:
        valid = False
    elif reason == "directory_read":
        valid = kind == "directory"
    elif reason in {"child_entry", "child_type"}:
        valid = kind == "unknown"
    elif reason in {"protected_audio", "protected_archive"}:
        valid = kind in RESET_INVENTORY_KINDS
    else:
        valid = False
    return detail if valid else None


def actor_result(action, result):
    if result.get("status") == "ok":
        return result["value"]
    reason = result.get("reason")
    if action == "seek" and isinstance(reason, str) and reason in SEEK_FAILURES:
        raise EvidenceError(reason)
    if action == "reset" and isinstance(reason, str) and reason in RESET_FAILURES:
        if reason == "reset_inventory":
            detail = inventory_refusal(result.get("inventory"))
            if detail is not None:
                raise InventoryRefusal(detail)
        raise EvidenceError(reason)
    raise EvidenceError("fixture_action_" + action)


def require(condition, stage):
    if not condition:
        raise EvidenceError(stage)


def one(rows, event, pid, **facts):
    found = [row for row in rows if row["event"] == event and row["pid"] == pid
             and all(row["facts"].get(key) == value for key, value in facts.items())]
    if not found:
        raise Inconclusive("missing_" + event)
    require(len(found) == 1, "ambiguous_" + event)
    return found[0]


def ordered(*rows):
    return all(left["ns"] <= right["ns"] for left, right in zip(rows, rows[1:]))


def validate_launch(process, *, parent, scope, binary):
    require(process["parent"] == parent and process["scope"] == scope
            and process["uid"] == os.geteuid() and process["start"] > 0
            and process["binary"] == binary, "launch_identity")


def validate_successor(rows, parent, previous, successor, old_session, new_session, intent):
    require(previous != successor and old_session != new_session, "successor_reuse")
    exit_row = one(rows, "child_exit", parent, child=previous, session=old_session,
                   certified=True, success=True)
    lock = one(rows, "child_lock", parent, child=successor, previous=old_session)
    claim = one(rows, "child_claim", parent, child=successor)
    require(claim["facts"] == {"child": successor, "previous": old_session,
                               "claimed": True, "intent": intent}, "witness_claim")
    stage = one(rows, "staged_intent", previous, intent=intent,
                phase={"Reset": "staged", "Restore": "prepared"}[intent])
    arm = one(rows, "child_arm", parent, child=successor, session=new_session)
    authority = one(rows, "startup_authority", successor, session=new_session,
                    clean_previous=True, intent=intent)
    work = one(rows, "journal_begin", successor,
               admit_reset=intent == "Reset", admit_restore=intent == "Restore")
    effect = one(rows, "journals_opened", successor,
                 restored=intent == "Restore", reset=intent == "Reset")
    ready = one(rows, "interactive", successor, safe=False)
    terminal = one(rows, "reset_finished", successor) if intent == "Reset" else effect
    require(ordered(stage, exit_row, lock, claim, arm, authority, work, effect, terminal, ready),
            "successor_order")


def validate_preplay(rows, child, session, entry, observed_post_samples):
    start = one(rows, "startup_authority", child, session=session, clean_previous=False)
    ready = one(rows, "interactive", child, safe=True)
    play = one(rows, "explicit_play", child)
    require(play["facts"] == {"entry": entry} and ordered(start, ready, play), "play_boundary")
    # The process-lifetime counter increments before the PCM sample leaves the
    # callback and never resets on tracks or seeks. No interpolation is needed.
    require(start["samples"] == ready["samples"] == play["samples"] == 0,
            "nonzero_preplay_native_consumption")
    after = one(rows, "post_play_counter", child)
    require(ordered(play, after) and after["samples"] == observed_post_samples > 0,
            "missing_postplay_native_consumption")


def digest(path):
    with Path(path).open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def proc_identity(pid, live_path):
    root = Path("/proc") / str(pid)
    _, tail = (root / "stat").read_text().rsplit(") ", 1)
    fields = tail.split()
    live = (root / "exe").stat()
    pinned = live_path.stat()
    require((live.st_dev, live.st_ino) == (pinned.st_dev, pinned.st_ino), "foreign_executable")
    return {"parent": int(fields[1]), "scope": int(fields[2]), "start": int(fields[19]),
            "uid": root.stat().st_uid, "binary": digest(root / "exe")}


def trace(profile):
    rows = []
    for path in profile.glob(".recovery-proof-*.jsonl"):
        with path.open("rb") as stream:
            data = stream.read(MAX_TRACE + 1)
        require(len(data) <= MAX_TRACE, "trace_bound")
        # A snapshot may race with a new final line. Never read that line partially.
        lines = data.split(b"\n")[:-1]
        previous = None
        for index, line in enumerate(lines):
            row = json.loads(line)
            require(row["sequence"] == index and path.name == f'.recovery-proof-{row["pid"]}.jsonl'
                    and type(row["ns"]) is int and type(row["samples"]) is int,
                    "trace_schema")
            if previous:
                require(ordered(previous, row) and previous["samples"] <= row["samples"],
                        "trace_counter_regression")
            previous = row
            rows.append(row)
    require(len(rows) <= 6 * 256, "event_total_bound")
    return rows


def wait_for(probe, stage, seconds=20):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = probe()
        if value is not None:
            return value
        time.sleep(0.05)
    raise Inconclusive(stage)


def read_json(path, limit=65536):
    with Path(path).open("rb") as file:
        data = file.read(limit + 1)
    require(len(data) <= limit, "response_bound")
    return json.loads(data)


def read_pair(profile):
    db = profile / "burrata.sqlite"
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True, timeout=1.0)) as conn:
        conn.execute("BEGIN")
        found = dict(conn.execute("SELECT key,value FROM settings WHERE key IN (?,?)",
                                  ("nativePlaybackQueue.v1", "nativePlaybackSession.v1")))
    if not found:
        return None
    require(len(found) == 2, "incoherent_checkpoint")
    queue, session = (json.loads(found[key])
                      for key in ("nativePlaybackQueue.v1", "nativePlaybackSession.v1"))
    ids = queue["entryIds"]
    require(queue["queueRevision"] == session["queueRevision"] and len(ids) == 2
            and len(set(ids)) == 2 and ids[1] == session["currentEntryId"],
            "wrong_queue_occurrence")
    tracks = queue["tracks"]
    require(len(tracks) == 2 and tracks[0]["id"] == tracks[1]["id"], "wrong_duplicate")
    return {"entries": ids, "track": tracks[0]["id"], "position": session["position"],
            "revision": queue["queueRevision"],
            "preferences": [session[key] for key in ("volume", "repeat", "shuffle")]}


def matching_pair(actual, expected, stage, tolerance=0.5):
    require(actual is not None and all(actual[key] == expected[key]
            for key in ("entries", "track", "preferences"))
            and abs(actual["position"] - expected["position"]) <= tolerance, stage)


class Case:
    def __init__(self, harness, app, resource, binary, root, *, qualified=True, reopen=False,
                 fault=None):
        self.harness, self.app, self.resource, self.binary, self.root = (
            harness, app, resource, binary, root)
        self.profile = root if qualified else root / "profile"
        self.profile.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.env = harness.platform_environment(root / "home", self.profile)
        (root / "home" / "tmp").mkdir(parents=True, mode=0o700)
        # Let only the pinned private routing and basic locale reach the app.
        allowed = {"PATH", "HOME", "TMPDIR", "TMP", "TEMP", "LANG", "LC_ALL",
                   "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME",
                   "BURRATA_APP_DATA", "BURRATA_MULTI_INSTANCE"}
        self.env = {key: value for key, value in self.env.items() if key in allowed}
        self.env.update(BURRATA_NATIVE_YOUTUBE_SEARCH="0", BURRATA_DIRECT_YOUTUBE="0",
                        BURRATA_BANDCAMP_PLAYBACK="0", BURRATA_NATIVE_OUTPUT_QUALIFICATION="1")
        self.env["XDG_DATA_HOME"] = str(root / "xdg-data")
        for key in ("XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME"):
            Path(self.env[key]).mkdir(mode=0o700, parents=True, exist_ok=True)
        if qualified:
            nonce = str(uuid.uuid4())
            sentinel = self.profile / ".burrata-recovery-qualification"
            sentinel.touch(mode=0o600, exist_ok=False)
            sentinel.write_text(nonce)
            self.env.update(BURRATA_RECOVERY_QUALIFY=nonce, BURRATA_RECOVERY_QUALIFY_COLLECTOR="1")
            if reopen:
                self.env["BURRATA_RECOVERY_QUALIFY_REOPEN"] = "1"
            if fault:
                self.env["BURRATA_RECOVERY_QUALIFY_FAULT"] = fault
        self.processes = []
        self.sequences = defaultdict(int)
        self.observed = {}

    def start(self):
        self.processes.append(self.harness.start_linux_audio(self.env, self.root))
        self.processes.append(self.harness.start_headless_weston(self.env, self.root))

    def launch(self):
        process = self.harness.launch_app(self.app, self.env, self.root, headless_weston=True)
        self.processes.append(process)
        return process

    def fixture(self):
        return self.harness.build_native_audio_fixture(
            self.resource, TARGET, self.env, self.root, self.profile)["trackId"]

    def status(self, name="playback_state"):
        return self.harness.private_automation(self.profile / "automation.json", name, {}, 5)

    def child(self, process, excluded=(), *, reset_wait=None, restore_wait=None,
              restore_session=None, observe_restore_job=None):
        stage = "qualified_child_interactive"
        if reset_wait is not None:
            stage = RESET_WAIT_STAGES[reset_wait]
        elif restore_wait is not None:
            stage = RESTORE_WAIT_STAGES[restore_wait]
        observations = None if reset_wait is None else dict.fromkeys((
            "traceRowsSeen", "excludedInteractiveSeen", "candidateInteractiveSeen",
            "candidateProcessMissing", "candidateParentMissing",
            "predecessorExitSeen", "certifiedPredecessorExitSeen",
            "resetIntentClaimSeen", "resetAdmissionSeen",
            *RESET_CHILD_EVENTS.values(), *RESET_PROCESS_EVENTS.values(),
        ), False)

        restore_successor = restore_wait == "target_successor"
        certification = None
        conflicting_certification = False
        restore_rows = ()

        def probe():
            nonlocal certification, conflicting_certification, restore_rows
            if observe_restore_job is not None:
                observe_restore_job()
            rows = trace(self.profile)
            if restore_successor:
                restore_rows = rows
            for row in rows:
                if observations is not None:
                    observe_reset_trace(observations, row, excluded)
                if (reset_wait == "successor" or restore_successor) and row["event"] == "exit_certification":
                    evidence = exit_certification(row, excluded, self.observed)
                    if evidence is not None:
                        if certification is None:
                            certification = evidence
                        elif certification != evidence:
                            conflicting_certification = True
                pid = row["pid"]
                if row["event"] != "interactive" or pid in excluded:
                    continue
                identity_read = False
                try:
                    identity = proc_identity(pid, self.app)
                    identity_read = True
                    parent = identity["parent"]
                    parent_identity = proc_identity(parent, self.app)
                except FileNotFoundError:
                    if observations is not None:
                        key = "candidateParentMissing" if identity_read else "candidateProcessMissing"
                        observations[key] = True
                    continue
                validate_launch(identity, parent=parent, scope=process.pid, binary=self.binary)
                validate_launch(parent_identity, parent=process.pid, scope=process.pid, binary=self.binary)
                self.observed[pid] = (identity, parent_identity)
                return pid, parent
            return None
        try:
            return wait_for(probe, stage)
        except Inconclusive as error:
            if str(error) != stage:
                raise
            evidence = None if conflicting_certification else certification
            if restore_successor:
                boundary = restore_successor_boundary(
                    restore_rows, excluded, self.observed, restore_session)
                work_failure = restore_work_failure(
                    restore_rows, excluded, self.observed, restore_session, evidence)
                raise RestoreSuccessorTimeout(stage, evidence, boundary, work_failure) from None
            if observations is None:
                raise
            raise ResetReadinessTimeout(stage, observations, evidence) from None

    def send_action(self, pid, action, **arguments):
        identity, _ = self.observed[pid]
        require(proc_identity(pid, self.app) == identity, "command_child_changed")
        sequence = self.sequences[pid]
        self.sequences[pid] += 1
        request = self.profile / f".recovery-command-{pid}-{sequence}.json"
        response = self.profile / f".recovery-result-{pid}-{sequence}.json"
        require(not request.exists() and not response.exists(), "duplicate_actor_request")
        temporary = request.with_suffix(".tmp")
        with temporary.open("x") as stream:
            json.dump({"action": action, **arguments}, stream)
        temporary.rename(request)
        return response

    def action(self, pid, action, *, may_exit=False, distinguish_exit=False, **arguments):
        response = self.send_action(pid, action, **arguments)
        def probe():
            if response.is_file():
                return read_json(response)
            if may_exit and not Path(f"/proc/{pid}").exists():
                # The response may have been renamed between the first check and exit.
                return read_json(response) if response.is_file() else ACTOR_EXITED
            return None
        returned = wait_for(probe, "fixture_action_" + action)
        if returned is ACTOR_EXITED:
            return ACTOR_EXITED if distinguish_exit else None
        return actor_result(action, returned)

    def seed(self, pid, track):
        queue = self.action(pid, "queue", track=track)
        self.action(pid, "select_second")
        def playing():
            snapshot = self.status()
            return snapshot if snapshot.get("status") == "playing" else None

        started = wait_for(playing, "seed_playing")
        entries = started.get("queueEntryIds")
        require(isinstance(entries, list) and len(entries) == 2
                and all(isinstance(entry, str) and entry for entry in entries)
                and entries[0] != entries[1], "seed_duplicate_identity")
        revision = queue["queueRevision"]
        require(type(revision) is int and revision >= 0, "seed_queue_revision")
        expected = {"entryId": entries[1], "queueRevision": revision, "currentIndex": 1,
                    "trackId": track, "engine": "native"}
        require(all(started.get(key) == value for key, value in expected.items()),
                "seed_playing_owner")
        stopped = self.action(pid, "stop")
        require(stopped.get("status") == "idle"
                and all(stopped.get(key) == value for key, value in expected.items()),
                "seed_stopped_owner")
        paused = self.action(pid, "pause")
        require(paused.get("status") == "paused"
                and all(paused.get(key) == value for key, value in expected.items()),
                "seed_paused_owner")
        seek = self.action(pid, "seek", entry=entries[1], revision=revision)
        require(all(result["durableCheckpoint"]["status"] == "committed"
                    and result["durableCheckpoint"]["checkpointId"] for result in (queue, seek))
                and seek["seekSerial"] > queue["seekSerial"], "durable_ipc")
        saved = read_pair(self.profile)
        require(saved["entries"] == entries and saved["track"] == track
                and saved["revision"] == revision == seek["queueRevision"]
                and saved["position"] == seek["position"]
                and abs(saved["position"] - 4) <= 0.5, "durable_position")
        return saved

    def kill_child(self, pid):
        identity, parent = self.observed[pid]
        with closing_fd(os.pidfd_open(pid)) as fd:
            require(proc_identity(pid, self.app) == identity
                    and proc_identity(identity["parent"], self.app) == parent, "kill_identity")
            signal.pidfd_send_signal(fd, signal.SIGKILL)

    def close(self):
        for process in reversed(self.processes):
            self.harness.stop_process(process, self.root)
        scopes = {process.pid for process in self.processes}
        if scopes:
            def groups_stopped():
                for entry in Path("/proc").iterdir():
                    try:
                        if not entry.name.isdecimal() or entry.stat().st_uid != os.geteuid():
                            continue
                        fields = (entry / "stat").read_text().rsplit(") ", 1)[1].split()
                        if int(fields[2]) in scopes and fields[0] != "Z":
                            return None
                    except (FileNotFoundError, ProcessLookupError):
                        continue
                return True
            wait_for(groups_stopped, "uncollected_fixture_process", seconds=5)


@contextmanager
def closing_fd(fd):
    try:
        yield fd
    finally:
        os.close(fd)


@contextmanager
def disposable(harness, app, resource, binary, *, teardown=None, **options):
    import shutil
    root = Path(tempfile.mkdtemp(prefix="burrata-recovery-qualification-", dir="/tmp"))
    if teardown is not None:
        teardown["started"] += 1
    case = Case(harness, app, resource, binary, root, **options)
    try:
        case.start()
        yield case
    finally:
        # An uncollected scope keeps its scratch for runner disposal.
        stage = "restore_scope_uncollected"
        try:
            case.close()
            stage = "restore_scratch_cleanup_failed"
            shutil.rmtree(root)
        except Exception:
            if teardown is None:
                raise
            # Preserve the body result or exception, even when cleanup fails.
            teardown.setdefault("reason", stage)
        else:
            if teardown is not None:
                teardown["collected"] += 1



class PackagePhase(str, Enum):
    INSTALL = "package_install"
    METADATA = "package_metadata"
    MEMBER = "package_member_lookup"
    HASH = "package_hash_agreement"
    CLEANUP = "package_cleanup"


class PackageError(EvidenceError):
    def __init__(self, phase, reason, *, inconclusive=False):
        super().__init__(reason)
        self.phase = phase
        self.inconclusive = inconclusive


@contextmanager
def package_check(checks, phase):
    try:
        yield
    except PackageError as error:
        checks[phase.value] = {"status": "inconclusive" if error.inconclusive else "failed",
                               "reason": str(error)}
        raise
    except Exception as error:
        reason = "operation_timeout" if isinstance(error, (TimeoutError, subprocess.TimeoutExpired)) else "operation_failed"
        checks[phase.value] = {"status": "inconclusive", "reason": reason}
        raise PackageError(phase, reason, inconclusive=True) from error
    else:
        checks[phase.value] = {"status": "passed"}


MEMBER_NAME = "usr/bin/burrata"
INSTALLED_EXECUTABLE = Path("/usr/bin/burrata")
MEMBER_SPELLINGS = {MEMBER_NAME, "./" + MEMBER_NAME}
MEMBER_LIMIT = 128 << 20
TAR_BUFFER = 64 << 10
ZERO_BLOCK = bytes(tarfile.BLOCKSIZE)


class ArchivePipe:
    """Bound pipe reads and retain enough raw bytes to validate tar's first end block."""
    def __init__(self, source, deadline):
        self.source = source
        self.deadline = deadline
        self.offset = 0
        self.tail = b""

    def read(self, size):
        remaining = self.deadline - time.monotonic()
        if remaining <= 0 or not select.select([self.source], [], [], remaining)[0]:
            raise TimeoutError("package archive stream")
        data = os.read(self.source.fileno(), size)
        self.offset += len(data)
        self.tail = self.tail[-tarfile.BLOCKSIZE:] + data if data else self.tail
        return data

    def block_at(self, offset):
        start = offset - (self.offset - len(self.tail))
        return self.tail[start:start + tarfile.BLOCKSIZE] if start >= 0 else b""


def stream_executable_digest(source):
    phase = PackagePhase.MEMBER
    result = None
    count = 0
    # Keep rejection reason while scanning to EOF so a later duplicate cannot
    # be missed and the decompressor's status can always be examined.
    rejection = None
    try:
        with tarfile.open(fileobj=source, mode="r|", bufsize=TAR_BUFFER) as archive:
            for member in archive:
                canonical = posixpath.normpath("/" + member.name).lstrip("/")
                if canonical != MEMBER_NAME:
                    continue
                if (member.name not in MEMBER_SPELLINGS or "path" in member.pax_headers
                        or member.offset_data != member.offset + tarfile.BLOCKSIZE):
                    rejection = "member_alias"
                    continue
                count += 1
                if count > 1:
                    rejection = "member_duplicate"
                    continue
                if (member.type not in (tarfile.REGTYPE, tarfile.AREGTYPE)
                        or member.sparse is not None or not member.mode & 0o111):
                    rejection = "member_not_regular_executable"
                    continue
                if not 4 <= member.size <= MEMBER_LIMIT:
                    rejection = "member_size"
                    continue
                with archive.extractfile(member) as binary:
                    header = binary.read(4)
                    if header != b"\x7fELF":
                        rejection = "member_not_elf"
                        continue
                    hash_value = hashlib.sha256(header)
                    read = len(header)
                    while chunk := binary.read(TAR_BUFFER):
                        hash_value.update(chunk)
                        read += len(chunk)
                    if read != member.size:
                        rejection = "archive_truncated"
                        continue
                    result = hash_value.hexdigest()
            # tarfile accepts EOF or a bad header as termination in some cases.
            # Require both physical end blocks and consume padding to pipe EOF.
            if (source.block_at(archive.offset) != ZERO_BLOCK
                    or archive.fileobj.read(tarfile.BLOCKSIZE) != ZERO_BLOCK):
                raise PackageError(phase, "archive_invalid_or_truncated")
            while padding := archive.fileobj.read(TAR_BUFFER):
                if any(padding):
                    raise PackageError(phase, "archive_trailing_data")
            if archive.fileobj.tell() % tarfile.BLOCKSIZE:
                raise PackageError(phase, "archive_invalid_or_truncated")
    except (tarfile.TarError, EOFError) as error:
        raise PackageError(phase, "archive_invalid_or_truncated") from error
    if rejection:
        raise PackageError(phase, rejection)
    if result is None:
        raise PackageError(phase, "member_missing")
    return result


def archive_executable_digest(installer):
    phase = PackagePhase.MEMBER
    deadline = time.monotonic() + 45
    archive = subprocess.Popen(["dpkg-deb", "--fsys-tarfile", installer], stdout=subprocess.PIPE,
                               stderr=subprocess.DEVNULL, bufsize=0)
    try:
        result = None
        shape_error = None
        source = ArchivePipe(archive.stdout, deadline)
        try:
            result = stream_executable_digest(source)
        except PackageError as error:
            shape_error = error
            # Parse failures can leave the extractor blocked on unread output.
            # Drain with the same deadline so nonzero extractor exit is visible.
            while source.read(TAR_BUFFER):
                pass
        if archive.wait(timeout=max(0, deadline - time.monotonic())) != 0:
            raise PackageError(phase, "archive_extraction_failed", inconclusive=True)
        if shape_error is not None:
            raise shape_error
        return result
    finally:
        archive.stdout.close()
        if archive.poll() is None:
            with suppress(ProcessLookupError):
                archive.kill()
            archive.wait(timeout=5)


def package_identity(expected, installer, baseline, app, resource, checks):
    with package_check(checks, PackagePhase.METADATA):
        if not (baseline["sourceCommit"] == expected["commit"]
                and baseline["harnessCommit"] == expected["commit"]
                and baseline["sourceRunId"] == expected["run"]
                and baseline["installer"] == installer.name
                and baseline["status"] == "passed"
                and baseline["syntheticRecoveryBaseline"] is True
                and baseline["checks"]["installer"] == "installed"):
            raise PackageError(PackagePhase.METADATA, "wrong_ordinary_smoke")
        version, name, arch = [
            subprocess.check_output(["dpkg-deb", "-f", installer, field], timeout=10,
                                    text=True, stderr=subprocess.DEVNULL).strip()
            for field in ("Version", "Package", "Architecture")
        ]
        if not (installer.suffix == ".deb" and arch == "amd64" and name and version
                and app == INSTALLED_EXECUTABLE and resource.is_relative_to("/usr/lib")):
            raise PackageError(PackagePhase.METADATA, "unexpected_package_layout")
    with package_check(checks, PackagePhase.MEMBER):
        archived_binary = archive_executable_digest(installer)
    with package_check(checks, PackagePhase.HASH):
        fd = os.open(app, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, "rb") as installed:
            mode = os.fstat(installed.fileno()).st_mode
            if not stat.S_ISREG(mode) or not mode & 0o111:
                raise PackageError(PackagePhase.HASH, "installed_not_regular_executable")
            if installed.read(4) != b"\x7fELF":
                raise PackageError(PackagePhase.HASH, "installed_not_elf")
            installed.seek(0)
            binary = hashlib.file_digest(installed, "sha256").hexdigest()
        if not (digest(installer) == baseline["installerSha256"]
                and baseline["binarySha256"] == binary == archived_binary):
            raise PackageError(PackagePhase.HASH, "package_digest_mismatch")
    return {"sha256": baseline["installerSha256"], "binarySha256": binary,
            "installer": installer.name, "name": name, "version": version, "arch": arch}


@contextmanager
def installed_package(harness, installer, scratch, checks):
    with package_check(checks, PackagePhase.INSTALL):
        app, resource, package = harness.install_linux(installer, scratch)
    try:
        yield app, resource
    finally:
        pending_failure = sys.exc_info()[0] is not None
        try:
            with package_check(checks, PackagePhase.CLEANUP):
                harness.run(["sudo", "-n", "apt-get", "remove", "-y", package], timeout=120)
        except PackageError:
            if not pending_failure:
                raise


def marker(profile):
    value = read_json(profile / MARKER, 1024)
    require(value["version"] == 1 and value["phase"] == "armed"
            and uuid.UUID(value["sessionId"]).int, "armed_marker")
    return value["sessionId"]


def ordinary(case):
    process = case.launch()
    case.harness.wait_for_interactive(process, case.profile / "automation.json", time.monotonic())
    children = []
    for entry in Path("/proc").iterdir():
        if not entry.name.isdecimal():
            continue
        try:
            if (entry / "exe").stat().st_ino == case.app.stat().st_ino:
                identity = proc_identity(int(entry.name), case.app)
                if identity["scope"] == process.pid:
                    children.append(identity)
        except (OSError, EvidenceError, ValueError):
            continue
    require(len(children) == 1, "rollout_off_process_layout")
    validate_launch(children[0], parent=process.pid, scope=process.pid, binary=case.binary)
    require(not (case.profile / MARKER).exists() and not trace(case.profile), "rollout_off_state")


def open_seeded(case, *, reset_wait=None, restore_wait=None):
    track = case.fixture()
    process = case.launch()
    if restore_wait is not None:
        pid, parent = case.child(process, restore_wait=restore_wait)
    elif reset_wait is None:
        pid, parent = case.child(process)
    else:
        pid, parent = case.child(process, reset_wait=reset_wait)
    session = marker(case.profile)
    one(trace(case.profile), "child_arm", parent, child=pid, session=session)
    return process, pid, parent, session, case.seed(pid, track)


def observe_restore_job(case, predecessor, acknowledgment, evidence):
    """Observe one exact actor job without waiting on status or delaying readiness."""
    evidence.update(acknowledgment="invalid_response", status="unobserved",
                    predecessorExited=acknowledgment is ACTOR_EXITED)
    if acknowledgment is ACTOR_EXITED:
        evidence["acknowledgment"] = "predecessor_exit"
        return None
    job = acknowledgment.get("jobId") if isinstance(acknowledgment, dict) else None
    try:
        canonical = str(uuid.UUID(job)) if isinstance(job, str) else None
    except ValueError:
        return None
    if canonical is None or canonical != job:
        return None
    evidence["acknowledgment"] = "actor_response"
    pending = None
    requests = 0
    next_request = 0.0

    def observe():
        nonlocal pending, requests, next_request
        if pending is not None and pending.is_file():
            try:
                value = actor_result("backup_status", read_json(pending, 4096))
                if isinstance(value, str) and value in RESTORE_JOB_STATES:
                    evidence["status"] = value
            except (EvidenceError, OSError, KeyError, ValueError, TypeError, AttributeError):
                # The original successor predicates still determine the verdict.
                pass
            pending = None
        if not Path(f"/proc/{predecessor}").exists():
            evidence["predecessorExited"] = True
            return
        now = time.monotonic()
        if (pending is not None or requests >= 20 or now < next_request
                or evidence["status"] in RESTORE_JOB_TERMINAL):
            return
        requests += 1
        next_request = now + 0.5
        try:
            pending = case.send_action(predecessor, "backup_status", job=job)
        except FileNotFoundError:
            evidence["predecessorExited"] = not Path(f"/proc/{predecessor}").exists()
        except (EvidenceError, OSError):
            pass

    return observe


def read_archive_pair(path):
    require(path.is_file() and 0 < path.stat().st_size <= (16 << 20), "restore_archive_bound")
    try:
        with zipfile.ZipFile(path) as archive:
            def bounded(name):
                members = [member for member in archive.infolist() if member.filename == name]
                require(len(members) == 1 and 0 < members[0].file_size <= (1 << 20),
                        "restore_archive_member_bound")
                return archive.read(members[0])
            manifest = json.loads(bounded("manifest.json"))
            raw = bounded("data/playback.json")
            selected = [item for item in manifest["components"] if item["id"] == "playback"]
            require(len(selected) == 1 and selected[0]["path"] == "data/playback.json"
                    and selected[0]["bytes"] == len(raw)
                    and selected[0]["sha256"] == hashlib.sha256(raw).hexdigest(),
                    "restore_archive_playback_hash")
            payload = json.loads(raw)
            entries = payload["entryIds"]
            tracks = payload["queue"]
            require(len(entries) == len(tracks) == 2 and entries[0] != entries[1]
                    and payload["currentEntryId"] == entries[1] and payload["currentIndex"] == 1
                    and tracks[0]["id"] == tracks[1]["id"], "restore_archive_occurrence")
            return {"entries": entries, "track": tracks[1]["id"],
                    "revision": payload["queueRevision"], "position": payload["positionSeconds"],
                    "preferences": [payload["volume"], payload["repeat"], payload["shuffle"]]}
    except (OSError, zipfile.BadZipFile, KeyError, TypeError, ValueError):
        raise EvidenceError("restore_archive_playback_read") from None


def active_restore_evidence(rows, old, previous, recovery_pair, acknowledgment):
    initial = one(rows, "restore_progress", old, sample="initial")
    before = one(rows, "restore_progress", old, sample="before_restore")
    accepted = one(rows, "restore_job_accepted", old)
    sealed = one(rows, "restore_sealed", old)
    final = one(rows, "restore_final_pair", old)
    prepared = one(rows, "staged_intent", old, intent="Restore", phase="prepared")
    require(ordered(initial, before, accepted, sealed, final, prepared), "active_restore_order")
    a, b, submitted, seal, durable = (
        row["facts"] for row in (initial, before, accepted, sealed, final))
    job = submitted.get("job")
    try:
        job_uuid = uuid.UUID(job) if isinstance(job, str) else None
    except ValueError:
        job_uuid = None
    require(job_uuid is not None and job_uuid.int != 0 and str(job_uuid) == job
            and seal.get("job") == durable.get("job") == job
            and (acknowledgment is ACTOR_EXITED
                 or (isinstance(acknowledgment, dict) and acknowledgment.get("jobId") == job)),
            "active_restore_job_identity")
    generation = a.get("generation")
    require(type(generation) is int and generation >= 0 and all(
        facts.get("generation") == generation and facts.get("engine") == "native"
        and facts.get("status") == "playing" and facts.get("entry") == previous["entries"][1]
        and facts.get("revision") == previous["revision"] for facts in (a, b, submitted)
    ), "active_restore_owner")
    positions = [facts.get("position") for facts in (a, b, submitted, seal, durable)]
    require(all(type(pos) in (float, int) and math.isfinite(pos) and pos >= 0 for pos in positions)
            and positions[0] < positions[1] <= positions[2] <= positions[3]
            and before["samples"] > initial["samples"] and accepted["samples"] >= before["samples"]
            and accepted["ns"] - before["ns"] <= 2_000_000_000, "active_restore_progress")
    require(seal.get("wasPlaying") is True and seal.get("generation") == generation
            and sealed["samples"] >= accepted["samples"] and final["samples"] == sealed["samples"],
            "active_restore_seal")
    fingerprint = seal.get("pair")
    fields = ("entry", "revision", "position", "entries", "volume", "repeat", "shuffle")
    require(isinstance(fingerprint, str) and len(fingerprint) == 64
            and all(c in "0123456789abcdef" for c in fingerprint)
            and durable.get("pair") == fingerprint
            and all(key in seal and key in durable and seal[key] == durable[key] for key in fields)
            and seal["entry"] == previous["entries"][1] and seal["entries"] == previous["entries"]
            and seal["revision"] == previous["revision"], "active_restore_exact_final_pair")
    require(recovery_pair["entries"] == seal["entries"] and recovery_pair["track"] == previous["track"]
            and recovery_pair["revision"] == seal["revision"] and recovery_pair["position"] == seal["position"]
            and recovery_pair["preferences"] == [seal["volume"], seal["repeat"], seal["shuffle"]],
            "active_restore_recovery_archive_pair")
    return {"preRestoreAdvanced": True, "sealAndFrozenPairAgree": True, "recoveryArchivePairAgree": True}


def start_active_restore(case, old, previous):
    case.action(old, "resume")
    def playing():
        snapshot = case.status()
        if (snapshot.get("engine") == "native" and snapshot.get("status") == "playing"
                and snapshot.get("entryId") == previous["entries"][1]
                and snapshot.get("queueRevision") == previous["revision"]
                and snapshot.get("position", 0) > previous["position"]):
            return snapshot
        return None
    wait_for(playing, "active_restore_start")
    case.action(old, "restore_progress", sample="initial")
    initial = one(trace(case.profile), "restore_progress", old, sample="initial")
    def advances():
        snapshot = playing()
        return snapshot if snapshot is not None and snapshot["position"] > initial["facts"]["position"] else None
    wait_for(advances, "active_restore_advance")
    case.action(old, "restore_progress", sample="before_restore")


def restore(harness, app, resource, binary, job_evidence=None, *, active=False, teardown=None):
    with disposable(harness, app, resource, binary, teardown=teardown) as source:
        _, pid, _, _, saved = open_seeded(source, restore_wait="source_initial")
        job = source.action(pid, "create_backup")["job"]
        def backup_done():
            state = source.action(pid, "backup_status", job=job)
            require(state not in ("failed", "canceled"), "backup_writer")
            return True if state == "complete" else None
        wait_for(backup_done, "backup_commit", seconds=30)
        archive = source.profile / "fixture.burrata-backup"
        require(archive.is_file() and 0 < archive.stat().st_size <= (16 << 20), "archive_bound")
        archive_hash = digest(archive)
        # Prove a replaced queue against an independent target with different occurrence IDs.
        with disposable(harness, app, resource, binary, teardown=teardown) as target:
            process, old, parent, old_session, previous = open_seeded(target, restore_wait="target_initial")
            require(previous["entries"] != saved["entries"], "restore_distinct_seed")
            destination = target.profile / archive.name
            destination.write_bytes(archive.read_bytes())
            require(digest(destination) == archive_hash, "archive_identity")
            if active:
                start_active_restore(target, old, previous)
            acknowledgment = target.action(old, "restore", may_exit=True, distinguish_exit=True)
            job_evidence = {} if job_evidence is None else job_evidence
            observe = observe_restore_job(target, old, acknowledgment, job_evidence)
            new, actual_parent = target.child(
                process, excluded=(old,), restore_wait="target_successor", restore_session=old_session,
                observe_restore_job=observe)
            require(actual_parent == parent, "restore_supervisor")
            validate_successor(trace(target.profile), parent, old, new, old_session,
                               marker(target.profile), "Restore")
            matching_pair(read_pair(target.profile), saved, "restored_archive_pair")
            require(not (target.profile / ".burrata-pending-restore.json").exists(),
                    "restore_journal_cleanup")
            measurements = {}
            if active:
                recovery_archives = list((target.profile / "backup-recovery").glob("pre-restore-*.burrata-backup"))
                require(len(recovery_archives) == 1, "active_restore_recovery_archive")
                measurements = active_restore_evidence(
                    trace(target.profile), old, previous, read_archive_pair(recovery_archives[0]),
                    acknowledgment)
                expect = read_archive_pair(archive)
                require(read_pair(target.profile) == expect, "active_restore_exact_successor_pair")
                measurements["exactSuccessorPair"] = True
        source.action(pid, "quit", may_exit=True)
    return measurements


def run_restore_cases(harness, app, resource, binary, receipt):
    first_failure = None
    for name, active in (("restore", False), ("restore_active", True)):
        if first_failure is not None and not first_failure["teardownPassed"]:
            receipt["cases"][name] = {"status": "skipped", "reason": "restore_teardown_unproven"}
            break
        teardown = {"started": 0, "collected": 0}
        job = {}
        try:
            measurements = restore(harness, app, resource, binary, job, active=active, teardown=teardown)
            result = {"status": "passed", **measurements}
        except RestoreSuccessorTimeout as error:
            result = {"status": "inconclusive", "reason": str(error)}
            if error.certification is not None:
                result["exitCertification"] = error.certification
            if error.boundary is not None:
                result["successorBoundary"] = error.boundary
            if error.work_failure is not None:
                result["workFailure"] = error.work_failure
        except Inconclusive as error:
            result = {"status": "inconclusive", "reason": str(error)}
        except EvidenceError as error:
            result = {"status": "failed", "reason": str(error)}
        except Exception as error:
            result = {"status": "inconclusive", "reason": type(error).__name__}
        result["teardownPassed"] = teardown["started"] == teardown["collected"]
        if job:
            result["job"] = job
        if not result["teardownPassed"]:
            result["teardownReason"] = teardown.get("reason", "restore_teardown_unproven")
        receipt["cases"][name] = result
        if result["status"] != "passed" or not result["teardownPassed"]:
            if first_failure is None:
                first_failure = result
                receipt.update(
                    status=result["status"], failedPhase=name,
                    reason=result.get("reason", result.get("teardownReason")),
                )
            if result["status"] == "failed" or not result["teardownPassed"]:
                receipt["status"] = "failed"
            if not result["teardownPassed"]:
                # A lost scope always prevents further Restore launches.
                first_failure = result
    return first_failure is None


def reset(case):
    process, old, parent, old_session, previous = open_seeded(case, reset_wait="initial")
    sentinel = case.profile / "protected-fixture.txt"
    sentinel.write_bytes(b"synthetic protected fixture")
    case.action(old, "reset", may_exit=True)
    new, actual_parent = case.child(process, excluded=(old,), reset_wait="successor")
    require(actual_parent == parent, "reset_supervisor")
    validate_successor(trace(case.profile), parent, old, new, old_session,
                       marker(case.profile), "Reset")
    journal = case.profile / ".burrata-factory-reset.json"
    if journal.exists():
        try:
            require(read_json(journal, 8192)["phase"]["state"] == "finished", "reset_journal")
        except FileNotFoundError:
            pass  # The frontend can acknowledge the traced terminal journal.
    require(sentinel.read_bytes() == b"synthetic protected fixture", "reset_sentinel")
    with closing(sqlite3.connect((case.profile / "burrata.sqlite").as_uri() + "?mode=ro",
                                 uri=True, timeout=1.0)) as conn:
        old_recording = conn.execute("SELECT 1 FROM recordings WHERE id=?", (previous["track"],)).fetchone()
    require(old_recording is None and case.status()["queueEntryIds"] == [], "reset_old_state")


def crash(case):
    process, old, parent, old_session, saved = open_seeded(case)
    case.kill_child(old)
    require(process.wait(timeout=10) != 0, "abrupt_exit_status")
    rows = trace(case.profile)
    one(rows, "child_exit", parent, child=old, certified=False, success=False, signal=signal.SIGKILL)
    require(len([row for row in rows if row["event"] == "child_lock" and row["pid"] == parent]) == 1,
            "unexpected_abrupt_successor")
    require(marker(case.profile) == old_session, "abrupt_marker_changed")
    matching_pair(read_pair(case.profile), saved, "abrupt_durable_pair")
    (case.profile / "automation.json").unlink(missing_ok=True)
    restarted = case.launch()
    new, new_parent = case.child(restarted, excluded=(old,))
    require(new_parent != parent and marker(case.profile) != old_session, "fresh_crash_incarnation")
    one(trace(case.profile), "child_lock", new_parent, child=new, previous=old_session)
    snapshot = case.status()
    require(snapshot["status"] == "paused" and snapshot["entryId"] == saved["entries"][1]
            and snapshot["queueEntryIds"] == saved["entries"]
            and abs(snapshot["position"] - saved["position"]) <= 0.5, "safe_restored_occurrence")
    case.action(new, "play", entry=saved["entries"][1])
    def postplay():
        try:
            facts = case.status("inspect_native_output")
        except case.harness.SmokeFailure:
            return None
        return facts if facts.get("capturedSeconds", 0) > 0 else None
    pcm = wait_for(postplay, "postplay_pcm")
    require(pcm["trackId"] == saved["track"] and pcm["position"] > saved["position"]
            and pcm["measurements"][0]["tone440"] > pcm["measurements"][0]["tone660"]
            and pcm["measurements"][1]["tone660"] > pcm["measurements"][1]["tone440"],
            "wrong_postplay_pcm")
    case.action(new, "sample")
    rows = trace(case.profile)
    samples = one(rows, "post_play_counter", new)["samples"]
    validate_preplay(rows, new, marker(case.profile), saved["entries"][1], samples)
    ready = one(rows, "interactive", new)
    play = one(rows, "explicit_play", new)
    return {"restoredErrorSeconds": abs(snapshot["position"] - saved["position"]),
            "zeroNativeSamplesThroughPlay": True,
            "prePlayCoverageMs": (play["ns"] - ready["ns"]) // 1_000_000,
            "postPlayConsumedSourceSamples": samples,
            "postPlayAdvanceSeconds": pcm["position"] - saved["position"]}


def clean_and_failure(case, failure):
    process, old, parent, old_session, saved = open_seeded(case)
    case.action(old, "reset" if failure else "quit", may_exit=True)
    if failure:
        require(process.wait(timeout=10) != 0 and marker(case.profile) == old_session,
                "failed_exit_status")
        rows = trace(case.profile)
        one(rows, "child_exit", parent, child=old, certified=False, success=False, code=1, signal=None)
        one(rows, "staged_intent", old, intent="Reset", phase="staged")
        require(read_json(case.profile / ".burrata-factory-reset.json")["phase"]["state"] == "staged",
                "failed_exit_lost_staged_reset")
        require(len([row for row in rows if row["event"] == "child_lock" and row["pid"] == parent]) == 1,
                "failed_exit_relaunched")
        matching_pair(read_pair(case.profile), saved, "failed_exit_pair")
        return
    new, actual_parent = case.child(process, excluded=(old,))
    new_session = marker(case.profile)
    require(actual_parent == parent and new_session != old_session, "clean_successor_identity")
    rows = trace(case.profile)
    require(ordered(one(rows, "child_exit", parent, child=old, certified=True, success=True),
                    one(rows, "child_lock", parent, child=new, previous=old_session),
                    one(rows, "child_claim", parent, child=new, claimed=True, intent=None),
                    one(rows, "child_arm", parent, child=new, session=new_session),
                    one(rows, "interactive", new, safe=False)), "clean_successor_order")
    matching_pair(read_pair(case.profile), saved, "clean_exit_pair")


def source_identity():
    env = os.environ
    sha, run = env.get("GITHUB_SHA", ""), env.get("GITHUB_RUN_ID", "")
    require(env.get("GITHUB_ACTIONS") == "true" and env.get("RUNNER_OS") == "Linux"
            and env.get("GITHUB_EVENT_NAME") == "workflow_dispatch"
            and env.get("GITHUB_REF") == SOURCE_BRANCH and env.get("GITHUB_RUN_ATTEMPT") == "1"
            and len(sha) == 40 and all(c in "0123456789abcdef" for c in sha)
            and run.isdecimal() and env.get("GITHUB_WORKFLOW_SHA") == sha
            and subprocess.check_output(["git", "rev-parse", "HEAD"], text=True, timeout=5).strip() == sha,
            "unapproved_hosted_source")
    return {"commit": sha, "run": run, "attempt": 1, "ref": env["GITHUB_REF"],
            "event": env["GITHUB_EVENT_NAME"], "workflowSha": env["GITHUB_WORKFLOW_SHA"]}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--installer", required=True, type=Path)
    parser.add_argument("--smoke", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    expected = source_identity()
    baseline = read_json(args.smoke, 1 << 20)
    installer = args.installer.resolve(strict=True)
    spec = importlib.util.spec_from_file_location("recovery_smoke", Path(__file__).with_name("smoke-installed.py"))
    harness = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = harness
    spec.loader.exec_module(harness)
    checks = {}
    receipt = {"schemaVersion": 1, "source": expected, "status": "failed", "cases": {},
               "packageChecks": checks}
    phase = PackagePhase.INSTALL.value
    try:
        with tempfile.TemporaryDirectory(prefix="recovery-deb-install-") as scratch:
            with installed_package(harness, installer, Path(scratch), checks) as (app, resource):
                receipt["package"] = package_identity(expected, installer, baseline, app, resource, checks)
                binary = receipt["package"]["binarySha256"]
                for name, routine, options in (
                    ("rollout_off", ordinary, {"qualified": False}),
                    ("reset", reset, {}),
                    ("crash", crash, {}),
                    ("clean_reopen", lambda case: clean_and_failure(case, False), {"reopen": True}),
                    ("failed_write", lambda case: clean_and_failure(case, True),
                     {"reopen": True, "fault": "final-write"}),
                ):
                    phase = name
                    with disposable(harness, app, resource, binary, **options) as case:
                        measurements = routine(case)
                    receipt["cases"][name] = {"status": "passed", **(measurements or {})}
                phase = "restore"
                restore_passed = run_restore_cases(harness, app, resource, binary, receipt)
        if restore_passed:
            receipt["status"] = "passed"
    except PackageError as error:
        receipt.update(status="inconclusive" if error.inconclusive else "failed",
                       failedPhase=error.phase.value, reason=str(error))
    except ResetReadinessTimeout as error:
        receipt.update(status="inconclusive", failedPhase=phase, reason=str(error),
                       resetReadiness=error.observations)
        if error.certification is not None:
            receipt["resetExitCertification"] = error.certification
    except RestoreSuccessorTimeout as error:
        receipt.update(status="inconclusive", failedPhase=phase, reason=str(error))
        if error.certification is not None:
            receipt["restoreExitCertification"] = error.certification
        if error.boundary is not None:
            receipt["restoreSuccessorBoundary"] = error.boundary
    except Inconclusive as error:
        receipt.update(status="inconclusive", failedPhase=phase, reason=str(error))
    except InventoryRefusal as error:
        receipt.update(failedPhase=phase, reason=str(error), resetInventory=error.evidence)
    except EvidenceError as error:
        receipt.update(failedPhase=phase, reason=str(error))
    except Exception as error:
        receipt.update(status="inconclusive", failedPhase=phase, reason=type(error).__name__)
    args.output.write_text(json.dumps(receipt, indent=2) + "\n")
    return 0 if receipt["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
