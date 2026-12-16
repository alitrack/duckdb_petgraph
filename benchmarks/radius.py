"""Paired SQL timings on a prebuilt directed ring. Run with taskset -c 6."""

import hashlib
import json
import os
import sys
import time
from pathlib import Path

import duckdb

path = Path(sys.argv[1]).resolve()
c = duckdb.connect(config={"allow_unsigned_extensions": "true", "threads": 1})
c.execute(f"load '{path}'")
handle = c.execute("select petgraph_begin_graph('r',1,1000000)").fetchone()
assert handle is not None
h = handle[0]
assert c.execute(
    f"select sum(petgraph_append_edge({h},i::int,((i+s)%500000)::int,w)) from range(500000)t(i) cross join (values(1,2),(10,3)) v(s,w)"
).fetchone() == (1000000,)
assert c.execute(f"select petgraph_finish_graph({h})").fetchone() == (1000000,)
print(
    json.dumps(
        {
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
            "cpu": sorted(os.sched_getaffinity(0)),
            "duckdb": duckdb.__version__,
        }
    )
)
for radius in (30, 15000, 200000):
    expected = [
        (i, 3 * (i // 10) + 2 * (i % 10))
        for i in range(500000)
        if 3 * (i // 10) + 2 * (i % 10) <= radius
    ]
    queries = [
        f"from petgraph_dijkstra('@r',0) where distance<={radius}",
        f"from petgraph_within_distance('@r',0,{radius})",
    ]
    for q in queries:
        assert c.execute(q + " order by node").fetchall() == expected
    check = (len(expected), sum(i for i, d in expected), sum(d for i, d in expected))
    for trial in range(-1, 6):
        for arm in [1, 0] if trial % 2 else [0, 1]:
            t = time.perf_counter_ns()
            row = c.execute(
                f"select count(*),sum(node),sum(distance) from ({queries[arm]})"
            ).fetchone()
            elapsed = (time.perf_counter_ns() - t) / 1e6
            assert row == check
            print(
                json.dumps(
                    {
                        "radius": radius,
                        "rows": len(expected),
                        "trial": trial,
                        "bounded": bool(arm),
                        "ms": elapsed,
                    }
                )
            )
