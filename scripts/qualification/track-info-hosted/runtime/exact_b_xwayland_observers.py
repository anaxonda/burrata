"""Offline-reviewed adapters for one ordinary Escape in an owned f58 X11 view."""
import ctypes as c
from portable_hash import sha256_stream
import io
from pathlib import Path
import struct
import subprocess
import time

from atspi_cache import refresh
from exact_b_xwayland_boundary import Refused, check_frame
from intake import downloads
from exact_b_xwayland_owned_capture import capture
from f58_packaged_track_checkpoint import record_track_phase
from bootstrap_evidence import McpDiagnostic
import private_x_input_probe as x11
from track_b_post_action_projection import project

PANEL = "Playing track information"
B_TITLE = "Synthetic Track Info B"
B_ROW = "Actions for Synthetic Track Info B"

STALE = ("aTitleName", "aTitleText", "oldCurrent", "oldHistorical", "oldUnverified",
         "previousSection", "warningName", "warningText")


def replay_x_focus(owned):
    """Check server focus and held modifiers on the authenticated private display."""
    xlib = c.CDLL("libX11.so.6")
    native = x11.native
    ptr, word, num = c.c_void_p, c.c_ulong, c.c_int
    open_display = native(xlib, "XOpenDisplay", ptr, c.c_char_p)
    close_display = native(xlib, "XCloseDisplay", num, ptr)
    get_focus = native(xlib, "XGetInputFocus", num, ptr, c.POINTER(word), c.POINTER(num))
    query_pointer = native(xlib, "XQueryPointer", num, ptr, word, *([c.POINTER(word)] * 2),
                           *([c.POINTER(num)] * 4), c.POINTER(c.c_uint))
    display = open_display(x11.DISPLAY.encode())
    if not display:
        raise Refused("focus-unverified")
    try:
        focus, revert = word(), num()
        root, child = word(), word()
        geometry = [num() for _ in range(4)]
        mask = c.c_uint()
        get_focus(display, c.byref(focus), c.byref(revert))
        if not query_pointer(display, owned.root_xid, c.byref(root), c.byref(child),
                             *(c.byref(value) for value in geometry), c.byref(mask)):
            raise Refused("focus-unverified")
        return focus.value, mask.value
    finally:
        close_display(display)


def assert_live(owned):
    if x11.identity(owned.child, owned.xid) != owned.owner:
        raise Refused("owner-mismatch")


def assert_escape_focus(owned):
    assert_live(owned)
    focus, mask = replay_x_focus(owned)
    # Reject any held modifier or pointer button in the private server.
    if focus != owned.xid or mask != 0:
        raise Refused("focus-unverified")


def escape_once():
    x11.checked("/usr/bin/xdotool", "key", "--delay", "0", "Escape")


def pinned_ocr():
    import re
    rows = Path("/input/ocr.sha256").read_text().splitlines()
    if len(rows) != 2:
        raise Refused("ocr-pin-mismatch")
    names = []
    for row in rows:
        digest, name = row.split("  ", 1)
        if (not re.fullmatch(r"[a-f0-9]{64}", digest)
                or not re.fullmatch(r"/usr/bin/tesseract|/usr/share/tesseract-ocr/[^/]+/tessdata/eng\.traineddata", name)):
            raise Refused("ocr-pin-mismatch")
        with Path(name).open("rb") as stream:
            if sha256_stream(stream) != digest:
                raise Refused("ocr-pin-mismatch")
        names.append(name)
    if names[0] != "/usr/bin/tesseract" or not names[1].endswith("/eng.traineddata"):
        raise Refused("ocr-pin-mismatch")
    return lambda frame, crop: ocr(frame, crop, str(Path(names[1]).parent))


