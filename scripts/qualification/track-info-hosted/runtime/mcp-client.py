"""Bounded private packaged MCP and synthetic WAV qualification."""
from contextlib import contextmanager, closing
import hashlib
import json
import math
import os
from pathlib import Path
import selectors
import sqlite3
import struct
import subprocess
import sys
import time
import wave

from bootstrap_evidence import MCP_TOOL_CODES, McpDiagnostic

RATE = 48000
DURATION = 90
# Allow the 5 s frontend oneshot, up to 4.5 s for artwork completion,
# Linux observation setup, and transport margin.
LAYOUT_REQUEST_SECONDS = 12
LAYOUT_WINDOW_SECONDS = 25
ROLES = set("""footer now_playing transport next_recording scrubber right quality error queue_panel
queue_header queue_title identify queue_close panel_close expanded_player
expanded_artwork expanded_close expanded_cards""".split())
TOOLS = Path("/pkg/usr/lib/Burrata/resources/tools/x86_64-unknown-linux-gnu")
MCP = TOOLS / "burrata-mcp"
PINS = {
    MCP: "204ae822e0eb9f4656409f3a248534606991762f0cf8948e67e5d63b83461439",
    TOOLS / "node": "59595b4982c188d9b7f7361398d8cf5f732aca2010e360705c1af0f36a7b764d",
    TOOLS.parent.parent / "mcp/server.cjs":
        "2ab2d98056b225334075d0483636650562719ffdb2b88a9b60709552f015c39d",
}
LAYERS = ("fixtureSeed", "packagedMcpHandshake", "rendererAcknowledgement", "controlMcpHandshake",
          "controlReadyMuted", "exactTrackLookup", "wavPlayAccepted", "nativeTones", "nativeProgress", "waveformOwnerAgreementAtAcknowledgement", "pauseConfirmed",
          "mcpReaped")
results = dict.fromkeys(LAYERS, False)
failure = {}


