use super::*;

const COLUMNS: [&str; 6] = [
    "function_name",
    "function_type",
    "arguments",
    "result_columns",
    "description",
    "example_sql",
];
type Row = [String; 6];

fn entries() -> Vec<Row> {
    let mut rows = Vec::new();
    let mut add =
        |name: &str, kind: &str, args: &str, columns: &str, description: &str, example: String| {
            rows.push([
                format!("petgraph_{name}"),
                kind.into(),
                args.into(),
                columns.into(),
                description.into(),
                example,
            ]);
        };
    for (name, args, columns, description, values) in [
        (
            "help",
            "",
            "function_name, function_type, arguments, result_columns, description, example_sql",
            "List SQL interfaces and standalone examples.",
            "",
        ),
        (
            "list_graphs",
            "",
            "name, nodes, edges, directed",
            "List process-local cached graphs.",
            "",
        ),
        (
            "build_graph",
            "name, inline_edges, directed",
            "name, nodes, edges, directed",
            "Store or replace a graph. Pass 1 for directed or 0 for undirected.",
            "'demo_inline', '[(1,2,1)]', 1",
        ),
        (
            "build_graph_list",
            "name, edge_count, sources, targets, weights, directed",
            "name, nodes, edges, directed",
            "Store or replace a graph using three equal-length lists. Use 1 for directed.",
            "'demo_lists', 2, [1,2], [2,3], [2,3], 1",
        ),
        (
            "drop_graph",
            "name",
            "name, dropped",
            "Remove a cached graph by name without the @ prefix.",
            "'demo_drop'",
        ),
    ] {
        add(
            name,
            "table",
            args,
            columns,
            description,
            format!("SELECT * FROM petgraph_{name}({values});"),
        );
    }
    let graph = "'[(1,2,1),(2,3,2),(3,4,1)]'";
    let edges = "list({src:a,dst:b,weight:w} ORDER BY a,b)";
    let source = "(VALUES (1,2,1),(2,3,2),(3,4,1)) t(a,b,w)";
    for (name,args,params,columns,description,grouped) in [
 ("pagerank",", alpha, iterations",", 0.85, 50","node, score","Directed weighted PageRank with uniform restarts.",true),
 ("personalized_pagerank",", seed, alpha, iterations",", 1, 0.85, 50","node, score","Directed weighted PageRank with restarts at one seed.",true),
 ("dijkstra",", source",", 1","node, distance","Distances from source. Named graphs may be undirected. Requires finite nonnegative weights.",true),
 ("shortest_path",", source, target",", 1, 3","path, weight","Directed minimum-cost path. Use finite nonnegative weights. Unreachable returns [] and infinity.",true),
 ("scc","","","node, scc_id","Find strongly connected components of a directed graph.",true),
 ("louvain","","","node, community_id","Weighted Louvain on an undirected projection of directed input.",true),
 ("k_core","","","node, core_number","Largest k-core containing each node. Use core_number >= k. Simple undirected projection.",true),
 ("label_propagation","","","node, community_id","Deterministic unweighted community detection on a simple undirected projection. IDs are member minima.",true),
 ("jaccard",", source",", 1","node, score","Score unlinked two-hop candidates by undirected neighborhood overlap.",true),
 ("adamic_adar",", source",", 1","node, score","Score two-hop candidates by inverse log degree of shared neighbors.",true),
 ("edges","","","src, dst, weight","List edges and weights.",true),
 ("neighbors",", node",", 1","neighbor, weight","List outgoing neighbors on a directed graph.",true),
 ("connected_components","","","node, component_id","Connected components of an undirected graph.",true),
 ("mst","","","src, dst, weight","Minimum spanning forest on an undirected graph.",true),
 ("betweenness_centrality","","","node, score","Unnormalized undirected betweenness using hop counts.",true),
 ("closeness_centrality","","","node, centrality","Closeness using outgoing hop distances.",true),
 ("eigenvector_centrality",", iterations, tolerance",", 100, 1e-6","node, centrality","Iterate eigenvector centrality on a directed graph.",true),
 ("triangles","","","node, triangle_count","Count incident triangles per node on a simple undirected projection.",true),
 ("clustering","","","node, clustering_coefficient","Fraction of neighbor pairs connected in the simple undirected projection.",true),
 ("toposort","","","position, node","Topological order of a directed acyclic graph.",true),
 ("is_cyclic","","","is_cyclic","Test for a directed cycle.",true),
 ]{
    add(name,"table",&format!("graph{args}"),columns,description,format!("SELECT * FROM petgraph_{name}({graph}{params});"));
    if grouped {
        add(&format!("{name}_list"),"scalar",&format!("edges{args}"),columns,description,format!("SELECT unnest(petgraph_{name}_list({edges}{params}), recursive := true) FROM {source};"));
    }
 }
    add(
        "cache",
        "scalar",
        "edges, name, directed",
        "edge_count",
        "Replace a process-local graph and return its edge count.",
        "SELECT petgraph_cache([{src:1,dst:2,weight:1}], 'demo', 1) AS edge_count;".into(),
    );
    add(
        "cache_csr",
        "scalar",
        "edges, name, directed",
        "edge_count",
        "Cache a packed graph for Dijkstra and distance only.",
        "SELECT petgraph_cache_csr([{src:1,dst:2,weight:1}], 'csr_demo', 1) AS edge_count;".into(),
    );
    for (suffix, a, b) in [
        (
            "bigint",
            "9007199254740993::BIGINT",
            "9007199254740994::BIGINT",
        ),
        ("varchar", "'001'::VARCHAR", "'杭州'::VARCHAR"),
    ] {
        let edges = format!("[{{src:{a},dst:{b},weight:2}}]");
        add(
            &format!("cache_csr_{suffix}"),
            "scalar",
            "edges, name, directed",
            "edge_count",
            "Cache a packed graph preserving original IDs for Dijkstra and distance.",
            format!(
                "SELECT petgraph_cache_csr_{suffix}({edges}, 'csr_{suffix}', 0) AS edge_count;"
            ),
        );
        add(&format!("distance_{suffix}"),"scalar","graph, source, target","distance","Single distance on a typed named graph. Unreachable targets return infinity.",format!("SELECT petgraph_cache_csr_{suffix}({edges}, 'csr_{suffix}', 0); SELECT petgraph_distance_{suffix}('@csr_{suffix}',{b},{a}) AS distance;"));
        let cache = |directed| {
            format!("SELECT petgraph_cache_{suffix}({edges}, 'demo_{suffix}', {directed}) AS edge_count;")
        };
        add(
            &format!("cache_{suffix}"),
            "scalar",
            "edges, name, directed",
            "edge_count",
            "Replace the named graph and its original IDs together.",
            cache(1),
        );
        for (op, args, params, columns, directed, desc) in [
            (
                "edges",
                "",
                String::new(),
                "src, dst, weight",
                1,
                "Read edges with original IDs.",
            ),
            (
                "pagerank",
                ", alpha, iterations",
                ", 0.85, 100".into(),
                "node, score",
                1,
                "Rank a directed named graph with original IDs.",
            ),
            ("capacitated_failure_impact",", sites, capacities, demands, quantities",format!(", [{a}], [2], [{b}], [3]"),"site, baseline_load, baseline_served, baseline_unmet, served, unmet, added_unmet, lost, gained, reassigned, unreachable_unmet, capacity_unmet, baseline_cost, total_cost, cost_delta",0,"Reallocate after each site outage. Counts are units. Cost delta compares served shipments."),
            ("capacitated_failure_impact_within",", sites, capacities, demands, quantities, radius",format!(", [{a}], [2], [{b}], [3], 1"),"site, baseline_load, baseline_served, baseline_unmet, served, unmet, added_unmet, lost, gained, reassigned, unreachable_unmet, capacity_unmet, baseline_cost, total_cost, cost_delta",0,"Reallocate after each site outage. Counts are units. Cost delta compares served shipments."),
            (
                "robust_p_median_diverse",", existing, capacities, candidates, candidate_capacities, p, demands, quantities",format!(", [], [], [{a}], [2], 1, [{b}], [3]"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated, double_swaps, starts, cache_hits, bound_hits",0,"Service-based starts with single and double swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost."),
            ("robust_p_median_within_diverse",", existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius",format!(", [], [], [{a}], [2], 1, [{b}], [3], 2"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated, double_swaps, starts, cache_hits, bound_hits",0,"Service-based starts with single and double swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost."),
            (
                "robust_p_median_multistart",", existing, capacities, candidates, candidate_capacities, p, demands, quantities",format!(", [], [], [{a}], [2], 1, [{b}], [3]"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated, double_swaps, starts, cache_hits, bound_hits",0,"Deterministic multistart with single and double swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost."),
            ("robust_p_median_within_multistart",", existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius",format!(", [], [], [{a}], [2], 1, [{b}], [3], 2"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated, double_swaps, starts, cache_hits, bound_hits",0,"Deterministic multistart with single and double swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost."),
            (
                "robust_p_median_2swap",", existing, capacities, candidates, candidate_capacities, p, demands, quantities",format!(", [], [], [{a}], [2], 1, [{b}], [3]"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated, double_swaps",0,"Greedy and single and double swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost."),
            ("robust_p_median_within_2swap",", existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius",format!(", [], [], [{a}], [2], 1, [{b}], [3], 2"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated, double_swaps",0,"Greedy and single and double swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost."),
            (
                "robust_p_median",", existing, capacities, candidates, candidate_capacities, p, demands, quantities",format!(", [], [], [{a}], [2], 1, [{b}], [3]"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated",0,"Greedy and single swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost."),
            ("robust_p_median_within",", existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius",format!(", [], [], [{a}], [2], 1, [{b}], [3], 2"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated",0,"Greedy and single swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost."),
            (
                "robust_p_median_exact",", existing, capacities, candidates, candidate_capacities, p, demands, quantities",format!(", [], [], [{a}], [2], 1, [{b}], [3]"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, combinations_checked, worst_site, worst_served, worst_unmet",0,"Maximize minimum service after any one active site closes, then normal service, then minimize normal cost."),
            ("robust_p_median_within_exact",", existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius",format!(", [], [], [{a}], [2], 1, [{b}], [3], 2"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, combinations_checked, worst_site, worst_served, worst_unmet",0,"Maximize minimum service after any one active site closes, then normal service, then minimize normal cost."),
            (
                "capacitated_p_median_diverse",", existing, capacities, candidates, candidate_capacities, p, demands, quantities",format!(", [], [], [{a}], [2], 1, [{b}], [3]"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, double_swaps, starts, cache_hits",0,"Service-based starts with single and double swaps. Maximize served units then minimize cost."),
            ("capacitated_p_median_within_diverse",", existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius",format!(", [], [], [{a}], [2], 1, [{b}], [3], 2"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, double_swaps, starts, cache_hits",0,"Service-based starts with single and double swaps. Maximize served units then minimize cost."),
            (
                "capacitated_p_median_multistart",", existing, capacities, candidates, candidate_capacities, p, demands, quantities",format!(", [], [], [{a}], [2], 1, [{b}], [3]"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, double_swaps, starts, cache_hits",0,"Deterministic multistart with single and double swaps. Maximize served units then minimize cost."),
            ("capacitated_p_median_within_multistart",", existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius",format!(", [], [], [{a}], [2], 1, [{b}], [3], 2"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, double_swaps, starts, cache_hits",0,"Deterministic multistart with single and double swaps. Maximize served units then minimize cost."),
            (
                "capacitated_p_median_2swap",", existing, capacities, candidates, candidate_capacities, p, demands, quantities",format!(", [], [], [{a}], [2], 1, [{b}], [3]"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, double_swaps",0,"Greedy capacitated placement and improving single and double swaps. Maximize served units then minimize cost."),
            ("capacitated_p_median_within_2swap",", existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius",format!(", [], [], [{a}], [2], 1, [{b}], [3], 2"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, double_swaps",0,"Greedy capacitated placement and improving single and double swaps. Maximize served units then minimize cost."),
            (
                "capacitated_p_median",", existing, capacities, candidates, candidate_capacities, p, demands, quantities",format!(", [], [], [{a}], [2], 1, [{b}], [3]"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps",0,"Greedy capacitated placement and improving single swaps. Maximize served units then minimize cost."),
            ("capacitated_p_median_within",", existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius",format!(", [], [], [{a}], [2], 1, [{b}], [3], 2"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps",0,"Greedy capacitated placement and improving single swaps. Maximize served units then minimize cost."),
            (
                "capacitated_p_median_exact",", existing, capacities, candidates, candidate_capacities, p, demands, quantities",format!(", [], [], [{a}], [2], 1, [{b}], [3]"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, combinations_checked",0,"Enumerate p new sites with capacities. Maximize served units then minimize cost."),
            ("capacitated_p_median_within_exact",", existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius",format!(", [], [], [{a}], [2], 1, [{b}], [3], 2"),"demand, site, assigned, unmet, unit_cost, total_cost, is_new, combinations_checked",0,"Enumerate p new sites with capacities. Maximize served units then minimize cost."),
            ("min_cost_assignment",", sites, capacities, demands, quantities",format!(", [{a}], [2], [{b}], [3]"),"demand, site, assigned, unmet, unit_cost, total_cost",0,"Maximize served integer units, then minimize cost. NULL site marks unmet units."),
            ("min_cost_assignment_within",", sites, capacities, demands, quantities, radius",format!(", [{a}], [2], [{b}], [3], 2"),"demand, site, assigned, unmet, unit_cost, total_cost",0,"Maximize served integer units, then minimize cost. NULL site marks unmet units."),
            ("p_center",", existing, candidates, p",format!(", [], [{a},{b}], 1"),"site, greedy_cost, max_cost, swaps",0,"Minimize maximum weighted distance with greedy addition and single swaps."),
            ("p_center_weighted",", existing, candidates, p, demand_nodes, weights",format!(", [], [{a},{b}], 1, [{b}], [3]"),"site, greedy_cost, max_cost, swaps",0,"Minimize maximum weighted distance with greedy addition and single swaps."),
            ("p_median_exact",", existing, candidates, p",format!(", [], [{a},{b}], 1"),"site, total_cost, combinations_checked",0,"Enumerate exactly p new sites. Minimize total weighted distance."),
            ("p_median_weighted_exact",", existing, candidates, p, demand_nodes, weights",format!(", [], [{a},{b}], 1, [{b}], [3]"),"site, total_cost, combinations_checked",0,"Enumerate exactly p new sites. Minimize total weighted distance."),
            ("p_center_exact",", existing, candidates, p",format!(", [], [{a},{b}], 1"),"site, max_cost, combinations_checked",0,"Enumerate exactly p new sites. Minimize maximum weighted distance."),
            ("p_center_weighted_exact",", existing, candidates, p, demand_nodes, weights",format!(", [], [{a},{b}], 1, [{b}], [3]"),"site, max_cost, combinations_checked",0,"Enumerate exactly p new sites. Minimize maximum weighted distance."),
            ("max_coverage_exact",", existing, candidates, p, radius",format!(", [], [{a},{b}], 1, 2"),"site, covered_weight, combinations_checked",0,"Enumerate exactly p new sites including redundant sites. Maximize covered weight."),
            ("max_coverage_weighted_exact",", existing, candidates, p, radius, demand_nodes, weights",format!(", [], [{a},{b}], 1, 2, [{b}], [3]"),"site, covered_weight, combinations_checked",0,"Enumerate exactly p new sites including redundant sites. Maximize covered weight."),
            ("p_median",", existing, candidates, p",format!(", [], [{a},{b}], 1"),"site, greedy_cost, total_cost, swaps",0,"Select p additional sites by greedy weighted distance minimization and improving swaps."),
            (                "p_median_weighted",", existing, candidates, p, demand_nodes, weights",format!(", [], [{a},{b}], 1, [{b}], [3]"),"site, greedy_cost, total_cost, swaps",0,"Select p additional sites by greedy weighted distance minimization and improving swaps."),
            ("max_coverage_weighted",", existing, candidates, k, radius, demand_nodes, weights",format!(", [], [{a},{b}], 1, 2, [{b}], [3]"),"step, site, added_count, added_weight, covered_count, covered_weight",0,"Greedily add up to k sites by positive marginal coverage. No optimality guarantee."),
            ("max_coverage",", existing, candidates, k, radius",format!(", [], [{a},{b}], 1, 2"),"step, site, added_count, added_weight, covered_count, covered_weight",0,"Greedily add up to k sites by positive marginal coverage. No optimality guarantee."),
            ("service_coverage",", sources, radius",format!(", [{a},{b}], 2"),"node, nearest_source, nearest_distance, backup_source, backup_distance, coverage_count, failure_penalty",0,"All nodes with distinct in-radius service counts and two closest sources."),
            ("service_failure_impact",", sources, radius",format!(", [{a},{b}], 2"),"source, assigned_count, lost_count, reassigned_count, longer_count, total_extra_distance",0,"Disable each service with routes open."),
            ("k_nearest_sources",
                ", sources, k",
                format!(", [{a},{b}], 2"),
                "node, rank, source, distance",
                0,
                "Rank distinct reachable sources by distance and ID.",
            ),
            (
                "k_nearest_sources_within",
                ", sources, k, radius",
                format!(", [{a},{b}], 2, 2"),
                "node, rank, source, distance",
                1,
                "Rank sources within the inclusive radius.",
            ),
            (
                "multi_source_dijkstra",
                ", sources",
                format!(", [{a},{b}]"),
                "node, nearest_source, distance",
                1,
                "Nearest original source on either graph direction.",
            ),
            (
                "od_distances",
                ", origins, destinations",
                format!(", [{a}], [{b}]"),
                "request_id, origin, destination, distance",
                0,
                "Paired trips with original IDs.",
            ),
            (
                "within_distance",
                ", source, radius",
                format!(", {a}, 2.0"),
                "node, distance",
                1,
                "Nodes within an inclusive finite nonnegative cost.",
            ),
            (
                "dijkstra",
                ", source",
                format!(", {a}"),
                "node, distance",
                1,
                "Compute distances from an original ID on either graph direction.",
            ),
            (
                "scc",
                "",
                String::new(),
                "node, scc_id",
                1,
                "Strong components of a directed named graph.",
            ),
            (
                "louvain",
                "",
                String::new(),
                "node, community_id",
                1,
                "Weighted communities on the undirected projection of a directed named graph.",
            ),
            (
                "connected_components",
                "",
                String::new(),
                "node, component_id",
                0,
                "Connected components of an undirected named graph.",
            ),
        ] {
            let name = format!("{op}_{suffix}");
            add(&name,"scalar",&format!("graph{args}"),columns,desc,format!("{} SELECT unnest(petgraph_{name}('@demo_{suffix}'{params}), recursive := true);",cache(directed)));
        }
        add(
            &format!("encode_{suffix}"),
            "scalar",
            "edges",
            "nodes, edges",
            "Encode sorted distinct IDs as one-based INTEGER keys for all graph algorithms.",
            format!(
                "SELECT g.nodes, g.edges FROM (SELECT petgraph_encode_{suffix}({edges}) AS g);"
            ),
        );
        add(&format!("pagerank_{suffix}_list"),"scalar","edges, alpha, iterations","node, score", "Weighted PageRank with original node IDs.",format!("SELECT unnest(petgraph_pagerank_{suffix}_list({edges},0.85,100), recursive := true);"));
        add(
            &format!("dijkstra_{suffix}_list"),
            "scalar",
            "edges, source",
            "node, distance",
            "Directed single-source distances with original node IDs.",
            format!(
                "SELECT unnest(petgraph_dijkstra_{suffix}_list({edges},{a}), recursive := true);"
            ),
        );
    }
    add(
        "cache_stats",
        "table",
        "",
        "name, nodes, edges, directed, id_type, estimated_bytes",
        "Per-graph estimated storage at bind time.",
        "SELECT * FROM petgraph_cache_stats();".into(),
    );
    add(
        "cache_usage",
        "table",
        "",
        "graph_count, estimated_bytes, limit_bytes",
        "Process registry totals. Zero limit means unlimited.",
        "SELECT * FROM petgraph_cache_usage();".into(),
    );
    add("set_cache_limit","scalar","bytes","previous_limit","Set the process-wide estimated byte budget. Zero disables it.","SELECT petgraph_set_cache_limit(limit_bytes) AS previous_limit FROM petgraph_cache_usage();".into());
    add(
        "drop_prefix",
        "scalar",
        "prefix",
        "dropped",
        "Drop names with a nonempty literal prefix.",
        "SELECT petgraph_drop_prefix('__demo_cleanup_') AS dropped;".into(),
    );
    let start = "SET VARIABLE pg_build_demo = (SELECT petgraph_begin_graph('__stage_demo',1,1));";
    let append = "SELECT petgraph_append_edge(getvariable('pg_build_demo'),1,2,3) AS added;";
    let abort = "SELECT petgraph_abort_graph(getvariable('pg_build_demo')) AS discarded;";
    add(
        "begin_graph",
        "scalar",
        "name, directed, expected_edges",
        "handle",
        "Start an unpublished INTEGER graph. Finish or abort the returned handle.",
        format!("{start} {abort} SELECT getvariable('pg_build_demo') AS handle;"),
    );
    add("append_edge","scalar","handle, src, dst, weight","added","Add one INTEGER edge per input row. Consume all results with sum().",format!("{start} SET VARIABLE pg_added = (SELECT petgraph_append_edge(getvariable('pg_build_demo'),1,2,3)); {abort} SELECT getvariable('pg_added') AS added;"));
    add("finish_graph","scalar","handle","edge_count","Consume handle and publish only if complete and within budget.",format!("{start} {append} SELECT petgraph_finish_graph(getvariable('pg_build_demo')) AS edge_count;"));
    add(
        "abort_graph",
        "scalar",
        "handle",
        "discarded",
        "Discard an unfinished graph. Missing handles return zero.",
        format!("{start} {abort}"),
    );
    add(
        "pending_graphs",
        "table",
        "",
        "handle, name, expected_edges, added_edges, failed",
        "Inspect unpublished process-wide graph builds.",
        "SELECT * FROM petgraph_pending_graphs();".into(),
    );
    add("distance","table","graph, source, target","distance","Stop when the target settles. Directed, finite nonnegative weights. Unreachable returns infinity.","SELECT * FROM petgraph_distance('[(1,2,3),(2,3,4)]',1,3);".into());
    add("multi_source_dijkstra","table","graph, sources","node, nearest_source, distance","Nearest source, smallest ID on ties. Unreachable nodes have NULL source and infinite distance.","SELECT * FROM petgraph_multi_source_dijkstra('[(1,3,2),(2,3,1)]',[1,2]);".into());
    add(
        "od_distances",
        "table",
        "graph, origins, destinations",
        "request_id, origin, destination, distance",
        "Pair requests by position. Request IDs start at one.",
        "SELECT * FROM petgraph_od_distances('[(1,2,3),(2,3,4)]',[1,2],[3,3]);".into(),
    );
    add(
        "within_distance",
        "table",
        "graph, source, radius",
        "node, distance",
        "Reachable nodes up to and including the cost limit.",
        "SELECT * FROM petgraph_within_distance('[(1,2,3)]',1,3);".into(),
    );
    add(
        "k_nearest_sources",
        "table",
        "graph, sources, k",
        "node, rank, source, distance",
        "Up to k reachable sources per node, ordered by cost then ID.",
        "SELECT * FROM petgraph_k_nearest_sources('[(1,3,2),(2,3,1)]',[1,2],2);".into(),
    );
    add(
        "k_nearest_sources_within",
        "table",
        "graph, sources, k, radius",
        "node, rank, source, distance",
        "Rank distinct sources up to the inclusive cost limit.",
        "SELECT * FROM petgraph_k_nearest_sources_within('[(1,3,2),(2,3,1)]',[1,2],2,1);".into(),
    );
    add("service_coverage","table","graph, sources, radius","node, nearest_source, nearest_distance, backup_source, backup_distance, coverage_count, failure_penalty","All nodes with distinct in-radius service counts and two closest sources.","SELECT * FROM petgraph_service_coverage('[(1,3,1),(2,3,2)]',[1,2],2);".into());
    add(
        "service_failure_impact",
        "table",
        "graph, sources, radius",
        "source, assigned_count, lost_count, reassigned_count, longer_count, total_extra_distance",
        "Disable one service at a time while keeping all routes open.",
        "SELECT * FROM petgraph_service_failure_impact('[(1,3,1),(2,3,2)]',[1,2],2);".into(),
    );
    add(
        "max_coverage",
        "table",
        "graph, existing, candidates, k, radius",
        "step, site, added_count, added_weight, covered_count, covered_weight",
        "Greedily add up to k sites by positive marginal coverage. No optimality guarantee.",
        "SELECT * FROM petgraph_max_coverage('[(1,2,1)]',[],[1],1,2);".into(),
    );
    add(
        "max_coverage_weighted",
        "table",
        "graph, existing, candidates, k, radius, demand_nodes, weights",
        "step, site, added_count, added_weight, covered_count, covered_weight",
        "Greedily add up to k sites by positive marginal coverage. No optimality guarantee.",
        "SELECT * FROM petgraph_max_coverage_weighted('[(1,2,1)]',[],[1],1,2,[2],[3]);".into(),
    );
    add(
        "p_median",
        "table",
        "graph, existing, candidates, p",
        "site, greedy_cost, total_cost, swaps",
        "Select p additional sites by greedy weighted distance minimization and improving swaps.",
        "SELECT * FROM petgraph_p_median('[(1,2,1)]',[],[1],1);".into(),
    );
    add(
        "p_median_weighted",
        "table",
        "graph, existing, candidates, p, demand_nodes, weights",
        "site, greedy_cost, total_cost, swaps",
        "Select p additional sites by greedy weighted distance minimization and improving swaps.",
        "SELECT * FROM petgraph_p_median_weighted('[(1,2,1)]',[],[1],1,[2],[3]);".into(),
    );
    add(
        "p_center",
        "table",
        "graph, existing, candidates, p",
        "site, greedy_cost, max_cost, swaps",
        "Minimize maximum weighted distance with greedy addition and single swaps.",
        "SELECT * FROM petgraph_p_center('[(1,2,1)]',[],[1],1);".into(),
    );
    add(
        "p_center_weighted",
        "table",
        "graph, existing, candidates, p, demand_nodes, weights",
        "site, greedy_cost, max_cost, swaps",
        "Minimize maximum weighted distance with greedy addition and single swaps.",
        "SELECT * FROM petgraph_p_center_weighted('[(1,2,1)]',[],[1],1, [2], [3]);".into(),
    );
    add(
        "p_median_exact",
        "table",
        "graph, existing, candidates, p",
        "site, total_cost, combinations_checked",
        "Enumerate exactly p new sites. Minimize total weighted distance.",
        "SELECT * FROM petgraph_p_median_exact('[(1,2,1)]',[],[1],1);".into(),
    );
    add(
        "p_median_weighted_exact",
        "table",
        "graph, existing, candidates, p, demand_nodes, weights",
        "site, total_cost, combinations_checked",
        "Enumerate exactly p new sites. Minimize total weighted distance.",
        "SELECT * FROM petgraph_p_median_weighted_exact('[(1,2,1)]',[],[1],1, [2], [3]);".into(),
    );
    add(
        "p_center_exact",
        "table",
        "graph, existing, candidates, p",
        "site, max_cost, combinations_checked",
        "Enumerate exactly p new sites. Minimize maximum weighted distance.",
        "SELECT * FROM petgraph_p_center_exact('[(1,2,1)]',[],[1],1);".into(),
    );
    add(
        "p_center_weighted_exact",
        "table",
        "graph, existing, candidates, p, demand_nodes, weights",
        "site, max_cost, combinations_checked",
        "Enumerate exactly p new sites. Minimize maximum weighted distance.",
        "SELECT * FROM petgraph_p_center_weighted_exact('[(1,2,1)]',[],[1],1, [2], [3]);".into(),
    );
    add(
        "max_coverage_exact",
        "table",
        "graph, existing, candidates, p, radius",
        "site, covered_weight, combinations_checked",
        "Enumerate exactly p new sites including redundant sites. Maximize covered weight.",
        "SELECT * FROM petgraph_max_coverage_exact('[(1,2,1)]',[],[1],1, 2);".into(),
    );
    add(
        "max_coverage_weighted_exact",
        "table",
        "graph, existing, candidates, p, radius, demand_nodes, weights",
        "site, covered_weight, combinations_checked",
        "Enumerate exactly p new sites including redundant sites. Maximize covered weight.",
        "SELECT * FROM petgraph_max_coverage_weighted_exact('[(1,2,1)]',[],[1],1, 2, [2], [3]);"
            .into(),
    );
    add(
        "min_cost_assignment",
        "table",
        "graph, sites, capacities, demands, quantities",
        "demand, site, assigned, unmet, unit_cost, total_cost",
        "Maximize served integer units, then minimize cost. NULL site marks unmet units.",
        "SELECT * FROM petgraph_min_cost_assignment('[(1,2,1)]',[1],[2],[2],[3]);".into(),
    );
    add(
        "min_cost_assignment_within",
        "table",
        "graph, sites, capacities, demands, quantities, radius",
        "demand, site, assigned, unmet, unit_cost, total_cost",
        "Maximize served integer units, then minimize cost. NULL site marks unmet units.",
        "SELECT * FROM petgraph_min_cost_assignment_within('[(1,2,1)]',[1],[2],[2],[3], 2);".into(),
    );
    add("capacitated_failure_impact","table","graph, sites, capacities, demands, quantities","site, baseline_load, baseline_served, baseline_unmet, served, unmet, added_unmet, lost, gained, reassigned, unreachable_unmet, capacity_unmet, baseline_cost, total_cost, cost_delta","Reallocate after each site outage. Counts are units. Cost delta compares served shipments.","SELECT * FROM petgraph_capacitated_failure_impact('[(1,2,1)]',[1],[2],[2],[3]);".into());
    add("capacitated_failure_impact_within","table","graph, sites, capacities, demands, quantities, radius","site, baseline_load, baseline_served, baseline_unmet, served, unmet, added_unmet, lost, gained, reassigned, unreachable_unmet, capacity_unmet, baseline_cost, total_cost, cost_delta","Reallocate after each site outage. Counts are units. Cost delta compares served shipments.","SELECT * FROM petgraph_capacitated_failure_impact_within('[(1,2,1)]',[1],[2],[2],[3], 1);".into());
    add(
        "robust_p_median_diverse",
        "table",
        "graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities",
        "demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated, double_swaps, starts, cache_hits, bound_hits",
        "Service-based starts with single and double swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost.",
        "SELECT * FROM petgraph_robust_p_median_diverse('[(1,2,1)]',[],[],[1],[2],1,[2],[3]);"
            .into(),
    );
    add("robust_p_median_within_diverse","table","graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius","demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated, double_swaps, starts, cache_hits, bound_hits","Service-based starts with single and double swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost.","SELECT * FROM petgraph_robust_p_median_within_diverse('[(1,2,1)]',[],[],[1],[2],1,[2],[3], 2);".into());
    add(
        "robust_p_median_multistart",
        "table",
        "graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities",
        "demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated, double_swaps, starts, cache_hits, bound_hits",
        "Deterministic multistart with single and double swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost.",
        "SELECT * FROM petgraph_robust_p_median_multistart('[(1,2,1)]',[],[],[1],[2],1,[2],[3]);"
            .into(),
    );
    add("robust_p_median_within_multistart","table","graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius","demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated, double_swaps, starts, cache_hits, bound_hits","Deterministic multistart with single and double swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost.","SELECT * FROM petgraph_robust_p_median_within_multistart('[(1,2,1)]',[],[],[1],[2],1,[2],[3], 2);".into());
    add(
        "robust_p_median_2swap",
        "table",
        "graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities",
        "demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated, double_swaps",
        "Greedy and single and double swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost.",
        "SELECT * FROM petgraph_robust_p_median_2swap('[(1,2,1)]',[],[],[1],[2],1,[2],[3]);"
            .into(),
    );
    add("robust_p_median_within_2swap","table","graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius","demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated, double_swaps","Greedy and single and double swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost.","SELECT * FROM petgraph_robust_p_median_within_2swap('[(1,2,1)]',[],[],[1],[2],1,[2],[3], 2);".into());
    add(
        "robust_p_median",
        "table",
        "graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities",
        "demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated",
        "Greedy and single swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost.",
        "SELECT * FROM petgraph_robust_p_median('[(1,2,1)]',[],[],[1],[2],1,[2],[3]);"
            .into(),
    );
    add("robust_p_median_within","table","graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius","demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, worst_site, worst_served, worst_unmet, plans_pruned, outages_evaluated","Greedy and single swaps. Maximize minimum service after any one active site closes, then normal service, then minimize normal cost.","SELECT * FROM petgraph_robust_p_median_within('[(1,2,1)]',[],[],[1],[2],1,[2],[3], 2);".into());
    add(
        "robust_p_median_exact",
        "table",
        "graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities",
        "demand, site, assigned, unmet, unit_cost, total_cost, is_new, combinations_checked, worst_site, worst_served, worst_unmet",
        "Maximize minimum service after any one active site closes, then normal service, then minimize normal cost.",
        "SELECT * FROM petgraph_robust_p_median_exact('[(1,2,1)]',[],[],[1],[2],1,[2],[3]);"
            .into(),
    );
    add("robust_p_median_within_exact","table","graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius","demand, site, assigned, unmet, unit_cost, total_cost, is_new, combinations_checked, worst_site, worst_served, worst_unmet","Maximize minimum service after any one active site closes, then normal service, then minimize normal cost.","SELECT * FROM petgraph_robust_p_median_within_exact('[(1,2,1)]',[],[],[1],[2],1,[2],[3], 2);".into());
    add(
        "capacitated_p_median_diverse",
        "table",
        "graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities",
        "demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, double_swaps, starts, cache_hits",
        "Service-based starts with single and double swaps. Maximize served units then minimize cost.",
        "SELECT * FROM petgraph_capacitated_p_median_diverse('[(1,2,1)]',[],[],[1],[2],1,[2],[3]);"
            .into(),
    );
    add("capacitated_p_median_within_diverse","table","graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius","demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, double_swaps, starts, cache_hits","Service-based starts with single and double swaps. Maximize served units then minimize cost.","SELECT * FROM petgraph_capacitated_p_median_within_diverse('[(1,2,1)]',[],[],[1],[2],1,[2],[3], 2);".into());
    add(
        "capacitated_p_median_multistart",
        "table",
        "graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities",
        "demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, double_swaps, starts, cache_hits",
        "Deterministic multistart with single and double swaps. Maximize served units then minimize cost.",
        "SELECT * FROM petgraph_capacitated_p_median_multistart('[(1,2,1)]',[],[],[1],[2],1,[2],[3]);"
            .into(),
    );
    add("capacitated_p_median_within_multistart","table","graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius","demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, double_swaps, starts, cache_hits","Deterministic multistart with single and double swaps. Maximize served units then minimize cost.","SELECT * FROM petgraph_capacitated_p_median_within_multistart('[(1,2,1)]',[],[],[1],[2],1,[2],[3], 2);".into());
    add(
        "capacitated_p_median_2swap",
        "table",
        "graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities",
        "demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, double_swaps",
        "Greedy capacitated placement and improving single and double swaps. Maximize served units then minimize cost.",
        "SELECT * FROM petgraph_capacitated_p_median_2swap('[(1,2,1)]',[],[],[1],[2],1,[2],[3]);"
            .into(),
    );
    add("capacitated_p_median_within_2swap","table","graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius","demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps, double_swaps","Greedy capacitated placement and improving single and double swaps. Maximize served units then minimize cost.","SELECT * FROM petgraph_capacitated_p_median_within_2swap('[(1,2,1)]',[],[],[1],[2],1,[2],[3], 2);".into());
    add(
        "capacitated_p_median",
        "table",
        "graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities",
        "demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps",
        "Greedy capacitated placement and improving single swaps. Maximize served units then minimize cost.",
        "SELECT * FROM petgraph_capacitated_p_median('[(1,2,1)]',[],[],[1],[2],1,[2],[3]);"
            .into(),
    );
    add("capacitated_p_median_within","table","graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius","demand, site, assigned, unmet, unit_cost, total_cost, is_new, plans_evaluated, swaps","Greedy capacitated placement and improving single swaps. Maximize served units then minimize cost.","SELECT * FROM petgraph_capacitated_p_median_within('[(1,2,1)]',[],[],[1],[2],1,[2],[3], 2);".into());
    add(
        "capacitated_p_median_exact",
        "table",
        "graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities",
        "demand, site, assigned, unmet, unit_cost, total_cost, is_new, combinations_checked",
        "Enumerate p new sites with capacities. Maximize served units then minimize cost.",
        "SELECT * FROM petgraph_capacitated_p_median_exact('[(1,2,1)]',[],[],[1],[2],1,[2],[3]);"
            .into(),
    );
    add("capacitated_p_median_within_exact","table","graph, existing, capacities, candidates, candidate_capacities, p, demands, quantities, radius","demand, site, assigned, unmet, unit_cost, total_cost, is_new, combinations_checked","Enumerate p new sites with capacities. Maximize served units then minimize cost.","SELECT * FROM petgraph_capacitated_p_median_within_exact('[(1,2,1)]',[],[],[1],[2],1,[2],[3], 2);".into());
    rows.sort_by(|a, b| a[0].cmp(&b[0]));
    rows
}

pub(super) fn table() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_help")
        .with_state::<Vec<Row>, _>(|bind| {
            for name in COLUMNS {
                bind.add_result_column(name, TypeId::Varchar);
            }
            Ok(entries())
        })
        .scan(|rows, chunk| {
            let raw = chunk.as_raw();
            let n = rows.len().min(2048);
            for col in 0..COLUMNS.len() {
                let values: Vec<_> = rows[..n].iter().map(|row| row[col].clone()).collect();
                unsafe { write_varchar_col(raw, col, &values, n) };
            }
            rows.drain(..n);
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}
