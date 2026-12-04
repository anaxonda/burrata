"""Inert controls for the hosted Recovery collector. No application or services."""
import copy
from contextlib import nullcontext
import gzip
import hashlib
import io
import importlib.util
import json
import os
from pathlib import Path
import tempfile
import tarfile
import unittest
import zipfile
from unittest.mock import Mock, patch

spec = importlib.util.spec_from_file_location(
    "collector", Path(__file__).with_name("collect-packaged-recovery.py"))
collector = importlib.util.module_from_spec(spec)
spec.loader.exec_module(collector)


def event(name, pid, ns, samples=0, **facts):
    return {"event": name, "pid": pid, "ns": ns, "samples": samples, "facts": facts}


def chain(intent):
    reset = intent == "Reset"
    rows = [
        event("staged_intent", 2, 1, intent=intent, phase="staged" if reset else "prepared"),
        event("child_exit", 1, 2, child=2, session="old", certified=True, success=True),
        event("child_lock", 1, 3, child=3, previous="old"),
        event("child_claim", 1, 4, child=3, previous="old", claimed=True, intent=intent),
        event("child_arm", 1, 5, child=3, session="new"),
        event("startup_authority", 3, 6, session="new", clean_previous=True, intent=intent),
        event("journal_begin", 3, 7, admit_reset=reset, admit_restore=not reset),
        event("journals_opened", 3, 8, reset=reset, restored=not reset),
        event("interactive", 3, 10, safe=False),
    ]
    if reset:
        rows.append(event("reset_finished", 3, 9))
    return rows


INERT_ELF = b"\x7fELF inert fixture - do not execute"


def tar_specimen(*rows):
    stream = io.BytesIO()
    with tarfile.open(fileobj=stream, mode="w") as archive:
        for name, kind, mode, data in rows:
            entry = tarfile.TarInfo(name)
            entry.type = kind
            entry.mode = mode
            if entry.isfile():
                entry.size = len(data)
                archive.addfile(entry, io.BytesIO(data))
            else:
                entry.linkname = "usr/bin/unused"
                archive.addfile(entry)
    return stream.getvalue()


def executable_member(name="usr/bin/burrata", *, mode=0o755, data=INERT_ELF):
    return name, tarfile.REGTYPE, mode, data


def inert_deb(path, archive, *, damaged_extractor=False):
    control = b"Package: synthetic-recovery-test\nVersion: 1\nArchitecture: amd64\nMaintainer: Synthetic Fixture <fixture@example.invalid>\nDescription: inert fixture\n"
    control_archive = tar_specimen(("control", tarfile.REGTYPE, 0o644, control))
    data = gzip.compress(archive)[:20] if damaged_extractor else gzip.compress(archive)
    members = (
        ("debian-binary", b"2.0\n"), ("control.tar.gz", gzip.compress(control_archive)),
        ("data.tar.gz", data),
    )
    with path.open("wb") as stream:
        stream.write(b"!<arch>\n")
        for name, payload in members:
            stream.write(f"{name + '/':16}{0:<12}{0:<6}{0:<6}{'100644':8}{len(payload):<10}`\n".encode("ascii"))
            stream.write(payload)
            if len(payload) % 2:
                stream.write(b"\n")


class SeedFixture:
    def __init__(self, *, paused_patch=None, playing_patch=None, seek_error=None):
        self.profile = object()
        self.actions = []
        self.output_ready = True
        self.paused_patch = paused_patch or {}
        self.playing_patch = playing_patch or {}
        self.seek_error = seek_error
        self.owner = {"entryId": "second", "currentIndex": 1, "trackId": "fixture",
                      "engine": "native", "queueRevision": 9}
        self.pair = {"entries": ["first","second"], "track": "fixture",
                     "revision": 9, "position": 4.0}

    def status(self):
        return {**self.owner, "status": "playing", "queueEntryIds": ["first","second"],
                **self.playing_patch}

    def action(self, pid, action, **arguments):
        self.actions.append((pid,action,arguments))
        if action == "queue":
            return {"queueRevision": 9, "seekSerial": 2,
                    "durableCheckpoint": {"status": "committed", "checkpointId": "queue"}}
        if action == "select_second":
            return None
        if action == "stop":
            self.output_ready = False
            return {**self.owner, "status": "idle"}
        if action == "pause":
            return {**self.owner, "status": "paused", **self.paused_patch}
        if action == "seek":
            assert not self.output_ready and arguments == {"entry":"second","revision":9}
            if self.seek_error:
                raise collector.EvidenceError(self.seek_error)
            return {"queueRevision": 9, "seekSerial": 3, "position": 4.0,
                    "durableCheckpoint": {"status": "committed", "checkpointId": "seek"}}
        raise AssertionError(action)