def ocr(frame, crop, tessdata):
    from PIL import Image

    header = struct.unpack_from(">25I", frame.pixels)
    size, _, _, _, width, height, _, order = header[:8]
    bpp, stride = header[11:13]
    masks = header[14:17]
    if bpp != 32 or order != 0 or masks != (0xFF0000, 0xFF00, 0xFF):
        raise Refused("frame-encoding-unverified")
    pixels = frame.pixels[size + header[19] * 12:]
    image = Image.frombytes("RGB", (width, height), pixels, "raw", "BGRX", stride)
    output = io.BytesIO()
    image.crop(crop).convert("L").save(output, format="PPM")
    try:
        response = subprocess.run(
            ["/usr/bin/tesseract", "stdin", "stdout", "--tessdata-dir", tessdata,
             "-l", "eng", "--psm", "11"],
            input=output.getvalue(), stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            timeout=2, check=True, env={"PATH": "/usr/bin", "LANG": "C.UTF-8", "OMP_THREAD_LIMIT": "1"},
        )
    except (OSError, subprocess.SubprocessError):
        raise Refused("visual-title-unconfirmed") from None
    if len(response.stdout) > 4096:
        raise Refused("visual-title-unconfirmed")
    return response.stdout.decode("utf-8", errors="strict")


def nodes(root, verify, atspi):
    pending = [(root, 0)]
    count = 0
    deadline = time.monotonic() + 3
    panels, rows = [], []
    modal = False
    while pending:
        if count == 256 or time.monotonic() >= deadline:
            raise Refused("accessibility-bound")
        node, depth = pending.pop()
        count += 1
        if depth > 20:
            raise Refused("accessibility-bound")
        verify(node)
        name = node.get_name()
        role = node.get_role()
        states = node.get_state_set()
        if name == PANEL:
            panels.append(node)
        if (role in (atspi.Role.DIALOG, atspi.Role.ALERT)
                and states.contains(atspi.StateType.SHOWING)):
            modal = True
        if (name == B_ROW and role in (atspi.Role.PUSH_BUTTON, atspi.Role.COMBO_BOX)
                and states.contains(atspi.StateType.FOCUSED)
                and states.contains(atspi.StateType.SHOWING)):
            rows.append(node)
        size = node.get_child_count()
        if not 0 <= size <= 256 - count - len(pending):
            raise Refused("accessibility-bound")
        for index in range(size - 1, -1, -1):
            child = node.get_child_at_index(index)
            if child is None:
                raise Refused("accessibility-tree-changed")
            pending.append((child, depth + 1))
    if time.monotonic() >= deadline:
        raise Refused("accessibility-bound")
    return panels, rows, modal


def panel_crop(panel, atspi, frame):
    states = panel.get_state_set()
    if not all(states.contains(state) for state in (atspi.StateType.VISIBLE, atspi.StateType.SHOWING)):
        raise Refused("visual-title-unconfirmed")
    component = panel.get_component_iface()
    if component is None:
        raise Refused("visual-title-unconfirmed")
    box = atspi.Component.get_extents(component, atspi.CoordType.SCREEN)
    x, y, width, height = frame.rectangle
    left, top = box.x - x, box.y - y
    right, bottom = left + box.width, top + box.height
    if not 0 <= left < right <= width or not 0 <= top < bottom <= height:
        raise Refused("frame-bounds")
    return left, top, right, bottom


