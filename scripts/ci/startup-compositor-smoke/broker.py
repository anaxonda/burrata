"""Join the private Weston completion stream and authenticated app lifecycle."""
import hashlib
import json
from pathlib import Path
import re
import socket
import struct
import time

from collector import require
from frame_adapter import Clock, FrameAdapter, FrameContent, MAX_FRAMES, Presentation, Surface

UINT = re.compile(rb"(0|[1-9][0-9]{0,19})")


def clock_domain(pid):
    """The supervisor calls this for itself and both exact live lease processes."""
    boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    namespace = Path(f"/proc/{pid}/ns/time").stat()
    return hashlib.sha256(f"{boot}:{namespace.st_dev}:{namespace.st_ino}".encode()).hexdigest()[:32]


def received_tick():
    return time.clock_gettime_ns(time.CLOCK_MONOTONIC)


CREDENTIALS = struct.Struct("=iII")


def receive_app(sock, broker):
    packet, control, flags, _address = sock.recvmsg(4096, socket.CMSG_SPACE(CREDENTIALS.size))
    require(not flags & (socket.MSG_TRUNC | socket.MSG_CTRUNC) and len(control) == 1,
            "incomplete-app-datagram")
    level, kind, payload = control[0]
    require(level == socket.SOL_SOCKET and kind == socket.SCM_CREDENTIALS
            and len(payload) == CREDENTIALS.size, "missing-app-credentials")
    broker.app(packet, CREDENTIALS.unpack(payload))


def receive_weston(sock, broker):
    packet, _control, flags, _address = sock.recvmsg(180)
    received_ns = received_tick()
    require(packet and not flags & (socket.MSG_TRUNC | socket.MSG_CTRUNC),
            "incomplete-compositor-packet")
    broker.weston(packet, received_ns)


def unique_object(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "duplicate-witness-field")
    return result


def numbers(parts):
    require(all(UINT.fullmatch(item) for item in parts), "invalid-frame-packet")
    return tuple(map(int, parts))


def stamp(sec, nsec):
    require(0 <= sec < 2**63 and 0 <= nsec < 10**9, "invalid-frame-timespec")
    return sec * 10**9 + nsec


class Broker:
    def __init__(self, owner, uid, compositor_id, launch_ns, host_domain, compositor_domain, app_domain,
                 uncertainty_ns):
        owner.validate()
        require(type(uid) is int and uid > 0, "invalid-witness-uid")
        require(host_domain == compositor_domain == app_domain, "unshared-monotonic-clock")
        require(type(uncertainty_ns) is int and 0 <= uncertainty_ns <= 1_000_000, "unverified-clock-bound")
        self.owner = owner
        self.uid = uid
        self.compositor_id = compositor_id
        self.clock = Clock(launch_ns, host_domain, compositor_domain)
        self.uncertainty = uncertainty_ns
        self.events = []
        self.adapter = None
        self.resources = None
        self.serial = 0
        self.last = None
        self.failed = False

    def app(self, packet, credentials):
        """Credentials must come from this exact datagram's SCM_CREDENTIALS."""
        was_failed, self.failed = self.failed, True
        require(not was_failed and credentials[:2] == (self.owner.pid, self.uid), "foreign-app-witness")
        require(0 < len(packet) <= 4096, "invalid-app-witness")
        data = json.loads(packet, object_pairs_hook=unique_object)
        require(data.keys() == {"launch", "events"} and data["launch"] == {
            "nonce": self.owner.nonce, "pid": self.owner.pid, "startTicks": self.owner.start_ticks,
        }, "wrong-app-launch")
        events = data["events"]
        require(type(events) is list and len(self.events) + 1 == len(events)
                and events[:-1] == self.events and len(events) <= 2, "missing-or-revoked-app-witness")
        row = events[-1]
        if not self.events:
            require(row.keys() == {"kind", "resourceId"} and row["kind"] == "surface-mapped"
                    and type(row["resourceId"]) is int and 0 < row["resourceId"] < 2**32,
                    "invalid-mapped-app-surface")
            if self.resources:
                require(row["resourceId"] == self.resources[1], "foreign-surface-resource")
        else:
            require(row == {"kind": "document-committed", "generation": 1}, "wrong-webview-generation")
        self.events = events
        self.failed = False

    def weston(self, packet, received_ns):
        """Input comes solely from the lease's inherited Weston seqpacket socket."""
        was_failed, self.failed = self.failed, True
        require(not was_failed and type(packet) is bytes and 0 < len(packet) < 180, "invalid-frame-packet")
        kind, *fields = packet.split(b" ")
        require((kind, len(fields)) in {(b"map", 4), (b"frame", 6)}, "invalid-or-revoked-compositor")
        output, resource, *values = numbers(fields)
        require(output < 2**32 and 0 < resource < 2**32, "invalid-surface-resource")
        self.clock.bounds(received_ns, received_ns)
        if kind == b"map":
            require(self.adapter is None and (not self.events or self.events[0]["resourceId"] == resource),
                    "duplicate-or-foreign-map")
            map_upper = stamp(*values)
            require(map_upper <= received_ns, "future-map-observation")
            self.resources = output, resource

            def identity(value):
                return hashlib.sha256(f"{self.owner.nonce}:{self.compositor_id}:{value}".encode()).hexdigest()[:32]

            surface = Surface(self.owner, identity(f"surface:{resource}"), self.compositor_id,
                              identity(f"output:{output}"))
            self.adapter = FrameAdapter(surface, self.clock)
            self.adapter.mapped(surface, self.clock.launch_ns, map_upper, observed_from_map=True)
        else:
            require(self.adapter is not None and self.resources == (output, resource), "foreign-frame")
            serial, sec, nsec, tag = values
            when = stamp(sec, nsec)
            require(serial == self.serial + 1 and serial <= MAX_FRAMES and tag in (0, 1),
                    "missing-or-duplicate-repaint")
            require(when <= received_ns and (self.last is None or when > self.last), "stale-frame-time")
            self.serial, self.last = serial, when
            if self.adapter.state != "complete":
                token = f"{serial:032x}"
                surface = self.adapter.surface
                self.adapter.acknowledge(FrameContent(surface, serial, token, bool(tag)),
                                         Presentation(surface, serial, token, "presented", when,
                                                      self.uncertainty, received_ns), dropped=0)
        self.failed = False

    def finish(self, *, scope_verified, app_live, compositor_live):
        require(not self.failed and len(self.events) == 2 and self.adapter is not None
                and scope_verified is True and app_live is True and compositor_live is True,
                "incomplete-private-frame-witness")
        return self.adapter.finish()
