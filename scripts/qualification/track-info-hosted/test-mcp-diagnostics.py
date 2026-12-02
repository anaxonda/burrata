"""Inert MCP framing, deadline and diagnostic projection controls."""
import io
import json
import os
from pathlib import Path
import runpy
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from bootstrap_evidence import McpDiagnostic, actor_reason, marker, read
from hosted import project_failure

MCP = runpy.run_path(str(HERE / "runtime/mcp-client.py"))
CLIENT = MCP["Client"]
LAYOUT = "inspect_playback_layout"
PHASE = "track-info-route-layout"


def frame(result):
    return json.dumps({"jsonrpc": "2.0", "id": 1, "result": result}).encode() + b"\n"


def sample():
    return {"viewport": {"width": 100, "height": 100}, "elements": [
        {"role": role, "present": True, "visible": True, "x": 0, "y": 0, "width": 80, "height": 10}
        for role in sorted(MCP["ROLES"])]}


class McpDiagnostics(unittest.TestCase):
    def replay(self, raw):
        read_fd, write_fd = os.pipe()
        with os.fdopen(read_fd, "rb") as output, os.fdopen(write_fd, "wb"):
            process = SimpleNamespace(stdin=io.BytesIO(), stdout=output)
            client = CLIENT(process, "read")
            client.buffer.extend(raw)
            receipt = MCP["poll_layout"](client, MCP["renderer"])
            request = json.loads(process.stdin.getvalue())
            self.assertEqual(request["params"], {"name": LAYOUT, "arguments": {}})
            return receipt

    def projected(self, reason, phase=PHASE, **changes):
        raw = {"passed": False, "ownedUnitCollected": True, "ownedStageRemoved": False,
               "lastPhase": phase, "failureReason": reason}
        settings = {"terminal": True, "runtime_stage_absent": False} | changes
        return project_failure(raw, {}, {"files": {"usr/bin/burrata": "fake"}}, "fixture.service", **settings)

    def test_full_positive_jsonrpc_layout_replay(self):
        layout = sample()
        wire = frame({"structuredContent": {"result": layout}, "isError": False})
        self.assertEqual(self.replay(wire), layout)

    def test_scoped_protocol_and_renderer_failures(self):
        layout = sample()
        layout["elements"][0]["role"] = "decoy"
        for raw, reason in (
            (b"{invalid\n", "JSON_RPC_ENVELOPE"),
            (b'{"jsonrpc":"1.0","id":1,"result":{}}\n', "JSON_RPC_ENVELOPE"),
            (b'{"jsonrpc":"2.0","id":1}\n', "REQUIRED_FIELD_MISSING"),
            (frame({}), "REQUIRED_FIELD_MISSING"),
            (frame({"structuredContent": None}), "TOOL_ENVELOPE"),
            (frame({"structuredContent": {"result": {}}}), "REQUIRED_FIELD_MISSING"),
            (frame({"structuredContent": {"result": layout}}), "RENDERER_PREDICATE_REJECTED"),
            (frame({"structuredContent": {"code": "REQUEST_TIMEOUT"}, "isError": True}), "REQUEST_TIMEOUT"),
            (frame({"structuredContent": {"code": "private-decoy"}, "isError": True}), "TOOL_ERROR"),
        ):
            with self.subTest(reason=reason):
                with self.assertRaises(McpDiagnostic) as raised:
                    self.replay(raw)
                self.assertEqual(raised.exception.args, (reason,))
                self.assertEqual(self.projected(reason)["failureReason"], reason)
                self.assertNotIn("failureReason", self.projected(reason, terminal=False))
                self.assertNotIn("failureReason", self.projected(reason, runtime_stage_absent=True))
                self.assertNotIn("failureReason", self.projected(reason, phase="track-info-route-ack"))

    def test_unit_and_phase_bound_wire(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "actor-reason"
            unit = "fixture.service"
            marker(path, unit, (PHASE, "TRANSPORT_TIMEOUT"))
            reason = actor_reason(read(path, unit), PHASE)
            self.assertEqual(self.projected(reason)["failureReason"], "TRANSPORT_TIMEOUT")
            self.assertIsNone(actor_reason(read(path, "decoy.service"), PHASE))
            self.assertIsNone(actor_reason(read(path, unit), "track-info-playback"))
            with self.assertRaises(ValueError):
                marker(path, unit, ("track-info-playback", "RENDERER_PREDICATE_REJECTED"))

    def test_exact_poll_window_and_terminal_categories(self):
        clock = SimpleNamespace(value=0.)
        live_time = MCP["poll"].__globals__["time"]
        def pause(seconds):
            clock.value += seconds

        stub_time = SimpleNamespace(monotonic=lambda: clock.value, sleep=pause)
        self.assertEqual((MCP["LAYOUT_WINDOW_SECONDS"], MCP["LAYOUT_REQUEST_SECONDS"]), (25, 12))
        for failure, reason, requests in (
            (MCP["Unavailable"]("TIMEOUT"), "TIMEOUT", [12, 12]),
            (MCP["TransportTimeout"](), "TRANSPORT_TIMEOUT", [12]),
            (None, "POLL_EXPIRED", [12, 12]),
        ):
            clock.value = 0.
            deadlines = []
            def call(name, timeout):
                self.assertEqual(name, LAYOUT)
                deadlines.append(timeout)
                clock.value += timeout
                if failure is not None:
                    raise failure
                return {}
            with patch.dict(MCP["poll"].__globals__, {"time": stub_time}):
                with self.assertRaises(McpDiagnostic) as raised:
                    MCP["poll_layout"](SimpleNamespace(call=call), lambda _: False)
            self.assertEqual(raised.exception.args, (reason,))
            self.assertEqual(deadlines, requests)
        self.assertIs(MCP["poll"].__globals__["time"], live_time)
        self.assertNotIn("failureReason", self.projected("private-decoy"))
        self.assertEqual(self.projected("TIMEOUT", phase="track-info-playback")["failureReason"], "TIMEOUT")
        self.assertNotIn("failureReason", self.projected("RENDERER_PREDICATE_REJECTED", phase="track-info-playback"))


if __name__ == "__main__":
    unittest.main()
