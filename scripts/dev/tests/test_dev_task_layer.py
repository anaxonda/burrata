"""Run the dev task layer against synthetic Linux receipts and fake launch helpers."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import tempfile
import time
import unittest

REPO = Path(__file__).resolve().parents[3]
WORKER = REPO / "scripts/dev/isolated-task.py"
spec = importlib.util.spec_from_file_location("isolated_task", WORKER)
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)


class FakeSmoke:
    def __init__(self, test, fail=False):
        self.test = test
        self.calls = []
        self.fail = fail

    def start_linux_audio(self, env, temp):
        self.calls.append("audio")
        self.temp = temp
        for name in ("HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME",
                     "XDG_STATE_HOME", "XDG_DATA_HOME", "TMPDIR", "BURRATA_APP_DATA"):
            path = Path(env[name])
            self.test.assertTrue(path.is_dir() and path.is_relative_to(temp))
        self.test.assertEqual(env["BURRATA_MULTI_INSTANCE"], "1")
        for name in ("DISPLAY", "PULSE_SERVER", "DBUS_SESSION_BUS_ADDRESS",
                     "HTTP_PROXY", "BURRATA_AUTOMATION_FILE"):
            self.test.assertNotIn(name, env)
        env["PULSE_SERVER"] = "unix:" + str(temp / "audio")
        env["XDG_RUNTIME_DIR"] = str(temp / "runtime")
        return "audio"

    def start_headless_weston(self, env, temp):
        self.calls.append("weston")
        env["WAYLAND_DISPLAY"] = "synthetic-display"
        return "weston"

    def launch_app(self, executable, env, temp, *, headless_weston):
        self.test.assertTrue(headless_weston)
        self.test.assertEqual(executable, self.test.candidate)
        self.test.assertEqual(env["WAYLAND_DISPLAY"], "synthetic-display")
        self.test.assertEqual(env["PULSE_SERVER"], "unix:" + str(temp / "audio"))
        self.calls.append("app")
        return self

    def wait(self):
        self.calls.append("foreground")
        return 0

    def wait_for_app(self, app, discovery, _log):
        self.test.assertEqual(discovery, self.temp / "data/org.burrata.discovery/automation-read.json")
        self.calls.append("discovery")
        if self.fail:
            raise ValueError("synthetic-private-secret")

    def private_automation(self, discovery, tool, args, timeout):
        self.test.assertEqual(discovery.name, "automation-read.json")
        self.test.assertEqual((tool, args, timeout), ("get_app_status", {"detail": "summary"}, 5))
        self.calls.append("status")
        return {"running": True}

    def wait_for_interactive(self, _app, _discovery, _started):
        self.calls.append("interactive")
        return dict(launchToInteractiveMs=1500, pageToInteractiveMs=700,
                    secret="synthetic-private-secret")

    def stop_process(self, process, temp):
        self.test.assertEqual(temp, self.temp)
        self.calls.append("stop-" + ("app" if process is self else process))


class DevTaskLayerTest(unittest.TestCase):
    def setUp(self):
        fixture = tempfile.TemporaryDirectory()
        self.addCleanup(fixture.cleanup)
        self.root = Path(fixture.name).resolve()
        old = worker.ROOT
        worker.ROOT = self.root
        self.addCleanup(setattr, worker, "ROOT", old)
        self.candidate = self.root / "burrata"
        self.candidate.write_bytes(b"\x7fELFfake")
        self.candidate.chmod(0o700)
        self.ci = {
            "schemaVersion": 1, "platform": "linux", "status": "passed",
            "sourceCommit": "a" * 40, "sourceRunId": "17",
            "binarySha256": hashlib.sha256(self.candidate.read_bytes()).hexdigest(),
            "checks": {"startupTiming": {"launchToInteractiveMs": 100},
                       "nativeAudio": {"sampled": True}, "queueUndo": {"observedBranch": "C"}},
            "path": "/synthetic-private-secret",
        }

    def test_startup_and_auth_discovery_use_private_roots_and_ordered_cleanup(self):
        smoke = FakeSmoke(self)
        result = worker.execute("harness", "startup", self.candidate, self.ci, smoke)
        self.assertEqual(result["startupTiming"], dict(launchToInteractiveMs=1500, pageToInteractiveMs=700))
        self.assertEqual(smoke.calls, ["audio", "weston", "app", "discovery", "interactive",
                                       "stop-app", "stop-weston", "stop-audio"])
        self.assertFalse(smoke.temp.exists())
        smoke = FakeSmoke(self)
        self.assertIsNone(worker.execute("profile", "automation-ready", self.candidate, self.ci, smoke))
        self.assertEqual(smoke.calls[3:6], ["discovery", "status", "foreground"])
        self.assertNotIn("interactive", smoke.calls)
        self.assertFalse(smoke.temp.exists())

    def test_mismatch_and_setup_failure(self):
        smoke = FakeSmoke(self)
        for receipt in (dict(self.ci, binarySha256="0" * 64),
                        dict(self.ci, kind="dev-harness"), dict(self.ci, status="failed")):
            with self.assertRaises(worker.TaskError):
                worker.execute("harness", "startup", self.candidate, receipt, smoke)
        self.assertEqual(smoke.calls, [])
        self.assertFalse((self.root / ".cache").exists())
        smoke = FakeSmoke(self, fail=True)
        with self.assertRaises(ValueError):
            worker.execute("harness", "startup", self.candidate, self.ci, smoke)
        self.assertEqual(smoke.calls[-3:], ["stop-app", "stop-weston", "stop-audio"])
        self.assertFalse(smoke.temp.exists())

    def test_receipt_projection_and_file_bound(self):
        receipt = self.root / "ci.json"
        receipt.write_text(json.dumps(self.ci))
        name = worker.save_receipt(worker.read_receipt(receipt))
        output = self.root / ".cache/evidence" / name
        self.assertEqual(output.stat().st_mode & 0o777, 0o600)
        self.assertNotIn("synthetic-private-secret", output.read_text())
        data = json.loads(output.read_text())
        self.assertEqual(data["kind"], "installed-ci")
        self.assertEqual(data["binarySha256"], self.ci["binarySha256"])
        self.assertTrue(data["nativeSampled"])
        receipt.write_bytes(b" " * (worker.RECEIPT_LIMIT + 1))
        with self.assertRaises(worker.TaskError):
            worker.read_receipt(receipt)

    def node_entry(self):
        scripts = self.root / "scripts"
        entry = scripts / "dev/dev.mjs"
        entry.parent.mkdir(parents=True)
        shutil.copyfile(REPO / "scripts/dev/dev.mjs", entry)
        fixture = entry.parent / "fixture.mjs"
        fixture.write_text(
            'import { main } from "./dev.mjs";\n'
            'main(process.argv.slice(2), () => process.env.TEST_MEMINFO);\n'
        )
        return [shutil.which("node"), fixture]

    @unittest.skipUnless(shutil.which("node"), "Node CLI is unavailable")
    def test_entry_point_dispatches_only_scoped_harness_and_delegates(self):
        cmd = self.node_entry()
        fake = self.root / "systemd-run"
        fake.write_text('#!/bin/sh\nprintf "%s\\n" "$@"\n')
        fake.chmod(0o700)
        legacy = self.root / "scripts/burrata-dev"
        shutil.copyfile(fake, legacy)
        legacy.chmod(0o700)
        def run(*args, available="5705728"):
            env = dict(os.environ, PATH=str(self.root), TEST_MEMINFO=f"MemAvailable: {available} kB\n")
            return subprocess.run([*cmd, *args], capture_output=True, text=True,
                                  env=env, cwd=self.root, timeout=5)

        args = ("--binary", "burrata", "--qualified-receipt", "ci.json")
        invalid = run("harness", "unexpected", *args)
        self.assertEqual(invalid.returncode, 2)
        self.assertEqual(invalid.stdout, "")
        invalid = run("harness", "startup", *args, "--unexpected", "value")
        self.assertEqual(invalid.returncode, 2)
        for available in ("5705727", "malformed"):
            result = run("harness", "startup", *args, available=available)
            self.assertEqual(result.returncode, 2)
            self.assertEqual(result.stdout, "")  # Fake starter would print its argv.
            self.assertRegex(result.stderr, r"host reserve|MemAvailable")
        result = run("harness", "startup", *args)
        self.assertEqual(result.returncode, 0, result.stderr)
        forwarded = result.stdout.splitlines()
        self.assertIn("--property=KillMode=control-group", forwarded)
        self.assertIn("--property=MemoryHigh=1988M", forwarded)
        self.assertIn("--property=MemoryMax=2500M", forwarded)
        self.assertIn("--property=MemorySwapMax=0", forwarded)
        self.assertIn("--property=RuntimeMaxSec=300", forwarded)
        self.assertTrue(any(re.fullmatch(r"--unit=burrata-dev-[a-f0-9-]+\.service", arg) for arg in forwarded))
        self.assertEqual(forwarded[-4:], ["harness", "startup", str(self.candidate), str(self.root / "ci.json")])
        profile = run("profile", *args)
        self.assertEqual(profile.returncode, 0, profile.stderr)
        self.assertEqual(profile.stdout.splitlines()[-4:-2], ["profile", "automation-ready"])
        self.assertEqual(run("artifact", "17").stdout.splitlines(), ["artifact", "17"])
        self.assertEqual(run("ci", "topic", "--full").stdout.splitlines(), ["ci", "topic", "--full"])

    @unittest.skipUnless(shutil.which("node"), "Node CLI is unavailable")
    def test_sigint_retries_stop_after_starter_exits_before_registration(self):
        cmd = self.node_entry()
        starter = self.root / "systemd-run"
        starter.write_text("""#!/bin/sh
