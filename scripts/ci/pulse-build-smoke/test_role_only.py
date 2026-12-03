import importlib.util
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import acquire
from role_receipt import MARKERS, SOCKETS, project

ROOT = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("role_only", ROOT / "role-only-result.py")
result = importlib.util.module_from_spec(spec)
spec.loader.exec_module(result)


class RoleOnlyTest(unittest.TestCase):
    def test_no_source_download(self):
        with TemporaryDirectory() as scratch, patch.object(acquire, "download") as transfer:
            acquire.main(Path(scratch), "role-only")
        urls = [call.args[0] for call in transfer.call_args_list]
        self.assertEqual(len(urls), 87)
        self.assertEqual(sum("bubblewrap_" in url for url in urls), 1)
        self.assertTrue(all(url.startswith("https://snapshot.ubuntu.com/") for url in urls))

    def test_success_and_refusal_never_build_or_smoke(self):
        fixture = b"\n".join(json.dumps(row).encode() for row in (
            MARKERS, SOCKETS, {"binarySha256": "a" * 64, "packageDatabaseUnchanged": True}
        ))
        for status in (0, 1):
            raw = json.dumps(project(fixture, status)).encode()
            receipt = result.project(raw, "d" * 40, "1")
            self.assertIs(receipt["rolePassed"], status == 0)
            self.assertTrue(receipt["scopeCollected"])
            for key in ("buildStarted", "buildPassed", "smokeStarted", "smokePassed"):
                self.assertFalse(receipt[key])

    def test_malformed_result_does_not_pass(self):
        with self.assertRaises(ValueError):
            result.project(b'{"phase":"build-passed"}', "d" * 40, "1")

    def test_role_only_stops_before_source(self):
        worker = (ROOT / "build.sh").read_text()
        self.assertLess(worker.index('if [[ "$mode" == role-only ]]'), worker.index("stage=source"))
        self.assertLess(worker.index("inventory | cmp /pins/expected-build-inventory.tsv"),
                        worker.index("stage=role-preflight"))
