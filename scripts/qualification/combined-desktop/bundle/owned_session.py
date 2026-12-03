"""Inner session for the reviewed private mount layout."""
from contextlib import ExitStack
import os
from pathlib import Path
import subprocess
import time

from observe import STAGES

ROOT = Path("/pkg")
MUSIC = Path("/fixture/downloads")


class OwnedSession:
    def __init__(self, env, pin, members, common, mcp, actor, *, spawn=subprocess.Popen):
        self.env = dict(env)
        self.pin = pin
        self.members = members
        self.common = common
        self.mcp = mcp
        self.actor = actor
        self.spawn = spawn
        self.stack = ExitStack()
        self.child = self.client = self.port = None
        self.admitted = False
        self.route_actors = {}

    def start(self):
        if self.child is not None:
            raise RuntimeError("A session was already opened")
        common = self.common
        binary = common.BIN
        app_run = common.APP_RUN
        common.verify_mount("/pkg")
        common.verify_mount("/fixture")
        common.verify_read_only(binary)
        common.verify_read_only(MUSIC / "zulu-present.wav")
        required = {binary, app_run, self.mcp.MCP}
        required.update(self.mcp.PINS)
        if not required <= self.members.keys() or self.members[binary] != self.pin["executableSha256"]:
            raise ValueError("Package member admission incomplete")
        common.verify_pins(self.members)
        if common.DISCOVERY.exists():
            raise ValueError("Stale private discovery")
        env = {**self.env, "APPDIR": "/pkg", "BURRATA_APP_DATA": str(common.APP_DATA),
               "BURRATA_ISOLATED_MUSIC_ROOT": str(MUSIC), "BURRATA_MULTI_INSTANCE": "1",
               "GDK_BACKEND": "wayland"}
        self.child = self.spawn([str(app_run)], env=env, start_new_session=True,
                                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL)
        self.stack.callback(common.stop, self.child, whole_group=True)
        deadline = time.monotonic() + 25
        while not common.DISCOVERY.exists():
            if self.child.poll() is not None:
                raise RuntimeError("AppRun exited before discovery")
            if time.monotonic() >= deadline:
                raise TimeoutError("Discovery")
            time.sleep(.05)
        executable = Path(f"/proc/{self.child.pid}/exe")
        if executable.resolve(strict=True) != binary or common.digest(executable) != self.members[binary]:
            raise ValueError("Live executable identity")
        self.port, token = common.read_discovery(common.DISCOVERY)
        self.token = token
        if not self.owns_session():
            raise ValueError("Listener owner")
        common.probe_tools(self.port, token)
        tools = {"playback_state", "download_jobs", "inspect_playback_layout", "get_app_status", "get_track"}
        if "youtubeDescription" in self.route_actors:
            tools.add("inspect_search_ui")
        if self.route_actors.keys() & {"toast", "trackInfo"}:
            tools.update({"get_track", "list_track_files"})
        self.client = self.stack.enter_context(self.mcp.session(
            [str(self.mcp.MCP)], env, common.DISCOVERY, "read", common.stop,
            read_tools=tools,
        ))
        self.admitted = True

    def owns_session(self):
        return (self.child is not None and self.child.poll() is None and self.port is not None
                and self.common.owned_listener(self.child.pid, self.port))

    def admitted_provenance(self):
        return self.pin if self.admitted and self.owns_session() else None

    def read_client(self):
        if self.client is None or not self.owns_session():
            raise ValueError("Read client unavailable")
        return self.client

    def readiness(self):
        try:
            self.mcp.poll_layout(self.read_client(), self.mcp.renderer)
        except self.mcp.Unavailable as error:
            if error.code == "FRONTEND_NOT_READY":
                return {"refusal": "FRONTEND_NOT_READY"}
            raise
        return {"receipt": {"verdict": "pass", "firstMissing": None,
                            "stages": dict.fromkeys(STAGES, "pass")}}

    def owned_read_endpoint(self):
        if not self.owns_session() or not self.admitted:
            raise ValueError("Read endpoint ownership")
        return self.port, self.token

    def owned_control_endpoint(self):
        port, token = self.common.read_discovery(self.common.APP_DATA / "automation.json")
        if port != self.port or token == self.token or not self.owns_session():
            raise ValueError("Control endpoint ownership")
        return port, token

    def owned_downloads_activity(self):
        if not self.owns_session():
            raise ValueError("Activity owner")
        return self.actor.open_downloads(self.child.pid)

    def owned_startup_candidates(self):
        if not self.owns_session():
            return [], False
        return self.actor.startup_candidates(self.child.pid)

    def close(self):
        proved = self.admitted
        self.stack.close()
        reaped = self.child is not None and self.child.poll() is not None
        # Only the outer launcher can attest collection and scratch removal.
        return {"ownerVerified": proved, "collected": reaped, "scratchRemoved": False}
