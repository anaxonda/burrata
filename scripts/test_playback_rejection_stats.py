"""Focused synthetic contract tests for the saved-export CLI."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("playback-rejection-stats").resolve()
TRACE = "00000000-0000-4000-8000-000000000001"
TRACE_TWO = "00000000-0000-4000-8000-000000000002"
OPERATION = "native-00000000-0000-4000-8000-000000000003"
SEEK = "native-00000000-0000-4000-8000-000000000004"
SEARCH = "candidate_gate_evidence_rows"
RESOLVED = "resolved_recording_assessment"
CLOCK = 1_123_456_789_012
PRIVATE = "synthetic-private-marker"


def event(phase, details, **changes):
    return {
        "phase": phase,
        "provider": "youtube",
        "resolutionId": TRACE,
        "nativeOperationId": OPERATION,
        "atUnixMs": CLOCK,
        "elapsedMs": 123,
        "details": details,
        **changes,
    }


def export(*events, **extra):
    return {
        "schemaVersion": 1,
        "status": {"enabled": True, "eventCount": len(events), "maxEvents": 2000, "droppedEvents": 0},
        "events": list(events),
        "nativePlayback": [{"playback": {"entryId": PRIVATE}}],
        **extra,
    }


class PlaybackRejectionStats(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def fixture(self, data, name="export.json"):
        path = self.root / name
        path.write_text(json.dumps(data), encoding="utf-8")
        return path

    def command(self, *args):
        return subprocess.run(
            [sys.executable, SCRIPT, *args], cwd=self.root, capture_output=True,
            text=True, encoding="utf-8", timeout=5,
        )

    def assert_clean(self, result):
        for value in (PRIVATE, TRACE, TRACE_TWO, OPERATION, SEEK, str(CLOCK), str(self.root)):
            self.assertNotIn(value, result.stdout + result.stderr)

    def test_counts_overlap_and_operation_scope(self):
        search = event(SEARCH, {
            "firstOrdinal": 1,
            "rows": [
                {"ordinal": 1, "accepted": False, "sharedAction": "inspect",
                 "sharedReasons": ["titleAgrees", "artistConflict", "artistConflict"]},
                {"ordinal": 2, "accepted": False, "sharedReasons": ["artistConflict"]},
                {"ordinal": 3, "accepted": True, "sharedAction": "reject",
                 "sharedReasons": ["versionConflict"]},
            ],
        })
        resolved = event(RESOLVED, {"sharedAction": "reject", "sharedReasons": ["runtimeConflict"]},
                         nativeSeekOperationId=SEEK)
        part_one = self.fixture(export(search, resolved))
        part_two = self.fixture({
            "isError": False,
            "content": [{"type": "text", "text": PRIVATE}],
            "structuredContent": {"result": export(
                search,
                event(SEARCH, search["details"], atUnixMs=CLOCK + 1),
                event(SEARCH, search["details"], provider="soundcloud", resolutionId=TRACE_TWO),
                resolved,
                page={"eventTotal": 50, "offset": 0, "limit": 4, "nextOffset": 4},
            )},
        }, "page.json")
        result = self.command(part_one, part_two)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, "")
        self.assert_clean(result)
        report = json.loads(result.stdout)
        self.assertEqual(report["coverage"]["files"], 2)
        self.assertEqual(report["coverage"]["pagedFiles"], 1)
        self.assertEqual(report["coverage"]["duplicateSearchRejections"], 2)
        self.assertEqual(report["stageTotals"]["search"], {
            "rejectionObservations": 6, "distinctNativeOperations": 1,
            "distinctResolutionsWithoutNativeOperation": 0, "uncorrelatedObservations": 0,
        })
        self.assertEqual(report["stageTotals"]["resolved"]["rejectionObservations"], 2)
        self.assertEqual(report["stageTotals"]["resolved"]["distinctNativeOperations"], 1)
        screen = {(row["stage"], row["reason"]): row for row in report["byStageAndReason"]}
        self.assertEqual(set(screen), {
            ("search", "artistConflict"), ("search", "titleAgrees"), ("resolved", "runtimeConflict"),
        })
        self.assertEqual(screen["search", "artistConflict"]["rejectionObservations"], 6)
        self.assertEqual(screen["search", "titleAgrees"]["rejectionObservations"], 3)
        by_provider = {
            (row["stage"], row["reason"], row["provider"]): row["rejectionObservations"]
            for row in report["byStageReasonAndProvider"]
        }
        self.assertEqual(by_provider["search", "artistConflict", "youtube"], 4)
        self.assertEqual(by_provider["search", "artistConflict", "soundcloud"], 2)

    def test_unknowns_and_untrusted_fields_are_projected(self):
        data = export(
            event(SEARCH, {
                "candidateRowsTruncated": True,
                "rows": [
                    {"accepted": False, "sharedReasons": [PRIVATE, {"header": PRIVATE}],
                     "sourcePageUrl": f"https://example.invalid/{PRIVATE}", "ordinal": PRIVATE},
                    {"accepted": False, "sharedReasons": [], "path": f"/tmp/{PRIVATE}"},
                    {"accepted": "false"},
                ],
            }, provider=PRIVATE, nativeOperationId=PRIVATE),
            event(SEARCH, {}),
            event(RESOLVED, {"sharedAction": PRIVATE, "sharedReasons": ["versionConflict"]}),
            event(RESOLVED, {"sharedAction": "reject", "sharedReasons": "titleConflict"},
                  resolutionId=PRIVATE, nativeOperationId=PRIVATE, provider="other"),
            event("resolution_end", {"reason": PRIVATE}),
            event(PRIVATE, {"headers": PRIVATE}),
            None,
            status={"droppedEvents": 12345},
        )
        result = self.command(self.fixture(data, f"{PRIVATE}.json"))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assert_clean(result)
        self.assertNotIn("12345", result.stdout)
        self.assertNotIn("example.invalid", result.stdout)
        report = json.loads(result.stdout)
        self.assertEqual(report["coverage"], {
            "files": 1, "pagedFiles": 0, "filesReportingDroppedEvents": 1, "events": 7,
            "outOfScopePhaseEvents": 2, "malformedEvents": 1, "missingOrInvalidSearchRowsEvents": 1,
            "truncatedSearchRowEvents": 1, "unknownDecisionObservations": 2, "nonRejectedObservations": 0,
            "duplicateSearchRejections": 0, "searchRejectionsWithoutDedupIdentity": 2,
            "unknownProviderRejections": 2, "rejectionsWithUnknownReasons": 2,
            "rejectionsWithUnreportedReasons": 1,
        })
        self.assertEqual(report["stageTotals"]["search"]["distinctResolutionsWithoutNativeOperation"], 1)
        self.assertEqual(report["stageTotals"]["resolved"]["uncorrelatedObservations"], 1)
        triples = {(r["stage"], r["reason"], r["provider"]) for r in report["byStageReasonAndProvider"]}
        self.assertEqual(triples, {
            ("search", "unknown", "unknown"), ("search", "unreported", "unknown"),
            ("resolved", "unknown", "other"),
        })

    def test_bad_inputs_fail_closed_without_partial_output(self):
        good = self.fixture(export())
        unknown = self.fixture({"schemaVersion": 98765, "events": []}, "unsupported.json")
        malformed = self.root / f"{PRIVATE}.json"
        malformed.write_text(f"{{ {PRIVATE}", encoding="utf-8")
        oversized = self.root / "oversized.json"
        with oversized.open("wb") as target:
            target.truncate(20 * 1024 * 1024 + 1)
        too_many_events = self.fixture(export(*([None] * 2001)), "too-many-events.json")
        cases = [
            [good, unknown], [malformed], [self.root / PRIVATE], [oversized], [too_many_events],
            [self.root], [], [good] * 9, ["--" + PRIVATE],
        ]
        if hasattr(os, "mkfifo"):
            fifo = self.root / "fifo.json"
            os.mkfifo(fifo)
            cases.append([fifo])
        for args in cases:
            with self.subTest(args=args):
                result = self.command(*args)
                self.assertEqual(result.returncode, 2)
                self.assertEqual(result.stdout, "")
                self.assertEqual(len(result.stderr.splitlines()), 1)
                self.assert_clean(result)
                self.assertNotIn("98765", result.stderr)


if __name__ == "__main__":
    unittest.main()
