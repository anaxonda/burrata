"""install-local and fetch-installer tests: fake AppImages and stubbed burrata-cli/pkill; never touches the real app."""
import hashlib
import importlib.machinery
import importlib.util
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

DEV = Path(__file__).resolve().parents[1]
INSTALL = DEV / "install-local"
FETCH = DEV / "fetch-installer"


def load(path, name):
    loader = importlib.machinery.SourceFileLoader(name, str(path))
    spec = importlib.util.spec_from_loader(name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


SLEEP = "trap 'kill $!; exit 0' TERM; sleep 300 & wait"


class InstallLocal(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.opt = self.root / "opt"
        self.opt.mkdir()
        self.bin = self.root / "bin" / "burrata"
        self.bin.parent.mkdir()
        self.old = self.opt / "Burrata_0.1.66_amd64-00000000.AppImage"
        self.write_image(self.old, SLEEP)
        self.bin.symlink_to(self.old)
        self.cli_state = self.root / "cli-sequence"
        self.cli_calls = self.root / "cli-calls"
        self.cli = self.root / "fake-cli"
        self.cli.write_text(f"""#!/bin/sh
echo x >> {self.cli_calls}
n=$(wc -l < {self.cli_calls})
line=$(sed -n "${{n}}p" {self.cli_state})
[ -z "$line" ] && line=$(tail -n 1 {self.cli_state})
case "$line" in
  fail) exit 1;;
  garbage) echo "not json"; exit 0;;
  hang) sleep 30;;
esac
echo "{{\\"running\\": true, \\"status\\": \\"$line\\"}}"
""")
        self.cli.chmod(0o755)
        self.env = {**os.environ, "BURRATA_CLI": str(self.cli), "BURRATA_ALLOW_LOCAL_MARKER": "1",
                    "BURRATA_INSTALL_BIN": str(self.bin), "BURRATA_INSTALL_OPT": str(self.opt),
                    "BURRATA_POLL_SECONDS": "0.2", "BURRATA_CONFIRM_SECONDS": "1",
                    "BURRATA_STOP_WAIT_SECONDS": "3", "BURRATA_CLI_TIMEOUT_SECONDS": "1"}
        self.cli_state.write_text("paused\n")
        self.launch(self.bin)  # the "running app"

    def tearDown(self):
        subprocess.run(["pkill", "-9", "-f", self.tmp.name], capture_output=True)
        self.tmp.cleanup()

    def launch(self, path, env=None):
        subprocess.run(["setsid", "-f", str(path)], check=True, env=env or self.env)
        time.sleep(0.3)

    def write_image(self, path, body):
        path.write_text(f"#!/bin/sh\n{body}\n")
        path.chmod(0o755)

    def verified(self, name="Burrata_0.1.67_amd64.AppImage", body=SLEEP, commit="a" * 40, source="ci"):
        directory = self.root / "dl"
        directory.mkdir(exist_ok=True)
        image = directory / name
        self.write_image(image, body)
        marker = {"sha256": sha(image), "commit": commit, "file": name, "size": image.stat().st_size, "source": source}
        Path(str(image) + ".verified").write_text(json.dumps(marker))
        return image

    def run_install(self, *args, timeout=60):
        return subprocess.run([sys.executable, str(INSTALL), *args], env=self.env, capture_output=True, text=True, timeout=timeout)

    def alive(self, path):
        """The launcher runs and currently points at `path`."""
        return subprocess.run(["pgrep", "-f", str(self.bin)], capture_output=True).returncode == 0 and \
            Path(os.readlink(self.bin)) == Path(path)

    def test_refuses_unverified(self):
        image = self.verified()
        Path(str(image) + ".verified").unlink()
        r = self.run_install(str(image), "--now")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("verified", r.stderr)
        self.assertEqual(os.readlink(self.bin), str(self.old))
        self.assertTrue(self.alive(self.old))

    def test_refuses_tampered_file(self):
        image = self.verified()
        image.write_text("#!/bin/sh\nexit 0\n")
        r = self.run_install(str(image), "--now")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("SHA256", r.stderr)
        self.assertEqual(os.readlink(self.bin), str(self.old))

    def test_refuses_marker_without_ci_provenance(self):
        image = self.verified(source="local-checksum")
        del self.env["BURRATA_ALLOW_LOCAL_MARKER"]
        r = self.run_install(str(image), "--now")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("provenance", r.stderr)
        self.assertEqual(os.readlink(self.bin), str(self.old))

    def test_installs_swaps_symlink_and_confirms(self):
        image = self.verified()
        r = self.run_install(str(image), "--now")
        self.assertEqual(r.returncode, 0, r.stderr)
        dest = self.opt / "Burrata_0.1.67_amd64-aaaaaaaa.AppImage"
        self.assertEqual(os.readlink(self.bin), str(dest))
        self.assertTrue(self.alive(dest))
        self.assertEqual(sha(dest), sha(image))
        self.assertEqual([p.name for p in self.opt.glob(".part-*")], [])

    def test_rolls_back_when_new_version_does_not_stay_up(self):
        image = self.verified(body="exit 1")
        r = self.run_install(str(image), "--now")
        self.assertEqual(r.returncode, 5, r.stderr)
        self.assertIn("rolling back", r.stderr)
        self.assertEqual(os.readlink(self.bin), str(self.old))
        time.sleep(0.5)
        self.assertTrue(self.alive(self.old))

    def test_hanging_cli_during_confirmation_still_rolls_back(self):
        image = self.verified()
        self.cli_state.write_text("paused\nhang\n")  # first call (the confirmation) hangs
        calls = len(self.cli_calls.read_text().split()) if self.cli_calls.exists() else 0
        self.cli_state.write_text("hang\n")
        r = self.run_install(str(image), "--now", timeout=40)
        self.assertEqual(r.returncode, 5, r.stderr)
        self.assertIn("timed out", r.stderr)
        self.assertEqual(os.readlink(self.bin), str(self.old))
        time.sleep(0.5)
        self.assertTrue(self.alive(self.old))

    def test_waits_while_playing(self):
        image = self.verified()
        self.cli_state.write_text("playing\nbuffering\npaused\npaused\npaused\npaused\n")
        r = self.run_install(str(image))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("waiting", r.stderr)
        self.assertIn("safe check 2/2", r.stderr)

    def stuck_for(self, sequence, seconds=3):
        """Run install without --now against a status that never becomes safe; it must change nothing."""
        image = self.verified()
        self.cli_state.write_text(sequence)
        proc = subprocess.Popen([sys.executable, str(INSTALL), str(image)], env=self.env, stderr=subprocess.PIPE, text=True)
        time.sleep(seconds)
        self.assertIsNone(proc.poll(), "install must keep waiting, not proceed")
        proc.kill()
        err = proc.communicate()[1]
        self.assertEqual(os.readlink(self.bin), str(self.old))
        self.assertTrue(self.alive(self.old))
        return err

    def test_unreachable_cli_is_not_idle(self):
        self.assertIn("exit 1", self.stuck_for("fail\n"))

    def test_invalid_json_is_not_idle(self):
        self.assertIn("invalid JSON", self.stuck_for("garbage\n"))

    def test_hung_cli_is_not_idle(self):
        self.assertIn("timed out", self.stuck_for("hang\n"))

    def test_resolving_and_unknown_are_not_idle(self):
        self.assertIn("not a safe status", self.stuck_for("resolving\n"))

    def test_playback_resuming_during_wait_aborts_before_stopping(self):
        image = self.verified()
        self.cli_state.write_text("paused\npaused\nplaying\n")  # two safe checks, then the pre-stop recheck
        r = self.run_install(str(image))
        self.assertEqual(r.returncode, 6, r.stderr)
        self.assertEqual(os.readlink(self.bin), str(self.old))
        self.assertTrue(self.alive(self.old))

    def test_regular_launcher_is_refused(self):
        image = self.verified()
        self.bin.unlink()
        self.bin.write_text("#!/bin/sh\necho user script\n")
        r = self.run_install(str(image), "--now")
        self.assertEqual(r.returncode, 8, r.stderr)
        self.assertEqual(self.bin.read_text(), "#!/bin/sh\necho user script\n")
        self.assertFalse(self.bin.is_symlink())

    def test_stale_temp_names_and_symlink_collisions_are_harmless(self):
        image = self.verified()
        victim = self.root / "victim.txt"
        victim.write_text("precious")
        (self.opt / "Burrata_0.1.67_amd64-aaaaaaaa.AppImage.part").symlink_to(victim)
        (self.opt / ".part-1.AppImage").symlink_to(victim)
        (self.bin.parent / "burrata.new").symlink_to(victim)
        r = self.run_install(str(image), "--now")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(victim.read_text(), "precious")
        self.assertTrue((self.bin.parent / "burrata.new").is_symlink())  # foreign file left alone

    def test_same_version_different_bytes_never_overwrites_the_old_image(self):
        image = self.verified()
        existing = self.opt / "Burrata_0.1.67_amd64-aaaaaaaa.AppImage"
        self.write_image(existing, "echo older build; exit 1")  # what the launcher points at right now
        self.bin.unlink()
        self.bin.symlink_to(existing)
        subprocess.run(["pkill", "-f", str(self.bin)])
        time.sleep(0.3)
        before = existing.read_bytes()
        self.launch(self.bin)
        r = self.run_install(str(image), "--now")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(existing.read_bytes(), before)
        new = os.readlink(self.bin)
        self.assertNotEqual(new, str(existing))
        self.assertIn(sha(image)[:8], new)

    def test_other_profile_instance_is_not_stopped(self):
        other_home = self.root / "otherhome"
        other_home.mkdir()
        other_env = {**self.env, "HOME": str(other_home)}
        self.launch(self.bin, other_env)
        image = self.verified()
        r = self.run_install(str(image), "--now")
        self.assertEqual(r.returncode, 0, r.stderr)
        survivors = []
        for pid in subprocess.run(["pgrep", "-f", str(self.bin)], capture_output=True, text=True).stdout.split():
            env = Path(f"/proc/{pid}/environ").read_bytes()
            if f"HOME={other_home}".encode() in env:
                survivors.append(pid)
        self.assertEqual(len(survivors), 1, "the other profile's instance must be left running")

    def test_survivor_blocks_install_without_changes(self):
        subprocess.run(["pkill", "-f", str(self.bin)])
        time.sleep(0.3)
        self.write_image(self.old, "trap '' TERM; while true; do sleep 1; done")  # ignores SIGTERM
        self.launch(self.bin)
        image = self.verified()
        r = self.run_install(str(image), "--now")
        self.assertEqual(r.returncode, 4, r.stderr)
        self.assertEqual(os.readlink(self.bin), str(self.old))

    def test_second_installer_is_refused_while_one_runs(self):
        image = self.verified()
        lock = open(self.opt / ".install.lock", "a+")
        import fcntl
        fcntl.flock(lock, fcntl.LOCK_EX)
        r = self.run_install(str(image), "--now")
        self.assertEqual(r.returncode, 9, r.stderr)
        lock.close()


class FetchVerify(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.dir = self.root / "src"
        self.dir.mkdir()
        self.head = subprocess.run(["git", "rev-parse", "HEAD"], capture_output=True, text=True, cwd=DEV).stdout.strip()
        self.fixture = self.root / "fixture"
        self.fixture.mkdir()
        self.gh = self.root / "fake-gh"
        self.gh.write_text(f"""#!/usr/bin/env python3
import json, shutil, sys
from pathlib import Path
fx = Path("{self.fixture}")
args = sys.argv[1:]
if args[:2] == ["run", "view"] or args[:2] == ["run", "list"]:
    run = json.loads((fx / "run.json").read_text())
    print(json.dumps(run if args[1] == "view" else [run]))
elif args[:2] == ["run", "download"]:
    if (fx / "download-fails").exists():
        sys.exit(1)
    dest = Path(args[args.index("-D") + 1])
    for f in (fx / "artifact").iterdir():
        shutil.copy(f, dest / f.name)
    (fx / "download-dest").write_text(str(dest))
""")
        self.gh.chmod(0o755)
        self.out = self.root / "installers"
        self.env = {**os.environ, "BURRATA_GH": str(self.gh), "BURRATA_REPO": "owner/burrata"}
        self.set_run()
        self.artifact()

    def tearDown(self):
        self.tmp.cleanup()

    def set_run(self, **over):
        run = {"databaseId": 123456789, "headSha": self.head, "conclusion": "success", "status": "completed",
               "workflowName": "CI", "event": "push", "url": "https://github.com/owner/burrata/actions/runs/123456789"}
        run.update(over)
        (self.fixture / "run.json").write_text(json.dumps(run))

    def artifact(self, content=b"appimage-bytes", tamper=False):
        art = self.fixture / "artifact"
        art.mkdir(exist_ok=True)
        (art / "Burrata_0.1.67_amd64.AppImage").write_bytes(content)
        (art / "Burrata_0.1.67_amd64.deb").write_bytes(b"deb")
        (art / "SHA256SUMS.txt").write_text("".join(
            f"{hashlib.sha256((art / n).read_bytes()).hexdigest()}  {n}\n"
            for n in ("Burrata_0.1.67_amd64.AppImage", "Burrata_0.1.67_amd64.deb")))
        if tamper:
            (art / "Burrata_0.1.67_amd64.AppImage").write_bytes(content[:4])

    def fetch(self, ref=None):
        return subprocess.run([sys.executable, str(FETCH), ref or self.head, "--dir", str(self.out)],
                              env=self.env, capture_output=True, text=True)

    def test_good_fetch_publishes_verified_dir_with_ci_marker(self):
        r = self.fetch()
        self.assertEqual(r.returncode, 0, r.stderr)
        image = Path(r.stdout.strip())
        self.assertEqual(image.parent.name, f"{self.head[:12]}-123456789")
        marker = json.loads(Path(str(image) + ".verified").read_text())
        self.assertEqual(marker["source"], "ci")
        self.assertEqual(marker["run_id"], "123456789")
        self.assertEqual(marker["sha256"], sha(image))
        self.assertEqual([p.name for p in self.out.glob(".fetch-*")], [])

    def test_scratch_destination_refused_before_download(self):
        self.out.symlink_to("/tmp/claude-fixture/cache")
        r = self.fetch()
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("scratch", r.stderr)
        self.assertFalse((self.fixture / "download-dest").exists())

    def test_empty_image_even_with_matching_digest(self):
        self.artifact(content=b"")
        self.assertIn("empty file", self.fetch().stderr)
        self.assertEqual(list(self.out.iterdir()), [])

    def test_ci_sizes_checked_even_with_valid_hashes(self):
        art = self.fixture / "artifact"
        sizes = art / "SIZES.txt"
        for delta in (1, 0):
            self.artifact()
            sizes.write_text("".join(f"{p.stat().st_size + delta}  {p.name}\n"
                                     for p in art.glob("Burrata_*")))
            with (art / "SHA256SUMS.txt").open("a") as sums:
                sums.write(f"{sha(sizes)}  SIZES.txt\n")
            result = self.fetch()
            if delta:
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("size MISMATCH", result.stderr)
                self.assertEqual(list(self.out.iterdir()), [])
            else:
                self.assertEqual(result.returncode, 0, result.stderr)

    def test_numeric_run_id_is_validated_too(self):
        for over, text in (({"conclusion": "failure"}, "not a successful"),
                           ({"status": "in_progress", "conclusion": ""}, "not a successful"),
                           ({"workflowName": "Release"}, "workflow"),
                           ({"event": "pull_request"}, "triggered by"),
                           ({"url": "https://github.com/evil/other/actions/runs/123456789"}, "does not belong"),
                           ({"headSha": "f" * 40}, "not in the local repository")):
            self.set_run(**over)
            r = self.fetch("123456789")
            self.assertNotEqual(r.returncode, 0, over)
            self.assertIn(text, r.stderr, over)
            self.assertFalse(self.out.exists() and list(self.out.iterdir()), over)

    def test_requested_sha_must_match_run_head(self):
        self.set_run(headSha=self.head)
        r = self.fetch("abcdef012345")
        self.assertNotEqual(r.returncode, 0)

    def test_truncated_download_fails_loudly_and_publishes_nothing(self):
        self.artifact(tamper=True)
        r = self.fetch()
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("MISMATCH", r.stderr)
        self.assertEqual(list(self.out.iterdir()), [])

    def test_retry_keeps_previous_fetch_and_unowned_files(self):
        r = self.fetch()
        first = Path(r.stdout.strip()).parent
        (first / "user-notes.txt").write_text("keep me")
        r2 = self.fetch()
        self.assertEqual(r2.returncode, 0, r2.stderr)
        aside = [p for p in self.out.iterdir() if ".old-" in p.name]
        self.assertEqual(len(aside), 1)
        self.assertEqual((aside[0] / "user-notes.txt").read_text(), "keep me")

    def test_failed_retry_preserves_previous_fetch(self):
        first = Path(self.fetch().stdout.strip())
        (self.fixture / "download-fails").write_text("")
        r = self.fetch()
        self.assertNotEqual(r.returncode, 0)
        self.assertTrue(first.is_file() and Path(str(first) + ".verified").is_file())
        self.assertEqual([p.name for p in self.out.glob(".fetch-*")], [])

    def test_download_goes_to_a_fresh_private_dir(self):
        self.fetch()
        dest = Path((self.fixture / "download-dest").read_text())
        self.assertTrue(dest.name.startswith(".fetch-"))
        self.assertEqual(dest.parent, self.out)

    def test_local_verify_only_marker_is_not_ci(self):
        d = self.root / "local"
        shutil.copytree(self.fixture / "artifact", d)
        r = subprocess.run([sys.executable, str(FETCH), self.head, "--verify-only", str(d)], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        marker = json.loads(Path(r.stdout.strip() + ".verified").read_text())
        self.assertEqual(marker["source"], "local-checksum")


if __name__ == "__main__":
    unittest.main()
