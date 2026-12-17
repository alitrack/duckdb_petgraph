"""Alternate both builders on the same resident edge table. Durations in ms."""

import hashlib
import json
import sys
import time
from pathlib import Path

import duckdb

if not __debug__:
    raise RuntimeError("Assertions required")
lib = Path(sys.argv[1]).resolve()
c = duckdb.connect(config={"allow_unsigned_extensions": True, "threads": 1})
c.load_extension(str(lib))
c.execute(
    "create table e as select i::int a,(i+1)::int b,2::double w from range(49999) t(i) union all select i::int,(i+10)::int,3::double from range(49990) t(i)"
)
assert c.execute("select count(*) from e").fetchone() == (99989,)
report = {
    "duckdb": duckdb.__version__,
    "sha256": hashlib.sha256(lib.read_bytes()).hexdigest(),
    "samples": [],
}
for k in range(10):
    for arm in ["legacy", "cache"] if k % 2 == 0 else ["cache", "legacy"]:
        start = time.perf_counter_ns()
        if arm == "legacy":
            c.execute(
                "set variable e6=(select {n:count(*)::int,a:list(a),b:list(b),w:list(w)} from e)"
            )
            split = time.perf_counter_ns()
            result = c.execute(
                "from petgraph_build_graph_list('g',getvariable('e6').n,getvariable('e6').a,getvariable('e6').b,getvariable('e6').w,1)"
            ).fetchall()
        else:
            split = None
            result = c.execute(
                "select petgraph_cache(list({src:a,dst:b,weight:w}),'g',1) from e"
            ).fetchall()
        end = time.perf_counter_ns()
        rows = c.execute("from petgraph_dijkstra('@g',0)").fetchall()
        finish = time.perf_counter_ns()
        assert result == ([("g", 50000, 99989, 1)] if arm == "legacy" else [(99989,)])
        assert len(rows) == len(dict(rows)) == 50000
        assert all(
            0 <= i < 50000 and d == 3 * (i // 10) + 2 * (i % 10) for i, d in rows
        )
        assert c.execute("from petgraph_drop_graph('g')").fetchone() == ("g", 1)
        if split:
            c.execute("reset variable e6")
        report["samples"].append(
            {
                "pair": k,
                "arm": arm,
                "aggregate": None if split is None else (split - start) / 1e6,
                "build": (end - start) / 1e6,
                "first": (finish - start) / 1e6,
            }
        )
print(json.dumps(report, indent=2))
