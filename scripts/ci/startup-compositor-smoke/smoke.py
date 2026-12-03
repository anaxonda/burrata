"""Supervise two synthetic-only Weston sessions on the reviewed hosted route."""
import json
import os
from pathlib import Path
import select
import signal
import socket
import subprocess
import sys
import tempfile
import time

from broker import clock_domain, numbers, stamp


TERMINAL_REASONS = {
    b"reason repaint-state": "repaint-state",
    b"reason output-admission": "output-admission",
    b"reason output-clock": "output-clock",
    b"reason owner-view": "owner-view",
    b"reason opaque-crop": "opaque-crop",
    b"reason owner-lost": "owner-lost",
    b"reason map-clock": "map-clock",
    b"reason map-delivery": "map-delivery",
    b"reason initial-damage": "initial-damage",
    b"reason finish-admission": "finish-admission",
}


def packet_kind(data):
    if data in TERMINAL_REASONS:
        return TERMINAL_REASONS[data]
    if data in (b"bootstrap", b"unmap", b"foreign-overlap", b"revoked"):
        return data.decode()
    if data.startswith(b"map "):
        return "map"
    if data.startswith(b"frame "):
        return "frame"
    return "unknown" if data else "eof"


class Stream:
    def __init__(self):
        self.boot = False
        self.owner = None
        self.last = None
        self.ordinal = 0
        self.useful = False

    def observe(self, packet, received):
        if packet == b"bootstrap":
            if self.owner is not None:
                raise ValueError("bootstrap-after-map")
            self.boot = True
            return "bootstrap"
        kind, *data = packet.split(b" ")
        if (kind, len(data)) not in ((b"map", 4), (b"frame", 6)):
            raise ValueError("unexpected-packet")
        output, surface, *rest = numbers(data)
        if not self.boot or output >= 2**32 or not 0 < surface < 2**32:
            raise ValueError("invalid-origin")
        if kind == b"map":
            if self.owner is not None:
                raise ValueError("duplicate-map")
            self.last = stamp(*rest)
            if self.last > received:
                raise ValueError("future-map")
            self.owner = output, surface
            return "map"
        ordinal, sec, nsec, useful = rest
        observed = stamp(sec, nsec)
        if (output, surface) != self.owner or ordinal != self.ordinal + 1 or ordinal > 4096:
            raise ValueError("repaint-discontinuity")
        if not self.last < observed <= received or useful not in (0, 1):
            raise ValueError("invalid-completion")
        if ordinal == 1 and useful:
            raise ValueError("missing-non-useful-baseline")
        self.last, self.ordinal, self.useful = observed, ordinal, self.useful or bool(useful)
        return "useful" if useful else "blank"


def tick():
    return time.clock_gettime_ns(time.CLOCK_MONOTONIC)


def interrupted(_signal, _frame):
    raise RuntimeError("supervisor-interrupted")


