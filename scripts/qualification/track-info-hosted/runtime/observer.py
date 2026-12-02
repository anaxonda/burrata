"""Read-only B panel observation and dismissal evidence for offline controls."""
from dataclasses import dataclass
from enum import Enum
from time import monotonic

PANEL = "Playing track information"
B_TITLE = "Synthetic Track Info B"
B_ROW = "Actions for Synthetic Track Info B"
CLOSE = "Close playing track information"


class Result(str, Enum):
    ABSENT = "absent"
    AMBIGUOUS = "ambiguous"
    HIDDEN = "hidden"
    SHOWING = "showing"
    FOCUSED = "focused"
    UNAVAILABLE = "unavailable"


class Gate(str, Enum):
    X_FOCUS = "x-focus"
    X_OWNER = "x-owner"
    AX_OWNER = "ax-owner"
    AX_UNAVAILABLE = "ax-unavailable"
    PANEL_ABSENT = "panel-absent"
    PANEL_UNVERIFIED = "panel-unverified"
    ROW_UNFOCUSED = "row-unfocused"
    ROW_REPLACED = "row-replaced"
    ROW_UNVERIFIED = "row-unverified"
    MODAL = "modal-showing"
    B_DATA = "b-data-unverified"
    QUEUE = "queue-drift"
    FINAL_OWNER = "final-owner"
    TARGET_STALE = "target-stale"


class ProbeError(Exception):
    def __init__(self, gate=Gate.AX_UNAVAILABLE):
        self.gate = gate
        super().__init__(gate.value)


@dataclass(frozen=True)
class Observation:
    panel: Result = Result.UNAVAILABLE
    title: Result = Result.UNAVAILABLE
    close: Result = Result.UNAVAILABLE
    row: Result = Result.UNAVAILABLE
    modal_showing: bool | None = None
    b_data_verified: bool = False
    queue_unchanged: bool = False
    panel_key: tuple | None = None
    row_key: tuple | None = None
    failure: Gate | None = None


def status(nodes, *, focus=False):
    if not nodes:
        return Result.ABSENT
    if len(nodes) != 1:
        return Result.AMBIGUOUS
    node = nodes[0]
    if not node.showing:
        return Result.HIDDEN
    return Result.FOCUSED if focus and node.focused else Result.SHOWING


def observe(adapter, baseline, *, clock=monotonic, limit=float("inf")):
    """The adapter normalizes failed reads and enforces each remaining call budget."""
    deadline = min(clock() + 2, limit)
    try:
        if clock() >= deadline:
            raise ProbeError()
        root = adapter.root(deadline)
        if root is None or not adapter.owns_root(root, deadline):
            raise ProbeError(Gate.AX_OWNER)
        pending = [(root, 0, False, False, False)]
        seen = set()
        panels, titles, closes, rows = [], [], [], []
        mains, recordings = 0, 0
        modal = False

        def owned_target(node, structural):
            actual = adapter.read_owned(node, deadline)
            if actual != structural:
                raise ProbeError(Gate.TARGET_STALE)
            return actual

        while pending:
            node, depth, in_main, in_recordings, in_panel = pending.pop()
            if clock() >= deadline or depth > 32 or len(seen) >= 2048:
                raise ProbeError()
            view = adapter.read_structure(node, deadline)
            if view.identity in seen:
                raise ProbeError()
            seen.add(view.identity)
            if view.role == "main" and view.showing:
                owned_target(node, view)
                mains += 1
                in_main = True
            if in_main and view.role == "list" and view.name == "Recordings" and view.showing:
                owned_target(node, view)
                recordings += 1
                in_recordings = True
            if view.role == "landmark" and view.name == PANEL:
                panels.append(owned_target(node, view))
                in_panel = True
            if in_panel and view.role == "heading":
                candidate = owned_target(node, view)
                if candidate.name == B_TITLE or adapter.matches_exact_title(node, deadline):
                    titles.append(candidate)
            if in_panel and view.role == "push-button" and view.name == CLOSE:
                closes.append(owned_target(node, view))
            if in_recordings and view.name == B_ROW and view.role in {"push-button", "combo-box"}:
                rows.append(owned_target(node, view))
            # Modal evidence is application-wide and independent of target scope.
            if view.role in {"dialog", "alert", "file-chooser"} and view.showing:
                owned_target(node, view)
                modal = True
            count = adapter.child_count(node, deadline)
            if not 0 <= count <= min(512, 2048 - len(seen) - len(pending)):
                raise ProbeError()
            for index in range(count):
                child = adapter.child(node, index, deadline)
                if child is None:
                    raise ProbeError()
                pending.append((child, depth + 1, in_main, in_recordings, in_panel))
        if mains != 1 or recordings != 1:
            rows.clear()
        b_verified = len(panels) == 1 and adapter.b_files_without_stale_a(panels[0].identity, deadline)
        queue = adapter.queue_unchanged(baseline, deadline)
        if not adapter.owns_root(root, deadline):
            raise ProbeError(Gate.AX_OWNER)
        if clock() >= deadline:
            raise ProbeError()
        unique = len(panels) == 1
        return Observation(status(panels), status(titles) if unique else Result.UNAVAILABLE,
                           status(closes) if unique else Result.UNAVAILABLE,
                           status(rows, focus=True), modal, b_verified is True, queue is True,
                           panels[0].identity if unique else None,
                           rows[0].identity if len(rows) == 1 else None)
    except ProbeError as error:
        return Observation(failure=error.gate)
    except OSError:
        return Observation(failure=Gate.AX_UNAVAILABLE)


def closure_verified(first, second):
    return all(observation.panel is Result.ABSENT and observation.modal_showing is False
               and observation.queue_unchanged for observation in (first, second))


def readiness_failure(sample, row_key):
    if sample.failure is not None:
        return sample.failure
    if sample.panel is Result.ABSENT:
        return Gate.PANEL_ABSENT
    if sample.panel is not Result.SHOWING:
        return Gate.PANEL_UNVERIFIED
    if sample.modal_showing:
        return Gate.MODAL
    if sample.row_key is None:
        return Gate.ROW_UNVERIFIED
    if sample.row_key != row_key:
        return Gate.ROW_REPLACED
    if sample.row is Result.SHOWING:
        return Gate.ROW_UNFOCUSED
    if sample.row is not Result.FOCUSED:
        return Gate.ROW_UNVERIFIED
    if not sample.b_data_verified:
        return Gate.B_DATA
    if not sample.queue_unchanged:
        return Gate.QUEUE
    return None
