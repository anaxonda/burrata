import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest
from zipfile import ZipFile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from package_custody import downloads, verify_archive


class Custody(unittest.TestCase):
    def test_archive_and_inner_receipt(self):
        app = b"synthetic"
        receipt = dict(sourceCommit=downloads.PRODUCT, sourceTree=downloads.TREE,
                       run=downloads.RUN, attempt=1, harnessCommit=downloads.HARNESS,
                       packageSha256=hashlib.sha256(app).hexdigest())
        for changes, expected in (({}, None), ({"sourceTree": "wrong"}, "build-receipt-provenance"),
                                  ({"packageSha256": "0" * 64}, "appimage-digest")):
            with self.subTest(changes=changes), tempfile.TemporaryDirectory() as temp:
                path = Path(temp) / "archive.zip"
                with ZipFile(path, "w") as archive:
                    archive.writestr("burrata.AppImage", app)
                    archive.writestr("package.json", json.dumps(receipt | changes))
                envelope = dict(run=downloads.RUN, attempt=1, artifactId=4, zipBytes=path.stat().st_size,
                                zipSha256=hashlib.sha256(path.read_bytes()).hexdigest())
                if expected:
                    with self.assertRaisesRegex(ValueError, expected):
                        verify_archive(path, envelope)
                else:
                    self.assertEqual(verify_archive(path, envelope)["appImageSha256"], receipt["packageSha256"])
                    with self.assertRaisesRegex(ValueError, "package-digest"):
                        verify_archive(path, envelope | {"zipSha256": "0" * 64})


if __name__ == "__main__":
    unittest.main()
