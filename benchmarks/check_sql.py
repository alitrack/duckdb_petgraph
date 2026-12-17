import concurrent.futures
import re
import sys
from pathlib import Path

import duckdb

if not __debug__:
    raise RuntimeError("Assertions are required")
con = duckdb.connect(config={"allow_unsigned_extensions": True, "threads": 4})
con.execute("LOAD '{}'".format(sys.argv[1].replace("'", "''")))
text = Path("test/sql/petgraph.test").read_text()
cases = re.findall(
    r"^(query \w+|statement ok|statement error)\n([^\n]+)\n(?:----\n((?:[^\n]+\n)*))?",
    text + "\n",
    re.MULTILINE,
)
assert len(cases) == len(re.findall("^(?:statement|query) ", text, re.MULTILINE))


def norm(x):
    try:
        return float(x)
    except ValueError:
        return x


for i, (tag, q, expected) in enumerate(cases):
    try:
        rows = con.execute(q).fetchall()
    except duckdb.Error as exc:
        if tag != "statement error" or expected.strip() not in str(exc):
            raise
        continue
    assert tag != "statement error", (i, q)
    if tag.startswith("query"):
        want = [[norm(v) for v in line.split("\t")] for line in expected.splitlines()]
        assert [list(r) for r in rows] == want, (i, q, rows[:4], want[:4])
print(duckdb.__version__, len(cases), "SQL pass", flush=True)
from threading import Barrier

barrier = Barrier(4)


def worker(i):
    c = con.cursor()
    barrier.wait(timeout=10)
    for j in range(25):
        w = i * 100 + j + 1
        c.execute(
            f"from petgraph_build_graph('g{i}', '[(1,2,{w}),(2,3,1)]',1)"
        ).fetchall()
        assert c.execute(
            f"from petgraph_dijkstra('@g{i}',1) order by node"
        ).fetchall() == [(1, 0), (2, w), (3, w + 1)]
        assert c.execute(f"from petgraph_drop_graph('g{i}')").fetchone() == (f"g{i}", 1)
    c.close()
    return 25


with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
    print(sum(pool.map(worker, range(4))), "concurrent lifecycles passed")
assert not con.execute("from petgraph_list_graphs()").fetchall()

# Vary group sizes and interleave empty inputs across multiple DuckDB chunks.
# Check per-group cardinality and node identities, including all triple fields.
for name in (
    "edges",
    "neighbors",
    "connected_components",
    "mst",
    "betweenness_centrality",
    "closeness_centrality",
    "eigenvector_centrality",
    "triangles",
    "clustering",
    "toposort",
    "is_cyclic",
):
    args = {"neighbors": ",1", "eigenvector_centrality": ",100,1e-6"}.get(name, "")
    expr = f"list_sort(petgraph_{name}_list(e{args}))"
    query = f"""WITH inputs AS (
        SELECT i, CASE i%4 WHEN 0 THEN NULL WHEN 1 THEN []
            WHEN 2 THEN [{{src:1,dst:i+2,weight:1}}]
            ELSE [{{src:1,dst:i+2,weight:1}},{{src:i+2,dst:i+3,weight:2}}] END e
        FROM (SELECT i::INTEGER i FROM range(5000) t(i)))
        SELECT i,{expr} FROM inputs ORDER BY i"""
    rows = con.execute(query).fetchall()
    assert len(rows) == 5000
    for i, results in rows:
        assert isinstance(results, list)
        if i % 4 < 2:
            assert results == [], (name, i, results)
            continue
        expected = {
            "edges": i % 4 - 1,
            "neighbors": 1,
            "mst": i % 4 - 1,
            "is_cyclic": 1,
        }.get(name, i % 4)
        assert len(results) == expected, (name, i, results)
        if name == "is_cyclic":
            assert results == [{"is_cyclic": 0}]
        elif name in ("edges", "mst"):
            assert {(v["src"], v["dst"], v["weight"]) for v in results} == (
                {(1, i + 2, 1)} if i % 4 == 2 else {(1, i + 2, 1), (i + 2, i + 3, 2)}
            )
        elif name == "neighbors":
            assert results == [{"neighbor": i + 2, "weight": 1}]
        else:
            assert {v["node"] for v in results} == (
                {1, i + 2} if i % 4 == 2 else {1, i + 2, i + 3}
            )
print("11 grouped functions x 5000 mixed lists passed")

