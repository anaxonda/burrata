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
        mask = SCRIPT.index("await maskInvite(A);")
        shot = SCRIPT.index('A.shot("web-owner-show-qr-guest")')
        self.assertLess(mask, shot)

    def test_transport_failures_are_not_proof(self):
        self.assertIn("anon === 401", SCRIPT)
        self.assertNotRegex(SCRIPT, r'startsWith\("ERR"\)')
        self.assertIn('gone === "ECONNREFUSED"', SCRIPT)


if __name__ == "__main__":
    unittest.main()
