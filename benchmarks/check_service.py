"""Validate a million-edge ring using its eight identical service regions."""

import itertools
import sys
from pathlib import Path

import duckdb

path = Path(sys.argv[1]).resolve()
c = duckdb.connect(config={"allow_unsigned_extensions": "true", "threads": 1})
c.execute(f"load '{path}'")
handle = c.execute("select petgraph_begin_graph('r',1,1000000)").fetchone()
assert handle is not None
h = handle[0]
assert c.execute(
    f"select sum(petgraph_append_edge({h},i::int,((i+s)%500000)::int,w)) from range(500000)t(i) cross join (values(1,2),(10,3)) v(s,w)"
).fetchone() == (1000000,)
assert c.execute(f"select petgraph_finish_graph({h})").fetchone() == (1000000,)
seeds = list(range(0, 500000, 62500))
for radius in (30, 25000, 200000):
    # The closest source is the start of each block. Every previous source
    # adds 6250 shortcuts of cost 3 without changing the final single steps.
    distances = [3 * (i // 10) + 2 * (i % 10) for i in range(62500)]
    assigned = sum(d <= radius for d in distances)
    backup = sum(d + 18750 <= radius for d in distances)
    expected = [
        (s, assigned, assigned - backup, backup, backup, backup * 18750) for s in seeds
    ]
    assert (
        c.execute(
            f"from petgraph_service_failure_impact('@r',{seeds},{radius}) order by source"
        ).fetchall()
        == expected
    )
    row = c.execute(f"""with actual as (
      select *,3*((node%62500)//10)+2*(node%10) as d, node//62500*62500 as s
      from petgraph_service_coverage('@r',{seeds},{radius})
    ) select count(*),count(distinct node),min(node),max(node),count(*) filter(where
       coverage_count is distinct from if(d>{radius},0,least(8,1+({radius}-d)//18750))
       or nearest_source is distinct from if(d<={radius},s,null)
       or nearest_distance is distinct from if(d<={radius},d,null)
       or backup_source is distinct from if(d+18750<={radius},(s+437500)%500000,null)
       or backup_distance is distinct from if(d+18750<={radius},d+18750,null)
       or failure_penalty is distinct from if(d+18750<={radius},18750,null)) from actual""").fetchone()
    assert row == (500000, 500000, 0, 499999, 0), row
    print(
        duckdb.__version__, radius, "covered", assigned * 8, "per outage", expected[0]
    )

# At radius 30 each center covers 77 nodes, disjoint from all other regions.
plans = c.execute(
    f"from petgraph_max_coverage('@r',[0],{seeds},3,30) order by step"
).fetchall()
assert plans == [(i, seeds[i], 77, 77, 77 * (i + 1), 77 * (i + 1)) for i in (1, 2, 3)]
weighted = c.execute(
    f"from petgraph_max_coverage_weighted('@r',[0],{seeds},3,30,{seeds},[1,2,3,4,5,6,7,8]) order by step"
).fetchall()
assert weighted == [
    (1, seeds[7], 1, 8, 2, 9),
    (2, seeds[6], 1, 7, 3, 16),
    (3, seeds[5], 1, 6, 4, 22),
]
print("million-edge location plans passed", plans, weighted)
# Eight demand nodes and a fixed center at zero. Each block costs 6250 * 3.
weights = list(range(1, 9))
median = c.execute(
    f"from petgraph_p_median_weighted('@r',[0],{seeds},3,{seeds},{weights}) order by site"
).fetchall()


def ring_cost(sites):
    return sum(
        weights[i] * min((i - j) % 8 for j in (0, *sites)) * 18750 for i in range(8)
    )


selected = tuple(row[0] // 62500 for row in median)
assert len(set(selected)) == 3 and 0 not in selected
assert all(row[2] == ring_cost(selected) for row in median)
assert all(
    ring_cost(selected) <= ring_cost((set(selected) - {i}) | {j})
    for i in selected
    for j in set(range(1, 8)) - set(selected)
)
print(
    "million-edge median",
    median,
    "optimum",
    min(map(ring_cost, itertools.combinations(range(1, 8), 3))),
)
try:
    c.execute("from petgraph_p_median('@r',[],range(68)::integer[],1)").fetchall()
except duckdb.Error as exc:
    assert "matrix exceeds 256 MiB" in str(exc), exc
else:
    raise AssertionError("matrix limit was ignored")
# Exhaustive objectives by ring arithmetic, independent of shortest-path code.
combos = list(itertools.combinations(range(1, 8), 3))
for model in ["p_median", "p_center", "max_coverage"]:
    answers = []
    for combo in combos:
        distances = [min((i - j) % 8 for j in (0, *combo)) * 18750 for i in range(8)]
        terms = [w * d for w, d in zip(weights, distances, strict=True)]
        values = {
            "p_median": sum(terms),
            "p_center": max(terms),
            "max_coverage": -sum(
                w for w, d in zip(weights, distances, strict=True) if d <= 30
            ),
        }
        answers.append((values[model], combo))
    value, combo = min(answers)
    radius = ",30" if model == "max_coverage" else ""
    exact = c.execute(
        f"from petgraph_{model}_weighted_exact('@r',[0],{seeds},3{radius},{seeds},{weights}) order by site"
    ).fetchall()
    assert exact == [(seeds[i], abs(value), len(combos)) for i in combo], exact
    print(model, exact)
for size, p, reason in [
    (24, 12, "1000000 combinations"),
    (10, 5, "100000000 site-demand evaluations"),
]:
    try:
        c.execute(
            f"from petgraph_p_center_exact('@r',[],range({size})::integer[],{p})"
        ).fetchall()
    except duckdb.Error as exc:
        assert reason in str(exc), exc
    else:
        raise AssertionError("exact search limit was ignored")
# Every block has two requests of size two at costs 2 and 3. Capacity is three.
targets = [s + offset for s in seeds for offset in (1, 10)]
for bounded in (False, True):
    op = "petgraph_min_cost_assignment" + ("_within" if bounded else "")
    params = [seeds, [3] * len(seeds), targets, [2] * len(targets)] + (
        [2] if bounded else []
    )
    query = (
        f"from {op}('@r',"
        + ",".join("?" for _ in params)
        + ") order by demand,site nulls last"
    )
    rows = c.execute(query, params).fetchall()
    expected = []
    for s in seeds:
        expected.append((s + 1, s, 2, 0, 2, 4))
        if not bounded:
            expected.append((s + 10, s, 1, 0, 3, 3))
        expected.append((s + 10, None, 0, 2 if bounded else 1, None, None))
    assert rows == expected, rows
    print(
        op,
        "served",
        sum(z[2] for z in rows),
        "unmet",
        sum(z[3] for z in rows),
        "cost",
        sum(z[5] or 0 for z in rows),
    )
try:
    c.execute(
        "from petgraph_min_cost_assignment('@r',range(1001)::int[],repeat([1],1001),range(1000)::int[],repeat([1],1000))"
    ).fetchall()
except duckdb.Error as exc:
    assert "1000000 active" in str(exc), exc
else:
    raise AssertionError("assignment pair limit ignored")
# Each potential site can reach only its own pair at radius 3.
# Three four-unit candidates win over the smaller candidates.
cap = [1, 4, 2, 4, 3, 4, 1]
rows = c.execute(
    "from petgraph_capacitated_p_median_within_exact('@r',[0],[3],?,?,3,?,?,3)",
    [seeds[1:], cap, targets, [2] * len(targets)],
).fetchall()
chosen = sorted({z[1] for z in rows if z[6]})
assert chosen == [seeds[i] for i in (2, 4, 6)] and all(z[7] == 35 for z in rows)
objective = (
    sum(z[2] for z in rows),
    sum(z[3] for z in rows),
    sum(z[5] or 0 for z in rows),
)
assert objective == (3 + 3 * 4, 32 - 15, 7 + 3 * 10)
print("million-edge capacitated", chosen, objective)
for n, p, d, reason in [
    (16, 8, 1, "10000 combinations"),
    (10, 5, 8000, "10000000 pair evaluations"),
]:
    try:
        c.execute(
            f"from petgraph_capacitated_p_median_exact('@r',[],[],range({n})::integer[],repeat([1],{n}),{p},range({d})::integer[],repeat([1],{d}))"
        ).fetchall()
    except duckdb.Error as exc:
        assert reason in str(exc), exc
    else:
        raise AssertionError("capacitated search limit ignored")
# Every site serves its own two demands. A predecessor can take over exactly
# at the one-segment distance plus the local offset, subject to spare capacity.
for radius, capacity, expected in [
    (3, 3, (3, 11, 4, 7, 0, -7)),
    (18752, 8, (2, 2, 2, 0, 2, 37494)),
    (18753, 8, (0, 0, 0, 0, 4, 75000)),
]:
    rows = c.execute(
        "select site,added_unmet,unmet,unreachable_unmet,capacity_unmet,reassigned,cost_delta from petgraph_capacitated_failure_impact_within('@r',?,?,?,?,?) order by site",
        [seeds, [capacity] * 8, targets, [2] * 16, radius],
    ).fetchall()
    assert rows == [(s, *expected) for s in seeds], rows
    print("million-edge outage", radius, rows[0])
try:
    c.execute(
        "from petgraph_capacitated_failure_impact('@r',range(101)::int[],repeat([1],101),range(1000)::int[],repeat([1],1000))"
    ).fetchall()
except duckdb.Error as exc:
    assert "10000000 pair evaluations" in str(exc), exc
else:
    raise AssertionError("outage budget ignored")
rows = c.execute(
    "select site,baseline_load,added_unmet from petgraph_capacitated_failure_impact('@r',range(5001)::int[],[1]||repeat([0],5000),[0],[1]) order by site"
).fetchall()
assert rows == [(i, int(i == 0), int(i == 0)) for i in range(5001)]
print("5001 integer outages passed")

# Radius 3 isolates each station's local pair. The four units at a full
# site are the largest loss. Three four-unit additions maximize the remainder.
rows = c.execute(
    "from petgraph_robust_p_median_within_exact('@r',[0],[3],?,?,3,?,?,3)",
    [seeds[1:], cap, targets, [2] * 16],
).fetchall()
chosen = sorted({row[1] for row in rows if row[6]})
assert chosen == [seeds[i] for i in (2, 4, 6)]
assert {r[7:] for r in rows} == {(35, seeds[2], 11, 21)}
assert (
    sum(r[2] for r in rows),
    sum(r[3] for r in rows),
    sum(r[5] or 0 for r in rows),
) == (15, 17, 37)
print("million-edge robust", chosen, rows[0][7:])
# Normal enumeration fits the pair budget, N-1 enumeration exceeds it.
try:
    c.execute(
        "from petgraph_robust_p_median_exact('@r',[],[],range(10)::int[],repeat([1],10),5,range(1600)::int[],repeat([1],1600))"
    ).fetchall()
except duckdb.Error as exc:
    assert "10000000 pair evaluations" in str(exc), exc
else:
    raise AssertionError("robust search limit ignored")

rows = c.execute(
    "from petgraph_capacitated_p_median_within('@r',[0],[3],?,?,3,?,?,3)",
    [seeds[1:], cap, targets, [2] * 16],
).fetchall()
chosen = sorted({x[1] for x in rows if x[6]})
assert chosen == [seeds[i] for i in (2, 4, 6)] and {r[7:] for r in rows} == {(30, 0)}
assert (
    sum(r[2] for r in rows),
    sum(r[3] for r in rows),
    sum(r[5] or 0 for r in rows),
) == (15, 17, 37)
print("million-edge local capacitated", chosen, rows[0][7:])
try:
    c.execute(
        "from petgraph_capacitated_p_median('@r',[],[],range(100)::int[],repeat([1],100),10,range(1000)::int[],repeat([1],1000))"
    ).fetchall()
except duckdb.Error as exc:
    assert "local search exceeds 10000000" in str(exc), exc
else:
    raise AssertionError("local work limit ignored")

rows = c.execute(
    "from petgraph_robust_p_median_within('@r',[0],[3],?,?,3,?,?,3)",
    [seeds[1:], cap, targets, [2] * 16],
).fetchall()
assert sorted({r[1] for r in rows if r[6]}) == [seeds[i] for i in (2, 4, 6)]
(stats,) = {r[7:] for r in rows}
assert stats[:5] == (30, 0, seeds[2], 11, 21) and stats[5] > 0 and stats[6] < 100
assert (
    sum(r[2] for r in rows),
    sum(r[3] for r in rows),
    sum(r[5] or 0 for r in rows),
) == (15, 17, 37)
print("million-edge N-1 local", stats)
try:
    c.execute(
        "from petgraph_robust_p_median('@r',[],[],range(101)::int[],repeat([1],101),101,range(1000)::int[],repeat([1],1000))"
    ).fetchall()
except duckdb.Error as exc:
    assert "local search exceeds 10000000" in str(exc), exc
else:
    raise AssertionError("N-1 all-sites limit ignored")
for model in ("capacitated", "robust"):
    rows = c.execute(
        f"from petgraph_{model}_p_median_within_2swap('@r',[0],[3],?,?,3,?,?,3)",
        [seeds[1:], cap, targets, [2] * 16],
    ).fetchall()
    assert sorted({r[1] for r in rows if r[6]}) == [seeds[i] for i in (2, 4, 6)]
    assert {(r[7], r[8], r[-1]) for r in rows} == {(48, 0, 0)}
    if model == "robust":
        assert rows[0][9:12] == (seeds[2], 11, 21)
    print("million-edge two-swap", model, rows[0][7:])
    try:
        c.execute(
            f"from petgraph_{model}_p_median_2swap('@r',[],[],range(100)::int[],repeat([1],100),4,range(100)::int[],repeat([1],100))"
        ).fetchall()
    except duckdb.Error as exc:
        assert "local search exceeds 10000000" in str(exc), exc
    else:
        raise AssertionError("two-swap work limit ignored")
    rows = c.execute(
        f"from petgraph_{model}_p_median_within_multistart('@r',[0],[3],?,?,3,?,?,3)",
        [seeds[1:], cap, targets, [2] * 16],
    ).fetchall()
    assert sorted({r[1] for r in rows if r[6]}) == [seeds[i] for i in (2, 4, 6)]
    offset = 15 if model == "robust" else 10
    assert all(r[offset] == 8 and 0 < r[offset + 1] < r[7] for r in rows)
    if model == "robust":
        assert rows[0][9:12] == (seeds[2], 11, 21)
    print("million-edge multistart", model, rows[0][7:])
    # The initial two-swap pass fits but the combined restarts exceed budget.
    for mode in ("2swap", "multistart"):
        d = 100 if model == "capacitated" else 25
        try:
            c.execute(
                f"from petgraph_{model}_p_median_{mode}('@r',[],[],range(40)::int[],repeat([1],40),4,range({d})::int[],repeat([1],{d}))"
            ).fetchall()
        except duckdb.Error as exc:
            assert mode == "multistart" and "local search exceeds 10000000" in str(
                exc
            ), exc
        else:
            assert mode == "2swap"
    rows = c.execute(
        f"from petgraph_{model}_p_median_within_diverse('@r',[0],[3],?,?,3,?,?,3)",
        [seeds[1:], cap, targets, [2] * 16],
    ).fetchall()
    assert sorted({r[1] for r in rows if r[6]}) == [seeds[i] for i in (2, 4, 6)]
    offset = 15 if model == "robust" else 10
    assert all(1 <= r[offset] <= 4 and 0 <= r[offset + 1] < r[7] for r in rows)
    if model == "robust":
        assert rows[0][9:12] == (seeds[2], 11, 21)
    print("million-edge diverse", model, rows[0][7:])
