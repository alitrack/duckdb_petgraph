"""Linux: run each sample in a fresh process pinned to one logical CPU."""

import hashlib
import json
import os
import resource
import statistics
import subprocess
import sys
from pathlib import Path
from time import perf_counter_ns

import duckdb

if not __debug__:
    raise RuntimeError("assertions required")


def sample(path):
    c = duckdb.connect(config={"allow_unsigned_extensions": True, "threads": 1})
    c.load_extension(path)
    assert c.execute("from petgraph_cache_usage()").fetchone() == (0, 0, 0)

    def timed(sql):
        start = perf_counter_ns()
        out = c.execute(sql).fetchone()
        return out, (perf_counter_ns() - start) / 1e6

    result, build = (
        timed("""select petgraph_cache(list({src:i::int,dst:((i+step)%500000)::int,weight:w}), 'bench',1)
    from range(500000) t(i) cross join (values (1,2),(10,3)) v(step,w)""")
    )
    assert result == (1000000,)
    stats = c.execute(
        "select nodes,edges,estimated_bytes from petgraph_cache_stats()"
    ).fetchone()
    assert stats is not None and stats[:2] == (500000, 1000000)
    times = []
    for _ in range(6):
        result, ms = timed("""select count(*),count(distinct node),min(node),max(node),
        count(*) filter(where distance is distinct from 3*(node//10)+2*(node%10))
        from petgraph_dijkstra('@bench',0)""")
        assert result == (500000, 500000, 0, 499999, 0), result
        times.append(ms)
    assert c.execute("select petgraph_drop_prefix('bench')").fetchone() == (1,)
    assert c.execute("from petgraph_cache_usage()").fetchone() == (0, 0, 0)
    return {
        "build_ms": build,
        "first_ms": times[0],
        "repeat_ms": times[1:],
        "estimated_bytes": stats[2],
        "peak_kib": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss,
    }


if len(sys.argv) == 3 and sys.argv[2] == "--child":
    print(json.dumps(sample(sys.argv[1])))
else:
    cpus = sorted(os.sched_getaffinity(0))
    assert len(cpus) == 1, "run under taskset -c CPU"
    path = Path(sys.argv[1]).resolve()
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    samples = [
        json.loads(
            subprocess.check_output([sys.executable, __file__, str(path), "--child"])
        )
        for _ in range(5)
    ]
    assert hashlib.sha256(path.read_bytes()).hexdigest() == digest
    assert len({s["estimated_bytes"] for s in samples}) == 1
    summary = {
        key: statistics.median(s[key] for s in samples)
        for key in ("build_ms", "first_ms", "peak_kib", "estimated_bytes")
    }
    summary["repeat_ms"] = statistics.median(t for s in samples for t in s["repeat_ms"])
    summary["build_plus_first_ms"] = statistics.median(
        s["build_ms"] + s["first_ms"] for s in samples
    )
    print(
        json.dumps(
            {
                "duckdb": duckdb.__version__,
                "cpu": cpus[0],
                "sha256": digest,
                "median": summary,
                "samples": samples,
            },
            indent=2,
        )
    )