def generate(path):
    # Both frequencies have an integer number of cycles in this repeated block.
    block = b"".join(struct.pack("<hh", *(round(6000 * math.sin(math.tau * hz * i / RATE))
                                         for hz in (440, 660))) for i in range(RATE // 20))
    with wave.open(str(path), "wb") as output:
        output.setparams((2, 2, RATE, 0, "NONE", "not compressed"))
        output.writeframes(block * (20 * DURATION))


def seed(profile, wav, schema):
    payload = wav.read_bytes()
    with wave.open(str(wav), "rb") as audio:
        assert (audio.getnchannels(), audio.getsampwidth(), audio.getframerate(),
                audio.getnframes()) == (2, 2, RATE, DURATION * RATE)
        assert any(audio.readframes(480))
    digest = hashlib.sha256(payload).hexdigest()
    track_id = "local:" + digest
    asset_id = "47de286b-1847-4759-aec5-ff46aed61ec7"
    track = dict(id=track_id, provider="local", providerId=digest, sourceUrl=track_id,
                 title="Private stereo fixture", artist="Synthetic qualification",
                 durationSeconds=DURATION, remixers=[], favorite=False, localPath=str(wav),
                 localAvailability="available", assetId=asset_id,
                 provenance={"codec": "wav", "synthetic": True, "manualFields": {"durationSeconds": True}})
    asset = dict(id=asset_id, recordingId=track_id, path=str(wav), hash=digest, sourceCodec="wav",
                 finalCodec="wav", sampleRate=RATE, channels=2, bitDepth=16, durationSeconds=DURATION,
                 sizeBytes=len(payload), processing="existing-local-file", track=track)
    settings = {
        "application": dict(musicDirectory=str(wav.parent), autoPreview=False, previewDelayMs=250,
                            theme="dark", ytDlpPath="", ffmpegPath="", ffprobePath="", jsRuntimePath="",
                            crossfadeEnabled=False, streamingFallbackEnabled=False,
                            streamingFallbackPolicyVersion=1, streamingFallbackSources=[],
                            backgroundSourcePreparation=False, playlistMirroringEnabled=False),
        "automation.permissions.v1": dict(read=True, control=True, manage=False),
        "playbackEngine.v1": "native", "releaseSetupComplete.v1": True,
        "radioRecognitionEnabled.v1": False,
    }
    profile.mkdir(mode=0o700)
    with closing(sqlite3.connect(profile / "burrata.sqlite")) as db:
        db.executescript(schema.read_text())
        with db:
            db.execute("INSERT INTO works(id,title,artist) VALUES(?,?,?)",
                       ("work:" + track_id, track["title"], track["artist"]))
            db.execute("INSERT INTO recordings(id,work_id) VALUES(?,?)", (track_id, "work:" + track_id))
            db.execute("""INSERT INTO catalog_listings(id,provider,provider_id,recording_id,source_url,metadata,updated_at)
                          VALUES(?,?,?,?,?,?,?)""",
                       (track_id, "local", digest, track_id, track_id, json.dumps(track), "2026-10-31T00:00:00Z"))
            db.execute("INSERT INTO local_assets(id,recording_id,path,hash,payload) VALUES(?,?,?,?,?)",
                       (asset_id, track_id, str(wav), digest, json.dumps(asset)))
            db.executemany("INSERT INTO settings(key,value) VALUES(?,?)",
                           ((key, json.dumps(value)) for key, value in settings.items()))
        assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        assert db.execute("SELECT id,provider FROM catalog_listings").fetchall() == [(track_id, "local")]
        assert db.execute("SELECT recording_id,path,hash FROM local_assets").fetchall() == [(track_id, str(wav), digest)]
    storage = profile / "localstorage/tauri_localhost_0.localstorage"
    storage.parent.mkdir(mode=0o700)
    with closing(sqlite3.connect(storage)) as db, db:
        db.execute("CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB NOT NULL ON CONFLICT FAIL)")
        db.execute("INSERT INTO ItemTable VALUES(?,?)", ("burrata.waveform-enabled.v1", "true".encode("utf-16-le")))
    results["fixtureSeed"] = True
    return track_id


class Unavailable(Exception):
    def __init__(self, code):
        self.code = code


class TransportTimeout(Exception):
    pass


class PollExpired(Exception):
    pass



def error_category(error):
    if isinstance(error, McpDiagnostic):
        return error.args[0]
    if isinstance(error, Unavailable):
        return error.code if type(error.code) is str and error.code in MCP_TOOL_CODES else "TOOL_ERROR"
    if isinstance(error, TransportTimeout):
        return "TRANSPORT_TIMEOUT"
    if isinstance(error, PollExpired):
        return "POLL_EXPIRED"
    if isinstance(error, (AssertionError, KeyError, ValueError, TypeError)):
        return "PROOF_OR_PROTOCOL_REJECTED"
    return "REQUEST_FAILED"


@contextmanager
def proof_boundary(category):
    try:
        yield
    except KeyError:
        raise McpDiagnostic("REQUIRED_FIELD_MISSING") from None
    except (AssertionError, AttributeError, TypeError, ValueError):
        raise McpDiagnostic(category) from None


def diagnosed(call, *args, **kwargs):
    try:
        return call(*args, **kwargs)
    except McpDiagnostic:
        raise
    except KeyError:
        raise McpDiagnostic("REQUIRED_FIELD_MISSING") from None
    except Exception as error:
        raise McpDiagnostic(error_category(error)) from None


@contextmanager
def layer(name):
    try:
        yield
    except Exception as error:
        # A pause failure must leave the first failing layer visible.
        if not failure:
            failure.update(stage=name, category=error_category(error))
        raise
    else:
        results[name] = True


class Client:
    LIMIT = 256 * 1024

    def __init__(self, process, scope, read_tools=None):
        self.process = process
        self.scope = scope
        self.read_tools = read_tools or {"inspect_playback_layout", "inspect_native_output", "playback_state", "get_track"}
        self.buffer = bytearray()
        self.seq = 0
        self.timed_out = set()

    def request(self, method, params=None, timeout=3, notification=False):
        message = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            message["params"] = params
        if not notification:
            self.seq += 1
            message["id"] = self.seq
        self.process.stdin.write(json.dumps(message).encode() + b"\n")
        self.process.stdin.flush()
        if notification:
            return None
        deadline = time.monotonic() + timeout
        with selectors.DefaultSelector() as selector:
            selector.register(self.process.stdout, selectors.EVENT_READ)
            while True:
                if time.monotonic() >= deadline:
                    self.timed_out.add(self.seq)
                    raise TransportTimeout
                if b"\n" not in self.buffer:
                    if not selector.select(max(0, deadline - time.monotonic())):
                        self.timed_out.add(self.seq)
                        raise TransportTimeout
                    data = os.read(self.process.stdout.fileno(), 16384)
                    with proof_boundary("JSON_RPC_ENVELOPE"):
                        assert data, "MCP closed"
                        self.buffer.extend(data)
                        assert len(self.buffer) <= self.LIMIT, "MCP response bound"
                    continue
                line, _, left = self.buffer.partition(b"\n")
                self.buffer = bytearray(left)
                with proof_boundary("JSON_RPC_ENVELOPE"):
                    response = json.loads(line)
                    assert response["jsonrpc"] == "2.0"
                    if "id" not in response and "method" in response:
                        continue
                    response_id = response["id"]
                    assert type(response_id) is int
                    if response_id in self.timed_out:
                        self.timed_out.remove(response_id)
                        continue
                    assert response_id == self.seq
                    assert "error" not in response
                    return response["result"]

    def initialize(self):
        ready = self.request("initialize", {"protocolVersion": "2025-03-26", "capabilities": {},
                                             "clientInfo": {"name": "private-fixture", "version": "1"}}, timeout=8)
        assert ready["protocolVersion"] in {"2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"}
        assert isinstance(ready["capabilities"]["tools"], dict)
        self.request("notifications/initialized", notification=True)
        names = {tool["name"] for tool in self.request("tools/list", timeout=8)["tools"]}
        if self.scope == "read":
            assert self.read_tools <= names
            assert not {"play_tracks", "pause_playback"} & names
        else:
            assert {"play_tracks", "pause_playback"} <= names

    def call(self, name, arguments=None, timeout=3):
        allowed = (self.read_tools if self.scope == "read" else {"set_volume", "play_tracks", "pause_playback"})
        assert name in allowed
        result = self.request("tools/call", {"name": name, "arguments": arguments or {}}, timeout)
        with proof_boundary("TOOL_ENVELOPE"):
            body = result["structuredContent"]
            if result.get("isError"):
                code = body.get("error", body)["code"]
                raise Unavailable(code)
            return body["result"]


@contextmanager
def session(command, env, discovery, scope, stop, read_tools=None):
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, env={**env, "BURRATA_AUTOMATION_FILE": str(discovery)},
                          start_new_session=True) as process:
        try:
            client = Client(process, scope, read_tools)
            diagnosed(client.initialize)
            results["packagedMcpHandshake" if scope == "read" else "controlMcpHandshake"] = True
            yield client
        finally:
            stop(process, whole_group=True)


def positive(value):
    return type(value) in {int, float} and math.isfinite(value) and value > 0


def renderer(layout):
    viewport = layout["viewport"]
    elements = layout["elements"]
    assert len(elements) == len(ROLES) and {row["role"] for row in elements} == ROLES
    assert all(positive(viewport[key]) for key in ("width", "height"))
    for row in elements:
        if row["role"] not in {"footer", "transport"}:
            continue
        assert row["present"] is True and row["visible"] is True
        for origin, size in (("x", "width"), ("y", "height")):
            assert type(row[origin]) in {int, float} and math.isfinite(row[origin]) and row[origin] >= 0
            assert positive(row[size]) and row[origin] + row[size] <= viewport[size]
    return True


def native(sample, track_id):
    if not (sample.get("engine") == "native" and sample.get("trackId") == track_id and
            sample.get("evidence") == "PCM consumed by the Native output mixer" and
            type(sample.get("generation")) is int and sample["generation"] > 0 and
            type(sample.get("seekSerial")) is int and sample["seekSerial"] >= 0 and
            sample.get("channels") == 2 and type(sample.get("sampleRate")) is int and sample["sampleRate"] >= 8000 and
            positive(sample.get("position")) and positive(sample.get("capturedSeconds")) and sample["capturedSeconds"] >= 2.9):
        return False
    left, right = sample["measurements"]
    return (all(positive(channel["rms"]) and .025 < channel["rms"] < .25 for channel in (left, right))
            and left["tone440"] > .06 and 0 <= left["tone660"] < left["tone440"] * .05
            and right["tone660"] > .05 and 0 <= right["tone440"] < right["tone660"] * .05)


def advances(first, second):
    return (all(first[key] == second[key] for key in ("trackId", "generation", "seekSerial"))
            and second["position"] - first["position"] >= .5)


def waveform(layout, owner):
    sample = layout.get("waveformDiagnostics") or {}
    renderer_owner = layout.get("liveBpmDiagnostics") or {}
    if renderer_owner.get("engine") != "native":
        return False
    for key in ("generation", "seekSerial"):
        value = renderer_owner.get(key)
        if type(value) is not int or value != owner[key]:
            return False
    return (sample.get("reasonCode") == "waveform-ready" and type(sample.get("populatedBins")) is int
            and sample["populatedBins"] > 0 and all(sample.get(key) is True for key in
                   ("displayBindingMatches", "generationMatches", "trackMatches")))


def poll(action, accepts, seconds, request_seconds=3, *, full_request_window=False):
    deadline = time.monotonic() + seconds
    last_error = None
    while time.monotonic() < deadline:
        try:
            remaining = deadline - time.monotonic()
            if full_request_window and remaining < request_seconds:
                break
            sample = action(min(request_seconds, max(.01, remaining)))
            last_error = None
            if accepts(sample):
                return sample
        except Unavailable as error:
            if error.code not in ("FRONTEND_NOT_READY", "OPERATION_FAILED", "TIMEOUT"):
                raise
            last_error = error
        time.sleep(.15)
    if last_error is not None:
        raise last_error
    raise PollExpired


def poll_layout(read, accepts):
    def validate(layout):
        with proof_boundary("RENDERER_PREDICATE_REJECTED"):
            return accepts(layout)

    return diagnosed(poll, lambda timeout: read.call("inspect_playback_layout", timeout=timeout),
                     validate, LAYOUT_WINDOW_SECONDS, request_seconds=LAYOUT_REQUEST_SECONDS,
                     full_request_window=True)


def qualify(command, env, discovery, control_discovery, track_id, stop):
    with session(command, env, discovery, "read", stop) as read:
        poll_layout(read, renderer)
        results["rendererAcknowledgement"] = True
        with session(command, env, control_discovery, "control", stop) as control:
            def mute(timeout):
                control.call("set_volume", {"volume": 0}, timeout)
                return True

            with layer("controlReadyMuted"):
                poll(mute, bool, 14, request_seconds=8)
            with layer("exactTrackLookup"):
                track = read.call("get_track", {"trackId": track_id}, timeout=8)["track"]
                assert track.get("id") == track_id and track.get("provider") == "local"
                assert track.get("localAvailability") == "available"

            try:
                with layer("wavPlayAccepted"):
                    control.call("play_tracks", {"trackIds": [track_id]}, timeout=28)
                sample = lambda timeout: read.call("inspect_native_output", timeout=timeout)
                with layer("nativeTones"):
                    first = poll(sample, lambda report: native(report, track_id), 12, request_seconds=5)
                with layer("nativeProgress"):
                    second = poll(sample, lambda report: native(report, track_id) and advances(first, report),
                                  5, request_seconds=4)
                with layer("waveformOwnerAgreementAtAcknowledgement"):
                    poll_layout(read, lambda layout: waveform(layout, second))
                    active = read.call("playback_state", {"offset": 0, "limit": 1}, timeout=5)
                    assert active["status"] == "playing" and active["trackId"] == track_id
                    assert active["generation"] == second["generation"] and active["seekSerial"] == second["seekSerial"]
            finally:
                try:
                    control.call("pause_playback", timeout=6)
                except Exception as error:
                    if not failure:
                        failure.update(stage="pauseConfirmed", category=error_category(error))
                        raise
            with layer("pauseConfirmed"):
                paused = read.call("playback_state", {"offset": 0, "limit": 1}, timeout=5)
                assert paused["paused"] is True and paused["status"] == "paused"
                assert paused["trackId"] == track_id and paused["generation"] == second["generation"]
    results["mcpReaped"] = True


def negative_assertions(track_id):
    layout = {"viewport": {"width": 100, "height": 100},
              "elements": [dict(role=role, present=True, visible=True, x=0, y=0, width=20, height=20)
                           for role in sorted(ROLES)]}
    assert renderer(layout)
    layout["elements"][-1] = layout["elements"][0]
    try:
        renderer(layout)
    except AssertionError:
        pass
    else:
        raise AssertionError("Duplicate renderer role accepted")
    sample = dict(engine="native", trackId=track_id, generation=1, seekSerial=0, channels=2,
                  sampleRate=48000, position=3, capturedSeconds=3,
                  evidence="PCM consumed by the Native output mixer",
                  measurements=[dict(rms=.12, tone440=.12, tone660=.001),
                                dict(rms=.12, tone440=.001, tone660=.12)])
    assert native(sample, track_id)
    assert not native({**sample, "trackId": "foreign-track"}, track_id)
    assert not native({**sample, "measurements": list(reversed(sample["measurements"]))}, track_id)
    assert not native({**sample, "measurements": [dict(rms=0)] * 2}, track_id)
    assert not advances(sample, {**sample, "generation": 2, "position": 4})
    assert not advances(sample, {**sample, "position": 3.4})
    view = dict(reasonCode="waveform-ready", populatedBins=8, displayBindingMatches=True,
                generationMatches=True, trackMatches=True)
    owner = dict(engine="native", generation=sample["generation"], seekSerial=sample["seekSerial"])
    layout = {"waveformDiagnostics": view, "liveBpmDiagnostics": owner}
    assert waveform(layout, sample)
    assert not waveform({**layout, "waveformDiagnostics": {**view, "trackMatches": False}}, sample)
    assert not waveform({"waveformDiagnostics": view}, sample)
    for wrong_owner in ({**owner, "generation": 2}, {**owner, "seekSerial": 1},
                        {**owner, "seekSerial": False}, {**owner, "generation": None}):
        assert not waveform({**layout, "liveBpmDiagnostics": wrong_owner}, sample)
    results["rendererWrongOwnerRejected"] = True
    sentinel = "token=fixture-private /state/profile https://fixture.invalid"
    for name, error, category in (
        ("controlReadyMuted", Unavailable("OPERATION_FAILED"), "OPERATION_FAILED"),
        ("exactTrackLookup", AssertionError(sentinel), "PROOF_OR_PROTOCOL_REJECTED"),
        ("wavPlayAccepted", TransportTimeout(), "TRANSPORT_TIMEOUT"),
        ("nativeTones", Unavailable(sentinel), "TOOL_ERROR"),
    ):
        try:
            with layer(name):
                raise error
        except type(error):
            assert failure == {"stage": name, "category": category}
            failure.clear()
    results["fixedStageErrorsAndPrivacyVerified"] = True
    results["negativeAssertions"] = True


if __name__ == "__main__":
    generate(Path(sys.argv[1]))
