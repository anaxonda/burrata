"""Held focus-only policy. All I/O is injected and no native entry point exists."""
from time import monotonic

from f58_owned_window_control import MAX_CLIENTS, SECONDS, WindowSample


def prepare_focus(*, expected_process, root_xid, verify_private, read_process,
                  read_clients, read_client, read_focus, set_focus_once, now=monotonic):
    """Model one bounded focus operation with readbacks around the sole write."""
    deadline = now() + SECONDS
    owner = expected_process[:3]  # PID, start time, exact executable path. Fourth field is ELF SHA.
    if type(root_xid) is not int or root_xid <= 1:
        return "private-display-unverified"

    def focus_sample():
        sample = read_focus(deadline)
        if type(sample) is not tuple or len(sample) != 2 or any(type(value) is not int for value in sample):
            raise ValueError("unverified focus sample")
        return sample

    def unique_viewable():
        rows = read_clients(MAX_CLIENTS, deadline)
        if (type(rows) is not tuple or len(rows) > MAX_CLIENTS
                or any(type(row) is not WindowSample or type(row.xid) is not int or row.xid <= 1
                       or row.xid == root_xid or type(row.viewable) is not bool for row in rows)
                or len({row.xid for row in rows}) != len(rows)):
            return None
        matches = [row for row in rows if row.owner == owner and row.viewable]
        return matches[0] if len(matches) == 1 else None

    attempted = False
    try:
        if verify_private(deadline) is not True:
            return "private-display-unverified"
        if read_process(deadline) != expected_process:
            return "pinned-process-unverified"
        candidate = unique_viewable()
        if candidate is None:
            return "owned-window-unverified"
        initial = focus_sample()
        if initial not in ((0, 0), (1, 0), (root_xid, 0)):
            return "existing-or-ambiguous-focus"
        if (read_process(deadline) != expected_process or read_client(candidate.xid, deadline) != candidate
                or unique_viewable() != candidate):
            return "owned-window-changed"
        if focus_sample() != initial:
            return "focus-changed-before-setup"
        if now() >= deadline:
            return "focus-observation-expired"
        attempted = True
        if set_focus_once(candidate.xid, deadline) is not True:
            return "focus-setup-unverified"
        if (read_process(deadline) != expected_process or read_client(candidate.xid, deadline) != candidate
                or unique_viewable() != candidate):
            return "owned-window-changed-after-setup"
        if focus_sample() != (candidate.xid, 0) or now() >= deadline:
            return "focus-setup-unverified"
        return "owned-window-focused"
    except (AssertionError, OSError, ValueError):
        return "focus-setup-unverified" if attempted else "focus-query-unverified"
