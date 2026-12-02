from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from bootstrap_evidence import actor_reason, marker, project, read
from hosted import project_failure


class BootstrapEvidence(unittest.TestCase):
    def test_fixed_gate_and_startup_bound_to_unit(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            gate, startup = root / "bootstrap-gate", root / "bootstrap-startup"
            unit = "exact.service"
            marker(gate, unit, ("app-run",))
            marker(gate, unit, ("discovery-wait",))
            marker(startup, unit, ("store-opening", "nonzero-exit"))
            self.assertEqual(project(read(gate, unit), read(startup, unit)),
                             {"bootstrapGate": "discovery-wait", "lastStartupPhase": "store-opening",
                              "processOutcome": "nonzero-exit"})
            self.assertEqual(project(read(gate, "other.service"), read(startup, "other.service")), {})
            with self.assertRaises(ValueError):
                marker(gate, unit, ("raw startup exception",))
            startup.chmod(0o644)
            self.assertEqual(read(startup, unit), ())

    def test_actor_reason_is_fixed_and_bound_to_unit_and_phase(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "actor-reason"
            phase = "track-info-rows"
            unit = "exact.service"
            marker(path, unit, (phase, "target-absent"))
            self.assertEqual(actor_reason(read(path, unit), phase), "target-absent")
            self.assertIsNone(actor_reason(read(path, "other.service"), phase))
            self.assertIsNone(actor_reason(read(path, unit), "track-info-a-menu"))
            with self.assertRaises(ValueError):
                marker(path, unit, (phase, "raw exception"))
            path.write_bytes(b"x" * 161)
            self.assertIsNone(actor_reason(read(path, unit), phase))

    def test_terminal_collection_required_before_report(self):
        pins = {"files": {"usr/bin/burrata": "b"*64}}
        for gate in ("driver-load", "mounts", "fixture", "package-pins", "app-run",
                     "discovery-wait", "live-elf", "discovery-file", "listener-owner",
                     "read-tools", "mcp-open", "fixture-read", "panel-actor"):
            args = ({"bootstrapEvidence": {"bootstrapGate": gate}}, {}, pins, "exact.service")
            self.assertEqual(project_failure(*args, terminal=True,
                                             runtime_stage_absent=False)["bootstrapGate"], gate)
            self.assertNotIn("bootstrapGate", project_failure(*args, terminal=False,
                                                               runtime_stage_absent=False))
        self.assertEqual(project((["private"],), ([], "nonzero-exit")), {})


if __name__ == "__main__":
    unittest.main()