for i in range(3):
    assert con.execute(
        "select petgraph_cache([{src:1,dst:2,weight:1}], 'repeat', 1)"
    ).fetchone() == (1,)
    assert con.execute("from petgraph_drop_graph('repeat')").fetchone() == ("repeat", 1)
assert con.execute(
    "select petgraph_cache(list({src:i::int,dst:(i+1)::int,weight:1}),'chain',1) from range(100000) t(i)"
).fetchone() == (100000,)
assert con.execute("from petgraph_is_cyclic('@chain')").fetchone() == (0,)
assert con.execute(
    "select count(*) from petgraph_eigenvector_centrality('@chain',2,1e-9)"
).fetchone() == (100001,)
assert con.execute(
    "select sum(petgraph_cache([{src:i::int,dst:(i+1)::int,weight:1}], 'batch_'||i, 0)) from range(3000) t(i)"
).fetchone() == (3000,)
assert con.execute(
    "select count(*) from petgraph_list_graphs() where starts_with(name,'batch_') and directed=0 and nodes=2 and edges=1"
).fetchone() == (3000,)
assert con.execute("from petgraph_edges('@batch_2048')").fetchall() == [(2048, 2049, 1)]
for closed in (0, 1):
    result = con.execute(f"""
        SELECT petgraph_cache(list({{src:i::INT, dst:(i+1)::INT, weight:1}} ORDER BY i)
            || CASE WHEN {closed}=1 THEN [{{src:200000,dst:0,weight:1}}] ELSE [] END,
            'deep', 1) FROM range(200000) t(i)
    """).fetchone()
    assert result == (200000 + closed,)
    assert con.execute("from petgraph_is_cyclic('@deep')").fetchone() == (closed,)
counts = con.execute("""
    SELECT i, petgraph_cache(list_transform(range(i%7+1), lambda j:
        {src:j::INT,dst:(j+1)::INT,weight:1}), 'vary_'||i, 1)
    FROM range(5001) t(i) ORDER BY i
""").fetchall()
assert counts == [(i, i % 7 + 1) for i in range(5001)]
print("cache reuse, open and closed chains, and variable-size registration passed")

# Verify exact identities in Python. Converting expected IDs to floats loses adjacent BIGINTs.
for suffix, left, right in [
    ("bigint", "9007199254740993::BIGINT+i*2", "9007199254740994::BIGINT+i*2"),
    ("varchar", "'企业客户编号-000'||i", "'企业客户编号-00'||i"),
]:
    samples = con.execute(f"""
        WITH ids AS (SELECT i, {left} a, {right} b FROM range(5001) t(i)),
        inputs AS (SELECT i,a,b,CASE i%5 WHEN 0 THEN NULL WHEN 1 THEN [] ELSE
            [{{src:a,dst:b,weight:7}},{{src:a,dst:b,weight:2}},{{src:b,dst:b,weight:1}}] END e FROM ids)
        SELECT i,a,b,petgraph_encode_{suffix}(e),petgraph_dijkstra_{suffix}_list(e,a),
            petgraph_pagerank_{suffix}_list(e,0.85,10) FROM inputs ORDER BY i
    """).fetchall()
    assert len(samples) == 5001
    for i, a, b, encoded, dist, rank in samples:
        if i % 5 < 2:
            assert encoded == {"nodes": [], "edges": []} and dist == rank == []
            continue
        nodes = encoded["nodes"]
        assert nodes == sorted([a, b])
        assert [
            (nodes[e["src"] - 1], nodes[e["dst"] - 1], e["weight"])
            for e in encoded["edges"]
        ] == [(a, b, 7), (a, b, 2), (b, b, 1)]
        assert len(dist) == 2 and {x["node"]: x["distance"] for x in dist} == {
            a: 0,
            b: 2,
        }
        assert len(rank) == 2 and [x["node"] for x in rank] == [b, a]
        assert abs(rank[0]["score"] - 0.925) < 1e-12
    print(suffix, len(samples), "typed rows passed")
for suffix, ids in [
    ("bigint", [-(2**63), 2**63 - 1]),
    ("varchar", ["", "001", "1", "杭州", "A\0B", "é", "é"]),
]:
    row = con.execute(
        f"select petgraph_encode_{suffix}(list_transform(?::{suffix}[],lambda x: {{src:x,dst:x,weight:1}}))",
        [ids],
    ).fetchone()
    assert row is not None
    graph = row[0]
    assert graph["nodes"] == sorted(ids)
    assert [graph["nodes"][e["src"] - 1] for e in graph["edges"]] == ids

