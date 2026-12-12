import pathlib
import re
import unittest

SCRIPT = (pathlib.Path(__file__).resolve().parents[1] / "real-ui-share-check.mjs").read_text()


class ShareCheckHygiene(unittest.TestCase):
    def test_invitation_codes_are_never_logged(self):
        # No check detail or log line may interpolate an invitation code or display value.
        for line in SCRIPT.splitlines():
            if "check(" in line or "say(" in line or "console." in line:
                self.assertNotRegex(line, r"(\$\{[^}]*\b(owner|guest|invite)\.(code|display|link|appLink)|,\s*(owner|guest|invite)\.(code|display|link|appLink)\s*\))", line)
        self.assertNotIn("qrText.replace", SCRIPT)

    def test_qr_is_masked_before_capture(self):
        # The simple Pair view lives in Settings only (the indicator panel has no
        # QR step any more), so the check takes no QR screenshot. Should one be
        # added, the invitation must be masked before it is captured.
        shot = SCRIPT.find("-show-qr")
        if shot != -1:
            self.assertLess(SCRIPT.index("await maskInvite("), shot)

    def test_transport_failures_are_not_proof(self):
        self.assertIn("anon === 401", SCRIPT)
        self.assertNotRegex(SCRIPT, r'startsWith\("ERR"\)')
        self.assertIn('gone === "ECONNREFUSED"', SCRIPT)


if __name__ == "__main__":
    unittest.main()
