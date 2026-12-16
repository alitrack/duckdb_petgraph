"""Verify transportation feasibility and optimal objectives with NetworkX."""

import itertools
import random
import sys
from collections import Counter

import duckdb
import networkx as nx


def local_reference(
    pool, p, sites, keys, fixed, capacities, net, options, scores, n1=False
):
    def reference(subset):
        if subset not in scores:
            network = net.copy()
            for pos, u in enumerate(sites):
                if pos >= fixed and keys[u] not in subset:
                    network.remove_node(u)
                else:
                    network["start"][u]["capacity"] = capacities[pos]
                    for v in network[u]:
                        network[u][v]["capacity"] = capacities[pos]
            flow_ref = nx.max_flow_min_cost(network, "start", "end")
            scores[subset] = (
                -sum(flow_ref["start"].values()),
                nx.cost_of_flow(network, flow_ref) / 4,
            )
            if n1:
                # Always finish every outage, even for proposals that cannot win.
                service = []
                for u in list(network["start"]):
                    reduced = network.copy()
                    reduced.remove_node(u)
                    service.append(nx.maximum_flow_value(reduced, "start", "end"))
                scores[subset] = (-min(service), *scores[subset])
        return scores[subset], subset

    local = ()
    passes = effort = 0
    if p == len(pool):
        local = tuple(pool)
        effort = 1
    else:
        for _ in range(p):
            effort += len(pool) - len(local)
            _, local = min(
                reference(tuple(sorted((*local, x)))) for x in pool if x not in local
            )
        if p > 1:
            while True:
                neighbors = [
                    reference(tuple(ids))
                    for _, _, ids in options
                    if len(set(ids) - set(local)) == 1
                ]
                effort += len(neighbors)
                value, alternative = min(neighbors)
                if value >= scores[local]:
                    break
                local = alternative
                passes += 1
    return local, passes, effort


if not __debug__:
    raise RuntimeError("assertions required")
c = duckdb.connect(config={"allow_unsigned_extensions": True})
c.execute("LOAD '{}'".format(sys.argv[1].replace("'", "''")))
local_stats = Counter()
n1_stats = Counter()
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
            scores = {
                tuple(choice): (negflow, price) for negflow, price, choice in options
            }
            pool = sorted(params[0][fixed:])

            local, passes, effort = local_reference(
                pool, p, sites, keys, fixed, capacities, net, options, scores
            )
            local_stats["cases"] += 1
            local_stats["swapped"] += int(passes > 0)
            local_stats["less_service"] += int(scores[local][0] > neg)
            local_stats["higher_cost_same_service"] += int(
                scores[local][0] == neg and scores[local][1] > objective
            )
            guaranteed = {tuple(row[3]): row[:3] for row in resilient}
            risk_site = {tuple(row[3]): row[4] for row in resilient}
            choice, exchanges, proposals = local_reference(
                pool, p, sites, keys, fixed, capacities, net, options, guaranteed, True
            )
            risk, served_neg, fee = guaranteed[choice]
            n1_stats["cases"] += 1
            n1_stats["changed_by_swap"] += int(exchanges > 0)
            n1_stats["suboptimal"] += int(
                (risk, served_neg, fee) != (worst, normal, expense)
            )
            for kind in ("exact", "local", "robust", "n1"):
                robust = kind == "robust"
                query = sql
                expected_count = len(options)
                if robust:
                    query = sql.replace("capacitated_p_median", "robust_p_median")
                    neg, objective, winner = normal, expense, selection
                elif kind == "local":
                    query = sql.replace("_exact", "")
                    neg, objective = scores[local]
                    winner = list(local)
                    expected_count = effort
                elif kind == "n1":
                    query = sql.replace(
                        "capacitated_p_median", "robust_p_median"
                    ).replace("_exact", "")
                    neg, objective, winner = served_neg, fee, list(choice)
                    expected_count = proposals
                rows = c.execute(query, args).fetchall()
                if robust:
                    assert all(
                        row[8:] == (critical, -worst, sum(needs) + worst)
                        for row in rows
                    ), (query, rows, resilient)
                    robust_count += 1
                elif kind == "local":
                    assert all(row[8:] == (passes,) for row in rows)
                elif kind == "n1":
                    (stats,) = {row[8:] for row in rows}
                    assert stats[:4] == (
                        exchanges,
                        risk_site[choice],
                        -risk,
                        sum(needs) + risk,
                    ), (query, args, stats, choice)
                    skipped, solves = stats[-2:]
                    full = (fixed + p) * proposals
                    if p != len(pool):
                        full -= sum((len(pool) - k + 1) * (p - k) for k in range(1, p))
                    assert 0 <= skipped < proposals <= solves <= full
                    n1_stats.update(
                        proposals=proposals, pruned=skipped, solves=solves, full=full
                    )
                rows = [row[:8] for row in rows]
                assert sorted({r[1] for r in rows if r[6]}) == winner, (
                    op,
                    rows,
                    winner,
                )
                used.clear()
                accounted.clear()
                cost = 0
                for demand, site, qty, unmet, unit, amount, new, checked in rows:
                    assert checked == expected_count and new == int(site in winner)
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
                if kind == "exact":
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
print("local", local_stats)
print("unpruned N-1 reference", n1_stats)


def score_plan(connection, values, ending):
    return connection.execute(
        f"select sum(assigned),coalesce(sum(total_cost),0),list(distinct site order by site) filter(is_new=1) from petgraph_capacitated_p_median{ending}(?,[],[],?,?,3,?,?)",
        values,
    ).fetchall()[0]


