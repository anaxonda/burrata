"""Held private startup sampler. The harness supplies owned transport ports."""
from copy import deepcopy
from dataclasses import dataclass
import hmac
import re
import secrets

from collector import HEX, PIN, bracket, collect, number, require

LINEAGE = "2ac853836febb0bc620c83ac63d5c1a5a62aa860"
LINEAGE_TREE = "0aba69b9888a89c61c17244e301ccadb7aaf1221"
NATIVE_TREE = "89351116a557e369f795bfe20b4160253ed14438"
PHASES = ("windowCreated", "storageOpen", "migrations", "firstIpcServed", "deferredWorkStarted")


@dataclass(frozen=True)
class Owner:
    """Verified out-of-band by the harness or native bridge, never page/status JSON."""
    nonce: str
    pid: int
    start_ticks: int
    executable_sha256: str
    main_webview: str
    generation: str
    listener: str

    def validate(self):
        require(type(self.pid) is int and self.pid > 0 and type(self.start_ticks) is int and self.start_ticks > 0,
                "invalid-process-owner")
        require(all(isinstance(s, str) and HEX.fullmatch(s)
                    for s in (self.nonce, self.main_webview, self.generation, self.listener)), "invalid-owner-token")
        require(isinstance(self.executable_sha256, str)
                and re.fullmatch(r"[0-9a-f]{64}", self.executable_sha256), "invalid-owner-executable")


@dataclass(frozen=True)
class Reply:
    owner: Owner
    challenge: str
    payload: dict


class Sampler:
    """Collect early, ready and late observations in one verified launch."""

    def __init__(self, owner, package, ports, *, lineage, source_tree, token=lambda: secrets.token_hex(16)):
        require(lineage == LINEAGE and source_tree == NATIVE_TREE, "wrong-held-source-lineage")
        owner.validate()
        require(set(package) == {"commit", "packageRunId", "artifactId", "archiveSha256", "debSha256", "elfSha256"}
                and isinstance(package["commit"], str) and re.fullmatch(r"[0-9a-f]{40}", package["commit"])
                and all(type(package[k]) is int and package[k] > 0 for k in ("packageRunId", "artifactId"))
                and all(isinstance(package[k], str) and re.fullmatch(r"[0-9a-f]{64}", package[k])
                        for k in ("archiveSha256", "debSha256", "elfSha256")), "invalid-approved-package-pin")
        require(package["commit"] not in {LINEAGE, PIN["commit"]}
                and package["elfSha256"] != PIN["elfSha256"], "instrumented-package-must-have-distinct-source")
        require(owner.executable_sha256 == package["elfSha256"], "wrong-launched-executable")
        self.owner = owner
        self.package = deepcopy(package)
        self.ports = ports
        self.token = token
        self.used = {owner.nonce}
        self.state = "new"
        self.native = []
        self.webview = []
        self.epochs = []
        self.phases = {}
        self.ready = None

    def _assert_owner(self):
        require(self.ports.owner() == self.owner, "stale-launch-or-document")

    def _request(self, port, *args):
        self._assert_owner()
        token = self.token()
        require(isinstance(token, str) and HEX.fullmatch(token) and token not in self.used,
                "reused-or-invalid-challenge")
        self.used.add(token)
        before = self.ports.monotonic_ms()
        reply = port(self.owner, token, *args)
        after = self.ports.monotonic_ms()
        self._assert_owner()
        bounds = [before, after]
        bracket(bounds)
        require(isinstance(reply, Reply) and reply.owner == self.owner, "foreign-reply-owner")
        require(isinstance(reply.challenge, str) and HEX.fullmatch(reply.challenge)
                and hmac.compare_digest(reply.challenge, token),
                "stale-reply-challenge")
        require(isinstance(reply.payload, dict), "malformed-reply")
        return bounds, reply.payload

    def _epoch(self):
        before = self.ports.monotonic_ms()
        epoch = self.ports.epoch_ms()
        bounds = [before, self.ports.monotonic_ms()]
        bracket(bounds)
        return {"hostBracketMs": bounds, "epochMs": number(epoch, "bad-host-epoch", 1e12, 1e13)}

    def _calibrate(self):
        bounds, summary = self._request(self.ports.status, "summary")
        require(summary.get("running") is True and isinstance(summary.get("startupPhasesMs"), dict),
                "invalid-native-status")
        elapsed = number(summary.get("nativeElapsedMs"), "missing-or-invalid-native-clock")
        values = summary["startupPhasesMs"]
        require(type(values.get("processStart")) is int and values["processStart"] == 0, "wrong-native-origin")
        phases = {name: number(values[name], "invalid-native-phase", high=elapsed)
                  for name in PHASES if values.get(name) is not None}
        require(all(phases.get(name) == value for name, value in self.phases.items()), "native-phase-changed")
        view_bounds, pair = self._request(self.ports.webview_clock)
        require(set(pair) == {"timeOriginEpochMs", "nowMs"}, "malformed-atomic-webview-pair")
        origin = number(pair["timeOriginEpochMs"], "bad-webview-origin", 1e12, 1e13)
        now = number(pair["nowMs"], "bad-webview-clock")
        require(not self.webview or origin == self.webview[0]["timeOriginEpochMs"], "stale-webview-origin")
        self.native.append({"hostBracketMs": bounds, "nativeElapsedMs": elapsed})
        self.webview.append({"hostBracketMs": view_bounds, "timeOriginEpochMs": origin, "nowMs": now})
        self.phases = phases

    def early(self):
        require(self.state == "new", "unexpected-capture-state")
        self.state = "failed"
        self.epochs.append(self._epoch())
        self._calibrate()
        self.state = "early"

    def observe_ready(self):
        require(self.state == "early", "unexpected-capture-state")
        self.state = "failed"
        bounds, status = self._request(self.ports.status, "full")
        require(status.get("running") is True, "invalid-ready-status")
        timings = status.get("startupTimings")
        if timings is None:
            self.state = "early"
            return False
        require(isinstance(timings, dict), "invalid-ready-status")
        if "shell.interactive" not in timings:
            self.state = "early"
            return False
        ready = number(timings["shell.interactive"], "invalid-ready-mark")
        self.ready = ready, bounds
        self.state = "ready"
        return True

    def late(self):
        require(self.state == "ready", "unexpected-capture-state")
        self.state = "failed"
        self._calibrate()
        self.epochs.append(self._epoch())
        self.state = "late"

    def finish(self, frame_owner, surface_id, frames):
        require(self.state == "late", "unexpected-capture-state")
        self.state = "failed"
        self._assert_owner()
        require(frame_owner == self.owner and isinstance(surface_id, str) and HEX.fullmatch(surface_id),
                "foreign-frame-owner")
        require("identity" not in frames, "unexpected-frame-identity")
        identity = {"launchNonce": self.owner.nonce, "pid": self.owner.pid, "pidStartTicks": self.owner.start_ticks,
                    "webviewId": self.owner.generation, "surfaceId": surface_id}
        ready, ready_bounds = self.ready
        data = {"schemaVersion": 1, "package": self.package, "identity": identity,
                "hostEpochSamples": self.epochs,
                "native": {"identity": identity, "samples": self.native, "phasesMs": self.phases},
                "webview": {"identity": identity, "samples": self.webview,
                            "timeOriginEpochMs": self.webview[0]["timeOriginEpochMs"],
                            "shellInteractiveMs": ready, "readyObservationBracketMs": ready_bounds},
                "frames": {**frames, "identity": identity}}
        result = collect(data, expected_package=self.package)
        self.state = "complete"
        return result
