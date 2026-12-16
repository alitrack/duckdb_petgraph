"""Validate run completeness and summarize benchmark JSONL on stdin."""

import json
import math
import sys
from statistics import median

if not __debug__:
    raise RuntimeError("Assertions are required")
rows = [json.loads(line) for line in sys.stdin]
arms = ["list", "onager", "networkx", "cached"]
sizes = [1000, 50000]
assert [(r["nodes"], r["arm"]) for r in rows] == [
    (n, arms[(i + j) % 4]) for n in sizes for i in range(4) for j in range(4)
]
assert len({r["engine"] for r in rows if r["arm"] in ("cached", "list")}) == 1
for r in rows:
    assert r["duckdb"] == "2.0.1"
    assert r["engine"] == {"networkx": "3.7", "onager": "0.6.0"}.get(
        r["arm"], r["engine"]
    )
    assert len(r["repeat_ms"]) == 5
    assert all(
        math.isfinite(t) and t > 0
        for t in [r["first_ms"], r["peak_kib"], *r["repeat_ms"]]
    )
    assert r["build_ms"] >= 0 and (r["build_ms"] > 0) == (
        r["arm"] in ("networkx", "cached")
    )
print("| Nodes | Arm | Build ms | First incl. build ms | Repeat ms | Peak MiB |")
print("|---:|---|---:|---:|---:|---:|")
for n in sizes:
    for arm in arms:
        batch = [r for r in rows if r["arm"] == arm and r["nodes"] == n]
        build = median(r["build_ms"] for r in batch)
        first = median(r["build_ms"] + r["first_ms"] for r in batch)
        repeat = median(t for r in batch for t in r["repeat_ms"])
        peak = median(r["peak_kib"] for r in batch) / 1024
        print(
            f"| {n} | {arm} | {build:.3f} | {first:.3f} | {repeat:.3f} | {peak:.1f} |"
        )
