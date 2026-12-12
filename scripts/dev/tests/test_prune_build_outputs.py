import importlib.machinery
import importlib.util
import fcntl
import os
import subprocess
import sys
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
        make(self.build / "aes" / "aaaaaaaaaaaaaaaa", 30)
        make(self.build / "aes" / "bbbbbbbbbbbbbbbb", 20)
        make(self.build / "aes" / "cccccccccccccccc", 10)          # newest compile unit
        make(self.build / "aes" / "dddddddddddddddd", 40, run=True)
        make(self.build / "aes" / "eeeeeeeeeeeeeeee", 5, run=True)  # newest run unit
        make(self.build / "aes" / "ffffffffffffffff", 1)            # recent: kept by window
        make(self.build / "zed" / "1111111111111111", 50)

    def tearDown(self):
        self.tmp.cleanup()

    def names(self, pkg):
        return sorted(p.name for p in (self.build / pkg).iterdir())

    def test_keeps_newest_per_kind(self):
        count, freed = pb.prune_profile(self.profile, time.time(), 6 * 3600, False)
        self.assertEqual(self.names("aes"), ["eeeeeeeeeeeeeeee", "ffffffffffffffff"])
        self.assertEqual(self.names("zed"), ["1111111111111111"])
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


def touch(path, age_min, size=10):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"x" * size)
    t = time.time() - age_min * 60
    os.utime(path, (t, t))


