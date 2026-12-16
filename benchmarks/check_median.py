"""Check facility exchanges and three exact objectives against NetworkX."""

import itertools
import random
import sys

import duckdb
import networkx as nx

if not __debug__:
    raise RuntimeError("assertions required")
c = duckdb.connect(config={"allow_unsigned_extensions": True})
c.execute("LOAD '{}'".format(sys.argv[1].replace("'", "''")))
rng = random.Random(1618)
checks = gap = improved = 0
exact_checks = centers = center_gap = 0
for trial in range(300):
    directed = trial % 2
    nodes = list(range(9))
    edges = [(v, v, 0.0) for v in nodes] + [
        (rng.randrange(9), rng.randrange(9), rng.choice([0.0, 0.25, 1.0, 2.0]))
        for _ in range(16)
    ]
    g = nx.MultiDiGraph() if directed else nx.MultiGraph()
    edges.extend((i, (i + 1) % 9, 3.0) for i in nodes)
    g.add_weighted_edges_from(edges)
    dist = dict(nx.all_pairs_dijkstra_path_length(g))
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

            choices = set(candidates) - set(existing)

            def cost(combo, fixed=frozenset(existing), dist=dist, weights=weights):
                return sum(
                    w * min(dist[i][v] for i in fixed.union(combo))
                    for v, w in enumerate(weights)
                )

            optimum = min(map(cost, itertools.combinations(choices, k)))
            plan = set()
            for _ in range(k):
                plan.add(min(choices - plan, key=lambda i: (cost(plan | {i}), keys[i])))
            initial = cost(plan)
            swaps = 0
            while True:
                best = min(
                    (cost((plan - {i}) | {j}), keys[i], keys[j], i, j)
                    for i in plan
                    for j in choices - plan
                )
                if best[0] >= cost(plan):
                    break
                plan.remove(best[3])
                plan.add(best[4])
                swaps += 1
            expected = sorted((keys[i], initial, cost(plan), swaps) for i in plan)
            op = "petgraph_p_median" + ("_weighted" if weighted else "") + suffix
            params = [
                [keys[i] for i in existing],
                [keys[i] for i in candidates],
                k,
            ] + ([keys, weights] if weighted else [])
            call = f"{op}('@loc'," + ",".join("?" for _ in params) + ")"
            sql = (
                "select unnest(" + call + ",recursive:=true)"
                if suffix
                else "from " + call
            )
            actual = c.execute("from (" + sql + ") order by site", params).fetchall()
            assert actual == expected, (trial, op, actual, expected)
            assert optimum <= cost(plan) <= initial
            gap += int(cost(plan) > optimum)
            improved += int(swaps > 0)
            checks += 1
            # Recompute every feasible subset using independent forward distances.
            combinations = list(itertools.combinations(choices, k))
            radius = trial % 4
            outcomes = []
            for combo in combinations:
                ids = sorted(keys[i] for i in combo)
                distances = [
                    min(dist[i][v] for i in set(existing).union(combo)) for v in nodes
                ]
                terms = [w * d for w, d in zip(weights, distances, strict=True)]
                covered = sum(
                    w for w, d in zip(weights, distances, strict=True) if d <= radius
                )
                outcomes.append((sum(terms), max(terms), -covered, ids))
            for index, model in enumerate(["p_median", "p_center", "max_coverage"]):
                obj, ids = min((o[index], o[3]) for o in outcomes)
                args = params.copy()
                if index == 2:
                    args.insert(3, radius)
                    obj = -obj
                prefix = "petgraph_" + model + ("_weighted" if weighted else "")
                expr = (
                    prefix
                    + "_exact"
                    + suffix
                    + "('@loc',"
                    + ",".join("?" for _ in args)
                    + ")"
                )
                query = (
                    "select unnest(" + expr + ",recursive:=true)"
                    if suffix
                    else "from " + expr
                )
                query = "from (" + query + ") order by site"
                result = c.execute(query, args).fetchall()
                assert result == [(key, obj, len(combinations)) for key in ids], (
                    trial,
                    expr,
                    result,
                    obj,
                    ids,
                )
                exact_checks += 1
                if index == 1:
                    local = c.execute(query.replace("_exact", ""), args).fetchall()
                    chosen = {keys.index(row[0]) for row in local}
                    assert len(chosen) == k and chosen <= choices

                    def worst(group, outcomes=outcomes, keys=keys):
                        target = sorted(keys[i] for i in group)
                        return next(o[1] for o in outcomes if o[3] == target)

                    value = worst(chosen)
                    assert all(x[2] == value and x[1] >= value for x in local)
                    assert all(
                        worst((chosen - {i}) | {j}) >= value
                        for i in chosen
                        for j in choices - chosen
                    )
                    centers += 1
                    center_gap += int(value > obj)

print("p-median plans", checks, "improved", improved, "above optimum", gap)
print(
    "exact plans",
    exact_checks,
    "center local optima",
    centers,
    "above optimum",
    center_gap,
)
