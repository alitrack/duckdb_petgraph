# duckdb_petgraph

DuckDB extension for graph algorithms, powered by the [petgraph](https://github.com/petgraph/petgraph) Rust crate. Run PageRank, betweenness centrality, closeness centrality, eigenvector centrality, SCC, Louvain community detection, topological sort, cycle detection, shortest path, connected components, and MST directly in SQL — no external graph database required.

## Quickstart

```sql
LOAD 'petgraph_ext.duckdb_extension';

-- 1. Shortest path (A*)
SELECT * FROM petgraph_shortest_path('[(0,1,2.5),(1,2,1.0),(0,2,5.0)]', 0, 2);
-- → (path VARCHAR, weight DOUBLE): path='[0,1,2]', weight=3.5

-- 2. Build a cached graph for repeated queries
SELECT * FROM petgraph_build_graph('my_graph', '[(0,1,2.5),(1,2,1.0)]', 1);
-- 3. Query cached graph by name (zero re-parsing)
SELECT * FROM petgraph_shortest_path('@my_graph', 0, 2);
SELECT * FROM petgraph_pagerank('@my_graph', 0.85, 20);
```

### Feeding data from DuckDB tables

**One SQL statement for weighted PageRank**

```sql
SELECT unnest(petgraph_pagerank_list(
    list({src: src, dst: dst, weight: w}), 0.85, 100
), recursive := true)
FROM (VALUES (10,20,2), (20,30,3), (10,30,10)) edges(src,dst,w);
```

The scalar function accepts a list of structs (`src INTEGER, dst INTEGER, weight DOUBLE`)
and returns a list of structs (`node INTEGER, score DOUBLE`). For unweighted edges use
`weight: 1`. Use the typed entry points below for larger IDs. DuckDB
converts numeric weights to DOUBLE. Each group materializes one directed graph in
memory. Add `GROUP BY` to rank independent graphs. An empty or NULL list returns `[]`.

Both PageRank interfaces use weighted outgoing probabilities. Parallel edges contribute
individually. Nodes with zero outgoing weight redistribute their mass uniformly.
Weights and outgoing sums must be finite and nonnegative. Use alpha in [0,1] and a
positive iteration count. Earlier versions ignored edge weights in PageRank.

**Cache directly from an edge table**

```sql
SELECT petgraph_cache(list({src:src, dst:dst, weight:w}), 'routes6', 1)
FROM (VALUES (1,2,3), (2,3,5), (1,3,10)) edges(src,dst,w);
SELECT * FROM petgraph_dijkstra('@routes6', 1) ORDER BY node;
SELECT * FROM petgraph_drop_graph('routes6');
```

`petgraph_cache` returns the number of edges. Use 1 for directed and 0 for
undirected. Supply a nonblank name and a nonempty list with finite weights.
The volatile scalar consumes typed vectors during execution. Run it as a separate
statement and consume its result before referring to the graph. An unused expression
may be skipped. Each successful row replaces its name in the process-wide registry.
Use distinct names across groups and connections. Writes survive rollback and a
later failing row does not undo earlier writes. Drop graphs when finished.

**Reuse precomputed column lists**

```sql
CREATE TABLE edges AS SELECT * FROM (VALUES (0,1,2.5), (1,2,1.0)) t(src, dst, weight);
SET VARIABLE e = (SELECT {n: count(*)::INTEGER, src: list(src), dst: list(dst),
                          w: list(weight::DOUBLE)} FROM edges);
SELECT * FROM petgraph_build_graph_list('g', getvariable('e').n,
    getvariable('e').src, getvariable('e').dst, getvariable('e').w, 1);
SELECT * FROM petgraph_shortest_path('@g', 0, 2);
SELECT * FROM petgraph_pagerank('@g', 0.85, 20);
```

Each lookup shares the stored graph and node maps. The registry is process-local.
All three lists must have exactly the declared length, with no NULL elements.

**string_agg (for quick inline use)**

```sql
CREATE TABLE edges AS SELECT * FROM (VALUES (0,1,2.5), (1,2,1.0)) t(src, dst, weight);

SELECT * FROM petgraph_build_graph(
    'g',
    (SELECT '[' || string_agg('(' || src || ',' || dst || ',' || weight || ')', ',') || ']' FROM edges),
    1
);
```

### BIGINT and VARCHAR node IDs

Use the same type for both endpoints and the source parameter. Keep numeric keys
as signed BIGINT throughout ingestion. Converting through DOUBLE can merge adjacent
IDs above 2^53. VARCHAR uses exact bytes and retains leading zeros.

| Input | Direct weighted PageRank | Direct Dijkstra | Dictionary for other queries |
|---|---|---|---|
| BIGINT | `petgraph_pagerank_bigint_list` | `petgraph_dijkstra_bigint_list` | `petgraph_encode_bigint` |
| VARCHAR | `petgraph_pagerank_varchar_list` | `petgraph_dijkstra_varchar_list` | `petgraph_encode_varchar` |

The direct calls take `(edges, alpha, iterations)` or `(edges, source)` and return
the original node type with a DOUBLE score or distance. Each group is independent.

```sql
SELECT * FROM (
SELECT tenant, unnest(petgraph_dijkstra_varchar_list(
    list({src:a, dst:b, weight:w}), start_id
), recursive := true)
FROM (VALUES ('A','001','001','1',2), ('A','001','1','杭州',3),
             ('B','001','001','杭州',9)) e(tenant,start_id,a,b,w)
GROUP BY tenant, start_id
) ranked ORDER BY tenant, distance;
```

### Named graphs with original IDs

Create the graph once and use the original business keys in subsequent queries.
The registry owns the dictionary. No SQL variable is required.

```sql
SELECT petgraph_cache_varchar(
    list({src:a, dst:b, weight:w}), 'routes', 1
) AS edge_count
FROM (VALUES ('001','1',2), ('1','杭州',3)) e(a,b,w);

SELECT * FROM (
    SELECT unnest(petgraph_dijkstra_varchar('@routes','001'), recursive := true)
) distances ORDER BY distance;

SELECT unnest(petgraph_pagerank_varchar('@routes',0.85,100), recursive := true);
SELECT * FROM petgraph_drop_graph('routes');
```

The example returns distances 0, 2 and 5 for `001`, `1` and `杭州`. Replace
`varchar` with `bigint` throughout for signed 64-bit IDs. Each read returns a list
of structs. Component and community numbers are integers local to that result.

| Operation | VARCHAR example | Direction |
|---|---|---|
| Store or replace | `petgraph_cache_varchar(edges, name, directed)` | 1 directed, 0 undirected |
| Read edges | `petgraph_edges_varchar('@g')` | Either |
| Shortest distances | `petgraph_dijkstra_varchar('@g', source)` | Either |
| Weighted PageRank | `petgraph_pagerank_varchar('@g', alpha, iterations)` | Directed |
| Strong components | `petgraph_scc_varchar('@g')` | Directed |
| Louvain | `petgraph_louvain_varchar('@g')` | Undirected projection of directed input |
| Connected components | `petgraph_connected_components_varchar('@g')` | Undirected |

Each lookup holds the graph and its matching dictionary together through output.
Separate lookups can observe different versions. All ID types share one process-wide
namespace. A successful replacement also replaces the dictionary. A failed row
leaves the previous graph intact. Use `petgraph_list_graphs()` and
`petgraph_drop_graph('g')` for all types. Cache changes are outside SQL transactions.
Use matching typed readers. Integer-only readers cannot decode these names.

SCC uses iterative Kosaraju traversal to support deep graphs. Component numbers
can differ from earlier releases even for the same partition.

### Opt-in packed CSR for distance queries

Use `petgraph_cache_csr(edges, name, directed)` for INTEGER IDs, or append
`_bigint` or `_varchar` to the builder and query names for typed IDs. Pass 1
for directed or 0 for undirected edges. Parallel edges, loops and zero costs
are preserved. The builder requires a nonempty list of finite nonnegative
weights and returns the original edge count.

```sql
SELECT petgraph_cache_csr_varchar([
  {src:'001',dst:'杭州',weight:9},
  {src:'001',dst:'杭州',weight:0},
  {src:'杭州',dst:'1',weight:3}
], 'metro', 0);
SELECT petgraph_distance_varchar('@metro','1','001') AS distance;
SELECT unnest(petgraph_dijkstra_varchar('@metro','001'), recursive := true);
```

The reverse trip costs 3. Both storage layouts support `petgraph_dijkstra`
and `petgraph_distance` on named graphs of either direction. For INTEGER IDs
use `SELECT * FROM petgraph_distance('@roads',1,2)`. The typed target functions
`petgraph_distance_bigint` and `petgraph_distance_varchar` return a scalar DOUBLE.
Typed full-source queries return lists. Unknown nodes and wrong ID types fail.

CSR is immutable. It shares the existing name registry, dictionaries, estimated
cache limit and drop operations. Undirected non-loop edges use two traversal
arcs. Budget accounting includes allocated offsets, targets and weights plus
ID indexes and dictionary storage. Temporary arrays, pinned old snapshots and
DuckDB buffers can make process memory substantially larger. A rejected
replacement leaves the previous snapshot available. Using the same name with
`petgraph_cache` switches back to the general layout. All other algorithms,
including path reconstruction, OD and PageRank, require that general layout.
CSR does not support staged append. See the [SQL comparison](benchmarks/README.md#named-csr-sql-benchmark).

### Node index storage

Each graph assigns internal node indexes in first-seen order. A vector maps those
indexes back to integer IDs. The forward index starts as an offset vector. Its
base is the first ID, or zero for an initial ID in `0..=16`. An ID below the base
or at an offset of at least `16 + 2 * current_node_count` switches that graph to
a hash map on the general build path. The transition preserves node order and
leaves gaps absent. Input order can affect performance even for dense ID sets.
BIGINT and VARCHAR graphs keep their original ID dictionaries.

CSR counts degrees while assigning IDs and replays edges into final adjacency
arrays. INTEGER uses the DuckDB list directly. BIGINT and VARCHAR reuse their
encoded edge list. No second indexed edge list is allocated. The cursor arrays
scale with node count. For at least 4,096 edges, CSR samples the first 33 source
IDs. If one is outside `0..=16`, it checks the full ID span and stops probing
once the span exceeds half the edge count. A bounded span whose every ID occurs
uses direct offset mapping: `Forward::Offset` stores only a base and length, and
internal node order follows ascending business ID order. Missing IDs fall back
to the append-only builder. Otherwise a bounded span allows preallocated slots;
after counting, excessively sparse slots are discarded and a gapless hash index
can convert to slots without renumbering. See the
[direct offset runs](benchmarks/README.md#direct-id-offset-csr-build).

See the [index and CSR experiments](benchmarks/README.md#node-index-and-csr-experiments)
for measurements on one and ten million edges. The production graph retains
parallel edges and supports incremental construction.

### Building from rows without a full edge list

For INTEGER node IDs, let DuckDB pass input chunks directly to an unpublished
builder. This avoids collecting `list(...)` and a separate Rust edge buffer.
The graph itself and both ID maps still reside in memory. The existing
`petgraph_cache` INTEGER list path also skips the Rust edge buffer.

```sql
CREATE TEMP TABLE route_input AS
SELECT * FROM (VALUES (1,2,3.0),(2,3,4.0)) e(src,dst,weight);
SET VARIABLE route_build = (
    SELECT petgraph_begin_graph('routes10', 1, count(*)) FROM route_input
);
SELECT sum(petgraph_append_edge(getvariable('route_build'),src,dst,weight))
FROM route_input;
SELECT petgraph_finish_graph(getvariable('route_build'));
SELECT * FROM petgraph_dijkstra('@routes10',1) ORDER BY node;
```

Use one handle per build. Pass a known count to skip the counting scan or use a
stable input snapshot. The expected count must be between 1 and 2147483647.
Use `0` for an undirected graph. Consume all append results with `sum`, verify
the number added and wait for all writers before finishing. You may append several
disjoint batches. Each append adds an edge, including duplicates. Counting cannot
detect a missing edge replaced by a duplicate. Parallel input can change edge order.

On any upstream SQL error, cancellation or uncertain outcome, abort and restart
from a fresh handle. Retrying an append can duplicate edges. Inspect unfinished
builds after a client disconnect and abort only handles you own.

```sql
SELECT * FROM petgraph_pending_graphs();
SELECT petgraph_abort_graph(getvariable('route_build'));
```

`finish_graph` consumes the handle even on failure. It checks the count and
failure flag, then applies the shared cache budget before swapping in the graph.
Until publication, readers see the previous graph if present. Aborting an absent
handle returns zero. Input validation errors during append mark the affected
build failed. Upstream errors may never reach the extension. Changes apply per
handle and row outside SQL transactions. Earlier side effects in a failed query
remain. The staging lock serializes append chunks. Handles are process-wide and
have no automatic expiry or ownership enforcement. Pending graphs are outside the
published cache budget. Limit concurrent builds in the host and use trusted clients.

### Managing a process-wide cache budget

Run this example in a fresh process. It sets a 256 MiB estimated storage budget.

```sql
SELECT petgraph_set_cache_limit(256 * 1024 * 1024) AS previous_limit;
SELECT petgraph_cache([{src:1,dst:2,weight:3}], 'job42_routes', 1);
SELECT * FROM petgraph_cache_stats() ORDER BY estimated_bytes DESC;
SELECT * FROM petgraph_cache_usage();
SELECT petgraph_drop_prefix('job42_') AS dropped;
SELECT * FROM petgraph_cache_usage();
```

`petgraph_cache_stats()` captures per-graph metadata at bind time. Reissue the
query for fresh data. `petgraph_cache_usage()` reports totals even when empty.
The limit defaults to zero (unlimited). `petgraph_set_cache_limit(0)` removes it.
A positive limit below current usage fails. All named graph writers check the
same budget under the registry write lock, crediting the old graph on replacement.
A rejected replacement preserves the previous graph. No eviction occurs.

Use a unique job prefix and include the separator. Prefix matching is literal,
case-sensitive and rejects the empty string. Readers may retain removed snapshots.
Changes apply process-wide per row, including across connections. A failed batch
or transaction rollback does not undo earlier changes.

The estimate includes graph vector capacities, index entry capacities, dictionary
buffers, graph names and selected fixed structures. It omits allocator overhead,
registry buckets, hash table metadata, outstanding snapshots, SQL data, scratch
space and in-flight builds. Admission happens after construction. Allow extra
memory for peak RSS. See [the million-edge run](benchmarks/README.md#million-edge-cache).

### Explicit dictionaries for integer-only algorithms

For algorithms without a typed reader, encode each graph once. The returned `nodes` list is
sorted and distinct. `edges` preserves input order, parallel edges and weights,
with one-based INTEGER endpoints. Decode node IDs with `nodes[node]`. Component
numbers and distances are not node IDs. A path string holds encoded integers.

```sql
SET VARIABLE routes = (SELECT petgraph_encode_varchar(list({src:a,dst:b,weight:w})) FROM (VALUES ('001','1',2), ('1','杭州',3)) e(a,b,w));
SELECT petgraph_cache(getvariable('routes').edges,'routes',1);
SELECT getvariable('routes').nodes[node] AS original_id, distance FROM petgraph_dijkstra('@routes',list_position(getvariable('routes').nodes,'001')::INTEGER) ORDER BY distance;
SELECT * FROM petgraph_drop_graph('routes');
```

Keep the dictionary with the exact graph it encodes. Rebuilding with different
nodes can change the indices. The SQL variable is connection-local and the named
graph is process-local. This manual `petgraph_cache` call stores only the encoded graph. Encoding
materializes and sorts endpoints per group. Distinct node counts must fit a signed
32-bit index. NULL and empty lists produce empty results. NULL endpoints, weights
and algorithm parameters are rejected.

### Grouped graph algorithms

Use the same `LIST<STRUCT(src INTEGER, dst INTEGER, weight DOUBLE)>` for all 21
scalar functions. Each returns a list of records. An empty or NULL list returns
`[]`, so `unnest` emits no rows for that group. NULL edge records or fields are errors.

| Function | Record fields | Semantics |
|---|---|---|
| `petgraph_betweenness_centrality_list(edges)` | `node, score` | Unnormalized undirected betweenness using hop counts. |
| `petgraph_closeness_centrality_list(edges)` | `node, centrality` | Closeness using outgoing hop distances. |
| `petgraph_clustering_list(edges)` | `node, clustering_coefficient` | Fraction of neighbor pairs connected in the simple undirected projection. |
| `petgraph_connected_components_list(edges)` | `node, component_id` | Connected components of an undirected graph. |
| `petgraph_edges_list(edges)` | `src, dst, weight` | List edges and weights. |
| `petgraph_eigenvector_centrality_list(edges, iterations, tolerance)` | `node, centrality` | Iterate eigenvector centrality on a directed graph. |
| `petgraph_is_cyclic_list(edges)` | `is_cyclic` | Test for a directed cycle. |
| `petgraph_mst_list(edges)` | `src, dst, weight` | Minimum spanning forest on an undirected graph. |
| `petgraph_neighbors_list(edges, node)` | `neighbor, weight` | List outgoing neighbors on a directed graph. |
| `petgraph_toposort_list(edges)` | `position, node` | Topological order of a directed acyclic graph. |
| `petgraph_triangles_list(edges)` | `node, triangle_count` | Count incident triangles per node on a simple undirected projection. |
| `petgraph_personalized_pagerank_list(edges, seed, alpha, iterations)` | `node, score` | Directed, single seed |
| `petgraph_dijkstra_list(edges, source)` | `node, distance` | Directed, weighted |
| `petgraph_jaccard_list(edges, source)` | `node, score` | Undirected neighbor overlap |
| `petgraph_adamic_adar_list(edges, source)` | `node, score` | Undirected, degree-discounted overlap |
| `petgraph_k_core_list(edges)` | `node, core_number` | Simple undirected projection |
| `petgraph_label_propagation_list(edges)` | `node, community_id` | Unweighted label propagation |
| `petgraph_pagerank_list(edges, alpha, iterations)` | `node, score` | Directed, weighted |
| `petgraph_shortest_path_list(edges, source, target)` | `path, weight` | Directed, one record per nonempty graph |
| `petgraph_scc_list(edges)` | `node, scc_id` | Directed connectivity, ignores weights |
| `petgraph_louvain_list(edges)` | `node, community_id` | Weighted undirected projection |

```sql
WITH graphs AS (
    SELECT id, list({src: a, dst: b, weight: w} ORDER BY a,b,w) AS edges
    FROM (VALUES ('A',10,20,2),('A',20,30,3),('A',10,30,10),('B',10,30,7)) t(id,a,b,w)
    GROUP BY id
)
SELECT id, unnest(petgraph_shortest_path_list(edges,10,30), recursive := true)
FROM graphs ORDER BY id;

SELECT unnest(petgraph_scc_list(list({src:a,dst:b,weight:1} ORDER BY a,b)), recursive := true)
FROM (VALUES (10,20),(20,10),(20,30)) e(a,b);

SELECT unnest(petgraph_louvain_list(list({src:a,dst:b,weight:1} ORDER BY a,b)), recursive := true)
FROM (VALUES (1,2),(2,3),(4,5),(5,6)) e(a,b);
```

Shortest paths use finite nonnegative weights. As in the table function, `path` is
VARCHAR. Unreachable destinations yield `'[]'` and infinity. A missing endpoint in
a nonempty graph raises an error. A named graph caches the weight check at creation.

Louvain now treats each input edge as one undirected contribution. Parallel and
reciprocal rows add weight. Self-loops contribute twice to degree. Weights and their
sum must be finite and nonnegative. Zero-weight edges retain their endpoints.
The algorithm contracts communities between levels and raises an error if a level
fails to converge in 100 passes. These changes can alter earlier community results.
The legacy named interface still expects a directed graph. Component and community
IDs are local to a graph. Order the input list consistently for reproducible tie breaks.

All 21 graph queries have a grouped counterpart. The cycle check emits one
record per nonempty graph. Empty or NULL lists produce no records, including for
neighbors and cycle checks. MST rejects non-finite weights. Eigenvector centrality
requires a positive iteration count and a finite positive tolerance. It counts
incoming arcs without weights, uses a shifted iteration on cyclic graphs to avoid
oscillation, and retains the last nonzero iterate on DAGs. Nonconstant scores
are min-max scaled. The iteration limit can return an approximation. The existing
betweenness convention counts ordered pairs on an undirected graph. Closeness
uses outward distances and divides reachable-node closeness by `n - 1`.

### Distance to one target

```sql
SELECT * FROM petgraph_distance('[(1,2,2),(2,3,3),(1,3,10)]', 1, 3);
```

This returns `distance = 5`. Use `petgraph_distance(graph, source, target)` for
one distance with INTEGER IDs, accepting directed inline edges or a named graph.
It stops when the target is settled and allocates score pages on demand. Use
`petgraph_shortest_path` for the path itself, or `petgraph_dijkstra` for all
nodes. Filtering the output of `petgraph_dijkstra` still computes all distances.

Weights must be finite and nonnegative. Missing endpoints and NULL parameters
raise errors. Unreachable targets return infinity. Overflow of a reachable
minimum distance raises an error. A single-target lookup checks the requested
distance only. With `petgraph_dijkstra`, the full distance array is computed
before output and the table writes directly into DuckDB chunks. Sorted IDs
and dense index slots avoid a result sort. Unordered sparse IDs need a sorted
index vector. Use `ORDER BY` for guaranteed SQL ordering.

See the [distance benchmarks](benchmarks/README.md#distance-queries) for near
and far targets and the cost of validating unique node IDs.

### Nearest sources and paired trips

```sql
SELECT * FROM petgraph_build_graph('depots', '[(1,3,2),(2,3,2),(3,4,1)]', 1);
SELECT * FROM petgraph_multi_source_dijkstra('@depots', [2,1]) ORDER BY node;
SELECT * FROM petgraph_od_distances('@depots', [1,4,1], [4,1,4]) ORDER BY request_id;
```

Both table functions accept directed inline edges or a directed or undirected named INTEGER graph with finite,
nonnegative weights. All supplied IDs must exist. NULL arguments and NULL list
entries raise errors. These two functions have no `_list` variant.

* `petgraph_multi_source_dijkstra(graph, sources)` returns `node, nearest_source,
  distance`. Supply at least one source. Duplicates are harmless. Equal distances
  favor the smallest source ID, even at sources connected by zero-cost edges.
  Node 4 above belongs to source 1 at distance 3. Unreachable nodes get NULL and
  infinity. Distances follow edges from sources to nodes.
* `petgraph_od_distances(graph, origins, destinations)` pairs equal-length lists by
  position and returns `request_id, origin, destination, distance`. Order by the
  one-based request ID to recover input order. The example returns distances 3,
  infinity and 3. Duplicate trips survive and two empty lists yield no rows.

For integer weights bounded by `floor(2^53 / max(1, node_count - 1))`, nearest
sources share a priority queue. OD groups by destination when there are fewer
unique destinations than origins, and by origin otherwise. Each search stops
once all requested endpoints settle or the frontier empties. For other weights,
OD stays forward to preserve DOUBLE addition order. Nearest-source searches then
process sources in ascending ID order, skipping dominated arrivals to preserve
rounded ties. This can take up to one search per distinct source. Overflow of a
requested minimum distance raises an error.

### Cost limits and business IDs

`petgraph_within_distance(graph, source, radius)` returns `node, distance` for
reachable nodes at cost at most `radius`, including the source and zero-cost
neighbors at radius zero. The radius and weights must be finite and nonnegative.
Use directed inline edges or a directed or undirected INTEGER named graph.
A bounded search skips over-limit candidates. When most nodes qualify, full
Dijkstra with a SQL filter can be faster. See the [radius measurements](benchmarks/README.md#radius-queries).

```sql
SELECT * FROM petgraph_within_distance('[(1,2,0),(2,3,2),(1,4,3)]',1,2) ORDER BY node;
```

For named BIGINT and VARCHAR graphs append `_bigint` or `_varchar` to
`petgraph_multi_source_dijkstra`, `petgraph_od_distances` or
`petgraph_within_distance`. These scalar functions return a materialized
`LIST<STRUCT>` per input row. They support both graph directions. Distinct text
IDs retain leading zeros. Ties use numeric order for BIGINT and UTF-8 byte order
for VARCHAR, independent of SQL collation. OD numbering restarts at one per list.

```sql
SELECT petgraph_cache_varchar([{src:'001',dst:'杭州',weight:2},{src:'1',dst:'杭州',weight:2}],'stations',0);
SELECT unnest(petgraph_od_distances_varchar('@stations',['杭州','001'],['1','1']),recursive:=true);
SELECT unnest(petgraph_within_distance_varchar('@stations','杭州',2),recursive:=true);
SELECT unnest(petgraph_multi_source_dijkstra_varchar('@stations',['1','001']),recursive:=true);
```

Here the undirected trips cost 2 and 4. Both sources are two units from 杭州,
so `001` wins the tie. Use `ORDER BY` when result order matters.

### Ranked sources

`petgraph_k_nearest_sources(graph, sources, k)` returns `node, rank, source,
distance`. It follows edges **from each source to the node**. Reverse the input
edges for trips from a node to a facility on a directed network. For a finite,
nonnegative inclusive radius, use `petgraph_k_nearest_sources_within(graph,
sources, k, radius)`.

```sql
SELECT * FROM petgraph_k_nearest_sources_within(
    '[(101,201,3.5),(102,201,8.1),(103,201,5.2),(104,201,5.2)]',
    [104,102,101,103,101], 3, 5.2
) WHERE node=201 ORDER BY rank;
```

For node 201 this returns 101, 103 and 104 in rank order. Equal costs use ascending
source ID. Each distinct source occupies at most one rank, including itself at
cost zero when it qualifies. Ranks start at one. Supply a positive INTEGER K and
a nonempty list of existing source IDs. Nodes with no qualifying source produce
no rows. A selected distance that overflows DOUBLE raises an error.

Both INTEGER table functions accept directed inline edges or named graphs of
either direction. Append `_bigint` or `_varchar` to either name for a named
business-ID graph. Expand the returned list as in this example using `@stations`
from the previous section.

```sql
SELECT * FROM (
    SELECT unnest(petgraph_k_nearest_sources_varchar('@stations',['1','001'],2),
              recursive := true)
) ORDER BY node, rank;
```

The search stores a vector header per node and grows ranking entries on demand
up to the smaller of K and the distinct source count. The frontier can hold
additional candidates. The integer scan emits chunks after computing rankings.
Typed functions also materialize list results. A SQL `LIMIT` does not bound the
search. Use the radius argument for local coverage. See [measurements](benchmarks/README.md#ranked-sources).

### Service coverage and individual outages

```sql
SELECT * FROM petgraph_build_graph('clinics', '[(2,1,1),(1,3,2),(4,4,0)]', 1);
SELECT * FROM petgraph_service_coverage('@clinics', [1,2], 3) ORDER BY node;
SELECT * FROM petgraph_service_failure_impact('@clinics', [1,2], 3) ORDER BY source;
```

Distances follow edges from centers to nodes. A service outage removes one
center from the candidate list. Its node and incident edges remain available
for routing. In this example, if center 1 closes, center 2 can still reach
node 3 via node 1 at cost 3. Node 4 starts uncovered and stays outside all
loss counts. Centers themselves count as demand nodes. Each node has unit
weight and centers have unlimited capacity.

Both functions take a nonempty list of existing IDs and a finite nonnegative
inclusive radius. Duplicate IDs count once. Ties favor the smallest original
ID. Use directed inline edges or directed or undirected named INTEGER graphs.
For named BIGINT or VARCHAR graphs, append `_bigint` or `_varchar` to either
name. The typed functions return lists, as in this example with `@stations`.

```sql
SELECT unnest(petgraph_service_coverage_varchar('@stations',['1','001'],2),
              recursive := true);
```

* `petgraph_service_coverage` includes every node. `coverage_count` counts all
  distinct centers within range. `nearest_source`, `nearest_distance`,
  `backup_source` and `backup_distance` describe the first two. Missing choices
  have NULL IDs and distances. `failure_penalty` equals backup cost minus primary
  cost. It is NULL without a backup and zero for an equal-cost replacement.
* `petgraph_service_failure_impact` includes every distinct center, even those
  with no primary assignments. `assigned_count` equals `lost_count` plus
  `reassigned_count`. `longer_count` counts reassignments with increased cost.
  `total_extra_distance` sums the increases for reassigned nodes only. Always
  inspect `lost_count` alongside that sum. Scenarios are independent.

Coverage runs one bounded search per center, retaining counts and the best two
choices per node. The outage summary reuses the top-two search. See the
[million-edge check](benchmarks/README.md#service-coverage).

### Greedy maximum coverage

Choose up to `k` new sites within a finite nonnegative travel radius. The
unweighted function counts every graph node once, including sites. For a
specific demand population, supply unique demand IDs and matching finite
nonnegative weights. Only positive-weight nodes contribute to either count.

```sql
SELECT * FROM petgraph_max_coverage_weighted(
  '[(1,10,1),(2,11,1),(2,12,1),(3,10,1),(3,12,1)]',
  [1], [1,3,2,2], 2, 1, [10,11,12], [7,2,4]
) ORDER BY step;
```

Site 1 already covers weight 7. Site 2 adds two nodes of combined weight 6,
bringing `covered_weight` to 13. The query returns one row because no further
site adds demand. Drop the final two arguments and use `petgraph_max_coverage`
for unit weights. Both names also accept `_bigint` and `_varchar` suffixes for
matching named graphs via `SELECT unnest(..., recursive := true)`.

Each step maximizes `added_weight` among remaining sites, breaking ties by
smallest original ID. `added_count` counts newly covered demand nodes.
`covered_count` and `covered_weight` include existing facilities. Duplicate
sites count once. Empty existing or candidate lists are valid. Zero budget or
no improvement yields an empty result. The budget must be nonnegative.
Paths start at sites and include the radius boundary. Sites have no capacity
limits. **Greedy choices can miss the global optimum.** See the
[exhaustive checks](benchmarks/README.md#greedy-site-selection).

### P-median facility location

`petgraph_p_median(graph, existing, candidates, p)` selects exactly `p` new
sites to minimize the sum of distances from the nearest open site to each
node. Existing sites stay open and do not count toward `p`. Duplicate sites
are ignored. Supply a positive `p` no larger than the number of distinct new
candidates. Each graph node has unit demand by default.

```sql
FROM petgraph_p_median_weighted('[(1,10,3),(1,11,3),(2,10,0),(2,11,9),(3,10,9),(3,11,0)]',[],[3,2,1],2,[10,11],[1,1]) ORDER BY site;
```

The weighted form takes two extra lists, unique demand IDs and matching
finite nonnegative weights. At least one weight must be positive. Only these
positive demands contribute to the sum of weight times distance. The example
returns sites 2 and 3. One swap lowers the objective from 3 to 0.
`greedy_cost`, `total_cost` and `swaps` describe the whole plan and repeat on
each new site row. Use `max(total_cost)` to extract one plan cost. Both names
support `_bigint` and `_varchar` for matching named graphs via `SELECT
unnest(..., recursive := true)`.

Greedy addition and best single-site exchanges prioritize fewer unreachable
positive demands, then lower cost. Ties use ascending site IDs (outgoing first
for swaps). Strict improvements stop at a local optimum. `greedy_cost` can be
infinite if the initial plan misses demand or overflows. The query fails if
the final plan still misses demand or has nonfinite cost. A failed search does
not establish infeasibility. Paths follow edge direction from facilities.
There is no radius or capacity constraint.

Each fixed and candidate site needs a forward shortest-path search. The
candidate-by-positive-demand DOUBLE matrix is limited to 256 MiB per solve.
The graph, search state and other allocations consume additional memory.
See [verification](benchmarks/README.md#p-median).

### P-center and exact facility selection

`petgraph_p_center` and `petgraph_p_center_weighted` take the same arguments
as their p-median counterparts. They minimize the largest positive-demand
weight times distance to the nearest facility. Use unit weights for a pure
worst travel time objective. Greedy addition followed by improving single
swaps returns `site, greedy_cost, max_cost, swaps`.

For small candidate sets append `_exact` after the optional `_weighted` and
before `_bigint` or `_varchar`. Each row gives one new `site`, the plan's
objective value and `combinations_checked`. Plan fields repeat on every row.

| Exact function | Metric | Goal |
|---|---|---|
| `petgraph_p_center_exact` | `max_cost` | Minimize worst cost |
| `petgraph_p_median_exact` | `total_cost` | Minimize sum of costs |
| `petgraph_max_coverage_exact` | `covered_weight` | Maximize demand within inclusive radius |

```sql
FROM petgraph_p_center_weighted_exact('[(1,10,0),(1,11,8),(2,10,5),(2,11,5)]',[],[1,2],1,[10,11],[1,1]);
FROM petgraph_p_median_weighted_exact('[(1,10,0),(1,11,8),(2,10,5),(2,11,5)]',[],[1,2],1,[10,11],[1,1]);
```

Center selects 2 with worst cost 5. Median selects 1 with total cost 8.
All exact variants require exactly `p` distinct new sites, excluding fixed
sites. Pass a positive `p` no larger than the remaining candidate count.
Coverage takes the radius immediately after `p` and can return redundant
sites even when every demand is already served. Weighted forms require at
least one positive demand. Unreachable demand is uncovered for coverage.
Center and median fail when no subset serves every positive demand.

The solver enumerates subsets in original ID order and keeps the first
optimum under DOUBLE arithmetic. Exactness applies to the supplied candidate
set and computed distances. With `n` eligible sites and `d` positive demands,
requests exceeding any limit fail explicitly without heuristic fallback.

* `C(n,p)` at most 1,000,000 subsets
* `C(n,p) * p * d` at most 100,000,000 site-demand evaluations
* `n * d * 8` at most 256 MiB for the distance matrix

These limits exclude graph storage and shortest-path work. See the
[exhaustive comparisons](benchmarks/README.md#exact-facility-selection).

### Capacity-constrained assignment

`petgraph_min_cost_assignment(graph, sites, capacities, demands, quantities)`
first maximizes served units, then minimizes their total travel cost. Supply
and demand are nonnegative BIGINT units. Each list of IDs must be unique,
match its quantity list and refer to graph nodes. The same ID may occur on
both sides. Zero quantities are ignored. Demand can split across facilities.

```sql
FROM petgraph_min_cost_assignment('[(1,10,1),(1,11,2),(2,10,2),(2,11,100)]',[1,2],[1,1],[10,11],[1,1]) ORDER BY demand;
```

Site 2 serves demand 10 and site 1 serves demand 11. Both routes cost 2.
Serving 10 first from its closest site would leave a route costing 100 for 11.

```sql
SELECT demand, site, assigned, unmet, unit_cost, total_cost
FROM petgraph_min_cost_assignment_within(
  '[(1,10,0.5),(2,10,1),(2,11,2)]',[1,2],[2,2],[10,11],[3,2],1
) ORDER BY demand, site;
```

The final argument is a finite, nonnegative inclusive radius. Demand 10
receives two units from site 1 and one from site 2. Demand 11 has two unmet
units. Every positive shipment has its own row. Each remaining shortfall has
one row with `assigned = 0` and NULL site and costs. Sum `assigned` and `unmet`
together to recover requested units. `sum(total_cost)` covers only shipments
and is NULL if no shipment exists. Multiple optimal allocations may tie.
Both names support `_varchar` and `_bigint` for matching named graphs via
`SELECT unnest(..., recursive := true)`.

Only sites have capacity limits. Shortest paths run from facilities to demand
nodes without edge congestion. The solver builds a bipartite transportation
network for at most 1,000,000 positive site-demand pairs before filtering by
reachability. `ac-library-rs` solves min-cost maximum flow with i128 costs
scaled exactly from binary DOUBLE distances. Unsupported cost ranges and
nonfinite shipment costs raise errors. Output quantities are BIGINT and
reported costs use DOUBLE arithmetic. See [checks](benchmarks/README.md#capacity-constrained-assignment).

### Capacitated p-median by local search

Use `petgraph_capacitated_p_median` for larger candidate pools. It accepts the
same inputs as the exact model below. `petgraph_capacitated_p_median_within`
takes a final inclusive radius. Append `_bigint` or `_varchar` for typed named
graphs and expand the list with `unnest(..., recursive := true)`.

```sql
FROM petgraph_capacitated_p_median(
  '[(1,10,1),(2,10,0),(3,10,2),(3,11,3)]',
  [1], [1], [2,3], [1,3], 1, [10,11], [2,3]
) ORDER BY demand, site NULLS LAST;
```

The query keeps site 1 and adds site 3. Four units ship for a cost of 9 and
one remains unmet. The first seven columns match the exact model. The last
two repeat plan statistics. `plans_evaluated` counts flow solves, including
partial and repeated subsets. `swaps` counts accepted replacements.

Each addition maximizes served units and then minimizes cost using a full
reallocation. Once exactly `p` sites have been added, each pass considers
replacing any one addition with any unused candidate. Only the best strict
improvement is accepted. Equal improvements favor the lexicographically
smallest sorted tuple of IDs. Existing sites stay fixed. One addition exhausts
the choices in construction. Opening all candidates requires just one solve.

The result is a single-swap local optimum. Multiple simultaneous replacements
can improve service or cost. Check `sum(unmet)` and use the exact variant for
small problems that require proof of optimality. Forward distances are reused.
The input limit is 1,000,000 active site-demand pairs. Each solve charges its
active site count times the positive demand count against a cumulative limit
of 10,000,000. Exceeding either limit raises an error. See the
[quality checks and timings](benchmarks/README.md#local-capacitated-selection).

### Exact capacitated p-median with shortfalls

Choose exactly `p` new facilities while keeping existing capacity. For every
subset, maximize served units and then minimize shipment cost. Compare plans
in that same order. Ties select the lexicographically first tuple of original
site IDs. A shortage is a valid result. For applications requiring full
service, check `sum(unmet) = 0` before adopting a plan.

```sql
FROM petgraph_capacitated_p_median_exact(
  '[(1,10,1),(2,10,0),(3,10,2),(3,11,3)]',
  [1], [1],       -- existing IDs and capacities
  [2,3], [1,3],   -- candidate IDs and capacities
  1,              -- number to open
  [10,11], [2,3]  -- demand IDs and units
) ORDER BY demand, site NULLS LAST;
```

Site 3 opens. Four units ship for a cost of 9 and one remains unmet.
`petgraph_capacitated_p_median_within_exact` accepts a final inclusive radius.
Append `_varchar` or `_bigint` to either name for typed named graphs and use
`unnest(..., recursive := true)`. Each ID list must be unique and candidates
must be disjoint from existing sites. Use positive candidate capacities and
at least one positive demand. Capacities and quantities are BIGINT units.

The six assignment fields retain their meanings. `is_new = 1` marks rows of
selected new facilities. Use distinct site IDs when counting them. An idle
new site has NULL demand and costs and zero units. An unmet demand has NULL
site and costs. `combinations_checked` repeats the plan count on every row.

The solver reuses shortest paths and one exact integer cost scale across
all combinations. Let F be the positive existing site count, N the candidate
count and D the positive demand count. It rejects `(F+N)*D` above 1,000,000,
`C(N,p)` above 10,000 or `C(N,p)*(F+p)*D` above 10,000,000. Each combination
requires a flow solve. See [validation](benchmarks/README.md#capacitated-site-selection).

### Single-site outages with capacity constraints

`petgraph_capacitated_failure_impact(graph, sites, capacities, demands, quantities)`
returns one independent scenario per input site. The `_within` variant takes
an inclusive final radius. Append `_bigint` or `_varchar` to either name for
typed named graphs and expand the result with `unnest(..., recursive := true)`.

```sql
SELECT site, baseline_load, added_unmet, reassigned,
       unreachable_unmet, capacity_unmet, cost_delta
FROM petgraph_capacitated_failure_impact_within(
  '[(1,10,0),(2,10,1),(2,11,0),(3,11,1)]',
  [1,2,3], [1,1,1], [10,11], [1,1], 1
) ORDER BY added_unmet DESC, reassigned DESC, site;
```

Closing site 1 shifts demand 10 to site 2 and demand 11 to site 3. The failed
site carried one unit, two units change providers and service remains complete.
Only supply is disabled. Traffic may still cross the site. Each scenario uses
the same forward distances, maximizes served units and then minimizes cost.
An unused or zero-capacity site retains the original plan when closed.

- `baseline_load` belongs to `site`. `baseline_served`, `baseline_unmet` and
  `baseline_cost` describe the whole network before closure. `served`, `unmet`
  and `total_cost` describe the network after closure.
- `lost` and `gained` sum decreases and increases in served quantity separately
  by demand ID. `added_unmet = lost - gained = unmet - baseline_unmet`.
- `reassigned` counts units still served at the same demand point that changed
  provider, including cascading changes. It sums the smaller served quantity
  at each demand and subtracts the sum of the smaller quantity on each
  site-demand pair across plans. Equal-cost flows may differ in these counts.
  The solver has no secondary preference for keeping assignments unchanged.
- `unreachable_unmet` counts units with no route from a remaining positive
  capacity site within the limit. `capacity_unmet` counts the remaining
  shortfall. Together they equal post-closure `unmet`, including prior gaps.
- `cost_delta` subtracts baseline from post-closure cost before conversion to
  DOUBLE. Shipping fewer units can lower cost. Compare service levels first.

Units are nonnegative BIGINTs and total demand must fit BIGINT. For S positive
capacity sites and D positive demands, the limits are `S*D <= 1,000,000` and
`S*S*D <= 10,000,000`, checked before shortest-path searches. See the
[outage checks](benchmarks/README.md#capacity-constrained-outages).

### Service-based starting sets

Use `petgraph_capacitated_p_median_diverse` or `petgraph_robust_p_median_diverse`
to search from one to four starting sets. For a radius use `_within_diverse`.
Append `_bigint` or `_varchar` for typed graphs. Arguments, output columns,
objectives and caches match `_multistart`.

```sql
SELECT DISTINCT site, starts, plans_evaluated, cache_hits
FROM petgraph_capacitated_p_median_diverse(
  '[(1, 10, 1), (1, 11, 1), (1, 12, 1), (2, 13, 1), (2, 14, 1), (2, 15, 1),
    (3, 10, 1), (3, 13, 1), (3, 16, 1), (3, 19, 1), (4, 16, 1), (4, 17, 1), (4, 18, 1),
    (5, 10, 1), (5, 11, 1), (5, 12, 1), (6, 11, 1), (6, 14, 1), (6, 17, 1), (6, 20, 1),
    (7, 13, 1), (7, 14, 1), (7, 15, 1), (8, 16, 1), (8, 17, 1), (8, 18, 1),
    (9, 12, 1), (9, 15, 1), (9, 18, 1), (9, 21, 1)]',
  [], [], range(1,10)::int[],repeat([9],9),3,range(10,22)::int[],[3,3,3,2,2,2,2,2,2,1,1,1]) ORDER BY site;
```

Sites 3, 6 and 9 serve all 24 units in this example. Cyclic starts serve 21.
The first search always runs `_2swap`. Three greedy rankings supply additional
starting sets from the same forward distances. Each ranking adds one candidate
at a time, accounting for fixed sites and previously chosen candidates.

* Scarcity prioritizes uncovered demand with only one distinct reachable
  coverage set, then weights demand inversely by the number of such sets.
  Identical sets count once for scarcity even if costs or capacities differ.
  Every physical site keeps its own capacity and can still be selected.
* Coverage ranks newly reachable demand units.
* Proximity discounts demand by both `1 + distance` and `1 + covering sites`.

Seed rankings use fixed-point weights at scale 1,000,000. Very distant sites
can receive zero proximity weight. Rankings prefer capacity-capped gains, then
uncapped gains, capacity and lower business IDs. These are initial estimates.
The existing flow solver scores the actual allocations. Duplicate sorted sets
and sets matching the first local optimum are skipped. When at most two sites
are selected or omitted, no extra starts are necessary. All actual proposals
share the existing work limit, including cached and pruned combinations.

This heuristic retains the first local optimum as a fallback when search
completes. It can miss optima reached by other starts. Ties can still depend on
business IDs. Use `_exact` when an optimality guarantee is required.

### Deterministic multistart placement

`petgraph_capacitated_p_median_multistart` and `petgraph_robust_p_median_multistart`
accept the same inputs and optimize the same objectives as `_2swap`. For radius
limits use `_within_multistart`. Append `_bigint` or `_varchar` for typed graphs.

```sql
SELECT DISTINCT site, starts, plans_evaluated, cache_hits
FROM petgraph_capacitated_p_median_multistart(
  '[(1,10,1),(1,11,1),(1,12,1),(2,13,1),(2,14,1),(2,15,1),(3,16,1),(3,17,1),(3,18,1),
    (4,10,1),(5,11,1),(6,12,1),(4,13,1),(5,14,1),(6,15,1),(4,16,1),(5,17,1),(6,18,1),
    (4,19,1),(5,20,1),(6,21,1)]',
  [], [], [1,2,3,4,5,6], repeat([9],6), 3,
  range(10,22)::int[], [3,3,3,2,2,2,2,2,2,1,1,1]
) WHERE is_new = 1 ORDER BY site;
```

Sites 4, 5 and 6 serve all 24 units. Greedy construction followed by single
and double swaps alone serves 21. Multistart retains that baseline and tries
up to eight more starting sets. For n sorted candidates and m = min(n,8),
start k takes p consecutive candidates from floor(k*n/m), wrapping around.
Each start runs the same single and double exchanges. Skip extra starts when
at most two candidates are selected or omitted, since all possible sets are
already reachable in one exchange. Existing sites remain fixed. Relabeling
business IDs can change these windows and the resulting local optimum.

`starts` includes the baseline. Move and proposal counters cover all starts.
`cache_hits` counts complete plan reuse. N-1 `bound_hits` is the subset of
`plans_pruned` rejected by a cached upper bound strictly below the current
threshold. A complete cached result takes precedence. Each call shares one
forward distance matrix and up to 8 MiB of estimated memo payload across starts
(excludes hash table and allocator overhead). Once full, uncached combinations
can be recomputed. The 10 million evaluation budget includes all proposals,
even cache hits. Overruns raise an error. Use `_exact` for certified optimality.

### Optional two-site exchanges

Use `petgraph_capacitated_p_median_2swap` or `petgraph_robust_p_median_2swap`
when improving a single-swap solution justifies extra work. For a radius use
`_within_2swap`. Append `_bigint` or `_varchar` for typed graphs. Arguments
and objectives match the corresponding single-swap functions.

```sql
SELECT sum(assigned),sum(unmet),sum(total_cost),min(swaps),min(double_swaps),min(plans_evaluated)
FROM petgraph_capacitated_p_median_2swap('[(1, 11, 1), (1, 12, 1), (1, 13, 1), (1, 14, 1), (1, 15, 1), (1, 16, 1), (2, 17, 1), (2, 18, 1), (2, 19, 1), (2, 20, 1), (3, 11, 1), (3, 12, 1), (3, 13, 1), (3, 17, 1), (3, 18, 1), (3, 21, 1), (4, 14, 1), (4, 15, 1), (4, 16, 1), (4, 19, 1), (4, 20, 1), (4, 22, 1)]',[],[],[1,2,3,4],[6,6,6,6],2,range(11,23)::int[],repeat([1],12));
-- 12 served, 0 unmet, cost 12, 1 move, 1 double, 17 proposals
```

Single swaps alone serve 10 here. After exhausting strict single-site
improvements, the search tests every replacement of two new sites with two
unused candidates. It takes the best strict improvement, breaks ties by sorted
site IDs and resumes single swaps. Existing sites stay fixed. `swaps` counts
accepted moves and the appended `double_swaps` counts the two-site subset.
Each double pass adds `C(p,2) * C(n-p,2)` proposals for n candidates.
The same 10 million pair evaluation limit applies across all passes, including
pruned proposals. Over-budget calls fail explicitly. Use `_exact` when global
optimality is required and the enumeration fits its limits. The SQL suite
includes a six-candidate case where a three-site change serves 24 instead of 21.

### N-1 robust placement by local search

Use `petgraph_robust_p_median` with the same arguments as the exact N-1
model below. `petgraph_robust_p_median_within` adds a final inclusive radius
for both normal and outage service. Append `_bigint` or `_varchar` to either
name for typed named graphs and expand the list with `unnest`.

```sql
SELECT DISTINCT site, worst_site, worst_served, worst_unmet,
       plans_evaluated, swaps, plans_pruned, outages_evaluated
FROM petgraph_robust_p_median(
  '[(1,10,1),(2,10,2),(3,10,0)]',
  [1], [4], [3,2], [1,3], 1, [10], [4]
) WHERE is_new = 1;
```

Site 2 opens as an idle reserve. If site 1 closes, site 2 can serve three
units out of four. Site 3 could serve only one. This query tests two proposals,
prunes one and solves three outage flows.

Greedy additions and best improving single replacements rank proposals by
worst-case service, normal service and then lower normal cost. Existing sites
stay fixed. Equal improvements favor the smallest sorted tuple of new IDs.
One failure below the best guaranteed service in the round rules out a
proposal. Ties still require full evaluation. This preserves the unpruned
local search result. Only the exact variant guarantees global optimality.

The first nine columns match local capacitated placement. `plans_evaluated`
counts proposals, including partial, repeated and pruned ones. `worst_site`,
`worst_served` and `worst_unmet` refer to the winning plan. `plans_pruned`
counts proposals rejected before normal allocation. `outages_evaluated`
counts individual maximum-flow solves. Read plan statistics once per result.

Total demand must fit BIGINT. The input cap is 1,000,000 site-demand pairs.
For K active sites in a proposal and D positive demands, each proposal reserves
`K*K*D` pair evaluations even if pruned. Exceeding the cumulative 10,000,000
budget raises an error. See [tests and timings](benchmarks/README.md#local-n-1-selection).

### N-1 robust capacitated facility selection

`petgraph_robust_p_median_exact` takes the same arguments as the exact
capacitated p-median. It opens exactly `p` sites. For every candidate subset,
it closes each positive-capacity existing and selected site in turn and
reallocates demand. Roads stay open. The first objective maximizes the minimum
number of units served across these outages. Ties favor more normal service,
then lower normal shipment cost, then the lexicographically smallest tuple of
new site IDs. Outage costs do not enter the objective.

```sql
SELECT DISTINCT site, worst_site, worst_served, worst_unmet, combinations_checked
FROM petgraph_robust_p_median_exact(
  '[(1,10,1),(2,10,0),(3,10,2)]',
  [1], [4], [2,3], [1,3], 1, [10], [4]
) WHERE is_new = 1;
```

Site 3 stays idle in normal operation but can serve three units if site 1
closes. The ordinary model chooses site 2, which can cover only one unit.
Use `petgraph_robust_p_median_within_exact` with a final inclusive radius
for both normal and outage scenarios. Both names accept the `_bigint` and
`_varchar` suffixes for typed named graphs.

The first eight fields describe the normal plan, including idle additions.
`worst_site` is the smallest original ID among closures with least service.
`worst_served` and `worst_unmet` are absolute units in that scenario. These
three fields and `combinations_checked` repeat on every row. Read them once.
To inspect all closures, pass the existing sites and distinct additions with
their capacities to `petgraph_capacitated_failure_impact` or its radius variant.

Total demand must fit BIGINT. With F positive existing sites, N candidates,
D positive demands and K = F + p, limits are `(F+N)*D <= 1,000,000`,
`C(N,p) <= 10,000` and `C(N,p)*K*K*D <= 10,000,000`. The last expression
includes normal service and all K single-site closures. See the
[validation results](benchmarks/README.md#n-1-robust-selection).

### Source-based analytics

Pass inline edges or a named graph to the table functions below. For grouped SQL,
append `_list` to the function name and pass an edge list as the first argument.
Each nonempty graph must contain the specified source node.

| Table function | Columns | Interpretation |
|---|---|---|
| `petgraph_personalized_pagerank(graph, seed, alpha, iterations)` | `node, score` | Single-seed directed weighted ranking. Initial mass, restart and dangling mass all go to the seed. |
| `petgraph_dijkstra(graph, source)` | `node, distance` | Directed minimum cost to every node, including infinity for unreachable nodes. Requires finite nonnegative weights. |
| `petgraph_jaccard(graph, source)` | `node, score` | Common neighbors divided by the size of the neighborhood union. |
| `petgraph_adamic_adar(graph, source)` | `node, score` | Sum of `1 / ln(degree)` over common neighbors. |

Both link predictors return only two-hop candidates, excluding the source and its
existing neighbors. They use undirected adjacency, ignore weights and self-loops,
and count duplicate or reciprocal edges once. Both accept directed or undirected
cached graphs. For a consistent result order in SQL, add an explicit `ORDER BY`.

```sql
SELECT * FROM petgraph_build_graph('routes', '[(1,2,2),(2,3,3),(1,3,10),(3,4,1)]', 1);
SELECT * FROM petgraph_dijkstra('@routes', 1) ORDER BY node;
SELECT * FROM petgraph_personalized_pagerank('@routes', 1, 0.85, 100) ORDER BY score DESC;
SELECT * FROM petgraph_jaccard('@routes', 1);
SELECT * FROM petgraph_adamic_adar('@routes', 1);
SELECT * FROM petgraph_drop_graph('routes');

SELECT network, unnest(petgraph_dijkstra_list(
    list({src:a, dst:b, weight:w}), origin
), recursive := true)
FROM (VALUES ('A',1,1,2,2),('A',1,2,3,3),('B',7,7,8,9)) e(network,origin,a,b,w)
GROUP BY network, origin;
```

## Discover functions and analyze network structure

`petgraph_help()` returns one row per function, including itself. Join it to
`duckdb_functions()` for argument types. The stable C API used by this extension
does not populate DuckDB's built-in description and example fields. The help table
provides these separately. Examples for building and dropping graphs change the
process-local registry. Run those in an isolated session.

```sql
SELECT h.function_name, h.arguments, f.parameter_types, h.result_columns,
       h.description, h.example_sql
FROM petgraph_help() h
JOIN duckdb_functions() f USING (function_name, function_type)
WHERE h.function_name = 'petgraph_k_core';

SELECT * FROM petgraph_k_core('[(1,2),(2,3),(3,1),(3,4)]')
WHERE core_number >= 2 ORDER BY node;

SELECT network, unnest(petgraph_label_propagation_list(
    list({src:a, dst:b, weight:1})), recursive := true)
FROM (VALUES ('A',1,2),('A',2,3),('A',1,3),('B',4,5)) edges(network,a,b)
GROUP BY network;
```

K-core decomposition returns the largest k for which a vertex belongs to the
k-core. Filter `core_number >= k` to extract its members. Label propagation uses
asynchronous updates in ascending degree and node ID order. On a tie it keeps
the current label if possible, otherwise it chooses the lowest winning label.
The final community ID is the smallest member ID. This is a heuristic partition.

Both functions accept directed and undirected named graphs. They ignore weights,
collapse parallel and reciprocal edges, and remove self-loops while preserving
their vertices. The same projection is used for `petgraph_triangles` and
`petgraph_clustering` on inline or directed cached input. Both now emit rows for
all vertices, including zeros. The clustering coefficient is returned as DOUBLE
(previously declared FLOAT).

## SQL API

### Data management

| Function | Parameters | Returns |
|---|---|---|
| `petgraph_build_graph(name, edges, directed)` | name, `[(src,dst,weight),...]`, 1=directed | (name, nodes, edges, directed) |
| `petgraph_cache(edges, name, directed)` | typed edge list, graph name, direction | edge count |
| `petgraph_build_graph_list(name, n, src_list, dst_list, weight_list, directed)` | name, edge count, `LIST<INT>` src, `LIST<INT>` dst, `LIST<DOUBLE>` weight, 1=directed | (name, nodes, edges, directed) |
| `petgraph_list_graphs()` | — | (name, nodes, edges, directed) |
| `petgraph_drop_graph(name)` | name | (name, dropped) |
| `petgraph_edges(graph)` | graph (inline or @name) | (src, dst, weight) |
| `petgraph_neighbors(graph, node)` | graph, node (directed only) | (neighbor, weight) |

### Algorithms (inline edges or `@name` for general cached graphs)

| Function | Parameters | Returns |
|---|---|---|
| `petgraph_shortest_path(graph, from, to)` | graph, from node, to node | (path VARCHAR, weight DOUBLE) |
| `petgraph_connected_components(graph)` | graph | (node INT, component_id INT) |
| `petgraph_k_core(graph)` | graph | (node INT, core_number INT) |
| `petgraph_label_propagation(graph)` | graph | (node INT, community_id INT) |
| `petgraph_triangles(graph)` | directed input | (node INT, triangle_count INT) |
| `petgraph_clustering(graph)` | directed input | (node INT, clustering_coefficient DOUBLE) |
| `petgraph_pagerank(graph, alpha, iterations)` | graph, damping factor, iterations | (node INT, score DOUBLE) |
| `petgraph_betweenness_centrality(graph)` | graph (undirected) | (node INT, score DOUBLE) |
| `petgraph_closeness_centrality(graph)` | graph | (node INT, centrality DOUBLE) |
| `petgraph_eigenvector_centrality(graph, iterations, tolerance)` | graph, max_iter, tolerance | (node INT, centrality DOUBLE) |
| `petgraph_scc(graph)` | graph (directed) | (node INT, scc_id INT) |
| `petgraph_louvain(graph)` | directed input, undirected projection | (node INT, community_id INT) |
| `petgraph_toposort(graph)` | graph (directed) | (order INT, node INT) |
| `petgraph_is_cyclic(graph)` | graph (directed) | (is_cyclic INT) |
| `petgraph_mst(graph)` | graph (undirected) | (src INT, dst INT, weight DOUBLE) |

## Build

### Quick build (macOS / Linux)

```bash
git clone git@github.com:alitrack/duckdb_petgraph.git && cd duckdb_petgraph

# macOS
cargo build --release
python3 scripts/metadata.py --extension-version "$(grep '^version' Cargo.toml | sed 's/.*"\(.*\)"/\1/')" target/release/libpetgraph_ext.dylib -o petgraph_ext.duckdb_extension

# Linux
cargo build --release
python3 scripts/metadata.py --extension-version "$(grep '^version' Cargo.toml | sed 's/.*"\(.*\)"/\1/')" target/release/libpetgraph_ext.so -o petgraph_ext.duckdb_extension
```

### Makefile build (with extension-ci-tools)

```bash
git clone --recurse-submodules git@github.com:alitrack/duckdb_petgraph.git && cd duckdb_petgraph

make configure    # set up venv, platform, extension version
make release      # build + package as .duckdb_extension
make test_release # run SQLLogicTest suite
```

```sql
duckdb -unsigned -c "LOAD 'build/release/extension/petgraph_ext/petgraph_ext.duckdb_extension'; SELECT * FROM petgraph_shortest_path('[(0,1,2.5),(1,2,1.0),(0,2,5.0)]', 0, 2);"
```

### Testing

```sh
cargo test --locked --release --lib
cargo clippy --locked --release --all-targets -- -D warnings
python3 benchmarks/check_sql.py /absolute/path/to/petgraph_ext.duckdb_extension
```

The SQL replay requires the DuckDB Python package. See the [benchmark notes](benchmarks/README.md)
for versions, single-source Dijkstra measurements and raw samples. Named graphs
are process-local. Use distinct names across connections and avoid sharing a process
between tenants that require isolated graph registries.

## Roadmap

- [x] `petgraph_build_graph()` + `petgraph_list_graphs()` — graph registry (`@name` syntax)
- [x] `petgraph_shortest_path()` — A\* path reconstruction (single traversal)
- [x] `petgraph_connected_components()` — DFS component labeling
- [x] `petgraph_pagerank()` — PageRank with configurable alpha/iterations
- [x] `petgraph_betweenness_centrality()` — Brandes' algorithm (hand-implemented, not in petgraph 0.7)
- [x] `petgraph_scc()` — Iterative strongly connected components
- [x] `petgraph_mst()` — Kruskal's minimum spanning tree
- [x] `petgraph_closeness_centrality()` — Closeness centrality (hand-implemented BFS)
- [x] `petgraph_eigenvector_centrality()` — Eigenvector centrality (power iteration)
- [x] `petgraph_louvain()` — Louvain community detection
- [x] `petgraph_toposort()` — Topological sort (Kahns algorithm)
- [x] `petgraph_is_cyclic()` — Directed cycle detection
- [x] Multi-batch streaming — all multi-row functions stream across `func()` calls, no 2048-row ceiling
- [x] `description.yml` — Community Extension submission ready
- [ ] Submit to [duckdb/community-extensions](https://github.com/duckdb/community-extensions)

## License

MIT — matches petgraph (MIT/Apache-2.0) and quack-rs (MIT).