class Floor(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.target = Path(self.tmp.name) / "target"
        self.profile = self.target / "debug"
        self.deps = self.profile / "deps"
        (self.profile / ".fingerprint").mkdir(parents=True)
        (self.profile / ".cargo-lock").write_text("")
        (self.target / "CACHEDIR.TAG").write_text("Signature: 8a477f597d28d172789f06886806bc55\n")

    def tearDown(self):
        self.tmp.cleanup()

    def hold_lock(self):
        """Hold the profile's cargo lock in another process; returns once it is really held."""
        holder = subprocess.Popen(
            [sys.executable, "-c",
             "import fcntl,sys,time\nf=open(sys.argv[1],'a+');fcntl.flock(f,fcntl.LOCK_EX)\nprint('locked',flush=True)\ntime.sleep(60)",
             str(self.profile / ".cargo-lock")], stdout=subprocess.PIPE, text=True)
        self.assertEqual(holder.stdout.readline().strip(), "locked")
        self.addCleanup(lambda: (holder.kill(), holder.wait()))
        return holder

    def test_deps_keep_newest_two_and_spare_recent(self):
        hashes = ["%016x" % i for i in range(1, 6)]
        for i, h in enumerate(hashes):  # hash 1 oldest (200 min), hash 5 newest
            age = 200 - i * 40
            touch(self.deps / f"foo-{h}", age)           # test binary
            touch(self.deps / f"foo-{h}.d", age)
            touch(self.deps / f"libbar-{h[:-1]}f.rlib", age)   # lib unit named bar
            (self.profile / ".fingerprint" / f"foo-{h}").mkdir(parents=True)
        touch(self.deps / "foo-ffffffffffffffff", 5)      # recent third hash: spared by age
        removals = pb.plan_deps(self.deps, time.time(), 30 * 60, 2)
        removed = sorted(h for h, _stem, _files in removals)
        self.assertIn(hashes[0], removed)
        self.assertNotIn(hashes[4], removed)
        self.assertNotIn("ffffffffffffffff", removed)
        n, freed = pb.prune_deps(self.profile, time.time(), 30 * 60, False, 2)
        self.assertGreater(freed, 0)
        self.assertFalse((self.deps / f"foo-{hashes[0]}").exists())
        self.assertFalse((self.profile / ".fingerprint" / f"foo-{hashes[0]}").exists())
        self.assertTrue((self.deps / f"foo-{hashes[4]}").exists())
        self.assertTrue((self.deps / f"libbar-{hashes[4][:-1]}f.rlib").exists())
        self.assertTrue((self.deps / "foo-ffffffffffffffff").exists())

    def test_ensure_free_noop_above_floor(self):
        touch(self.deps / "foo-0000000000000001", 500)
        touch(self.deps / "foo-0000000000000002", 400)
        touch(self.deps / "foo-0000000000000003", 300)
        self.assertEqual(pb.ensure_free(self.target, 0, False, time.time(), 30, 2, False), 0)
        self.assertEqual(len(list(self.deps.iterdir())), 3)

    def populate_stale(self):
        for i, age in enumerate((500, 400, 300), 1):
            touch(self.deps / f"foo-{i:016x}", age, 1000)
            make(self.profile / "build" / "pkg" / f"{i:016x}", age / 60)

    def test_ensure_free_prunes_below_floor_under_the_lock(self):
        self.populate_stale()
        freed = pb.ensure_free(self.target, 10**9, False, time.time(), 30, 2, False)  # floor unreachable
        self.assertGreater(freed, 0)
        self.assertEqual(sorted(p.name for p in self.deps.iterdir()), [f"foo-{2:016x}", f"foo-{3:016x}"])
        self.assertEqual(sorted(p.name for p in (self.profile / "build" / "pkg").iterdir()), [f"{2:016x}", f"{3:016x}"])

    def test_floor_prune_skips_profile_while_cargo_holds_lock(self):
        self.populate_stale()
        self.hold_lock()  # synchronously held before pruning starts
        freed = pb.ensure_free(self.target, 10**9, False, time.time(), 30, 2, False)
        self.assertEqual(freed, 0)
        self.assertEqual(len(list(self.deps.iterdir())), 3)
        self.assertEqual(len(list((self.profile / "build" / "pkg").iterdir())), 3)

    def test_lock_is_held_during_deletion(self):
        self.populate_stale()
        seen = []
        real = pb.remove_tree
        def probing(path):
            probe = open(self.profile / ".cargo-lock", "a+")
            try:
                fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)
                seen.append(False)
            except OSError:
                seen.append(True)
            finally:
                probe.close()
            return real(path)
        pb.remove_tree = probing
        try:
            pb.ensure_free(self.target, 10**9, False, time.time(), 30, 2, False)
        finally:
            pb.remove_tree = real
        self.assertTrue(seen and all(seen))

    def test_profile_without_lock_file_is_skipped(self):
        self.populate_stale()
        (self.profile / ".cargo-lock").unlink()
        self.assertEqual(pb.profile_dirs(self.target), [])
        self.assertEqual(pb.ensure_free(self.target, 10**9, False, time.time(), 30, 2, False), 0)
        self.assertEqual(len(list(self.deps.iterdir())), 3)

    def test_requires_cargo_evidence_at_target_root(self):
        self.populate_stale()
        (self.target / "CACHEDIR.TAG").unlink()
        self.assertEqual(pb.ensure_free(self.target, 10**9, False, time.time(), 30, 2, False), 0)
        self.assertEqual(len(list(self.deps.iterdir())), 3)

    def test_symlinked_package_dir_is_never_followed(self):
        outside = Path(self.tmp.name) / "outside"
        for i, age in enumerate((900, 800, 700), 1):
            make(outside / f"{i:016x}", age)  # hash-looking, old, would be deleted if followed
        (self.profile / "build").mkdir()
        (self.profile / "build" / "pkg").symlink_to(outside)
        # flat-layout link to a directory too
        (self.profile / "build" / "evil-0123456789abcdef").symlink_to(outside)
        pb.ensure_free(self.target, 10**9, False, time.time(), 30, 2, False)
        self.assertEqual(sorted(p.name for p in outside.iterdir()), [f"{i:016x}" for i in (1, 2, 3)])
        for p in outside.iterdir():
            self.assertTrue((p / "out" / "x").exists())

    def test_symlinked_hash_dir_and_deps_file_are_never_followed(self):
        outside = Path(self.tmp.name) / "outside2"
        make(outside, 900)
        (self.profile / "build" / "pkg").mkdir(parents=True)
        for i in (1, 2, 3):
            make(self.profile / "build" / "pkg" / f"{i:016x}", 10)
        old = self.profile / "build" / "pkg" / "000000000000000a"
        old.symlink_to(outside)
        os.utime(old, (time.time() - 99999,) * 2, follow_symlinks=False)
        self.deps.mkdir()
        keep = Path(self.tmp.name) / "keep.txt"
        keep.write_text("precious")
        link = self.deps / "foo-00000000000000aa"
        link.symlink_to(keep)
        pb.ensure_free(self.target, 10**9, False, time.time(), 30, 2, False)
        self.assertTrue((outside / "out" / "x").exists())
        self.assertEqual(keep.read_text(), "precious")

    def test_linked_or_unrelated_profile_dirs_are_ignored(self):
        outside = Path(self.tmp.name) / "outside3"
        (outside / ".fingerprint").mkdir(parents=True)
        (outside / ".cargo-lock").write_text("")
        touch(outside / "deps" / "foo-0000000000000001", 900)
        touch(outside / "deps" / "foo-0000000000000002", 800)
        touch(outside / "deps" / "foo-0000000000000003", 700)
        self.deps.mkdir(exist_ok=True)
        (self.target / "release").symlink_to(outside)
        (self.target / "docs").mkdir()  # ordinary non-profile directory
        make(self.target / "docs" / "build" / "x" / "0000000000000001", 900)
        self.assertEqual([p.name for p in pb.profile_dirs(self.target)], ["debug"])
        pb.ensure_free(self.target, 10**9, False, time.time(), 30, 2, False)
        self.assertEqual(len(list((outside / "deps").iterdir())), 3)
        self.assertTrue((self.target / "docs" / "build" / "x" / "0000000000000001").exists())

    def test_sibling_discovery_rejects_foreign_symlink_targets(self):
        projects = Path(self.tmp.name) / "projects"
        shared = projects / ".burrata-target"
        shared.mkdir(parents=True)
        (shared / "CACHEDIR.TAG").write_text("x")
        foreign = Path(self.tmp.name) / "foreign"
        (foreign / "CACHEDIR.TAG").parent.mkdir()
        (foreign / "CACHEDIR.TAG").write_text("x")
        for name, dest in (("burrata-s3", shared), ("burrata-s2", foreign)):
            (projects / name / "src-tauri").mkdir(parents=True)
            (projects / name / "src-tauri" / "target").symlink_to(dest)
        (projects / "burrata-s4" / "src-tauri" / "target").mkdir(parents=True)  # real, but no cargo evidence
        got = pb.sibling_targets(projects)
        self.assertEqual(got, [shared.resolve()])


