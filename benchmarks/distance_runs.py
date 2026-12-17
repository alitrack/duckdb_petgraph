"""Run under taskset with arguments OLD_EXTENSION NEW_EXTENSION."""

import hashlib
import json
import os
import subprocess
import sys
import time
from pathlib import Path

if not __debug__:
    raise RuntimeError("enable assertions")


lean = os.environ.get("DISTANCE_MODE", "checked") == "lean"


def sql_sample(path, n, arm, trial):
    import duckdb

    c = duckdb.connect(config={"allow_unsigned_extensions": True, "threads": 1})
    c.load_extension(path)

    def mem():
        values = {
            line.split(":")[0]: int(line.split()[1])
            for line in Path("/proc/self/status").read_text().splitlines()
            if line.startswith(("VmRSS:", "VmHWM:"))
        }
        return values["VmRSS"], values["VmHWM"]

    start = time.perf_counter_ns()
    token = c.execute(f"select petgraph_begin_graph('bench',1,{n * 2})").fetchone()
    assert token
    h = token[0]
    assert c.execute(
        f"""select sum(petgraph_append_edge({h},i::int,((i+step)%{n})::int,w)) from range({n}) t(i) cross join (values(1,2),(10,3)) v(step,w)"""
    ).fetchone() == (2 * n,)
    assert c.execute(f"select petgraph_finish_graph({h})").fetchone() == (2 * n,)
    build = (time.perf_counter_ns() - start) / 1e6
    rss, peak = mem()
    stats = c.execute(
        "select nodes,edges,estimated_bytes from petgraph_cache_stats()"
    ).fetchone()
    assert stats and stats[:2] == (n, 2 * n)
    start = time.perf_counter_ns()
    distinct = "" if lean else "count(distinct node),"
    got = c.execute(
        f"""select count(*), {distinct} min(node),max(node), count(*) filter(where distance is distinct from 3*(node//10)+2*(node%10)) from petgraph_dijkstra('@bench',0)"""
    ).fetchone()
    query = (time.perf_counter_ns() - start) / 1e6
    assert got == ((n, 0, n - 1, 0) if lean else (n, n, 0, n - 1, 0)), got
    result = {
        "version": duckdb.__version__,
        "lean": lean,
        "build_ms": build,
        "rss_kib": rss,
        "build_peak_kib": peak,
        "checked_ms": query,
        "checked_peak_kib": mem()[1],
        "estimated_bytes": stats[2],
    }
    if arm == "new":
        for label, goal in [("near", 100), ("far", n - 1)]:
            modes = ["path" if lean else "filtered", "target"]
            if trial % 2:
                modes.reverse()
            for mode in modes:
                query_sql = (
                    f"select distance from petgraph_dijkstra('@bench',0) where node={goal}"
                    if mode == "filtered"
                    else f"select distance from petgraph_distance('@bench',0,{goal})"
                )
                if mode == "path":
                    query_sql = (
                        f"select weight from petgraph_shortest_path('@bench',0,{goal})"
                    )
                start = time.perf_counter_ns()
                rows = c.execute(query_sql).fetchall()
                result[f"{label}_{mode}_ms"] = (time.perf_counter_ns() - start) / 1e6
                assert rows == [(3 * (goal // 10) + 2 * (goal % 10),)]
    return result


if sys.argv[1] == "--child":
    print(
        json.dumps(
            sql_sample(sys.argv[2], int(sys.argv[3]), sys.argv[4], int(sys.argv[5]))
        )
    )
    sys.exit()
old, new = sys.argv[1:]
cpus = sorted(os.sched_getaffinity(0))
assert len(cpus) == 1
files = {"old": old, "new": new}


def hashes():
    return {
        arm: hashlib.sha256(Path(path).read_bytes()).hexdigest()
        for arm, path in files.items()
    }


digests = hashes()
assert digests["old"] != digests["new"]
for n in [500000, 5000000]:
    for trial in range(6):
        for arm in ["old", "new"] if trial % 2 == 0 else ["new", "old"]:
            record = json.loads(
                subprocess.check_output(
                    [
                        sys.executable,
                        __file__,
                        "--child",
                        files[arm],
                        str(n),
                        arm,
                        str(trial),
                    ]
                )
            )
            assert hashes() == digests
            assert record["checked_peak_kib"] >= record["build_peak_kib"] > 0
            assert all(v > 0 for k, v in record.items() if k.endswith("_ms"))
            print(
                json.dumps(
                    {
                        "arm": arm,
                        "sha256": digests[arm],
                        "cpu": cpus[0],
                        "nodes": n,
                        "trial": trial,
                        **record,
                    }
                ),
                flush=True,
            )
