import json
import pathlib
import subprocess
import sys
import tempfile
import unittest


SCRIPT = pathlib.Path(__file__).with_name('extension_version_guard.py')


class ExtensionVersionGuardTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = pathlib.Path(self.tmp.name)
        self.git('init', '-q')
        self.git('config', 'user.email', 'test@example.invalid')
        self.git('config', 'user.name', 'Test')
        (self.root / 'extension').mkdir()
        self.versions('0.2.20')
        (self.root / 'extension' / 'parsers.js').write_text('old\n')
        self.git('add', '.')
        self.git('commit', '-qm', 'release')
        self.git('tag', 'v0.1.65')

    def git(self, *args):
        return subprocess.run(['git', *args], cwd=self.root, check=True,
                              capture_output=True, text=True).stdout.strip()

    def versions(self, firefox, chromium=None):
        for name, version in [('manifest.json', firefox),
                              ('manifest.chromium.json', chromium or firefox)]:
            (self.root / 'extension' / name).write_text(json.dumps({'version': version}))

    def check_guard(self, *args):
        return subprocess.run([sys.executable, str(SCRIPT), *args], cwd=self.root,
                              capture_output=True, text=True)

    def test_unchanged_payload_passes(self):
        self.assertEqual(self.check_guard().returncode, 0)

    def test_changed_payload_requires_new_version(self):
        (self.root / 'extension' / 'parsers.js').write_text('new\n')
        self.assertNotEqual(self.check_guard().returncode, 0)
        self.versions('0.2.21')
        self.assertEqual(self.check_guard().returncode, 0)

    def test_downgrade_and_mismatched_manifests_fail(self):
        (self.root / 'extension' / 'parsers.js').write_text('new\n')
        self.versions('0.2.19')
        self.assertNotEqual(self.check_guard().returncode, 0)
        self.versions('0.2.21', '0.2.20')
        self.assertNotEqual(self.check_guard().returncode, 0)

    def test_current_release_tag_does_not_hide_unbumped_payload(self):
        (self.root / 'extension' / 'parsers.js').write_text('new\n')
        self.git('add', '.')
        self.git('commit', '-qm', 'new payload with unchanged extension version')
        self.git('tag', 'v0.1.66')
        self.assertEqual(self.check_guard().returncode, 0)
        rejected = self.check_guard('--release-tag', 'v0.1.66')
        self.assertNotEqual(rejected.returncode, 0)
        self.assertIn('extension changed since v0.1.65', rejected.stderr)
        self.versions('0.2.21')
        self.assertEqual(self.check_guard('--release-tag', 'v0.1.66').returncode, 0)

    def test_missing_baseline_fails_closed(self):
        self.git('tag', '-d', 'v0.1.65')
        self.assertNotEqual(self.check_guard().returncode, 0)


if __name__ == '__main__':
    unittest.main()
