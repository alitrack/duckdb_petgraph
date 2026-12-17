"""Verify both named layouts against an independent Floyd-Warshall oracle."""

import random
import sys
from pathlib import Path

import duckdb

if not __debug__:
    raise RuntimeError("assertions required")
c = duckdb.connect(config={"threads": 1, "allow_unsigned_extensions": True})
c.execute("load '{}'".format(str(Path(sys.argv[1]).resolve()).replace("'", "''")))


def fetch(sql, *params):
    return c.execute(sql, params).fetchall()


def reject(sql, fragment):
    try:
        fetch(sql)
    except duckdb.Error as exc:
        assert fragment in str(exc), exc
    else:
        raise AssertionError(sql)


rng = random.Random(1630)
ids = [
    ("", [-2147483648, -7, 0, 2, 11, 55, 2147483647]),
    ("_bigint", [-(2**63), 0, 1, 2**53, 2**53 + 1, 2**53 + 2, 2**63 - 1]),
    ("_varchar", ["", "001", "1", "alpha", "北京", "杭州超长业务编号测试", "🚗"]),
]
full = points = 0
for trial in range(24):
    directed = trial % 2
    edges = (
        [(u, u, 0.0) for u in range(7)]
        + [(1, 3, 8.0), (1, 3, 0.0)]
        + [
            (rng.randrange(6), rng.randrange(6), rng.randrange(20) / 4)
            for _ in range(14)
        ]
    )
    rng.shuffle(edges)
    d = [[float("inf")] * 7 for _ in range(7)]
    for u, v, w in edges:
        d[u][v] = min(d[u][v], w)
        if not directed:
            d[v][u] = d[u][v]
    for k in range(7):
        for i in range(7):
            for j in range(7):
                d[i][j] = min(d[i][j], d[i][k] + d[k][j])
    for suffix, keys in ids:
        payload = [{"src": keys[u], "dst": keys[v], "weight": w} for u, v, w in edges]
        for layout in ("", "_csr"):
            assert fetch(
                f"select petgraph_cache{layout}{suffix}(?,'oracle',?)",
                payload,
                directed,
            ) == [(len(edges),)]
            assert fetch("from petgraph_list_graphs()") == [
                ("oracle", 7, len(edges), directed)
            ]
            for i, src in enumerate(keys):
                sql = (
                    f"select unnest(petgraph_dijkstra{suffix}('@oracle',?),recursive:=true)"
                    if suffix
                    else "from petgraph_dijkstra('@oracle',?)"
                )
                assert fetch(sql, src) == sorted(zip(keys, d[i], strict=True)), (
                    trial,
                    i,
                    layout,
                    suffix,
                )
                full += 7
                if suffix:
                    values = fetch(
                        f"select petgraph_distance{suffix}('@oracle',?,dst) from unnest(?) t(dst)",
                        src,
                        keys,
                    )
                else:
                    values = [
                        fetch("from petgraph_distance('@oracle',?,?)", src, dst)[0]
                        for dst in keys
                    ]
                assert values == [(v,) for v in d[i]], (trial, src, values)
                points += len(values)
