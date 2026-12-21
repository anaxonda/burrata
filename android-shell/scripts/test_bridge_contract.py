"""Offline declaration checks. Runtime origin handling needs Android instrumentation."""
from pathlib import Path
import re
import unittest
import xml.etree.ElementTree as ET

MAIN = Path(__file__).resolve().parents[1] / "gen/android/app/src/main"
ANDROID = "{http://schemas.android.com/apk/res/android}"


class BridgeContract(unittest.TestCase):
    def test_bridge_methods(self):
        methods = []
        for path in MAIN.rglob("*.kt"):
            source = path.read_text()
            annotations = re.findall(r"@(?:android\.webkit\.)?JavascriptInterface\b", source)
            names = re.findall(r"@(?:android\.webkit\.)?JavascriptInterface\s+fun\s+(\w+)", source)
            self.assertEqual(len(annotations), len(names), str(path))
            methods.extend(names)
        self.assertCountEqual(methods, [
            "keepScreenOn", "connectRemote", "scanQr", "remoteInfo", "forgetRemote",
            "outputRoute", "micAllowed", "requestMic", "batteryExempt",
            "requestBatteryExemption", "exportFolder", "clearExportFolder",
            "pickLibraryFolder", "pickBackupFile", "saveBackupFile", "pickFolder",
        ])

    def test_declared_components(self):
        application = ET.parse(MAIN / "AndroidManifest.xml").find("application")
        components = [
            (element.tag, element.get(ANDROID + "name"), element.get(ANDROID + "exported"))
            for element in application
            if element.tag in {"activity", "activity-alias", "service", "receiver", "provider"}
        ]
        self.assertCountEqual(components, [
            ("activity", ".MainActivity", "true"),
            ("activity", ".ProviderLoginActivity", "false"),
            ("service", ".PlaybackService", "false"),
            ("provider", "androidx.core.content.FileProvider", "false"),
        ])


if __name__ == "__main__":
    unittest.main()
