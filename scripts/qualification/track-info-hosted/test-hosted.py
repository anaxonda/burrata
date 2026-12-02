from pathlib import Path
import os
import runpy
import subprocess
import sys
import unittest
from unittest.mock import Mock, patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import hosted


class HeldHosted(unittest.TestCase):
    def test_admission_refuses_retry_local_and_wrong_ref(self):
        exact = {"GITHUB_ACTIONS": "true", "RUNNER_OS": "Linux", "GITHUB_EVENT_NAME": "workflow_dispatch",
                 "GITHUB_REPOSITORY": "anaxonda/burrata", "GITHUB_RUN_ATTEMPT": "1", "GITHUB_SHA": "a"*40,
                 "TRACK_INFO_REVIEWED_SHA": "a"*40}
        hosted.hosted_admission(exact)
        for key in ("GITHUB_ACTIONS", "GITHUB_RUN_ATTEMPT", "GITHUB_SHA", "GITHUB_REPOSITORY"):
            with patch.dict(os.environ, exact | {key: "wrong"}, clear=True), patch.object(
                    hosted, "verify_archive", Mock()) as custody:
                with self.assertRaisesRegex(ValueError, "hosted-admission"):
                    hosted.consume_after_review(None, None, None)
                custody.assert_not_called()

    def test_archive_metadata_binds_exact_id_run_archive_and_harness(self):
        envelope = hosted.downloads.load(HERE / "artifact-envelope.json", 8192)
        origin = {"id": hosted.SOURCE_RUN, "head_sha": hosted.downloads.HARNESS}
        metadata = {"id": hosted.ARTIFACT, "name": envelope["name"], "expired": False,
                    "size_in_bytes": envelope["zipBytes"], "digest": "sha256:"+envelope["zipSha256"],
                    "workflow_run": origin}
        hosted.artifact_admission(metadata, envelope)
        for changes in ({"expired": True}, {"digest": "sha256:"+"0"*64}, {"id": 1},
                        {"workflow_run": origin | {"head_sha": "wrong"}}):
            with self.assertRaisesRegex(ValueError, "artifact-admission"):
                hosted.artifact_admission(metadata | changes, envelope)

    def test_receipt_refuses_mismatch_false_or_missing_teardown(self):
        raw = {"scope": "exact-private-xwayland-b-close", "sourceCommit": hosted.downloads.PRODUCT,
               "stoppedState": "unchanged", **dict.fromkeys(
                   ("bFileVerified", "ownedClientFrame", "panelBTitleShowing", "oneOrdinaryClose",
                    "panelClosed", "queueUnchanged", "ownedTeardown"), True)}
        pins = {"files": {"usr/bin/burrata": "b"*64}}
        custody = {"artifactId": hosted.ARTIFACT, "appImageSha256": "a"*64}
        def project(value, **changes):
            return hosted.project(value, custody, pins, "fixture.service",
                                  **({"terminal": True, "runtime_stage_absent": True} | changes))
        self.assertEqual(project(raw)["artifactId"], hosted.ARTIFACT)
        for changing in ({"panelClosed": False}, {"queueUnchanged": False}, {"stoppedState": "drift"},
                         {"sourceCommit": "f58"}, {"panelBTitleShowing": 1}, {"raw": "unexpected"}):
            with self.assertRaisesRegex(ValueError, "track-info-receipt"):
                project(raw | changing)
        with self.assertRaisesRegex(ValueError, "track-info-receipt"):
            project(raw, terminal=False)
        with self.assertRaisesRegex(ValueError, "track-info-receipt"):
            project(raw, runtime_stage_absent=False)

    def test_failure_projects_only_owned_allowlisted_panel_phase(self):
        labels = runpy.run_path(str(HERE / "runtime/f58_readiness_checkpoint.review.py"))["PHASES"]
        self.assertEqual(hosted.PANEL_FAILURE_PHASES, set(labels))
        raw = {"passed": False, "ownedUnitCollected": True, "ownedStageRemoved": False,
               "panelEvidence": {"panelBTitleShowing": None, "panelClosed": None},
               "bootstrapEvidence": {"bootstrapGate": "panel-actor"}, "stoppedState": "unavailable"}
        pins = {"files": {"usr/bin/burrata": "b"*64}}

        def project(changes, terminal=True, runtime_stage_absent=False):
            return hosted.project_failure(raw | changes, {}, pins, "fixture.service",
                                          terminal=terminal, runtime_stage_absent=runtime_stage_absent)

        for label in labels:
            with self.subTest(label=label):
                result = project({"lastPhase": label})
                self.assertEqual(result["lastPhase"], label)
                self.assertEqual(result["bootstrapGate"], "panel-actor")
                self.assertTrue(result["ownedUnitCollected"])
                self.assertFalse(result["runtimeStageRemoved"])
                self.assertFalse(result["packageStageRemoved"])
        for label in (None, 1, [], {}, "unreported", "private-app-bootstrap", "receipt-validation",
                      "track-info-selection\n", "track-info-selection-decoy"):
            with self.subTest(label=label):
                self.assertNotIn("lastPhase", project({"lastPhase": label}))
        valid = {"lastPhase": labels[0]}
        self.assertNotIn("lastPhase", project(valid, terminal=False))
        contradictory = project(valid, runtime_stage_absent=True)
        self.assertNotIn("lastPhase", contradictory)
        self.assertTrue(contradictory["runtimeStageRemoved"])
        self.assertNotIn("lastPhase", project(valid, runtime_stage_absent=None))
        for invalid in ({"ownedUnitCollected": False}, {"ownedUnitCollected": 1},
                        {"ownedStageRemoved": True}, {"passed": True}):
            self.assertNotIn("lastPhase", project(valid | invalid))

    def test_runtime_entry_refuses_unapproved_mode(self):
        result = subprocess.run(["bash", str(HERE / "private-runtime.sh")], env={},
                                capture_output=True, timeout=4)
        self.assertEqual(result.returncode, 2)


if __name__ == "__main__":
    unittest.main(verbosity=2)