for arg; do
  case "$arg" in --unit=*) printf '%s\n' "${arg#--unit=}" > unit ;; esac
done
printf '%s\n' "$$" > starter-pid
while [ ! -f first-stop ]; do /bin/sleep 0.02; done
exit 7
""")
        controller = self.root / "systemctl"
        controller.write_text("""#!/bin/sh
[ "$1" = --user ] && [ "$2" = stop ] || exit 2
IFS= read -r unit < unit
[ "$3" = "$unit" ] || exit 2
if [ ! -f first-stop ]; then
  : > first-stop
  exit 1
fi
IFS= read -r starter < starter-pid
if kill -0 "$starter" 2>/dev/null; then exit 1; fi
printf '%s\n' "$unit" > stopped-after-starter-exit
""")
        starter.chmod(0o700)
        controller.chmod(0o700)
        env = dict(os.environ, PATH=str(self.root), TEST_MEMINFO="MemAvailable: 5800000 kB\n")
        with subprocess.Popen([*cmd, "profile", "--binary", "burrata", "--qualified-receipt", "ci.json"],
                              cwd=self.root, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              text=True) as task:
            try:
                deadline = time.monotonic() + 4
                while not (self.root / "starter-pid").exists() and time.monotonic() < deadline:
                    self.assertIsNone(task.poll())
                    time.sleep(.02)
                self.assertTrue((self.root / "starter-pid").exists())
                task.send_signal(signal.SIGINT)
                stdout, stderr = task.communicate(timeout=5)
            finally:
                # Release the fake starter if the test fails before signalling.
                (self.root / "first-stop").touch()
                if task.poll() is None:
                    task.kill()
        self.assertEqual(task.returncode, 130, stderr)
        self.assertEqual((self.root / "stopped-after-starter-exit").read_text(),
                         (self.root / "unit").read_text())
        self.assertEqual((stdout, stderr), ("", ""))


if __name__ == "__main__":
    unittest.main()
