"""Run under taskset with arguments OLD_EXTENSION NEW_EXTENSION LAYOUT_PROBE."""

import hashlib
import json
import os
import subprocess
import sys
import time
from pathlib import Path

if not __debug__:
    raise RuntimeError("enable assertions")


def sql_sample(path, n):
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
    got = c.execute(
        """select count(*), count(distinct node), min(node),max(node), count(*) filter(where distance is distinct from 3*(node//10)+2*(node%10)) from petgraph_dijkstra('@bench',0)"""
    ).fetchone()
    query = (time.perf_counter_ns() - start) / 1e6
    assert got == (n, n, 0, n - 1, 0), got
    return [build, rss, peak, query, mem()[1], stats[2], duckdb.__version__]


if sys.argv[1] == "--child":
    print(json.dumps(sql_sample(sys.argv[2], int(sys.argv[3]))))
    sys.exit()

old, new, probe = sys.argv[1:]
cpus = sorted(os.sched_getaffinity(0))
assert len(cpus) == 1
files = {"old": old, "new": new, "graph": probe, "csr": probe}


def hashes():
    return {
        a: hashlib.sha256(Path(path).read_bytes()).hexdigest()
        for a, path in files.items()
    }


digests = hashes()
assert digests["old"] != digests["new"]
fields = [
    "build_ms",
    "rss_kib",
    "build_peak_kib",
    "query_ms",
    "query_peak_kib",
    "estimated_bytes",
    "duckdb",
]
for n in [500000, 5000000]:
    for trial in range(4):
        order = list(files)
        for arm in order[trial:] + order[:trial]:
            if arm in ("old", "new"):
                values = json.loads(
                    subprocess.check_output(
                        [sys.executable, __file__, "--child", files[arm], str(n)]
                    )
                )
                assert len(values) == 7
            else:
                values = list(
                    map(float, subprocess.check_output([probe, arm, str(n)]).split())
                )
                assert len(values) == 5
            assert all(v > 0 for v in values[:5])
            assert hashes() == digests
            print(
                json.dumps(
                    {
                        "arm": arm,
                        "sha256": digests[arm],
                        "cpu": cpus[0],
                        "nodes": n,
                        "trial": trial,
                        **dict(zip(fields[: len(values)], values, strict=True)),
                    }
                ),
                flush=True,
            )
