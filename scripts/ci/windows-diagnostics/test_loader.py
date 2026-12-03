from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from loader import locate


class LoaderTest(unittest.TestCase):
    def test_scope_and_both_executable_layouts(self):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            log = root / "cargo.log"
            self.assertEqual(locate(log, root)[0], "native-log-unavailable")
            for layout in ("debug/deps", "debug/build/burrata/deadbeef/out"):
                executable = root / "src-tauri/target" / layout / "burrata_lib-deadbeef.exe"
                executable.parent.mkdir(parents=True)
                executable.touch()
                relative = str(executable.relative_to(root)).replace("/", "\\")
                running = f" Running unittests src\\lib.rs ({relative})\n"
                log.write_text(running + "assertion failed: left != right\n")
                self.assertEqual(locate(log, root)[0], "no-native-loader-status")
                status = "process didn't exit successfully: test.exe (exit code: 0xc0000135)\n"
                log.write_text(running + status)
                self.assertEqual(locate(log, root), ("loader-status-confirmed", executable))
                executable.unlink()
                self.assertEqual(locate(log, root)[0], "native-executable-unavailable")
            log.write_text("Running unittests src/lib.rs (../burrata_lib-deadbeef.exe)\n" + status)
            self.assertEqual(locate(log, root)[0], "native-executable-outside-approved-layout")