examples = con.execute("from petgraph_help() order by function_name").fetchall()
for name, _, _, columns, _, sql in examples:
    result = con.execute(sql)
    actual = [col[0] for col in result.description]
    result.fetchall()
    assert actual == columns.split(", "), (name, actual, columns)
print(len(examples), "help examples and output columns passed")

# A replacement switches node IDs and weights together, even across connections.
versions = [("企业一-00000000000001", "001", 3), ("公司二-00000000000002", "1", 7)]


def publish(c, version):
    a, b, w = version
    assert c.execute(
        "select petgraph_cache_varchar([{src:?,dst:?,weight:?}], 'changing', 1)",
        [a, b, w],
    ).fetchone() == (1,)


publish(con, versions[0])
start_together = Barrier(4)


def race(worker_id):
    c = con.cursor()
    try:
        start_together.wait(timeout=15)
        for j in range(100):
            if worker_id == 0:
                publish(c, versions[j % 2])
            else:
                rows = c.execute(
                    "select unnest(petgraph_edges_varchar('@changing'),recursive:=true)"
                ).fetchall()
                assert len(rows) == 1 and rows[0] in versions, rows
    finally:
        c.close()


with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
    list(pool.map(race, range(4)))
assert con.execute("from petgraph_drop_graph('changing')").fetchone() == ("changing", 1)
print("100 same-name replacements and 300 snapshot reads passed")

for suffix, ids in [
    ("bigint", [-(2**63), 2**63 - 1]),
    ("varchar", ["", "001", "1", "杭州", "A\0B", "é", "é"]),
]:
    assert con.execute(
        f"select petgraph_cache_{suffix}(list_transform(?::{suffix}[],lambda x: {{src:x,dst:x,weight:1}}), 'roundtrip',1)",
        [ids],
    ).fetchone() == (len(ids),)
    edges = con.execute(
        f"select unnest(petgraph_edges_{suffix}('@roundtrip'),recursive:=true)"
    ).fetchall()
    assert edges == [(key, key, 1) for key in ids]
    for key in ids:
        distances = con.execute(
            f"select unnest(petgraph_dijkstra_{suffix}('@roundtrip',?::{suffix}),recursive:=true)",
            [key],
        ).fetchall()
        assert dict(distances) == {v: 0 if key == v else float("inf") for v in ids}
    assert con.execute("from petgraph_drop_graph('roundtrip')").fetchone() == (
        "roundtrip",
        1,
    )

assert con.execute(
    """select sum(petgraph_cache_bigint([{src:i,dst:i+1,weight:i+1}], 'wide_'||i, 1)) from range(5001) t(i)"""
).fetchone() == (5001,)
results = con.execute(
    """select i,petgraph_dijkstra_bigint('@wide_'||i,i) from range(5001) t(i) order by i"""
).fetchall()
assert len(results) == 5001
for i, pairs in results:
    assert pairs == [{"node": i, "distance": 0}, {"node": i + 1, "distance": i + 1}]
print("typed cache ID roundtrip and 5001 named graphs passed")


def usage():
    current = con.execute("from petgraph_cache_usage()").fetchone()
    totals = con.execute(
        "select count(*),coalesce(sum(estimated_bytes),0) from petgraph_cache_stats()"
    ).fetchone()
    assert current is not None and current[:2] == totals
    return current


baseline = usage()
assert baseline[2] == 0
prefix = "限额-长名称_%" + ("业" * 80)
small = "select petgraph_cache_bigint([{src:1::BIGINT,dst:2::BIGINT,weight:4}], ?, 1)"
assert con.execute(small, [prefix + "0"]).fetchone() == (1,)
assert con.execute(
    "select name,id_type from petgraph_cache_stats() where starts_with(name,?)",
    [prefix],
).fetchall() == [(prefix + "0", "BIGINT")]
cap = usage()[1]
assert con.execute("select petgraph_set_cache_limit(?)", [cap]).fetchone() == (0,)
assert con.execute(small, [prefix + "0"]).fetchone() == (1,)
for sql, params, reason in [
    (
        "select petgraph_cache_varchar([{src:repeat('x',10000),dst:'y',weight:1}],?,1)",
        [prefix + "0"],
        "cache limit exceeded",
    ),
    ("from petgraph_build_graph('another','[(1,2)]',1)", [], "cache limit exceeded"),
    ("select petgraph_set_cache_limit(?)", [cap - 1], "below current"),
    ("select petgraph_set_cache_limit(-1)", [], "nonnegative"),
    ("select petgraph_drop_prefix(NULL)", [], "NULL cache"),
]:
    try:
        con.execute(sql, params).fetchall()
    except duckdb.Error as err:
        assert reason in str(err), err
    else:
        raise AssertionError(sql)
    assert usage() == (baseline[0] + 1, cap, cap)
