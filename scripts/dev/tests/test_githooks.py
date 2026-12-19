"""The tracked .githooks/pre-push gate: skip escape, base selection, deletions, tags, failure propagation."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
HOOK = REPO / ".githooks" / "pre-push"
ZERO = "0" * 40


def git(cwd, *args):
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True, text=True).stdout.strip()


class PrePushHook(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        git(self.root, "init", "-q")
        git(self.root, "config", "user.email", "t@example.invalid")
        git(self.root, "config", "user.name", "t")
        (self.root / "scripts/dev").mkdir(parents=True)
        self.log = self.root / "args.log"
        stub = self.root / "scripts/dev/prepush-check"
        stub.write_text(f'import sys\nopen({str(self.log)!r}, "a").write(" ".join(sys.argv[1:]) + "\\n")\n'
                        f'sys.exit(int(open({str(self.root / "rc")!r}).read()))\n')
        (self.root / "rc").write_text("0")
        git(self.root, "add", "-A")
        git(self.root, "commit", "-qm", "init")
        self.head = git(self.root, "rev-parse", "HEAD")

    def tearDown(self):
        self.tmp.cleanup()

    def run_hook(self, lines="", env=None):
        e = {k: v for k, v in os.environ.items() if k != "BURRATA_SKIP_PREPUSH"}
        e.update(env or {})
        return subprocess.run([str(HOOK), "origin", "url"], cwd=self.root, input=lines, text=True,
                              capture_output=True, env=e)

    def calls(self):
        return self.log.read_text().splitlines() if self.log.exists() else []

    def test_is_executable_and_tracked_hook_exists(self):
        self.assertTrue(os.access(HOOK, os.X_OK))

    def test_new_branch_runs_hook_profile_without_base(self):
        r = self.run_hook(f"refs/heads/x {self.head} refs/heads/x {ZERO}\n")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.calls(), ["--hook"])

    def test_existing_remote_sha_becomes_base(self):
        r = self.run_hook(f"refs/heads/x {self.head} refs/heads/x {self.head}\n")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.calls(), [f"--hook --base {self.head}"])

    def test_failure_blocks_the_push(self):
        (self.root / "rc").write_text("1")
        r = self.run_hook(f"refs/heads/x {self.head} refs/heads/x {ZERO}\n")
        self.assertEqual(r.returncode, 1)

    def test_deletions_and_tags_are_not_checked(self):
        r = self.run_hook(f"(delete) {ZERO} refs/heads/x {self.head}\nrefs/tags/v1 {self.head} refs/tags/v1 {ZERO}\n")
        self.assertEqual(r.returncode, 0)
        self.assertEqual(self.calls(), [])

    def test_skip_env_warns_and_skips(self):
        (self.root / "rc").write_text("1")
        r = self.run_hook(f"refs/heads/x {self.head} refs/heads/x {ZERO}\n", {"BURRATA_SKIP_PREPUSH": "1"})
        self.assertEqual(r.returncode, 0)
        self.assertIn("SKIPPED", r.stderr)
        self.assertEqual(self.calls(), [])


if __name__ == "__main__":
    unittest.main()
