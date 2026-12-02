"""Offline decision control for a bounded private X11 window snapshot.

Readers are injected. This module opens no display and sends no input.
"""
from dataclasses import dataclass
from time import monotonic

MAX_CLIENTS = 32
SECONDS = 2


@dataclass(frozen=True)
class WindowSample:
    xid: int
    owner: tuple  # independently resolved XRes PID, live start time, executable
    viewable: bool


def verify_window(*, expected_owner, root_xid, read_clients, read_focus, read_client, now=monotonic):
    """Return one fixed label. A focus result never becomes a window target."""
    deadline = now() + SECONDS
    try:
        clients = read_clients(MAX_CLIENTS, deadline)
        if (type(clients) is not tuple or len(clients) > MAX_CLIENTS or now() >= deadline
                or any(type(row.xid) is not int or row.xid <= 1 or row.xid == root_xid
                       or type(row.viewable) is not bool for row in clients)
                or len({row.xid for row in clients}) != len(clients)):
            return "window-inventory-unverified"
        owned = [row for row in clients if row.owner == expected_owner and row.viewable]
        if not owned:
            return "owned-client-not-viewable" if any(row.owner == expected_owner for row in clients) else "owned-client-absent"
        if len(owned) != 1:
            return "owned-client-ambiguous"
        client, = owned
        focus, modifiers = read_focus(deadline)
        if now() >= deadline:
            return "window-observation-expired"
        if focus in (0, 1, root_xid):
            return "no-client-focus"
        if focus != client.xid:
            foreign = any(row.xid == focus and row.owner != expected_owner for row in clients)
            return "foreign-client-focus" if foreign else "different-window-focus"
        if modifiers != 0:
            return "input-state-unverified"
        latest = read_client(client.xid, deadline)
        if latest.xid != client.xid or latest.owner != expected_owner:
            return "window-owner-changed"
        if latest.viewable is not True:
            return "window-viewability-changed"
        if read_focus(deadline) != (focus, modifiers):
            return "window-focus-changed"
        if now() >= deadline:
            return "window-observation-expired"
        return "owned-client-focused"
    except (OSError, ValueError):
        return "window-query-unverified"
