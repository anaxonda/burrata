"""Offline checks of the GitHub and artifact task wrapper."""

import contextlib
import hashlib
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import io
import json
import os
import sys
from pathlib import Path
import tempfile
from types import SimpleNamespace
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

    def test_check_uses_the_measured_cap_and_preserves_existing_rustflags(self):
        with patch.dict(os.environ, {"RUSTFLAGS": "preserved"}):
            argv, environment = DEV.check_invocation(Path("/tmp/worktree"), Path("/srv/burrata"), 6144)
        self.assertEqual(argv, [
            "systemd-run", "--user", "--scope", "-p", "MemoryMax=5120M",
            "-p", "MemoryHigh=4608M", "-p", "MemorySwapMax=1G", "choom", "-n", "1000",
            "--", "cargo", "check", "--manifest-path", "/tmp/worktree/src-tauri/Cargo.toml",
            "--all-targets", "--locked", "--color", "never",
        ])
        self.assertEqual(environment["CARGO_TARGET_DIR"], "/srv/burrata/.cache/check-target/worktree")
        self.assertEqual(environment["CARGO_BUILD_JOBS"], "1")
        self.assertEqual(environment["CARGO_INCREMENTAL"], "0")
        self.assertEqual(environment["CARGO_PROFILE_DEV_DEBUG"], "0")
        self.assertEqual(environment["TMPDIR"], "/srv/burrata/.cache/cargo-check-tmp")
        self.assertEqual(environment["RUSTFLAGS"], "preserved")
        capped, _ = DEV.check_invocation(Path("/tmp/worktree"), Path("/srv/burrata"), 15_000)
        self.assertIn("MemoryMax=7000M", capped)
        self.assertIn("MemoryHigh=6488M", capped)

    @unittest.skipUnless(sys.platform == "linux", "check uses Linux flock")
    def test_check_target_is_per_worktree_and_pruned(self):
        with tempfile.TemporaryDirectory() as directory:
            repo = Path(directory)
            base = repo / ".cache" / "check-target"
            for name in ("alive", "gone", "mine"):
                (base / name).mkdir(parents=True)
                (base / name / "f").write_text("x")
            (base / "stray-file").write_text("x")
            self.assertEqual(DEV.check_target_dir(Path("/w/mine"), repo), base / "mine")
            self.assertEqual(DEV.prune_check_targets(repo, "mine", None), [])
            self.assertEqual(DEV.prune_check_targets(repo, "mine", {"alive"}), ["gone"])
            self.assertEqual(sorted(p.name for p in base.iterdir()), ["alive", "mine", "stray-file"])

    def test_check_skips_when_resources_are_below_the_minimum(self):
        output = io.StringIO()
        with tempfile.TemporaryDirectory() as scratch, contextlib.redirect_stdout(output):
            root = Path(scratch)
            (root / "src-tauri").mkdir()
            (root / "src-tauri" / "Cargo.toml").touch()
            with patch.object(DEV, "available_memory_mib", return_value=6143), patch.object(DEV, "RESOURCE_WAIT_SECONDS", 0), patch.object(DEV.subprocess, "Popen") as cargo:
                self.assertEqual(DEV.run_cargo_check(root, root), 3)
                cargo.assert_not_called()
        self.assertIn("insufficient resources, use the CI test_filter dispatch", output.getvalue())

    @unittest.skipUnless(sys.platform == "linux", "check uses Linux flock")
    def test_check_lock_timeout_and_watchdog(self):
        output = io.StringIO()
        with tempfile.TemporaryDirectory() as scratch, contextlib.redirect_stdout(output):
            root = Path(scratch)
            lockfile = root / "lock"
            with lockfile.open("a+b") as held, lockfile.open("a+b") as waiting:
                DEV.acquire_check_lock(held, 0)
                with self.assertRaisesRegex(DEV.TaskError, "waiting for the machine-wide"):
                    DEV.acquire_check_lock(waiting, 0)
            (root / "src-tauri").mkdir()
            (root / "src-tauri" / "Cargo.toml").touch()
            (root / "src-tauri" / "resources").mkdir()
            with patch.object(DEV, "available_memory_mib", return_value=6144), patch.object(
                DEV.shutil, "disk_usage", side_effect=[SimpleNamespace(free=3 * DEV.GIB), SimpleNamespace(free=2 * DEV.GIB - 1)]
            ), patch.object(DEV.subprocess, "Popen") as cargo, patch.object(DEV, "stop_check") as stop, patch.object(DEV, "live_worktree_names", return_value=None):
                cargo.return_value.poll.return_value = None
                self.assertEqual(DEV.run_cargo_check(root, root), 3)
                stop.assert_called_once_with(cargo.return_value)
        self.assertIn("disk watchdog below 2 GiB", output.getvalue())

    def test_check_prints_only_errors_and_locations(self):
        log = """    Checking burrata
warning: ignored
   --> src/lib.rs:10:1
error[E0425]: missing value
   --> src/lib.rs:20:3
    = help: insert it

warning: unrelated
error: could not compile burrata
"""
        self.assertEqual(list(DEV.cargo_error_blocks(log.splitlines(True))), [
            "error[E0425]: missing value\n   --> src/lib.rs:20:3\n    = help: insert it",
            "error: could not compile burrata",
        ])

    def test_check_keeps_build_stderr_and_hides_environment_directives(self):
        log = """error: failed to run custom build command for burrata

Caused by:
  process exited with status 101
  --- stdout
  cargo:rustc-env=SECRET=hidden
  --- stderr
  thread 'main' panicked at build.rs:468:6:
  Tauri build configuration failed: resource is missing
"""
        # Cargo indents build-script sections in its rendered error block.
        self.assertEqual(list(DEV.cargo_error_blocks(log.splitlines(True))), [
            "error: failed to run custom build command for burrata\n\nCaused by:\n"
            "  process exited with status 101\n  --- stderr\n"
            "  thread 'main' panicked at build.rs:468:6:\n"
            "  Tauri build configuration failed: resource is missing"
        ])


if __name__ == "__main__":
    unittest.main()
