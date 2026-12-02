import pathlib
import subprocess
import sys
import tempfile
import unittest

from check_crate_qualification import check_receipts


CARGO_OK = "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n"
CORE = (
    "test playback_failure::tests::frontend_and_native_policy_share_contract ... ok\n"
    "test track_sort_text::tests::shared_text_fixtures_match_unicode_lowercase_and_collation ... ok\n"
)
APP = (
    "test native_output::tests::decodes_generated_wav_without_audio_device ... ok\n"
    "test track_sort_text::tests::shared_text_fixtures_match_sql_unicode_lowercase_and_collation ... ok\n"
)
RECEIPTS = {
    "core-tests.log": CORE + CARGO_OK,
    "app-tests.log": APP + CARGO_OK,
    "matching-tests.log": CARGO_OK,
    "heldout-tests.log": CARGO_OK,
    "matrix.log": "evaluated=120 differences=0; fixture labels describe evidence basis, not empirical accuracy\n",
    "heldout.log": (
        'fixture="heldout" heldoutEvaluated=30 heldoutDifferences=0; '
        "policyProbeEvaluated=18 policyProbeDifferences=0; no population accuracy estimate\n"
    ),
    "corpus.log": (
        'fixture="burrata.matching-corpus.v1" cases=137 cellsChecked=426 cellDifferences=0 '
        "knownFailureCells=0 casesWithDifferences=0\n"
    ),
    "playback-core-audit.log": (
        "PCM capture, buffer recycling, output progress and failure-chain projection passed\n"
    ),
}


class CrateQualificationTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = pathlib.Path(directory.name)
        for name, contents in RECEIPTS.items():
            self.write(name, contents)

    def write(self, name, contents):
        (self.root / name).write_text(contents, encoding="utf-8")

    def test_accepts_complete_receipts_and_zero_test_doctest_tail(self):
        self.write("core-tests.log", CORE + CARGO_OK + CARGO_OK.replace("2 passed", "0 passed"))
        check_receipts(self.root)

    def test_rejects_zero_core_or_app_results(self):
        for name in ("core-tests.log", "app-tests.log"):
            with self.subTest(name=name):
                self.write(name, CARGO_OK.replace("2 passed", "0 passed"))
                with self.assertRaisesRegex(ValueError, f"{name}: too few passing tests"):
                    check_receipts(self.root)
                self.write(name, RECEIPTS[name])

    def test_rejects_ignored_or_missing_fixture_even_with_positive_total(self):
        for name, fixtures in (("core-tests.log", CORE), ("app-tests.log", APP)):
            with self.subTest(name=name):
                first, second = fixtures.splitlines(keepends=True)
                self.write(name, first.replace("... ok", "... ignored") + second + CARGO_OK)
                with self.assertRaisesRegex(ValueError, "exactly one passing result"):
                    check_receipts(self.root)
                self.write(name, RECEIPTS[name])

    def test_rejects_failed_summary_even_with_expected_fixtures(self):
        self.write("app-tests.log", APP + CARGO_OK + "test result: FAILED. 0 passed; 1 failed;\n")
        with self.assertRaisesRegex(ValueError, "unsuccessful Cargo test summary"):
            check_receipts(self.root)

    def test_rejects_each_missing_standalone_receipt(self):
        for name, contents in RECEIPTS.items():
            if name in ("app-tests.log", "core-tests.log"):
                continue
            with self.subTest(name=name):
                (self.root / name).unlink()
                with self.assertRaises(FileNotFoundError):
                    check_receipts(self.root)
                self.write(name, contents)

    def test_rejects_partial_or_conflicting_audit_summaries(self):
        cases = {
            "matrix.log": RECEIPTS["matrix.log"].replace("evaluated=120", "evaluated=0"),
            "heldout.log": RECEIPTS["heldout.log"].replace("policyProbeEvaluated=18", "policyProbeEvaluated=0"),
            "corpus.log": RECEIPTS["corpus.log"] + RECEIPTS["corpus.log"].replace("cellDifferences=0", "cellDifferences=1"),
            "playback-core-audit.log": "",
        }
        for name, contents in cases.items():
            with self.subTest(name=name):
                self.write(name, contents)
                with self.assertRaisesRegex(ValueError, f"{name}: expected one complete"):
                    check_receipts(self.root)
                self.write(name, RECEIPTS[name])

    def test_cli_rejects_incomplete_receipts_with_nonzero_exit(self):
        (self.root / "heldout.log").unlink()
        checker = pathlib.Path(__file__).with_name("check_crate_qualification.py")
        result = subprocess.run(
            [sys.executable, str(checker), str(self.root)],
            capture_output=True, text=True, check=False,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("heldout.log", result.stderr)


if __name__ == "__main__":
    unittest.main()
