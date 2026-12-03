import os
from pathlib import Path
from types import SimpleNamespace
import unittest

import preflight


class PreflightTests(unittest.TestCase):
    def test_exact_default_disabled_mode_admission(self):
        sha = "a" * 40
        env = {"GITHUB_ACTIONS":"true","GITHUB_EVENT_NAME":"workflow_dispatch",
               "GITHUB_REF":preflight.BRANCH,"GITHUB_RUN_ATTEMPT":"1","GITHUB_SHA":sha,
               "GITHUB_WORKFLOW_SHA":sha,"RUNNER_OS":"Linux","RUNNER_ARCH":"X64",
               "ImageOS":"ubuntu24","ImageVersion":"20261201.1.1"}
        self.assertEqual(preflight.dispatch_identity(env,sha),"20261201.1.1")
        for key,value in {"GITHUB_EVENT_NAME":"push","GITHUB_REF":"refs/heads/main",
                          "GITHUB_RUN_ATTEMPT":"2","GITHUB_WORKFLOW_SHA":"b"*40,
                          "RUNNER_ARCH":"ARM64","ImageOS":"ubuntu22"}.items():
            with self.subTest(key=key), self.assertRaises(ValueError):
                preflight.dispatch_identity({**env,key:value},sha)

    def test_noble_system_python_and_atspi_symbols(self):
        release = 'ID=ubuntu\nVERSION_ID="24.04"\n'
        preflight.distro_abi(release,Path("/usr/bin/python3.12"),"cpython-312-x86_64-linux-gnu")
        for release_text,exe,abi in ((release,Path("/usr/bin/python3.10"),"cpython-310"),
                                     (release,Path("/opt/python"),"cpython-312-x86_64-linux-gnu"),
                                     (release.replace("24.04","22.04"),Path("/usr/bin/python3.12"),
                                      "cpython-312-x86_64-linux-gnu")):
            with self.assertRaises(ValueError): preflight.distro_abi(release_text,exe,abi)
        fake = SimpleNamespace(**{typename:SimpleNamespace(**{name:lambda:None for name in names})
                                 for typename,names in preflight.ATSPI_MEMBERS.items()})
        preflight.require_symbols(fake,preflight.ATSPI_MEMBERS)
        del fake.EditableText.set_text_contents
        with self.assertRaisesRegex(ValueError,"abi-symbol-missing"):
            preflight.require_symbols(fake,preflight.ATSPI_MEMBERS)

    def test_atspi_modal_and_screen_enums(self):
        fake = SimpleNamespace(**{typename:SimpleNamespace(**{name:0 for name in names})
                                 for typename,names in preflight.ATSPI_ENUMS.items()})
        preflight.require_enums(fake,preflight.ATSPI_ENUMS)
        del fake.Role.FILE_CHOOSER
        with self.assertRaisesRegex(ValueError,"abi-enum-missing"):
            preflight.require_enums(fake,preflight.ATSPI_ENUMS)

    def test_bounded_monitor_retains_on_uncertainty(self):
        nonce = "1"*32
        unit = f"burrata-private-export-{nonce}.service"
        owner = {"unit":unit,"nonce":nonce,"pid":12,"startTicks":89}
        worker = {"unit":unit,"nonce":nonce,"entered":True,"ended":True}
        terminal = {"unit":unit,"pid":12,"startTicks":89,"elapsedMs":100,
                    "manager":preflight.COLLECTED,"ownedProcessAbsent":True,"privateSocketsAbsent":True}
        self.assertEqual(preflight.collection_control(owner,worker,[terminal],2000),"collected")
        for key,value in {"manager":{"LoadState":"loaded"},"ownedProcessAbsent":False,
                          "privateSocketsAbsent":False}.items():
            self.assertEqual(preflight.collection_control(owner,worker,[{**terminal,key:value}],2000),
                             "retain")
        for key,value in {"startTicks":90,"elapsedMs":2001}.items():
            with self.assertRaises(ValueError):
                preflight.collection_control(owner,worker,[{**terminal,key:value}],2000)

    def test_repaired_broker_exact_import_without_runtime(self):
        report = preflight.verify_broker_imports(Path(__file__).resolve().parent/"broker")
        self.assertEqual(report["files"],preflight.BROKER_PINS)
        self.assertFalse(report["appInvoked"] or report["servicesInvoked"])


if __name__ == "__main__":
    # The audited import test installs a runtime-denial audit hook for this process.
    unittest.main()
