"""Replay a paired 10M-edge run. Round zero is warm-up."""

import json
import math
import sys
from pathlib import Path
from statistics import median

if not __debug__:
    raise RuntimeError("assertions required")
path, old, new = sys.argv[1:]
assert old != new and all(len(bytes.fromhex(h)) == 32 for h in [old, new])
rows = [json.loads(x) for x in Path(path).read_text().splitlines()]
orders = ("ordered", "shuffled")
expected = [
    (i, o, h)
    for i in range(5)
    for o in orders
    for h in ((new, old) if i in (2, 4) else (old, new))
]
times = ["build_ms", "first_ms", "total_ms", "repeat_ms", "point_ms"]
for row, key in zip(rows, expected, strict=True):
    assert (row["rep"], row["order"], row["sha256"]) == key
    assert row["cpu"] == [6] and row["threads"] == 1 and row["mode"] == "csr"
    assert row["n"] == 2500000 and row["estimated_bytes"] > 0
    assert all(math.isfinite(row[t]) and row[t] > 0 for t in times)
    assert row["total_ms"] == row["build_ms"] + row["first_ms"]
    peak = 0
    for stage in ("input", "built", "first"):
        rss, hwm = row[stage + "_kib"]
        assert 0 < rss <= hwm and hwm >= peak
        peak = hwm
        row[stage + "_rss"] = rss / 1024
        row[stage + "_peak"] = peak / 1024
    row["cache"] = row["estimated_bytes"] / 2**20
assert len({x["version"] for x in rows}) == 1
for order in orders:
    for label, h in [("old", old), ("new", new)]:
        group = [
            x for x in rows if x["order"] == order and x["sha256"] == h and x["rep"]
        ]
        assert len({x["cache"] for x in group}) == 1
        print(
            order,
            label,
            *(
                f"{median(x[t] for x in group):.2f}"
                for t in [*times, "cache", "built_rss", "built_peak", "first_peak"]
            ),
        )
