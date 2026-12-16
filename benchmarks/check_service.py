"""Validate a million-edge ring using its eight identical service regions."""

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
