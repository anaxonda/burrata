#!/usr/bin/env python3
import importlib.util
from pathlib import Path
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "check_sizes.py"
SPEC = importlib.util.spec_from_file_location("check_sizes", SCRIPT)
sizes = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(sizes)


class CheckSizesTests(unittest.TestCase):
    limits = {"bytes": {"mainJs": 100, "totalJs": 200}, "files": {"assets/index.js": 100, "assets/lazy.js": 90}}

    def test_within_the_limits_passes(self):
        self.assertEqual(sizes.check(self.limits, {"mainJs": 100, "totalJs": 190},
                                     {"assets/index.js": 100, "assets/lazy.js": 90}), [])

    def test_the_message_names_the_file_that_grew(self):
        problems = sizes.check(self.limits, {"mainJs": 100, "totalJs": 300},
                               {"assets/index.js": 100, "assets/lazy.js": 190, "assets/tiny.js": 10})
        self.assertEqual(len(problems), 1)
        self.assertIn("totalJs is 300 bytes", problems[0])
        self.assertIn("assets/lazy.js +100", problems[0])
        self.assertNotIn("assets/index.js", problems[0])


if __name__ == "__main__":
    unittest.main()
