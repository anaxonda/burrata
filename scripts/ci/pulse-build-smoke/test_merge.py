import importlib.util
import json
from pathlib import Path
import unittest

from role_receipt import MARKERS, SOCKETS, project, require_pass

ROOT = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("smoke_receipt", ROOT / "held-smoke.py")
smoke = importlib.util.module_from_spec(spec)
spec.loader.exec_module(smoke)


def encode(obj):
    return json.dumps(obj, sort_keys=True).encode()


class MergeGateTest(unittest.TestCase):
    def setUp(self):
        self.binary = {"binarySha256": "b" * 64, "packageDatabaseUnchanged": True}
        self.capture = b"\n".join(map(encode, (MARKERS, SOCKETS, self.binary)))
        self.role = encode(project(self.capture, 0))
        self.build = {
            "schema": "burrata.pulse-build-product.v1",
            "buildInputSha256": smoke.digest((ROOT / "held-build-input.json").read_bytes()),
            "rolePreflightSha256": smoke.digest(self.role),
            "prefixSha256": "a" * 64, "elfSha256": dict.fromkeys(smoke.ELFS, "c" * 64),
            "helperSha256": {name: smoke.digest((ROOT / name).read_bytes()) for name in smoke.HELPERS},
            "pythonSha256": "d" * 64, "smokePassed": False,
        }

    def test_success_roles_then_build_keeps_smoke_held(self):
        self.assertTrue(require_pass(json.loads(self.role)))
        result = smoke.project(encode(self.build), self.role, "e" * 40, "1")
        self.assertTrue(result["buildPassed"])
        self.assertFalse(result["smokeStarted"])
        self.assertFalse(result["smokePassed"])

    def test_role_failure_has_no_build(self):
        for raw, status in ((self.capture, 1), (self.capture + b"x", 0),
                            (b"x" * 8193, 0),
                            (self.capture.replace(b'"hostDeniedWhileListening": true',
                                                  b'"hostDeniedWhileListening": false'), 0)):
            with self.subTest(status=status):
                role = encode(project(raw, status))
                self.assertFalse(require_pass(json.loads(role)))
                result = smoke.project(b"", role, "e" * 40, "1")
                self.assertEqual(result["phase"], "role-preflight-refused")
                self.assertFalse(result["buildPassed"])
                with self.assertRaisesRegex(ValueError, "role-refusal"):
                    smoke.project(encode(self.build), role, "e" * 40, "1")

    def test_build_must_bind_exact_role_bytes(self):
        with self.assertRaisesRegex(ValueError, "product-identity"):
            smoke.project(encode(self.build), self.role + b"\n", "e" * 40, "1")

    def test_inventory_then_role_then_compile(self):
        text = (ROOT / "build.sh").read_text()
        self.assertLess(text.index("inventory | cmp /pins/expected-build-inventory.tsv"),
                        text.index("stage=role-preflight"))
        self.assertLess(text.index("--require-pass"), text.index("stage=source"))
        self.assertLess(text.index("stage=source"), text.index("meson compile"))
