"""Check each greedy step and enumerate feasible subsets on small graphs."""

import itertools
import random
import sys

import duckdb
import networkx as nx

if not __debug__:
    raise RuntimeError("assertions required")
c = duckdb.connect(config={"allow_unsigned_extensions": True})
c.execute("LOAD '{}'".format(sys.argv[1].replace("'", "''")))
rng = random.Random(1617)
checks = gap = 0
for trial in range(300):
    directed = trial % 2
    nodes = list(range(9))
    edges = [(v, v, 0.0) for v in nodes] + [
        (rng.randrange(9), rng.randrange(9), rng.choice([0.0, 0.25, 1.0, 2.0]))
        for _ in range(16)
    ]
    g = nx.MultiDiGraph() if directed else nx.MultiGraph()
    g.add_weighted_edges_from(edges)
    radius = rng.choice([0.0, 0.25, 1.0, 2.0])
    reach = {
        u: set(nx.single_source_dijkstra_path_length(g, u, cutoff=radius))
        for u in nodes
    }
    existing = [8, 8] if trial % 3 == 0 else []
    candidates = [5, 3, 0, 4, 1, 2, 3] + existing
    k = 2 + trial % 2
    demand = [rng.randrange(8) / 2 for _ in nodes]
    for suffix, keys in [
        ("", nodes),
        ("_bigint", [9007199254740993 + i for i in nodes]),
        ("_varchar", ["001", "1", "杭州长字符串节点", "a", "b", "c", "d", "e", "f"]),
    ]:
        data = [{"src": keys[u], "dst": keys[v], "weight": w} for u, v, w in edges]
        c.execute(f"select petgraph_cache{suffix}(?,'loc',{directed})", [data])
        for weighted in (False, True):
            weights = demand if weighted else [1] * len(nodes)

            def score(group, weights=weights):
                return sum(weights[i] for i in group)

            def union(group, reach=reach):
                return set().union(*(reach[i] for i in group))

            base = union(existing)
            choices = set(candidates) - set(existing)
            optimum = max(
                score(base | union(p)) for p in itertools.combinations(choices, k)
            )
            covered = base.copy()
            expected = []
            for step in range(1, k + 1):
                best = min(choices, key=lambda u: (-score(reach[u] - covered), keys[u]))
                add = reach[best] - covered
                if not score(add):
                    break
                choices.remove(best)
                covered.update(add)
                expected.append(
                    (
                        step,
                        keys[best],
                        sum(weights[i] > 0 for i in add),
                        score(add),
                        sum(weights[i] > 0 for i in covered),
                        score(covered),
                    )
                )
            op = "petgraph_max_coverage" + ("_weighted" if weighted else "") + suffix
            params = [
                [keys[i] for i in existing],
                [keys[i] for i in candidates],
                k,
                radius,
            ] + ([keys, weights] if weighted else [])
            call = f"{op}('@loc'," + ",".join("?" for _ in params) + ")"
            sql = (
                "select unnest(" + call + ",recursive:=true)"
                if suffix
                else "from " + call
            )
            actual = c.execute("from (" + sql + ") order by step", params).fetchall()
            assert actual == expected, (trial, op, actual, expected)
            value = actual[-1][-1] if actual else score(base)
            assert (
                value <= optimum
                and value - score(base)
                >= (1 - (1 - 1 / k) ** k) * (optimum - score(base)) - 1e-10
            )
            gap += int(value < optimum)
            checks += 1
print("greedy and exhaustive checks", checks, "below optimum", gap)
