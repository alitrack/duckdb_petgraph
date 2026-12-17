"""Paired comparisons on the same seeded 300 problems as check_assignment."""

import hashlib
import json
import os
import random
import resource
import sys
import time
from pathlib import Path

import duckdb

if not __debug__:
    raise RuntimeError("assertions required")
path = Path(sys.argv[1]).resolve()
rep = int(sys.argv[2])
c = duckdb.connect(config={"threads": 1, "allow_unsigned_extensions": True})
c.execute("load '{}'".format(str(path).replace("'", "''")))
rng = random.Random(1624)
inputs = []
for trial in range(300):
    edges = [
        (u, v, rng.randrange(1, 20))
        for u in range(8)
        for v in range(10, 22)
        if rng.random() < 0.42
    ]
    edges.extend((u, u, 0) for u in range(22))
    capacities = [rng.randrange(2, 9) for _ in range(8)]
    needs = [rng.randrange(1, 4) for _ in range(12)]
    args = [str(edges), list(range(8)), capacities, list(range(10, 22)), needs]

    inputs.append(args)


def batch(model, ending):
    sql = f"from petgraph_{model}_p_median{ending}(?,[],[],?,?,3,?,?)"
    return [c.execute(sql, args).fetchall() for args in inputs]


def score(rows, risk):
    prefix = (rows[0][10],) if risk else ()
    return (*prefix, sum(x[2] for x in rows), -sum(x[5] or 0 for x in rows))


for model in ("capacitated", "robust"):
    risk = model == "robust"
    samples = {}
    for ending in ["", "_2swap"] if rep % 2 else ["_2swap", ""]:
        warm = batch(model, ending)
        start = time.perf_counter_ns()
        rows = batch(model, ending)
        elapsed = (time.perf_counter_ns() - start) / 1e6
        assert rows == warm
        samples[ending] = [score(x, risk) for x in rows]
        counts = [x[0][7] for x in rows]
        doubles = sum(x[0][-1] for x in rows) if ending else 0
        assert all(
            x[0][7] == 21 + 15 * (1 + x[0][8]) + (30 * (1 + x[0][-1]) if ending else 0)
            for x in rows
        )
        print(
            json.dumps(
                {
                    "model": model,
                    "rep": rep,
                    "mode": ending or "single",
                    "batch_ms": elapsed,
                    "proposals": sum(counts),
                    "double_swaps": doubles,
                    "outages": sum(x[0][13] for x in rows) if risk else 0,
                    "duckdb": duckdb.__version__,
                    "cpu": sorted(os.sched_getaffinity(0)),
                    "threads": 1,
                    "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                    "peak_kib": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss,
                }
            )
        )
    assert all(a <= b for a, b in zip(samples[""], samples["_2swap"], strict=True))
