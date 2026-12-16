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
seeds = list(range(0, 500000, 62500))
union = " union all ".join(
    f"select node,{s} as seed,distance from petgraph_dijkstra('@r',{s})" for s in seeds
)
queries = {
    "nearest": [
        f"select node,arg_min(seed,distance) nearest_source,min(distance) distance from ({union}) group by node",
        f"from petgraph_multi_source_dijkstra('@r',{seeds})",
    ]
}
queries["nearest"] = [
    f"select count(*),count(*) filter(where nearest_source is distinct from node//62500*62500 or distance is distinct from 3*((node%62500)//10)+2*(node%10)) from ({q})"
    for q in queries["nearest"]
]
expected = {"nearest": [(500000, 0)]}
points = list(range(1, 500000, 15625))
for label, a, b in [("forward", [0] * 32, points), ("reverse", points, [0] * 32)]:
    queries[label] = [
        " union all ".join(
            f"select {i} as request_id,distance from petgraph_distance('@r',{u},{v})"
            for i, (u, v) in enumerate(zip(a, b), 1)
        )
        + " order by request_id",
        f"select request_id,distance from petgraph_od_distances('@r',{a},{b}) order by request_id",
    ]
    expected[label] = [
        (i, 3 * (d // 10) + 2 * (d % 10))
        for i, d in enumerate(((v - u) % 500000 for u, v in zip(a, b)), 1)
    ]
print(
    json.dumps(
        {
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
            "cpu": sorted(os.sched_getaffinity(0)),
            "duckdb": duckdb.__version__,
        }
    )
)
for trial in range(-1, 6):
    for label, sql in queries.items():
        for arm in [1, 0] if trial % 2 else [0, 1]:
            t = time.perf_counter_ns()
            rows = c.execute(sql[arm]).fetchall()
            elapsed = (time.perf_counter_ns() - t) / 1e6
            assert rows == expected[label], (label, arm, rows)
            print(
                json.dumps(
                    {"trial": trial, "case": label, "batch": bool(arm), "ms": elapsed}
                )
            )
