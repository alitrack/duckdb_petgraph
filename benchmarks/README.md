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