assert con.execute(
    "select unnest(petgraph_edges_bigint(?),recursive:=true)", ["@" + prefix + "0"]
).fetchall() == [(1, 2, 4)]
assert con.execute("select petgraph_drop_prefix(?)", [prefix]).fetchone() == (1,)
barrier9 = Barrier(8)


def compete(i):
    db = con.cursor()
    try:
        barrier9.wait(timeout=15)
        return db.execute(small, [prefix + str(i)]).fetchone() == (1,)
    except duckdb.Error as err:
        assert "cache limit exceeded" in str(err), err
        return False
    finally:
        db.close()


with concurrent.futures.ThreadPoolExecutor(max_workers=8) as executor:
    assert sum(executor.map(compete, range(8))) == 1
assert usage() == (baseline[0] + 1, cap, cap)
assert con.execute("select petgraph_drop_prefix(?)", [prefix]).fetchone() == (1,)
assert con.execute("select petgraph_set_cache_limit(0)").fetchone() == (cap,)
assert usage() == baseline
assert con.execute("select petgraph_drop_prefix('wide_')").fetchone() == (5001,)
assert usage()[0] == baseline[0] - 5001
print(
    "cache budget, replacement rollback, long names, 8 competing writers and 5001 drops passed"
)


def scalar10(sql, *args):
    row = con.execute(sql, list(args)).fetchone()
    assert row is not None
    return row[0]


def reject10(sql, expected, *args):
    try:
        scalar10(sql, *args)
    except duckdb.Error as err:
        assert expected in str(err), err
    else:
        raise AssertionError(sql)


assert scalar10("select count(*) from petgraph_pending_graphs()") == 0
assert scalar10("select petgraph_cache([{src:1,dst:2,weight:5}],'atomic',1)") == 1
before = usage()
assert scalar10("select petgraph_set_cache_limit(?)", before[1]) == 0
handle = scalar10("select petgraph_begin_graph('atomic',1,10000)")
assert (
    scalar10(
        "select sum(petgraph_append_edge(?,i::int,(i+1)::int,1)) from range(10000) t(i)",
        handle,
    )
    == 10000
)
reject10("select petgraph_finish_graph(?)", "cache limit exceeded", handle)
assert scalar10("select petgraph_set_cache_limit(0)") == before[1]
assert usage() == before
for val, reason in [("1", "exceeds expected"), ("'NaN'::DOUBLE", "finite")]:
    handle = scalar10("select petgraph_begin_graph('atomic',1,1)")
    if val == "1":
        assert scalar10("select petgraph_append_edge(?,1,2,1)", handle) == 1
    reject10(f"select petgraph_append_edge(?,1,2,{val})", reason, handle)
    reject10("select petgraph_finish_graph(?)", "failed build", handle)
    assert scalar10("select weight from petgraph_edges('@atomic')") == 5

handle = scalar10("select petgraph_begin_graph('atomic',1,40000)")
barrier10 = Barrier(4)


def add_chunk(index):
    db = con.cursor()
    try:
        barrier10.wait(timeout=15)
        return db.execute(
            "select sum(petgraph_append_edge(?,i::int,(i+1)::int,1)) from range(?,?) t(i)",
            [handle, index * 10000, (index + 1) * 10000],
        ).fetchone()
    finally:
        db.close()


with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
    assert list(pool.map(add_chunk, range(4))) == [(10000,)] * 4
assert scalar10("select weight from petgraph_edges('@atomic')") == 5
assert scalar10("select petgraph_finish_graph(?)", handle) == 40000
assert (
    scalar10("select count(*) from petgraph_dijkstra('@atomic',0) where node=distance")
    == 40001
)
assert scalar10("select petgraph_drop_prefix('atomic')") == 1

