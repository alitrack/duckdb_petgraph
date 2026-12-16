"""Verify transportation feasibility and optimal objectives with NetworkX."""

import random
import sys
from collections import Counter

import duckdb
import networkx as nx

if not __debug__:
    raise RuntimeError("assertions required")
c = duckdb.connect(config={"allow_unsigned_extensions": True})
c.execute("LOAD '{}'".format(sys.argv[1].replace("'", "''")))
rng = random.Random(1620)
checks = shortages = splits = 0
for trial in range(150):
    directed = trial % 2
    nodes = list(range(9))
    edges = [(v, v, 0) for v in nodes] + [
        (rng.randrange(9), rng.randrange(9), rng.randrange(12)) for _ in range(16)
    ]
    g = nx.MultiDiGraph() if directed else nx.MultiGraph()
    g.add_weighted_edges_from(edges)
    dist = dict(nx.all_pairs_dijkstra_path_length(g))
    sites = rng.sample(nodes, 4)
    targets = rng.sample(nodes, 5)
    caps = [rng.randrange(8) for _ in sites]
    needs = [rng.randrange(6) for _ in targets]
    for suffix, keys in [
        ("", nodes),
        ("_bigint", [9007199254740993 + i for i in nodes]),
        ("_varchar", ["001", "1", "杭州长字符串节点", "a", "b", "c", "d", "e", "f"]),
    ]:
        data = [{"src": keys[u], "dst": keys[v], "weight": w / 4} for u, v, w in edges]
        c.execute(f"select petgraph_cache{suffix}(?,'alloc',{directed})", [data])
        for radius in [None, 0, 2, 5]:
            net = nx.DiGraph()
            for i, u in enumerate(sites):
                net.add_edge("start", u, capacity=caps[i], weight=0)
                for j, v in enumerate(targets):
                    if v in dist[u] and (radius is None or dist[u][v] <= 4 * radius):
                        net.add_edge(
                            u,
                            v + 10,
                            capacity=min(caps[i], needs[j]),
                            weight=dist[u][v],
                        )
            for j, v in enumerate(targets):
                net.add_edge(v + 10, "end", capacity=needs[j], weight=0)
            flow = nx.max_flow_min_cost(net, "start", "end")
            optimum = sum(flow["start"].values()), nx.cost_of_flow(net, flow) / 4
            op = (
                "petgraph_min_cost_assignment"
                + ("_within" if radius is not None else "")
                + suffix
            )
            params = [
                [keys[i] for i in sites],
                caps,
                [keys[i] for i in targets],
                needs,
            ] + ([] if radius is None else [radius])
            call = f"{op}('@alloc'," + ",".join("?" for _ in params) + ")"
            sql = (
                "select unnest(" + call + ",recursive:=true)"
                if suffix
                else "from " + call
            )
            rows = c.execute(sql, params).fetchall()
            used = Counter()
            accounted = Counter()
            served = Counter()
            cost = 0
            for demand, site, qty, unmet, unit, amount in rows:
                v = keys.index(demand)
                assert v in targets
                accounted[v] += qty + unmet
                if site is None:
                    assert qty == 0 and unmet > 0 and unit is None and amount is None
                else:
                    u = keys.index(site)
                    assert u in sites and qty > 0 and unmet == 0
                    assert unit == dist[u][v] / 4 and amount == unit * qty
                    assert radius is None or unit <= radius
                    served[v] += 1
                    used[u] += qty
                    cost += amount
            assert [accounted[v] for v in targets] == needs
            assert all(used[u] <= caps[i] for i, u in enumerate(sites))
            assert (sum(used.values()), cost) == optimum, (trial, op, rows, optimum)
            checks += 1
            shortages += int(optimum[0] < sum(needs))
            splits += int(any(v > 1 for v in served.values()))
print("assignment plans", checks, "with unmet", shortages, "with split service", splits)
