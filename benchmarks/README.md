# Single-source Dijkstra from a DuckDB edge table

This is a synthetic, single-threaded Linux benchmark. Each graph contains nodes
0 through N-1, forward unit steps costing 2 and forward jumps of ten costing 3.
The two sizes have 1,989 and 99,989 edges. For every query, check the number of
rows, unique IDs and all distances against `3 * (i // 10) + 2 * (i % 10)`.
Every jump replaces ten more expensive steps. The optimal path uses as many
jumps as possible. Other graph shapes or algorithms may produce different results.

## Reproduce from the repository root

```sh
uv venv .venv-bench
uv pip install --python .venv-bench/bin/python duckdb==2.0.1 networkx==3.7
.venv-bench/bin/python benchmarks/check_sql.py "$PETGRAPH_EXTENSION"
taskset -c 6 .venv-bench/bin/python benchmarks/dijkstra.py "$PETGRAPH_EXTENSION" "$ONAGER_DIR" > run.jsonl
python3 benchmarks/summary.py < run.jsonl
```

Set `PETGRAPH_EXTENSION` to the absolute path of the packaged local release build
and `ONAGER_DIR` to the directory containing `v2.0.1/linux_amd64/onager.duckdb_extension`
installed from the community repository. Choose an available logical CPU.
`check_sql.py` replays the repository's single-line SQL cases with the Python API,
including expected failures. It additionally tests four concurrent connections
using distinct names and mixed lists spanning several output vectors.

## Measurements

WSL, Intel Core i5-14600K, CPU 6, Python 3.14.10, DuckDB 2.0.1, NetworkX 3.7,
Onager 0.6.0 (community e7b2ce5f55). SHA-256 of the Onager file is
`28fafd1d2f570e43a324a6ccf91d6ca0abe0e3471bd408700da823004de2c6e5`.
The petgraph release file digest is recorded in [samples.jsonl](samples.jsonl).

| Nodes | Arm | Build ms | First incl. build ms | Repeat ms | Peak MiB |
|---:|---|---:|---:|---:|---:|
| 1000 | list | 0.000 | 0.762 | 0.605 | 90.3 |
| 1000 | onager | 0.000 | 0.871 | 0.699 | 93.0 |
| 1000 | networkx | 2.982 | 3.694 | 0.405 | 89.8 |
| 1000 | cached | 1.867 | 2.260 | 0.263 | 90.6 |
| 50000 | list | 0.000 | 15.221 | 12.579 | 111.6 |
| 50000 | onager | 0.000 | 27.481 | 25.467 | 115.1 |
| 50000 | networkx | 95.592 | 123.803 | 28.213 | 165.7 |
| 50000 | cached | 58.684 | 69.005 | 7.228 | 129.1 |

Each size uses four balanced rotations of four arms, with a fresh process per arm.
Timing starts with the edge table resident. It excludes startup, imports, extension
loading, input creation and verification. It includes result transfer to Python.
The first-query column is the median of each process's build plus first query. Repeat
is the median of five additional queries per process pooled across the four runs.
Peak RSS is the median whole-process high-water mark, including Python, DuckDB,
NetworkX imports, data, result checking and allocator overhead.

- `list` uses `petgraph_dijkstra_list` with `list(struct)` on each query.
- `onager` uses `onager_pth_dijkstra` with BIGINT IDs and DOUBLE weights, directed.
- `cached` aggregates and transfers lists to `petgraph_build_graph_list` then queries `@bench`.
- `networkx` fetches the table into Python, builds a `DiGraph` and reuses it.

A zero build value denotes work included in each query. Only `cached` and
`networkx` reuse a graph. Timing therefore measures these user-facing workflows.
At 1,000 nodes a reused NetworkX graph beats rebuilding from lists on repeat
queries. At 50,000 nodes the named graph has the lowest repeat median but a higher
first cost than both SQL inputs. The fixture is a sparse DAG and has no duplicate
edges. There is no throughput or general algorithm ranking implied here.

## Vectorized cache construction and independent checks

```sh
taskset -c 6 .venv-bench/bin/python benchmarks/build_graph.py "$PETGRAPH_EXTENSION" > build.json
python3 benchmarks/build_summary.py < build.json
.venv-bench/bin/python benchmarks/check_networkx.py "$PETGRAPH_EXTENSION"
```

[Paired samples](build_samples.json) use the 50,000-node fixture above in one DuckDB
2.0.1 session. Both arms use the same binary, a different build from the earlier
four-arm experiment. Each pair starts with a resident table and constructs fresh
graphs. The first two pairs warm up both orders. Across the next eight alternating
pairs the median total build took 48.97 ms with three lists via SET VARIABLE
and 4.25 ms with `petgraph_cache`. The SET step alone took a median 13.54 ms.
Including the first Dijkstra query and fetching all rows, medians were 55.72 and
10.91 ms. Distance verification and graph removal occur outside the timers.
These numbers compare the full input paths including SQL aggregation.

NetworkX 3.7 checks use 60 seeded directed graphs with a cycle backbone. For
681 nodes per metric the script checks outward closeness scaled by `1/(n-1)`,
ordered-pair betweenness on the simple undirected projection and incoming
eigenvector scores with the extension's scaling. Weighted Louvain sums reciprocal
weights. NetworkX evaluates both partitions at resolution 1. The extension scored
higher on 4 graphs, tied within 1e-10 on 48 and scored lower on 8. Mean modularity
difference was -0.000685. Equal quality does not imply identical partitions.

## Million-edge cache

```sh
taskset -c 6 python benchmarks/million.py /absolute/path/to/petgraph_ext.duckdb_extension
```

Linux amd64, DuckDB 2.0.1, one thread, five fresh Python processes pinned to
logical CPU 6. [Raw samples and binary SHA-256](million_samples.json). Each
of 500,000 integer nodes points to offsets 1 and 10 modulo 500,000 with costs
2 and 3. Each of six Dijkstra queries per process checks cardinality, unique IDs,
range and every distance from zero against `3*(node//10)+2*(node%10)`.

