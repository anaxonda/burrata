"""Read-only, bounded projection of the owned Track Info panel after one B action."""
from time import monotonic


TITLES = {"Synthetic Track Info A": "aTitle", "Synthetic Track Info B": "bTitle"}
FILES = {"current.wav": "oldCurrent", "historical.wav": "oldHistorical",
         "unverified.wav": "oldUnverified", "control.wav": "newControl"}
SECTIONS = {"Files on this device": "current", "Previously downloaded files": "previous"}
WARNING = "Could not check 1 file on this device."
MAX_NODES = 128
MAX_DEPTH = 16
MAX_TEXT = 96
SECONDS = 4


class ProjectionUnavailable(ValueError):
    pass


def observe_post_b(root, find_named_panels, verify_owner, atspi):
    """Adapter seam, called once after the existing B action acknowledgement."""
    verify_owner(root)
    panels = find_named_panels(root, {"Playing track information"})
    if len(panels) != 1:
        raise ProjectionUnavailable("panel-absent-or-ambiguous")
    return {"outcome": "observed", "flags": project(panels[0], verify_owner, atspi)}


def project(panel, verify_owner, atspi):
    """Use the admitted actor's existing fresh private-bus ownership verifier."""
    expires = monotonic() + SECONDS
    flags = dict.fromkeys((
        "aTitleName", "aTitleText", "aTitleShowing",
        "bTitleName", "bTitleText", "bTitleShowing",
        "oldCurrent", "oldHistorical", "oldUnverified", "newControl",
        "newControlInCurrentSection", "previousSection", "warningStatus",
        "warningName", "warningText", "warningShowing",
    ), False)
    pending = [(panel, 0, False, False, None, True)]
    seen = 0
    role_type = atspi.Role
    showing_state = atspi.StateType.SHOWING

    def check_time():
        if monotonic() >= expires:
            raise ProjectionUnavailable("observation-timeout")

    def mark(prefix, source, showing):
        flags[prefix + source] = True
        flags[prefix + "Showing"] |= showing

    while pending:
        check_time()
        node, depth, heading, status, section, ancestors_showing = pending.pop()
        seen += 1
        if seen > MAX_NODES or depth > MAX_DEPTH:
            raise ProjectionUnavailable("tree-bound")
        verify_owner(node)
        role = node.get_role()
        heading = heading or role == role_type.HEADING
        status = status or role == role_type.STATUS_BAR
        flags["warningStatus"] |= role == role_type.STATUS_BAR
        showing = ancestors_showing and node.get_state_set().contains(showing_state)
        name = (node.get_name() or "").strip()
        section = SECTIONS.get(name, section)
        flags["previousSection"] |= section == "previous"
        names = [(name, "Name")]
        text = node.get_text_iface()
        if text is not None:
            count = atspi.Text.get_character_count(text)
            if 0 < count <= MAX_TEXT:
                value = atspi.Text.get_text(text, 0, count)
                if isinstance(value, str) and len(value) <= MAX_TEXT:
                    names.append((" ".join(value.split()), "Text"))
        for value, source in names:
            if heading and value in TITLES:
                mark(TITLES[value], source, showing)
            if value in FILES:
                flags[FILES[value]] = True
                if value == "control.wav" and section == "current":
                    flags["newControlInCurrentSection"] = True
            if status and value == WARNING:
                mark("warning", source, showing)
        count = node.get_child_count()
        if not 0 <= count <= MAX_NODES - seen - len(pending):
            raise ProjectionUnavailable("tree-bound")
        for index in range(count - 1, -1, -1):
            check_time()
            child = node.get_child_at_index(index)
            if child is None:
                raise ProjectionUnavailable("tree-changed")
            pending.append((child, depth + 1, heading, status, section, showing))
    check_time()
    verify_owner(panel)
    check_time()
    return flags
