"""Fixed-output AX assertion for the two exact installed Downloads fixture jobs."""
from collections import Counter
import re

ALPHA = "Alpha synthetic retry"
ZULU = "Zulu synthetic saved"
ACTIVE = "Downloading · 37%"
COMPLETED = "Saved to library"
SUCCESS = "verified-description-and-value"
FAILURES = frozenset({
    "region", "ownership", "row-count", "row-identity", "row-bound",
    "title", "active-status", "completed-status", "progress", "unexpected-progress",
    "relation", "wrong-row", "target-status", "description", "value", "range",
    "unverified-owner-or-read",
})


class Rejected(Exception):
    pass


def require(condition, code):
    if not condition:
        raise Rejected(code)


def identity(actor, node):
    try:
        actor.owned(node)
        key = actor.node_identity(node)
        require(type(key) is tuple and key and all(type(part) is str and part for part in key), "ownership")
    except Exception:
        raise Rejected("ownership") from None
    return key


def below(actor, node, ancestor, max_hops=12):
    ancestor_key = identity(actor, ancestor)
    seen = set()
    for depth in range(max_hops + 1):
        require(node is not None, "wrong-row")
        key = identity(actor, node)
        require(key not in seen, "ownership")
        if key == ancestor_key:
            require(depth > 0, "wrong-row")
            return
        seen.add(key)
        node = node.get_parent()
    raise Rejected("wrong-row")


def normalize(value):
    if type(value) is not str or len(value) > 96:
        return ""
    return re.sub(r"\s*·\s*", " · ", " ".join(value.split()))


def node_text(actor, node):
    iface = node.get_text_iface()
    if iface is not None:
        length = actor.atspi.Text.get_character_count(iface)
        if 0 < length <= 96:
            return normalize(actor.atspi.Text.get_text(iface, 0, length))
        if length != 0:
            return ""
    return normalize(node.get_name())


def inspect_row(actor, row):
    labels = Counter()
    bars = []
    for count, node in enumerate(actor.owner["walk"](row), 1):
        require(count <= 48, "row-bound")
        identity(actor, node)
        if actor.node_identity(node) == actor.node_identity(row):
            continue
        below(actor, node, row)
        if node.get_role() == actor.role.PROGRESS_BAR:
            bars.append(node)
        elif actor.owner["showing"](node):
            labels[node_text(actor, node)] += 1
    titles = [title for title in (ALPHA, ZULU) if labels[title]]
    require(len(titles) == 1, "title")
    return titles[0], labels, bars


def check_active(actor, row, labels, bars):
    require(labels[ACTIVE] and not labels[COMPLETED], "active-status")
    require(len(bars) == 1, "progress")
    bar = bars[0]
    require(actor.owner["showing"](bar) and bar.get_name() == f"{ALPHA} download progress", "progress")

    relations = bar.get_relation_set()
    require(len(relations) <= 16, "relation")
    described_by = [item for item in relations
                    if item.get_relation_type() == actor.atspi.RelationType.DESCRIBED_BY]
    require(len(described_by) == 1 and described_by[0].get_n_targets() == 1, "relation")
    status = described_by[0].get_target(0)
    require(status is not None, "relation")
    below(actor, status, row)
    require(identity(actor, status) != identity(actor, bar) and actor.owner["showing"](status), "relation")
    require(node_text(actor, status) == ACTIVE, "target-status")
    require(normalize(bar.get_description()) == ACTIVE, "description")

    iface = bar.get_value_iface()
    require(iface is not None, "value")
    value = actor.atspi.Value
    current = value.get_current_value(iface)
    require(type(current) in (int, float) and current == 37, "value")
    lower, upper = value.get_minimum_value(iface), value.get_maximum_value(iface)
    require(type(lower) in (int, float) and type(upper) in (int, float) and (lower, upper) == (0, 100), "range")


def observe(actor):
    """Use the existing private actor's owned AT-SPI view. Emit only typed outcomes."""
    try:
        region = actor.region(True)
        require(region is not None and actor.owner["showing"](region), "region")
        below(actor, region, actor.root, max_hops=20)
        rows = actor.job_rows(region)
        require(len(rows) == 2, "row-count")
        require(len({identity(actor, row) for row in rows}) == 2, "row-identity")
        seen = set()
        for row in rows:
            below(actor, row, region)
            require(actor.owner["showing"](row), "row-identity")
            title, labels, bars = inspect_row(actor, row)
            require(title not in seen, "title")
            seen.add(title)
            if title == ALPHA:
                check_active(actor, row, labels, bars)
            else:
                require(labels[COMPLETED] and not labels[ACTIVE], "completed-status")
                require(not bars, "unexpected-progress")
        require(seen == {ALPHA, ZULU}, "title")
    except Rejected as error:
        return {"passed": False, "outcome": str(error)}
    except Exception:
        return {"passed": False, "outcome": "unverified-owner-or-read"}
    return {"passed": True, "outcome": SUCCESS}