def observe_and_close(owned, *, root, verify, atspi, playback, expected_queue, row_key, verify_root, package_pin,
                      recognize=None, take_frame=capture, guard=assert_escape_focus, press=escape_once,
                      report_gate=None, report_panel=None):
    """Adapt the pinned private transport to the held post-focus seam."""
    from types import SimpleNamespace as View
    from seam import Frame, HeldCloseSequence
    from observer import Gate, ProbeError

    record_track_phase("track-info-b-post-focus")
    if (package_pin.get("sourceCommit") != downloads.PRODUCT or package_pin.get("sourceTree") != downloads.TREE
            or package_pin.get("run") != downloads.RUN or package_pin.get("elfSha256") != owned.elf_sha256
            or owned.xid <= 1 or owned.xid == owned.root_xid or row_key is None):
        raise Refused("owner-mismatch")
    roles = {atspi.Role.LANDMARK: "landmark", atspi.Role.HEADING: "heading",
             atspi.Role.PUSH_BUTTON: "push-button", atspi.Role.COMBO_BOX: "combo-box",
             atspi.Role.DIALOG: "dialog", atspi.Role.ALERT: "alert",
             atspi.Role.LIST: "list", atspi.Role.FILE_CHOOSER: "file-chooser"}
    window_key = owned.xid, owned.owner, owned.elf_sha256
    current_nodes = {}
    captured = None

    def bounded(deadline, call, *args):
        if time.monotonic() >= deadline:
            raise ProbeError()
        try:
            result = call(*args)
        except Exception as error:
            raise ProbeError() from error
        if time.monotonic() >= deadline:
            raise ProbeError()
        return result

    def owned_call(deadline, call, *args):
        try:
            return bounded(deadline, call, *args)
        except ProbeError as error:
            if error.__cause__ is None:
                raise
            raise ProbeError(Gate.AX_OWNER) from error

    def fresh_root(deadline):
        current_nodes.clear()
        owned_call(deadline, verify_root)
        return root

    def root_owned(node, deadline):
        if node != root:
            return False
        owned_call(deadline, verify_root)
        return True

    def read_structure(node, deadline):
        bounded(deadline, refresh, node)
        role = bounded(deadline, node.get_role)
        key = node.app.bus_name, node.path, role
        name = bounded(deadline, node.get_name)
        flags = bounded(deadline, node.get_state_set)
        if role == atspi.Role.LANDMARK and name in ("", "Main"):
            attributes = bounded(deadline, node.get_attributes)
            if name == "Main" or attributes.get("xml-roles") == "main":
                return View(identity=key, role="main", name=name,
                            showing=flags.contains(atspi.StateType.SHOWING), focused=False)
        return View(identity=key, role=roles.get(role, "other"), name=name,
                    showing=flags.contains(atspi.StateType.SHOWING),
                    focused=flags.contains(atspi.StateType.FOCUSED))

    def read_owned(node, deadline):
        owned_call(deadline, verify, node)
        view = read_structure(node, deadline)
        owned_call(deadline, verify, node)
        if (node.app.bus_name, node.path) != view.identity[:2]:
            raise ProbeError(Gate.AX_OWNER)
        current_nodes[view.identity] = node
        return view

    def title_text(node, deadline):
        text = bounded(deadline, node.get_text_iface)
        return (text is not None
                and bounded(deadline, atspi.Text.get_character_count, text) == len(B_TITLE)
                and bounded(deadline, atspi.Text.get_text, text, 0, len(B_TITLE)) == B_TITLE)

    def files(key, deadline):
        values = bounded(deadline, project, current_nodes[key], verify, atspi)
        return values["newControlInCurrentSection"] and not any(values[name] for name in STALE)

    def window_matches(key, deadline):
        if key != window_key:
            return False
        try:
            bounded(deadline, guard, owned)
        except ProbeError as error:
            cause = error.__cause__
            if isinstance(cause, Refused) and str(cause) == "focus-unverified":
                raise ProbeError(Gate.X_FOCUS) from None
            if isinstance(cause, Refused) and str(cause) == "owner-mismatch":
                raise ProbeError(Gate.X_OWNER) from None
            raise
        return captured is None or bounded(deadline, x11.geometry, owned.xid) == captured.rectangle

    def read_frame(key, panel_key, deadline):
        nonlocal captured
        record_track_phase("track-info-title")
        captured = bounded(deadline, take_frame, owned)
        check_frame(captured, owned)
        crop = bounded(deadline, panel_crop, current_nodes[panel_key], atspi, captured)
        reader = recognize if recognize is not None else pinned_ocr()
        raw = bounded(deadline, reader, captured, crop)
        lines = [" ".join(line.split()) for line in raw.splitlines()]
        record_track_phase("track-info-pre-dispatch")
        return Frame(key, panel_key, captured.captured_at, lines.count(B_TITLE) == 1,
                     "Synthetic Track Info A" in lines, crop)

    def attached(node, deadline, *, row_scope):
        saw_list = saw_main = False
        for _ in range(32):
            node = bounded(deadline, node.get_parent)
            if node is None:
                return False
            if node == root:
                return not row_scope or (saw_list and saw_main)
            if row_scope:
                view = read_structure(node, deadline)
                if view.role == "list" and view.name == "Recordings" and view.showing:
                    saw_list |= view.identity in current_nodes and read_owned(node, deadline) == view
                if saw_list and view.role == "main" and view.showing:
                    saw_main |= view.identity in current_nodes and read_owned(node, deadline) == view
        return False

    def final_ownership(key, panel_key, selected_row, deadline):
        if key != window_key or selected_row != row_key or not window_matches(key, deadline):
            return False
        if not root_owned(root, deadline):
            return False
        panel_node, row_node = current_nodes.get(panel_key), current_nodes.get(selected_row)
        if panel_node is None or row_node is None:
            return False
        panel = read_owned(panel_node, deadline)
        row = read_owned(row_node, deadline)
        return (panel.identity == panel_key and panel.role == "landmark" and panel.name == PANEL
                and panel.showing and row.identity == selected_row and row.name == B_ROW
                and row.role in {"push-button", "combo-box"} and row.showing and row.focused
                and attached(panel_node, deadline, row_scope=False)
                and attached(row_node, deadline, row_scope=True)
                and root_owned(root, deadline) and window_matches(key, deadline))

    def guarded_close(key, row):
        if key != window_key or row != row_key or captured is None:
            return False
        guard(owned)
        check_frame(captured, owned)
        if x11.geometry(owned.xid) != captured.rectangle:
            return False
        record_track_phase("track-info-escape")
        press()
        record_track_phase("track-info-dismissal")
        return True

    mcp_failure = None

    def queue_unchanged(before, end):
        nonlocal mcp_failure
        mcp_failure = None

        def read(timeout):
            nonlocal mcp_failure
            try:
                return playback(timeout)
            except McpDiagnostic as error:
                mcp_failure = error
                raise

        return bounded(end, read, max(.001, end - time.monotonic())) == before

    adapter = View(root=fresh_root, owns_root=root_owned, read_owned=read_owned, read_structure=read_structure,
                   child_count=lambda node, end: bounded(end, node.get_child_count),
                   child=lambda node, index, end: bounded(end, node.get_child_at_index, index),
                   matches_exact_title=title_text, b_files_without_stale_a=files,
                   queue_unchanged=queue_unchanged,
                   window_matches=window_matches, read_frame=read_frame,
                   panel_crop=lambda key, end: bounded(end, panel_crop, current_nodes[key], atspi, captured),
                   final_ownership=final_ownership, simulate_close=guarded_close,
                   sample_pause=lambda end: time.sleep(max(0, min(.05, end - time.monotonic()))))
    result = HeldCloseSequence(adapter, expected_queue, window_key, row_key).run()
    if report_panel is not None:
        report_panel(result["panelBTitleShowing"], result["panelClosed"])
    if result["outcome"] != "passed":
        if mcp_failure is not None:
            raise mcp_failure
        if report_gate is not None:
            from gate_record import fixed_gate
            report_gate(fixed_gate(result["outcome"]))
        raise Refused("b-seam-" + result["outcome"])
    return {"sourceCommit": downloads.PRODUCT, "scope": "exact-private-xwayland-b-close",
            "bFileVerified": True, "ownedClientFrame": True, "panelBTitleShowing": True,
            "oneOrdinaryClose": True, "panelClosed": True, "queueUnchanged": True}