# Eight candidates give three-site plans room to get stuck at local optima.
rng = random.Random(1624)


def robust_score(connection, values, ending):
    extra = (
        "0,0,0,0"
        if ending
        else "min(plans_evaluated),min(swaps),min(plans_pruned),min(outages_evaluated)"
    )
    row = connection.execute(
        f"select min(worst_served),sum(assigned),-coalesce(sum(total_cost),0),list(distinct site order by site) filter(is_new=1),min(worst_site),{extra} from petgraph_robust_p_median{ending}(?,[],[],?,?,3,?,?)",
        values,
    ).fetchall()[0]
    return row


gaps = Counter()
risk_gaps = Counter()
fixed_cases = [[], []]
for trial in range(300):
    edges = [
        (u, v, rng.randrange(1, 20))
        for u in range(8)
        for v in range(10, 22)
        if rng.random() < 0.42
    ]
    edges.extend((u, u, 0) for u in range(22))
    capacities = [rng.randrange(2, 9) for _ in range(8)]
    needs = [rng.randrange(1, 4) for _ in range(12)]
    args = [str(edges), list(range(8)), capacities, list(range(10, 22)), needs]

    optimum = score_plan(c, args, "_exact")
    heuristic = score_plan(c, args, "")
    assert (optimum[0], -optimum[1]) >= (heuristic[0], -heuristic[1])
    if optimum[0] > heuristic[0]:
        gaps["lower service"] += 1
    elif optimum[1] < heuristic[1]:
        gaps["higher cost"] += 1
    else:
        gaps["matched objective"] += 1
    optimal_n1 = robust_score(c, args, "_exact")
    local_n1 = robust_score(c, args, "")
    assert optimal_n1[:3] >= local_n1[:3]
    label = next(
        (
            label
            for label, x, y in zip(
                ("lower worst", "lower normal", "higher cost"), local_n1, optimal_n1
            )
            if x != y
        ),
        "matched objective",
    )
    risk_gaps[label] += 1
    if local_n1[:3] != optimal_n1[:3] and risk_gaps[label] == 1:
        print("first gap", trial, local_n1[:5], optimal_n1[:5])
    pair = score_plan(c, args, "_2swap")
    resilient_pair = robust_score(c, args, "_2swap")
    assert pair[:2] == optimum[:2] and resilient_pair[:3] == optimal_n1[:3]
    multi = score_plan(c, args, "_multistart")
    multi_n1 = robust_score(c, args, "_multistart")
    assert multi[:2] == optimum[:2] and multi_n1[:3] == optimal_n1[:3]
    assert len(multi[2]) == len(multi_n1[3]) == 3
    diverse = score_plan(c, args, "_diverse")
    diverse_n1 = robust_score(c, args, "_diverse")
    assert diverse[:2] == optimum[:2] and diverse_n1[:3] == optimal_n1[:3]
    assert len(diverse[2]) == len(diverse_n1[3]) == 3
    if heuristic[:2] != pair[:2]:
        fixed_cases[0].append(trial)
    if local_n1[:3] != resilient_pair[:3]:
        fixed_cases[1].append(trial)
    for choice in itertools.combinations(range(8), 3):
        ordinary_neighbor = len(set(choice) - set(heuristic[2])) == 1
        robust_distance = len(set(choice) - set(local_n1[3]))
        network = nx.DiGraph()
        for u in choice:
            network.add_edge("s", u, capacity=capacities[u], weight=0)
        for u, v, w in edges:
            if u in choice and u != v:
                network.add_edge(u, v, capacity=capacities[u], weight=w)
        for v, need in enumerate(needs, 10):
            network.add_edge(v, "t", capacity=need, weight=0)
        flow = nx.max_flow_min_cost(network, "s", "t")
        normal_score = (sum(flow["s"].values()), -nx.cost_of_flow(network, flow))
        if list(choice) == diverse[2]:
            assert normal_score == (diverse[0], -diverse[1])
        if list(choice) == multi[2]:
            assert normal_score == (multi[0], -multi[1])
        if ordinary_neighbor:
            assert normal_score <= (heuristic[0], -heuristic[1])
        assert normal_score <= (pair[0], -pair[1])
        if list(choice) == pair[2]:
            assert normal_score == (pair[0], -pair[1])
        outages_for_choice = []
        for closed in choice:
            reduced = network.copy()
            reduced.remove_node(closed)
            outages_for_choice.append(
                (nx.maximum_flow_value(reduced, "s", "t"), closed)
            )
        floor, failed = min(outages_for_choice)
        assert (floor, *normal_score) <= resilient_pair[:3]
        if list(choice) == resilient_pair[3]:
            assert (floor, *normal_score, failed) == (
                *resilient_pair[:3],
                resilient_pair[4],
            )
        if list(choice) == diverse_n1[3]:
            assert (floor, *normal_score, failed) == (*diverse_n1[:3], diverse_n1[4])
        if list(choice) == multi_n1[3]:
            assert (floor, *normal_score, failed) == (*multi_n1[:3], multi_n1[4])
        if robust_distance <= 1:
            assert (floor, *normal_score) <= local_n1[:3]
            if robust_distance == 0:
                assert (floor, *normal_score) == local_n1[:3] and failed == local_n1[4]
print("N-1 eight choose three", risk_gaps)
print("eight choose three", gaps)
assert list(map(len, fixed_cases)) == [6, 3]
print("pair matches 300 per model, improved trials", fixed_cases)
print("multistart matches 300 per model against NetworkX")
print("service seeds match 300 per model against NetworkX")