# Preserve loops and parallel edges, including the old inline build path.
handle = scalar10("select petgraph_begin_graph('multi_stage',0,4)")
assert (
    scalar10(
        "select sum(petgraph_append_edge(?,a,b,w)) from (values (1,1,4),(1,2,5),(1,2,7),(2,1,8)) e(a,b,w)",
        handle,
    )
    == 4
)
assert scalar10("select petgraph_finish_graph(?)", handle) == 4
con.execute(
    "from petgraph_build_graph('multi_old','[(1,1,4),(1,2,5),(1,2,7),(2,1,8)]',0)"
).fetchall()
for key in ["multi_old", "multi_stage"]:
    assert sorted(con.execute(f"from petgraph_edges('@{key}')").fetchall()) == [
        (1, 1, 4),
        (1, 2, 5),
        (1, 2, 7),
        (2, 1, 8),
    ]
assert scalar10("select petgraph_drop_prefix('multi_')") == 2
handles = con.execute(
    "select petgraph_begin_graph('pending-长名称-'||i,1,1) from range(4097) t(i)"
).fetchall()
pending = con.execute("select handle from petgraph_pending_graphs()").fetchall()
assert sorted(handles) == sorted(pending) and len(set(pending)) == 4097
assert (
    scalar10("select sum(petgraph_abort_graph(handle)) from petgraph_pending_graphs()")
    == 4097
)
assert scalar10("select count(*) from petgraph_pending_graphs()") == 0
print(
    "staged admission, retry failure, 4 writers, undirected multigraph and 4097 pending handles passed"
)

# Exercise all three output orders across multiple chunks including gaps.
for mode in ("sorted", "slots", "sparse"):
    order12 = {
        "sorted": "i",
        "slots": "(i//2)*4+(1-i%2)",
        "sparse": "(i*10007)%999983",
    }[mode]
    assert (
        scalar10(f"""select petgraph_cache(list({{src:k,dst:k,weight:0}} order by i),'order12',1)
        from (select i,({order12})::int k from range(8194) t(i))""")
        == 8194
    )
    result12 = con.execute(
        "from petgraph_dijkstra('@order12',1)"
        if mode != "sparse"
        else "from petgraph_dijkstra('@order12',0)"
    ).fetchall()
    expected12 = con.execute(
        f"select ({order12})::int k from range(8194) t(i) order by k"
    ).fetchall()
    start12 = 0 if mode == "sparse" else 1
    assert result12 == [(k, 0 if k == start12 else float("inf")) for (k,) in expected12]
print("ordered, gapped and sparse Dijkstra scans passed across chunks")
con.execute(
    "select petgraph_cache(list({src:i::int,dst:i::int,weight:1} order by i),'route_chunks',1) from range(5001)t(i)"
).fetchall()
seeds = list(range(1, 5001, 3))
assert con.execute(
    f"from petgraph_multi_source_dijkstra('@route_chunks',{seeds}) order by node"
).fetchall() == [
    (i, i, 0.0) if i % 3 == 1 else (i, None, float("inf")) for i in range(5001)
]
origins = list(range(5001))
assert con.execute(
    f"from petgraph_od_distances('@route_chunks',{origins},{[0] * 5001}) order by request_id"
).fetchall() == [(i + 1, i, 0, float("inf") if i else 0.0) for i in origins]
print("5001 nearest-source validity bits and OD rows passed")
con.execute(
    "select petgraph_cache_varchar([{src:'001',dst:'杭州长字符串节点',weight:2},{src:'1',dst:'1',weight:0}],'batch14',0)"
)
rows = con.execute("""select i,petgraph_multi_source_dijkstra_varchar('@batch14',[s]),
 petgraph_od_distances_varchar('@batch14',if(i%2=0,[s,s],[]),if(i%2=0,[s,'杭州长字符串节点'],[])),
 petgraph_within_distance_varchar('@batch14',s,2)
 from (select i,if(i%3=0,'1','001') s from range(5001)t(i)) order by i""").fetchall()
assert len(rows) == 5001
for i, nearest, od, within in rows:
    seed = "1" if i % 3 == 0 else "001"
    reachable = {"1"} if seed == "1" else {"001", "杭州长字符串节点"}
    assert {x["node"] for x in within} == reachable
    assert len(nearest) == 3 and all(
        x["nearest_source"] == (seed if x["node"] in reachable else None)
        for x in nearest
    )
    assert [x["request_id"] for x in od] == ([] if i % 2 else [1, 2])
    if od:
        assert od[1]["destination"] == "杭州长字符串节点" and od[1]["distance"] == (
            2 if seed == "001" else float("inf")
        )
