"""Two synthetic service networks with 300 distinct relabelings each."""

import random
import sys
from collections import Counter
from pathlib import Path

import duckdb

if not __debug__:
    raise RuntimeError("assertions required")
c = duckdb.connect(config={"threads": 1, "allow_unsigned_extensions": True})
c.execute("load '{}'".format(str(Path(sys.argv[1]).resolve()).replace("'", "''")))
rng = random.Random(1628)
profiles = [
    [10, 11, 12],
    [13, 14, 15],
    [16, 17, 18],
    [10, 13, 16, 19],
    [11, 14, 17, 20],
    [12, 15, 18, 21],
]
for copies, cap, qty in [([0, 1, 2], 9, [3, 2, 2]), ([3, 4, 5], 15, [5, 4, 4])]:
    needs = [x for x in qty for _ in range(3)] + [1] * 3
    ids = list(range(1, 10))
    labels = list(range(6)) + copies
    seen = set()
    counts = Counter()
    while len(seen) < 300:
        rng.shuffle(labels)
        if tuple(labels) in seen:
            continue
        seen.add(tuple(labels))
        edges = [
            (u, v, 1) for u, k in zip(ids, labels, strict=True) for v in profiles[k]
        ]
        for mode in ("exact", "multistart", "diverse"):
            extra = "0" if mode == "exact" else "min(starts)"
            sql = f"select sum(assigned),sum(unmet),list(distinct site order by site) filter(is_new=1),{extra} from petgraph_capacitated_p_median_{mode}(?,[],[],?,repeat([{cap}],9),3,range(10,22)::int[],?)"
            row = c.execute(sql, [str(edges), ids, needs]).fetchone()
            assert row is not None
            served, unmet, selected, starts = row
            assert served + unmet == sum(needs) and len(selected) == 3
            if mode == "diverse":
                assert (
                    row
                    == c.execute(sql, [str(edges[::-1]), ids[::-1], needs]).fetchone()
                )
                assert 1 <= starts <= 4
            if mode in ("exact", "diverse"):
                assert unmet == 0 and sorted(labels[i - 1] for i in selected) == [
                    3,
                    4,
                    5,
                ]
            counts[mode, served] += 1
    print("capacity", cap, "labelings", len(seen), counts)
# Multi-site typed runs retain original IDs, including values above 2**53.
for suffix, keys in [
    ("bigint", [2**53 + 1 + i for i in range(22)]),
    ("varchar", [f"杭州{i:03}" for i in range(22)]),
]:
    edges = [
        {"src": keys[u], "dst": keys[v], "weight": 1.0}
        for u, k in enumerate([0, 1, 3, 2, 0, 4, 1, 2, 5], 1)
        for v in profiles[k]
    ]
    c.execute(
        f"select petgraph_cache_{suffix}(?,'typed28{suffix}',1)", [edges]
    ).fetchall()
    for family in ("capacitated", "robust"):
        sql = f"select unnest(petgraph_{family}_p_median_within_diverse_{suffix}('@typed28{suffix}',[],[],?,repeat([9],9),3,?,[3,3,3,2,2,2,2,2,2,1,1,1],1),recursive:=true)"
        cursor = c.execute(sql, [keys[1:10], keys[10:]])
        names = [col[0] for col in cursor.description]
        records = [dict(zip(names, row, strict=True)) for row in cursor.fetchall()]
        assert {row["site"] for row in records} == {keys[i] for i in (3, 6, 9)}
        assert sum(row["assigned"] for row in records) == 24
        assert all(1 < row["starts"] <= 4 for row in records)
        if family == "robust":
            assert all(row["worst_served"] == 16 for row in records)
    print(suffix, "typed starts passed")
