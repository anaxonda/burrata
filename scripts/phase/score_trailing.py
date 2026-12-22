"""Aggregate trailing.mjs output with beat-model-eval's score and agg.

Run with the model evaluation's Python environment and pass its scripts
directory as argv[1]. For gate_holdout.py clips pass its JSONL path as argv[2].
Use a temporary scoring directory so the original
score.py cannot overwrite model results or read cached activations.
"""
import csv
import json
from pathlib import Path
import shutil
import statistics
import sys
from collections import defaultdict
from contextlib import redirect_stdout
from tempfile import TemporaryDirectory

import mir_eval
import numpy as np

source = Path(sys.argv[1]).resolve()
with TemporaryDirectory() as scratch:
    root = Path(scratch)
    (root / "results").mkdir()
    (root / "scripts").mkdir()
    for module in ("score.py", "decode.py"):
        shutil.copyfile(source / module, root / "scripts" / module)
    shutil.copyfile(source.parent / "results/items.json", root / "results/items.json")
    sys.path.insert(0, str(root / "scripts"))
    with redirect_stdout(sys.stderr):
        import score as shared

items = {item["id"]: item for item in shared.ITEMS}
groups = dict(shared.GROUPS)
groups["real_weak"] = lambda item: item["kind"] == "real" and item["group"] == "weak"
if len(sys.argv) > 2:
    with open(sys.argv[2]) as controls:
        items = {item["id"]: item for item in map(json.loads, controls)}
    families = {name.split("-")[0] for name in items}
    groups = {family: lambda item, prefix=family: item["id"].startswith(prefix + "-")
              for family in families}
    groups["pulse_free"] = lambda item: not item["beats"]
groups["all"] = lambda _: True
rows = defaultdict(list)
seen = defaultdict(set)
for row in map(json.loads, sys.stdin):
    key = row["window"], row["cadence"]
    item = items[row["id"]]
    if item["id"] in seen[key]:
        raise ValueError(f"Duplicate {key} {item['id']}")
    seen[key].add(item["id"])
    pulses = np.asarray(row["beats"])
    result = shared.score(item, pulses, "live0")
    ref = np.array([t for t in item["beats"] if t >= 5])
    emitted = pulses[pulses >= 5]
    hits = len(mir_eval.util.match_events(ref, emitted, .07)) if len(ref) and len(emitted) else 0
    result.update(unmatched=(len(emitted) - hits) * 60 / (item["dur"] - 5),
                  lock=row["firstLock"], empty=int(not len(emitted)),
                  cost=row["cost"], dur=row["duration"], jumps=row["jumps"])
    for group, include in groups.items():
        if include(item):
            rows[(group, *key)].append(result)

for key, ids in seen.items():
    if ids != set(items):
        raise ValueError(f"Incomplete run for {key}")
writer = csv.writer(sys.stdout)
writer.writerow(["group", "window", "poll", *shared.cols, "unmatched/min", "lock_s",
                 "empty_pct", "jumps/min", "cpu_pct"])
for (group, window, poll), subset in sorted(rows.items()):
    summary = shared.agg(subset)
    locks = [r["lock"] for r in subset if r["lock"] is not None]
    duration = sum(r["dur"] for r in subset)
    writer.writerow([group, window, poll, *(summary.get(c) for c in shared.cols),
                     round(statistics.mean(r["unmatched"] for r in subset), 1),
                     statistics.median(locks) if locks else None,
                     round(100 * statistics.mean(r["empty"] for r in subset), 1),
                     round(60 * sum(r["jumps"] for r in subset) / duration, 2),
                     round(100 * sum(r["cost"] for r in subset) / duration, 3)])
