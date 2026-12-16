"""Use simple directed graphs with strongly connected backbones for spectral checks."""

import math
import random
import statistics
import sys

import duckdb
import networkx as nx

if not __debug__:
    raise RuntimeError("Assertions required")
c = duckdb.connect(config={"allow_unsigned_extensions": True, "threads": 1})
c.load_extension(sys.argv[1])
rng = random.Random(1609)
deltas = []
count = 0
for seed in range(60):
    n = rng.randrange(4, 22)
    g = nx.DiGraph()
    g.add_edges_from((i, (i + 1) % n) for i in range(n))
    for _ in range(n * 2):
        a, b = rng.sample(range(n), 2)
        g.add_edge(a, b)
    edges = [(i, j, rng.randrange(1, 20)) for i, j in g.edges]
    graph = str(edges)
    u = nx.Graph()
    for i, j, w in edges:
        u.add_edge(i, j, weight=u.get_edge_data(i, j, {}).get("weight", 0) + w)

    def scores(name, args="", graph=graph, n=n, g=g):
        rows = c.execute(f"from petgraph_{name}('{graph}'{args})").fetchall()
        assert len(rows) == n and set(dict(rows)) == set(g)
        return dict(rows)

    def check(out, ref, g=g, seed=seed):
        for i in g:
            assert math.isclose(out[i], ref[i], abs_tol=1e-8), (seed, i, out[i], ref[i])

    check(
        scores("closeness_centrality"),
        {
            i: x / (n - 1)
            for i, x in nx.closeness_centrality(g.reverse(), wf_improved=False).items()
        },
    )
    # Use the simple projection for Brandes, since reciprocal arcs form parallel edges.
    bc = dict(
        c.execute(f"from petgraph_betweenness_centrality('{list(u.edges)}')").fetchall()
    )
    check(
        bc,
        {i: 2 * x for i, x in nx.betweenness_centrality(u, normalized=False).items()},
    )
    ev = nx.eigenvector_centrality(g, max_iter=3000, tol=1e-13)
    lo, hi = min(ev.values()), max(ev.values())
    check(
        scores("eigenvector_centrality", ",3000,1e-12"),
        {i: (v - lo) / (hi - lo) if hi - lo > 1e-10 else v for i, v in ev.items()},
    )
    count += n
    labels = scores("louvain")
    parts = [{i for i, v in labels.items() if v == k} for k in set(labels.values())]
    q = nx.community.modularity(u, parts)
    assert q >= -1e-10
    deltas.append(
        q - nx.community.modularity(u, nx.community.louvain_communities(u, seed=seed))
    )
print(
    duckdb.__version__,
    nx.__version__,
    len(deltas),
    count,
    "nodes per metric, Q differences",
    min(deltas),
    statistics.mean(deltas),
    max(deltas),
    [
        sum(f(d) for d in deltas)
        for f in (lambda d: d > 1e-10, lambda d: abs(d) <= 1e-10, lambda d: d < -1e-10)
    ],
)


# Use sparse directed graphs without a forced cycle so that component IDs may
# differ. Compare partitions, including isolated vertices represented by loops.
def partition(rows):
    groups = {}
    for node, label in rows:
        groups.setdefault(label, set()).add(node)
    return {frozenset(group) for group in groups.values()}


rng = random.Random(1609)
checked = 0
for seed in range(60):
    n = rng.randrange(3, 25)
    links = [(i, i, 1) for i in range(n)] + [
        (rng.randrange(n), rng.randrange(n), rng.randrange(1, 10)) for _ in range(n * 2)
    ]
    digraph = nx.DiGraph()
    for a, b, w in links:
        digraph.add_edge(
            a, b, weight=min(w, digraph.get_edge_data(a, b, {}).get("weight", w))
        )
    expected = {frozenset(group) for group in nx.strongly_connected_components(digraph)}
    plain = c.execute(f"from petgraph_scc('{links}')").fetchall()
    assert len(plain) == n and partition(plain) == expected
    if len(sys.argv) > 2 and sys.argv[2] == "--integer-only":
        checked += n
        continue
    ids = [f"节点-{seed}-000{i}" for i in range(n)]
    edges = [{"src": ids[a], "dst": ids[b], "weight": w} for a, b, w in links]
    assert c.execute(
        "select petgraph_cache_varchar(?, 'nx', 1)", [edges]
    ).fetchone() == (len(links),)
    typed = c.execute(
        "select unnest(petgraph_scc_varchar('@nx'),recursive:=true)"
    ).fetchall()
    assert len(typed) == n and partition(typed) == {
        frozenset(ids[i] for i in group) for group in expected
    }
    costs = nx.single_source_dijkstra_path_length(digraph, 0)
    rows = c.execute(
        "select unnest(petgraph_dijkstra_varchar('@nx',?),recursive:=true)", [ids[0]]
    ).fetchall()
    assert len(rows) == n and dict(rows) == {
        ids[i]: costs.get(i, math.inf) for i in range(n)
    }
    checked += n