def reap(children):
    for child in reversed(children):
        if child.poll() is None:
            try:
                os.killpg(child.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
    for child in reversed(children):
        try:
            child.wait(timeout=2)
        except subprocess.TimeoutExpired:
            os.killpg(child.pid, signal.SIGKILL)
            child.wait(timeout=2)
        try:
            os.killpg(child.pid, 0)
        except ProcessLookupError:
            continue
        raise RuntimeError("process-group-still-live")


def session(weston, client, outcome):
    children = []
    deadline = time.monotonic() + 12
    stream = Stream()
    mode = "unmap" if outcome == b"unmap" else "foreign-overlap"
    stage, first, received = "setup", "none", "none"
    with tempfile.TemporaryDirectory(prefix="weston-smoke-", dir=os.environ["RUNNER_TEMP"]) as directory:
        env = {"PATH": "/usr/bin:/bin", "HOME": directory, "XDG_RUNTIME_DIR": directory,
               "WAYLAND_DISPLAY": "private-smoke", "LANG": "C.UTF-8"}
        parent, native = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        with parent, native:
            def start(argv, environ, **kwargs):
                child = subprocess.Popen(argv, env=environ, start_new_session=True,
                                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, **kwargs)
                children.append(child)
                return child

            def command(proc, byte):
                proc.stdin.write(byte)
                proc.stdin.flush()

            def packet():
                nonlocal first, received
                received = "none"
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not select.select([parent], [], [], remaining)[0]:
                    raise TimeoutError("missing-compositor-packet")
                data, _, flags, _ = parent.recvmsg(180)
                if flags & (socket.MSG_TRUNC | socket.MSG_CTRUNC):
                    received = "truncated"
                    raise ValueError("truncated-compositor-packet")
                received = packet_kind(data)
                if first == "none":
                    first = received
                return data, tick()

            def until(expected):
                while True:
                    data, stamp_ns = packet()
                    if not data:
                        raise ValueError("premature-compositor-eof")
                    if stream.observe(data, stamp_ns) == expected:
                        return

            try:
                owner = start([client, "owner"], env, stdin=subprocess.PIPE)
                stat = Path(f"/proc/{owner.pid}/stat").read_text()
                start_ticks = int(stat.rsplit(") ", 1)[1].split()[19])
                weston_env = {**env, "BURRATA_HELD_FRAME_FD": str(native.fileno()),
                              "BURRATA_HELD_FRAME_PID": str(owner.pid),
                              "BURRATA_HELD_FRAME_UID": str(os.getuid()),
                              "BURRATA_HELD_FRAME_TICKS": str(start_ticks),
                              "BURRATA_HELD_COMPOSITOR_SMOKE": "1",
                              "LD_LIBRARY_PATH": os.environ["BURRATA_SMOKE_LIBDIR"]}
                compositor = start([weston, "--backend=headless-backend.so", "--use-pixman",
                                    "--shell=kiosk-shell.so", "--width=640", "--height=480",
                                    "--socket=private-smoke", "--idle-time=0", "--no-config"],
                                   weston_env, pass_fds=(native.fileno(),))
                native.close()
                if len({clock_domain(pid) for pid in (os.getpid(), owner.pid, compositor.pid)}) != 1:
                    raise RuntimeError("mismatched-time-domain")
                path = Path(directory) / "private-smoke"
                while not path.is_socket():
                    if time.monotonic() >= deadline or compositor.poll() is not None:
                        raise RuntimeError("no-private-wayland-socket")
                    time.sleep(0.01)
                stage = "blank"
                command(owner, b"G")
                until("blank")
                stage = "useful"
                command(owner, b"P")
                until("useful")
                stage = "requested-revocation"
                if outcome == b"unmap":
                    command(owner, b"U")
                else:
                    foreign = start([client, "foreign"], env, stdin=subprocess.PIPE)
                    command(foreign, b"G")
                while True:
                    data, observed = packet()
                    if data == outcome:
                        break
                    stream.observe(data, observed)
                stage = "terminal-revocation"
                if packet()[0] != b"revoked" or packet()[0] != b"":
                    raise ValueError("unrevoked-frame-lease")
                if owner.poll() is not None or compositor.poll() is not None:
                    raise RuntimeError("lease-process-ended-early")
                return stream.ordinal
            except Exception:
                print(json.dumps({"compositorPacketFailure": {
                    "session": mode, "stage": stage, "first": first, "received": received,
                }}), file=sys.stderr, flush=True)
                raise
            finally:
                reap(children)


if __name__ == "__main__":
    if os.environ.get("BURRATA_REVIEWED_SMOKE") != "1" or len(sys.argv) != 3:
        raise SystemExit("held smoke route")
    signal.signal(signal.SIGTERM, interrupted)
    counts = {label.decode(): session(*sys.argv[1:], label) for label in (b"unmap", b"foreign-overlap")}
    print(json.dumps({"bootstrapExcluded": True, "completedFrames": counts,
                      "unmapRevoked": True, "foreignOverlapRevoked": True, "cleanupVerified": True}))