print(duckdb.__version__, "Floyd full rows, point distances", full, points)
reject("select petgraph_edges_varchar('@oracle')", "CSR supports only")
reject("select petgraph_distance_bigint('@oracle',0,1)", "type mismatch")
reject("select petgraph_distance_varchar('@oracle',NULL,'1')", "NULL")
reject("select petgraph_distance_varchar('@oracle','001','missing')", "not in graph")
fetch(
    "select petgraph_cache_csr_varchar([{src:'001',dst:'杭州',weight:0},{src:'杭州',dst:'1',weight:2}],'oracle',1)"
)
assert fetch(
    "select petgraph_distance_varchar('@oracle',if(i%2=0,'001','1'),'杭州') from range(5001)t(i) order by i"
) == [(0.0 if i % 2 == 0 else float("inf"),) for i in range(5001)]
fetch("from petgraph_drop_graph('oracle')")
assert fetch("from petgraph_cache_usage()") == [(0, 0, 0)]
base = (
    "select petgraph_cache_csr([{src:0,dst:1,weight:1},{src:1,dst:1,weight:0}],'x',1)"
)
fetch(base)
used = fetch("from petgraph_cache_usage()")[0][1]
fetch(base.replace("'x',1", "'x',0"))
assert fetch("from petgraph_cache_usage()")[0][1] == used + 12
fetch(base)
fetch("select petgraph_set_cache_limit(?)", used)
fetch(base)
reject(base.replace("'x',1", "'x',0"), "cache limit exceeded")
reject(base.replace("weight:1", "weight:-1"), "nonnegative")
reject(base.replace("weight:1", "weight:NULL"), "NULL")
reject("from petgraph_od_distances('@x',[0],[1])", "CSR supports only")
assert fetch("from petgraph_distance('@x',1,0)") == [(float("inf"),)]
assert fetch("from petgraph_cache_usage()") == [(1, used, used)]
fetch("select petgraph_set_cache_limit(0)")
fetch(
    "select petgraph_cache_csr([{src:0,dst:1,weight:1e308},{src:1,dst:2,weight:1e308}],'x',1)"
)
reject("from petgraph_distance('@x',0,2)", "overflow")
reject("from petgraph_dijkstra('@x',0)", "overflow")
assert fetch("from petgraph_distance('@x',0,1)") == [(1e308,)]
fetch("from petgraph_drop_graph('x')")
assert fetch("from petgraph_cache_usage()") == [(0, 0, 0)]
print(
    "5001 scalar rows, cache accounting, rollback, unsupported operations and overflow passed"
)
# Cross-layout replacement must keep the old typed graph on admission failure.
small = "select petgraph_cache_csr_varchar([{src:'001',dst:'杭州',weight:3}],'text',1)"
fetch(small)
used = fetch("from petgraph_cache_usage()")[0][1]
fetch("select petgraph_set_cache_limit(?)", used)
reject(small.replace("'杭州'", "repeat('x',4096)"), "cache limit exceeded")
assert fetch("select petgraph_distance_varchar('@text','001','杭州')") == [(3.0,)]
fetch("select petgraph_set_cache_limit(0)")
fetch(small.replace("cache_csr", "cache").replace("weight:3", "weight:5"))
assert fetch("select petgraph_distance_varchar('@text','001','杭州')") == [(5.0,)]
fetch("from petgraph_drop_graph('text')")
# Keep a running scan alive while another connection replaces and drops its name.
fetch(
    "select petgraph_cache_csr(list(struct_pack(src:=i::int,dst:=(i+1)::int,weight:=1.0)),'long',1) from range(10000)t(i)"
)
reader = c.cursor()
reader.execute("from petgraph_dijkstra('@long',0)")
head = reader.fetchmany(128)
fetch("select petgraph_cache([{src:0,dst:1,weight:9}],'long',1)")
assert fetch("from petgraph_distance('@long',0,1)") == [(9.0,)]
fetch("from petgraph_drop_graph('long')")
assert head + reader.fetchall() == [(i, float(i)) for i in range(10001)]
reader.close()
assert fetch("from petgraph_cache_usage()") == [(0, 0, 0)]
print("typed budget, cross-layout replacement and 10001 row scan passed")
# Non-contiguous SQL keys are never used as CSR array offsets.
fetch("select petgraph_cache_csr([{src:0,dst:2,weight:7}],'gap',0)")
assert fetch("from petgraph_dijkstra('@gap',2)") == [(0, 7.0), (2, 0.0)]
fetch("from petgraph_drop_graph('gap')")
for base in (-2147483648, -10, 2147483584):
    fetch(
        f"select petgraph_cache_csr(list(struct_pack(src:=({base}::bigint+i)::int,dst:=({base}::bigint+i-1)::int,weight:=1.) order by i desc),'dense',1) from range(1,64)t(i)"
    )
    assert fetch("from petgraph_dijkstra('@dense',?)", base + 63) == [
        (base + i, float(63 - i)) for i in range(64)
    ]
fetch("from petgraph_drop_graph('dense')")
print("sparse and compacted ID boundaries passed")
# Exercise span probing, a sparse final dictionary and early probe exit.
for low, high in [(-2000, -1001), (0, 1999), (-2147483648, 2147483647)]:
    assert fetch(
        f"""select petgraph_cache_csr(list(struct_pack(src:={high}::int,dst:=({low})::int,weight:=i::double)),'span',0) from range(5000)t(i)"""
    ) == [(5000,)]
    assert fetch("from petgraph_dijkstra('@span',?)", low) == [(low, 0.0), (high, 0.0)]
    assert fetch("from petgraph_drop_graph('span')")
fetch(
    """select petgraph_cache_csr(list(struct_pack(src:=(i%1000)::int,dst:=((i+1)%1000)::int,weight:=1.) order by i desc),'span',1) from range(5000)t(i)"""
)
assert fetch("from petgraph_dijkstra('@span',0)") == [
    (i, float(i)) for i in range(1000)
]
fetch("from petgraph_drop_graph('span')")
print("bounded and sparse span replay passed")