| Metric | Median |
|---|---:|
| SQL generation, list aggregation and cache insertion | 65.90 ms |
| First Dijkstra including SQL validation | 53.27 ms |
| Paired build plus first query | 118.69 ms |
| Repeat including validation, 25 pooled queries | 47.71 ms |
| Estimated registered bytes | 44,040,429 |
| Whole-process peak RSS, Linux ru_maxrss | 204,692 KiB |

Startup and extension loading are outside timing. The paired median uses each
process's sum. The cache estimate excludes transient allocations. Peak RSS includes
Python, DuckDB, query validation and temporary buffers. Removing the graph resets
registry usage to zero in each run. RSS may remain elevated. These numbers describe
this synthetic graph and binary only.

## Row input and peak memory

```sh
taskset -c 6 python benchmarks/memory_runs.py /path/to/old/petgraph_ext.duckdb_extension /path/to/new/petgraph_ext.duckdb_extension
```

[Raw measurements](memory_samples.json) compare the preceding `bbc77aa` binary
with the staged builder on Linux amd64 and DuckDB 2.0.1. Each arm ran in eight
fresh single-thread processes. The starting arm rotated every round. The graph
is the same million-edge ring with shortcuts described above. The row arm knows
the expected count, so timing includes begin, append, and finish without a separate
count scan. Each graph run verifies every shortest distance and node coverage once.

| Arm | Build ms | Peak through build MiB | Peak through one checked query MiB |
|---|---:|---:|---:|
| SQL list length only | 16.25 | 102.80 | n/a |
| Previous INTEGER list cache | 69.48 | 171.34 | 189.19 |
| Direct list to graph | 67.19 | 156.14 | 189.21 |
| Row input | 60.80 | 121.34 | 154.59 |

All figures are medians. Linux `ru_maxrss` includes Python, DuckDB, the extension
and all earlier phases. Stage peaks cannot be added or used to assign exact bytes
to individual allocations. The list-length control creates no graph. Removing the
Rust edge buffer reduced build peak, while the peak through one checked query
remained essentially unchanged for list input. Row input reduced the two peaks
by 29.18% and 18.29% relative to the previous list path. The sample does not
cover typed IDs, multiple writers or a separate SQL count pass.

## Node index and CSR experiments

```sh
cargo build --locked --release --example layout_probe
cargo test --locked --release --example layout_probe
taskset -c 6 python benchmarks/layout_runs.py /path/to/old/petgraph_ext.duckdb_extension /path/to/new/petgraph_ext.duckdb_extension target/release/examples/layout_probe
```

Use the actual Cargo target directory if overridden. [All 32 samples](layout_samples.jsonl)
include binary SHA-256 digests. Each scale uses four rotating rounds with a fresh
Linux amd64 process per arm on logical CPU 6. The directed graph has two arcs per
node, offset 1 with cost 2 and offset 10 with cost 3, wrapping at the node count.
Every run verifies the shortest distance from zero to every node. Entries below
are medians. RSS is process resident memory immediately after construction and
peak is the high-water mark through the first checked query.

### DuckDB extension

DuckDB 2.0.1, one thread. Both versions use begin, append and finish with known
counts. Build includes SQL data generation. Query includes SQL checks for full
coverage and exact distances. The old extension is `a9cd0dd`. The new extension
uses the adaptive index. The input favors compact indexing. Shuffled or sparse
IDs may switch to hashing. Capacity-based estimates include allocated but untouched
slots and can exceed resident memory.

| Edges | Index | Build ms | RSS MiB | Checked query ms | Peak MiB | Cache estimate MiB |
|---:|---|---:|---:|---:|---:|---:|
| 1,000,000 | Two hash maps | 59.55 | 121.97 | 55.24 | 155.16 | 42.00 |
| 1,000,000 | Adaptive | 24.27 | 107.31 | 48.27 | 133.02 | 32.00 |
| 10,000,000 | Two hash maps | 915.60 | 488.29 | 765.28 | 777.36 | 560.00 |
| 10,000,000 | Adaptive | 209.98 | 382.08 | 660.05 | 635.78 | 512.00 |

### Rust storage experiment

Both petgraph backends receive the same pre-sorted, duplicate-free edge slice.
The timer excludes input generation and sorting. DiGraph preallocates exact node
and edge capacities. CSR uses `from_sorted_edges`. Input storage is dropped before
sampling RSS. Peak includes the input. Dijkstra timing excludes verification.
These arms omit DuckDB, ID maps and SQL output, so compare only within this table.

| Edges | Storage | Build ms | RSS MiB | Dijkstra ms | Peak MiB |
|---:|---|---:|---:|---:|---:|
| 1,000,000 | DiGraph | 7.34 | 28.71 | 21.76 | 62.77 |
| 1,000,000 | CSR | 6.41 | 17.40 | 20.36 | 51.34 |
| 10,000,000 | DiGraph | 75.56 | 269.03 | 315.70 | 473.70 |
| 10,000,000 | CSR | 63.13 | 154.72 | 277.98 | 359.26 |

CSR reduced resident memory in this experiment. Its sorted constructor rejects
parallel edges, as exercised by the example test. Supporting arbitrary SQL input
would also require ordering and duplicate handling. Keep CSR experimental.

## Distance queries

```sh
taskset -c 6 python benchmarks/distance_runs.py OLD_EXTENSION NEW_EXTENSION
DISTANCE_MODE=lean taskset -c 6 python benchmarks/distance_runs.py OLD_EXTENSION NEW_EXTENSION
```

[Full validation](distance_samples.jsonl) and [lean validation](distance_lean_samples.jsonl)
compare `efae28c` with the vector-backed Dijkstra implementation. Each mode runs six
alternating pairs per size in fresh Linux processes, DuckDB 2.0.1, one thread on
logical CPU 6. The same directed ring with shortcuts and contiguous INTEGER IDs
as the index experiment is built before timing. Results are medians. Both modes
check row count, ID range and each distance against `3*(node//10)+2*(node%10)`.
Full validation also checks `count(distinct node)` for uniqueness. Lean validation
omits that aggregate. Query time includes SQL execution and checks. Peak is whole
process RSS through that query, including graph construction and DuckDB buffers.