class PackagedRecovery(unittest.TestCase):
    def test_seed_requires_stop_pause_then_owner_bound_seek(self):
        fixture = SeedFixture()
        with patch.object(collector,"read_pair",return_value=fixture.pair):
            self.assertEqual(collector.Case.seed(fixture,7,"fixture"),fixture.pair)
        self.assertEqual(fixture.actions,[
            (7,"queue",{"track":"fixture"}),(7,"select_second",{}),(7,"stop",{}),
            (7,"pause",{}),(7,"seek",{"entry":"second","revision":9}),
        ])

    def test_seed_rejects_stale_occurrence_revision_or_foreign_playback(self):
        for mutation in ({"entryId":"first"},{"queueRevision":10},{"trackId":"another-track"}):
            with self.subTest(mutation=mutation), self.assertRaisesRegex(collector.EvidenceError,"seed_paused_owner"):
                fixture = SeedFixture(paused_patch=mutation)
                with patch.object(collector,"read_pair") as read_pair:
                    try:
                        collector.Case.seed(fixture,7,"fixture")
                    finally:
                        self.assertNotIn("seek",[name for _,name,_ in fixture.actions])
                        read_pair.assert_not_called()
        fixture = SeedFixture(playing_patch={"engine":"webview"})
        with self.assertRaisesRegex(collector.EvidenceError,"seed_playing_owner"):
            collector.Case.seed(fixture,7,"fixture")
        self.assertNotIn("stop",[name for _,name,_ in fixture.actions])

    def test_seed_keeps_checkpoint_failure_and_persisted_pair_distinct(self):
        fixture = SeedFixture(seek_error="seek_superseded")
        with patch.object(collector,"read_pair") as read_pair:
            with self.assertRaisesRegex(collector.EvidenceError,"seek_superseded"):
                collector.Case.seed(fixture,7,"fixture")
            read_pair.assert_not_called()
        fixture = SeedFixture()
        with patch.object(collector,"read_pair",return_value={**fixture.pair,"entries":["second","first"]}):
            with self.assertRaisesRegex(collector.EvidenceError,"durable_position"):
                collector.Case.seed(fixture,7,"fixture")

    def test_failed_seek_projection_does_not_publish_raw_error_text(self):
        for reason in ("seek_precondition","seek_superseded","seek_pending","seek_retrying"):
            with self.subTest(reason=reason), self.assertRaisesRegex(collector.EvidenceError,reason):
                collector.actor_result("seek",{"status":"failed","reason":reason})
        with self.assertRaisesRegex(collector.EvidenceError,"fixture_action_seek"):
            collector.actor_result("seek",{"status":"failed","reason":"private profile path"})
        with self.assertRaisesRegex(collector.EvidenceError,"fixture_action_reset"):
            collector.actor_result("reset",{"status":"failed","reason":"seek_superseded"})

    def test_reset_projects_only_fixed_failure_categories(self):
        for reason in (
            "reset_prepare", "reset_permit", "reset_job_reservation",
            "reset_pending_restore_probe", "reset_pending_restore_present",
            "reset_protected_destination", "reset_inventory", "reset_journal_read",
            "reset_journal_exists", "reset_journal_write",
        ):
            with self.subTest(reason=reason), self.assertRaisesRegex(collector.EvidenceError, f"^{reason}$"):
                collector.actor_result("reset", {"status": "failed", "reason": reason})
        for reason in (None, "private profile path", "seek_precondition", "reset_journal_staging", ["reset_permit"]):
            with self.subTest(reason=reason), self.assertRaisesRegex(collector.EvidenceError, "^fixture_action_reset$"):
                collector.actor_result("reset", {"status": "failed", "reason": reason})

    def test_inventory_refusal_projects_only_fixed_entry_kind_reason(self):
        cases = (
            ("burrata.sqlite", "unknown", "metadata"),
            ("artwork", "symlink", "wrong_type"),
            ("automation.json", "directory", "wrong_type"),
            ("artwork", "directory", "directory_read"),
            ("artwork", "unknown", "child_entry"),
            ("artwork", "unknown", "child_type"),
            ("artwork", "regular", "protected_audio"),
            ("youtube-support", "symlink", "protected_archive"),
        )
        for entry, kind, reason in cases:
            detail = {"entry": entry, "kind": kind, "reason": reason}
            with self.subTest(detail=detail), self.assertRaises(collector.InventoryRefusal) as error:
                collector.actor_result("reset", {"status": "failed", "reason": "reset_inventory", "inventory": detail})
            self.assertEqual(error.exception.evidence, detail)
        for detail in (
            {"entry": "/private/profile", "kind": "symlink", "reason": "wrong_type"},
            {"entry": "artwork", "kind": "directory", "reason": "wrong_type"},
            {"entry": "automation.json", "kind": "regular", "reason": "protected_audio"},
            {"entry": "artwork", "kind": ["symlink"], "reason": "wrong_type"},
            {"entry": "artwork", "kind": "symlink", "reason": "wrong_type", "path": "/private"},
            {"entry": "artwork", "kind": "unknown", "reason": "raw message"},
        ):
            with self.subTest(detail=detail), self.assertRaisesRegex(collector.EvidenceError, "^reset_inventory$") as error:
                collector.actor_result("reset", {"status": "failed", "reason": "reset_inventory", "inventory": detail})
            self.assertNotIsInstance(error.exception, collector.InventoryRefusal)

    def test_actual_deb_reader_accepts_both_canonical_spellings(self):
        expected = hashlib.sha256(INERT_ELF).hexdigest()
        with tempfile.TemporaryDirectory() as scratch:
            deb = Path(scratch) / "inert.deb"
            for spelling in ("usr/bin/burrata", "./usr/bin/burrata"):
                with self.subTest(spelling=spelling):
                    inert_deb(deb, tar_specimen(executable_member(spelling)))
                    self.assertEqual(collector.archive_executable_digest(deb), expected)

    def test_actual_deb_reader_rejects_adversarial_members_and_truncation(self):
        full = tar_specimen(executable_member())
        cases = {
            "member_duplicate": tar_specimen(executable_member(), executable_member("./usr/bin/burrata")),
            "member_alias": tar_specimen(executable_member(), executable_member("usr/bin/../bin/burrata")),
            "member_missing": tar_specimen(executable_member("usr/bin/other")),
            "member_not_elf": tar_specimen(executable_member(data=b"not ELF")),
            "member_size": tar_specimen(executable_member(data=b"tiny"[:3])),
            "archive_invalid_or_truncated": full[:514],
        }
        with tempfile.TemporaryDirectory() as scratch:
            deb = Path(scratch) / "inert.deb"
            for expected, data in cases.items():
                with self.subTest(expected=expected), self.assertRaisesRegex(collector.PackageError, expected):
                    inert_deb(deb, data)
                    collector.archive_executable_digest(deb)
            for kind in (tarfile.SYMTYPE, tarfile.LNKTYPE, tarfile.DIRTYPE):
                with self.subTest(kind=kind), self.assertRaisesRegex(collector.PackageError, "member_not_regular_executable"):
                    inert_deb(deb, tar_specimen(("usr/bin/burrata", kind, 0o755, b"")))
                    collector.archive_executable_digest(deb)
            for name in ("/usr/bin/burrata", "usr//bin/burrata", "././usr/bin/burrata"):
                with self.subTest(name=name), self.assertRaisesRegex(collector.PackageError, "member_alias"):
                    inert_deb(deb, tar_specimen(executable_member(name)))
                    collector.archive_executable_digest(deb)
            for data in (full[:1024], full[:1536], full[:2047], full[:2048] + b"payload"):
                with self.subTest(size=len(data)), self.assertRaisesRegex(collector.PackageError, "archive_(invalid_or_truncated|trailing_data)"):
                    inert_deb(deb, data)
                    collector.archive_executable_digest(deb)
            with self.assertRaisesRegex(collector.PackageError, "member_not_regular_executable"):
                inert_deb(deb, tar_specimen(executable_member(mode=0o644)))
                collector.archive_executable_digest(deb)
            with patch.object(collector, "MEMBER_LIMIT", 5), self.assertRaisesRegex(collector.PackageError, "member_size"):
                inert_deb(deb, full)
                collector.archive_executable_digest(deb)
            inert_deb(deb, full, damaged_extractor=True)
            with self.assertRaisesRegex(collector.PackageError, "archive_extraction_failed"):
                collector.archive_executable_digest(deb)

    def test_package_identity_checks_installed_elf_and_hash_as_separate_phase(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            deb, executable = root / "inert.deb", root / "burrata"
            inert_deb(deb, tar_specimen(executable_member()))
            executable.write_bytes(INERT_ELF)
            executable.chmod(0o700)
            expected = {"commit": "a" * 40, "run": "1"}
            baseline = {"sourceCommit": expected["commit"], "harnessCommit": expected["commit"],
                        "sourceRunId": "1", "installer": deb.name, "status": "passed",
                        "syntheticRecoveryBaseline": True, "checks": {"installer": "installed"},
                        "installerSha256": collector.digest(deb), "binarySha256": collector.digest(executable)}
            with patch.object(collector, "INSTALLED_EXECUTABLE", executable):
                checks = {}
                actual = collector.package_identity(expected, deb, baseline, executable, Path("/usr/lib/burrata"), checks)
                self.assertEqual(actual["binarySha256"], baseline["binarySha256"])
                self.assertEqual(set(checks), {"package_metadata", "package_member_lookup", "package_hash_agreement"})
                self.assertTrue(all(item["status"] == "passed" for item in checks.values()))
                for body, reason in ((b"no ELF", "installed_not_elf"),
                                     (INERT_ELF + b"changed", "package_digest_mismatch")):
                    executable.write_bytes(body)
                    with self.subTest(reason=reason), self.assertRaisesRegex(collector.PackageError, reason):
                        collector.package_identity(expected, deb, baseline, executable, Path("/usr/lib/burrata"), checks)
                    self.assertEqual(checks["package_hash_agreement"], {"status": "failed", "reason": reason})

    def test_cleanup_error_preserves_the_identity_failure(self):
        class Harness:
            @staticmethod
            def install_linux(installer, scratch):
                return Path("/usr/bin/burrata"), Path("/usr/lib/burrata"), "synthetic"

            @staticmethod
            def run(args, timeout):
                raise OSError("private host output must not escape")

        checks = {}
        with self.assertRaisesRegex(collector.PackageError, "member_duplicate") as failure:
            with collector.installed_package(Harness(), None, None, checks):
                with collector.package_check(checks, collector.PackagePhase.MEMBER):
                    raise collector.PackageError(collector.PackagePhase.MEMBER, "member_duplicate")
        self.assertEqual(failure.exception.phase, collector.PackagePhase.MEMBER)
        self.assertEqual(checks, {
            "package_install": {"status": "passed"},
            "package_member_lookup": {"status": "failed", "reason": "member_duplicate"},
            "package_cleanup": {"status": "inconclusive", "reason": "operation_failed"},
        })
        with self.assertRaises(collector.PackageError) as failure:
            with collector.installed_package(Harness(), None, None, {}):
                pass
        self.assertEqual(failure.exception.phase, collector.PackagePhase.CLEANUP)

    def test_package_metadata_failure_has_own_bounded_phase(self):
        expected = {"commit": "a" * 40, "run": "1"}
        with tempfile.TemporaryDirectory() as scratch:
            deb = Path(scratch) / "inert.deb"
            deb.write_bytes(b"not an archive")
            baseline = {"sourceCommit": expected["commit"], "harnessCommit": expected["commit"],
                        "sourceRunId": "1", "installer": deb.name, "status": "passed",
                        "syntheticRecoveryBaseline": True, "checks": {"installer": "installed"}}
            checks = {}
            with self.assertRaises(collector.PackageError) as failure:
                collector.package_identity(expected, deb, baseline, Path("/usr/bin/burrata"),
                                           Path("/usr/lib/burrata"), checks)
            self.assertEqual(failure.exception.phase, collector.PackagePhase.METADATA)
            self.assertEqual(checks, {"package_metadata": {"status": "inconclusive",
                                                          "reason": "operation_failed"}})

    def test_disposable_launch_environment_is_default_off_and_confined(self):
        class Harness:
            @staticmethod
            def platform_environment(home, profile):
                return {"HOME": str(home), "PATH": "/usr/bin:/bin", "BURRATA_APP_DATA": str(profile),
                        "BURRATA_MULTI_INSTANCE": "1", "BURRATA_RECOVERY_QUALIFY": "stale",
                        "DBUS_SESSION_BUS_ADDRESS": "foreign", "GITHUB_TOKEN": "private", "XDG_CONFIG_HOME": str(home / "config"),
                        "XDG_CACHE_HOME": str(home / "cache")}

        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            ordinary = collector.Case(Harness(), None, None, None, root / "one", qualified=False)
            qualified = collector.Case(Harness(), None, None, None, root / "two", reopen=True)
            self.assertNotIn("BURRATA_RECOVERY_QUALIFY", ordinary.env)
            self.assertFalse((ordinary.profile / ".burrata-recovery-qualification").exists())
            self.assertEqual((qualified.profile / ".burrata-recovery-qualification").read_text(),
                             qualified.env["BURRATA_RECOVERY_QUALIFY"])
            self.assertEqual(qualified.env["BURRATA_RECOVERY_QUALIFY_REOPEN"], "1")
            for case in (ordinary, qualified):
                self.assertNotIn("DBUS_SESSION_BUS_ADDRESS", case.env)
                self.assertNotIn("GITHUB_TOKEN", case.env)

    def test_hosted_source_rejects_retry_push_foreign_ref_and_checkout(self):
        sha = "a" * 40
        expected = {"GITHUB_ACTIONS": "true", "RUNNER_OS": "Linux",
                    "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_REF": collector.SOURCE_BRANCH,
                    "GITHUB_RUN_ATTEMPT": "1", "GITHUB_SHA": sha, "GITHUB_RUN_ID": "2",
                    "GITHUB_WORKFLOW_SHA": sha}
        with (patch.dict(os.environ, expected, clear=True),
              patch.object(collector.subprocess, "check_output", return_value=sha+"\n")):
            self.assertEqual(collector.source_identity()["commit"], sha)
            for key, value in (("GITHUB_EVENT_NAME", "push"), ("GITHUB_REF", "refs/heads/main"),
                               ("GITHUB_RUN_ATTEMPT", "2"), ("GITHUB_WORKFLOW_SHA", "b"*40)):
                with patch.dict(os.environ, {key: value}), self.assertRaises(collector.EvidenceError):
                    collector.source_identity()
        with (patch.dict(os.environ, expected, clear=True),
              patch.object(collector.subprocess, "check_output", return_value="b"*40),
              self.assertRaises(collector.EvidenceError)):
            collector.source_identity()

    def test_live_identity_rejects_foreign_binary_owner_and_scope(self):
        live = {"parent": 4, "scope": 7, "uid": os.geteuid(), "start": 12, "binary": "expected"}
        expected = {"parent": 4, "scope": 7, "binary": "expected"}
        collector.validate_launch(live, **expected)
        for field, value in {"binary": "foreign", "parent": 31, "scope": 8,
                             "uid": live["uid"] + 1, "start": 0}.items():
            with self.subTest(field=field), self.assertRaisesRegex(collector.EvidenceError, "launch_identity"):
                collector.validate_launch({**live, field: value}, **expected)

    def test_restore_and_reset_require_exact_one_use_order(self):
        for intent in ("Restore", "Reset"):
            rows = chain(intent)
            collector.validate_successor(rows, 1, 2, 3, "old", "new", intent)
            changes = (
                (1, "ns", 99),
                (2, "facts", {"child": 4, "previous": "old"}),
                (3, "facts", {"child": 3, "previous": "old", "claimed": True, "intent": "Other"}),
                (4, "facts", {"child": 3, "session": "old"}),
                (6, "ns", 1),
                (7, "ns", 1),
            )
            for index, key, value in changes:
                with self.subTest(intent=intent, index=index):
                    bad = copy.deepcopy(rows)
                    bad[index][key] = value
                    with self.assertRaises(collector.EvidenceError):
                        collector.validate_successor(bad, 1, 2, 3, "old", "new", intent)
            with self.assertRaisesRegex(collector.EvidenceError, "ambiguous"):
                collector.validate_successor(rows + [rows[3]], 1, 2, 3, "old", "new", intent)

    def test_native_counter_must_cover_actual_play_with_same_occurrence(self):
        rows = [
            event("startup_authority", 3, 1, session="new", clean_previous=False),
            event("interactive", 3, 2, safe=True),
            event("explicit_play", 3, 10, entry="second"),
            event("post_play_counter", 3, 11, samples=200),
        ]
        collector.validate_preplay(rows, 3, "new", "second", 200)
        for bad in (rows[:2] + rows[3:], rows[:2] + [event("explicit_play", 5, 10, entry="second")] + rows[3:],
                    rows[:2] + [event("explicit_play", 3, 10, samples=1, entry="second")] + rows[3:],
                    rows[:2] + [event("explicit_play", 3, 10, entry="first")] + rows[3:],
                    rows[:3] + [event("post_play_counter", 3, 9, samples=200)], rows[:3]):
            with self.assertRaises(collector.EvidenceError):
                collector.validate_preplay(bad, 3, "new", "second", 200)

    def test_reset_readiness_distinguishes_initial_and_successor_timeouts(self):
        case = object.__new__(collector.Case)
        case.profile = Path("/inert")
        case.app = Path("/inert-app")
        process = type("Scope", (), {"pid": 1})()
        with patch.object(collector, "trace", return_value=[]) as trace, patch.object(
            collector.time, "monotonic", side_effect=[0, 1, 20]
        ), patch.object(collector.time, "sleep") as sleep:
            with self.assertRaisesRegex(collector.ResetReadinessTimeout, "^reset_initial_interactive$") as error:
                case.child(process, reset_wait="initial")
            self.assertFalse(any(error.exception.observations.values()))
            trace.assert_called_once_with(case.profile)
            sleep.assert_called_once_with(0.05)

        rows = [
            event("interactive", 2, 1),
            event("startup_authority", 2, 2),
            event("reset_finished", 2, 3),
            event("child_exit", 1, 4, child=2, certified=True, success=True),
            event("child_lock", 1, 5, child=3),
            event("child_claim", 1, 6, child=3, claimed=True, intent="Reset"),
            event("child_arm", 1, 7, child=3),
            event("startup_authority", 3, 8),
            event("journal_begin", 3, 9, admit_reset=True),
            event("journals_opened", 3, 10),
            event("interactive", 3, 11),
            event("interactive", 4, 12),
            event("child_arm", 1, 13, child="/not-a-valid-pid"),
        ]
        with patch.object(collector, "trace", return_value=rows), patch.object(
            collector, "proc_identity", side_effect=[FileNotFoundError, {"parent": 7}, FileNotFoundError]
        ) as identity, patch.object(collector.time, "monotonic", side_effect=[0, 1, 20]), patch.object(
            collector.time, "sleep"
        ):
            with self.assertRaisesRegex(collector.ResetReadinessTimeout, "^reset_successor_interactive$") as error:
                case.child(process, excluded=(2,), reset_wait="successor")
        self.assertEqual([call.args[0] for call in identity.call_args_list], [3, 4, 7])
        observations = error.exception.observations
        self.assertTrue(all(type(value) is bool for value in observations.values()))
        self.assertEqual({key for key, value in observations.items() if not value}, {"resetFinishedSeen"})

    def test_reset_wait_preserves_identity_refusal_and_other_case_label(self):
        case = object.__new__(collector.Case)
        case.profile = Path("/inert")
        case.app = Path("/inert-app")
        case.binary = "inert-binary"
        case.observed = {}
        process = type("Scope", (), {"pid": 1})()
        with patch.object(collector, "trace", return_value=[event("interactive", 2, 1)]), patch.object(
            collector, "proc_identity", side_effect=[{"parent": 3}, {"parent": 1}]
        ), patch.object(collector, "validate_launch", side_effect=collector.EvidenceError("launch_identity")) as validate:
            with self.assertRaisesRegex(collector.EvidenceError, "^launch_identity$"):
                case.child(process, reset_wait="initial")
            validate.assert_called_once_with({"parent": 3}, parent=3, scope=1, binary="inert-binary")
            self.assertEqual(case.observed, {})
        with patch.object(collector, "trace", return_value=[]), patch.object(
            collector.time, "monotonic", side_effect=[0, 1, 20]
        ), patch.object(collector.time, "sleep"):
            with self.assertRaisesRegex(collector.Inconclusive, "^qualified_child_interactive$") as error:
                case.child(process)
            self.assertNotIsInstance(error.exception, collector.ResetReadinessTimeout)

    def test_restore_labels_each_readiness_timeout_at_its_call_site(self):
        stages = (
            "restore_source_initial_interactive",
            "restore_target_initial_interactive",
            "restore_target_successor_interactive",
        )
        for blocked, stage in enumerate(stages):
            with self.subTest(stage=stage), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                source, target = (object.__new__(collector.Case) for _ in range(2))
                for name, case in (("source", source), ("target", target)):
                    case.profile = root / name
                    case.observed = {2: ({"parent": 1}, {})}
                    case.profile.mkdir()
                    case.fixture = Mock(return_value="track")
                    case.launch = Mock(return_value=name)
                    case.seed = Mock(return_value={"entries": [name]})
                (source.profile / "fixture.burrata-backup").write_bytes(b"synthetic")
                source.action = Mock(side_effect=[{"job": 1}, "complete"])
                target.action = Mock()
                waits = []

                def wait(probe, reason, **kwargs):
                    if reason == "backup_commit":
                        self.assertEqual(kwargs, {"seconds": 30})
                        return probe()
                    self.assertEqual(kwargs, {})
                    waits.append(reason)
                    if len(waits) - 1 == blocked:
                        raise collector.Inconclusive(reason)
                    return 2, 1

                with patch.object(collector, "disposable", side_effect=[
                    nullcontext(source), nullcontext(target)
                ]), patch.object(collector, "wait_for", side_effect=wait), patch.object(
                    collector, "marker", return_value="session"
                ), patch.object(collector, "trace", return_value=[event("child_arm", 1, 1, child=2, session="session")]):
                    with self.assertRaisesRegex(collector.Inconclusive, f"^{stage}$") as error:
                        collector.restore(None, None, None, None)
                self.assertNotIsInstance(error.exception, collector.ResetReadinessTimeout)
                self.assertEqual(waits, list(stages[:blocked + 1]))
                if blocked == 2:
                    target.action.assert_called_once_with(2, "restore", may_exit=True, distinguish_exit=True)
                else:
                    target.action.assert_not_called()

    def test_active_restore_requires_exact_owner_advancement_seal_and_archived_pair(self):
        job = "00000000-0000-4000-8000-000000000001"
        acknowledgment = {"jobId": job}
        previous = {"entries": ["first", "second"], "track": "same", "revision": 4}
        archived = {**previous, "position": 5.5, "preferences": [0.8, "off", False]}
        owner = {"entry": "second", "revision": 4, "generation": 7,
                 "engine": "native", "status": "playing"}
        pair = {"entry": "second", "revision": 4, "entries": previous["entries"],
                "position": 5.5, "volume": 0.8, "repeat": "off", "shuffle": False,
                "pair": "a" * 64, "job": job}
        rows = [
            event("restore_progress", 2, 1, 20, sample="initial", position=4.5, **owner),
            event("restore_progress", 2, 2, 25, sample="before_restore", position=5.0, **owner),
            event("restore_job_accepted", 2, 3, 26, job=job, position=5.1, **owner),
            event("restore_sealed", 2, 4, 30, generation=7, wasPlaying=True, **pair),
            event("restore_final_pair", 2, 5, 30, **pair),
            event("staged_intent", 2, 6, 30, intent="Restore", phase="prepared"),
        ]
        self.assertEqual(
            collector.active_restore_evidence(rows, 2, previous, archived, acknowledgment),
            {"preRestoreAdvanced": True, "sealAndFrozenPairAgree": True, "recoveryArchivePairAgree": True},
        )
        for index, key, value in (
            (1, "samples", 20), (1, "pid", 3), (2, "ns", 3_000_000_000),
            (3, "ns", 2), (4, "samples", 31),
        ):
            bad = copy.deepcopy(rows)
            bad[index][key] = value
            with self.subTest(index=index, key=key), self.assertRaises(collector.EvidenceError):
                collector.active_restore_evidence(bad, 2, previous, archived, acknowledgment)
        for index, key, value in (
            (1, "generation", 8), (1, "entry", "first"), (2, "status", "paused"),
            (3, "wasPlaying", False), (4, "position", 5.4), (4, "pair", "b" * 64),
        ):
            bad = copy.deepcopy(rows)
            bad[index]["facts"][key] = value
            with self.subTest(index=index, key=key), self.assertRaises(collector.EvidenceError):
                collector.active_restore_evidence(bad, 2, previous, archived, acknowledgment)
        with self.assertRaisesRegex(collector.EvidenceError, "^active_restore_recovery_archive_pair$"):
            collector.active_restore_evidence(rows, 2, previous, {**archived, "position": 5.4}, acknowledgment)

        with self.assertRaisesRegex(collector.EvidenceError, "^active_restore_job_identity$"):
            collector.active_restore_evidence(rows, 2, previous, archived, {
                "jobId": "00000000-0000-4000-8000-000000000002",
            })
        self.assertTrue(collector.active_restore_evidence(
            rows, 2, previous, archived, collector.ACTOR_EXITED)["preRestoreAdvanced"])
        delayed = copy.deepcopy(rows)
        for index in range(2, len(delayed)):
            delayed[index]["ns"] += 3_000_000_000
        delayed.insert(2, event("restore_invoked", 2, 3, 26, position=5.1, **owner))
        with self.assertRaisesRegex(collector.EvidenceError, "^active_restore_progress$"):
            collector.active_restore_evidence(delayed, 2, previous, archived, acknowledgment)

    def test_active_restore_archive_component_must_match_its_manifest(self):
        data = json.dumps({
            "entryIds": ["first", "second"], "queue": [{"id": "same"}, {"id": "same"}],
            "currentEntryId": "second", "currentIndex": 1, "queueRevision": 4,
            "positionSeconds": 5.5, "volume": 0.8, "repeat": "off", "shuffle": False,
        }).encode()
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "synthetic.burrata-backup"
            for content in (data, data.replace(b"5.5", b"5.0")):
                with zipfile.ZipFile(path, "w") as archive:
                    archive.writestr("manifest.json", json.dumps({"components": [{
                        "id": "playback", "path": "data/playback.json", "bytes": len(data),
                        "sha256": hashlib.sha256(data).hexdigest(),
                    }]}))
                    archive.writestr("data/playback.json", content)
                if content == data:
                    self.assertEqual(collector.read_archive_pair(path)["position"], 5.5)
                else:
                    with self.assertRaisesRegex(collector.EvidenceError, "^restore_archive_playback_hash$"):
                        collector.read_archive_pair(path)

    def test_restore_cases_keep_separate_verdicts_and_require_teardown_before_continuing(self):
        for cleanup, order, active_status in ((True, [False, True], "passed"), (False, [False], "skipped")):
            calls = []
            receipt = {"cases": {}}
            def fixture(_harness, _app, _resource, _binary, job, *, active, teardown):
                calls.append(active)
                teardown.update(started=2, collected=2 if active or cleanup else 1)
                job.update(acknowledgment="actor_response", status="running")
                if not active:
                    raise collector.RestoreSuccessorTimeout(
                        "restore_target_successor_interactive", {"phase": "certified", "osExit": "success"},
                        "successor_lock",
                    )
                return {"exactSuccessorPair": True}
            with self.subTest(cleanup=cleanup), patch.object(collector, "restore", side_effect=fixture):
                self.assertFalse(collector.run_restore_cases(None, None, None, None, receipt))
            self.assertEqual(calls, order)
            self.assertEqual(receipt["failedPhase"], "restore")
            self.assertEqual(receipt["cases"]["restore"]["successorBoundary"], "successor_lock")
            self.assertEqual(receipt["cases"]["restore_active"]["status"], active_status)

    def test_restore_case_verdict_survives_a_real_disposable_cleanup_exception(self):
        for body_fails in (False, True):
            receipt = {"cases": {}}
            with self.subTest(body_fails=body_fails), tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / "owned"
                path.mkdir()
                attempts = []
                def fixture(harness, app, resource, binary, job, *, active, teardown):
                    attempts.append(active)
                    with collector.disposable(harness, app, resource, binary, teardown=teardown):
                        if body_fails:
                            raise collector.RestoreSuccessorTimeout(
                                "restore_target_successor_interactive",
                                {"phase": "certified", "osExit": "success"}, "successor_lock",
                            )
                    return {"exactSuccessorPair": True}

                with patch.object(collector, "restore", side_effect=fixture), patch.object(
                    collector.tempfile, "mkdtemp", return_value=str(path)
                ), patch.object(collector, "Case") as case:
                    case.return_value.close.side_effect = OSError("private cleanup detail")
                    self.assertFalse(collector.run_restore_cases(None, None, None, None, receipt))
                self.assertEqual(attempts, [False])
                self.assertEqual(receipt["status"], "failed")
                self.assertEqual(receipt["cases"]["restore_active"]["status"], "skipped")
                result = receipt["cases"]["restore"]
                self.assertEqual(result["teardownReason"], "restore_scope_uncollected")
                self.assertFalse(result["teardownPassed"])
                self.assertNotIn("private cleanup detail", json.dumps(receipt))
                if body_fails:
                    self.assertEqual(result["status"], "inconclusive")
                    self.assertEqual(result["successorBoundary"], "successor_lock")
                    self.assertEqual(result["exitCertification"]["phase"], "certified")
                else:
                    self.assertEqual(result["status"], "passed")
                    self.assertTrue(result["exactSuccessorPair"])

    def test_restore_job_distinguishes_response_missing_on_exit_and_invalid_value(self):
        case = object.__new__(collector.Case)
        with tempfile.TemporaryDirectory() as directory, patch.object(case, "send_action", create=True) as send:
            response = Path(directory) / "result.json"
            send.return_value = response
            with patch.object(collector, "wait_for", side_effect=lambda probe, _: probe()), patch.object(
                Path, "exists", return_value=False
            ):
                self.assertIs(case.action(2, "restore", may_exit=True, distinguish_exit=True),
                              collector.ACTOR_EXITED)
                self.assertIsNone(case.action(2, "quit", may_exit=True))
            job = "00000000-0000-4000-8000-000000000001"
            response.write_text(json.dumps({"status": "ok", "value": {"jobId": job}}))
            with patch.object(collector, "wait_for", side_effect=lambda probe, _: probe()), patch.object(
                Path, "is_file", side_effect=[False, True]
            ), patch.object(Path, "exists", return_value=False):
                self.assertEqual(case.action(2, "restore", may_exit=True, distinguish_exit=True),
                                 {"jobId": job})
            response.write_text(json.dumps({"status": "ok", "value": None}))
            with patch.object(collector, "wait_for", side_effect=lambda probe, _: probe()):
                self.assertIsNone(case.action(2, "restore", may_exit=True, distinguish_exit=True))
        for acknowledgment, expected, exited in (
            (collector.ACTOR_EXITED, "predecessor_exit", True),
            (None, "invalid_response", False),
            ({"jobId": "private-shaped raw value"}, "invalid_response", False),
        ):
            evidence = {}
            self.assertIsNone(collector.observe_restore_job(case, 2, acknowledgment, evidence))
            self.assertEqual(evidence, {"acknowledgment": expected, "status": "unobserved",
                                        "predecessorExited": exited})

    def test_restore_job_status_is_exact_bounded_and_survives_predecessor_exit(self):
        job = "00000000-0000-4000-8000-000000000001"
        evidence = {}
        with tempfile.TemporaryDirectory() as directory:
            response = Path(directory) / "result.json"
            case = Mock()
            case.send_action.return_value = response
            observe = collector.observe_restore_job(case, 2, {"jobId": job}, evidence)
            exists = Path.exists
            live = True

            def process_exists(path):
                return live if path == Path("/proc/2") else exists(path)

            with patch.object(Path, "exists", process_exists), patch.object(
                collector.time, "monotonic", side_effect=[1, 2]
            ):
                observe()
                case.send_action.assert_called_once_with(2, "backup_status", job=job)
                response.write_text(json.dumps({"status": "ok", "value": "running"}))
                observe()
                response.write_text(json.dumps({"status": "ok", "value": "failed"}))
                live = False
                observe()
            self.assertEqual(evidence, {"acknowledgment": "actor_response", "status": "failed",
                                        "predecessorExited": True})
            self.assertNotIn(job, json.dumps(evidence))

    def test_restore_successor_timeout_projects_only_bound_exit_certification(self):
        case = object.__new__(collector.Case)
        case.profile = Path("/inert")
        case.app = Path("/inert-app")
        case.observed = {2: ({"parent": 1}, {})}
        process = type("Scope", (), {"pid": 10})()
        work_error = event("exit_certification", 1, 1, child=2,
                           phase="work_processing_failed", osExit="nonzero")
        certified = event("exit_certification", 1, 2, child=2,
                          phase="certified", osExit="success")
        foreign = event("exit_certification", 8, 1, child=2,
                        phase="certified", osExit="success")
        wrong_child = event("exit_certification", 1, 1, child=8,
                            phase="certified", osExit="success")
        malformed = event("exit_certification", 1, 1, child=2,
                          phase="certified", osExit="raw exit")
        for rows, expected in (
            ([work_error, work_error, foreign, wrong_child, malformed],
             {"phase": "work_processing_failed", "osExit": "nonzero"}),
            ([certified], {"phase": "certified", "osExit": "success"}),
            ([work_error, certified], None),
            ([foreign, wrong_child, malformed], None),
            ([], None),
        ):
            with self.subTest(rows=rows), patch.object(collector, "trace", return_value=rows), patch.object(
                collector.time, "monotonic", side_effect=[0, 1, 20]
            ), patch.object(collector.time, "sleep"):
                with self.assertRaisesRegex(
                    collector.RestoreSuccessorTimeout, "^restore_target_successor_interactive$"
                ) as error:
                    case.child(process, excluded=(2,), restore_wait="target_successor")
            self.assertEqual(error.exception.certification, expected)

    def test_restore_work_failure_keeps_producer_and_eof_and_omits_conflicts(self):
        case = object.__new__(collector.Case)
        case.profile = Path("/inert")
        case.app = Path("/inert-app")
        case.observed = {2: ({"parent": 1}, {})}
        process = type("Scope", (), {"pid": 10})()
        token = "12345678-1234-4234-9234-123456789012"
        producer = event("restore_producer_work_failure", 2, 1, session="old",
                         attempt=token, stage="draft_publication")
        witness = event("restore_witness_work_failure", 1, 2, child=2, session="old",
                        attempt=token, stage="frame_eof")
        terminal = event("exit_certification", 1, 4, child=2,
                         phase="work_processing_failed", osExit="nonzero")
        conflict = event("restore_producer_work_failure", 2, 3, session="old",
                         attempt=token, stage="prepared_marker")
        mismatched = event("restore_producer_work_failure", 2, 1, session="old",
                           attempt="f" + token[1:], stage="draft_publication")
        wrong_owner = event("restore_witness_work_failure", 7, 2, child=2, session="old",
                            attempt=token, stage="frame_eof")
        malformed = event("restore_witness_work_failure", 1, 3, child=2, session="old",
                          attempt=token, stage=["unbounded"])
        malformed_terminal = event("exit_certification", 1, 3, child=2,
                                   phase="work_processing_failed", osExit=["raw"])
        unrelated_terminal = event("exit_certification", 1, 3, child=8,
                                   phase="work_processing_failed", osExit=["raw"])
        for rows, expected in (
            ([producer, witness, terminal, malformed_terminal], None),
            ([producer, witness, malformed_terminal, terminal], None),
            ([producer, witness, terminal, unrelated_terminal],
             {"producer": "draft_publication", "witness": "frame_eof"}),
            ([producer, witness, terminal], {"producer": "draft_publication", "witness": "frame_eof"}),
            ([producer, witness, conflict, terminal], {"witness": "frame_eof"}),
            ([mismatched, witness, terminal], {"witness": "frame_eof"}),
            ([witness, terminal], {"witness": "frame_eof"}),
            ([producer, terminal], None),
            ([producer, witness], None),
            ([producer, wrong_owner, terminal], None),
            ([producer, witness, malformed, terminal], None),
            ([producer, witness, witness, terminal], None),
        ):
            with self.subTest(rows=rows), patch.object(collector, "trace", return_value=rows), patch.object(
                collector.time, "monotonic", side_effect=[0, 1, 20]
            ), patch.object(collector.time, "sleep"):
                with self.assertRaises(collector.RestoreSuccessorTimeout) as error:
                    case.child(process, excluded=(2,), restore_wait="target_successor", restore_session="old")
            self.assertEqual(error.exception.work_failure, expected)
            self.assertEqual(error.exception.boundary, "staged_intent")
            self.assertNotIn(token, json.dumps(error.exception.work_failure))

    def test_qualified_restore_prepared_trace_is_required_for_successor(self):
        staged = json.loads(
            '{"event":"staged_intent","pid":2,"sequence":0,"ns":1,"samples":0,'
            '"facts":{"intent":"Restore","phase":"prepared"}}'
        )
        rows = [staged, *chain("Restore")[1:]]
        observed = {2: ({"parent": 1}, {})}
        collector.validate_successor(rows, 1, 2, 3, "old", "new", "Restore")
        self.assertEqual(collector.restore_successor_boundary(
            rows, (2,), observed, "old"), "interactive_qualification")
        for phase in (None, "qualified_swap_v1"):
            with self.subTest(phase=phase):
                wrong = [{**staged, "facts": {"intent": "Restore", "phase": phase}}, *rows[1:]]
                with self.assertRaisesRegex(collector.EvidenceError, "missing_staged_intent"):
                    collector.validate_successor(wrong, 1, 2, 3, "old", "new", "Restore")
                self.assertEqual(collector.restore_successor_boundary(
                    wrong, (2,), observed, "old"), "staged_intent")

    def test_restore_successor_boundary_is_the_first_unproven_owned_milestone(self):
        owned = {2: ({"parent": 1}, {})}
        rows = chain("Restore")
        stages = ("staged_intent", "certified_predecessor_exit", "successor_lock",
                  "restore_claim", "successor_arm", "startup_authority",
                  "restore_admission", "archive_application", "interactive_trace")
        for index, expected in enumerate(stages):
            with self.subTest(stage=expected):
                # Later rows cannot fill a missing earlier step.
                self.assertEqual(collector.restore_successor_boundary(
                    rows[:index] + rows[index + 1:], (2,), owned, "old"), expected)
        self.assertEqual(collector.restore_successor_boundary(
            list(reversed(rows)), (2,), owned, "old"), "interactive_qualification")
        for change, expected in (
            (event("child_lock", 7, 3, child=3, previous="old"), "successor_lock"),
            (event("child_claim", 1, 4, child=3, previous="old", claimed=True, intent="Reset"),
             "restore_claim"),
            (event("journal_begin", 4, 7, admit_reset=False, admit_restore=True), "restore_admission"),
            (event("journal_begin", 3, 4, admit_reset=False, admit_restore=True), "restore_admission"),
            (event("journals_opened", 3, 8, restored=False, reset=False), "archive_application"),
        ):
            altered = [change if row["event"] == change["event"] else row for row in rows]
            self.assertEqual(collector.restore_successor_boundary(
                altered, (2,), owned, "old"), expected)
        self.assertEqual(collector.restore_successor_boundary(
            rows + [rows[2]], (2,), owned, "old"), "successor_lock")
        self.assertIsNone(collector.restore_successor_boundary(rows, (2,), {}, "old"))
        self.assertIsNone(collector.restore_successor_boundary(rows, (2,), owned, None))

    def test_restore_boundary_refuses_contradictory_owned_rows(self):
        rows = chain("Restore")
        owned = {2: ({"parent": 1}, {})}
        contradictions = (
            (event("journals_opened", 3, 9, restored=False, reset=False), "archive_application"),
            (event("journal_begin", 3, 8, admit_restore=False, admit_reset=False), "restore_admission"),
            (event("child_exit", 1, 3, child=2, session="old", success=False, certified=False),
             "certified_predecessor_exit"),
            (event("child_lock", 1, 4, child=3, previous="different"), "successor_lock"),
            (event("interactive", 3, 11, safe=True), "interactive_trace"),
        )
        for contrary, expected in contradictions:
            for snapshot in (rows + [contrary], [contrary] + rows):
                with self.subTest(stage=expected, first=snapshot[0] == contrary):
                    self.assertEqual(collector.restore_successor_boundary(
                        snapshot, (2,), owned, "old"), expected)
        foreign = event("journals_opened", 4, 9, restored=False, reset=False)
        initial_lock = event("child_lock", 1, 0, child=2, previous=None)
        self.assertEqual(collector.restore_successor_boundary(
            [initial_lock, *rows, foreign], (2,), owned, "old"), "interactive_qualification")

    def test_exit_certification_is_fixed_and_bound_to_observed_parent(self):
        observed = {2: ({"parent": 1}, {})}
        for phase in sorted(collector.EXIT_CERTIFICATION_PHASES):
            for disposition in sorted(collector.OS_EXIT_CLASSES):
                row = event("exit_certification", 1, 1, child=2, phase=phase, osExit=disposition)
                self.assertEqual(collector.exit_certification(row, (2,), observed),
                                 {"phase": phase, "osExit": disposition})
        for row in (
            event("exit_certification", 9, 1, child=2, phase="certified", osExit="success"),
            event("exit_certification", 1, 1, child=4, phase="certified", osExit="success"),
            event("exit_certification", 1, 1, child=2, phase=["certified"], osExit="success"),
            event("exit_certification", 1, 1, child=2, phase="certified", osExit=9),
            event("exit_certification", 1, 1, child=2, phase="certified", osExit="success", path="/private"),
        ):
            self.assertIsNone(collector.exit_certification(row, (2,), observed))
        for case in ((), (2,)):
            self.assertIsNone(collector.exit_certification(
                event("exit_certification", 1, 1, child=2, phase="certified", osExit="success"),
                case, {},
            ))

    def test_reset_successor_certification_omits_conflicts_and_initial_waits(self):
        case = object.__new__(collector.Case)
        case.profile = Path("/inert")
        case.observed = {2: ({"parent": 1}, {})}
        process = type("Scope", (), {"pid": 1})()
        first = event("exit_certification", 1, 1, child=2, phase="work_refused", osExit="nonzero")
        conflicting = event("exit_certification", 1, 2, child=2, phase="certified", osExit="success")
        for phase, rows, expected in (
            ("successor", [first], {"phase": "work_refused", "osExit": "nonzero"}),
            ("successor", [first, conflicting], None),
            ("initial", [first], None),
        ):
            with self.subTest(phase=phase, rows=rows), patch.object(collector, "trace", return_value=rows), patch.object(
                collector.time, "monotonic", side_effect=[0, 1, 2, 20]
            ), patch.object(collector.time, "sleep"):
                with self.assertRaises(collector.ResetReadinessTimeout) as error:
                    case.child(process, excluded=(2,), reset_wait=phase)
            self.assertEqual(error.exception.certification, expected)

    def test_trace_rejects_counter_reset_or_missing_sequence(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            path = root / ".recovery-proof-3.jsonl"
            events = [dict(event("interactive", 3, 1, samples=2), sequence=0)]
            for index, samples in ((1, 0), (2, 2)):
                bad = events + [dict(event("explicit_play", 3, 2, samples=samples), sequence=index)]
                path.write_text("".join(json.dumps(row) + "\n" for row in bad))
                with self.assertRaises(collector.EvidenceError):
                    collector.trace(root)


if __name__ == "__main__":
    unittest.main()
