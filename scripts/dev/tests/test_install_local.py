"""install-local and fetch-installer tests: fake AppImages and stubbed burrata-cli/pkill; never touches the real app."""
import hashlib
import importlib.machinery
import importlib.util
import json
import os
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


class InstallLocal(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.opt = self.root / "opt"
        self.opt.mkdir()
        self.bin = self.root / "bin" / "burrata"
        self.bin.parent.mkdir()
        self.old = self.opt / "Burrata_0.1.66_amd64-00000000.AppImage"
        self.write_image(self.old, "trap 'kill $!; exit 0' TERM; sleep 300 & wait")
        self.bin.symlink_to(self.old)
        self.cli_state = self.root / "cli-sequence"
        self.cli_calls = self.root / "cli-calls"
        self.cli = self.root / "fake-cli"
        self.cli.write_text(f"""#!/bin/sh
echo x >> {self.cli_calls}
n=$(wc -l < {self.cli_calls})
line=$(sed -n "${{n}}p" {self.cli_state})
[ -z "$line" ] && line=$(tail -n 1 {self.cli_state})
echo "{{\\"running\\": true, \\"status\\": \\"$line\\"}}"
""")
        self.cli.chmod(0o755)
        self.pkill = self.root / "fake-pkill"
        # Only ever signals processes under this test's temp dir; never the real app.
        self.pkill.write_text(f"#!/bin/sh\necho \"$@\" >> {self.root}/pkill-log\ncase \"$*\" in *{self.root}*) exec pkill \"$@\";; esac\n")
        self.pkill.chmod(0o755)
        self.env = {**os.environ, "BURRATA_CLI": str(self.cli), "BURRATA_PKILL": str(self.pkill),
                    "BURRATA_INSTALL_BIN": str(self.bin), "BURRATA_INSTALL_OPT": str(self.opt),
                    "BURRATA_MOUNT_PATTERN": "", "BURRATA_POLL_SECONDS": "0.2", "BURRATA_CONFIRM_SECONDS": "1", "BURRATA_STOP_WAIT_SECONDS": "5"}
        self.cli_state.write_text("paused\n")
        subprocess.run(["setsid", "-f", str(self.bin)], check=True)  # the "running app"

    def tearDown(self):
        subprocess.run(["pkill", "-f", self.tmp.name], capture_output=True)
        self.tmp.cleanup()

    def write_image(self, path, body):
        path.write_text(f"#!/bin/sh\n{body}\n")
        path.chmod(0o755)

    def verified(self, name="Burrata_0.1.67_amd64.AppImage", body="trap 'kill $!; exit 0' TERM; sleep 300 & wait", commit="a" * 40):
        directory = self.root / "dl"
        directory.mkdir(exist_ok=True)
        image = directory / name
        self.write_image(image, body)
        marker = {"sha256": sha(image), "commit": commit, "file": name, "size": image.stat().st_size}
        Path(str(image) + ".verified").write_text(json.dumps(marker))
        return image

    def run_install(self, *args):
        return subprocess.run([sys.executable, str(INSTALL), *args], env=self.env, capture_output=True, text=True, timeout=60)

    def alive(self, path):
        # fakes run as `/bin/sh <bin symlink>`; the old/new image is identified by its symlink target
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

    def test_installs_swaps_symlink_and_confirms(self):
        image = self.verified()
        r = self.run_install(str(image), "--now")
        self.assertEqual(r.returncode, 0, r.stderr)
        dest = self.opt / "Burrata_0.1.67_amd64-aaaaaaaa.AppImage"
        self.assertEqual(os.readlink(self.bin), str(dest))
        self.assertTrue(self.alive(dest))
        self.assertFalse(self.alive(self.old))
        self.assertIn("-TERM", (self.root / "pkill-log").read_text())

    def test_rolls_back_when_new_version_does_not_stay_up(self):
        image = self.verified(body="exit 1")
        r = self.run_install(str(image), "--now")
        self.assertEqual(r.returncode, 5, r.stderr)
        self.assertIn("rolling back", r.stderr)
        self.assertEqual(os.readlink(self.bin), str(self.old))
        time.sleep(0.5)
        self.assertTrue(self.alive(self.old))

    def test_waits_while_playing(self):
        image = self.verified()
        self.cli_state.write_text("playing\nbuffering\npaused\npaused\n")
        r = self.run_install(str(image))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("waiting", r.stderr)
        self.assertIn("idle check 2/2", r.stderr)
        # 2 busy checks + 2 idle checks before the swap, plus one confirmation call
        self.assertGreaterEqual(len(self.cli_calls.read_text().split()), 5)


class FetchVerify(unittest.TestCase):
    def setUp(self):
        self.fetch = load(FETCH, "fetch_installer")
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def populate(self, content=b"appimage-bytes"):
        (self.dir / "Burrata_0.1.67_amd64.AppImage").write_bytes(content)
        (self.dir / "Burrata_0.1.67_amd64.deb").write_bytes(b"deb")
        lines = "".join(f"{hashlib.sha256((self.dir / n).read_bytes()).hexdigest()}  {n}\n"
                        for n in ("Burrata_0.1.67_amd64.AppImage", "Burrata_0.1.67_amd64.deb"))
        (self.dir / "SHA256SUMS.txt").write_text(lines)

    def run_verify(self):
        return subprocess.run([sys.executable, str(FETCH), "b" * 40, "--verify-only", str(self.dir)], capture_output=True, text=True)

    def test_good_download_prints_path_and_writes_marker(self):
        self.populate()
        r = self.run_verify()
        self.assertEqual(r.returncode, 0, r.stderr)
        image = self.dir / "Burrata_0.1.67_amd64.AppImage"
        self.assertEqual(r.stdout.strip(), str(image))
        marker = json.loads(Path(str(image) + ".verified").read_text())
        self.assertEqual(marker["sha256"], sha(image))

    def test_truncated_download_fails_loudly(self):
        self.populate()
        image = self.dir / "Burrata_0.1.67_amd64.AppImage"
        image.write_bytes(b"appimage")  # truncated after sums were computed
        r = self.run_verify()
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("MISMATCH", r.stderr)
        self.assertFalse(Path(str(image) + ".verified").exists())

    def test_missing_file_and_missing_sums_fail(self):
        self.populate()
        (self.dir / "Burrata_0.1.67_amd64.deb").unlink()
        self.assertIn("missing", self.run_verify().stderr)
        (self.dir / "SHA256SUMS.txt").unlink()
        self.assertNotEqual(self.run_verify().returncode, 0)


if __name__ == "__main__":
    unittest.main()