| Edges | Validation | Old ms | New ms | Speedup | Old peak MiB | New peak MiB |
|---:|---|---:|---:|---:|---:|---:|
| 1,000,000 | Full | 46.72 | 24.25 | 1.93x | 133.12 | 129.54 |
| 1,000,000 | Lean | 33.01 | 10.59 | 3.12x | 133.03 | 112.08 |
| 10,000,000 | Full | 620.16 | 301.73 | 2.06x | 635.69 | 597.56 |
| 10,000,000 | Lean | 442.59 | 100.75 | 4.39x | 594.42 | 421.02 |

### One target on the new extension

After the full-source query, compare pairs of queries on the same named graph.
The pair order alternates. Source is zero, near target is 100, far target is
`node_count - 1`. Full mode compares filtering all distances with a dedicated
target query. Lean mode compares projecting `weight` from `petgraph_shortest_path`
with the target query. The path function already stops early but also constructs
a path. Each comparison has its own target timings. Near-target timings include
substantial SQL overhead. No universal speedup is implied.

| Edges | Target | Filter ms | Distance ms (full run) | Path ms | Distance ms (lean run) |
|---:|---|---:|---:|---:|---:|
| 1,000,000 | near | 7.381 | 0.474 | 0.321 | 0.302 |
| 1,000,000 | far | 6.562 | 5.574 | 52.510 | 5.775 |
| 10,000,000 | near | 67.046 | 0.830 | 0.703 | 0.928 |
| 10,000,000 | far | 66.075 | 57.940 | 697.195 | 57.696 |

## Batched routes

Run `taskset -c 6 python benchmarks/routes.py EXTENSION` with assertions enabled.
[Samples](routes_samples.jsonl) include the extension hash and warm-up (trial -1).
DuckDB 2.0.1 used one thread and one process with a cached 500,000-node directed
ring and 1,000,000 edges (+1 costs 2, +10 costs 3, both modulo node count).
Six measured pairs alternate query order per case. Times cover SQL planning,
execution and fetching. Speedups divide the two medians. Construction is excluded.

| Case | Individual functions in one SQL statement (ms) | Batch (ms) | Ratio |
|---|---:|---:|---:|
| nearest | 257.144 | 27.223 | 9.45x |
| forward | 79.972 | 8.449 | 9.47x |
| reverse | 81.516 | 10.338 | 7.89x |

Nearest uses eight evenly spaced sources. The baseline groups eight single-source
outputs with `arg_min` and `min`. This graph has no nearest-source ties. Both
queries check row count, source and distance by formula in SQL. Forward uses 32
trips from zero and reverse uses 32 trips to zero. The other endpoint starts at
1 and advances by 15,625. Each baseline combines 32 `petgraph_distance` calls
with `UNION ALL`. Both arms sort by request ID and Python checks every distance
against the ring formula after timing. These are end-to-end comparisons on an
integer graph with shared endpoints. Fractional weights and unrelated pairs can
require many more searches.

## Radius queries

`taskset -c 6 python benchmarks/radius.py EXTENSION` uses the same million-edge
ring as the batched routes test. [Raw measurements](radius_samples.jsonl) cover
one DuckDB 2.0.1 process with one thread, source zero and a cached INTEGER graph.
Before timing, the script compares both ordered outputs with every expected
node and cost. Timings include SQL aggregation of count and both column sums.
Each radius has one warm-up pair (trial -1), then six alternating pairs.

| Inclusive cost | Nodes returned | Dijkstra + filter ms | Bounded ms | Ratio of medians |
|---:|---:|---:|---:|---:|
| 30 | 77 | 7.010 | 0.466 | 15.03x |
| 15,000 | 49,977 | 7.005 | 1.435 | 4.88x |
| 200,000 | 500,000 | 8.194 | 10.466 | 0.78x |

The bounded query stores its qualifying rows before output. The full scan won
when all nodes qualified. The crossover depends on graph structure and costs.

## Ranked sources

Run `taskset -c 6 python benchmarks/ranked.py EXTENSION` with assertions enabled.
[Raw samples](ranked_samples.jsonl) cover four rotating cases in each of four
rounds, each in a fresh Linux process with DuckDB 2.0.1 and one thread. The
million-edge directed ring uses eight sources spaced 62,500 nodes apart. The
first ranked query after graph construction includes SQL row counting and
checks every source and distance by the ring formula. Each process separately
checks uniqueness of `(node, rank)` after timing and peak sampling. A radius of
`-1` in the measurements denotes the unbounded function.

| K | Radius | Rows | Median ms | Build peak MiB | Query peak MiB |
|---:|---:|---:|---:|---:|---:|
| 1 | All | 500,000 | 70.05 | 107.60 | 134.42 |
| 3 | All | 1,500,000 | 189.80 | 107.66 | 149.74 |
| 8 | All | 4,000,000 | 495.97 | 107.64 | 188.00 |
| 3 | 30 | 616 | 8.39 | 107.62 | 120.03 |

Both peaks are median process high-water marks through the indicated stage,
including Python, the graph, DuckDB and query state. The radius case returns
fewer rows, so its latency measures a different request. Results apply to
INTEGER IDs on this graph. The search uses a shared queue for exact integer
costs. Rounded costs may require one traversal per distinct source.

## Service coverage

`python benchmarks/check_service.py EXTENSION` checks all 500,000 nodes and
eight individual outages per radius on the million-edge directed ring. Centers
are spaced 62,500 nodes apart. Moving to the previous center adds 6,250 shortcuts
at cost 3 each. The script checks each coverage field against the ring formula
and every outage summary against the expected counts. DuckDB 1.5.6 and 2.0.1
produced the following results. Each outage affects one center independently.

| Radius | Covered before outage | Assigned to one center | Lost | Reassigned |
|---:|---:|---:|---:|---:|
| 30 | 616 | 77 | 77 | 0 |
| 25,000 | 500,000 | 62,500 | 41,690 | 20,810 |
| 200,000 | 500,000 | 62,500 | 0 | 62,500 |

`check_networkx.py` also recomputes distances with one source disabled at a time
on randomized directed and undirected multigraphs, preserving transit nodes.

