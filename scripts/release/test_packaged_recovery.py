"""Inert controls for the hosted Recovery collector. No application or services."""
import copy
import importlib.util
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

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


class PackagedRecovery(unittest.TestCase):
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
