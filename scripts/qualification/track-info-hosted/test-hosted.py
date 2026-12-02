import ast
import json
from pathlib import Path
import os
import runpy
import subprocess
import sys
import unittest
from types import SimpleNamespace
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
        reason = valid | {"failureReason": "target-absent"}
        self.assertEqual(project(reason)["failureReason"], "target-absent")
        self.assertNotIn("failureReason", project(reason, terminal=False))
        self.assertNotIn("failureReason", project(reason, runtime_stage_absent=True))
        self.assertNotIn("failureReason", project(reason | {"lastPhase": "decoy"}))
        for malformed in (None, [], "target-absent\n", "secret exception"):
            self.assertNotIn("failureReason", project(valid | {"failureReason": malformed}))

        for invalid in ({"ownedUnitCollected": False}, {"ownedUnitCollected": 1},
                        {"ownedStageRemoved": True}, {"passed": True}):
            self.assertNotIn("lastPhase", project(valid | invalid))

    def test_actor_boundaries_report_distinct_phases(self):
        def load_function(file, name, scope):
            module = ast.parse((HERE / file).read_text())
            function = next(node for node in ast.walk(module)
                            if isinstance(node, ast.FunctionDef) and node.name == name)
            exec(compile(ast.Module(body=[function], type_ignores=[]), file, "exec"), scope)
            return scope[name]

        class InjectedFailure(RuntimeError):
            pass

        checkpoints = ("playback", "route-layout", "route-listener", "route-ack", "rows",
                  "a-menu", "a-info", "a-panel", "b-menu", "b-info", "b-activated",
                  "db-baseline", "private-focus", "focus-check", "x-window", "window-admission",
                  "pre-close-queue", "b-post-focus", "escape", "dismissal", "post-close-queue")
        for index, phase in enumerate((*checkpoints, None)):
            if phase in ("escape", "dismissal"):
                continue
            with self.subTest(phase=phase):
                markers = []

                def operation():
                    if markers[-1] == f"track-info-{phase}":
                        raise InjectedFailure

                def observe(*args, **kwargs):
                    markers.append("track-info-b-post-focus")
                    operation()
                    markers.extend(("track-info-escape", "track-info-dismissal"))
                    return {}

                class FocusOutput:
                    @property
                    def stdout(self):
                        operation()
                        return b'{"outcome":"owned-window-focused","xid":2}'

                names = SimpleNamespace(COLLECTION="fixture", ROW_A="a", ROW_B="b", INFO="info", Atspi=None)
                actor = SimpleNamespace(navigate_collection=lambda _: operation(), root=None, app_start=1,
                                        activate=lambda _: operation(), require_panel=lambda *a, **k: operation(),
                                        verify_root=lambda: None)
                scope = {"named": names, "record_track_phase": markers.append, "client": None,
                         "track_mcp": {"poll_layout": lambda *a: operation(), "renderer": None},
                         "APP_DATA": Path("/unused"), "track_route": {"open_collection": lambda *a: operation()},
                         "read_discovery": lambda _: operation() or (1, "control"),
                         "port": 1, "token": "read", "owned_listener": lambda *a: True,
                         "child": SimpleNamespace(pid=1), "STALE": (), "Path": Path,
                         "readiness": lambda **kwargs: operation() or {"ready": True},
                         "record_db_baseline": lambda *a: operation(),
                         "os": SimpleNamespace(environ={"BURRATA_PRIVATE_UNIT": "test"}),
                         "subprocess": SimpleNamespace(run=lambda *a, **k: operation() or FocusOutput(),
                                                       DEVNULL=None, PIPE=None),
                         "json": json, "unique_fields": dict, "SimpleNamespace": SimpleNamespace,
                         "x11": SimpleNamespace(pointer_target=lambda **kwargs: 1),
                         "replay_x_focus": lambda _: operation() or (2, 0),
                         "admit_window": lambda *a: operation(), "observe_and_close": observe,
                         "observer_pin": lambda: None}
                navigate = load_function("runtime/f58_readiness_driver.review.py", "navigate", scope)
                run = load_function("actor.py", "run_sequence", scope)
                if phase is None:
                    self.assertEqual(run(scope["child"], actor, operation, navigate), {})
                else:
                    with self.assertRaises(InjectedFailure):
                        run(scope["child"], actor, operation, navigate)
                self.assertEqual(markers, [f"track-info-{label}" for label in checkpoints[:index + 1]])

        for failure in ("escape", "dismissal"):
            with self.subTest(failure=failure):
                markers = []
                window = SimpleNamespace(xid=2)
                def press():
                    if failure == "escape":
                        raise InjectedFailure
                scope = {"window_key": "window", "row_key": "row", "captured": SimpleNamespace(rectangle=1),
                         "guard": lambda _: None, "owned": window, "check_frame": lambda *a: None,
                         "x11": SimpleNamespace(geometry=lambda _: 1),
                         "record_track_phase": markers.append, "press": press}
                guarded = load_function("runtime/exact_b_xwayland_observers.py", "guarded_close", scope)
                if failure == "escape":
                    with self.assertRaises(InjectedFailure):
                        guarded("window", "row")
                    self.assertEqual(markers, ["track-info-escape"])
                else:
                    self.assertTrue(guarded("window", "row"))
                    self.assertEqual(markers, ["track-info-escape", "track-info-dismissal"])

    def test_runtime_entry_refuses_unapproved_mode(self):
        result = subprocess.run(["bash", str(HERE / "private-runtime.sh")], env={},
                                capture_output=True, timeout=4)
        self.assertEqual(result.returncode, 2)


if __name__ == "__main__":
    unittest.main(verbosity=2)
