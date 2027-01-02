#!/usr/bin/env python3
"""Focused tests for installed smoke runner path handling."""
import importlib.util
from contextlib import closing, ExitStack
from unittest.mock import patch, Mock, mock_open
import os
import pathlib
import json
import subprocess
import plistlib
import sqlite3
import tempfile
import unittest
import math
import struct


SCRIPT = pathlib.Path(__file__).with_name("smoke-installed.py")
SPEC = importlib.util.spec_from_file_location("smoke_installed", SCRIPT)
smoke = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(smoke)
RUNTIME_SPEC = importlib.util.spec_from_file_location(
    "appimage_runtime", SCRIPT.with_name("prepare-appimage-config.py"))
runtime = importlib.util.module_from_spec(RUNTIME_SPEC)
assert RUNTIME_SPEC.loader is not None
RUNTIME_SPEC.loader.exec_module(runtime)
RECEIPT_SPEC = importlib.util.spec_from_file_location(
    "ci_live_receipt", SCRIPT.with_name("ci-live-receipt.py"))
receipt = importlib.util.module_from_spec(RECEIPT_SPEC)
assert RECEIPT_SPEC.loader is not None
RECEIPT_SPEC.loader.exec_module(receipt)


class NativeHostSmokeTests(unittest.TestCase):
    def test_installed_check_sends_the_current_companion_handshake(self) -> None:
        resource_root = pathlib.Path("fixture-resources")
        target = "fixture-target"

        def answer(command, *, timeout, env, input_bytes):
            length, = struct.unpack_from("<I", input_bytes)
            self.assertEqual(length, len(input_bytes) - 4)
            self.assertEqual(json.loads(input_bytes[4:]), {
                "type": "heartbeat",
                "providerProtocolVersion": 0,
                "providerCapabilities": ["structuredArtistCreditsV1", "spotifyTrackCreditsV1"],
            })
            reply = b'{"ok":true}'
            return subprocess.CompletedProcess(command, 0, struct.pack("<I", len(reply)) + reply)

        with patch.object(smoke, "run", side_effect=answer):
            self.assertEqual(smoke.native_host_check(resource_root, target, {})["heartbeat"], "accepted")

    def test_installed_check_rejects_an_outdated_helper(self) -> None:
        reply = b'{"ok":false,"error":"Invalid native request"}'
        response = subprocess.CompletedProcess([], 0, struct.pack("<I", len(reply)) + reply)
        with patch.object(smoke, "run", return_value=response):
            with self.assertRaisesRegex(smoke.SmokeFailure, "heartbeat was not accepted"):
                smoke.native_host_check(pathlib.Path("fixture-resources"), "fixture-target", {})


class UiControlEnvironmentTests(unittest.TestCase):
    def test_fresh_smoke_profile_allows_ui_tools(self) -> None:
        with tempfile.TemporaryDirectory() as root:
            home = pathlib.Path(root)
            env = smoke.platform_environment(home, home / "data")
        self.assertEqual(env["BURRATA_AUTOMATION_UI_CONTROL"], "1")


class CanonicalTempRootTests(unittest.TestCase):
    def test_symlinked_temp_root_resolves_before_app_launch(self) -> None:
        with tempfile.TemporaryDirectory(prefix="burrata-path-test-") as directory:
            root = pathlib.Path(directory)
            real = root / "real"
            alias = root / "alias"
            real.mkdir()
            try:
                alias.symlink_to(real, target_is_directory=True)
            except (NotImplementedError, OSError) as error:
                self.skipTest(f"directory symlinks unavailable: {error}")

            canonical = smoke.canonical_temp_root(alias)
            self.assertEqual(canonical, real.resolve(strict=True))
            self.assertFalse(canonical.is_symlink())


