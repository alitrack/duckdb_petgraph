"""Paired SQL timings on a prebuilt directed ring. Run with taskset -c 6."""

import hashlib
import json
import os
import subprocess
import sys
import time
from pathlib import Path

import duckdb

path = Path(sys.argv[1]).resolve()
if len(sys.argv) == 2:
    cases = [(1, -1), (3, -1), (8, -1), (3, 30)]
    for trial in range(4):
        for k, rad in cases[trial:] + cases[:trial]:
            subprocess.run(
                [sys.executable, __file__, str(path), str(k), str(rad), str(trial)],
                check=True,
            )
    sys.exit(0)
k, rad, trial = map(int, sys.argv[2:])


def peak():
    return next(
        int(line.split()[1])
        for line in Path("/proc/self/status").read_text().splitlines()
        if line.startswith("VmHWM:")
    )


c = duckdb.connect(config={"allow_unsigned_extensions": "true", "threads": 1})
c.execute(f"load '{path}'")
initial = peak()
handle = c.execute("select petgraph_begin_graph('r',1,1000000)").fetchone()
assert handle is not None
h = handle[0]
assert c.execute(
    f"select sum(petgraph_append_edge({h},i::int,((i+s)%500000)::int,w)) from range(500000)t(i) cross join (values(1,2),(10,3)) v(s,w)"
).fetchone() == (1000000,)
assert c.execute(f"select petgraph_finish_graph({h})").fetchone() == (1000000,)
built = peak()
seeds = list(range(0, 500000, 62500))
fn = (
    f"petgraph_k_nearest_sources('@r',{seeds},{k})"
    if rad < 0
    else f"petgraph_k_nearest_sources_within('@r',{seeds},{k},{rad})"
)
q = f"""select count(*),count(*) filter(where rank not between 1 and {k}
 or source is distinct from ((node//62500+9-rank)%8)*62500
 or distance is distinct from 3*((node%62500+(rank-1)*62500)//10)+2*(node%10)
 or ({rad}>=0 and distance>{rad})) from {fn}"""
t = time.perf_counter_ns()
row = c.execute(q).fetchone()
ms = (time.perf_counter_ns() - t) / 1e6
high = peak()
expected = (
    k * 500000
    if rad < 0
    else len(seeds) * sum(3 * (i // 10) + 2 * (i % 10) <= rad for i in range(62500))
)
assert row == (expected, 0) and initial <= built <= high
# Node/rank uniqueness is checked separately after recording the high-water mark.
assert c.execute(f"select count(distinct (node,rank)) from {fn}").fetchone() == (
    expected,
)
print(
    json.dumps(
        {
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
            "cpu": sorted(os.sched_getaffinity(0)),
            "duckdb": duckdb.__version__,
            "trial": trial,
            "k": k,
            "radius": rad,
            "rows": expected,
            "ms": ms,
            "init_kib": initial,
            "build_kib": built,
            "peak_kib": high,
        }
    )
)
