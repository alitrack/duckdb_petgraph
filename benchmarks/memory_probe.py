import hashlib
import json
import resource
import sys
import time
from pathlib import Path

import duckdb

if not __debug__:
    raise RuntimeError("assertions required")
path, arm = sys.argv[1:]
c = duckdb.connect(config={"allow_unsigned_extensions": True, "threads": 1})
c.load_extension(path)


def peak():
    return resource.getrusage(resource.RUSAGE_SELF).ru_maxrss


source = """ FROM range(500000) t(i) CROSS JOIN (VALUES (1,2),(10,3)) v(step,w)"""
edges = "list({src:i::int,dst:((i+step)%500000)::int,weight:w})"
base = peak()
start = time.perf_counter_ns()
if arm == "list":
    result = c.execute("select len(" + edges + ")" + source).fetchone()
elif arm == "cache":
    result = c.execute(
        "select petgraph_cache(" + edges + ",'bench',1)" + source
    ).fetchone()
elif arm == "rows":
    started = c.execute("select petgraph_begin_graph('bench',1,1000000)").fetchone()
    assert started is not None
    handle = started[0]
    assert c.execute(
        f"select sum(petgraph_append_edge({handle},i::int,((i+step)%500000)::int,w))"
        + source
    ).fetchone() == (1000000,)
    result = c.execute(f"select petgraph_finish_graph({handle})").fetchone()
else:
    raise ValueError(arm)
ms = (time.perf_counter_ns() - start) / 1e6
assert result == (1000000,)
build = peak()
usage = c.execute("from petgraph_cache_usage()").fetchone()
assert usage is not None
size = usage[1]
if arm != "list":
    assert c.execute(
        """select count(*),count(distinct node),min(node),max(node),count(*) filter(where distance is distinct from 3*(node//10)+2*(node%10)) from petgraph_dijkstra('@bench',0)"""
    ).fetchone() == (500000, 500000, 0, 499999, 0)
print(
    json.dumps(
        {
            "arm": arm,
            "version": duckdb.__version__,
            "base_kib": base,
            "build_kib": build,
            "query_kib": peak(),
            "build_ms": ms,
            "estimated_bytes": size,
            "sha256": hashlib.sha256(Path(path).read_bytes()).hexdigest(),
        }
    )
)