## Greedy site selection

Run `python benchmarks/check_location.py EXTENSION` with NetworkX. Seed 1617
generates 300 small multigraphs, each checked with three ID types and two
weight modes. The script compares each pick to a full rescan using NetworkX
reachability and enumerates candidate combinations for the optimum. On DuckDB
2.0.1 all 1,800 plans matched the greedy reference. Six fell below optimum.
These cases share graphs across modes and do not estimate a production rate.

```sql
FROM petgraph_max_coverage_weighted('[(1,10),(1,11),(1,12),(1,13),(2,10),(2,11),(2,14),(3,12),(3,13),(3,15)]',[],[1,2,3],2,1,[10,11,12,13,14,15],[1,1,1,1,1,1]) ORDER BY step;
```

The greedy choices 1 and 2 cover five demands. Sites 2 and 3 cover all six.
The heap uses previous marginal gains as upper bounds and repeats bounded
searches when needed. It avoids storing a dense site-by-node matrix. Heavy
overlap can force repeated searches. `check_service.py` also checks both
modes on one million edges with one existing site and three additions.

## P-median

Run `python benchmarks/check_median.py EXTENSION`. Seed 1618 generates 300
small connected multigraphs with a ring, alternating directed and undirected.
NetworkX provides forward distances. The reference recomputes every greedy
addition and single swap and enumerates all candidate subsets of size p.
Across three ID types and two demand modes, all 1,800 results matched the
reference on DuckDB 2.0.1. Swaps improved 94 plans. Six final plans exceeded
the exhaustive minimum. Cases reuse graphs across modes.

`check_service.py` checks the million-edge ring with eight weighted demands,
one fixed site and three additions from seven candidates. Both DuckDB 1.5.6
and 2.0.1 selected 187500, 312500 and 437500 at the exhaustive minimum of
375000. A separate all-node request with 68 candidates verifies the matrix
size error. These are correctness checks only.

## Exact facility selection

`check_median.py` uses the same seed 1618 graphs and NetworkX distances
for all three exact objectives. All 5,400 plans matched Python enumeration
on DuckDB 2.0.1, including lexicographic ties and subset counts. All 1,800
heuristic p-center plans passed the single-swap optimality check. Of these,
35 had a higher maximum cost than the exact solution.

`check_service.py` verifies all 35 subsets of three new sites on the
million-edge directed ring. The eight demand weights are 1 through 8 and site
0 stays fixed. Both tested DuckDB versions matched the ring formulas.

| Exact model | New sites | Objective |
|---|---|---:|
| Median | 125000, 250000, 375000 | 375000 |
| Center | 187500, 312500, 437500 | 131250 |
| Coverage at radius 30 | 312500, 375000, 437500 | 22 |

The local median plan above ties the exact minimum with different sites.
The script also checks both enumeration limits and the matrix limit.

## Capacity-constrained assignment

`python benchmarks/check_assignment.py EXTENSION` checks 150 directed and
undirected multigraphs (seed 1620), three ID representations and four radius
settings. NetworkX computes shortest paths in integer quarter units and solves
an independent `max_flow_min_cost` instance. The test checks each route,
capacity, demand balance, total flow and total cost. Equal-cost solutions may
route differently. On DuckDB 2.0.1 all 1,800 cases passed, 1,317 had shortages
and 774 split at least one demand. These categories overlap.

`check_service.py` also tests eight sites of capacity three and 16 demands of
two units on the million-edge ring. DuckDB 1.5.6 and 2.0.1 returned the same
shipments and shortfalls and rejected an oversized assignment.

| Service radius | Served | Unmet | Shipment cost |
|---|---:|---:|---:|
| Unlimited | 24 | 8 | 56 |
| 2 | 16 | 16 | 32 |

The second scenario serves fewer units. The smaller bill alone cannot show
an efficiency gain. These checks measure correctness only.

## Capacitated site selection

`check_assignment.py` also enumerates candidate subsets and solves separate
NetworkX flow networks. The 1,800 cases check original-ID tie order, selected
facilities, idle rows, capacities, unit costs, demand balance, global maximum
service and minimum cost. On DuckDB 2.0.1, 330 cases included idle sites and
1,515 had shortages. Categories overlap.

`check_service.py` uses the million-edge ring with one fixed site, seven
candidates, three additions, 16 demand nodes and radius 3. Each site can reach
only its local demand pair. On DuckDB 1.5.6 and 2.0.1 the solver examined 35
subsets and opened 125000, 250000 and 375000. It served 15 units with 17 unmet
at shipment cost 37. The script checks both search budget errors. This is a
correctness check with a small candidate set.

## Capacity-constrained outages

`check_assignment.py` removes each provider from the NetworkX transportation
network while preserving the road graph. It checks 7,200 scenarios across
three ID types, four radius settings and 150 graphs with four providers.
The reference checks maximum flow, cost and reachable demand. For movement
metrics the script compares shipment quantities from separate SQL assignments
because different optimal flows can have the same cost.

`check_service.py` uses eight sites on the million-edge ring. Each supplies two
nearby demand nodes with two units each. The figures below apply to each
independent outage on DuckDB 1.5.6 and 2.0.1.

| Radius | Capacity per site | Added unmet | Post-closure unreachable | Post-closure capacity gap | Reassigned | Cost delta |
|---:|---:|---:|---:|---:|---:|---:|
| 3 | 3 | 3 | 4 | 7 | 0 | -7 |
| 18752 | 8 | 2 | 2 | 0 | 2 | 37494 |
| 18753 | 8 | 0 | 0 | 0 | 4 | 75000 |

The previous site reaches the two demand points at distances 18752 and 18753.
These checks establish correctness at the inclusive limit. They do not measure speed.

## N-1 robust selection

`check_assignment.py` enumerates candidate subsets, independently solves the
normal minimum-cost maximum flow and removes each active provider in turn
for NetworkX maximum flow. On DuckDB 2.0.1 the 1,800 cases involved 14,100
outage solves. In 97 cases the selected subset changed from the ordinary
capacitated optimum and improved worst-case service. Cases reuse graphs
across three ID types and four radius settings.

