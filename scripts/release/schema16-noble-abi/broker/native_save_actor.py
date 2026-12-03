"""Held Save adapter for an already started, authenticated private writer."""
from dataclasses import dataclass
from hashlib import file_digest
import os
from pathlib import Path
import stat
import time

from export_capsule import DESTINATION, canonical_uuid, check_scope, directory_identity, require


@dataclass(frozen=True)
class Modal:
    xid: int
    node: object
    action: str
    accessible_id: str
    peer_pid: int
    peer_start: int
    transient_parent: int
    focused: bool


def corroborate_popup(node, xid, accessible_id, action, child, ui, atspi, x11):
    """Join an accessible native transient to the current private X11 window."""
    require(type(xid) is int and xid > 0, "save-popup-xid")
    native = ui.owned(node, native=True)
    pid, start, _ = x11["identity"](child, xid)
    transient = x11["checked"]("/usr/bin/xprop", "-id", str(xid), "WM_TRANSIENT_FOR")
    address = transient.rstrip().split()[-1:]
    require(bool(address) and address[0].startswith("0x"), "save-popup-transient")
    component = native.get_component_iface()
    require(component is not None, "save-popup-geometry")
    bounds = component.get_extents(atspi.CoordType.SCREEN)
    require((bounds.x, bounds.y, bounds.width, bounds.height) == x11["geometry"](xid),
            "save-popup-geometry")
    focused = x11["checked"]("/usr/bin/xdotool", "getwindowfocus").strip() == str(xid)
    return Modal(xid, native, action, accessible_id, pid, int(start), int(address[0], 16), focused)


class LinuxWriterProbe:
    """Recheck the reviewed writer against the caller's owned process identity."""

    def __init__(self, scope, staged_elf, namespace_ids, cgroup, proc_root=Path("/proc")):
        require(set(namespace_ids) == {"mnt", "net", "pid", "user"}
                and isinstance(cgroup, bytes) and bool(cgroup), "save-process-envelope")
        self.scope = scope
        self.process = proc_root / str(scope.pid)
        self.namespace_ids = dict(namespace_ids)
        self.cgroup = cgroup
        with staged_elf.open("rb") as binary:
            require(file_digest(binary, "sha256").hexdigest() == scope.elf, "save-elf-pin")
            self.elf_identity = self.identity(os.fstat(binary.fileno()))

    @staticmethod
    def identity(info):
        return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns

    def __call__(self):
        proc = self.process
        fields = (proc / "stat").read_text().rsplit(") ", 1)[1].split()
        require(int(fields[19]) == self.scope.start_ticks
                and self.identity((proc / "exe").stat()) == self.elf_identity
                and (proc / "cgroup").read_bytes() == self.cgroup
                and all(os.readlink(proc / "ns" / kind) == expected
                        for kind, expected in self.namespace_ids.items()), "save-owner")
        return self.scope


