import copy
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("frontend_paired_receipts.py")
SPEC = importlib.util.spec_from_file_location("frontend_paired_receipts", SCRIPT)
RECEIPTS = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(RECEIPTS)


def completion(destination, start, duration):
    return {
        "status": "complete",
        "destination": destination,
        "navigationTimings": {
            "routeStartMs": start, "firstContentMs": start + duration, "settledMs": start + duration + 6,
        },
    }


def fixture():
    identity = {"fixtureSha256": "a" * 64, "environmentSha256": "b" * 64}
    artifacts = {
        role: {
            "sourceSha": character * 40, "runId": index,
            "debArtifactId": index * 10, "smokeArtifactId": index * 10 + 1,
            **{key: character * 64 for key in RECEIPTS.ARTIFACT_FIELDS if key != "sourceSha"},
        }
        for index, (role, character) in enumerate(zip(RECEIPTS.ROLES, "cd"), 1)
    }
    targets = {"library": "library", "playlist-forward": "playlist-fixture"}
    steps = [
        {"id": f"{route}-{temperature}", "route": route, "destination": destination, "temperature": temperature}
        for temperature in ("cold", "warm") for route, destination in targets.items()
    ]
    pairs = [{"id": f"p{index}", "first": RECEIPTS.ROLES[index % 2]} for index in range(3)]
    plan = {"version": 1, **identity, "artifacts": artifacts, "pairs": pairs, "routePlan": steps}

    def arm(role, faster):
        runs = []
        for index, pair in enumerate(pairs):
            startup = {"shell.interactive": 200 + index * 100 - faster}
            if role == "candidate":
                startup.update({
                    "hydration.preferencesRead.begin": 15,
                    "hydration.preferencesRead.end": 38,
                    "hydration.preferencesRead.ms": 23,
                    "webview.originAfterAutomationMs": -23,
                })
            attempts = [
                {"stepId": step["id"], "completion": completion(
                    step["destination"], 1000 + index * 500,
                    (100 if step["temperature"] == "cold" else 45) + index * 20 - faster,
                )}
                for step in steps
            ]
            runs.append({
                "pairId": pair["id"], "profileId": f"{role}-{pair['id']}",
                "launchPosition": 1 if pair["first"] == role else 2,
                "startupTimings": startup, "navigation": attempts,
            })
        return {"version": 1, "role": role, **identity, "artifact": copy.deepcopy(artifacts[role]), "runs": runs}

    return plan, arm("baseline", 0), arm("candidate", 10)


