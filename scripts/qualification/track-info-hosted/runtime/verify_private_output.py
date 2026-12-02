"""Verify the reviewed exact renderer/WAV wrapper's captured stdout and exit status."""
import argparse
import json
from pathlib import Path


CLEANUP = "Owned transient unit collected and disk stage removed."
RUNTIME_FLAGS = (
    "passed", "onePrivateSinkAndMonitor", "waylandClientConnected",
    "privateBusNoExternalActivation", "allOwnedServicesReaped", "privateSocketsRemoved",
    "loopbackOnly", "appRunVerified", "liveElfVerified", "privateDiscoveryListenerVerified",
    "readOnlyAutomationToolsResponded", "appReaped", "readOnlyMountsVerified",
)
STUB_FLAGS = ("negativeDiscoveryCases", "profileMismatchRejected")
WAV_FLAGS = (
    "fixtureSeed", "packagedMcpHandshake", "rendererAcknowledgement", "controlMcpHandshake",
    "wavPlayAccepted", "nativeTones", "nativeProgress",
    "waveformOwnerAgreementAtAcknowledgement", "pauseConfirmed", "mcpReaped",
)
WAV_PREFLIGHT = ("controlReadyMuted", "exactTrackLookup")
PRIVATE_ALSA_FLAG = "privateAlsaConfigured"
PARTIAL_PROOFS = ("fixtureSeed", "packagedMcpHandshake", "rendererAcknowledgement",
                  "controlMcpHandshake")
FAILURE_CODES = frozenset("""
    FRONTEND_NOT_READY OPERATION_FAILED TIMEOUT REQUEST_TIMEOUT NETWORK_UNAVAILABLE
    PLAYER_NOT_RUNNING INVALID_ARGUMENT NOT_FOUND UNAUTHORIZED PERMISSION_DENIED
    RESULT_TOO_LARGE TOOL_ERROR TRANSPORT_TIMEOUT POLL_EXPIRED PROOF_OR_PROTOCOL_REJECTED
    REQUEST_FAILED
""".split())
FIRST_ATTEMPT = {
    "sourceCommit": "f58bf0bb8b16873a454aa0bb55eff043695fa513",
    "driverSha256": "d71a91b02d103a5fc481fbeac806d93aeb27f5d35e85a924711c852ad03295d5",
    "mode": "exact",
    "result": "playback-incomplete",
    "classification": ("The first driver only identified bootstrap-error after control "
                       "handshake. The underlying failure stage is still unresolved."),
}
INCOMPLETE_PLAYBACK = ("wavPlayAccepted", "nativeTones", "nativeProgress",
                       "waveformOwnerAgreementAtAcknowledgement", "pauseConfirmed")


def unique_fields(pairs):
    fields = {}
    for name, value in pairs:
        if name in fields:
            raise ValueError("duplicate JSON field")
        fields[name] = value
    return fields


def require_flags(report, enabled, disabled=(), *, extra=()):
    if not isinstance(report, dict) or set(report) != set(enabled + disabled + extra):
        raise ValueError("missing or unapproved receipt fields")
    for name in enabled:
        if report[name] is not True:
            raise ValueError(f"{name} must be true")
    for name in disabled:
        if report[name] is not False:
            raise ValueError(f"{name} must be false")


def verify_partial(report, exit_status, invocation):
    # The failure JSON omits mode. Only trusted invocation metadata can supply it.
    if invocation != "--review-approved-renderer" or exit_status != 1:
        raise ValueError("partial receipt requires the exact renderer invocation and exit status 1")
    extra = ("failedPhase", "category", "rendererWav")
    detailed = "rendererWavFailure" in report
    if detailed:
        extra += ("rendererWavFailure",)
    require_flags(report, (), ("passed",), extra=extra)
    if report["failedPhase"] != "private-app-bootstrap" or report["category"] not in (
        "bootstrap-check", "bootstrap-error",
    ):
        raise ValueError("unexpected partial failure phase or category")
    proved = PARTIAL_PROOFS + (WAV_PREFLIGHT if detailed else ())
    layers = WAV_FLAGS + (WAV_PREFLIGHT if detailed else ())
    require_flags(report["rendererWav"], proved, tuple(key for key in layers if key not in proved))
    if detailed:
        failure = report["rendererWavFailure"]
        if (not isinstance(failure, dict) or set(failure) != {"stage", "category"}
                or failure["stage"] != "wavPlayAccepted"
                or not isinstance(failure["category"], str)
                or failure["category"] not in FAILURE_CODES):
            raise ValueError("unexpected play failure detail")

    return partial_verdict()


