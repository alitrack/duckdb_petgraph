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