`check_service.py` checks all 35 choices on the million-edge ring at radius 3.
The fixed site serves three units. New sites 125000, 250000 and 375000 each
serve four. Normal service is 15 at cost 37. Losing any new site leaves 11
served and 21 unmet. The smallest tied failure ID is 125000. DuckDB 1.5.6 and
2.0.1 both passed, including a workload over the N-1 evaluation limit.

## Local capacitated selection

`check_assignment.py` compares 1,800 cases to an independent NetworkX
construction and swap search. All matched the exhaustive objective, including
21 with swaps. In a separate 300 random eight-candidate, three-addition
comparison against SQL enumeration, 294 matched the objective, five served
fewer units and one cost more at equal service. NetworkX checked every
single replacement in these 300 cases. The SQL suite also includes a
12-unit example where local search serves 10 and enumeration serves 12.

`check_service.py` checks a million-edge ring on DuckDB 1.5.6 and 2.0.1.
Seven candidates and three additions yielded 30 evaluations, no swaps,
15 served, 17 unmet and cost 37. The timing workload below is separate.

Run each sample from the repository root with a fresh Linux process.

```sh
for trial in 1 2 3 4 5; do
  for n in 32 64 128 256; do
    taskset -c 6 python benchmarks/cap_local.py "$EXT" "$n" || exit 1
  done
done
```

DuckDB 2.0.1, one thread, CPU 6. The graph is a cached undirected unit ring of
10,000 vertices and 10,000 edges. Open four sites of capacity 16 from evenly
spaced candidates, with 32 evenly spaced demands of two units each. One warmup
precedes one timed SQL execution through fetchall per process, including the
shortest paths and allocations. Graph construction is outside the timer.
Peak RSS is Linux process ru_maxrss through result validation, including
Python, DuckDB, graph construction, the exact limit check and warmup.
Each row gives medians of five independent processes.

| Candidates | Possible subsets | Flow solves | ms | Peak RSS MiB |
|---:|---:|---:|---:|---:|
| 32 | 35,960 | 234 | 10.79 | 79.11 |
| 64 | 635,376 | 490 | 21.47 | 79.15 |
| 128 | 10,668,000 | 1,002 | 42.36 | 79.34 |
| 256 | 174,792,640 | 2,026 | 81.75 | 79.72 |

All runs served 64 units at cost 40,000 and accepted zero swaps. Additional
passes can cost more on other inputs. The exact solver rejected the subset
count in each size, so these timings support no speedup claim. The
[raw samples](cap_local_samples.jsonl) record the extension SHA-256.

## Local N-1 selection

`check_assignment.py` independently scores greedy additions and single swaps
with NetworkX, without early rejection. All 1,800 small cases matched, including
three with accepted swaps. For 300 further eight-candidate, three-addition
instances, 297 matched the SQL exhaustive objective. Two had lower guaranteed
service and one had lower normal service at equal guaranteed service. NetworkX
checked the local solution and all single replacements on each instance.
`check_service.py` checks a separate million-edge ring on DuckDB 1.5.6 and
2.0.1. Both solvers served 15 normally and 11 in the worst outage, with 21 unmet.

For timings, run `taskset -c 6 python benchmarks/cap_local.py "$EXT" 256 n1`
with 32, 64, 128 and 256, in order, for five rounds in separate processes.
The 10,000-node undirected unit ring has 32 evenly spaced demands of two units.
Choose four sites. Every fourth candidate starting at index zero has capacity
16 and the rest have capacity 8. All four chosen sites have capacity 16.
Normal service is 64 units, worst service is 48. All samples had zero swaps.

DuckDB 2.0.1, CPU 6, one thread. Each process builds the graph, checks the
exact combination limit, warms up once and times a second SQL call through
fetchall, including shortest paths and assignment. Values are medians of five
processes. Peak RSS includes Python, DuckDB, construction and warmup. Full
outages count the failures implied by the same proposals without pruning.

| Candidates | Proposals | Pruned | Actual outages | Full outages | ms | Peak RSS MiB |
|---:|---:|---:|---:|---:|---:|---:|
| 32 | 234 | 159 | 340 | 748 | 7.01 | 79.15 |
| 64 | 490 | 327 | 746 | 1,580 | 14.16 | 79.29 |
| 128 | 1,002 | 663 | 1,555 | 3,244 | 28.06 | 79.42 |
| 256 | 2,026 | 1,335 | 3,176 | 6,572 | 56.17 | 79.78 |

[Raw samples](n1_local_samples.jsonl) include the extension SHA-256. The
unpruned count gives a work comparison only. A separate unpruned executable
was not timed. Capacities differ from the ordinary local benchmark.

### Paired single and double exchange runs

Run `taskset -c 6 python benchmarks/two_swap.py EXTENSION REP` with REP from 1
through 6 in fresh Linux processes. Each process compares both methods in
alternating order on the same 300 seeded eight-choose-three graphs per model.
Each mode warms one full batch, then times 300 execute/fetchall calls including
inline graph parsing. DuckDB 2.0.1, one thread. `two_swap_samples.jsonl` records
24 batches with the binary hash and cumulative process high-water RSS in KiB.

| Model | Moves | Proposals per batch | Outage solves | Median batch ms |
|---|---|---:|---:|---:|
| Capacity | Single | 11145 | 0 | 127.08 |
| Capacity | Single and double | 20415 | 0 | 171.03 |
| N-1 | Single | 11025 | 17089 | 125.22 |
| N-1 | Single and double | 20160 | 27435 | 140.34 |

`check_assignment.py` evaluates every three-site combination with NetworkX.
Double exchanges closed all six ordinary and three N-1 objective gaps on this
seed. The SQL suite separately exercises a remaining local optimum. Large
candidate pools may exceed the double-pass budget even when singles fit.

### Deterministic multistart versus two-site exchanges

Run `taskset -c 6 python benchmarks/multistart.py EXTENSION REP` for REP 1
through 6 in separate Linux processes. Each uses DuckDB 2.0.1 with one thread,
100 seeded 12-choose-4 problems with 16 demand nodes, and an untimed exact
reference. Alternate mode order, warm a full batch, then time a second batch
including inline graph parsing, column lookup and fetching results. All 24
batches, warm times, cumulative process peak KiB and the release binary SHA-256
are in `multistart_samples.jsonl`.

