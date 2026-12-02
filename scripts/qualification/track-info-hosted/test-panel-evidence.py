from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from panel_evidence import write, read
from hosted import project_failure


class Evidence(unittest.TestCase):
    def test_title_without_dismissal_survives_exact_collection_only(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "marker"
            write(path, "exact.service", True, False)
            value = read(path, "exact.service")
            self.assertEqual(value, {"panelBTitleShowing": True, "panelClosed": False})
            self.assertIsNone(read(path, "other.service")["panelBTitleShowing"])
            args = ({"panelEvidence": value, "stoppedState": "unchanged"}, {},
                    {"files": {"usr/bin/burrata": "a"*64}}, "exact.service")
            outcome = project_failure(*args, terminal=True, runtime_stage_absent=False)
            self.assertIs(outcome["panelBTitleShowing"], True)
            self.assertIs(outcome["panelClosed"], False)
            self.assertIs(outcome["passed"], False)
            self.assertIsNone(project_failure(*args, terminal=False,
                                              runtime_stage_absent=False)["panelBTitleShowing"])
            path.chmod(0o644)
            self.assertIsNone(read(path, "exact.service")["panelClosed"])

    def test_close_without_title_is_invalid(self):
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaises(ValueError):
                write(Path(temp) / "marker", "exact.service", False, True)


if __name__ == "__main__":
    unittest.main()
