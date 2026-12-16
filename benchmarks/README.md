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
