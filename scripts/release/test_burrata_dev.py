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

    @staticmethod
    def fake_artifact_github(write_download, run_id=12, sha=SHA):
        def github(*args, **_):
            if args == ("gh", "repo", "view", "--json", "nameWithOwner"):
                return json.dumps({"nameWithOwner": "owner/burrata"})
            if args == ("gh", "run", "view", "12", "--repo", "owner/burrata",
                        "--json", "databaseId,headSha"):
                return json.dumps({"databaseId": run_id, "headSha": sha})
            if args[:-1] != ("gh", "run", "download", "12", "--repo", "owner/burrata", "-D"):
                raise AssertionError(f"Unexpected fake GitHub call: {args}")
            write_download(Path(args[-1]))
            return ""
        return github

    def test_artifacts_without_publisher_checksums_keep_existing_inventory(self):
        def download(target):
            (target / "bundle.deb").write_bytes(b"test artifact")
            (target / "SHA256SUMS").write_text("original inventory")

        github = self.fake_artifact_github(download)
        with tempfile.TemporaryDirectory() as scratch, patch.object(DEV, "command", side_effect=github):
            root = Path(scratch)
            target = DEV.download_artifact(root, "12")
            self.assertEqual(target, root / ".cache" / "ci-artifacts" / f"{SHA[:12]}-12")
            self.assertEqual((target / "files" / "SHA256SUMS").read_text(), "original inventory")
            digest = hashlib.sha256(b"test artifact").hexdigest()
            self.assertIn(f"{digest}  files/bundle.deb\n", (target / "SHA256SUMS").read_text())
            self.assertEqual(json.loads((target / "artifact-provenance.json").read_text()), {
                "schemaVersion": 1, "repository": "owner/burrata", "runId": "12", "headSha": SHA,
                "publisherChecksums": "unavailable", "publisherManifests": [],
                "inventoryOnlyFileCount": 2,
            })
            with self.assertRaisesRegex(DEV.TaskError, "already exist"):
                DEV.download_artifact(root, "12")

    def test_publisher_manifest_matches_nested_installer_and_preserves_unlisted_files(self):
        payload = b"test artifact"
        digest = hashlib.sha256(payload).hexdigest()

        def download(target):
            bundle = target / "burrata-linux"
            (bundle / "installers").mkdir(parents=True)
            (bundle / "installers" / "bundle.AppImage").write_bytes(payload)
            (bundle / "SHA256SUMS.txt").write_bytes(f"{digest.upper()} *installers/bundle.AppImage\r\n".encode())
            (target / "other-evidence.json").write_text("{}")

        with tempfile.TemporaryDirectory() as scratch, patch.object(
            DEV, "command", side_effect=self.fake_artifact_github(download),
        ) as run:
            target = DEV.download_artifact(Path(scratch), "12")
            self.assertEqual(run.call_count, 3)
            data = json.loads((target / "artifact-provenance.json").read_text())
            self.assertEqual(data["headSha"], SHA)
            self.assertEqual(data["publisherChecksums"], "matched-listed-members")
            self.assertEqual(data["inventoryOnlyFileCount"], 2)
            self.assertEqual(data["publisherManifests"], [{
                "manifest": "files/burrata-linux/SHA256SUMS.txt",
                "matchedMembers": ["files/burrata-linux/installers/bundle.AppImage"],
            }])
            self.assertIn(f"{digest}  files/burrata-linux/installers/bundle.AppImage\n",
                          (target / "SHA256SUMS").read_text())

    def test_find_dot_manifests_match_extension_and_draft_members(self):
        def download(target):
            for artifact, member in (
                ("burrata-extensions", "burrata-chrome.zip"),
                ("draft-assets", "burrata.AppImage"),
            ):
                bundle = target / artifact
                bundle.mkdir()
                payload = artifact.encode()
                (bundle / member).write_bytes(payload)
                digest = hashlib.sha256(payload).hexdigest()
                (bundle / "SHA256SUMS.txt").write_text(f"{digest}  ./{member}\n")

        with tempfile.TemporaryDirectory() as scratch, patch.object(
            DEV, "command", side_effect=self.fake_artifact_github(download),
        ):
            target = DEV.download_artifact(Path(scratch), "12")
            data = json.loads((target / "artifact-provenance.json").read_text())
            self.assertEqual(data["publisherChecksums"], "matched-listed-members")
            self.assertEqual(data["publisherManifests"], [
                {"manifest": "files/burrata-extensions/SHA256SUMS.txt",
                 "matchedMembers": ["files/burrata-extensions/burrata-chrome.zip"]},
                {"manifest": "files/draft-assets/SHA256SUMS.txt",
                 "matchedMembers": ["files/draft-assets/burrata.AppImage"]},
            ])

    def test_bad_publisher_manifest_cleans_staging_and_never_promotes(self):
        digest = hashlib.sha256(b"test artifact").hexdigest()
        entry = f"{digest}  bundle.deb"
        dot_entry = f"{digest}  ./bundle.deb"
        cases = [
            ("0" * 64 + "  bundle.deb", "mismatch"),
            (f"{digest}  missing.deb", "missing member"),
            (f"{digest}  ../bundle.deb", "Unsafe path"),
            (f"{digest}  /bundle.deb", "Unsafe path"),
            (f"{digest}  C:\\bundle.deb", "Unsafe path"),
            (f"{entry}\n{entry}", "Duplicate"),
            (f"{entry}\n{dot_entry}", "Duplicate"),
            (f"{dot_entry}\n{entry}", "Duplicate"),
            (f"{dot_entry}\n{dot_entry}", "Duplicate"),
            (f"{digest}  ././bundle.deb", "Unsafe path"),
            (f"{digest}  ./../bundle.deb", "Unsafe path"),
            (f"{digest}  .//bundle.deb", "Unsafe path"),
            (f"{digest}  ./", "Unsafe path"),
            (f"{digest}  ", "Malformed"),
            (f"\\{digest}  ./bundle\\name.deb", "Malformed"),
            (f"{digest}  ./SHA256SUMS.txt", "self-referential"),
            (f"{digest}  SHA256SUMS.txt", "self-referential"),
            ("not a manifest", "Malformed"),
            ("", "empty"),
        ]
        for manifest, error in cases:
            def download(target):
                (target / "bundle.deb").write_bytes(b"test artifact")
                (target / "SHA256SUMS.txt").write_text(manifest + ("\n" if manifest else ""))

            with self.subTest(error=error), tempfile.TemporaryDirectory() as scratch, patch.object(
                DEV, "command", side_effect=self.fake_artifact_github(download),
            ):
                root = Path(scratch)
                with self.assertRaisesRegex(DEV.TaskError, error):
                    DEV.download_artifact(root, "12")
                self.assertEqual(list((root / ".cache" / "ci-artifacts").iterdir()), [])

    def test_artifact_provenance_rejects_wrong_run_or_invalid_sha_before_download(self):
        for run_id, sha, reason in ((13, SHA, "different artifact run ID"), (12, "bad-sha", "valid head SHA")):
            with self.subTest(reason=reason), tempfile.TemporaryDirectory() as scratch, patch.object(
                DEV, "command", side_effect=self.fake_artifact_github(
                    lambda _: self.fail("unexpected download"), run_id, sha,
                ),
            ) as run:
                with self.assertRaisesRegex(DEV.TaskError, reason):
                    DEV.download_artifact(Path(scratch), "12")
                self.assertEqual(run.call_count, 2)
                self.assertFalse((Path(scratch) / ".cache").exists())

    def test_check_uses_the_measured_cap_and_preserves_existing_rustflags(self):
        with patch.dict(os.environ, {"RUSTFLAGS": "preserved"}):
            argv, environment = DEV.check_invocation(Path("/tmp/worktree"), Path("/srv/burrata"), 6144)
        self.assertEqual(argv, [
            "systemd-run", "--user", "--scope", "-p", "MemoryMax=5120M",
            "-p", "MemoryHigh=4608M", "-p", "MemorySwapMax=1G", "choom", "-n", "1000",
            "--", "cargo", "check", "--manifest-path", "/tmp/worktree/src-tauri/Cargo.toml",
            "--tests", "--locked", "--color", "never",
        ])
        self.assertEqual(environment["CARGO_TARGET_DIR"], "/srv/burrata/src-tauri/target")
        self.assertEqual(environment["CARGO_BUILD_JOBS"], "1")
        self.assertEqual(environment["CARGO_INCREMENTAL"], "0")
        self.assertEqual(environment["CARGO_PROFILE_DEV_DEBUG"], "0")
        self.assertEqual(environment["TMPDIR"], "/srv/burrata/.cache/cargo-check-tmp")
        self.assertEqual(environment["RUSTFLAGS"], "preserved")
        capped, _ = DEV.check_invocation(Path("/tmp/worktree"), Path("/srv/burrata"), 15_000)
        self.assertIn("MemoryMax=7000M", capped)
        self.assertIn("MemoryHigh=6488M", capped)

    @unittest.skipUnless(sys.platform == "linux", "check uses Linux flock")
    def test_check_skips_when_resources_are_below_the_minimum(self):
        output = io.StringIO()
        with tempfile.TemporaryDirectory() as scratch, contextlib.redirect_stdout(output):
            root = Path(scratch)
            (root / "src-tauri").mkdir()
            (root / "src-tauri" / "Cargo.toml").touch()
            with patch.object(DEV, "available_memory_mib", return_value=6143), patch.object(DEV.subprocess, "Popen") as cargo:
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
            ), patch.object(DEV.subprocess, "Popen") as cargo, patch.object(DEV, "stop_check") as stop:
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
