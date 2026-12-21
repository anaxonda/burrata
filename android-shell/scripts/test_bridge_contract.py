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
            "setBarsLight", "keepScreenOn", "connectRemote", "scanQr", "remoteInfo", "forgetRemote",
            "outputRoute", "micAllowed", "requestMic", "batteryExempt",
            "requestBatteryExemption", "exportFolder", "clearExportFolder",
            "pickLibraryFolder", "pickBackupFile", "saveBackupFile", "pickFolder",
        ])

    def test_bridge_is_origin_limited_by_navigation_and_remote_guards(self):
        """@JavascriptInterface cannot restrict origins: it is exposed to every frame of whatever the
        WebView shows. The origin limit is therefore (a) navigation: the WebView only loads the
        loopback daemon origin, or the one paired HTTPS host after a pinned connection, and (b) every
        method with a side effect that matters refuses while a remote host's page is shown.
        New bridge methods must be classified here."""
        source = (MAIN / "java/org/burrata/discovery/MainActivity.kt").read_text()
        body = source.split("inner class FolderBridge", 1)[1].split("private data class PartyBars", 1)[0]
        methods = {}
        for match in re.finditer(r"@android\.webkit\.JavascriptInterface\s+fun\s+(\w+)", body):
            start = match.end()
            nxt = body.find("@android.webkit.JavascriptInterface", start)
            methods[match.group(1)] = body[start: nxt if nxt != -1 else len(body)]
        guarded = {name for name, text in methods.items() if "remoteOrigin != null" in text}
        self.assertEqual(guarded, {
            "connectRemote", "scanQr", "forgetRemote", "outputRoute", "requestMic",
            "requestBatteryExemption", "clearExportFolder", "pickLibraryFolder", "pickBackupFile", "saveBackupFile",
            "pickFolder",
        })
        # Reachable from a paired remote page by design or with only cosmetic/read-only effect.
        # KNOWN GAP (low): the bridge cannot be limited to one origin or frame (addJavascriptInterface
        # reaches every frame the WebView shows); the methods left open only read state or change bar
        # colours / keep-screen-on, which the other Burrata UI legitimately uses.
        self.assertEqual(set(methods) - guarded, {
            "setBarsLight", "keepScreenOn", "remoteInfo", "micAllowed", "batteryExempt",
            "exportFolder",
        })
        # Navigation: loopback daemon origin only (plus the pinned paired https host).
        self.assertIn('val origin = "http://$addr"', source)
        self.assertIn('if (target.toString().startsWith(origin)) return false', source)
        self.assertIn('"${target.scheme}://${target.authority}" == origin', source)
        self.assertIn("handler.cancel()", source)  # every other certificate error is refused
        lib = (Path(__file__).resolve().parents[1] / "src/lib.rs").read_text()
        self.assertIn('target.scheme() == "https"', lib)
        self.assertIn("allowed_nav.iter().any(|o| origin == *o)", lib)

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
