"""Inert join for the private Pulse wire and sink-lifecycle witness outputs."""
from dataclasses import dataclass
import json
import sys

from mige_sink_lifecycle_verify import PACKET_LIMIT, verify
from mi_gente_typed_wire_capture import unsigned

WIRE_FIELDS = {"protocolVersion", "shm", "memfd", "createTag", "pcmChannel",
               "sinkInputIndex", "firstPcmDescriptorChannel"}


@dataclass(frozen=True)
class OwnedChannel:
    server_epoch: tuple[int, int]
    descriptor_identity: int
    owner_verified: bool


def unique_fields(pairs):
    fields = dict(pairs)
    if len(fields) != len(pairs):
        raise ValueError("duplicate-key")
    return fields


def wire_input(packets):
    if type(packets) not in (tuple, list) or len(packets) != 1:
        raise ValueError("wire-count")
    packet = packets[0]
    if type(packet) is not bytes or not 0 < len(packet) <= PACKET_LIMIT:
        raise ValueError("wire-size")
    record = json.loads(packet, object_pairs_hook=unique_fields)
    if (type(record) is not dict or set(record) != WIRE_FIELDS
            or not unsigned(record["protocolVersion"], maximum=35) or record["protocolVersion"] < 8
            or record["shm"] is not False or record["memfd"] is not False
            or not all(unsigned(record[key]) for key in WIRE_FIELDS - {"shm", "memfd"})
            or record["pcmChannel"] != record["firstPcmDescriptorChannel"]):
        raise ValueError("wire-fields")
    return record["sinkInputIndex"]


def valid_channel(channel):
    return (type(channel) is OwnedChannel and channel.owner_verified is True
            and type(channel.server_epoch) is tuple and len(channel.server_epoch) == 2
            and all(type(value) is int and value > 0 for value in channel.server_epoch)
            and type(channel.descriptor_identity) is int and channel.descriptor_identity > 0)


def observe(*, mode, wire=None, lifecycle=None, wire_packets=None, lifecycle_packets=None,
            sink_index=None, quiet_ns=None, dispatch_ns=None, read_ns=None):
    def receipt(phase):
        return {"schema": "burrata.pulse-combined-observer.v1", "phase": phase,
                "runtimeVerified": False}
    if mode != "synthetic":
        return receipt("activation-held")
    if (not valid_channel(wire) or not valid_channel(lifecycle)
            or wire.server_epoch != lifecycle.server_epoch
            or wire.descriptor_identity == lifecycle.descriptor_identity):
        return receipt("ownership-refused")
    try:
        index = wire_input(wire_packets)
    except (ValueError, RecursionError):
        return receipt("wire-refused")
    status = verify(mode="synthetic", datagrams=lifecycle_packets, sink_index=sink_index,
                    input_index=index, quiet_ns=quiet_ns, dispatch_ns=dispatch_ns, read_ns=read_ns)
    if status != "synthetic-continuous-sink-input":
        return receipt("lifecycle-refused")
    return receipt("synthetic-join-verified")


if __name__ == "__main__":
    print(json.dumps(observe(mode="held"), sort_keys=True))
    sys.exit(1)