| Model | Mode | Exact objective matches | Proposals | Complete hits | Bound hits | Outage solves | Median batch ms |
|---|---|---:|---:|---:|---:|---:|---:|
| capacitated | 2swap | 100 | 24888 | 0 | 0 | 0 | 182.33 |
| capacitated | multistart | 100 | 257776 | 220070 | 0 | 0 | 293.06 |
| robust | 2swap | 100 | 24488 | 0 | 0 | 32157 | 95.42 |
| robust | multistart | 100 | 254504 | 34977 | 173717 | 83611 | 243.08 |

Both modes matched all 100 objectives per model on this seed. Extra starts
increased elapsed time in all six runs per model. Cache hits count proposals,
not saved milliseconds. `check_assignment.py` independently enumerates the
300 eight-choose-three problems with NetworkX. `test/sql/petgraph.test`
includes a six-site example where restarts help, plus two numberings of a
nine-site example showing that even multistart can miss the optimum.

### Service-based versus cyclic starts

Run `taskset -c 6 python benchmarks/multistart.py EXTENSION REP diverse`
for REP 1 through 6 in separate processes. The optional flag pairs `_multistart`
with `_diverse` on the same 100 seeded 12-choose-4 graphs per model. The script
checks the `_2swap` lower bound and `_exact` upper bound outside the timed
region. Each mode warms a full batch and alternates position across processes.
Timing includes parsing, execution, column lookup and fetching all rows.
Linux, DuckDB 2.0.1, one thread. `diverse_samples.jsonl` contains all 24
batches with SHA-256, warmup and cumulative process high-water RSS in KiB.

| Model | Mode | Exact matches | Starts | Proposals | Complete hits | Bound hits | Outage solves | Median batch ms |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| capacitated | multistart | 100 | 900 | 257776 | 220070 | 0 | 0 | 295.27 |
| capacitated | diverse | 100 | 354 | 92318 | 65705 | 0 | 0 | 210.98 |
| robust | multistart | 100 | 900 | 254504 | 34977 | 173717 | 83611 | 246.52 |
| robust | diverse | 100 | 358 | 93450 | 5620 | 58557 | 43779 | 135.94 |

All six paired times favored service-based starts for both models on this
sample. The timings include all effects of changing the starting sets and
skipping duplicates. They cannot isolate the cost of each ranking.

`python benchmarks/check_relabel.py EXTENSION` assigns 300 distinct labelings
to each of two synthetic nine-candidate networks. The first duplicates three
broad service regions. Cyclic starts miss the 24-unit objective seven times.
The second duplicates the three complementary sites. Both methods always serve
42 on this sample. Service-based starts match the exact objective in all 600
labelings, including reversed input order. These are two underlying networks.
`check_assignment.py` also checks 300 eight-choose-three cases per objective
against independent NetworkX enumeration.

## Packed multigraph CSR experiment

`examples/csr_probe.rs` compares an immutable outgoing adjacency index with
petgraph 0.8.3 `Graph<(), f64>` in a standalone Linux process. Both use
rustworkx-core 0.18.1 Dijkstra with the same dense f64 score representation,
visit bitmap and adjacency order. The extension now shares the packed implementation as an opt-in backend. The measurements below predate SQL integration.

```sh
cargo test --locked --release --example csr_probe --example layout_probe
cargo build --locked --release --example csr_probe
taskset -c 6 python3 benchmarks/csr_runs.py run target/release/examples/csr_probe > runs.jsonl
python3 benchmarks/csr_runs.py summary runs.jsonl
python3 benchmarks/csr_runs.py summary benchmarks/csr_samples.jsonl
```

Use a free logical CPU and adjust the binary path for a custom CARGO_TARGET_DIR.
The recorded run used WSL2, i5-14600K, CPU 6, rustc 1.100.1, release LTO.
The shared host had other workloads. Each of four rounds rotates case order
and alternates backend order. Each of 64 child processes builds once and
computes all distances from node zero twice. Each row records the binary hash.

Inputs are pre-indexed rings with four records per node, including two parallel
unit steps of costs 2 and 5, a jump of ten costing 3 and one zero-weight loop.
Ordered input groups rows by source. Shuffled input uses a fixed permutation
of exactly the same edge records. Both paths validate the input inside build
time. Input generation, shuffling, ID encoding, SQL and output conversion are
excluded. The check after each query covers every distance. For directed graphs
the expected cost at x is `3*(x/10) + 2*(x%10)` with integer division. For
undirected graphs fold x to `min(x,n-x)` and use the cheaper of walking the
remainder and taking one extra jump then walking back. All sizes divide by ten.

Packed rows use u32 offsets, u32 destinations and separate f64 weights.
Prefix sums are checked. Filling backwards preserves reverse insertion order.
Undirected edges expand to two traversal arcs except for self-loops. In this
fixture one quarter of input edges are loops, so the undirected memory savings
may shrink on loop-free graphs. Traversal arc IDs are local offsets. There is
no incoming index for directed graphs or shared edge identity across an
undirected pair. The external dictionary round-trip is a standalone test.

Medians below use milliseconds and MiB. Total is the median of each run's
build plus first query. RSS is sampled after releasing the input. Peak is the
cumulative process high-water mark through construction including the input.
First-query peaks matched build peaks here. Raw samples include input and both
query peaks. The repeated query follows full validation of the first answer.

