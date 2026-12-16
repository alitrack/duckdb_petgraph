"""Verify transportation feasibility and optimal objectives with NetworkX."""

import itertools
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
plans = idle = short = 0
outages = 0
robust_count = changed = improved = simulations = 0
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
            impact_sql = sql.replace(
                "min_cost_assignment", "capacitated_failure_impact"
            )
            impacts = c.execute(impact_sql, params).fetchall()
            assert sorted(r[0] for r in impacts) == sorted(params[0])
            for (
                site,
                load,
                baseline,
                prior,
                after,
                unmet,
                added,
                lost,
                gained,
                moved,
                isolated,
                limited,
                before_cost,
                after_cost,
                delta,
            ) in impacts:
                failed = keys.index(site)
                refnet = net.copy()
                refnet.remove_node(failed)
                ref = nx.max_flow_min_cost(refnet, "start", "end")
                expected = sum(ref["start"].values()), nx.cost_of_flow(refnet, ref) / 4
                assert load == used[failed] and (baseline, before_cost) == optimum
                assert (
                    after,
                    after_cost,
                ) == expected and delta == after_cost - before_cost
                assert prior + baseline == unmet + after == sum(needs)
                assert added == unmet - prior == lost - gained and 0 <= added <= load
                assert isolated == sum(
                    q
                    for v, q in zip(targets, needs)
                    if not any(
                        caps[sites.index(u)] for u in refnet.predecessors(v + 10)
                    )
                )
                assert limited == unmet - isolated >= 0
                # Equal-cost optima may differ. Compare movement with the SQL flow chosen
                # for the surviving sites, retaining the baseline for unused sites.
                reduced = [x.copy() if isinstance(x, list) else x for x in params]
                for ids in reduced[:2]:
                    ids.pop(sites.index(failed))
                new_rows = c.execute(sql, reduced).fetchall() if load else rows

                def summarize(shipments):
                    per_node, per_arc = Counter(), Counter()
                    for d, u, q, *_ in shipments:
                        per_node[d] += q
                        per_arc[d, u] += q
                    return per_node, per_arc

                old_d, old_a = summarize(rows)
                new_d, new_a = summarize(new_rows)
                assert (lost, gained, moved) == (
                    (old_d - new_d).total(),
                    (new_d - old_d).total(),
                    (old_d & new_d).total() - (old_a & new_a).total(),
                )
                outages += 1
            # Re-solve each independent choice of new sites on a separate network.
            fixed = trial % 2
            p = 1 + trial % 3
            capacities = [max(1, v) for v in caps]
            if not any(needs):
                continue
            options = []
            resilient = []
            for subset in itertools.combinations(sites[fixed:], p):
                copy = net.copy()
                active = set(sites[:fixed]).union(subset)
                for pos, u in enumerate(sites):
                    if u not in active:
                        copy.remove_node(u)
                        continue
                    copy["start"][u]["capacity"] = capacities[pos]
                    for v in copy[u]:
                        copy[u][v]["capacity"] = capacities[pos]
                ref = nx.max_flow_min_cost(copy, "start", "end")
                options.append(
                    (
                        -sum(ref["start"].values()),
                        nx.cost_of_flow(copy, ref) / 4,
                        sorted(keys[u] for u in subset),
                    )
                )
                failures = []
                for failed in active:
                    remaining = copy.copy()
                    remaining.remove_node(failed)
                    failures.append(
                        (nx.maximum_flow_value(remaining, "start", "end"), keys[failed])
                    )
                    simulations += 1
                level, critical = min(failures)
                resilient.append((-level, *options[-1], critical))
            neg, objective, winner = min(options)
            op = (
                "petgraph_capacitated_p_median"
                + ("_within" if radius is not None else "")
                + "_exact"
                + suffix
            )
            args = [
                params[0][:fixed],
                capacities[:fixed],
                params[0][fixed:],
                capacities[fixed:],
                p,
                *params[2:],
            ]
            call = f"{op}('@alloc'," + ",".join("?" for _ in args) + ")"
            sql = (
                "select unnest(" + call + ",recursive:=true)"
                if suffix
                else "from " + call
            )
            worst, normal, expense, selection, critical = min(resilient)
            changed += int(selection != winner)
            improved += int(worst < next(x[0] for x in resilient if x[3] == winner))
            for robust in (False, True):
                if robust:
                    sql = sql.replace("capacitated_p_median", "robust_p_median")
                    neg, objective, winner = normal, expense, selection
                rows = c.execute(sql, args).fetchall()
                if robust:
                    assert all(
                        row[8:] == (critical, -worst, sum(needs) + worst)
                        for row in rows
                    ), (sql, rows, resilient)
                    rows = [row[:8] for row in rows]
                    robust_count += 1
                assert sorted({r[1] for r in rows if r[6]}) == winner, (
                    op,
                    rows,
                    winner,
                )
                used.clear()
                accounted.clear()
                cost = 0
                for demand, site, qty, unmet, unit, amount, new, checked in rows:
                    assert checked == len(options) and new == int(site in winner)
                    if demand is None:
                        assert (
                            new
                            and qty == unmet == 0
                            and unit is None
                            and amount is None
                        )
                        continue
                    v = keys.index(demand)
                    assert v in targets
                    accounted[v] += qty + unmet
                    if site is None:
                        assert (
                            qty == 0 and unmet > 0 and unit is None and amount is None
                        )
                    else:
                        u = keys.index(site)
                        assert (new or u in sites[:fixed]) and qty > 0 and unmet == 0
                        assert (
                            unit == dist[u][v] / 4
                            and amount == unit * qty
                            and (radius is None or unit <= radius)
                        )
                        used[u] += qty
                        cost += amount
                assert [accounted[v] for v in targets] == needs
                assert all(used[u] <= capacities[i] for i, u in enumerate(sites))
                assert (sum(used.values()), cost) == (-neg, objective)
                assert sorted(r[1] for r in rows if r[0] is None) == [
                    x for x in winner if not used[keys.index(x)]
                ]
                if not robust:
                    plans += 1
                    idle += int(any(r[0] is None for r in rows))
                    short += int(-neg < sum(needs))
print(
    "robust plans",
    robust_count,
    "outage solves",
    simulations,
    "changed",
    changed,
    "improved worst service",
    improved,
)
print("capacitated plans", plans, "with idle sites", idle, "with unmet", short)
print("assignment plans", checks, "with unmet", shortages, "with split service", splits)
print("individual capacitated outages", outages)
