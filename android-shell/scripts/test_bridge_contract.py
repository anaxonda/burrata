"""Offline declaration checks. Runtime origin handling needs Android instrumentation."""
from pathlib import Path
import re
import unittest
import xml.etree.ElementTree as ET

MAIN = Path(__file__).resolve().parents[1] / "gen/android/app/src/main"
ANDROID = "{http://schemas.android.com/apk/res/android}"


class BridgeContract(unittest.TestCase):
    def test_bridge_methods(self):
        for path in MAIN.rglob("*"):
            if path.suffix in {".kt", ".java"}:
                self.assertNotIn("addJavascriptInterface", path.read_text(), str(path))
        root = MAIN / "java/org/burrata/discovery"
        source = (root / "MainActivity.kt").read_text()
        rules = (root / "BridgeOrigins.kt").read_text()
        self.assertIn('addr != "127.0.0.1:$port"', rules)
        self.assertIn('val local = "http://$addr"', rules)
        self.assertIn('pin != null && validRemoteOrigin(remote)', rules)
        self.assertEqual(re.findall(r"setOf\((.*?)\)", rules), ["local, remote", "local"])
        self.assertIn('return origin == "https://$host$suffix"', rules)
        self.assertEqual(source.count('addWebMessageListener(view, "BurrataAndroid"'), 1)
        self.assertIn("installBridge(webView)", source.split("override fun onWebViewCreate")[1].split("override fun")[0])
        self.assertIn("installBridge(view)", source.split("private fun showReattachedUi")[1].split("override fun onDestroy")[0])
        self.assertNotIn("*", rules)
        self.assertIn("bridgeOrigins(addr, remoteOrigin, remoteFingerprint)", source)
        self.assertIn('addWebMessageListener(view, "BurrataAndroid", rules)', source)
        self.assertIn("if (!isMainFrame || generation != bridgeGeneration", source)
        listener = source.split("private fun installBridge")[1].split("private inner class FolderBridge")[0]
        self.assertRegex(listener, r"if \(!WebViewFeature.isFeatureSupported\(WebViewFeature.WEB_MESSAGE_LISTENER\)\) \{[^}]*return")
        self.assertIn("return@addWebMessageListener", listener.split("if (!isMainFrame")[1].splitlines()[0])
        self.assertIn("installBridge(view)", source.split("private fun leaveRemote()")[1].split("private inner class FolderBridge")[0])
        self.assertIn("installBridge(view)", source.split("fun connectRemote")[1].split("fun scanQr")[0])

    def test_bridge_is_origin_limited_by_navigation_and_remote_guards(self):
        source = (MAIN / "java/org/burrata/discovery/MainActivity.kt").read_text()
        body = source.split("inner class FolderBridge", 1)[1].split("private data class PartyBars", 1)[0]
        methods = dict(re.findall(r"^    fun (\w+)(.*?)(?=^    fun |\Z)", body, re.M | re.S))
        dispatch = re.findall(r'"(\w+)" -> (?:\{ )?bridge\.(\w+)\(', source)
        self.assertCountEqual(dispatch, [(name, name) for name in methods])
        policy = (MAIN / "java/org/burrata/discovery/BridgeRequests.kt").read_text().split("fun remoteAllowed")[1]
        allowed = set(re.findall(r'"(\w+)"', policy))
        self.assertEqual(allowed, {"setBarsLight", "keepScreenOn", "remoteInfo", "forgetRemote", "searchLyrics"})
        self.assertIn("else -> false", policy)
        self.assertIn("remoteOrigin != null && !remoteAllowed(method)", source.split("val method = request")[1].split("val kind")[0])
        self.assertEqual(set(methods) - allowed, {
            "connectRemote", "scanQr", "outputRoute", "requestMic", "micAllowed", "batteryExempt",
            "requestBatteryExemption", "clearExportFolder", "pickLibraryFolder", "pickBackupFile", "saveBackupFile",
            "pickFolder", "exportFolder",
        })
        # Navigation: loopback daemon origin only (plus the pinned paired https host).
        self.assertIn('val origin = "http://$addr"', source)
        self.assertIn('if ("${target.scheme}://${target.authority}" == origin) return false', source)
        self.assertIn('"${target.scheme}://${target.authority}" == origin', source)
        self.assertIn("handler.cancel()", source)  # every other certificate error is refused
        lib = (Path(__file__).resolve().parents[1] / "src/lib.rs").read_text()
        self.assertIn('target.scheme() == "https"', lib)
        self.assertIn("allowed_nav.iter().any(|o| origin == *o)", lib)

    def test_trusted_cert_also_requires_pin(self):
        source = (MAIN / "java/org/burrata/discovery/MainActivity.kt").read_text()
        listener = source.split("private fun installBridge")[1].split("private inner class FolderBridge")[0]
        self.assertIn("fingerprint(view.certificate)", listener.split("when (")[0])
        self.assertIn("remoteVerified", listener)
        finished = source.split("override fun onPageFinished")[1].split("inner.onPageFinished")[0]
        self.assertRegex(finished, r"(?s)matchesPin.*if \(remoteVerified\).*bridge-ready")
        gate = listener.split("val method = request")[0]
        self.assertRegex(gate, r'(?s)!remoteVerified.*!matchesPin.*respond\(failure\("not-ready"\)\).*return@addWebMessageListener')
        self.assertIn("remoteVerified = false", source.split("override fun onPageStarted")[1].split("inner.onPageStarted")[0])

    def test_document_bound_results(self):
        source = (MAIN / "java/org/burrata/discovery/MainActivity.kt").read_text()
        self.assertNotRegex(source, r"__burrata(?:Backup|FolderPicked|QrScanned|MicResult)")
        for start in ("override fun onPageStarted", "override fun onDestroy", "private fun installBridge"):
            self.assertIn("requests.invalidate()", source.split(start)[1].split("    }")[0])
        self.assertNotIn("result is Unit", source)
        self.assertIn("activityResultRegistry.register", source)
        self.assertIn("POST_NOTIFICATIONS), NOTIFICATION_REQUEST", source)
        self.assertNotIn("override fun onRequestPermissionsResult", source)
        self.assertIn("UUID.randomUUID()", source)
        self.assertIn("ui.post { request.finish(out) }", source)
        self.assertIn("if (request.current) request.finish(out) else staged?.let(::discardImport)", source)
        self.assertIn('respond(failure("busy"))', source)
        self.assertIn('respond(failure("refused"))', source)

    def test_backup_copy_ownership(self):
        source = (MAIN / "java/org/burrata/discovery/MainActivity.kt").read_text()
        backup = source.split("private fun importResult")[1].split("private fun failure")[0]
        self.assertNotIn("dir.listFiles()", backup)
        self.assertIn("request.stageImport(", backup)
        self.assertEqual(backup.count("request.copyBackup("), 2)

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