| Nodes | Direction | Input | Backend | Build | First | Total | Repeat | RSS | Peak |
|---:|---|---|---|---:|---:|---:|---:|---:|---:|
| 250000 | directed | ordered | graph | 8.95 | 4.5 | 13.48 | 4.06 | 26.79 | 41.96 |
| 250000 | directed | ordered | csr | 7.36 | 3.62 | 10.96 | 3.28 | 14.44 | 29.58 |
| 250000 | directed | shuffled | graph | 9.6 | 28.09 | 37.69 | 25.76 | 26.78 | 41.98 |
| 250000 | directed | shuffled | csr | 11.13 | 5.6 | 16.77 | 5.2 | 14.38 | 29.59 |
| 250000 | undirected | ordered | graph | 8.58 | 5.65 | 14.23 | 5.32 | 26.78 | 41.99 |
| 250000 | undirected | ordered | csr | 10.79 | 4.59 | 15.38 | 4.22 | 22.97 | 38.07 |
| 250000 | undirected | shuffled | graph | 9.58 | 38.15 | 47.75 | 35.37 | 26.79 | 42.0 |
| 250000 | undirected | shuffled | csr | 22.77 | 9.49 | 32.26 | 9.14 | 22.97 | 38.1 |
| 2500000 | directed | ordered | graph | 90.53 | 44.24 | 134.77 | 43.86 | 249.94 | 402.47 |
| 2500000 | directed | ordered | csr | 79.41 | 37.3 | 116.81 | 37.16 | 126.01 | 278.46 |
| 2500000 | directed | shuffled | graph | 182.12 | 474.06 | 656.18 | 468.21 | 249.98 | 402.45 |
| 2500000 | directed | shuffled | csr | 358.4 | 59.81 | 419.08 | 59.23 | 126.0 | 278.45 |
| 2500000 | undirected | ordered | graph | 90.9 | 58.11 | 148.93 | 57.7 | 249.97 | 402.46 |
| 2500000 | undirected | ordered | csr | 121.86 | 47.18 | 169.08 | 47.09 | 211.81 | 364.33 |
| 2500000 | undirected | shuffled | graph | 185.92 | 602.03 | 785.89 | 600.82 | 249.95 | 402.47 |
| 2500000 | undirected | shuffled | csr | 652.44 | 100.49 | 752.94 | 100.31 | 211.85 | 364.34 |

All four runs at each size favored Graph for ordered undirected build plus first
query. Packed CSR won that combined measure in the other six cases. Scattered
input makes the baseline follow scattered edge links. CSR pays more during
construction to group those links. The topology still has local neighbors even
after shuffling. These results support a read-heavy opt-in trial, with separate
testing on nonlocal topologies and staged construction before any default change.

## Named CSR SQL benchmark

Run with Linux DuckDB 2.0.1 and a release extension. Set `EXT` to its path.

```sh
python3 benchmarks/check_csr.py "$EXT"
for rep in 1 2 3 4; do
  modes='graph csr'
  case "$rep" in 2|4) modes='csr graph' ;; esac
  for n in 250000 2500000; do
    for order in ordered shuffled; do
      for mode in $modes; do
        taskset -c 6 python3 benchmarks/csr_sql.py "$EXT" "$mode" "$order" "$n" "$rep" || exit 1
      done
    done
  done
done > runs.jsonl
python3 benchmarks/csr_sql_summary.py runs.jsonl
```

The recorded `csr_sql_samples.jsonl` has 32 fresh processes, alternating layout
order across four rounds, one DuckDB thread, CPU 6 on shared WSL2. The input
is a materialized INTEGER edge table with four directed records per node as
in the standalone test. Shuffling uses `ORDER BY hash(i),i` before timing.
Build includes list aggregation, ID interning and publication. First and repeat
measure two complete source-zero Dijkstra queries including SQL aggregation,
checking every distance and fetching the aggregate. A separate identity check
verifies distinct IDs and bounds. Point then queries the last node. No Python
transfer of all result rows is timed. Source table creation, connection startup
and extension loading are excluded. Total is the median of per-run build plus
first. Cache is logical storage. Peak is process VmHWM through the first query,
including input preparation. All times are milliseconds and memory is MiB.

| Edges | Order | Backend | Build | First | Total | Repeat | Point | Cache | Peak |
|---:|---|---|---:|---:|---:|---:|---:|---:|---:|
| 1000000 | ordered | graph | 29.14 | 7.69 | 36.65 | 7.53 | 5.27 | 27.26 | 158.69 |
| 1000000 | ordered | csr | 29.75 | 6.58 | 36.4 | 6.12 | 3.99 | 14.77 | 159.02 |
| 1000000 | shuffled | graph | 80.98 | 47.32 | 128.02 | 47.06 | 50.38 | 29.39 | 192.51 |
| 1000000 | shuffled | csr | 59.08 | 20.9 | 80.77 | 22.08 | 15.07 | 16.9 | 191.9 |
| 10000000 | ordered | graph | 279.59 | 67.62 | 347.22 | 69.35 | 45.88 | 287.88 | 873.53 |
| 10000000 | ordered | csr | 301.97 | 59.52 | 361.49 | 58.95 | 35.21 | 150.98 | 882.83 |
| 10000000 | shuffled | graph | 1973.02 | 730.03 | 2685.84 | 775.05 | 756.13 | 304.88 | 1165.09 |
| 10000000 | shuffled | csr | 1777.11 | 453.61 | 2219.58 | 442.94 | 377.94 | 167.98 | 1160.7 |

The 10M ordered input took longer to build and query once with CSR in every
pair. Both shuffled sizes favored CSR on the combined measure. At 1M ordered
the combined times overlapped. Cache estimates shrink substantially while
peak process memory stays similar. First-seen ID encoding changes node locality
for shuffled input and full queries emit sorted business IDs. The standalone
pre-indexed measurements use a different shuffle and omit those costs.


## CSR build memory

The paired test compares the CSR builder in `6f831ff` with the replay builder.
Both use `csr_sql.py`, DuckDB 2.0.1, release builds with Rust 1.100.1 on shared
WSL2 (i5-14600K), CPU 6 and one thread. Each process constructs a fresh
10M-edge directed INTEGER graph on 2.5M nodes. Input materialization is outside
build time and inside the memory high-water mark. The source table stays live.
Round zero warms up each configuration. Four measured rounds alternate AB/BA.
The SQL checks every distance, then independently checks node coverage.

Set OLD and NEW to the corresponding extension paths. To reproduce the run:

