import importlib.machinery
import importlib.util
import os
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

PATH = Path(__file__).resolve().parents[1] / "prune-build-outputs"
loader = importlib.machinery.SourceFileLoader("prune_build_outputs", str(PATH))
spec = importlib.util.spec_from_loader("prune_build_outputs", loader)
pb = importlib.util.module_from_spec(spec)
loader.exec_module(pb)


def make(path, age_hours, run=False):
    path.mkdir(parents=True)
    (path / "out").mkdir()
    (path / "out" / "x").write_text("x" * 100)
    if run:
        (path / "run").mkdir()
    t = time.time() - age_hours * 3600
    os.utime(path, (t, t))


class Prune(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.target = Path(self.tmp.name) / "target"
        self.profile = self.target / "debug"
        self.build = self.profile / "build"
        (self.profile).mkdir(parents=True)
        (self.profile / ".cargo-lock").write_text("")
        make(self.build / "aes" / "aaaa", 30)
        make(self.build / "aes" / "bbbb", 20)
        make(self.build / "aes" / "cccc", 10)          # newest compile unit
        make(self.build / "aes" / "dddd", 40, run=True)
        make(self.build / "aes" / "eeee", 5, run=True)  # newest run unit
        make(self.build / "aes" / "ffff", 1)            # recent: kept by window
        make(self.build / "zed" / "1111", 50)

    def tearDown(self):
        self.tmp.cleanup()

    def names(self, pkg):
        return sorted(p.name for p in (self.build / pkg).iterdir())

    def test_keeps_newest_per_kind(self):
        count, freed = pb.prune_profile(self.profile, time.time(), 6 * 3600, False)
        self.assertEqual(self.names("aes"), ["eeee", "ffff"])
        self.assertEqual(self.names("zed"), ["1111"])
        self.assertEqual(count, 4)
        self.assertGreater(freed, 0)

    def test_dry_run_removes_nothing(self):
        pb.prune_profile(self.profile, time.time(), 0, True)
        self.assertEqual(len(self.names("aes")), 6)

    def test_skips_while_cargo_holds_lock(self):
        holder = subprocess.Popen(["flock", str(self.profile / ".cargo-lock"), "sleep", "30"])
        try:
            time.sleep(0.5)
            self.assertEqual(pb.prune_profile(self.profile, time.time(), 0, False), (0, 0))
            self.assertEqual(len(self.names("aes")), 6)
        finally:
            holder.kill()
            holder.wait()

    def test_flat_layout_removes_fingerprint(self):
        flat = Path(self.tmp.name) / "t2" / "debug"
        make(flat / "build" / "foo-0123456789abcdef", 30)
        make(flat / "build" / "foo-fedcba9876543210", 10)
        (flat / ".fingerprint" / "foo-0123456789abcdef").mkdir(parents=True)
        pb.prune_profile(flat, time.time(), 0, False)
        self.assertEqual([p.name for p in (flat / "build").iterdir()], ["foo-fedcba9876543210"])
        self.assertFalse((flat / ".fingerprint" / "foo-0123456789abcdef").exists())


if __name__ == "__main__":
    unittest.main()
