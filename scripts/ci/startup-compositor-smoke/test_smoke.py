import unittest

from smoke import Stream


class StreamTest(unittest.TestCase):
    def test_valid_baseline_then_useful(self):
        stream = Stream()
        self.assertEqual(stream.observe(b"bootstrap", 100), "bootstrap")
        self.assertEqual(stream.observe(b"map 0 10 0 101", 102), "map")
        self.assertEqual(stream.observe(b"frame 0 10 1 0 104 0", 105), "blank")
        self.assertEqual(stream.observe(b"frame 0 10 2 0 106 1", 107), "useful")

    def test_foreign_stale_gap_or_bootstrap_after_map(self):
        for bad in (b"bootstrap", b"frame 0 12 1 0 104 0", b"frame 0 10 2 0 104 0",
                    b"frame 0 10 1 0 100 0", b"frame 0 10 1 0 106 0",
                    b"frame 0 10 1 0 104 1", b"revoked"):
            with self.subTest(bad=bad):
                stream = Stream()
                stream.observe(b"bootstrap", 100)
                stream.observe(b"map 0 10 0 101", 102)
                with self.assertRaises(ValueError):
                    stream.observe(bad, 105)

    def test_map_requires_explicit_bootstrap(self):
        with self.assertRaises(ValueError):
            Stream().observe(b"map 0 10 0 101", 102)
