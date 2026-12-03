"""Fixed-field, startup-only evidence from an independently owned session."""
import json
from pathlib import Path
import subprocess
import sys
import time


PHASES = ("processStart", "storageOpen", "migrations", "windowCreated",
          "firstIpcServed", "deferredWorkStarted")
KNOWN_GATES = {"hydration-pending", "native-restore-pending",
               "hydration-preferences-refused", "hydration-playback-refused", "native-restore-refused"}
AX_RESULTS = KNOWN_GATES | {"not-sampled", "owner-lost", "owner-check-error",
                           "document-unverified", "scan-incomplete", "no-match",
                           "candidate-refused", "scan-error"}
CLOSE_RESULTS = {"closed", "no-app-child", "app-child-still-live", "close-timeout",
                 "close-os-error", "close-proof-error", "close-error"}
LAYOUT_RESULTS = {"not-sampled", "ready", "admission-error", "ownership-refused",
                  "TRANSPORT_TIMEOUT", "POLL_EXPIRED", "PROOF_OR_PROTOCOL_REJECTED",
                  "REQUEST_FAILED", "TOOL_ERROR"}


def owned(session):
    try:
        return "verified" if session.owns_session() is True else "owner-lost"
    except Exception:
        return "owner-check-error"


def status_sample(session):
    if owned(session) != "verified":
        return {}, "owner-unverified"
    try:
        report = session.read_client().call("get_app_status", {"detail": "summary"}, timeout=2)
        phases = report.get("startupPhasesMs")
        fields = {key: type(phases.get(key)) is int and 0 <= phases[key] <= 600_000
                  for key in PHASES} if isinstance(phases, dict) else {}
    except Exception:
        return {}, "status-error"
    if owned(session) != "verified":
        return {}, "owner-unverified"
    return fields, "sampled" if fields else "unavailable"


def ax_sample(session, projector):
    state = owned(session)
    if state != "verified":
        return state
    try:
        nodes, complete = session.owned_startup_candidates()
        if not complete:
            result = "scan-incomplete"
        elif not nodes:
            result = "no-match"
        elif len(nodes) != 1:
            result = "scan-incomplete"
        else:
            result = projector.project([projector.Candidate(**nodes[0])], scan_complete=True)
            if result not in KNOWN_GATES:
                result = "candidate-refused"
    except AssertionError:
        result = "document-unverified"
    except Exception:
        result = "scan-error"
    state = owned(session)
    return result if state == "verified" else state


def run_startup(session, projector, pin):
    report = {"schema": "burrata.desktop-startup-diagnostic.v1", "provenance": pin,
              "appAdmission": False, "layout": "not-sampled", "layoutElapsedMs": 0,
              "nativePhasePresence": {}, "nativeSample": "not-sampled", "ax": "not-sampled",
              "innerClose": "no-app-child"}
    try:
        session.start()
        report["appAdmission"] = session.admitted_provenance() == pin and owned(session) == "verified"
        if not report["appAdmission"]:
            report["layout"] = "ownership-refused"
            return report
        began = time.monotonic()
        try:
            result = session.readiness()
            if result.get("refusal") == "FRONTEND_NOT_READY":
                report["layout"] = "FRONTEND_NOT_READY"
            elif result.get("receipt", {}).get("verdict") == "pass" and owned(session) == "verified":
                report["layout"] = "ready"
            else:
                report["layout"] = "ownership-refused"
        except Exception as error:
            report["layout"] = session.mcp.error_category(error)
        finally:
            report["layoutElapsedMs"] = min(600_000, int((time.monotonic() - began) * 1000))
        if report["layout"] == "FRONTEND_NOT_READY":
            report["nativePhasePresence"], report["nativeSample"] = status_sample(session)
            report["ax"] = ax_sample(session, projector)
    except Exception:
        report["layout"] = "admission-error"
    finally:
        try:
            result = session.close()
            report["innerClose"] = ("closed" if result["collected"] else
                                    "no-app-child" if session.child is None else "app-child-still-live")
        except (TimeoutError, subprocess.TimeoutExpired):
            report["innerClose"] = "close-timeout"
        except OSError:
            report["innerClose"] = "close-os-error"
        except (AssertionError, TypeError, ValueError):
            report["innerClose"] = "close-proof-error"
        except Exception:
            report["innerClose"] = "close-error"
    return report


def validate(report, expected, codes):
    keys = {"schema", "provenance", "appAdmission", "layout", "layoutElapsedMs",
            "nativePhasePresence", "nativeSample", "ax", "innerClose"}
    if (set(report) != keys or report["schema"] != "burrata.desktop-startup-diagnostic.v1"
            or report["provenance"] != expected or type(report["appAdmission"]) is not bool
            or report["layout"] not in LAYOUT_RESULTS | codes
            or type(report["layoutElapsedMs"]) is not int or not 0 <= report["layoutElapsedMs"] <= 600_000
            or report["nativeSample"] not in {"not-sampled", "sampled", "unavailable", "owner-unverified", "status-error"}
            or report["ax"] not in AX_RESULTS or report["innerClose"] not in CLOSE_RESULTS):
        raise ValueError("Invalid startup diagnostic")
    phases = report["nativePhasePresence"]
    if (not isinstance(phases, dict) or any(type(present) is not bool for present in phases.values())
            or (set(phases) != (set(PHASES) if report["nativeSample"] == "sampled" else set()))):
        raise ValueError("Invalid diagnostic phase projection")
    if report["layout"] in {"ready", "FRONTEND_NOT_READY"} and not report["appAdmission"]:
        raise ValueError("Layout evidence requires admission")
    if report["layout"] == "FRONTEND_NOT_READY":
        if report["nativeSample"] == "not-sampled" or report["ax"] == "not-sampled":
            raise ValueError("Missing bounded refusal observation")
    elif report["nativeSample"] != "not-sampled" or report["ax"] != "not-sampled":
        raise ValueError("Unexpected refusal observation")
    return report


def project_host(path, config, codes):
    with path.open("rb") as stream:
        raw = stream.read(8193)
    if not 0 < len(raw) <= 8192:
        raise ValueError("Invalid bounded startup evidence")
    payload = json.loads(raw)
    if set(payload) != {"phase", "receipt"} or payload["phase"] != "complete":
        raise ValueError("Missing complete diagnostic")
    return validate(payload["receipt"], config["provenance"], codes)


if __name__ == "__main__":
    from observe import load_driver
    path, config = map(Path, sys.argv[1:])
    mcp = load_driver(Path(__file__).with_name("mcp-client.py"),
                      "53c6d96f44aa994e4e7d35121614d3567358a5957db24021e145188253cf9905")
    report = project_host(path, json.loads(config.read_bytes()), mcp.SAFE_TOOL_CODES)
    report["host"] = {"unitCollected": True, "privateScratchRemoved": True}
    print(json.dumps(report, sort_keys=True))