class HeavyGuard(unittest.TestCase):
    HEAVY = Path(__file__).resolve().parents[1] / "heavy"

    def test_refuses_shared_target_outside_s3(self):
        with tempfile.TemporaryDirectory() as tmp:
            shared = Path(tmp) / ".burrata-target"
            shared.mkdir()
            wt = Path(tmp) / "burrata-s5"
            wt.mkdir()
            subprocess.run(["git", "init", "-q"], cwd=wt, check=True)
            env = {**os.environ, "CARGO_TARGET_DIR": str(shared), "BURRATA_SHARED_TARGET": str(shared),
                   "XDG_CACHE_HOME": str(Path(tmp) / "cache")}
            r = subprocess.run([str(self.HEAVY), "true"], cwd=wt, env=env, capture_output=True, text=True)
            self.assertEqual(r.returncode, 3)
            self.assertIn("refusing", r.stderr)
            # symlinked src-tauri/target is caught too
            (wt / "src-tauri").mkdir()
            (wt / "src-tauri" / "target").symlink_to(shared)
            env.pop("CARGO_TARGET_DIR")
            r = subprocess.run([str(self.HEAVY), "true"], cwd=wt, env=env, capture_output=True, text=True)
            self.assertEqual(r.returncode, 3)
            # own target is fine
            env["CARGO_TARGET_DIR"] = str(Path(tmp) / "own")
            r = subprocess.run([str(self.HEAVY), "true"], cwd=wt, env=env, capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            # burrata-s3 may use it
            s3 = Path(tmp) / "burrata-s3"
            s3.mkdir()
            subprocess.run(["git", "init", "-q"], cwd=s3, check=True)
            env["CARGO_TARGET_DIR"] = str(shared)
            r = subprocess.run([str(self.HEAVY), "true"], cwd=s3, env=env, capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)


if __name__ == "__main__":
    unittest.main()
