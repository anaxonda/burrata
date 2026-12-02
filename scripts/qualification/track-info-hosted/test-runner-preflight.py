from contextlib import redirect_stdout
import hashlib
import io
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from urllib.request import Request

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import runner_preflight as runner
import mounted_imports as mounted
from atspi_cache import refresh, require_fresh_reads

FETCH = runpy.run_path(str(HERE / "artifact-archive.py"))


class Response(io.BytesIO):
    status = 200
    headers = {}


class Preflight(unittest.TestCase):
    def test_jammy_capabilities_and_fixed_fails(self):
        for fail, expected in ((None, None), ("os", "runner-os"), ("dependency", "runner-dependency"),
                               ("bwrap", "runner-bwrap"), ("mount", "runner-probe-mount"),
                               ("malformed", "runner-probe-process"),
                               *((code.decode().strip(), code.decode().strip()) for code in sorted(runner.PROBE_FAILURES)),
                               ("user", "runner-user-manager")):
            with self.subTest(fail=fail), tempfile.TemporaryDirectory() as temp:
                path = Path(temp) / "os-release"
                path.write_text('ID=ubuntu\nVERSION_ID="' + ("24.04" if fail == "os" else "22.04") + '"\n')
                calls = []
                def command(argv, **options):
                    calls.append(argv)
                    if ((fail == "bwrap" and argv[-1] == "/usr/bin/true")
                            or (fail == "mount" and "/usr/bin/test" in argv)
                            or (fail == "user" and argv[0] == "/usr/bin/systemctl")):
                        raise subprocess.CalledProcessError(1, argv)
                    if argv[-1] == "/input/mounted_imports.py" and "/usr/bin/python3" in argv:
                        if fail == "malformed":
                            return SimpleNamespace(returncode=1, stdout=b"runner-probe-x11\nextra\n")
                        if expected and expected.encode() + b"\n" in runner.PROBE_FAILURES:
                            return SimpleNamespace(returncode=1, stdout=expected.encode() + b"\n")
                        return SimpleNamespace(returncode=0, stdout=b"runner-probe-passed\n")
                    value = (b"/usr/libexec/at-spi2-registryd\n" if argv[-1] == "at-spi2-core" else
                             b"/usr/share/tesseract-ocr/5/tessdata/eng.traineddata\n"
                             if argv[-1] == "tesseract-ocr-eng" else b"")
                    return SimpleNamespace(stdout=value)
                def check():
                    runner.check(command, os_release=path, executable=lambda *_: fail != "dependency",
                                 disk_gate=lambda: None, product="/fixture/product")
                if expected:
                    with self.assertRaisesRegex(runner.Refused, f"^{expected}$"):
                        check()
                else:
                    check()
                    base = next(argv[:-1] for argv in calls if argv[-1] == "/usr/bin/true")
                    self.assertEqual(calls[-1][:-7], calls[-2][:-3])
                    self.assertEqual(calls[-1][-7:-4], ["--setenv", "ATSPI_NO_CACHE", "1"])
                    self.assertEqual(calls[-1][:len(base)], base)
                    self.assertIn("--unshare-all", calls[-1])
                    self.assertIn("--ro-bind", calls[-1])
                    self.assertEqual(calls[-1][-1], "/input/mounted_imports.py")
                    self.assertTrue(any("stage-python.sh" in argv[1] for argv in calls if len(argv) > 1))

    def test_atspi_cache_uses_single_node_or_requires_uncached_client(self):
        cleared = []
        modern = SimpleNamespace(clear_cache_single=lambda: cleared.append(True))
        legacy = SimpleNamespace(clear_cache=lambda: self.fail("recursive clear"))
        with patch.dict(os.environ, {"ATSPI_NO_CACHE": "0"}):
            refresh(modern)
            with self.assertRaisesRegex(RuntimeError, "^atspi-cache-policy$"):
                refresh(legacy)
        with patch.dict(os.environ, {"ATSPI_NO_CACHE": "1"}):
            require_fresh_reads(legacy)
            refresh(legacy)
        self.assertEqual(cleared, [True])

    def test_probe_reports_first_fixed_failure_without_exception_details(self):
        def fail():
            raise RuntimeError("/private/decoy")
        def later():
            self.fail("later phase ran")
        output = io.StringIO()
        with redirect_stdout(output):
            code = mounted.probe((("runner-probe-x11", fail), ("runner-probe-imports", later)))
        self.assertEqual(code, 1)
        self.assertEqual(output.getvalue(), "runner-probe-x11\n")

    def test_secret_is_not_copied_to_https_redirect(self):
        request = Request(FETCH["URL"])
        request.add_unredirected_header("Authorization", "Bearer fixture")
        handler = FETCH["HttpsRedirect"]()
        redirected = handler.redirect_request(request, None, 302, "", {}, "https://archive.invalid/signed")
        self.assertFalse(redirected.has_header("Authorization"))
        for url in ("http://archive.invalid", "https://user:password@archive.invalid"):
            with self.assertRaises(ValueError):
                handler.redirect_request(request, None, 302, "", {}, url)

    def test_transfer_bound_hash_and_partial_cleanup(self):
        transfer = FETCH["transfer"]
        exact = b"exact synthetic zip bytes"
        envelope = {"zipBytes": len(exact), "zipSha256": hashlib.sha256(exact).hexdigest()}
        for data in (exact, exact[:-1], exact+b"x", b"x"*len(exact)):
            with self.subTest(size=len(data)), tempfile.TemporaryDirectory() as temp:
                path = Path(temp) / "archive.zip"
                opener = SimpleNamespace(open=lambda request, timeout: Response(data))
                if data == exact:
                    transfer(path, "fixture", envelope, opener=opener)
                    self.assertEqual(path.read_bytes(), exact)
                    with self.assertRaises(FileExistsError):
                        transfer(path, "fixture", envelope, opener=opener)
                    self.assertEqual(path.read_bytes(), exact)
                else:
                    with self.assertRaises(ValueError):
                        transfer(path, "fixture", envelope, opener=opener)
                    self.assertFalse(path.exists())


if __name__ == "__main__":
    unittest.main(verbosity=2)
