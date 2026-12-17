"""One Linux process per DuckDB named-graph measurement."""

import hashlib
import json
import os
import sys
import time
from pathlib import Path

import duckdb

if not __debug__:
    raise RuntimeError("assertions required")
path = Path(sys.argv[1]).resolve()
mode, order = sys.argv[2:4]
n, rep = map(int, sys.argv[4:6])
assert (
    n in (250000, 2500000)
    and order in ("ordered", "shuffled")
    and mode in ("graph", "csr")
)
c = duckdb.connect(config={"threads": 1, "allow_unsigned_extensions": True})
c.execute("load '{}'".format(str(path).replace("'", "''")))


def mem():
    rows = Path("/proc/self/status").read_text().splitlines()
    return [
        int(next(x for x in rows if x.startswith(k)).split()[1])
        for k in ("VmRSS:", "VmHWM:")
    ]


def timed(sql):
    start = time.perf_counter_ns()
    rows = c.execute(sql).fetchall()
    return (time.perf_counter_ns() - start) / 1e6, rows


# Materialize the edge relation before measuring list aggregation and publication.
sort = "order by hash(i),i" if order == "shuffled" else ""
c.execute(f"""create temp table edges as select (i//4)::int as src,
((i//4+case i%4 when 1 then 10 when 3 then 0 else 1 end)%{n})::int as dst,
(case i%4 when 0 then 2 when 1 then 3 when 2 then 5 else 0 end)::double as weight
from range({4 * n})t(i) {sort}""")
input_mem = mem()
cache = "petgraph_cache_csr" if mode == "csr" else "petgraph_cache"
build, count = timed(
    f"select {cache}(list(struct_pack(src:=src,dst:=dst,weight:=weight)),'bench',1) from edges"
)
assert count == [(n * 4,)]
built_mem = mem()
query = "select count(*),countif(distance is distinct from (node//10*3+node%10*2)::double),sum(node::bigint) from petgraph_dijkstra('@bench',0)"
first, answer = timed(query)
first_mem = mem()
repeat, again = timed(query)
assert again == answer == [(n, 0, n * (n - 1) // 2)]
# Verify row identity independently of the timed aggregates.
assert c.execute(
    "select count(distinct node),min(node),max(node) from petgraph_dijkstra('@bench',0)"
).fetchone() == (n, 0, n - 1)
point, answer = timed(f"from petgraph_distance('@bench',0,{n - 1})")
assert answer == [((n - 1) // 10 * 3 + 18,)]
stats = c.execute(
    "select nodes,edges,estimated_bytes from petgraph_cache_stats() where name='bench'"
).fetchall()
assert len(stats) == 1 and stats[0][:2] == (n, 4 * n)
print(
    json.dumps(
        {
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
            "rep": rep,
            "cpu": sorted(os.sched_getaffinity(0)),
            "threads": 1,
            "version": duckdb.__version__,
            "mode": mode,
            "order": order,
            "n": n,
            "input_kib": input_mem,
            "built_kib": built_mem,
            "first_kib": first_mem,
            "estimated_bytes": stats[0][2],
            "build_ms": build,
            "first_ms": first,
            "total_ms": build + first,
            "repeat_ms": repeat,
            "point_ms": point,
        }
    )
)
