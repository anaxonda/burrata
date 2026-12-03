"""Offline projection for the held private sink lifecycle datagrams."""
import json

FIELDS = {"kind", "sequence", "monotonicNs", "sinkIndex", "inputIndex", "lost"}
LIMIT = 64
PACKET_LIMIT = 256


def verify(*, mode, datagrams, sink_index, input_index, quiet_ns, dispatch_ns, read_ns):
    if mode != "synthetic":
        return "activation-held"
    if (any(type(value) is not int or value < 0 for value in
            (sink_index, input_index, quiet_ns, dispatch_ns, read_ns))
            or not quiet_ns < dispatch_ns < read_ns):
        return "unbound-window"
    if type(datagrams) not in (list, tuple) or not 3 <= len(datagrams) <= LIMIT:
        return "incomplete-lifecycle"

    def unique(pairs):
        value = dict(pairs)
        if len(value) != len(pairs):
            raise ValueError("duplicate fields")
        return value

    seen = []
    for index, packet in enumerate(datagrams, 1):
        if type(packet) is not bytes or not 0 < len(packet) <= PACKET_LIMIT:
            return "invalid-record"
        try:
            item = json.loads(packet, object_pairs_hook=unique)
        except (UnicodeError, ValueError, RecursionError):
            return "invalid-record"
        if (type(item) is not dict or set(item) != FIELDS
                or any(type(item[key]) is not int for key in FIELDS - {"kind"})
                or item["kind"] not in ("open", "create", "remove", "close")
                or item["sinkIndex"] != sink_index or item["monotonicNs"] < 0):
            return "invalid-record"
        if item["sequence"] != index or item["lost"] != 0:
            return "lost-coverage"
        if seen and item["monotonicNs"] < seen[-1]["monotonicNs"]:
            return "lost-coverage"
        seen.append(item)

    first, last = seen[0], seen[-1]
    if (first["kind"] != "open" or first["inputIndex"] != -1
            or last["kind"] != "close" or last["inputIndex"] != -1
            or first["monotonicNs"] > quiet_ns or last["monotonicNs"] <= read_ns):
        return "incomplete-lifecycle"
    present = set()
    admitted = False
    for item in seen[1:-1]:
        kind, key, timestamp = item["kind"], item["inputIndex"], item["monotonicNs"]
        if kind not in ("create", "remove") or key < 0 or (kind == "create") == (key in present):
            return "invalid-lifecycle"
        if timestamp <= read_ns:
            if kind != "create" or key != input_index or admitted or timestamp <= dispatch_ns:
                return "foreign-or-discontinuous"
            admitted = True
        if kind == "create":
            present.add(key)
        else:
            present.remove(key)
    return "synthetic-continuous-sink-input" if admitted else "unbound-input"
