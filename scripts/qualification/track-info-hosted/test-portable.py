import ast
import hashlib
from io import BytesIO
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from portable_hash import BLOCK, sha256_stream


class Portable(unittest.TestCase):
    def test_stream_boundary_and_small_reads(self):
        value = b"x" * (BLOCK + 1)
        read_sizes = []
        class Stream(BytesIO):
            def read(self, limit):
                read_sizes.append(limit)
                return super().read(limit)
        self.assertEqual(sha256_stream(Stream(value), limit=len(value)), hashlib.sha256(value).hexdigest())
        self.assertLessEqual(max(read_sizes), BLOCK)
        with self.assertRaisesRegex(ValueError, "digest-size"):
            sha256_stream(BytesIO(value), limit=len(value) - 1)

    def test_held_python_sources_parse_as_310(self):
        for path in HERE.rglob("*.py"):
            with self.subTest(path=path.name):
                source = path.read_text()
                ast.parse(source, str(path), feature_version=(3, 10))
                if path != Path(__file__).resolve():
                    self.assertNotIn("hashlib.file_digest", source)
                    self.assertNotIn("from enum import StrEnum", source)

    def test_xwayland_retains_observed_size_gate_without_new_flag(self):
        source = (HERE / "actor.py").read_text()
        self.assertNotIn('"-geometry"', source)
        self.assertIn('== [b"1280", b"800"]', source)


if __name__ == "__main__":
    unittest.main()