```sh
for rep in 0 1 2 3 4; do
  for order in ordered shuffled; do
    set -- "$OLD" "$NEW"
    case "$rep" in 2|4) set -- "$NEW" "$OLD" ;; esac
    for ext in "$@"; do
      taskset -c 6 python3 benchmarks/csr_sql.py "$ext" csr "$order" 2500000 "$rep" || exit 1
    done
  done
done > paired.jsonl
sha256sum "$OLD" "$NEW"
# Supply the two hashes in the same order for a fresh run.
python3 benchmarks/csr_replay_summary.py paired.jsonl "$OLD_SHA" "$NEW_SHA"
```

Recompute the archived medians with these commands:

```sh
python3 benchmarks/csr_replay_summary.py benchmarks/csr_replay_initial.jsonl 9d4903af979d7388c6b565d1f686c30de76a2bf36cf237840ed2225b0f577967 3d67185385d35071d2e0063fbb78871787a549be532b4ae70726b76baccac54d
python3 benchmarks/csr_replay_summary.py benchmarks/csr_replay_samples.jsonl 9d4903af979d7388c6b565d1f686c30de76a2bf36cf237840ed2225b0f577967 d852de71a8b1a92270f668d026064410dedb3577c7e83f445542d0bdda6bc778
```

The preliminary `csr_replay_initial.jsonl` used degree counting and index
compaction without the span probe. Its shuffled median build time rose from
1906.60 to 2674.12 ms, while build peak fell from 1153.64 to 996.85 MiB.
The final run below has its own interleaved baseline. It measures all changes
together. The batches cannot isolate the effect of the probe.

Times in ms, memory in MiB. RSS is sampled after publication. Peaks are cumulative
process VmHWM through build or first query. Cache is estimated graph storage.

| Order | CSR | Build | First | Total | Repeat | Point | Cache | Build RSS | Build peak | First peak |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| ordered | old | 296.37 | 60.22 | 356.58 | 60.05 | 36.29 | 150.98 | 730.20 | 882.67 | 882.67 |
| ordered | new | 294.70 | 59.29 | 353.99 | 59.19 | 38.50 | 150.98 | 730.12 | 739.46 | 749.70 |
| shuffled | old | 1674.56 | 452.76 | 2118.21 | 433.30 | 367.55 | 167.98 | 1008.01 | 1160.50 | 1160.50 |
| shuffled | new | 2401.77 | 399.36 | 2802.83 | 392.37 | 394.23 | 149.51 | 995.11 | 995.11 | 1014.50 |

Build peak fell in all eight measured pairs. Ordered build times overlapped.
On shuffled input, replay reduced the median build peak by 14.3% but increased
build time by 43.4% and build plus first query by 32.3%. Repeated full-source
queries took 9.4% less time. The point query took 7.3% longer. Ordered point
queries also had a higher median, with overlapping ranges. For frequent rebuilds,
benchmark the actual input order before switching layouts. These results cover
one synthetic graph family and do not establish typed ID or undirected timings.

## Direct ID-offset CSR build

The replay builder still resolved node IDs through slots on shuffled input.
The next change adds `Forward::Offset` for a complete contiguous ID range. CSR
samples the first 33 source IDs when there are at least 4,096 edges. If one is
outside `0..=16`, it checks the full span and stops once the span exceeds half
the edge count. A bounded span whose bitset records every ID uses direct offset
mapping. Missing IDs fall back to the append-only builder, so no phantom nodes
are created. Direct mapping avoids the forward slot table and uses arithmetic
`id - base` for every replay lookup; internal node order is ascending business
ID order. BIGINT and VARCHAR dictionaries that already encode `1..=n` can use
the same path. The lookup arms are specialized so the ordinary append-only
ordered path does not pay an extra per-edge enum dispatch.

Reproduce the final paired sample with a release extension for `2829acd`
(`d852de71...`) and the current build:

```sh
for rep in 0 1 2 3 4; do
  for order in ordered shuffled; do
    set -- "$OLD" "$NEW"
    case "$rep" in 2|4) set -- "$NEW" "$OLD" ;; esac
    for ext in "$@"; do
      taskset -c 6 python3 benchmarks/csr_sql.py "$ext" csr "$order" 2500000 "$rep" || exit 1
    done
  done
done > direct.jsonl
python3 benchmarks/csr_replay_summary.py benchmarks/csr_direct_samples.jsonl \
  d852de71a8b1a92270f668d026064410dedb3577c7e83f445542d0bdda6bc778 \
  b8d5652f03cba6f2242f7be19625e776ad8bf5c137fd4259e8213cb776fde8cf
```

The archived run has 20 fresh processes on DuckDB 2.0.1, one thread, CPU 6,
WSL2 on an i5-14600K. Four measured rounds alternate old/new after a warm-up
round. The shared host had concurrent work, so absolute times are higher than
earlier runs; paired ratios are the useful result. Memory is sampled RSS and
cumulative VmHWM, in MiB; cache is deterministic estimated graph storage.

| Order | CSR | Build | First | Total | Repeat | Point | Cache | Build peak | First peak |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| ordered | old | 417.63 | 81.80 | 499.44 | 78.90 | 47.11 | 150.98 | 739.48 | 749.66 |
| ordered | new | 422.52 | 86.26 | 508.78 | 80.16 | 49.01 | 150.98 | 739.52 | 749.70 |
| shuffled | old | 3844.27 | 562.48 | 4406.75 | 586.45 | 648.48 | 149.51 | 972.79 | 992.37 |
| shuffled | new | 1358.52 | 116.96 | 1475.48 | 109.57 | 78.67 | 133.51 | 974.21 | 994.04 |

On shuffled 10M-edge input, direct mapping reduced median build time by 65%
(2.83×), first query by 79% (4.81×), repeat query by 81% (5.35×), and point
query by 88% (8.24×). Build plus first query fell 67% (2.99×). Estimated cache
fell from 149.51 to 133.51 MiB because the forward slot table disappeared and
the reverse ID vector no longer carries excess growth capacity. Process peak
medians overlapped; the input table dominates VmHWM. Ordered
medians were within run variation. The comparison combines the direct layout,
sorted internal order, and specialized lookup; it does not isolate each
contribution. Only this synthetic directed INTEGER graph was timed at scale;
typed and undirected direct layouts are covered by correctness tests.