print("5001 mixed typed route rows passed")
rows = con.execute(
    """select i,petgraph_k_nearest_sources_within_varchar('@batch14',['001','杭州长字符串节点','001'],if(i%2=0,1,2),if(i%3=0,0,2)) from range(5001)t(i) order by i"""
).fetchall()
assert len(rows) == 5001
for i, group in rows:
    assert len(group) == (4 if i % 2 and i % 3 else 2)
    for z in group:
        assert (z["node"] == z["source"] and z["distance"] == 0 and z["rank"] == 1) or (
            z["node"] != z["source"] and z["distance"] == 2 and z["rank"] == 2
        )
print("5001 mixed K and radius rows passed")
coverage = con.execute(
    f"from petgraph_service_coverage('@route_chunks',{seeds},0) order by node"
).fetchall()
assert coverage == [
    (i, i, 0.0, None, None, 1, None)
    if i % 3 == 1
    else (i, None, None, None, None, 0, None)
    for i in range(5001)
]
rows = con.execute("""select i,petgraph_service_coverage_varchar('@batch14',s,2),petgraph_service_failure_impact_varchar('@batch14',s,2)
from (select i,case i%3 when 0 then ['1'] when 1 then ['001'] else ['001','杭州长字符串节点'] end s from range(5001)t(i)) order by i""").fetchall()
assert len(rows) == 5001
for i, coverage_group, impact_group in rows:
    assert len(coverage_group) == 3
    for z in coverage_group:
        count = int(z["node"] == "1") if i % 3 == 0 else (i % 3) * int(z["node"] != "1")
        assert z["coverage_count"] == count
        assert (z["nearest_source"] is None) == (count == 0)
        assert (z["nearest_distance"] is None) == (count == 0)
        assert (z["backup_source"] is None) == (count < 2)
        assert (z["backup_distance"] is None) == (count < 2)
        assert z["failure_penalty"] == (2 if count == 2 else None)
    assert sum(z["lost_count"] for z in impact_group) == [1, 2, 0][i % 3]
print("5001 integer service nodes and 5001 mixed typed service rows passed")
plans = con.execute(
    """select i,petgraph_max_coverage_weighted_varchar('@batch14',[],['001','1'],(i%3)::int,0,['001','1'],[1,2]) from range(5001)t(i) order by i"""
).fetchall()
assert len(plans) == 5001
for i, plan in plans:
    assert [p["site"] for p in plan] == ["1", "001"][: i % 3]
    assert [p["covered_weight"] for p in plan] == [2.0, 3.0][: i % 3]
print("5001 mixed empty and nonempty location plans passed")
medians = con.execute(
    """select i,petgraph_p_median_weighted_varchar('@batch14',[],['001','杭州长字符串节点'],(1+i%2)::int,['001','杭州长字符串节点'],[1,2]) from range(5001)t(i) order by i"""
).fetchall()
assert len(medians) == 5001
for i, plan in medians:
    assert [row["site"] for row in plan] == (
        ["001", "杭州长字符串节点"] if i % 2 else ["杭州长字符串节点"]
    )
    assert all(row["total_cost"] == (0 if i % 2 else 2) for row in plan)
print("5001 mixed median plans passed")
exact = con.execute(
    """select i,petgraph_p_center_weighted_exact_varchar('@batch14',[],['001','杭州长字符串节点'],(1+i%2)::int,['001','杭州长字符串节点'],[1,2]) from range(5001)t(i) order by i"""
).fetchall()
assert len(exact) == 5001
for i, plan in exact:
    assert [row["site"] for row in plan] == (
        ["001", "杭州长字符串节点"] if i % 2 else ["杭州长字符串节点"]
    )
    assert all(
        row["max_cost"] == (0 if i % 2 else 2)
        and row["combinations_checked"] == (1 if i % 2 else 2)
        for row in plan
    )
