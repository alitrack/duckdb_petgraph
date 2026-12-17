"""Check paired sample order and summarize build_graph.py JSON on stdin."""

import json
import math
import sys
from statistics import median

if not __debug__:
    raise RuntimeError("Assertions required")
records = json.load(sys.stdin)["samples"]
assert [(r["pair"], r["arm"]) for r in records] == [
    (i, a)
    for i in range(10)
    for a in (("legacy", "cache") if i % 2 == 0 else ("cache", "legacy"))
]
for r in records:
    assert math.isfinite(r["first"]) and 0 < r["build"] < r["first"]
    if r["arm"] == "legacy":
        assert 0 < r["aggregate"] < r["build"]
    else:
        assert r["aggregate"] is None
for metric in ("build", "first"):
    for arm in ("legacy", "cache"):
        samples = [r[metric] for r in records[4:] if r["arm"] == arm]
        print(metric, arm, median(samples), samples)
