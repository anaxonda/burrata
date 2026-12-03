"""Held mount delta for private audio roles. This module starts no processes."""
from dataclasses import dataclass
import json

# Created as anonymous-to-staging tmpfs in the outer private supervisor's /run.
ROOT = "/run/burrata-audio-roles"
WRITER = ROOT + "/writer"
RECORDER = ROOT + "/recorder"
APP_TARGET = "/run/private-audio"
RECORDER_TARGET = "/state/pulse-runtime"  # Keep the held reader's exact endpoint.
ROLE_NAMES = ("app", "recorder", "observer", "helper")


@dataclass(frozen=True)
class RoleDelta:
    mounts: tuple[tuple[str, str], ...] = ()
    environment: tuple[tuple[str, str], ...] = ()

    def argv(self):
        # These are additions to an independent cleared environment/role mount,
        # never an overlay applied after inheriting an app role.
        return (
            *(arg for source, target in self.mounts for arg in ("--ro-bind", source, target)),
            *(arg for key, value in self.environment for arg in ("--setenv", key, value)),
        )


def supervisor_delta():
    return ("--tmpfs", ROOT, "--dir", WRITER, "--dir", RECORDER)


def role_delta(role):
    if role == "app":
        return RoleDelta(((WRITER, APP_TARGET),),
                         (("PULSE_SERVER", "unix:" + APP_TARGET + "/native"),))
    if role == "recorder":
        return RoleDelta(((RECORDER, RECORDER_TARGET),))
    if role in ("observer", "helper"):
        return RoleDelta()
    raise ValueError("unrecognized private role")


def synthetic_admission(*, mode, isolated_mounts, descendant_boundary,
                        host_audio_absent, recorder_only, scope_cleanup_owned):
    if mode != "synthetic":
        return "activation-held"
    required = (
        (isolated_mounts, "role-mounts-unverified"),
        (descendant_boundary, "app-descendants-unconfined"),
        (host_audio_absent, "host-audio-boundary-unverified"),
        (recorder_only, "recorder-role-unverified"),
        (scope_cleanup_owned, "scope-ownership-unverified"),
    )
    for value, outcome in required:
        if value is not True:
            return outcome
    return "synthetic-mount-plan-verified"


if __name__ == "__main__":
    print(json.dumps({"outcome": "activation-held", "runtimeAdmissionVerified": False}))
    raise SystemExit(1)