class NativeSaveActor:
    """Compose process-bound AT-SPI, writer IPC and private scope collection.

    The injected owner probe verifies ELF, PID/start ticks, namespaces and
    cgroup. The modal inventory joins native XRes and AT-SPI ownership and
    includes every active transient of the writer's parent window.
    """

    def __init__(self, scope, version, output, owner_probe, inventory, ui, atspi,
                 invoke, route, readiness, collect_scope, manager_state, sockets_absent,
                 *, parent_xid, authorize, proc_root=Path("/proc")):
        check_scope(scope, version)
        require(type(parent_xid) is int and parent_xid > 0 and callable(authorize),
                "save-authority-binding")
        self.scope = scope
        self.parent_xid = parent_xid
        self.authorize = authorize
        self.output = output
        self.output_id = directory_identity(output)
        self.destination = str(DESTINATION / f"schema{version}.burrata-backup")
        self.owner_probe, self.inventory, self.ui, self.atspi = owner_probe, inventory, ui, atspi
        self.invoke, self.route, self.readiness = invoke, route, readiness
        self.collect_scope, self.manager_state, self.sockets_absent = (
            collect_scope, manager_state, sockets_absent)
        self.native_output = proc_root / str(scope.pid) / "root" / DESTINATION.name
        self.serial = 0
        self.started = False
        self.reply = None
        self.dialog = None
        self.accessible_id = None
        self.prepared = False
        self.action = None
        self.reply_consumed = False
        self.job_id = None
        self.collection_attempted = False

    def owned(self):
        require(not self.collection_attempted and self.owner_probe() == self.scope, "save-owner")

    def approved(self, operation):
        self.owned()
        require(self.authorize(self.scope, operation, self.destination, self.output_id) is True,
                "save-approval")
        self.owned()

    def event(self, fields):
        self.owned()
        self.serial += 1
        return {**fields, "scope": self.scope, "serial": self.serial}

    def navigate_backup_settings(self):
        self.approved("route")
        return self.event(self.route())

    def observe_create_readiness(self):
        self.owned()
        return self.event(self.readiness())

    def start_create(self, arguments):
        self.owned()
        require(not self.started and arguments == {"options": {"includeMedia": False}},
                "create-once")
        self.approved("open")
        self.started = True
        self.reply = self.invoke.start("create_backup", arguments)
        require(callable(self.reply), "create-response-channel")

    def begin_shipped_create(self, press_owned_create):
        require(not self.started, "create-once")
        self.approved("open")
        self.started = True
        press_owned_create()

    def modals(self):
        self.owned()
        return self.inventory()

    def current(self, handle=None):
        modals = self.modals()
        require(len(modals) == 1 and isinstance(modals[0], Modal), "save-modal-count")
        modal = modals[0]
        require(type(modal.xid) is int and modal.xid > 0 and modal.action == "save"
                and type(modal.accessible_id) is str and bool(modal.accessible_id)
                and modal.peer_pid == self.scope.pid and modal.peer_start == self.scope.start_ticks
                and modal.transient_parent == self.parent_xid and modal.focused is True
                and (handle is None or (str(modal.xid) == handle
                                        and modal.accessible_id == self.accessible_id)),
                "save-modal-identity")
        node = self.ui.owned(modal.node, native=True)
        roles = self.atspi.Role
        require(node.get_role() in {roles.DIALOG, roles.FILE_CHOOSER}
                and node.get_state_set().contains(self.atspi.StateType.ACTIVE), "save-modal-inactive")
        return str(modal.xid), node, modal.accessible_id

    def observe_save_dialog(self):
        require(self.started and self.dialog is None, "save-observation-order")
        self.dialog, _, self.accessible_id = self.current()
        return self.event(dict(kind="native-save", dialog=self.dialog, dialogCount=1,
                               ownerPid=self.scope.pid, ownerStartTicks=self.scope.start_ticks))

    def mount(self, absent):
        self.owned()
        mounted = self.native_output.lstat()
        require(stat.S_ISDIR(mounted.st_mode) and (mounted.st_dev, mounted.st_ino) == self.output_id
                and directory_identity(self.output) == self.output_id, "save-output-mount")
        if absent:
            require(not os.path.lexists(self.native_output / Path(self.destination).name)
                    and not any(self.output.iterdir()), "save-output-exists")

    def field(self, node):
        return self.ui.owned(
            self.ui.one(node, {"Name", "Location"}, self.atspi.Role.TEXT), native=True)

    def read_path(self, field):
        accessor = field.get_text_iface()
        require(accessor is not None, "save-filename-readback")
        count = self.atspi.Text.get_character_count(accessor)
        require(type(count) is int and 0 <= count <= 4096, "save-filename-readback")
        return self.atspi.Text.get_text(accessor, 0, count)

    def binding(self):
        return dict(dialog=self.dialog, destination=self.destination, ownerPid=self.scope.pid,
                    ownerStartTicks=self.scope.start_ticks, outputDirectoryIdentity=self.output_id)

    save_phase = None

    def prepare_owned_save(self, handle, destination):
        self.save_phase = "path-edit"
        require(not self.prepared and self.action is None and handle == self.dialog
                and destination == self.destination, "save-preparation-order")
        self.approved("edit")
        _, node, _ = self.current(handle)
        self.mount(absent=True)
        field = self.field(node)
        self.owned()
        edit = field.get_editable_text_iface()
        require(edit is not None and self.atspi.EditableText.set_text_contents(edit, self.destination),
                "save-filename-edit")
        _, node, _ = self.current(handle)
        self.save_phase = "path-readback"
        require(self.read_path(self.field(node)) == self.destination, "save-filename-readback")
        self.mount(absent=True)
        self.prepared = True
        return self.event({**self.binding(), "destinationAbsent": True})

    def wait_closed(self):
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            observed = self.modals()
            if not observed:
                return
            require(len(observed) == 1 and isinstance(observed[0], Modal)
                    and str(observed[0].xid) == self.dialog and observed[0].action == "save"
                    and observed[0].accessible_id == self.accessible_id
                    and observed[0].peer_pid == self.scope.pid
                    and observed[0].peer_start == self.scope.start_ticks
                    and observed[0].transient_parent == self.parent_xid,
                    "unexpected-native-modal")
            time.sleep(0.05)
        raise ValueError("save-close-unverified")

    def accept_owned_save(self, handle, destination, identity):
        self.save_phase = "save-action"
        require(self.prepared and self.action is None and handle == self.dialog
                and destination == self.destination and identity == self.output_id, "save-action-order")
        self.approved("save")
        _, node, _ = self.current(handle)
        self.mount(absent=True)
        self.save_phase = "path-readback"
        require(self.read_path(self.field(node)) == destination, "save-filename-readback")
        _, node, _ = self.current(handle)
        self.save_phase = "save-action"
        self.action = "save"  # Consume before pressing to disallow replay on failure.
        self.ui.press(node, {"Save"}, self.atspi.Role.PUSH_BUTTON, native=True)
        self.wait_closed()
        self.mount(absent=False)
        return self.event({**self.binding(), "action": "save", "dialogClosed": True,
                           "overwritePrompt": False})

    def cancel_owned_save(self, handle):
        require(self.action is None and handle == self.dialog, "save-cancel-order")
        self.approved("cancel")
        _, node, _ = self.current(handle)
        self.action = "cancel"
        self.ui.press(node, {"Cancel"}, self.atspi.Role.PUSH_BUTTON, native=True)
        self.wait_closed()
        self.mount(absent=True)
        return self.event({**self.binding(), "action": "cancel", "dialogClosed": True})

    def create_reply(self):
        self.owned()
        require(callable(self.reply) and self.action in {"save", "cancel"} and not self.reply_consumed,
                "create-reply-order")
        self.reply_consumed = True
        response = self.reply()
        require(isinstance(response, dict) and "jobId" in response, "create-reply-shape")
        self.job_id = response["jobId"]
        require(self.job_id is None if self.action == "cancel" else canonical_uuid(self.job_id),
                "create-job-identity")
        return self.event({"jobId": self.job_id})

    def get_backup_job(self, job):
        self.owned()
        require(self.action == "save" and canonical_uuid(self.job_id) and job == self.job_id,
                "create-job-identity")
        response = self.invoke.call("get_backup_job", {"jobId": job})
        require(isinstance(response, dict) and response.get("jobId") == job
                and response.get("automatic") is False, "create-job-identity")
        return self.event(response)

    def collect(self):
        require(not self.collection_attempted, "collect-once")
        self.collection_attempted = True
        receipt = self.collect_scope(self.scope)
        require(receipt.get("scope") == self.scope and receipt.get("ownedEntry") is True
                and self.manager_state(self.scope.unit) == {
                    "LoadState": "not-found", "ActiveState": "inactive", "MainPID": "0",
                } and self.sockets_absent() is True, "save-collection-unproven")
        return {"scope": self.scope, "ownedEntry": True, "unitCollected": True,
                "privateSocketsRemoved": True}