print(
    "SCC partitions checked against NetworkX",
    checked,
    "nodes",
    sys.argv[2:] or ["including VARCHAR SCC and Dijkstra"],
)

# Each target is checked independently, including zero weights and disconnected nodes.
if not (len(sys.argv) > 2 and sys.argv[2] == "--integer-only"):
    rng = random.Random(1612)
    pairs = 0
    for case in range(60):
        n = rng.randrange(4, 23)
        keys = (
            list(range(n)) if case % 2 == 0 else rng.sample(range(-1000000, 1000000), n)
        )
        rng.shuffle(keys)
        links = [(v, v, 0) for v in keys]
        for _ in range(2 * n):
            a, b = rng.sample(keys, 2)
            links.extend([(a, b, rng.randrange(12)), (a, b, rng.randrange(12))])
        graph = nx.MultiDiGraph()
        graph.add_weighted_edges_from(links)
        start = keys[0]
        expected = nx.single_source_dijkstra_path_length(graph, start)
        c.execute(f"from petgraph_build_graph('nx12','{links}',1)").fetchall()
        rows = c.execute(f"from petgraph_dijkstra('@nx12',{start})").fetchall()
        assert rows == [(v, expected.get(v, math.inf)) for v in sorted(keys)]
        for v in keys:
            result = c.execute(
                f"from petgraph_distance('@nx12',{start},{v})"
            ).fetchall()
            assert result == [(expected.get(v, math.inf),)], (case, v, result)
            pairs += 1
    print(
        "NetworkX directed multigraph full and target distances passed", pairs, "pairs"
    )
    nodes = requests = 0
    for case in range(60):
        keys = rng.sample(range(-50000, 50000), rng.randrange(5, 24))
        links = [(v, v, 0) for v in keys]
        weights = [0, 1, 3, 5] if case % 2 == 0 else [0, 0.1, 0.3, 1, 1e16]
        for _ in range(2 * len(keys)):
            a, b = rng.sample(keys[:-1], 2)
            links.extend((a, b, rng.choice(weights)) for _ in range(2))
        graph = nx.MultiDiGraph()
        graph.add_weighted_edges_from(links)
        c.execute(f"from petgraph_build_graph('nx13','{links}',1)").fetchall()
        ref = dict(nx.all_pairs_dijkstra_path_length(graph))
        seeds = keys[:4] + keys[:1]
        actual = c.execute(
            f"from petgraph_multi_source_dijkstra('@nx13',{seeds}) order by node"
        ).fetchall()
        expected_rows = []
        for v in sorted(keys):
            d, owner = min(
                ((ref[u][v], u) for u in seeds if v in ref[u]), default=(math.inf, None)
            )
            expected_rows.append((v, owner, d))
        assert actual == expected_rows, (case, actual, expected_rows)
        nodes += len(keys)
        for origins, goals in [
            (keys, keys[:1] * len(keys)),
            (keys[:1] * len(keys), keys),
            (keys + keys, keys[::-1] * 2),
        ]:
            actual = c.execute(
                f"from petgraph_od_distances('@nx13',{origins},{goals}) order by request_id"
            ).fetchall()
            assert actual == [
                (i, u, v, ref[u].get(v, math.inf))
                for i, (u, v) in enumerate(zip(origins, goals), 1)
            ], case
            requests += len(actual)
    print("NetworkX nearest nodes and OD requests passed", nodes, requests)
    coverage_rows = outages = 0
    ranked_queries = ranked_rows = 0
    checked_nodes = checked_od = checked_radius = 0
    for case in range(60):
        directed = case % 2
        graph = nx.MultiDiGraph() if directed else nx.MultiGraph()
        n = rng.randrange(6, 20)
        suffix = "varchar" if case % 4 < 2 else "bigint"
        keys = (
            ["001", "1", "杭州站点" * 6, ""] + [str(i) for i in range(4, n)]
            if suffix == "varchar"
            else [-(2**63), 2**63 - 1] + [2**53 + i for i in range(n - 2)]
        )
        links = [(v, v, 0.0) for v in keys]
        for _ in range(2 * n):
            a, b = rng.sample(keys[:-1], 2)
            links.extend(
                (
                    a,
                    b,
                    rng.choice(
                        [0.0, 1.0, 2.0, 4.0] if case % 8 < 4 else [0.0, 0.1, 0.3, 2.0]
                    ),
                )
                for _ in range(2)
            )
        graph.add_weighted_edges_from(links)
        edges = [{"src": a, "dst": b, "weight": w} for a, b, w in links]
        c.execute(
            f"select petgraph_cache_{suffix}(?, 'typed14', {directed})", [edges]
        ).fetchall()
        ref = dict(nx.all_pairs_dijkstra_path_length(graph))
        sources = keys[2::-1]
        result_row = c.execute(
            f"select petgraph_multi_source_dijkstra_{suffix}('@typed14',?)", [sources]
        ).fetchone()
        assert result_row is not None
        got = result_row[0]
        assert len(got) == n and {z["node"] for z in got} == set(keys)
        for z in got:
            assert (z["distance"], z["nearest_source"]) == min(
                ((ref[u][z["node"]], u) for u in sources if z["node"] in ref[u]),
                default=(math.inf, None),
            ), (case, z)
        checked_nodes += n
        for k in [1, 2, 9]:
            for bound in [None, 0.0, 0.3, 4.0]:
                op = (
                    "k_nearest_sources" if bound is None else "k_nearest_sources_within"
                )
                extra = "" if bound is None else f",{bound}"
                result_row = c.execute(
                    f"select petgraph_{op}_{suffix}('@typed14',?,{k}{extra})",
                    [sources + sources[:1]],
                ).fetchone()
                assert result_row is not None
                got_rows = sorted(
                    (z["node"], z["rank"], z["source"], z["distance"])
                    for z in result_row[0]
                )
                truth = []
                for v in sorted(keys):
                    eligible = sorted(
                        (ref[u][v], u)
                        for u in sources
                        if v in ref[u] and (bound is None or ref[u][v] <= bound)
                    )
                    truth.extend(
                        (v, i, u, d) for i, (d, u) in enumerate(eligible[:k], 1)
                    )
                assert got_rows == truth, (case, k, bound, got_rows, truth)
                ranked_queries += 1
                ranked_rows += len(truth)
        for a, b in [(keys, keys[:1] * n), (keys[:1] * n, keys)]:
            result_row = c.execute(
                f"select petgraph_od_distances_{suffix}('@typed14',?,?)", [a, b]
            ).fetchone()
            assert result_row is not None
            got = result_row[0]
            assert got == [
                {
                    "request_id": i,
                    "origin": u,
                    "destination": v,
                    "distance": ref[u].get(v, math.inf),
                }
                for i, (u, v) in enumerate(zip(a, b), 1)
            ], case
            checked_od += len(got)
        for radius in [0.0, 0.3, 2.0, 10.0]:
            result_row = c.execute(
                f"select petgraph_within_distance_{suffix}('@typed14',?,?)",
                [keys[0], radius],
            ).fetchone()
            assert result_row is not None
            got = result_row[0]
            assert sorted((z["node"], z["distance"]) for z in got) == sorted(
                (v, d) for v, d in ref[keys[0]].items() if d <= radius
            )
            checked_radius += 1
            response = c.execute(
                f"select petgraph_service_coverage_{suffix}('@typed14',?,?),petgraph_service_failure_impact_{suffix}('@typed14',?,?)",
                [sources + sources[:1], radius, sources + sources[:1], radius],
            ).fetchone()
            assert response is not None
            coverage, impact = response
            assert len(coverage) == n and {z["node"] for z in coverage} == set(keys)
            assert len(impact) == len(sources) and {z["source"] for z in impact} == set(
                sources
            )
            assigned = {s: [] for s in sources}
            for z in coverage:
                v = z["node"]
                choices = sorted(
                    (ref[u][v], u)
                    for u in sources
                    if v in ref[u] and ref[u][v] <= radius
                )
                first, second = (choices + [(None, None)] * 2)[:2]
                assert z["coverage_count"] == len(choices)
                assert (z["nearest_distance"], z["nearest_source"]) == first
                assert (z["backup_distance"], z["backup_source"]) == second
                assert z["failure_penalty"] == (
                    choices[1][0] - choices[0][0] if len(choices) > 1 else None
                )
                if choices:
                    assigned[choices[0][1]].append((v, choices[0][0]))
                coverage_rows += 1
            for z in impact:
                failed = z["source"]
                after = nx.multi_source_dijkstra_path_length(
                    graph, set(sources) - {failed}, cutoff=radius
                )
                extra = [after[v] - d for v, d in assigned[failed] if v in after]
                assert z["assigned_count"] == len(assigned[failed])
                assert z["lost_count"] == len(assigned[failed]) - len(extra)
                assert z["reassigned_count"] == len(extra)
                assert z["longer_count"] == sum(d > 0 for d in extra)
                assert math.isclose(
                    z["total_extra_distance"], math.fsum(extra), rel_tol=1e-14
                )
                outages += 1
    print(
        "NetworkX typed nearest, trips, radius queries passed",
        checked_nodes,
        checked_od,
        checked_radius,
    )
    print("NetworkX ranked source queries and rows", ranked_queries, ranked_rows)
    print(
        "NetworkX service nodes and individual outages passed", coverage_rows, outages
    )