def verify_first_attempt(report):
    if (not isinstance(report, dict) or set(report) != FIRST_ATTEMPT.keys() | {"proved", "incomplete"}
            or any(report[key] != value for key, value in FIRST_ATTEMPT.items())
            or report["incomplete"] != list(INCOMPLETE_PLAYBACK)):
        raise ValueError("first-attempt projection does not match the recorded incomplete run")
    require_flags(report["proved"], PARTIAL_PROOFS + ("ownedUnitCollectedAndScratchRemoved",))
    return partial_verdict()


def partial_verdict():
    return {
        "scope": "packaged-renderer-pre-play",
        "playback": "incomplete",
        "packagedMcpHandshake": True,
        "rendererAcknowledgement": True,
        "controlMcpHandshake": True,
        "ownedTeardownConfirmed": True,
    }


def verify(stdout, exit_status, *, invocation=None):
    if type(exit_status) is not int:
        raise ValueError("wrapper exit status must be an integer")
    if len(stdout) > 8192:
        raise ValueError("stdout exceeds 8 KiB")
    lines = stdout.splitlines()
    if len(lines) != 2 or lines[1] != CLEANUP:
        raise ValueError("expected one JSON receipt and its outer teardown confirmation")
    report = json.loads(lines[0], object_pairs_hook=unique_fields)
    if isinstance(report, dict) and report.get("passed") is False:
        return verify_partial(report, exit_status, invocation)
    if exit_status != 0:
        raise ValueError("wrapper exit status must be zero for full success")
    wav = report.get("rendererWav") if isinstance(report, dict) else None
    extended = isinstance(report, dict) and (
        PRIVATE_ALSA_FLAG in report or (isinstance(wav, dict) and any(key in wav for key in WAV_PREFLIGHT))
    )
    runtime_flags = RUNTIME_FLAGS + ((PRIVATE_ALSA_FLAG,) if extended else ())
    require_flags(report, runtime_flags, STUB_FLAGS, extra=("mode", "rendererWav"))
    if report["mode"] != "exact":
        raise ValueError("exact packaged mode required")
    require_flags(wav, WAV_FLAGS + (WAV_PREFLIGHT if extended else ()))
    return {
        "scope": "packaged-renderer-and-synthetic-local-wav",
        "ownedPrivateSinkAndMonitorAvailable": True,
        "nativeMixerConsumedExpectedStereoTones": True,
        "rendererOwnerAgreementAtAcknowledgement": True,
        "ownedTeardownConfirmed": True,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stdout", type=Path, help="stdout from the single reviewed exact wrapper invocation")
    parser.add_argument("--exit-status", type=int, help="exit status of that same invocation")
    parser.add_argument("--first-attempt-projection", action="store_true",
                        help="validate the retained projected JSON instead of wrapper stdout")
    parser.add_argument("--exact-renderer-invocation", action="store_true",
                        help="trusted capture used the reviewed --review-approved-renderer mode")
    args = parser.parse_args()
    try:
        with args.stdout.open("rb") as stream:
            data = stream.read(8193)
        if len(data) > 8192:
            raise ValueError("input exceeds 8 KiB")
        if args.first_attempt_projection:
            if args.exit_status is not None or args.exact_renderer_invocation:
                raise ValueError("wrapper capture options do not apply to the retained projection")
            verdict = verify_first_attempt(json.loads(data, object_pairs_hook=unique_fields))
        else:
            invocation = "--review-approved-renderer" if args.exact_renderer_invocation else None
            verdict = verify(data.decode("utf-8"), args.exit_status, invocation=invocation)
    except (OSError, ValueError) as error:
        parser.exit(1, f"Rejected: {error}\n")
    print(json.dumps(verdict))


if __name__ == "__main__":
    main()
