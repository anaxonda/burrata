import importlib.util
import pathlib
import unittest

path = pathlib.Path(__file__).resolve().parents[2] / "release" / "verify-ci-for-sha.py"
spec = importlib.util.spec_from_file_location("verify_ci_for_sha", path)
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

SHA = "a" * 40
FULL_JOBS = [{"name": n, "conclusion": "success"} for n in
             ("Checks (ubuntu-22.04)", "Checks (macos-15)", "Checks (windows-2022)", "Frontend tests (ubuntu-22.04)")]


def fake_api(runs, jobs_by_run):
    def api(path):
        if "/jobs" in path:
            return {"jobs": jobs_by_run[int(path.split("/runs/")[1].split("/")[0])]}
        return {"workflow_runs": runs}
    return api


def run(id_, status="completed", conclusion="success", sha=SHA, created="2026-12-18T10:00:00Z"):
    return {"id": id_, "status": status, "conclusion": conclusion, "head_sha": sha, "created_at": created}


class VerifyCi(unittest.TestCase):
    def test_full_run(self):
        api = fake_api([run(1)], {1: FULL_JOBS})
        self.assertEqual(mod.evaluate("o/r", SHA, "ci.yml", api)[0::2], ("success", True))

    def test_linux_only_run_is_green_but_not_full(self):
        api = fake_api([run(1)], {1: FULL_JOBS[:1] + FULL_JOBS[3:]})
        state, r, full = mod.evaluate("o/r", SHA, "ci.yml", api)
        self.assertEqual((state, full), ("success", False))

    def test_prefers_full_run_over_newer_linux_only(self):
        api = fake_api([run(1, created="2026-12-18T09:00:00Z"), run(2)], {1: FULL_JOBS, 2: FULL_JOBS[:1]})
        state, r, full = mod.evaluate("o/r", SHA, "ci.yml", api)
        self.assertEqual((r["id"], full), (1, True))

    def test_failed_and_other_sha_runs_are_missing(self):
        api = fake_api([run(1, conclusion="failure"), run(2, sha="b" * 40)], {})
        self.assertEqual(mod.evaluate("o/r", SHA, "ci.yml", api)[0], "missing")

    def test_in_progress_is_pending(self):
        api = fake_api([run(1, status="in_progress", conclusion=None)], {})
        self.assertEqual(mod.evaluate("o/r", SHA, "ci.yml", api)[0], "pending")

    def test_failed_macos_job_is_not_full(self):
        jobs = [dict(j, conclusion="failure") if "macos" in j["name"] else j for j in FULL_JOBS]
        self.assertFalse(mod.is_full(jobs))

    def test_main_exit_codes_and_wait(self):
        calls = []
        pending = fake_api([run(1, status="in_progress", conclusion=None)], {})
        self.assertEqual(mod.main(["--repo", "o/r", "--sha", SHA], api=pending), 1)
        ticks = iter(range(0, 10000, 30))
        done = {"n": 0}

        def api(path):
            if "/jobs" in path:
                return {"jobs": FULL_JOBS}
            done["n"] += 1
            return {"workflow_runs": [run(1)] if done["n"] > 2 else [run(1, status="queued", conclusion=None)]}
        rc = mod.main(["--repo", "o/r", "--sha", SHA, "--wait-minutes", "30"], api=api,
                      sleep=lambda s: calls.append(s), now=lambda: next(ticks))
        self.assertEqual(rc, 0)
        self.assertTrue(calls)

    def test_skip_and_bad_sha(self):
        self.assertEqual(mod.main(["--repo", "o/r", "--sha", SHA, "--skip"]), 0)
        self.assertEqual(mod.main(["--repo", "o/r", "--sha", "abc"]), 2)


if __name__ == "__main__":
    unittest.main()
