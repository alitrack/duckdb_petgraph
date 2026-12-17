"""Linux. Run with Python, duckdb 2.0.1 and networkx 3.7. See benchmarks/README.md."""

import hashlib
import json
import os
import resource
import subprocess
import sys
import time
from pathlib import Path

ARMS = ["list", "onager", "networkx", "cached"]
SIZES = [1000, 50000]


def check(rows, n):
    assert len(rows) == n and len(dict(rows)) == n
    for node, cost in rows:
        assert 0 <= node < n and cost == 3 * (node // 10) + 2 * (node % 10), (
            node,
            cost,
        )


def run(arm, n, library, directory):
    import duckdb

    con = duckdb.connect(
        config={"threads": 1, "allow_unsigned_extensions": arm in ("cached", "list")}
    )
    import networkx as nx

    if arm == "networkx":
        version = nx.__version__
    elif arm == "onager":
        con.execute("SET extension_directory = ?", [directory])
        con.execute("LOAD onager")
        version = con.execute("select onager_version()").fetchall()[0][0]
    else:
        con.execute("LOAD '{}'".format(library.replace("'", "''")))
        version = hashlib.sha256(Path(library).read_bytes()).hexdigest()
    con.execute(f"""CREATE TABLE e AS
      SELECT i::INTEGER a, (i+1)::INTEGER b, 2::DOUBLE w FROM range({n - 1}) t(i)
      UNION ALL SELECT i::INTEGER, (i+10)::INTEGER, 3::DOUBLE FROM range({n - 10}) t(i)""")
    assert con.execute("select count(*) from e").fetchall()[0][0] == 2 * n - 11

    def build():
        if arm == "networkx":
            graph = nx.DiGraph()
            graph.add_weighted_edges_from(con.execute("from e").fetchall())
            return graph
        if arm == "cached":
            con.execute(
                "SET VARIABLE lists = (SELECT {n:count(*)::INT,a:list(a),b:list(b),w:list(w)} FROM e)"
            )
            return con.execute("""FROM petgraph_build_graph_list('bench', getvariable('lists').n,
                getvariable('lists').a,getvariable('lists').b,getvariable('lists').w,1)""").fetchone()

    def query(graph):
        if arm == "networkx":
            return list(nx.single_source_dijkstra_path_length(graph, 0).items())
        sql = {
            "list": "select unnest(petgraph_dijkstra_list(list({src:a,dst:b,weight:w}),0),recursive:=true) from e",
            "onager": "from onager_pth_dijkstra((select a::BIGINT,b::BIGINT,w from e),source:=0,directed:=true)",
            "cached": "from petgraph_dijkstra('@bench',0)",
        }[arm]
        return con.execute(sql).fetchall()

    def timed(fn, *params):
        start = time.perf_counter_ns()
        value = fn(*params)
        return value, (time.perf_counter_ns() - start) / 1e6

    graph, build_ms = timed(build)
    if arm == "cached":
        assert graph == ("bench", n, 2 * n - 11, 1)
    samples = []
    for _ in range(6):
        rows, elapsed = timed(query, graph)
        samples.append(elapsed)
        check(rows, n)
        del rows
    return {
        "arm": arm,
        "nodes": n,
        "engine": version,
        "duckdb": duckdb.__version__,
        "build_ms": build_ms if graph is not None else 0,
        "first_ms": samples[0],
        "repeat_ms": samples[1:],
        "peak_kib": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss,
    }


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Assertions are required")
    lib, directory = sys.argv[1:3]
    if len(sys.argv) == 5:
        print(json.dumps(run(sys.argv[3], int(sys.argv[4]), lib, directory)))
    else:
        for n in SIZES:
            for i in range(len(ARMS)):
                for arm in ARMS[i:] + ARMS[:i]:
                    output = subprocess.check_output(
                        [sys.executable, __file__, lib, directory, arm, str(n)],
                        env=dict(
                            os.environ, RAYON_NUM_THREADS="1", OPENBLAS_NUM_THREADS="1"
                        ),
                        text=True,
                    )
                    record = json.loads(output)
                    assert (record["nodes"], record["arm"]) == (n, arm)
                    print(json.dumps(record), flush=True)