class FrontendPairedReceiptsTests(unittest.TestCase):
    def test_summarizes_route_durations_per_temperature_and_uses_matched_deltas(self):
        plan, baseline, candidate = fixture()
        candidate["runs"].reverse()
        report = RECEIPTS.compare(plan, baseline, candidate)
        self.assertEqual(report["launchPairs"], 3)
        library = report["navigation"]["library"]
        self.assertEqual(library["cold"]["metrics"]["firstContentMs"]["baseline"], {
            "samples": 3, "missing": 0, "medianMs": 120, "minMs": 100, "maxMs": 140,
        })
        self.assertEqual(library["warm"]["metrics"]["settledMs"]["candidate"]["medianMs"], 61)
        self.assertEqual(library["cold"]["metrics"]["firstContentMs"]["pairedDelta"]["medianMs"], -10)
        self.assertEqual(report["startup"]["shell.interactive"]["pairedDelta"]["medianMs"], -10)
        preference_read = report["startup"]["hydration.preferencesRead.ms"]
        self.assertEqual(preference_read["candidate"]["medianMs"], 23)
        self.assertEqual(preference_read["pairedDelta"], {"samples": 0, "missing": 3})

    def test_excludes_unmatched_or_invalid_navigation_and_tracks_unwarmed_attempts(self):
        plan, baseline, candidate = fixture()
        first, second, third = candidate["runs"]
        first["navigation"][0]["completion"]["destination"] = "incorrect"
        second["navigation"][0]["completion"].pop("navigationTimings")
        third["navigation"][0]["completion"]["navigationTimings"]["settledMs"] = True
        first["navigation"][3]["completion"] = None
        second["navigation"][3]["completion"] = {"status": "failed"}
        routes = RECEIPTS.compare(plan, baseline, candidate)["navigation"]
        self.assertEqual(routes["library"]["cold"]["candidateOutcomes"], {
            "wrongDestination": 1, "missingTimings": 1, "invalidTimings": 1,
        })
        self.assertEqual(routes["library"]["warm"]["candidateOutcomes"], {"unwarmed": 1, "valid": 2})
        self.assertEqual(routes["playlist-forward"]["warm"]["candidateOutcomes"], {
            "missingCompletion": 1, "incomplete": 1, "valid": 1,
        })
        metadata = routes["library"]["warm"]["metrics"]["firstContentMs"]["pairedDelta"]
        self.assertEqual(metadata["samples"], 2)
        self.assertEqual(metadata["missing"], 1)

    def test_paired_delta_uses_only_the_same_launch_and_route_step(self):
        plan, baseline, candidate = fixture()
        for index in (1, 2):
            baseline["runs"][index]["navigation"][0]["completion"] = None
        candidate["runs"][1]["navigation"][0]["completion"] = completion("library", 500, 20)
        candidate["runs"][2]["navigation"][0]["completion"] = completion("library", 700, 30)
        cold = RECEIPTS.compare(plan, baseline, candidate)["navigation"]["library"]["cold"]["metrics"]
        self.assertEqual(cold["firstContentMs"]["candidate"]["medianMs"], 30)
        self.assertEqual(cold["firstContentMs"]["pairedDelta"], {
            "samples": 1, "missing": 2, "medianMs": -10, "minMs": -10, "maxMs": -10,
        })

    def test_refuses_mismatched_identity_order_or_sample_set(self):
        mutations = [
            ("fixture or environment", lambda _, a, b: b.update(fixtureSha256="e" * 64)),
            ("fixture or environment", lambda _, a, b: b.update(environmentSha256="e" * 64)),
            ("artifact mismatch", lambda _, a, b: b["artifact"].update(executableSha256="e" * 64)),
            ("artifact mismatch", lambda _, a, b: b["artifact"].update(runId=123)),
            ("reused profile", lambda _, a, b: b["runs"][0].update(profileId=a["runs"][0]["profileId"])),
            ("launch position", lambda _, a, b: b["runs"][0].update(launchPosition=1)),
            ("launch order", lambda p, a, b: p["pairs"][1].update(first="baseline")),
            ("missing candidate launch", lambda _, a, b: b["runs"].pop()),
            ("route sequence", lambda _, a, b: b["runs"][0]["navigation"].reverse()),
            ("at least one warm step", lambda p, a, b: p["routePlan"].pop()),
            ("invalid route order", lambda p, a, b: p["routePlan"][0].update(temperature="warm")),
            ("inconsistent startup bounds", lambda _, a, b: b["runs"][0]["startupTimings"].update(
                {"hydration.preferencesRead.ms": 77}
            )),
        ]
        for expected, mutate in mutations:
            with self.subTest(expected=expected):
                inputs = fixture()
                mutate(*inputs)
                with self.assertRaisesRegex(ValueError, expected):
                    RECEIPTS.compare(*inputs)

    def test_startup_only_requires_explicit_empty_route_plan_and_attempts(self):
        plan, baseline, candidate = fixture()
        attempts = baseline["runs"][0]["navigation"]
        plan["routePlan"] = []
        for arm in (baseline, candidate):
            for run in arm["runs"]:
                run["navigation"] = []

        report = RECEIPTS.compare(plan, baseline, candidate)
        self.assertEqual(report["navigation"], {})
        self.assertEqual(report["startup"]["shell.interactive"]["pairedDelta"]["medianMs"], -10)
        self.assertEqual(report["startup"]["hydration.preferencesRead.ms"]["candidate"]["samples"], 3)

        baseline["runs"][0]["navigation"] = attempts
        with self.assertRaisesRegex(ValueError, "route sequence"):
            RECEIPTS.compare(plan, baseline, candidate)
        baseline["runs"][0]["navigation"] = []
        del plan["routePlan"]
        with self.assertRaisesRegex(ValueError, "routePlan must be list"):
            RECEIPTS.compare(plan, baseline, candidate)

    def test_cli_emits_offline_json_and_rejects_a_receipt_from_the_wrong_arm(self):
        with tempfile.TemporaryDirectory() as temporary:
            paths = [Path(temporary) / f"{index}.json" for index in range(3)]
            for path, data in zip(paths, fixture()):
                path.write_text(json.dumps(data))
            command = [sys.executable, "-B", str(SCRIPT), *map(str, paths)]
            result = subprocess.run(command, text=True, capture_output=True, check=True)
            self.assertEqual(json.loads(result.stdout)["launchPairs"], 3)

            paths[2].write_text(paths[1].read_text())
            result = subprocess.run(command, text=True, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, "")
            self.assertIn("wrong role", result.stderr)


if __name__ == "__main__":
    unittest.main()