print("5001 mixed exact center plans passed")
allocations = con.execute(
    """select i,petgraph_min_cost_assignment_within_varchar('@batch14',['杭州长字符串节点'],[i%3],['001'],[2],2) from range(5001)t(i) order by i"""
).fetchall()
assert len(allocations) == 5001
for i, rows in allocations:
    assert sum(r["assigned"] for r in rows) == i % 3
    assert sum(r["unmet"] for r in rows) == 2 - i % 3
    for z in rows:
        assert z["demand"] == "001"
        if z["unmet"]:
            assert (
                z["site"] is None and z["unit_cost"] is None and z["total_cost"] is None
            )
        else:
            assert (z["site"], z["unit_cost"], z["total_cost"]) == (
                "杭州长字符串节点",
                2,
                2 * (i % 3),
            )
print("5001 mixed assignment lists passed")
rows = con.execute(
    """from petgraph_min_cost_assignment_within('@route_chunks',[1],[3],range(5001)::int[],repeat([1],5001),0) order by demand"""
).fetchall()
assert rows == [
    (i, 1, 1, 0, 0.0, 0.0) if i == 1 else (i, None, 0, 1, None, None)
    for i in range(5001)
]
print("5001 integer assignment rows passed")
plans = con.execute(
    """select i,petgraph_capacitated_p_median_within_exact_varchar('@batch14',[],[],['杭州长字符串节点','1'],[2,1],1,['001'],[3],(i%3)::double) from range(5001)t(i) order by i"""
).fetchall()
assert len(plans) == 5001
for i, rows in plans:
    assert len(rows) == 2
    (selected,) = [z for z in rows if z["is_new"]]
    (shortage,) = [z for z in rows if not z["is_new"]]
    assert (
        shortage["site"] is None
        and shortage["demand"] == "001"
        and shortage["unmet"] == (1 if i % 3 == 2 else 3)
    )
    assert all(z["combinations_checked"] == 2 for z in rows)
    if i % 3 == 2:
        assert (
            selected["site"],
            selected["demand"],
            selected["assigned"],
            selected["total_cost"],
        ) == ("杭州长字符串节点", "001", 2, 4)
    else:
        assert (
            selected["site"] == "1"
            and selected["demand"] is None
            and selected["total_cost"] is None
        )
print("5001 mixed capacitated plans passed")
outages = con.execute(
    """select i,petgraph_capacitated_failure_impact_within_varchar('@batch14',case when i%3=0 then [] else ['001','1'] end,case when i%3=0 then [] else [1,0] end,['杭州长字符串节点'],[2],(i%3)::double) from range(5001)t(i) order by i"""
).fetchall()
assert len(outages) == 5001
for i, rows in outages:
    if i % 3 == 0:
        assert rows == []
    else:
        assert [x["site"] for x in rows] == ["001", "1"]
        assert [x["added_unmet"] for x in rows] == [int(i % 3 == 2), 0]
        assert rows[0]["unreachable_unmet"] == 2 and rows[1]["capacity_unmet"] == int(
            i % 3 == 2
        )
print("5001 mixed typed outages passed")

plans = con.execute(
    """select i,petgraph_robust_p_median_within_exact_varchar('@batch14',['001'],[2],['1','杭州长字符串节点'],[2,2],1,['001'],[2],(i%3)::double) from range(5001)t(i) order by i"""
).fetchall()
assert len(plans) == 5001
for i, rows in plans:
    spare = "杭州长字符串节点" if i % 3 == 2 else "1"
    level = 2 if i % 3 == 2 else 0
    assert len(rows) == 2
    assert [(x["site"], x["demand"], x["assigned"]) for x in rows] == [
        ("001", "001", 2),
        (spare, None, 0),
    ]
    assert all(
        (x["worst_site"], x["worst_served"], x["worst_unmet"])
        == ("001", level, 2 - level)
        for x in rows
    )
print("5001 mixed robust plans passed")

plans = con.execute(
    """select i,petgraph_capacitated_p_median_within_varchar('@batch14',[],[],['杭州长字符串节点','1'],[2,1],1,['001'],[3],(i%3)::double) from range(5001)t(i) order by i"""
).fetchall()
assert len(plans) == 5001
for i, rows in plans:
    (chosen,) = [x for x in rows if x["is_new"]]
    (gap,) = [x for x in rows if not x["is_new"]]
    assert all((x["plans_evaluated"], x["swaps"]) == (2, 0) for x in rows)
    assert gap["unmet"] == (1 if i % 3 == 2 else 3) and gap["site"] is None
    assert (chosen["site"], chosen["demand"]) == (
        ("杭州长字符串节点", "001") if i % 3 == 2 else ("1", None)
    )
print("5001 mixed local capacitated plans passed")

