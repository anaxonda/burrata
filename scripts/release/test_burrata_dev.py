"""Offline checks of the GitHub and artifact task wrapper."""

import contextlib
import hashlib
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).resolve().parents[1] / "burrata-dev"
SPEC = spec_from_loader("burrata_dev", SourceFileLoader("burrata_dev", str(SCRIPT)))
DEV = module_from_spec(SPEC)
SPEC.loader.exec_module(DEV)
SHA = "a" * 40


class BurrataDevTests(unittest.TestCase):
    def test_resolve_exact_remote_ref(self):
        with patch.object(DEV, "command", side_effect=["topic", f"{SHA}\trefs/heads/topic\n"]) as run:
            self.assertEqual(DEV.published_branch_sha(Path("."), "topic"), SHA)
        self.assertEqual(run.call_args.args, ("git", "ls-remote", "--exit-code", "origin", "refs/heads/topic"))

    def test_dispatch_verifies_returned_run(self):
        response = {"databaseId": 12, "headSha": SHA, "url": "https://github.com/u/r/actions/runs/12"}
        with patch.object(DEV, "published_branch_sha", return_value=SHA), \
                patch.object(DEV, "dispatched_runs", return_value=[]), \
                patch.object(DEV, "command", side_effect=[response["url"], json.dumps(response)]) as run:
            self.assertEqual(DEV.dispatch_ci(Path("."), "topic", "needle", ["src/a.test.ts"]), response)
        self.assertEqual(run.call_args_list[0].args,
                         ("gh", "workflow", "run", "ci.yml", "--ref", "topic",
                          "-f", "test_filter=needle", "-f", "vitest_files=src/a.test.ts"))

    def test_dispatch_rejects_ref_movement(self):
        response = {"databaseId": 12, "headSha": "b" * 40, "url": "https://github.com/u/r/actions/runs/12"}
        with patch.object(DEV, "published_branch_sha", return_value=SHA), \
                patch.object(DEV, "dispatched_runs", return_value=[]), \
                patch.object(DEV, "command", side_effect=[response["url"], json.dumps(response)]):
            with self.assertRaisesRegex(DEV.TaskError, "expected"):
                DEV.dispatch_ci(Path("."), "topic")

    def test_dispatch_legacy_cli_ignores_old_runs(self):
        old = {"databaseId": 11, "headSha": SHA}
        new = {"databaseId": 12, "headSha": SHA}
        with patch.object(DEV, "published_branch_sha", return_value=SHA), \
                patch.object(DEV, "dispatched_runs", side_effect=[[old], [old, new]]), \
                patch.object(DEV, "command", return_value="") as run:
            self.assertEqual(DEV.dispatch_ci(Path("."), "topic", full=True), new)
        self.assertEqual(run.call_args.args[-2:], ("-f", "full_matrix=true"))

    def test_watch_reports_panics_and_compile_errors(self):
        log = (
            "Checks\tTest\t2026-12-01T10:00:00Z thread 'fixture' panicked at src/lib.rs:5:\n"
            "Checks\tTest\t2026-12-01T10:00:00Z assertion failed: good\n"
            "Checks\tTest\t2026-12-01T10:00:00Z\n"
            "Checks\tTest\t2026-12-01T10:00:00Z error[E0425]: name is missing\n"
        )
        status = json.dumps({"status": "completed", "conclusion": "failure", "url": "run-url"})
        output = io.StringIO()
        with patch.object(DEV, "command", side_effect=[DEV.TaskError("failed"), status, log]), \
                contextlib.redirect_stdout(output):
            self.assertEqual(DEV.watch_ci(Path("."), "12"), 1)
        self.assertIn("panicked at src/lib.rs:5", output.getvalue())
        self.assertIn("error[E0425]", output.getvalue())

    def test_artifacts_get_checksums_and_keep_original_manifest(self):
        def github(*args, **_):
            if args[2] == "view":
                return json.dumps({"headSha": SHA})
            target = Path(args[-1])
            (target / "bundle.deb").write_bytes(b"test artifact")
            (target / "SHA256SUMS").write_text("original manifest")
            return ""

        with tempfile.TemporaryDirectory() as scratch, patch.object(DEV, "command", side_effect=github):
            root = Path(scratch)
            target = DEV.download_artifact(root, "12")
            self.assertEqual(target, root / ".cache" / "ci-artifacts" / f"{SHA[:12]}-12")
            self.assertEqual((target / "files" / "SHA256SUMS").read_text(), "original manifest")
            digest = hashlib.sha256(b"test artifact").hexdigest()
            self.assertIn(f"{digest}  files/bundle.deb\n", (target / "SHA256SUMS").read_text())
            with self.assertRaisesRegex(DEV.TaskError, "already exist"):
                DEV.download_artifact(root, "12")

    def test_check_is_an_explicit_stub(self):
        with contextlib.redirect_stderr(io.StringIO()) as output, patch.object(DEV, "command") as command:
            self.assertEqual(DEV.main(["check"]), 2)
            command.assert_not_called()
        self.assertIn("resource limits", output.getvalue())


if __name__ == "__main__":
    unittest.main()
