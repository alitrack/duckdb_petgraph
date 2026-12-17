"""Validate a complete paired series emitted by csr_sql.py."""

import itertools
import json
import statistics
import sys
from pathlib import Path

if not __debug__:
    raise RuntimeError("assertions required")
rows = [json.loads(line) for line in Path(sys.argv[1]).read_text().splitlines()]
assert len({(x["sha256"], x["version"], tuple(x["cpu"])) for x in rows}) == 1
cases = list(itertools.product((250000, 2500000), ("ordered", "shuffled")))
expected = [
    (rep, n, order, mode)
    for rep in range(1, 5)
    for n, order in cases
    for mode in (("graph", "csr") if rep % 2 else ("csr", "graph"))
]
times = ["build_ms", "first_ms", "total_ms", "repeat_ms", "point_ms"]
for x, key in zip(rows, expected, strict=True):
    assert tuple(x[k] for k in ("rep", "n", "order", "mode")) == key
    assert len(x["cpu"]) == x["threads"] == 1 and len(bytes.fromhex(x["sha256"])) == 32
    assert (
        all(x[t] > 0 for t in times) and x["total_ms"] == x["build_ms"] + x["first_ms"]
    )
    assert x["estimated_bytes"] > 0
    assert x["input_kib"][1] <= x["built_kib"][1] <= x["first_kib"][1]
    for stage in ("input_kib", "built_kib", "first_kib"):
        assert 0 < x[stage][0] <= x[stage][1]
for n, order in cases:
    for mode in ("graph", "csr"):
        group = [x for x in rows if (x["n"], x["order"], x["mode"]) == (n, order, mode)]
        assert len({x["estimated_bytes"] for x in group}) == 1
        vals = [statistics.median(x[t] for x in group) for t in times]
        vals.extend(
            [
                group[0]["estimated_bytes"] / 2**20,
                statistics.median(x["first_kib"][1] for x in group) / 1024,
            ]
        )
        print(n * 4, order, mode, *(round(v, 2) for v in vals))
