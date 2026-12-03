"""Held projector for one private synthetic Pulse playback create and first memblock."""
from dataclasses import dataclass
import json

APP_ELF = "14f8efbb084aa7bd4f93fcbc8165864815f34f5cb6bcc668fd903f3925c6515e"
SERVER_PROTOCOL = "0d49147b8358557814f19576b4919982424ef0e86adc9985570785d654c8f569"
ALSA_PLUGIN = "7201e61b8e8c42bf86fe355070b673fc252dfcd285c856a9949b298cb7986070"
PULSE_LIBRARIES = {
    "4330a57e961b9d2371220ef115592ad7b0a9dc746b892723d4fcd7341f50ecc8",
    "a5ce322800d0378b6117aea3d479c4d21ec2f621a76c5f88b8b68b7fdfe97c7f",
}
SCHEMA = "burrata.private-pulse-wire.v1"
U32_MAX = (1 << 32) - 1


@dataclass(frozen=True)
class Auth:
    connection: int
    client_version: int
    server_version: int
    shm: bool
    memfd: bool


@dataclass(frozen=True)
class Created:
    connection: int
    tag: int
    pcm_channel: int
    sink_input_index: int


@dataclass(frozen=True)
class FirstPcm:
    connection: int
    descriptor_channel: int


def unsigned(value, *, maximum=U32_MAX - 1):
    return type(value) is int and 0 <= value <= maximum


def refusal(reason):
    return {"schema": SCHEMA, "outcome": reason, "writerAdmissionVerified": False}


def project(*, mode, mappings, auth, created, pcm, cleanup):
    """Project one already-owned, privately captured hook sequence. No capture I/O."""
    if mode != "synthetic":
        return refusal("activation-held")
    if (type(mappings) is not dict or set(mappings) != {"appElf", "alsa", "libpulse", "serverProtocol"}
            or mappings["appElf"] != APP_ELF or mappings["alsa"] != ALSA_PLUGIN
            or type(mappings["libpulse"]) is not str or mappings["libpulse"] not in PULSE_LIBRARIES
            or mappings["serverProtocol"] != SERVER_PROTOCOL):
        return refusal("mapping-unverified")
    if (type(auth) is not Auth or not unsigned(auth.connection)
            or not unsigned(auth.client_version, maximum=35) or auth.client_version < 8
            or type(auth.server_version) is not int or auth.server_version != 35
            or type(auth.shm) is not bool or type(auth.memfd) is not bool
            or (auth.memfd and (not auth.shm or auth.client_version < 32))):
        return refusal("negotiation-unverified")
    if (type(created) is not Created or type(pcm) is not FirstPcm
            or not all(unsigned(value) for value in (created.connection, created.tag, created.pcm_channel,
                                                      created.sink_input_index, pcm.connection, pcm.descriptor_channel))
            or created.connection != auth.connection or pcm.connection != auth.connection
            or created.pcm_channel != pcm.descriptor_channel):
        return refusal("wire-attribution-unverified")
    fields = {"ownedUnitCollected", "privateSocketsGone", "scratchRemoved"}
    if type(cleanup) is not dict or set(cleanup) != fields or any(value is not True for value in cleanup.values()):
        return refusal("cleanup-unverified")
    return {
        **refusal("synthetic-wire-provenance-verified"),
        "digests": dict(mappings),
        "protocolVersion": min(auth.client_version, auth.server_version),
        "flags": {"shm": auth.shm, "memfd": auth.memfd},
        "createTag": created.tag,
        "pcmChannel": created.pcm_channel,
        "sinkInputIndex": created.sink_input_index,
        "firstPcmDescriptorChannel": pcm.descriptor_channel,
        "cleanup": dict(cleanup),
    }


if __name__ == "__main__":
    print(json.dumps(refusal("activation-held"), sort_keys=True))
    raise SystemExit(1)