class AppImageTests(unittest.TestCase):
    def test_extracts_and_launches_wrapper_instead_of_bypassing_its_runtime(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            installer = root / "Burrata.AppImage"
            installer.write_bytes(b"fixture")

            def extract(command, **kwargs):
                if command[0] == "ldd":
                    self.assertEqual(command[1], "-r")
                    return subprocess.CompletedProcess(command, 0, stdout=b"", stderr=b"")
                self.assertEqual(command, [str(installer), "--appimage-extract"])
                appdir = kwargs["cwd"] / "squashfs-root"
                mcp = appdir / "usr/lib/Burrata/resources/mcp/server.cjs"
                mcp.parent.mkdir(parents=True)
                mcp.write_text("fixture")
                (appdir / "AppRun").write_text("fixture")
                return subprocess.CompletedProcess(command, 0)

            with patch.object(smoke.subprocess, "run", side_effect=extract):
                app, resources, package = smoke.install_linux(installer, root)
            self.assertEqual(app.name, "AppRun")
            self.assertEqual(resources, app.parent / "usr/lib/Burrata/resources")
            self.assertIsNone(package)

    def test_incomplete_appimage_cannot_pass_installation(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            with patch.object(smoke.subprocess, "run", return_value=subprocess.CompletedProcess([], 0)):
                with self.assertRaises(smoke.SmokeFailure):
                    smoke.install_linux(root / "Burrata.AppImage", root)


class PrivateLinuxAudioTests(unittest.TestCase):
    def test_private_endpoint_replaces_inherited_server_without_global_daemon_commands(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory).resolve()
            env = {"PULSE_SERVER": "unix:/user/audio", "PATH": "/bin"}
            process = Mock()
            process.poll.return_value = None
            ready = subprocess.CompletedProcess([], 0, b"0\tburrata_smoke\tmodule-null-sink.c\ts16le\tIDLE\n", b"")
            with patch.object(smoke.shutil, "which", side_effect=lambda name: '/bin/' + name), \
                 patch.object(smoke.subprocess, "Popen", return_value=process) as launch, \
                 patch.object(smoke, "run", return_value=ready) as run:
                self.assertIs(smoke.start_linux_audio(env, root), process)
            command = launch.call_args.args[0]
            self.assertIn("--use-pid-file=no", command)
            self.assertIn("-n", command)
            self.assertTrue(any("norewinds=1" in value for value in command))
            self.assertNotIn("--start", command)
            self.assertNotIn("--kill", command)
            self.assertEqual(env["PULSE_SERVER"], 'unix:' + str(root / 'pulse-runtime/native'))
            self.assertTrue(launch.call_args.kwargs["start_new_session"])
            self.assertEqual(run.call_args.kwargs["env"]["PULSE_SERVER"], env["PULSE_SERVER"])

    def test_failed_private_server_stops_only_its_owned_process(self):
        with tempfile.TemporaryDirectory() as directory:
            process = Mock()
            process.poll.return_value = 1
            root = pathlib.Path(directory)
            with patch.object(smoke.shutil, "which", return_value='/bin/tool'), \
                 patch.object(smoke.subprocess, "Popen", return_value=process), \
                 patch.object(smoke, "stop_process") as stop:
                with self.assertRaisesRegex(smoke.SmokeFailure, "did not become ready"):
                    smoke.start_linux_audio({}, root)
                stop.assert_called_once_with(process, root)


class AppImageRuntimeTests(unittest.TestCase):
    def test_runtime_collection_does_not_require_gstreamer_development_metadata(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            libdir = root / 'lib'
            libdir.mkdir()
            (libdir / 'gstreamer-1.0').mkdir()
            pixbuf = root / 'loaders'
            pixbuf.mkdir()
            for names in runtime.ROOT_LIBRARIES.values():
                for name in names:
                    (libdir / name).write_bytes(b'fixture')
            gst = libdir / 'libgstreamer-1.0.so.0'
            gst.write_bytes(b'fixture')

            def pkg(package, variable):
                if package == 'gstreamer-1.0':
                    raise subprocess.CalledProcessError(1, ['pkg-config', package])
                return str(pixbuf if variable == 'gdk_pixbuf_moduledir' else libdir)

            with patch.object(runtime, 'pkg_variable', side_effect=pkg), patch.object(
                    runtime.subprocess, 'check_output', return_value=f'libgstreamer-1.0.so.0 => {gst} (0x1234)'):
                files = runtime.configuration()['bundle']['linux']['appimage']['files']
            self.assertEqual(files['/usr/lib/libgstreamer-1.0.so.0'], str(gst.resolve()))

    def test_dependency_closure_keeps_cairo_and_glib_but_leaves_host_drivers_alone(self):
        found = runtime.dependencies("""
          libcairo.so.2 => /build/lib/libcairo.so.2 (0x1234)
          libglib-2.0.so.0 => /build/lib/libglib-2.0.so.0 (0xabcd)
          libc.so.6 => /build/lib/libc.so.6 (0x1111)
          libGL.so.1 => /build/lib/libGL.so.1 (0x2222)
          libasound.so.2 => /build/lib/libasound.so.2 (0x3333)
        """)
        self.assertEqual(set(found), {"libcairo.so.2", "libglib-2.0.so.0"})

    def test_missing_dependency_fails_instead_of_falling_back_to_packagers_runtime(self):
        with self.assertRaises(ValueError):
            runtime.dependencies("libcairo.so.2 => not found")

    def test_conflicting_sonames_cannot_silently_mix_ui_runtimes(self):
        with self.assertRaises(ValueError):
            runtime.dependencies("libglib-2.0.so.0 => /first/libglib.so (0x1234)\n"
                                 "libglib-2.0.so.0 => /second/libglib.so (0x5678)")


class MacosTransportSecurityTests(unittest.TestCase):
    def _write_bundle(self, info: dict) -> pathlib.Path:
        temp = tempfile.TemporaryDirectory(prefix="burrata-ats-test-")
        self.addCleanup(temp.cleanup)
        app = pathlib.Path(temp.name) / "Burrata.app"
        contents = app / "Contents"
        contents.mkdir(parents=True)
        with (contents / "Info.plist").open("wb") as stream:
            plistlib.dump(info, stream)
        return app

    def test_installed_plist_accepts_only_loopback_http_exception(self) -> None:
        app = self._write_bundle({
            "NSAppTransportSecurity": {
                "NSExceptionDomains": {
                    "127.0.0.1": {"NSExceptionAllowsInsecureHTTPLoads": True},
                },
            },
        })
        self.assertEqual(
            smoke.macos_transport_security_check(app),
            {"loopbackHttpException": "127.0.0.1", "broadExemptions": "absent"},
        )

    def test_installed_plist_rejects_broad_or_other_domain_exemptions(self) -> None:
        cases = [
            {"NSAllowsArbitraryLoads": True},
            {"NSAllowsLocalNetworking": True},
            {"NSExceptionDomains": {
                "127.0.0.1": {"NSExceptionAllowsInsecureHTTPLoads": True},
                "localhost": {"NSExceptionAllowsInsecureHTTPLoads": True},
            }},
        ]
        for ats in cases:
            with self.subTest(ats=ats):
                app = self._write_bundle({"NSAppTransportSecurity": ats})
                with self.assertRaises(smoke.SmokeFailure):
                    smoke.macos_transport_security_check(app)

    def _run_installed_bundle_smoke(self, app_bundle: pathlib.Path, *, audio_failure=None):
        executable = app_bundle / "Contents/MacOS/burrata"
        executable.parent.mkdir(parents=True)
        executable.write_bytes(b"synthetic application executable")
        resources = app_bundle / "Contents/Resources"
        resources.mkdir()
        installer = app_bundle.parent / "Burrata.dmg"
        installer.write_bytes(b"synthetic installer")
        evidence_path = app_bundle.parent / "smoke-evidence.json"
        with ExitStack() as patches:
            patches.enter_context(patch.object(smoke.sys, "platform", "darwin"))
            patches.enter_context(patch.object(smoke.sys, "argv", [
                str(SCRIPT), "--installer", str(installer), "--evidence", str(evidence_path),
            ]))
            patches.enter_context(patch.object(smoke, "install_macos",
                                               return_value=(executable, resources, str(app_bundle))))
            for name in ["run", "stop_process", "bundled_tool_checks", "bundled_media_checks",
                         "wait_for_app", "native_host_check", "run_mcp_status", "run_mcp_native_audio"]:
                mocked = patches.enter_context(patch.object(smoke, name, return_value={}))
                if name == "run_mcp_native_audio" and audio_failure is not None:
                    mocked.side_effect = audio_failure
            patches.enter_context(patch.object(smoke, "build_native_audio_fixture",
                                               return_value={"trackId": "local:fixture"}))
            launch = patches.enter_context(patch.object(smoke, "launch_app"))
            status = smoke.main()
            launches = launch.call_args_list
        evidence = __import__("json").loads(evidence_path.read_text())
        return status, evidence, launches, executable

    def test_main_checks_installed_bundle_while_launching_its_executable(self) -> None:
        app = self._write_bundle({
            "NSAppTransportSecurity": {
                "NSExceptionDomains": {
                    "127.0.0.1": {"NSExceptionAllowsInsecureHTTPLoads": True},
                },
            },
        })
        status, evidence, launches, executable = self._run_installed_bundle_smoke(app)
        self.assertEqual(status, 0)
        self.assertEqual(evidence["status"], "passed")
        self.assertEqual(evidence["checks"]["transportSecurity"],
                         {"loopbackHttpException": "127.0.0.1", "broadExemptions": "absent"})
        self.assertEqual(len(launches), 1)
        self.assertEqual(launches[0].args[0], executable)

    def test_main_retains_audio_failure_diagnostics_without_marking_smoke_passed(self) -> None:
        app = self._write_bundle({"NSAppTransportSecurity": {"NSExceptionDomains": {
            "127.0.0.1": {"NSExceptionAllowsInsecureHTTPLoads": True},
        }}})
        failure = smoke.SmokeFailure("Native audio", "Native audio clock did not advance by 0.5 seconds")
        failure.diagnostics = {"first": {"media": {"currentTime": 0.2}}, "second": {"media": {"currentTime": 0.2}}}
        status, evidence, _, _ = self._run_installed_bundle_smoke(app, audio_failure=failure)
        self.assertEqual(status, 1)
        self.assertEqual(evidence["status"], "failed")
        self.assertEqual(evidence["checks"]["nativeAudio"]["status"], "failed")
        self.assertEqual(evidence["checks"]["nativeAudio"]["diagnostics"], failure.diagnostics)
        self.assertEqual(evidence["checks"]["nativeAudio"]["mediaLogTail"], {"stderr": [], "stdout": []})

    def test_main_rejects_broad_installed_bundle_ats_before_launch(self) -> None:
        app = self._write_bundle({
            "NSAppTransportSecurity": {
                "NSExceptionDomains": {
                    "127.0.0.1": {"NSExceptionAllowsInsecureHTTPLoads": True},
                },
                "NSAllowsArbitraryLoads": True,
            },
        })
        status, evidence, launches, _ = self._run_installed_bundle_smoke(app)
        self.assertEqual(status, 1)
        self.assertEqual(evidence["failedStage"], "macOS ATS")
        self.assertEqual(evidence["error"], "broad ATS transport exemption is present")
        self.assertEqual(launches, [])


class InstalledNativeAudioTests(unittest.TestCase):
    def test_builder_requires_aac_long_enough_for_all_steady_windows(self) -> None:
        for duration in (4.0, 12.0):
            with self.subTest(duration=duration), tempfile.TemporaryDirectory() as directory:
                root = pathlib.Path(directory)
                target = "synthetic-target"
                tools = root / "resources/tools" / target
                tools.mkdir(parents=True)
                ext = ".exe" if smoke.sys.platform == "win32" else ""
                for name in ("ffmpeg", "ffprobe"):
                    (tools / (name + ext)).write_bytes(b"fixture-tool")

                def command(args, **kwargs):
                    if pathlib.Path(args[0]).name == "ffmpeg" + ext:
                        pathlib.Path(args[-1]).write_bytes(b"synthetic-aac")
                        return subprocess.CompletedProcess(args, 0, b"", b"")
                    payload = {"streams": [{"codec_name": "aac"}], "format": {"duration": str(duration)}}
                    return subprocess.CompletedProcess(args, 0, json.dumps(payload).encode(), b"")

                with patch.object(smoke, "run", side_effect=command):
                    if duration == 4.0:
                        with self.assertRaisesRegex(smoke.SmokeFailure, "too short"):
                            smoke.build_native_audio_fixture(root / "resources", target, {}, root, root / "data")
                        self.assertFalse((root / "data/burrata.sqlite").exists())
                    else:
                        result = smoke.build_native_audio_fixture(root / "resources", target, {}, root, root / "data")
                        self.assertEqual(result["durationSeconds"], 12.0)


    def test_fixture_registration_is_local_and_stores_track_asset_membership(self) -> None:
        with tempfile.TemporaryDirectory(prefix="burrata-native-audio-") as directory:
            root = pathlib.Path(directory)
            app_data = root / "data" / "org.burrata.discovery"
            audio = root / "fixture" / "tone.m4a"
            audio.parent.mkdir()
            audio.write_bytes(b"synthetic-aac-fixture")
            closed = []
            class TrackedConnection(sqlite3.Connection):
                def close(self):
                    closed.append(True)
                    super().close()
            connect = sqlite3.connect
            with patch.object(smoke.sqlite3, "connect",
                              side_effect=lambda *a, **kw: connect(*a, factory=TrackedConnection, **kw)):
                fixture = smoke.register_native_audio_fixture(app_data, audio, 4.0, root)
            self.assertEqual(closed, [True], "fixture registration must release its SQLite handle")
            with closing(sqlite3.connect(app_data / "burrata.sqlite")) as connection:
                listing = connection.execute(
                    "SELECT provider,provider_id,recording_id,source_url,metadata FROM catalog_listings"
                ).fetchone()
                asset = connection.execute(
                    "SELECT recording_id,path,hash,payload FROM local_assets"
                ).fetchone()
            self.assertEqual(listing[0], "local")
            self.assertEqual(listing[1], listing[2].removeprefix("local:"))
            self.assertEqual(listing[2], fixture["trackId"])
            self.assertTrue(pathlib.Path(asset[1]).resolve(strict=True).is_relative_to(root.resolve(strict=True)))
            self.assertEqual(asset[0], listing[2])
            self.assertEqual(asset[2], listing[1])
            self.assertEqual(__import__("json").loads(asset[3])["track"]["assetId"],
                             __import__("json").loads(listing[4])["assetId"])

    def test_fixture_registration_accepts_canonicalized_temporary_alias(self) -> None:
        with tempfile.TemporaryDirectory(prefix="burrata-fixture-alias-") as directory:
            real = pathlib.Path(directory) / "real"
            real.mkdir()
            alias = pathlib.Path(directory) / "alias"
            try:
                alias.symlink_to(real, target_is_directory=True)
            except (NotImplementedError, OSError) as error:
                self.skipTest(f"directory symlinks unavailable: {error}")
            audio = alias / "tone.m4a"
            audio.write_bytes(b"synthetic-aac-fixture")
            smoke.register_native_audio_fixture(alias / "data", audio, 4.0, alias)
            with closing(sqlite3.connect(real / "data" / "burrata.sqlite")) as connection:
                saved = pathlib.Path(connection.execute("SELECT path FROM local_assets").fetchone()[0])
            self.assertEqual(saved, audio.resolve(strict=True))
            self.assertTrue(saved.is_relative_to(alias.resolve(strict=True)))




class InstalledMcpEntrypointTests(unittest.TestCase):
    def test_status_checker_forwards_main_mcp_arguments(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            app = root / "burrata"
            app.write_bytes(b"fixture")
            payload = {"initialized": True, "statusRunning": True}
            completed = subprocess.CompletedProcess([], 0, json.dumps(payload).encode(), b"")
            with patch.object(smoke.shutil, "which", return_value="node"), patch.object(smoke, "run", return_value=completed) as run:
                self.assertEqual(smoke.run_mcp_status(root, "target", root / "automation.json", {},
                                                     command=app, command_args=("--mcp",)), payload)
            self.assertEqual(run.call_args.args[0][-3:], [app, root / "automation.json", "--mcp"])

    def test_status_checker_retains_the_configured_resource_helper(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            helper = root / "tools/target" / ("burrata-mcp.exe" if smoke.sys.platform == "win32" else "burrata-mcp")
            helper.parent.mkdir(parents=True)
            helper.write_bytes(b"fixture")
            completed = subprocess.CompletedProcess([], 0, b'{"initialized":true}', b"")
            with patch.object(smoke.shutil, "which", return_value="node"), patch.object(smoke, "run", return_value=completed) as run:
                smoke.run_mcp_status(root, "target", root / "automation.json", {})
            self.assertEqual(run.call_args.args[0][-2:], [helper, root / "automation.json"])

    def test_checks_linux_sibling_appimage_and_windows_shipped_commands(self):
        for platform, application, console in [
            ("linux", "usr/bin/burrata", "usr/bin/burrata-mcp"),
            ("linux", "AppRun", "usr/bin/burrata-mcp"),
            ("win32", "Burrata.exe", "burrata-mcp.exe"),
        ]:
            with self.subTest(platform=platform, application=application), tempfile.TemporaryDirectory() as directory:
                root = pathlib.Path(directory)
                app, helper = root / application, root / console
                app.parent.mkdir(parents=True, exist_ok=True)
                helper.parent.mkdir(parents=True, exist_ok=True)
                app.write_bytes(b"fixture")
                helper.write_bytes(b"fixture")
                with patch.object(smoke.sys, "platform", platform), patch.object(smoke, "run_mcp_status", return_value={"initialized": True}) as status:
                    result = smoke.run_mcp_entrypoints(app, root / "resources", "target", root / "automation.json", {})
                self.assertEqual(status.call_count, 2)
                self.assertEqual(status.call_args_list[0].kwargs, {"command": app, "command_args": ("--mcp",)})
                self.assertEqual(status.call_args_list[1].kwargs, {"command": helper})
                self.assertEqual(len(result["shippedConsole"]), 1)

    def test_main_entrypoint_is_checked_when_no_extra_console_is_shipped(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            app = root / "Burrata.app/Contents/MacOS/burrata"
            app.parent.mkdir(parents=True)
            app.write_bytes(b"fixture")
            with patch.object(smoke.sys, "platform", "darwin"), patch.object(smoke, "run_mcp_status", return_value={"initialized": True}) as status:
                result = smoke.run_mcp_entrypoints(app, root / "resources", "target", root / "automation.json", {})
            self.assertEqual(status.call_count, 1)
            self.assertEqual(status.call_args.kwargs, {"command": app, "command_args": ("--mcp",)})
            self.assertEqual(result["shippedConsole"], [])

    def test_a_failed_shipped_console_cannot_be_hidden_by_working_resource_helper(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            app, helper = root / "burrata", root / "burrata-mcp"
            app.write_bytes(b"fixture")
            helper.write_bytes(b"fixture")
            failure = smoke.SmokeFailure("mcp", "shipped command could not initialize")
            with patch.object(smoke.sys, "platform", "linux"), patch.object(smoke, "run_mcp_status", side_effect=[{"initialized": True}, failure]):
                with self.assertRaises(smoke.SmokeFailure):
                    smoke.run_mcp_entrypoints(app, root / "resources", "target", root / "automation.json", {})


class InstalledNativeOutputEvidenceTests(unittest.TestCase):
    def run_payload(self, payload):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            target = "synthetic-target"
            tools = root / "tools" / target
            tools.mkdir(parents=True)
            (tools / ("burrata-mcp.exe" if smoke.sys.platform == "win32" else "burrata-mcp")).write_bytes(b"fixture")
            result = subprocess.CompletedProcess([], 0, json.dumps(payload).encode(), b"")
            with patch.object(smoke.shutil, "which", return_value="node"), patch.object(smoke, "run", return_value=result):
                return smoke.run_mcp_native_audio(root, target, root / "automation.json", {}, "local:fixture")

    def test_clock_or_launch_alone_cannot_pass(self):
        for payload in [{"status":"sampled","engine":"native","position":100}, {"status":"failed"}, {"status":"sampled","engine":"webview"}]:
            with self.assertRaises(smoke.SmokeFailure):
                self.run_payload(payload)

    def test_requires_complete_native_stereo_measurements(self):
        payload = {"status":"sampled","engine":"native","channels":2,"capturedSeconds":3,"measurements":[{"rms":.1},{"rms":.1}]}
        self.assertEqual(self.run_payload(payload), payload)
        payload["channels"] = 1
        with self.assertRaises(smoke.SmokeFailure): self.run_payload(payload)

    def test_platform_log_tail_is_bounded_and_sensitive_lines_are_fully_redacted(self) -> None:
        with tempfile.TemporaryDirectory(prefix="burrata-audio-log-") as directory:
            path = pathlib.Path(directory) / "app.log"
            path.write_text("ignored untrusted metadata\n" + "GStreamer pipeline waiting for clock\n" * 100 + "WebKit failed https://private.invalid/?token=url-secret\nALSA token=token-secret\nPulseAudio file:///tmp/path-secret\nGStreamer " + "x" * 1000)
            lines = smoke.safe_media_log_tail(path)
            self.assertLessEqual(len(lines), 20)
            self.assertTrue(all(len(line) <= 200 for line in lines))
            encoded = json.dumps(lines)
            for secret in ("private.invalid", "url-secret", "token-secret", "path-secret", "untrusted metadata"):
                self.assertNotIn(secret, encoded)
            self.assertIn("[redacted media diagnostic line]", lines)
            self.assertIn("GStreamer pipeline waiting for clock", lines)


class LinuxAudioDiagnosticTests(unittest.TestCase):
    def test_sink_diagnostics_keep_only_availability_and_bounded_state_counts(self) -> None:
        info = subprocess.CompletedProcess([], 0, b"Server String: /private/server\nCookie: token-secret\nDefault Sink: private-sink-name\n", b"")
        sinks = subprocess.CompletedProcess([], 0, b"1\tprivate-sink-name\tdriver\ts16le 2ch 44100Hz\tIDLE\n2\tother-private-name\tdriver\ts16le 2ch 44100Hz\tRUNNING\n", b"")
        with patch.object(smoke.shutil, "which", return_value="synthetic-pactl"), patch.object(smoke, "run", side_effect=[info, sinks]) as runner:
            diagnostics = smoke.linux_audio_diagnostics({"PATH": "/usr/bin"})
        self.assertIs(diagnostics["serverReachable"], True)
        self.assertIs(diagnostics["defaultSinkPresent"], True)
        self.assertEqual(diagnostics["sinkCount"], 2)
        self.assertEqual(diagnostics["sinkStates"], {"RUNNING": 1, "IDLE": 1, "SUSPENDED": 0, "UNKNOWN": 0})
        for value in ("private", "token-secret", "server", "sink-name"):
            self.assertNotIn(value, json.dumps(diagnostics).replace("serverReachable", ""))
        self.assertEqual(runner.call_args_list[0].kwargs["env"]["LC_ALL"], "C")
        self.assertEqual(runner.call_args_list[0].kwargs["timeout"], 5)

    def test_missing_or_unreachable_pulse_server_is_diagnostic_only(self) -> None:
        with patch.object(smoke.shutil, "which", return_value=None):
            self.assertEqual(smoke.linux_audio_diagnostics({}), {"available": False})
        failed = subprocess.CompletedProcess([], 1, b"", b"Authorization cookie=secret")
        with patch.object(smoke.shutil, "which", return_value="synthetic-pactl"), patch.object(smoke, "run", return_value=failed):
            diagnostics = smoke.linux_audio_diagnostics({})
        self.assertIs(diagnostics["serverReachable"], False)
        self.assertIs(diagnostics["sinkListingSucceeded"], False)
        self.assertEqual(diagnostics["sinkCount"], 0)
        self.assertNotIn("secret", json.dumps(diagnostics))


class ActualMonitorAssessmentTests(unittest.TestCase):
 @classmethod
 def setUpClass(cls):
  rate=44100;data=bytearray()
  for i in range(int(5.4*rate)):
   t=i/rate
   left,right=(.15*math.sin(math.tau*440*t),.12*math.sin(math.tau*660*t)) if .4<=t<4.2 else (0,0)
   data.extend(struct.pack('<ff',left,right))
  cls.good=bytes(data)
 def assess(self,data=None,change=None):
  data=self.good if data is None else data
  control={'verified':True,'isolatedVirtualOutput':True,'ownedAppStream':True,'physicalHardware':False,'postPlayerGain':True,'remuteWhilePlaying':True,'remuteClockAdvanceSeconds':1.0,'sampleRate':44100,'channels':2,'bytes':len(data),'unmuteOffsetSeconds':.4,'remuteOffsetSeconds':4.2}
  if change:change(control)
  with tempfile.TemporaryDirectory() as td:
   p=pathlib.Path(td)/'monitor.f32le';p.write_bytes(data);return smoke.assess_private_monitor(p,control)
 def test_actual_quiet_correct_stereo_remute_phases_pass(self):
  report=self.assess();self.assertGreaterEqual(report['verifiedToneSeconds'],3);self.assertGreaterEqual(report['remuteQuietSeconds'],.5);self.assertIs(report['postPlayerGain'],True)
 def test_muted_os_output_cannot_pass_on_good_mixer_tap_claim(self):
  with self.assertRaises(smoke.SmokeFailure):self.assess(bytes(len(self.good)))
 def test_swapped_lanes_fail(self):
  data=b''.join(struct.pack('<ff',right,left) for left,right in struct.iter_unpack('<ff',self.good))
  with self.assertRaises(smoke.SmokeFailure):self.assess(data)
 def test_gap_in_required_contiguous_output_fails(self):
  data=bytearray(self.good);data[int(2*44100)*8:int(2.1*44100)*8]=bytes(int(.1*44100)*8)
  with self.assertRaises(smoke.SmokeFailure):self.assess(bytes(data))
 def test_audible_initial_mute_or_final_remute_fails(self):
  for start,end in [(0,.2),(4.5,5.4)]:
   data=bytearray(self.good)
   for i in range(int(start*44100),int(end*44100)):struct.pack_into('<ff',data,i*8,.1,.1)
   with self.subTest(start=start),self.assertRaises(smoke.SmokeFailure):self.assess(bytes(data))
 def test_wrong_tone_fails(self):
  data=b''.join(struct.pack('<ff',(.15*math.sin(math.tau*880*i/44100) if .4<=i/44100<4.2 else 0),right) for i,(_,right) in enumerate(struct.iter_unpack('<ff',self.good)))
  with self.assertRaises(smoke.SmokeFailure):self.assess(data)
 def test_nonfinite_or_partial_frame_fails(self):
  bad=bytearray(self.good);struct.pack_into('<f',bad,8000,float('nan'))
  for data in [bytes(bad),self.good[:-1]]:
   with self.assertRaises(smoke.SmokeFailure):self.assess(data)
 def test_pre_tap_missing_route_timing_or_metadata_never_substitutes_for_os_capture(self):
  for key in ['postPlayerGain','ownedAppStream','verified','physicalHardware','bytes','unmuteOffsetSeconds','remuteOffsetSeconds']:
   with self.subTest(key=key),self.assertRaises(smoke.SmokeFailure):self.assess(change=lambda c:c.pop(key))
 def test_invalid_nonfinite_marker_or_short_interval_fails(self):
  for field,value in [('unmuteOffsetSeconds',float('nan')),('remuteOffsetSeconds',float('inf')),('unmuteOffsetSeconds',True),('remuteOffsetSeconds',2.0)]:
   with self.assertRaises(smoke.SmokeFailure):self.assess(change=lambda c:c.__setitem__(field,value))
 def test_file_and_byte_bounds(self):
  with self.assertRaises(smoke.SmokeFailure):self.assess(b'')
  with self.assertRaises(smoke.SmokeFailure):self.assess(bytes(44100*2*4*10+8))
 def test_remute_requires_still_playing_progress_not_pause_only_silence(self):
  for key,value in [('remuteWhilePlaying',False),('remuteWhilePlaying',None),('remuteClockAdvanceSeconds',None),('remuteClockAdvanceSeconds',float('nan')),('remuteClockAdvanceSeconds',0),('remuteClockAdvanceSeconds',True)]:
   with self.subTest(key=key,value=value),self.assertRaises(smoke.SmokeFailure):self.assess(change=lambda c:c.__setitem__(key,value))
 def test_nonlinux_private_mode_rejected_before_child_run(self):
  with patch.object(smoke.sys,'platform','darwin'),patch.object(smoke.shutil,'which',return_value='node'),patch.object(pathlib.Path,'is_file',return_value=True),patch.object(smoke,'run') as run:
   with self.assertRaises(smoke.SmokeFailure):smoke.run_mcp_native_audio(pathlib.Path('/r'),'target',pathlib.Path('/d'),{},'local:fixture',private_monitor={'tempRoot':'/tmp/fake'})
   run.assert_not_called()
@unittest.skipUnless(smoke.sys.platform == "linux", "Linux-only process-group recorder cleanup")
class OwnedCheckerTimeoutTests(unittest.TestCase):
 def test_exited_leader_and_term_ignoring_descendant_escalate_before_reaping(self):
  owner=dict(pid=777,pgid=777,sid=777,uid=1000,start=100,state='Z')
  descendant=dict(owner,pid=778,state='S',start=101)
  phase={'value':0}; child=Mock(pid=777); clock=iter(range(100))
  def rows(_):return [owner,descendant] if phase['value']<2 else ([] if phase['value']==3 else [owner])
  def kill(pid,sig):
   self.assertEqual(pid,777);child.wait.assert_not_called()
   phase['value']=1 if sig==smoke.signal.SIGTERM else 2
  def reap(**kw):
   self.assertEqual(phase['value'],2);phase['value']=3
  child.wait.side_effect=reap
  with patch.object(smoke,'owned_group_members',side_effect=rows),patch.object(smoke,'linux_process_identity',return_value=owner),patch.object(smoke.os,'killpg',side_effect=kill) as signal_group,patch.object(smoke.time,'monotonic',side_effect=lambda:next(clock)),patch.object(smoke.time,'sleep'):
   self.assertTrue(smoke.finish_owned_checker_group(child,owner))
  self.assertEqual([c.args for c in signal_group.call_args_list],[(777,smoke.signal.SIGTERM),(777,smoke.signal.SIGKILL)])
  child.wait.assert_called_once_with(timeout=3)
 def test_reused_leader_never_signalled(self):
  owner=dict(pid=777,pgid=777,sid=777,uid=1000,start=100,state='S')
  with patch.object(smoke,'owned_group_members',return_value=[owner]),patch.object(smoke,'linux_process_identity',return_value=dict(owner,start=200)),patch.object(smoke.os,'killpg') as kill:
   with self.assertRaises(smoke.SmokeFailure):smoke.finish_owned_checker_group(Mock(),owner)
   kill.assert_not_called()
 def test_foreign_session_or_uid_is_rejected(self):
  owner=dict(pid=777,pgid=777,sid=777,uid=1000,start=100,state='S')
  for change in [{'sid':1},{'uid':2},{'start':99}]:
   with self.assertRaises(smoke.SmokeFailure):smoke.check_owned_group_rows(owner,[dict(owner,pid=778,**change)])
 def test_clean_group_reaps_without_signal(self):
  owner=dict(pid=777,pgid=777,sid=777,uid=1000,start=100,state='Z');child=Mock()
  with patch.object(smoke,'owned_group_members',return_value=[]),patch.object(smoke.os,'killpg') as kill:
   self.assertFalse(smoke.finish_owned_checker_group(child,owner));kill.assert_not_called();child.wait.assert_called_once()





class NativeCheckerFailureEvidenceTests(unittest.TestCase):
 def test_static_failed_route_reason_reaches_smoke_failure_diagnostics(self):
  for platform,filename in [('linux','burrata-mcp'),('darwin','burrata-mcp'),('win32','burrata-mcp.exe')]:
   with self.subTest(platform=platform),tempfile.TemporaryDirectory() as directory:
    root=pathlib.Path(directory);target='test-target';tools=root/'tools'/target;tools.mkdir(parents=True);mcp=tools/filename;mcp.write_text('fixture')
    result=subprocess.CompletedProcess([],1,json.dumps({'status':'failed','error':'Owned private app route unavailable; never unmuted'}).encode(),b'ignored')
    with patch.object(smoke.sys,'platform',platform),patch.object(smoke.shutil,'which',return_value='/fake/node'),patch.object(smoke,'run',return_value=result) as runner:
     with self.assertRaises(smoke.SmokeFailure) as caught:smoke.run_mcp_native_audio(root,target,root/'automation.json',{},'local:fixture')
    runner.assert_called_once()
    self.assertEqual(runner.call_args.args[0][2],mcp)
    self.assertEqual(caught.exception.diagnostics,{'checkerExitCode':1,'checkerReason':'Owned private app route unavailable; never unmuted'})
 def test_untrusted_stdout_reason_paths_urls_and_tokens_are_not_exported(self):
  for reason in ['https://private.invalid/?sig=secret','/home/person/private.wav','cookie=secret',{'token':'secret'},'Owned private app route unavailable; never unmuted\nsecret']:
   evidence=smoke.native_checker_failure_evidence({'error':reason,'stdout':'secret'},1)
   self.assertEqual(evidence,{'checkerExitCode':1,'checkerReason':'unrecognized_or_absent'})


@unittest.skipUnless(smoke.sys.platform == "linux", "Fedora RPM transactions and POSIX installed paths; portable Native checker tests remain unskipped")
class RpmInstallationTests(unittest.TestCase):
    metadata = b"burrata\t0.1.25\t1\tx86_64\t0\n"
    runtime = ["/usr/bin/burrata", "/usr/lib/Burrata/resources/mcp/server.cjs"]

    def fixture(self, directory, *, verify_bad=False, foreign_owner=False, install_bad=False, preinstalled=False, malformed_paths=False):
        installer = pathlib.Path(directory) / "burrata.rpm"
        installer.write_bytes(b"rpm fixture, never executed")
        state = {"installed": preinstalled, "calls": []}
        def run(args, **kwargs):
            args = list(map(str, args)); state["calls"].append(args)
            code, data = 0, b""
            if args[:2] == ["rpm", "-qp"]: data = self.metadata
            elif args[:2] == ["rpm", "-q"]:
                code = 0 if state["installed"] else 1
                data = self.metadata if code == 0 and "--queryformat" in args else b""
            elif args[:2] == ["rpm", "-V"]:
                code, data = (1, b"S.5....T. /usr/bin/burrata") if verify_bad else (0,b"")
            elif args[:2] == ["rpm", "-ql"]: data = ("\n".join(self.runtime + ([self.runtime[0]] if malformed_paths else []))+"\n").encode()
            elif args[:2] == ["rpm", "-qf"]: data = self.metadata.replace(b"0.1.25",b"9.9.9") if foreign_owner else self.metadata
            elif args[:4] == ["sudo", "-n", "dnf", "-y"]:
                if "install" in args:
                    if install_bad:
                        state['installed'] = install_bad == 'partial'
                        raise smoke.SmokeFailure("command","DNF failed dependency resolution")
                    state["installed"] = True
                elif "remove" in args: state["installed"] = False
                else: raise AssertionError(args)
            else: raise AssertionError(args)
            return subprocess.CompletedProcess(args, code, data, b"")
        return installer,state,run

    def patches(self, run):
        original_is_file=pathlib.Path.is_file;original_resolve=pathlib.Path.resolve
        stack=ExitStack()
        # Pin the source version alongside this fixture's RPM metadata. A real
        # package.json version bump must not turn an install/cleanup test into
        # an unrelated version-mismatch test (covered separately below).
        source=pathlib.Path(stack.enter_context(tempfile.TemporaryDirectory()))
        (source/'package.json').write_text(json.dumps({'version':'0.1.25'}))
        stack.enter_context(patch.object(smoke,'ROOT',source))
        stack.enter_context(patch.object(smoke.platform,'freedesktop_os_release',return_value={'ID':'fedora'}))
        stack.enter_context(patch.object(smoke.os,'geteuid',return_value=10001))
        stack.enter_context(patch.object(smoke,'run',side_effect=run))
        stack.enter_context(patch.object(pathlib.Path,'is_file',lambda p: True if str(p) in self.runtime else original_is_file(p)))
        stack.enter_context(patch.object(pathlib.Path,'resolve',lambda p,**kw: p if str(p) in self.runtime else original_resolve(p,**kw)))
        stack.enter_context(patch.object(smoke.os,'access',return_value=True))
        return stack

    def test_real_transaction_exact_identity_file_ownership_verify_then_remove(self):
        with tempfile.TemporaryDirectory() as folder:
            installer,state,run=self.fixture(folder)
            with self.patches(run):
                app,resources,package=smoke.install_linux(installer,pathlib.Path(folder))
                smoke.verify_rpm(package);smoke.remove_rpm(package)
            self.assertEqual(str(app),self.runtime[0]);self.assertEqual(str(resources),'/usr/lib/Burrata/resources')
            self.assertFalse(state['installed'])
            calls=state['calls'];self.assertIn(['sudo','-n','dnf','-y','install',str(installer)],calls)
            self.assertIn(['sudo','-n','dnf','-y','--setopt=clean_requirements_on_remove=False','remove','burrata-0:0.1.25-1.x86_64'],calls)
            self.assertGreaterEqual(sum(c[:2]==['rpm','-V'] for c in calls),2)
            self.assertEqual(sum(c[:2]==['rpm','-qf'] for c in calls),2)

    def test_failed_install_does_not_claim_install_or_remove_foreign_package(self):
        with tempfile.TemporaryDirectory() as folder:
            installer,state,run=self.fixture(folder,install_bad=True)
            with self.patches(run), self.assertRaises(smoke.SmokeFailure):smoke.install_rpm(installer,pathlib.Path(folder))
            self.assertFalse(any('remove' in c for c in state['calls']))

    def test_preexisting_package_is_never_replaced_or_uninstalled(self):
        with tempfile.TemporaryDirectory() as folder:
            installer,state,run=self.fixture(folder,preinstalled=True)
            with self.patches(run), self.assertRaises(smoke.SmokeFailure):smoke.install_rpm(installer,pathlib.Path(folder))
            self.assertFalse(any(c[0]=='sudo' for c in state['calls']))

    def test_bad_verify_foreign_owner_or_duplicate_paths_fail_and_clean_owned_install(self):
        for option in ['verify_bad','foreign_owner','malformed_paths']:
            with self.subTest(option=option),tempfile.TemporaryDirectory() as folder:
                installer,state,run=self.fixture(folder,**{option:True})
                with self.patches(run),self.assertRaises(smoke.SmokeFailure):smoke.install_rpm(installer,pathlib.Path(folder))
                self.assertFalse(state['installed'])

    def test_foreign_nevra_never_uninstalled(self):
        package=smoke.RpmInstallation(('burrata','0.1.25','1','x86_64','0'))
        result=subprocess.CompletedProcess([],0,self.metadata.replace(b'0.1.25',b'0.1.24'),b'')
        with patch.object(smoke,'run',return_value=result) as run,self.assertRaises(smoke.SmokeFailure):smoke.remove_rpm(package)
        self.assertEqual(run.call_count,1)

    def test_remove_failure_or_still_installed_is_not_success(self):
        package=smoke.RpmInstallation(('burrata','0.1.25','1','x86_64','0'))
        installed=subprocess.CompletedProcess([],0,self.metadata,b'')
        with patch.object(smoke,'run',side_effect=[installed,smoke.SmokeFailure('command','remove failed')]),self.assertRaises(smoke.SmokeFailure):smoke.remove_rpm(package)
        with patch.object(smoke,'run',return_value=installed),self.assertRaises(smoke.SmokeFailure):smoke.remove_rpm(package)

    def test_partial_transaction_failure_cleans_only_matching_new_package(self):
        with tempfile.TemporaryDirectory() as folder:
            installer,state,run=self.fixture(folder,install_bad='partial')
            with self.patches(run),self.assertRaises(smoke.SmokeFailure):smoke.install_rpm(installer,pathlib.Path(folder))
            self.assertFalse(state['installed']);self.assertTrue(any('remove' in c for c in state['calls']))

    def test_wrong_version_or_redirected_runtime_is_rejected(self):
        with tempfile.TemporaryDirectory() as folder:
            installer,state,run=self.fixture(folder)
            with self.patches(run),patch.object(self,'metadata',self.metadata.replace(b'0.1.25',b'0.1.24')),self.assertRaises(smoke.SmokeFailure):smoke.install_rpm(installer,pathlib.Path(folder))
            self.assertFalse(any(c[0]=='sudo' for c in state['calls']))
        with tempfile.TemporaryDirectory() as folder:
            installer,state,run=self.fixture(folder)
            with self.patches(run),patch.object(pathlib.Path,'is_symlink',lambda p: str(p) in self.runtime),self.assertRaises(smoke.SmokeFailure):smoke.install_rpm(installer,pathlib.Path(folder))
            self.assertFalse(state['installed'])

    def test_foreign_epoch_is_not_uninstalled_and_absent_package_cannot_leave_paths(self):
        package=smoke.RpmInstallation(('burrata','0.1.25','1','x86_64','0'))
        # Distinct epoch is part of identity even when version/release/architecture agree.
        result=subprocess.CompletedProcess([],0,self.metadata.replace(b'\t0\n',b'\t1\n'),b'')
        with patch.object(smoke,'run',return_value=result) as run,self.assertRaises(smoke.SmokeFailure):smoke.remove_rpm(package)
        self.assertEqual(run.call_count,1)
        package.paths=[pathlib.Path('/usr/bin/burrata')]
        with patch.object(smoke,'run',return_value=subprocess.CompletedProcess([],1,b'',b'')),patch.object(pathlib.Path,'exists',return_value=True),self.assertRaises(smoke.SmokeFailure):smoke.remove_rpm(package)

    def test_wrong_distro_or_root_never_runs_package_manager(self):
        for distro,uid in [({'ID':'debian'},10001),({'ID':'fedora'},0)]:
            with patch.object(smoke.platform,'freedesktop_os_release',return_value=distro),patch.object(smoke.os,'geteuid',return_value=uid),patch.object(smoke,'run') as run,self.assertRaises(smoke.SmokeFailure):smoke.install_rpm(pathlib.Path('/tmp/app.rpm'),pathlib.Path('/tmp'))
            run.assert_not_called()

    def test_metadata_rejects_wrong_package_arch_multiline_empty_and_option_names(self):
        for data in [b'foreign\t0.1.25\t1\tx86_64\n',self.metadata.replace(b'x86_64',b'aarch64'),self.metadata+self.metadata,b'--all\t0.1.25\t1\tx86_64\n',self.metadata.replace(b'\t1\t',b'\t\t')]:
            with self.assertRaises(smoke.SmokeFailure):smoke.rpm_metadata(data)


@unittest.skipUnless(smoke.sys.platform == 'linux', 'Linux pidfd runtime cleanup')
class RpmRuntimeIdentityTests(unittest.TestCase):
    def rig(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        owner = smoke.os.getpid()
        uid = smoke.os.getuid()
        def row(pid, start=20, ppid=owner, sid=None, state='S'):
            return dict(pid=pid, start=start, uid=uid, ppid=ppid,
                        pgid=pid if sid is None else sid, sid=pid if sid is None else sid,
                        state=state, comm='fixture')
        rows = {owner: row(owner, start=1, ppid=1), 80: row(80, start=2, ppid=1)}
        calls, handles, waits, closed = [], {}, [], []
        clock = [0.0]
        policy = {'term': True, 'kill': True}
        def snapshot():
            return {pid: dict(value) for pid, value in rows.items()}
        def identity(pid):
            return dict(rows[pid]) if pid in rows else None
        def bind(pid, flags):
            fd = 10000 + pid
            handles[fd] = pid
            return fd
        def send(fd, sig, info, flags):
            pid = handles[fd]
            calls.append((pid, sig))
            if (sig == smoke.signal.SIGTERM and policy['term']) or (sig == smoke.signal.SIGKILL and policy['kill']):
                rows[pid]['state'] = 'Z'
        def tick():
            clock[0] += .1
            return clock[0]
        stack.enter_context(patch.object(smoke, 'rpm_runtime_snapshot', side_effect=snapshot))
        stack.enter_context(patch.object(smoke, 'rpm_process_identity', side_effect=identity))
        stack.enter_context(patch.object(smoke.os, 'pidfd_open', side_effect=bind, create=True))
        stack.enter_context(patch.object(smoke.signal, 'pidfd_send_signal', side_effect=send, create=True))
        stack.enter_context(patch.object(smoke.os, 'close', side_effect=closed.append))
        stack.enter_context(patch.object(smoke.time, 'monotonic', side_effect=tick))
        stack.enter_context(patch.object(smoke.time, 'sleep'))
        registry = smoke.RpmRuntimeRegistry(grace_seconds=.2)
        def root(pid=100):
            rows[pid] = row(pid)
            process = Mock(pid=pid, returncode=None)
            def wait(timeout):
                self.assertFalse(any(value['state'] != 'Z' for p, value in rows.items() if p in registry.owned))
                waits.append(pid)
                rows.pop(pid, None)
                process.returncode = 0
            process.wait.side_effect = wait
            registry.register('app', process)
            return process
        return registry, rows, row, root, calls, policy, waits, closed

    def test_alive_owned_child_is_stopped_before_root_reap_without_env_probe(self):
        registry, rows, row, root, calls, _, waits, closed = self.rig()
        root(); rows[101] = row(101, start=21, ppid=100, sid=100)
        registry.capture('before-checker')
        with patch.object(pathlib.Path, 'read_bytes', side_effect=PermissionError('nondumpable environment')):
            proof = registry.stop_owned()
        self.assertTrue(proof['noLiveOwnedProcessesProven'])
        self.assertEqual([pid for pid, _ in calls], [101, 100])
        self.assertEqual(waits, [100]); self.assertEqual(len(closed), 2)
        self.assertEqual(registry.stop_owned(), proof)

    def test_observed_child_escaping_session_remains_owned(self):
        registry, rows, row, root, calls, *_ = self.rig()
        root(); rows[101] = row(101, start=21, ppid=100, sid=100)
        registry.capture('child-observed')
        rows[101].update(ppid=1, sid=101, pgid=101)
        self.assertTrue(registry.stop_owned()['noLiveOwnedProcessesProven'])
        self.assertIn((101, smoke.signal.SIGTERM), calls)

    def test_preexisting_unrelated_identity_is_recorded_and_never_signalled(self):
        registry, rows, _, root, calls, *_ = self.rig()
        root(); proof = registry.stop_owned()
        self.assertEqual(proof['snapshots'][0]['preexisting'][0]['pid'], 80)
        self.assertEqual(rows[80]['state'], 'S')
        self.assertNotIn(80, [pid for pid, _ in calls])

    def test_unknown_new_process_fails_but_only_owned_processes_are_stopped(self):
        registry, rows, row, root, calls, *_ = self.rig()
        root(); rows[200] = row(200, ppid=1)
        with self.assertRaises(smoke.SmokeFailure) as failure: registry.stop_owned()
        self.assertIn('unknown_new_process', str(failure.exception.diagnostics))
        self.assertNotIn(200, [pid for pid, _ in calls])
        self.assertEqual(rows[100]['state'] if 100 in rows else 'Z', 'Z')
        with self.assertRaises(smoke.SmokeFailure): registry.stop_owned()
        self.assertEqual([pid for pid, _ in calls], [100])

    def test_missing_root_before_teardown_is_not_proof(self):
        registry, rows, _, root, calls, *_ = self.rig()
        root(); del rows[100]
        with self.assertRaises(smoke.SmokeFailure) as failure: registry.stop_owned()
        self.assertIn('root_missing_before_teardown', str(failure.exception.diagnostics))
        self.assertEqual(calls, [])

    def test_reused_pid_never_receives_a_signal(self):
        registry, rows, _, root, calls, *_ = self.rig()
        root(); rows[100]['start'] += 100
        with self.assertRaises(smoke.SmokeFailure) as failure: registry.stop_owned()
        self.assertIn('root_pid_reused', str(failure.exception.diagnostics))
        self.assertEqual(calls, [])

    def test_zombie_is_nonlive_but_root_is_reaped(self):
        registry, rows, row, root, calls, _, waits, _ = self.rig()
        root(); rows[101] = row(101, start=21, ppid=100, sid=100, state='Z')
        registry.capture('zombie-observed'); rows[100]['state'] = 'Z'
        self.assertTrue(registry.stop_owned()['noLiveOwnedProcessesProven'])
        self.assertEqual(calls, []); self.assertEqual(waits, [100])

    def test_term_ignored_escalates_identity_bound_kill_and_reaps(self):
        registry, _, _, root, calls, policy, waits, closed = self.rig()
        root(); policy['term'] = False
        self.assertTrue(registry.stop_owned()['noLiveOwnedProcessesProven'])
        self.assertEqual(calls, [(100, smoke.signal.SIGTERM), (100, smoke.signal.SIGKILL)])
        self.assertEqual(waits, [100]); self.assertEqual(closed, [10100])

    def test_kill_survivor_fails_bounded_without_reaping_live_root(self):
        registry, _, _, root, calls, policy, waits, closed = self.rig()
        root(); policy.update(term=False, kill=False)
        with self.assertRaises(smoke.SmokeFailure): registry.stop_owned()
        self.assertEqual(len(calls), 2); self.assertEqual(waits, []); self.assertEqual(closed, [10100])
        with self.assertRaises(smoke.SmokeFailure): registry.stop_owned()
        self.assertEqual(len(calls), 2)

    def test_unreadable_owned_stat_fails_closed_with_minimal_diagnostics(self):
        registry, _, _, root, calls, *_ = self.rig()
        root()
        with patch.object(smoke, 'rpm_process_identity', side_effect=PermissionError(13, 'protected')):
            with self.assertRaises(smoke.SmokeFailure) as failure: registry.stop_owned()
        diagnostics = failure.exception.diagnostics
        self.assertIn('owned_identity_probe_error', str(diagnostics))
        self.assertNotIn('protected', str(diagnostics))
        self.assertEqual(calls, [])

    def test_snapshot_probe_error_is_structured_and_not_treated_as_empty(self):
        registry, _, _, root, _, *_ = self.rig()
        root()
        failure = smoke.SmokeFailure('RPM cleanup', 'stat unavailable')
        failure.diagnostics = {'probe': 'stat', 'pid': 782, 'errorKind': 'PermissionError', 'errno': 13}
        with patch.object(smoke, 'rpm_runtime_snapshot', side_effect=failure):
            with self.assertRaises(smoke.SmokeFailure) as actual: registry.stop_owned()
        self.assertIn('stat_probe_error', str(actual.exception.diagnostics))
        self.assertFalse(actual.exception.diagnostics['noLiveOwnedProcessesProven'])

    def test_registry_required_and_unverifiable_spawn_is_rejected(self):
        with self.assertRaises(smoke.SmokeFailure): smoke.verify_rpm_profile_stopped(pathlib.Path('/unused'))
        registry, rows, row, _, calls, *_ = self.rig()
        rows[100] = row(100, ppid=1)
        with self.assertRaises(smoke.SmokeFailure): registry.register('app', Mock(pid=100, returncode=None))
        self.assertEqual(calls, [])


    def test_proc_owner_dumpability_flip_does_not_change_owned_identity(self):
        registry, rows, _, root, calls, *_ = self.rig()
        root(); rows[100]['procOwnerUid'] = 0
        self.assertTrue(registry.stop_owned()['noLiveOwnedProcessesProven'])
        self.assertEqual(calls, [(100, smoke.signal.SIGTERM)])

    def test_actual_credential_change_is_rejected_without_signal(self):
        for uid in (0, 10001):
            with self.subTest(uid=uid), patch.object(smoke.os, 'getuid', return_value=uid), patch.object(smoke.os, 'geteuid', return_value=uid):
                registry, rows, _, root, calls, *_ = self.rig()
                root(); rows[100]['uid'] += 1
                with self.assertRaises(smoke.SmokeFailure): registry.stop_owned()
                self.assertEqual(calls, [])

    def test_proc_enumeration_error_is_structured_before_runtime(self):
        with patch.object(pathlib.Path, 'glob', side_effect=PermissionError(13, 'private detail')):
            with self.assertRaises(smoke.SmokeFailure) as failure: smoke.RpmRuntimeRegistry()
        self.assertEqual(failure.exception.diagnostics, {'probe': 'enumeration', 'pid': None, 'errorKind': 'PermissionError', 'errno': 13})

    def test_status_permission_error_reports_identity_probe_without_env_contents(self):
        with patch.object(pathlib.Path, 'glob', return_value=[pathlib.Path('/proc/782')]), patch.object(smoke, 'rpm_process_identity', side_effect=PermissionError(13, 'private detail')):
            with self.assertRaises(smoke.SmokeFailure) as failure: smoke.rpm_runtime_snapshot()
        self.assertEqual(failure.exception.diagnostics, {'probe': 'stat', 'pid': 782, 'errorKind': 'PermissionError', 'errno': 13})

    def test_handle_close_error_is_structured_and_does_not_skip_other_handles(self):
        registry, rows, row, root, _, _, _, _ = self.rig()
        root(); rows[101] = row(101, start=21, ppid=100, sid=100)
        registry.capture('child')
        with patch.object(smoke.os, 'close', side_effect=[PermissionError(13, 'protected'), None]) as close:
            with self.assertRaises(smoke.SmokeFailure) as failure: registry.stop_owned()
        self.assertEqual(close.call_count, 2)
        self.assertIn('pidfd_close_failed', str(failure.exception.diagnostics))
        self.assertFalse(failure.exception.diagnostics['noLiveOwnedProcessesProven'])

    def test_main_persists_failed_cleanup_and_never_uninstalls_unproven_runtime(self):
        with tempfile.TemporaryDirectory() as folder, ExitStack() as patches:
            root = pathlib.Path(folder)
            installer = root / 'fixture.rpm'; installer.write_bytes(b'synthetic rpm')
            evidence = root / 'result.json'
            package = smoke.RpmInstallation(('burrata', '0.1.25', '1', 'x86_64', '0'))
            registry = Mock()
            failure = smoke.SmokeFailure('RPM cleanup', 'unknown process remains')
            failure.diagnostics = {'errors': [{'reason': 'unknown_new_process', 'processes': [{'pid': 782, 'start': 33, 'uid': 10001, 'ppid': 1, 'sid': 1, 'pgid': 1, 'comm': 'fixture', 'state': 'S'}]}], 'noLiveOwnedProcessesProven': False}
            registry.stop_owned.side_effect = failure
            patches.enter_context(patch.object(smoke.sys, 'argv', [str(SCRIPT), '--installer', str(installer), '--evidence', str(evidence)]))
            patches.enter_context(patch.object(smoke, 'install_linux', return_value=(root/'burrata', root, package)))
            patches.enter_context(patch.object(smoke, 'RpmRuntimeRegistry', return_value=registry))
            for name in ['bundled_tool_checks', 'bundled_media_checks', 'start_linux_audio', 'launch_app', 'wait_for_app', 'native_host_check', 'run_mcp_status', 'run_mcp_entrypoints', 'linux_audio_diagnostics', 'linux_private_monitor_context', 'run_mcp_native_audio']:
                patches.enter_context(patch.object(smoke, name, return_value={}))
            patches.enter_context(patch.object(smoke, 'build_native_audio_fixture', return_value={'trackId': 'local:fixture'}))
            remove = patches.enter_context(patch.object(smoke, 'remove_rpm'))
            verify = patches.enter_context(patch.object(smoke, 'verify_rpm'))
            stop = patches.enter_context(patch.object(smoke, 'stop_process'))
            with self.assertRaises(smoke.SmokeFailure): smoke.main()
            result = json.loads(evidence.read_text())
            self.assertEqual(result['status'], 'failed')
            self.assertEqual(result['failedStage'], 'RPM cleanup')
            self.assertEqual(result['checks']['rpmRuntimeCleanup'], failure.diagnostics)
            self.assertTrue(result['checks']['rpmUninstallSkippedUnprovenRuntime'])
            remove.assert_not_called(); verify.assert_not_called()
            self.assertTrue(all(call.args[0] is None for call in stop.call_args_list))

    def test_stat_reader_parses_identity_without_environment_or_cmdline(self):
        # Linux stat field22 is starttime, accounting for spaces/parentheses in comm.
        fields = ['S', '5', '7', '7'] + ['0'] * 15 + ['1234']
        with patch.object(pathlib.Path, 'read_text', return_value='17 (worker (odd)) ' + ' '.join(fields)), patch.object(pathlib.Path, 'stat', return_value=Mock(st_uid=0)), patch.object(pathlib.Path, 'open', mock_open(read_data='Uid:\t10001\t10001\t10001\t10001\n')), patch.object(pathlib.Path, 'read_bytes', side_effect=AssertionError('must not read env')):
            actual = smoke.rpm_process_identity(17)
        self.assertEqual((actual['pid'], actual['start'], actual['uid'], actual['ppid'], actual['sid']), (17, 1234, 10001, 5, 7))
        self.assertEqual(actual['procOwnerUid'], 0)
        changed_proc_owner = {**actual, 'procOwnerUid': 10001}
        self.assertTrue(smoke.rpm_same_identity(actual, changed_proc_owner))
        for credential in ('uid', 'euid', 'suid', 'fsuid'):
            self.assertFalse(smoke.rpm_same_identity(actual, {**actual, credential: 0}))



class WindowsDiagnosticTests(unittest.TestCase):
    def test_actual_workflow_guard_rejects_wrong_failed_producer_or_artifact_before_download(self):
        import copy,os
        from contextlib import chdir
        workflow=(SCRIPT.parents[2]/'.github/workflows/smoke-installed.yml').read_text()
        block=workflow.split('      - name: Verify exact failed producer and download only its preserved NSIS\n',1)[1].split('      - name: Read only Windows audio services',1)[0]
        program='\n'.join(line[10:] for line in block.split('        run: |\n',1)[1].splitlines())
        compile(program,'actual-workflow-producer-guard','exec')
        import ast
        tree=ast.parse(program)
        guard=next(node for node in tree.body if isinstance(node,ast.FunctionDef) and node.name=='diagnostic_member_size')
        namespace={};exec(compile(ast.Module(body=[guard],type_ignores=[]),'actual-member-bound','exec'),namespace)
        member_ok=namespace['diagnostic_member_size']
        self.assertTrue(member_ok(344839865))  # Legitimate uncompressed NSIS can exceed ZIP bytes.
        self.assertTrue(member_ok(512*1024**2))
        for size in [0,-1,True,512*1024**2+1]:self.assertFalse(member_ok(size))
        self.assertIn('assert diagnostic_member_size(member.file_size)',program)
        self.assertIn('0BD7A1BE-7A1A-44DB-8397-CC5392387B5E',workflow)
        self.assertNotIn('0BD7A1BE-7A1A-44DB-8397-C0A3FCE8C576',workflow)
        commit='3cf3b1a48709c4a102f7e06ac2ea6b15059b19b4'
        run={'head_sha':commit,'path':'.github/workflows/release.yml','event':'workflow_dispatch','status':'completed','conclusion':'failure'}
        jobs={'total_count':1,'jobs':[{'name':'build (x86_64-pc-windows-msvc, windows-2022, nsis, windows-x64)','status':'completed','steps':[{'name':'Build native installer','conclusion':'success'},{'name':'Smoke-test the installed desktop artifact','conclusion':'failure'}]}]}
        artifact={'workflow_run':{'id':41349273407,'head_sha':commit},'name':'debug-installer-windows-x64-'+commit,'expired':False,'size_in_bytes':344839864,'digest':'sha256:301d6a5942b90043c52de1274f29a96030dcb3811eb1c30206900b786d0657f2'}
        cases=['platform','rpm','runid','commit','head','workflow','event','status','successProducer','buildFailed','artifactOwner','artifactName','expired','digest','size']
        for case in cases:
            env={'PLATFORM':'windows-x64','RPM_ONLY':'false','SOURCE_RUN_ID':'41349273407','EXPECTED_COMMIT':commit}
            rr,jj,aa=copy.deepcopy(run),copy.deepcopy(jobs),copy.deepcopy(artifact)
            if case=='platform':env['PLATFORM']='linux-x64'
            elif case=='rpm':env['RPM_ONLY']='true'
            elif case=='runid':env['SOURCE_RUN_ID']='1'
            elif case=='commit':env['EXPECTED_COMMIT']='a'*40
            elif case=='head':rr['head_sha']='a'*40
            elif case=='workflow':rr['path']='.github/workflows/other.yml'
            elif case=='event':rr['event']='push'
            elif case=='status':rr['status']='in_progress'
            elif case=='successProducer':rr['conclusion']='success'
            elif case=='buildFailed':jj['jobs'][0]['steps'][0]['conclusion']='failure'
            elif case=='artifactOwner':aa['workflow_run']['id']=1
            elif case=='artifactName':aa['name']='other'
            elif case=='expired':aa['expired']=True
            elif case=='digest':aa['digest']='sha256:'+'0'*64
            elif case=='size':aa['size_in_bytes']=1
            def api(command,**kwargs):
                route=command[-1]
                value=jj if '/jobs?' in route else aa if '/artifacts/' in route else rr
                return json.dumps(value).encode()
            with self.subTest(case=case),tempfile.TemporaryDirectory() as folder,chdir(folder),patch.dict(os.environ,env),patch.object(subprocess,'check_output',side_effect=api),patch.object(subprocess,'run') as download:
                with self.assertRaises(AssertionError):exec(program,{})
                download.assert_not_called()
        self.assertNotIn('Start-Service',workflow);self.assertNotIn('Restart-Service',workflow)
        self.assertNotIn('GetDeviceId',workflow);self.assertNotIn('FriendlyName',workflow)
        self.assertIn("'qualificationStatus':'UNQUALIFIED'",workflow)

    def test_diagnostic_projection_retains_codes_and_never_raw_payload(self):
        canary='https://private.invalid/token/user-name/file-path'
        raw={'diagnosticOnly':True,'qualificationStatus':'UNQUALIFIED','muted':True,'beforeCleanup':True,
             'failure':{'step':'play_fixture','tool':'play_tracks','rpcCode':-32000,'category':'output_device_unavailable','message':canary},
             'nativeState':{'engine':'native','status':'failed','messageCategory':'output_device_unavailable','position':0,'message':canary,'track':canary},
             'events':[{'step':'mute','tool':'set_volume','result':'ok','raw':canary}]*30,'raw':canary}
        projected=smoke.sanitize_windows_diagnostic(raw)
        self.assertEqual(projected['failure'],{'step':'play_fixture','tool':'play_tracks','rpcCode':-32000,'category':'output_device_unavailable'})
        self.assertEqual(len(projected['events']),12)
        self.assertNotIn(canary,json.dumps(projected));self.assertTrue(projected['beforeCleanup'])
        payload=smoke.native_checker_failure_evidence({'error':canary,'windowsDiagnostic':raw},1)
        self.assertEqual(payload['checkerReason'],'unrecognized_or_absent');self.assertIn('windowsDiagnostic',payload)

    def test_malformed_diagnostics_cannot_smuggle_strings_or_qualify(self):
        for value in [None,True,{}, {'diagnosticOnly':True,'qualificationStatus':'passed'}]:
            self.assertIsNone(smoke.sanitize_windows_diagnostic(value))
        value={'diagnosticOnly':True,'qualificationStatus':'UNQUALIFIED','failure':{'step':[], 'tool':{},'category':['canary'],'rpcCode':True},'nativeState':{'status':{},'position':float('nan')},'events':[None]}
        actual=smoke.sanitize_windows_diagnostic(value)
        self.assertEqual(actual['failure'],{'step':'unknown','tool':'none','category':'unclassified','rpcCode':None})
        self.assertNotIn('position',actual['nativeState']);self.assertNotIn('canary',json.dumps(actual))

    def test_diagnostic_option_rejects_non_windows_before_install(self):
        with patch.object(smoke.sys,'platform','linux'),patch.object(smoke.sys,'argv',[str(SCRIPT),'--windows-diagnostic','--installer','unused','--evidence','unused']),patch.object(smoke,'install_linux') as install:
            with self.assertRaises(SystemExit):smoke.main()
            install.assert_not_called()

    def test_successful_diagnostic_execution_stays_unqualified(self):
        with tempfile.TemporaryDirectory() as folder,ExitStack() as patches:
            root=pathlib.Path(folder);installer=root/'test.exe';installer.write_bytes(b'never executed');evidence=root/'result.json'
            patches.enter_context(patch.object(smoke.sys,'platform','win32'))
            patches.enter_context(patch.object(smoke.sys,'argv',[str(SCRIPT),'--windows-diagnostic','--installer',str(installer),'--evidence',str(evidence)]))
            patches.enter_context(patch.object(smoke,'install_windows',return_value=(root/'burrata.exe',root,str(root/'installed'))))
            for name in ['stop_process','bundled_tool_checks','bundled_media_checks','wait_for_app','native_host_check','run_mcp_status','run_mcp_entrypoints']:
                patches.enter_context(patch.object(smoke,name,return_value={}))
            patches.enter_context(patch.object(smoke,'build_native_audio_fixture',return_value={'trackId':'local:fixture'}))
            patches.enter_context(patch.object(smoke,'run_mcp_native_audio',return_value={'status':'sampled','engine':'native'}))
            launch=patches.enter_context(patch.object(smoke,'launch_app'))
            self.assertEqual(smoke.main(),0)
            actual=json.loads(evidence.read_text());self.assertEqual(actual['status'],'diagnostic_only');self.assertEqual(actual['qualificationStatus'],'UNQUALIFIED');self.assertTrue(actual['diagnosticOnly'])
            self.assertEqual(launch.call_args.args[1]['BURRATA_WINDOWS_NATIVE_DIAGNOSTIC'],'1')


class WindowsAudioOutputDeferralTests(unittest.TestCase):
    def output_failure(self):
        error = smoke.SmokeFailure("Native audio", "output fixture failed")
        error.diagnostics = {"windowsDiagnostic": {
            "diagnosticOnly": True, "qualificationStatus": "UNQUALIFIED", "muted": True, "beforeCleanup": True,
            "failure": {"step": "play_fixture", "tool": "play_tracks", "category": "output_device_unavailable"},
            "nativeState": {"engine": "native", "status": "failed", "messageCategory": "output_device_unavailable",
                            "failureCategory": "output", "failureStage": "output", "hasCurrentTrack": True}, "events": []}}
        return error

    def test_only_explicit_windows_exact_output_unavailable_can_defer(self):
        with patch.object(smoke.sys, "platform", "win32"):
            error = self.output_failure()
            actual = smoke.defer_windows_audio_output_failure(error, True)
            self.assertEqual(actual["status"], "deferred")
            self.assertEqual(actual["verificationStatus"], "UNVERIFIED")
            self.assertEqual(actual["originalCheckStatus"], "failed")
            self.assertNotIn("capturedSeconds", actual)
            self.assertIsNone(smoke.defer_windows_audio_output_failure(error, False))
            for group, key, value in [("failure", "category", "decode"), ("failure", "category", "output_configuration"),
                                      ("failure", "category", "timeout"), ("failure", "step", "capture_first"),
                                      ("failure", "tool", "inspect_native_output"), ("nativeState", "engine", "other"),
                                      ("nativeState", "failureCategory", "network"), ("nativeState", "failureStage", "transport"),
                                      ("nativeState", "status", "playing"), ("nativeState", "hasCurrentTrack", False),
                                      ("nativeState", "messageCategory", "decode")]:
                with self.subTest(group=group, key=key, value=value):
                    changed = self.output_failure(); changed.diagnostics["windowsDiagnostic"][group][key] = value
                    self.assertIsNone(smoke.defer_windows_audio_output_failure(changed, True))
            for key in ["beforeCleanup", "muted", "diagnosticOnly"]:
                changed = self.output_failure(); changed.diagnostics["windowsDiagnostic"][key] = False
                self.assertIsNone(smoke.defer_windows_audio_output_failure(changed, True))
            self.assertIsNone(smoke.defer_windows_audio_output_failure(smoke.SmokeFailure("install", "failed"), True))
        for platform in ["linux", "darwin"]:
            with patch.object(smoke.sys, "platform", platform):
                self.assertIsNone(smoke.defer_windows_audio_output_failure(self.output_failure(), True))

    def run_mock_windows(self, *, opt_in=True, category="output_device_unavailable", earlier_failure=None):
        with tempfile.TemporaryDirectory() as folder, ExitStack() as patches:
            root=pathlib.Path(folder); installer=root/"test.exe"; installer.write_bytes(b"not executed"); evidence=root/"result.json"
            argv=[str(SCRIPT),"--installer",str(installer),"--evidence",str(evidence)]
            if opt_in: argv.append("--defer-windows-audio-output")
            patches.enter_context(patch.object(smoke.sys,"platform","win32")); patches.enter_context(patch.object(smoke.sys,"argv",argv))
            patches.enter_context(patch.object(smoke,"install_windows",return_value=(root/"burrata.exe",root,str(root/"installed"))))
            calls={}
            for name in ["bundled_tool_checks","bundled_media_checks","wait_for_app","native_host_check","run_mcp_status","run_mcp_entrypoints"]:
                calls[name]=patches.enter_context(patch.object(smoke,name,return_value={"checked":True}))
            if earlier_failure: calls[earlier_failure].side_effect=smoke.SmokeFailure("MCP", "required check failed")
            patches.enter_context(patch.object(smoke,"build_native_audio_fixture",return_value={"trackId":"local:fixture"}))
            launch=patches.enter_context(patch.object(smoke,"launch_app")); stop=patches.enter_context(patch.object(smoke,"stop_process"))
            failure=self.output_failure(); failure.diagnostics["windowsDiagnostic"]["failure"]["category"]=category
            audio=patches.enter_context(patch.object(smoke,"run_mcp_native_audio",side_effect=failure))
            code=smoke.main(); result=json.loads(evidence.read_text())
            return code,result,{k:v.call_count for k,v in calls.items()},audio.call_count,launch.call_args.args[1],stop.call_count

    def test_main_attempts_audio_preserves_all_other_checks_and_cleanup_without_pcm_pass(self):
        code,result,calls,audio,env,stops=self.run_mock_windows()
        self.assertEqual(code,0); self.assertEqual(audio,1); self.assertGreater(stops,0)
        self.assertTrue(all(count==1 for count in calls.values()))
        self.assertEqual(env["BURRATA_WINDOWS_NATIVE_DIAGNOSTIC"],"1")
        self.assertEqual(result["status"],"passed_with_deferred_checks")
        self.assertEqual(result["qualificationStatus"],"WINDOWS_NATIVE_AUDIO_OUTPUT_UNVERIFIED")
        self.assertEqual(result["deferredChecks"],["nativeAudio"])
        self.assertEqual(result["checks"]["nativeAudio"]["status"],"deferred")
        self.assertNotIn("capturedSeconds",result["checks"]["nativeAudio"])

    def test_main_without_optin_other_audio_failures_and_required_mcp_failure_still_fail(self):
        for options in [{"opt_in":False},{"category":"decode"},{"category":"output_configuration"},{"category":"timeout"},{"earlier_failure":"run_mcp_entrypoints"}]:
            with self.subTest(options=options):
                code,result,_,_,env,stops=self.run_mock_windows(**options)
                self.assertEqual(code,1); self.assertEqual(result["status"],"failed"); self.assertGreater(stops,0)
                self.assertNotIn("deferredChecks",result)
                self.assertEqual(env["BURRATA_WINDOWS_NATIVE_DIAGNOSTIC"],"1")
                if not options.get("earlier_failure"):
                    diagnostic=result["checks"]["nativeAudio"]["diagnostics"]["windowsDiagnostic"]
                    self.assertEqual(diagnostic["failure"]["category"],options.get("category","output_device_unavailable"))

    def test_flag_rejects_other_platforms_or_diagnostic_only_before_install(self):
        for platform,extra in [("linux",[]),("darwin",[]),("win32",["--windows-diagnostic"])]:
            with self.subTest(platform=platform),patch.object(smoke.sys,"platform",platform),patch.object(smoke.sys,"argv",[str(SCRIPT),"--installer","unused","--evidence","unused","--defer-windows-audio-output",*extra]),patch.object(smoke,"install_windows") as install:
                with self.assertRaises(SystemExit):smoke.main()
                install.assert_not_called()

    @unittest.skipUnless(__import__("shutil").which("bash") and smoke.sys.platform != "win32", "actual workflow Bash evaluation runs on POSIX")
    def test_actual_workflow_passes_optin_only_on_windows(self):
        import re,os
        text=(SCRIPT.parents[2]/".github/workflows/release.yml").read_text()
        block=re.search(r"          smoke_extra=\(\)\n(.*?)\n      - name: Smoke-test the AppImage",text,re.S).group(0).split("\n      - name:")[0]
        block="smoke_extra=()\n"+"\n".join(line[10:] for line in block.splitlines()[1:])
        with tempfile.TemporaryDirectory() as folder:
            root=pathlib.Path(folder); shim=root/"python3";shim.write_text('#!/bin/sh\nprintf \'%s\\n\' "$@"\n');shim.chmod(0o700)
            self.assertIn("DEFER_WINDOWS_AUDIO_OUTPUT: ${{ github.event_name == 'workflow_dispatch' && inputs.defer_windows_audio_output || false }}",text)
            definition=text.split("      defer_windows_audio_output:\n",1)[1].split("      extensions_only:",1)[0]
            self.assertIn("type: boolean",definition); self.assertIn("default: false",definition)
            for platform in ["Windows","Linux","macOS"]:
                for enabled in ["true","false"]:
                    with self.subTest(platform=platform,enabled=enabled):
                        output=subprocess.run(["bash","-c",block],env={**os.environ,"PATH":str(root)+os.pathsep+os.environ.get("PATH",""),"RUNNER_OS":platform,"DEFER_WINDOWS_AUDIO_OUTPUT":enabled,"installer":"fixture.exe"},capture_output=True,check=True,text=True).stdout.splitlines()
                        self.assertEqual(output.count("--defer-windows-audio-output"),int(platform=="Windows" and enabled=="true"))


class IdleResourceTests(unittest.TestCase):
    def test_idle_use_counts_the_app_and_its_helpers_only(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            proc = pathlib.Path(directory)

            def process(pid: int, parent: int, session: int, ticks: int, read: int) -> None:
                (proc / str(pid)).mkdir(exist_ok=True)
                fields = ["S", str(parent), str(session), str(session)] + ["0"] * 7 + [str(ticks), "0"]
                (proc / str(pid) / "stat").write_text(f"{pid} (a b) " + " ".join(fields))
                (proc / str(pid) / "io").write_text(f"rchar: {read}\nread_bytes: 0\n")
                (proc / str(pid) / "smaps_rollup").write_text("Pss:  10 kB\n")

            def later(_seconds: float) -> None:
                process(10, 1, 10, 300, 5000)
                process(11, 10, 10, 100, 100)
                process(12, 11, 12, 200, 0)
                process(99, 1, 99, 9000, 9000)

            process(10, 1, 10, 100, 1000)
            process(11, 10, 10, 100, 100)
            process(12, 11, 12, 100, 0)
            process(99, 1, 99, 100, 0)
            result = smoke.idle_resources(10, 60, proc=proc, sleep=later)
        self.assertEqual(result["processes"], 3)
        self.assertEqual(result["cpuSeconds"], round(300 / os.sysconf("SC_CLK_TCK"), 2))
        self.assertEqual((result["bytesRead"], result["pssBytes"]), (4000, 3 * 10240))


class HeadlessWestonAndLiveReceiptTests(unittest.TestCase):
    def test_fixture_qualification_keeps_local_undo_and_reports_public_cases_not_run(self) -> None:
        # The default fallback probe writes a temporary extractor marker.
        # Let that step succeed so it reaches the mocked provider boundary.
        temp = pathlib.Path(self.enterContext(tempfile.TemporaryDirectory()))
        discovery = temp / "fixture-discovery.json"
        queue_result = {"observedBranch": "C", "localFixtures": True, "mixerPcmObserved": True}
        with patch.object(smoke, "check_local_queue_undo", return_value=queue_result) as queue, \
             patch.object(smoke, "private_automation") as public:
            checks = {}
            smoke.record_headless_playback_checks(
                checks, discovery, temp, "local:original", "local:incoming", fixture_qualification=True)
            queue.assert_called_once_with(discovery, "local:original", "local:incoming")
            public.assert_not_called()
            self.assertEqual(checks, {"queueUndo": queue_result, "informational": {
                "gojiraExact": "not run", "bandcampAlbum": "not run",
                "strictFaultFallback": "not run", "queueUndoA": "not run",
            }})
            public.side_effect = smoke.SmokeFailure("provider", "public fixture disabled in test")
            current = {}
            smoke.record_headless_playback_checks(current, discovery, temp, "local:original", "local:incoming")
            self.assertTrue(public.called)
            self.assertFalse((temp / "deny-youtube").exists())
            self.assertEqual(current["informational"], dict.fromkeys(checks["informational"], "provider unavailable"))

    def test_fixture_qualification_requires_headless_mode(self) -> None:
        with patch.object(smoke.sys, "argv", [
            str(SCRIPT), "--fixture-qualification", "--installer", "fixture.deb", "--evidence", "fixture.json",
        ]), patch.object(smoke.sys, "stderr"):
            with self.assertRaises(SystemExit) as error:
                smoke.main()
        self.assertEqual(error.exception.code, 2)

    def test_start_headless_weston_resolves_binary_and_records_exit_or_timeout(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder)
            env = {"XDG_RUNTIME_DIR": str(root), "HOME": str(root / "home-user"), "DISPLAY": ":99"}
            with patch.object(smoke.shutil, "which", return_value=None):
                with self.assertRaises(smoke.SmokeFailure) as missing:
                    smoke.start_headless_weston(env, root)
                self.assertEqual(missing.exception.stage, "launch")

            (root / "weston.log").write_text(
                f"fatal in {root}/weston.log\ntoken=supersecretvalue123\n",
                encoding="utf-8",
            )
            exited_proc = Mock()
            exited_proc.pid = 4321
            exited_proc.poll.return_value = 127
            with patch.object(smoke.shutil, "which", return_value="/usr/bin/weston"), \
                 patch.object(smoke.subprocess, "Popen", return_value=exited_proc), \
                 patch.object(smoke, "stop_process"):
                with self.assertRaises(smoke.SmokeFailure) as crashed:
                    smoke.start_headless_weston(dict(env), root)
                self.assertEqual(crashed.exception.stage, "launch")
                diag = crashed.exception.diagnostics
                assert diag is not None
                self.assertEqual(diag["westonStatus"], "exited")
                self.assertEqual(diag["westonExitCode"], 127)
                joined = "\n".join(diag.get("westonStderrTail", []))
                self.assertNotIn(str(root), joined)
                self.assertNotIn("supersecretvalue123", joined)

            hung_proc = Mock()
            hung_proc.pid = 4322
            hung_proc.poll.return_value = None
            with patch.object(smoke.shutil, "which", return_value="/usr/bin/weston"), \
                 patch.object(smoke.subprocess, "Popen", return_value=hung_proc), \
                 patch.object(smoke, "stop_process"), \
                 patch.object(smoke.time, "monotonic", side_effect=[0.0, 0.0, 20.0]), \
                 patch.object(smoke.time, "sleep"):
                with self.assertRaises(smoke.SmokeFailure) as timed_out:
                    smoke.start_headless_weston(dict(env), root)
                self.assertEqual(timed_out.exception.stage, "launch")
                diag = timed_out.exception.diagnostics
                assert diag is not None
                self.assertEqual(diag["westonStatus"], "socket_timeout")
                self.assertIsNone(diag["westonExitCode"])

    def test_private_automation_rejects_non_dict_json_as_automation_failure(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            discovery = pathlib.Path(folder) / "automation.json"
            discovery.write_text("[]", encoding="utf-8")
            with self.assertRaises(smoke.SmokeFailure) as err:
                smoke.private_automation(discovery, "get_app_status", {}, 1.0)
            self.assertEqual(err.exception.stage, "automation")

            discovery.write_text(
                json.dumps({"url": "http://127.0.0.1:41234", "token": "a" * 32}),
                encoding="utf-8",
            )
            fake_response = Mock()
            fake_response.read.return_value = b"null"
            fake_conn = Mock()
            fake_conn.getresponse.return_value = fake_response
            with patch.object(smoke.http.client, "HTTPConnection", return_value=fake_conn):
                with self.assertRaises(smoke.SmokeFailure) as non_dict:
                    smoke.private_automation(discovery, "get_app_status", {}, 1.0)
            self.assertEqual(non_dict.exception.stage, "automation")

    def test_headless_weston_unexpected_exception_records_stage_and_sanitized_summary(self) -> None:
        with tempfile.TemporaryDirectory() as folder, ExitStack() as patches:
            root = pathlib.Path(folder)
            deb = root / "Burrata.deb"
            deb.write_bytes(b"deb")
            evidence = root / "private.json"
            app_bin = root / "burrata"
            app_bin.write_bytes(b"elf")
            app_bin.chmod(0o755)
            fake_app = Mock()
            fake_app.poll.return_value = 139
            fake_weston_proc = Mock()
            fake_weston_proc.poll.return_value = None

            def fake_wait_for_interactive(_proc, _discovery, _started):
                raise ValueError("/home/alice/secret-path token=abcdef123456")

            patches.enter_context(patch.object(smoke.sys, "platform", "linux"))
            patches.enter_context(patch.object(smoke.sys, "argv", [
                str(SCRIPT), "--headless-weston", "--installer", str(deb), "--evidence", str(evidence),
            ]))
            patches.enter_context(patch.object(smoke, "install_linux", return_value=(app_bin, root, None)))
            patches.enter_context(patch.object(smoke, "bundled_tool_checks", return_value={"ok": True}))
            patches.enter_context(patch.object(smoke, "bundled_media_checks", return_value={"ok": True}))
            def fake_audio(env_map, temp_root):
                env_map.update(
                    XDG_RUNTIME_DIR=str(temp_root / "pulse-runtime"),
                    PULSE_SERVER="unix:mock",
                    PULSE_SINK="burrata_smoke",
                    PULSE_SOURCE="burrata_smoke.monitor",
                )
                return Mock()
            def fake_weston(env_map, _temp_root):
                env_map.update(GDK_BACKEND="wayland", WAYLAND_DISPLAY="burrata-ci-wayland", LIBGL_ALWAYS_SOFTWARE="1")
                return fake_weston_proc
            patches.enter_context(patch.object(smoke, "start_linux_audio", side_effect=fake_audio))
            patches.enter_context(patch.object(smoke, "start_headless_weston", side_effect=fake_weston))
            def fake_launch(_app, _env, temp_root, **_kwargs):
                (temp_root / "installed-app.stderr.log").write_text(
                    f"Gtk-WARNING in {temp_root}/startup-home/app Bearer mysecretbearertoken12345\n",
                    encoding="utf-8",
                )
                return fake_app
            patches.enter_context(patch.object(smoke, "launch_app", side_effect=fake_launch))
            patches.enter_context(patch.object(smoke, "wait_for_interactive", side_effect=fake_wait_for_interactive))
            patches.enter_context(patch.object(smoke, "stop_process"))
            code = smoke.main()
            data = json.loads(evidence.read_text(encoding="utf-8"))
            self.assertEqual(code, 1)
            self.assertEqual(data["status"], "failed")
            self.assertEqual(data["failedStage"], "unexpected")
            self.assertEqual(data["error"], "ValueError")
            diag = data["checks"]["headlessDiagnostics"]
            self.assertEqual(diag["westonStatus"], "running")
            self.assertEqual(diag["appExitCode"], 139)
            self.assertEqual(len(diag["stderrTail"]), 1)
            self.assertNotIn("mysecretbearertoken12345", diag["stderrTail"][0])
            self.assertNotIn("startup-home", diag["stderrTail"][0])

    def test_ci_live_receipt_maps_smoke_stages_and_uses_receipt_verification_only_for_receipts(self) -> None:
        import io
        valid_sha = "a" * 64
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder)
            hist = root / "hist"
            hist.mkdir()
            for stage in ("resources", "tools", "media", "provider", "unexpected"):
                with self.subTest(stage=stage):
                    src = root / f"{stage}.json"
                    dst = root / f"{stage}-out.json"
                    payload = {
                        "status": "failed",
                        "sourceCommit": "sha1",
                        "sourceRunId": "run1",
                        "binarySha256": valid_sha,
                        "failedStage": stage,
                        "checks": {
                            "headlessDiagnostics": {
                                "westonStatus": "exited",
                                "westonExitCode": 1,
                                "appExitCode": 134,
                                "stderrTail": ["/home/runner/work/file failed Bearer secrettoken12345"],
                            }
                        },
                    }
                    if stage == "unexpected":
                        payload["error"] = "AttributeError"
                    src.write_text(json.dumps(payload), encoding="utf-8")
                    stderr = io.StringIO()
                    with patch.object(receipt.sys, "argv", [
                        "ci-live-receipt.py", str(src), str(dst), "sha1", "run1", "1", str(hist),
                    ]), patch.object(receipt.sys, "stderr", stderr):
                        code = receipt.main()
                    self.assertEqual(code, 1)
                    out = json.loads(dst.read_text(encoding="utf-8"))
                    self.assertEqual(out["failedStage"], stage)
                    if stage == "unexpected":
                        self.assertEqual(out["errorClass"], "AttributeError")
                        self.assertIn("errorClass=AttributeError", stderr.getvalue())
                    self.assertNotIn("/home/runner", stderr.getvalue())
                    self.assertNotIn("secrettoken12345", stderr.getvalue())
                    self.assertIn(f"failedStage={stage}", stderr.getvalue())

            # Missing/malformed and inconsistent passed receipt must map to receipt verification.
            missing_dst = root / "missing-out.json"
            with patch.object(receipt.sys, "argv", [
                "ci-live-receipt.py", str(root / "does-not-exist.json"), str(missing_dst), "sha1", "run1", "1", str(hist),
            ]), patch.object(receipt.sys, "stderr", io.StringIO()):
                self.assertEqual(receipt.main(), 1)
            self.assertEqual(json.loads(missing_dst.read_text())["failedStage"], "receipt verification")

            inconsistent_src = root / "inconsistent.json"
            inconsistent_dst = root / "inconsistent-out.json"
            inconsistent_src.write_text(json.dumps({
                "status": "passed",
                "sourceCommit": "sha1",
                "sourceRunId": "run1",
                "binarySha256": valid_sha,
                "checks": {},
            }), encoding="utf-8")
            with patch.object(receipt.sys, "argv", [
                "ci-live-receipt.py", str(inconsistent_src), str(inconsistent_dst), "sha1", "run1", "0", str(hist),
            ]), patch.object(receipt.sys, "stderr", io.StringIO()):
                self.assertEqual(receipt.main(), 1)
            self.assertEqual(json.loads(inconsistent_dst.read_text())["failedStage"], "receipt verification")

    def test_ci_workflow_live_only_dispatch_runs_only_linux_bundles_and_live(self) -> None:
        workflow = (SCRIPT.parents[2] / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        self.assertIn("live_only:", workflow)
        self.assertIn("!(github.event_name == 'workflow_dispatch' && inputs.live_only)", workflow)
        self.assertIn("inputs.live_only && !inputs.tests_only && needs.changes.result == 'success'", workflow)
        self.assertIn("!cancelled() && needs.linux-bundles.result == 'success'", workflow)


if __name__ == "__main__":
    unittest.main()
