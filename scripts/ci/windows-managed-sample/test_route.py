import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import route


class RouteTests(unittest.TestCase):
    def setUp(self):
        sha = "a" * 40
        self.env = dict(GITHUB_ACTIONS="true", GITHUB_REPOSITORY=route.REPO, GITHUB_REPOSITORY_ID="1418340341",
                        GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_RUN_ATTEMPT="1", GITHUB_JOB="test",
                        RUNNER_OS="Windows", RUNNER_ENVIRONMENT="github-hosted", MANAGED_SAMPLE="true",
                        GITHUB_REF=route.REF, GITHUB_WORKFLOW_REF=f"{route.REPO}/.github/workflows/ci.yml@{route.REF}",
                        GITHUB_SHA=sha, GITHUB_WORKFLOW_SHA=sha, MANAGED_SAMPLE_SHA=sha, GITHUB_RUN_ID="7")
        self.git = "\n".join((sha, route.PRODUCT, route.WORKFLOW, route.PREIMAGE))

    def test_exact_identity_and_rejection(self):
        self.assertEqual(route.identity(self.env, lambda *args: self.git)["run"], 7)
        for key in ("GITHUB_RUN_ATTEMPT", "GITHUB_WORKFLOW_SHA", "GITHUB_JOB",
                    "GITHUB_REF", "MANAGED_SAMPLE_SHA"):
            with self.assertRaises(ValueError):
                route.identity(self.env | {key: "wrong"}, lambda *args: self.git)
        with self.assertRaises(ValueError):
            route.identity(self.env, lambda *args: self.git.replace(route.PRODUCT, "b" * 40))

    def make_provisional(self, stage):
        binding = route.identity(self.env, lambda *args: self.git)
        value = dict(schema=route.SCHEMA, identity=binding, owner=route.inode(stage), suite="failed",
                     projection="unavailable", reverse="passed", restore="passed", samples=route.unavailable())
        return binding, value

    def test_seal_only_after_cleanup_and_source_restore(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            stage, fixture, source = (root / key for key in ("stage", "fixture", "src"))
            stage.mkdir()
            fixture.mkdir()
            source.write_bytes(b"original")
            binding, value = self.make_provisional(stage)
            route.record(stage / "provisional.json", value)
            with patch("route.SOURCE", source), patch("route.output", return_value=b"original"):
                with self.assertRaisesRegex(ValueError, "receipt-teardown"):
                    route.seal(fixture, stage, binding, "failure")
                fixture.rmdir()
                route.seal(fixture, stage, binding, "failure")
                receipt = json.loads((stage / "receipt.json").read_bytes())
                self.assertEqual(receipt["stockDecode"], "failure")
                self.assertNotIn("owner", receipt)
                self.assertIs(receipt["fixtureRemoved"], True)

    def test_changed_owner_binding_and_extra_fields_refuse(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            stage = root / "stage"
            stage.mkdir()
            binding, value = self.make_provisional(stage)
            for change in ({"owner": [0, 0]}, {"identity": {"run": 9}}, {"raw_output": "forbidden"}):
                receipt = stage / "provisional.json"
                route.record(receipt, value | change)
                with self.assertRaises(ValueError):
                    route.seal(root / "fixture", stage, binding, "success")
                receipt.unlink()
            self.assertFalse((stage / "receipt.json").exists())

    def test_stock_no_filter_no_warmup(self):
        self.assertEqual(route.CARGO, ("cargo", "test", "--workspace", "--locked", "--color", "never"))


if __name__ == "__main__":
    unittest.main()
