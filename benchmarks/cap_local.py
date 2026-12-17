"""One Linux process per sample. Run under taskset -c 6 with extension path and N."""

import hashlib
import json
import math
import os
import resource
import sys
import time
from pathlib import Path

import duckdb

if not __debug__:
    raise RuntimeError("Assertions required")
path = Path(sys.argv[1]).resolve()
n = int(sys.argv[2])
robust = sys.argv[3:] == ["n1"]
if sys.argv[3:] and not robust:
    raise ValueError("optional mode must be n1")
assert 4 <= n <= 10000
c = duckdb.connect(config={"threads": 1, "allow_unsigned_extensions": True})
c.execute("load '{}'".format(str(path).replace("'", "''")))
handle = c.execute("select petgraph_begin_graph('ring',0,10000)").fetchone()
assert handle is not None
h = handle[0]
c.execute(
    f"select sum(petgraph_append_edge({h},i::int,((i+1)%10000)::int,1)) from range(10000)t(i)"
).fetchall()
c.execute(f"select petgraph_finish_graph({h})").fetchall()
ids = [i * 10000 // n for i in range(n)]
targets = [i * 10000 // 32 for i in range(32)]
capacities = [16 if i % 4 == 0 else 8 for i in range(n)] if robust else [16] * n
if robust:
    assert n in (32, 64, 128, 256)
args = ",".join(map(str, [ids, capacities, 4, targets, [2] * 32]))
query = f"from petgraph_capacitated_p_median('@ring',[],[],{args})"
if robust:
    query = query.replace("capacitated_p_median", "robust_p_median")
if math.comb(n, 4) > 10000:
    try:
        c.execute(query.replace("median(", "median_exact(")).fetchall()
    except duckdb.Error as exc:
        assert "10000 combinations" in str(exc), exc
    else:
        raise AssertionError("exact limit ignored")


def solve():
    return c.execute(query).fetchall()


warm = solve()
start = time.perf_counter_ns()
rows = solve()
elapsed = (time.perf_counter_ns() - start) / 1e6
assert rows == warm
selected = sorted({x[1] for x in rows if x[6]})
assert len(selected) == 4 and set(selected) <= set(ids)
assert all(sum(x[2] for x in rows if x[0] == d) == 2 for d in targets)
assert all(sum(x[2] for x in rows if x[1] == u) == 16 for u in selected)
for d, u, q, gap, unit, amount, *_ in rows:
    assert (
        not gap and unit == min(abs(d - u), 10000 - abs(d - u)) and amount == unit * q
    )
assert len({x[7:] for x in rows}) == 1
extra = {}
if robust:
    assert all(capacities[ids.index(u)] == 16 for u in selected)
    assert rows[0][9:12] == (min(selected), 48, 16)
    # Count all single closures in partial constructions and full-size swap passes.
    full = sum((n - k + 1) * k for k in range(1, 5)) + 16 * (n - 4) * (rows[0][8] + 1)
    assert rows[0][7] == sum(n - k + 1 for k in range(1, 5)) + 4 * (n - 4) * (
        rows[0][8] + 1
    )
    assert 0 < rows[0][12] < rows[0][7] and rows[0][7] <= rows[0][13] < full
    extra = {
        "mode": "n1",
        "worst_served": rows[0][10],
        "pruned": rows[0][12],
        "outages": rows[0][13],
        "full": full,
    }
print(
    json.dumps(
        {
            **extra,
            "duckdb": duckdb.__version__,
            "cpu": sorted(os.sched_getaffinity(0)),
            "threads": 1,
            "n": n,
            "combinations": math.comb(n, 4),
            "ms": elapsed,
            "peak_kib": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss,
            "chosen": selected,
            "cost": sum(x[5] for x in rows),
            "evaluated": rows[0][7],
            "swaps": rows[0][8],
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
        }
    )
)
