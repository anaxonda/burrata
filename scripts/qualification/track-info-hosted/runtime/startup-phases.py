"""Project only exact startup phases and a small process-exit category."""
import re
import threading

PHASES = {
    b"setup.begin": "setup",
    b"browser_host.refresh.begin": "profile-opened",
    b"artwork_cache.grants.begin": "artwork-grants-started",
    b"artwork_cache.grants.end": "artwork-grants-complete",
    b"store.open.begin": "store-opening",
    b"store.open.end": "store-opened",
    b"store.downloads_backfill.begin": "downloads-backfill",
    b"store.downloads_backfill.end": "before-settings-or-history",
    b"store.recovery.begin": "store-recovery",
    b"store.recovery.end": "store-recovery-complete",
    b"browser_host.refresh.join": "browser-host-join",
    b"browser_host.refresh.end": "browser-host-complete",
    b"browser_bridge.begin": "browser-bridge-starting",
    b"browser_bridge.end": "browser-bridge-started",
    b"automation_endpoint.begin": "automation-registering",
    b"automation_endpoint.registered": "automation-registered",
    b"background_workers.started": "background-workers",
    b"setup.end": "setup-complete",
}
LINE = re.compile(rb"\[startup\] phase=([a-z_.]+) elapsed_ms=[0-9]{1,12}")


class Reporter:
    def __init__(self, stream):
        self.phase = "before-setup"
        self.thread = threading.Thread(target=self.read, args=(stream,), daemon=True)
        self.thread.start()

    def read(self, stream):
        with stream:
            pending = b""
            overflow = False
            while chunk := stream.read1(4096):
                for end, line in enumerate(chunk.split(b"\n")):
                    if end:
                        if not overflow and (match := LINE.fullmatch(pending)):
                            self.phase = PHASES.get(match[1], self.phase)
                        pending = b""
                        overflow = False
                    if not overflow:
                        pending += line
                        if len(pending) > 128:
                            pending = b""
                            overflow = True

    def project(self, returncode):
        self.thread.join(timeout=.4)
        outcome = ("running" if returncode is None else "signal" if returncode < 0
                   else "zero-exit" if returncode == 0 else "nonzero-exit")
        return {"lastStartupPhase": self.phase, "processOutcome": outcome}
