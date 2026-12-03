import importlib.util
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import acquire

ROOT = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("apt_stage", ROOT / "apt-stage-result.py")
result = importlib.util.module_from_spec(spec)
spec.loader.exec_module(result)


class HeldDiagnosticTest(unittest.TestCase):
    def test_acquisition_replays_signed_binding_without_source_or_prerequisite(self):
        with TemporaryDirectory() as directory, patch.object(acquire, "download") as transfer:
            acquire.main(Path(directory), "apt-diagnostic")
        self.assertEqual(transfer.call_count, 86)
        self.assertTrue(all(call.args[0].startswith("https://snapshot.ubuntu.com/")
                            and "bubblewrap" not in call.args[0] for call in transfer.call_args_list))

    def test_exit_100_receipt_preserves_collection_without_role_credit(self):
        data = {"schema": "burrata.pulse-apt-stage-worker.v1", "exitCode": 100,
                "stage": "install-offline", "aptClass": "archive-acquisition",
                "finalInventoryVerified": False, "roleStarted": False}
        raw = json.dumps(data).encode()
        receipt = result.project(raw, "100", "a" * 40, "1")
        self.assertTrue(receipt["scopeCollected"])
        self.assertEqual(receipt["worker"], data)
        for key in ("installPassed", "roleStarted", "buildStarted", "smokeStarted"):
            self.assertFalse(receipt[key])
        for bad in (b"", b"{", b"x" * 2049):
            self.assertEqual(result.project(bad, "100", "a" * 40, "1")["phase"],
                             "worker-evidence-unverified")
        self.assertEqual(result.project(raw, "1", "a" * 40, "1")["phase"],
                         "worker-evidence-unverified")

    def test_typed_apt_classes_omit_raw_diagnostics(self):
        with TemporaryDirectory() as directory:
            log = Path(directory) / "apt.log"
            for message, expected in (
                ("E: Unable to fetch SECRET", "archive-acquisition"),
                ("E: unmet dependencies SECRET", "dependency-resolution"),
                ("E: Sub-process /usr/bin/dpkg returned an error code (1)", "dpkg-package-error"),
                ("other SECRET", "unclassified-apt-error"),
            ):
                log.write_text(message)
                captured = subprocess.check_output(
                    ["bash", "-c", 'source "$1"; apt_error_class "$2"', "_", str(ROOT / "apt-diagnostic.sh"),
                     str(log)], text=True)
                self.assertEqual(captured.strip(), expected)

    def test_symlink_missing_and_fifo_are_unverified_without_losing_collection(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            target = root / "target"
            target.write_text("must not be read")
            link = root / "link"
            link.symlink_to(target)
            import os
            fifo = root / "fifo"
            os.mkfifo(fifo)
            for path in (link, fifo, root / "missing"):
                raw = result.read_worker_receipt(path)
                self.assertEqual(raw, b"")
                receipt = result.project(raw, "100", "a" * 40, "1")
                self.assertTrue(receipt["scopeCollected"])
                self.assertEqual(receipt["phase"], "worker-evidence-unverified")

    def test_inspect_must_succeed_even_with_matching_stdout(self):
        with TemporaryDirectory() as directory:
            capture = Path(directory) / "capture"
            capture.touch()
            for inspect_status, stdout, expected in (
                ("1", "exited|100", "unverified"),
                ("0", "exited|1", "unverified"),
                ("0", "exited|100", "100"),
            ):
                result_text = subprocess.check_output(
                    ["bash", "-c", '''
                     source "$1"
                     # The mock's status and output are inherited globals.
                     INSPECT_STATUS="$2" INSPECT_OUTPUT="$3"
                     timeout() { printf '%s\n' "$INSPECT_OUTPUT"; return "$INSPECT_STATUS"; }
                     apt_observe_worker_status cid 100 0 "$4"
                     ''', "_", str(ROOT / "apt-diagnostic.sh"), inspect_status, stdout, str(capture)],
                    text=True)
                self.assertEqual(result_text.strip(), expected)
