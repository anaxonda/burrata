"""Project only fixed managed-provider diagnostics from stock libtest failure output."""
import json
import re
import sys

SPOTIFY = "managed_provider_session::tests::typed_worker_preserves_spotify_diagnostics_and_transport_classes"
CREATION = ("managed_provider_session::verification_creation_receipt_tests::"
            "typed_worker_receipt_preserves_dispatch_without_string_framing_and_rejects_wrong_attempt")
CASES = {SPOTIFY: ["SpotifySignIn"],
         CREATION: ["CreationPreDispatch", "CreationPostDispatch", "CreationWrongAttempt"]}
PHASES = {"Entry", "Spawned", "PipesAcquired", "RequestWritten", "InputClosed", "OutputEof",
          "ChildWaited", "EnvelopeDecoded"}
KINDS = {"SignInRequired", "VerificationRequired", "RateLimited", "RequestTimeout", "ApiDenied",
         "NotFound", "ProviderChanged", "CursorResetRequired", "OutcomeUnknown", "Cancelled",
         "Deadline", "Other"}
TRANSPORT = {"None", *(f"Some({name})" for name in
                      ("Start", "Input", "Output", "Write", "Close", "Read", "Oversize",
                       "Wait", "Exit", "InvalidData", "MissingResult"))}
RECEIPTS = {"NotApplicable", "Unreached", "Absent", "RejectedShape", "RequestUnbound",
            "WrongAttempt", "Bound"}
PREFIX = "managed-provider-ci-v1"
STAMP = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{1,9}Z ")
HEADER = re.compile(r"---- ([A-Za-z0-9_:]+) stdout ----")
SAMPLE = re.compile(PREFIX + r" case=([A-Za-z]+) phase=([A-Za-z]+) kind=([A-Za-z]+)"
                    r" transport=([A-Za-z()]+) receipt=([A-Za-z]+)")


def sample(raw):
    if len(raw) > 256:
        raise ValueError("sample-line-bound")
    match = SAMPLE.fullmatch(raw)
    if not match:
        raise ValueError("sample-shape")
    case, phase, kind, transport, receipt = match.groups()
    if not (any(case in lanes for lanes in CASES.values()) and phase in PHASES and kind in KINDS
            and transport in TRANSPORT and receipt in RECEIPTS):
        raise ValueError("sample-enum")
    if (case == "SpotifySignIn") != (receipt == "NotApplicable"):
        raise ValueError("sample-case-receipt")
    if (receipt not in {"NotApplicable", "Unreached"}
            and (phase != "EnvelopeDecoded" or transport != "None" or kind in {"Deadline", "Cancelled"})):
        raise ValueError("sample-phase-receipt")
    return dict(case=case, phase=phase, kind=kind, transport=transport, receipt=receipt)


def project(lines):
    current = None
    attempted = set()
    bodies = {key: [] for key in CASES}
    total = 0
    for line in lines:
        total += len(line)
        if total > 32 * 1024**2:
            raise ValueError("log-bound")
        raw = STAMP.sub("", line.rstrip("\r\n"), count=1)
        header = HEADER.fullmatch(raw)
        if header or raw == "failures:" or raw.startswith("test result:"):
            current = header[1] if header and header[1] in CASES else None
            if current:
                if current in attempted:
                    raise ValueError("duplicate-stock-failure-block")
                attempted.add(current)
        if current and raw.startswith(PREFIX):
            record = sample(raw)
            observed = bodies[current]
            allowed = CASES[current]
            if len(observed) >= len(allowed) or record["case"] != allowed[len(observed)]:
                raise ValueError("sample-case-order")
            observed.append(record)
    return {("spotify" if key == SPOTIFY else "creation"):
            {"samples": body, "coverage": ("observed" if body else "unavailable")}
            for key, body in bodies.items()}


if __name__ == "__main__":
    with open(sys.argv[1], encoding="utf-8", errors="strict") as log:
        print(json.dumps(project(log), sort_keys=True))