plans = con.execute(
    """select i,petgraph_robust_p_median_within_varchar('@batch14',['001'],[2],['1','杭州长字符串节点'],[2,2],1,['001'],[2],(i%3)::double) from range(5001)t(i) order by i"""
).fetchall()
assert len(plans) == 5001
for i, rows in plans:
    spare = "杭州长字符串节点" if i % 3 == 2 else "1"
    level = 2 if i % 3 == 2 else 0
    assert len(rows) == 2
    assert [(x["site"], x["demand"], x["assigned"]) for x in rows] == [
        ("001", "001", 2),
        (spare, None, 0),
    ]
    assert all(
        (x["worst_site"], x["worst_served"], x["worst_unmet"])
        == ("001", level, 2 - level)
        for x in rows
    )
    assert all(
        (x["plans_evaluated"], x["swaps"], x["plans_pruned"], x["outages_evaluated"])
        == (2, 0, 0, 4)
        for x in rows
    )
print("5001 mixed local N-1 plans passed")

plans = con.execute(
    """select i,petgraph_robust_p_median_within_2swap_varchar('@batch14',['001'],[2],['1','杭州长字符串节点'],[2,2],1,['001'],[2],(i%3)::double) from range(5001)t(i) order by i"""
).fetchall()
assert len(plans) == 5001
for i, rows in plans:
    assert all(x["double_swaps"] == 0 for x in rows)
    spare = "杭州长字符串节点" if i % 3 == 2 else "1"
    level = 2 if i % 3 == 2 else 0
    assert len(rows) == 2
    assert [(x["site"], x["demand"], x["assigned"]) for x in rows] == [
        ("001", "001", 2),
        (spare, None, 0),
    ]
    assert all(
        (x["worst_site"], x["worst_served"], x["worst_unmet"])
        == ("001", level, 2 - level)
        for x in rows
    )
    assert all(
        (x["plans_evaluated"], x["swaps"], x["plans_pruned"], x["outages_evaluated"])
        == (2, 0, 0, 4)
        for x in rows
    )
print("5001 mixed two-swap N-1 plans passed")

plans = con.execute(
    """select i,petgraph_robust_p_median_within_multistart_varchar('@batch14',['001'],[2],['1','杭州长字符串节点'],[2,2],1,['001'],[2],(i%3)::double) from range(5001)t(i) order by i"""
).fetchall()
assert len(plans) == 5001
for i, rows in plans:
    assert all(
        (x["double_swaps"], x["starts"], x["cache_hits"]) == (0, 1, 0) for x in rows
    )
    spare = "杭州长字符串节点" if i % 3 == 2 else "1"
    level = 2 if i % 3 == 2 else 0
    assert len(rows) == 2
    assert [(x["site"], x["demand"], x["assigned"]) for x in rows] == [
        ("001", "001", 2),
        (spare, None, 0),
    ]
    assert all(
        (x["worst_site"], x["worst_served"], x["worst_unmet"])
        == ("001", level, 2 - level)
        for x in rows
    )
    assert all(
        (x["plans_evaluated"], x["swaps"], x["plans_pruned"], x["outages_evaluated"])
        == (2, 0, 0, 4)
        for x in rows
    )
print("5001 mixed multistart N-1 plans passed")

plans = con.execute(
    """select i,petgraph_robust_p_median_within_diverse_varchar('@batch14',['001'],[2],['1','杭州长字符串节点'],[2,2],1,['001'],[2],(i%3)::double) from range(5001)t(i) order by i"""
).fetchall()
assert len(plans) == 5001
for i, rows in plans:
    assert all(
        (x["double_swaps"], x["starts"], x["cache_hits"]) == (0, 1, 0) for x in rows
    )
    spare = "杭州长字符串节点" if i % 3 == 2 else "1"
    level = 2 if i % 3 == 2 else 0
    assert len(rows) == 2
    assert [(x["site"], x["demand"], x["assigned"]) for x in rows] == [
        ("001", "001", 2),
        (spare, None, 0),
    ]
    assert all(
        (x["worst_site"], x["worst_served"], x["worst_unmet"])
        == ("001", level, 2 - level)
        for x in rows
    )
    assert all(
        (x["plans_evaluated"], x["swaps"], x["plans_pruned"], x["outages_evaluated"])
        == (2, 0, 0, 4)
        for x in rows
    )
print("5001 mixed diverse N-1 plans passed")
