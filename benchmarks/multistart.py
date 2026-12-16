"""Paired 12-choose-4 comparisons including exact reference checks."""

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
if sys.argv[3:] not in ([], ["diverse"]):
    raise ValueError("optional argument must be diverse")
compare_service = bool(sys.argv[3:])
c = duckdb.connect(config={"threads": 1, "allow_unsigned_extensions": True})
c.execute("load '{}'".format(str(path).replace("'", "''")))
rng = random.Random(1627)
inputs = []
for trial in range(100):
    edges = [
        (u, v, rng.randrange(1, 20))
        for u in range(12)
        for v in range(12, 28)
        if rng.random() < 0.32
    ]
    edges.extend((u, u, 0) for u in range(28))
    inputs.append(
        [
            str(edges),
            list(range(12)),
            [rng.randrange(2, 10) for _ in range(12)],
            list(range(12, 28)),
            [rng.randrange(1, 5) for _ in range(16)],
        ]
    )


def batch(model, mode):
    sql = f"from petgraph_{model}_p_median_{mode}(?,[],[],?,?,4,?,?)"
    columns = []
    result = []
    for args in inputs:
        cursor = c.execute(sql, args)
        columns = [x[0] for x in cursor.description]
        assert len(set(columns)) == len(columns)
        result.append(cursor.fetchall())
    return columns, result


def inspect_batch(data, model, mode):
    names, rows = data
    scores = []
    counts = {
        "proposals": 0,
        "starts": 0,
        "cache_hits": 0,
        "bound_hits": 0,
        "outages": 0,
        "pruned": 0,
        "swaps": 0,
        "double_swaps": 0,
    }
    for values in rows:
        records = [dict(zip(names, x, strict=True)) for x in values]
        row = records[0]
        assert len({x["site"] for x in records if x["is_new"]}) == 4
        scores.append(
            (
                row.get("worst_served", 0),
                sum(x["assigned"] for x in records),
                -sum(x["total_cost"] or 0 for x in records),
            )
        )
        if mode == "exact":
            continue
        starts = row.get("starts", 1)
        if mode == "diverse":
            assert 1 <= starts <= 4
        else:
            assert starts == (9 if mode == "multistart" else 1)
        counts["starts"] += starts
        assert row["plans_evaluated"] == 42 + starts - 1 + 32 * (
            starts + row["swaps"]
        ) + 168 * (starts + row["double_swaps"])
        assert 0 <= row.get("cache_hits", 0) < row["plans_evaluated"]
        if model == "robust":
            if mode in ("multistart", "diverse"):
                assert 0 <= row["bound_hits"] <= row["plans_pruned"]
            assert (
                0
                <= row["plans_pruned"]
                <= row["plans_evaluated"] - row.get("cache_hits", 0)
            )
        counts["proposals"] += row["plans_evaluated"]
        counts["cache_hits"] += row.get("cache_hits", 0)
        counts["bound_hits"] += row.get("bound_hits", 0)
        counts["pruned"] += row.get("plans_pruned", 0)
        counts["outages"] += row.get("outages_evaluated", 0)
        counts["swaps"] += row["swaps"]
        counts["double_swaps"] += row["double_swaps"]
    assert len(scores) == 100
    return scores, counts


samples = []
for model in ("capacitated", "robust"):
    exact, _ = inspect_batch(batch(model, "exact"), model, "exact")
    results = {}
    modes = ("multistart", "diverse") if compare_service else ("2swap", "multistart")
    for position, mode in enumerate(modes if rep % 2 else reversed(modes)):
        start = time.perf_counter_ns()
        warm = batch(model, mode)
        warm_ms = (time.perf_counter_ns() - start) / 1e6
        expected, counts = inspect_batch(warm, model, mode)
        start = time.perf_counter_ns()
        rows = batch(model, mode)
        elapsed = (time.perf_counter_ns() - start) / 1e6
        assert rows == warm
        results[mode] = expected
        samples.append(
            dict(
                model=model,
                mode=mode,
                rep=rep,
                position=position,
                batch_ms=elapsed,
                warm_ms=warm_ms,
                matched=sum(a == b for a, b in zip(expected, exact, strict=True)),
                duckdb=duckdb.__version__,
                cpu=sorted(os.sched_getaffinity(0)),
                threads=1,
                sha256=hashlib.sha256(path.read_bytes()).hexdigest(),
                peak_kib=resource.getrusage(resource.RUSAGE_SELF).ru_maxrss,
                **counts,
            )
        )
    if compare_service:
        baseline, _ = inspect_batch(batch(model, "2swap"), model, "2swap")
        assert all(
            a <= d <= e and a <= m <= e
            for a, d, m, e in zip(
                baseline, results["diverse"], results["multistart"], exact, strict=True
            )
        )
        continue
    assert all(
        a <= b <= e
        for a, b, e in zip(results["2swap"], results["multistart"], exact, strict=True)
    )
for sample in samples:
    print(json.dumps(sample))
