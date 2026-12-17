use super::source::Task;
use super::topology::Method;
use super::{build_digraph, pagerank, DiGraph, Forward, Reverse};
use libduckdb_sys::*;
use quack_rs::prelude::*;

pub(super) fn shortest(
    g: &DiGraph<(), f64>,
    ids: &Forward,
    rev: &Reverse,
    from: i32,
    to: i32,
) -> Result<(String, f64), String> {
    let node = |id| {
        ids.get(&id)
            .ok_or_else(|| format!("node '{id}' not in graph"))
    };
    let (start, end) = (node(from)?, node(to)?);
    match petgraph::algo::astar(g, start, |n| n == end, |e| *e.weight(), |_| 0.) {
        Some((cost, nodes)) => {
            if !cost.is_finite() {
                return Err("path cost overflow".into());
            }
            let path = nodes
                .iter()
                .map(|n| rev[n].to_string())
                .collect::<Vec<_>>()
                .join(",");
            Ok((format!("[{path}]"), cost))
        }
        None => Ok(("[]".into(), f64::INFINITY)),
    }
}

pub(super) fn components(g: &DiGraph<(), f64>, rev: &Reverse) -> Vec<(i32, i32)> {
    let mut result = Vec::with_capacity(g.node_count());
    // The recursive Tarjan implementation overflows the host stack on deep paths.
    for (id, component) in petgraph::algo::kosaraju_scc(g).into_iter().enumerate() {
        result.extend(component.into_iter().map(|n| (rev[&n], id as i32)));
    }
    result
}

#[derive(Clone, Copy)]
enum Algorithm {
    Cache,
    Csr,
    Edges,
    Neighbors,
    Connected,
    Mst,
    Between,
    Close,
    Eigen,
    Triangles,
    Clustering,
    Topo,
    Cycle,
    Source(Task),
    Rank,
    Path,
    Topology(Method),
    Scc,
    Louvain,
}

pub(super) fn register(reg: &impl Registrar) -> Result<(), ExtensionError> {
    let edge = LogicalType::struct_type(&[
        ("src", TypeId::Integer),
        ("dst", TypeId::Integer),
        ("weight", TypeId::Double),
    ]);
    let list = || LogicalType::list_from_logical(&edge);
    let output = |a, b| LogicalType::list_from_logical(&LogicalType::struct_type(&[a, b]));
    let function = |name| {
        ScalarFunctionBuilder::new(name)
            .param_logical(list())
            .null_handling(NullHandling::SpecialNullHandling)
    };
    use TypeId::{Double, Integer, Varchar};
    unsafe {
        reg.register_scalar(
            function("petgraph_cache_csr")
                .param(Varchar)
                .param(Integer)
                .returns(Integer)
                .volatile()
                .function(cache_csr),
        )?;
        reg.register_scalar(
            function("petgraph_cache")
                .param(Varchar)
                .param(Integer)
                .returns(Integer)
                .volatile()
                .function(cache),
        )?;
        reg.register_scalar(
            function("petgraph_edges_list")
                .returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
                    &[("src", Integer), ("dst", Integer), ("weight", Double)],
                )))
                .function(edges),
        )?;
        reg.register_scalar(
            function("petgraph_neighbors_list")
                .param(Integer)
                .returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
                    &[("neighbor", Integer), ("weight", Double)],
                )))
                .function(neighbors),
        )?;
        reg.register_scalar(
            function("petgraph_connected_components_list")
                .returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
                    &[("node", Integer), ("component_id", Integer)],
                )))
                .function(connected_components),
        )?;
        reg.register_scalar(
            function("petgraph_mst_list")
                .returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
                    &[("src", Integer), ("dst", Integer), ("weight", Double)],
                )))
                .function(mst),
        )?;
        reg.register_scalar(
            function("petgraph_betweenness_centrality_list")
                .returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
                    &[("node", Integer), ("score", Double)],
                )))
                .function(betweenness_centrality),
        )?;
        reg.register_scalar(
            function("petgraph_closeness_centrality_list")
                .returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
                    &[("node", Integer), ("centrality", Double)],
                )))
                .function(closeness_centrality),
        )?;
        reg.register_scalar(
            function("petgraph_eigenvector_centrality_list")
                .param(Integer)
                .param(Double)
                .returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
                    &[("node", Integer), ("centrality", Double)],
                )))
                .function(eigenvector_centrality),
        )?;
        reg.register_scalar(
            function("petgraph_triangles_list")
                .returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
                    &[("node", Integer), ("triangle_count", Integer)],
                )))
                .function(triangles),
        )?;
        reg.register_scalar(
            function("petgraph_clustering_list")
                .returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
                    &[("node", Integer), ("clustering_coefficient", Double)],
                )))
                .function(clustering),
        )?;
        reg.register_scalar(
            function("petgraph_toposort_list")
                .returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
                    &[("position", Integer), ("node", Integer)],
                )))
                .function(toposort),
        )?;
        reg.register_scalar(
            function("petgraph_is_cyclic_list")
                .returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
                    &[("is_cyclic", Integer)],
                )))
                .function(is_cyclic),
        )?;
        reg.register_scalar(
            function("petgraph_dijkstra_list")
                .param(Integer)
                .returns_logical(output(
                    ("node", Integer),
                    (Task::Distance.value_name(), Double),
                ))
                .function(dijkstra),
        )?;
        reg.register_scalar(
            function("petgraph_jaccard_list")
                .param(Integer)
                .returns_logical(output(
                    ("node", Integer),
                    (Task::Jaccard.value_name(), Double),
                ))
                .function(jaccard),
        )?;
        reg.register_scalar(
            function("petgraph_adamic_adar_list")
                .param(Integer)
                .returns_logical(output(
                    ("node", Integer),
                    (Task::Adamic.value_name(), Double),
                ))
                .function(adamic_adar),
        )?;
        reg.register_scalar(
            function("petgraph_personalized_pagerank_list")
                .param(Integer)
                .param(Double)
                .param(Integer)
                .returns_logical(output(("node", Integer), ("score", Double)))
                .function(personal),
        )?;
        reg.register_scalar(
            function("petgraph_louvain_list")
                .returns_logical(output(("node", Integer), ("community_id", Integer)))
                .function(louvain),
        )?;
        reg.register_scalar(
            function("petgraph_label_propagation_list")
                .returns_logical(output(("node", Integer), ("community_id", Integer)))
                .function(propagate),
        )?;
        reg.register_scalar(
            function("petgraph_k_core_list")
                .returns_logical(output(("node", Integer), ("core_number", Integer)))
                .function(core_numbers),
        )?;
        reg.register_scalar(
            function("petgraph_scc_list")
                .returns_logical(output(("node", Integer), ("scc_id", Integer)))
                .function(scc),
        )?;
        reg.register_scalar(
            function("petgraph_pagerank_list")
                .param(Double)
                .param(Integer)
                .returns_logical(output(("node", Integer), ("score", Double)))
                .function(rank),
        )?;
        reg.register_scalar(
            function("petgraph_shortest_path_list")
                .param(Integer)
                .param(Integer)
                .returns_logical(output(("path", Varchar), ("weight", Double)))
                .function(path),
        )?;
    }
    Ok(())
}

macro_rules! callback {
    ($name:ident, $algorithm:expr) => {
        unsafe extern "C" fn $name(
            info: duckdb_function_info,
            input: duckdb_data_chunk,
            output: duckdb_vector,
        ) {
            let result = std::panic::catch_unwind(|| evaluate($algorithm, input, output));
            if let Err(msg) = result.unwrap_or_else(|_| Err("graph evaluation failed".into())) {
                let error = std::ffi::CString::new(msg).unwrap_or_default();
                duckdb_scalar_function_set_error(info, error.as_ptr());
            }
        }
    };
}
callback!(cache, Algorithm::Cache);
callback!(cache_csr, Algorithm::Csr);
callback!(louvain, Algorithm::Louvain);
callback!(propagate, Algorithm::Topology(Method::Propagation));
callback!(core_numbers, Algorithm::Topology(Method::Core));
callback!(edges, Algorithm::Edges);
callback!(neighbors, Algorithm::Neighbors);
callback!(connected_components, Algorithm::Connected);
callback!(mst, Algorithm::Mst);
callback!(betweenness_centrality, Algorithm::Between);
callback!(closeness_centrality, Algorithm::Close);
callback!(eigenvector_centrality, Algorithm::Eigen);
callback!(triangles, Algorithm::Triangles);
callback!(clustering, Algorithm::Clustering);
callback!(toposort, Algorithm::Topo);
callback!(is_cyclic, Algorithm::Cycle);
callback!(scc, Algorithm::Scc);
callback!(dijkstra, Algorithm::Source(Task::Distance));
callback!(jaccard, Algorithm::Source(Task::Jaccard));
callback!(adamic_adar, Algorithm::Source(Task::Adamic));
callback!(personal, Algorithm::Source(Task::Personal));
callback!(rank, Algorithm::Rank);
callback!(path, Algorithm::Path);

type GetValidity = unsafe extern "C" fn(duckdb_vector) -> *mut u64;
static GET_VALIDITY: std::sync::OnceLock<GetValidity> = std::sync::OnceLock::new();

unsafe extern "C" {
    fn petgraph_can_read_validity(get: GetValidity, vector: duckdb_vector) -> bool;
}

// Use the host function directly. The libduckdb-sys wrapper would put a Rust
// frame between DuckDB's throw and the C++ handler.
pub(super) unsafe fn init_validity(
    info: duckdb_extension_info,
    access: *const duckdb_extension_access,
) -> Result<(), ExtensionError> {
    let missing = || ExtensionError::new("missing duckdb_vector_get_validity");
    let get_api = (*access).get_api.ok_or_else(missing)?;
    let api = get_api(info, c"v1.2.0".as_ptr()).cast::<duckdb_ext_api_v1>();
    if api.is_null() {
        return Err(missing());
    }
    let get = (*api).duckdb_vector_get_validity.ok_or_else(missing)?;
    GET_VALIDITY.get_or_init(|| get);
    Ok(())
}

// DuckDB 1.2 flattens the LIST but can leave an untyped NULL child constant.
// Its validity getter requires a flat vector and VectorReader calls it eagerly.
// Skip empty children and report NULL only if a row actually uses the child.
pub(super) unsafe fn edge_readers(lists: duckdb_vector, len: usize) -> Option<[VectorReader; 4]> {
    if len == 0 {
        return None;
    }
    let get = *GET_VALIDITY.get()?;
    let reader = |v| petgraph_can_read_validity(get, v).then(|| VectorReader::from_vector(v, len));
    let child = duckdb_list_vector_get_child(lists);
    let field = |i| reader(duckdb_struct_vector_get_child(child, i));
    Some([reader(child)?, field(0)?, field(1)?, field(2)?])
}

// LIST offsets address the shared STRUCT child.
unsafe fn evaluate(
    kind: Algorithm,
    input: duckdb_data_chunk,
    output: duckdb_vector,
) -> Result<(), String> {
    let lists = duckdb_data_chunk_get_vector(input, 0);
    let entries = duckdb_vector_get_data(lists).cast::<duckdb_list_entry>();
    let valid = VectorReader::new(input, 0);
    let count = match kind {
        Algorithm::Topology(_) | Algorithm::Scc | Algorithm::Louvain => 0,
        Algorithm::Csr
        | Algorithm::Cache
        | Algorithm::Eigen
        | Algorithm::Rank
        | Algorithm::Path => 2,
        Algorithm::Source(Task::Personal) => 3,
        Algorithm::Neighbors | Algorithm::Source(_) => 1,
        _ => 0,
    };
    let args: Vec<_> = (1..=count).map(|i| VectorReader::new(input, i)).collect();
    let len = duckdb_list_vector_get_size(lists) as usize;
    let fields = edge_readers(lists, len);
    let mut labels = Vec::new();
    let mut ranks = Vec::new();
    let mut triples = Vec::new();
    let mut cycles = Vec::new();
    let mut paths = Vec::new();
    let mut total = 0;
    for row in 0..valid.row_count() {
        if args.iter().any(|a| !a.is_valid(row)) {
            return Err("NULL graph parameter".into());
        }
        let range = if valid.is_valid(row) {
            let entry = &*entries.add(row);
            let end = entry
                .offset
                .checked_add(entry.length)
                .filter(|&v| v <= len as u64)
                .ok_or("invalid edge list")?;
            entry.offset as usize..end as usize
        } else {
            0..0
        };
        let edge = |i| -> Result<(i32, i32, f64), String> {
            let [rows, src, dst, weight] = fields.as_ref().ok_or("NULL edge field")?;
            if !rows.is_valid(i) || !src.is_valid(i) || !dst.is_valid(i) || !weight.is_valid(i) {
                return Err("NULL edge field".into());
            }
            Ok((src.read_i32(i), dst.read_i32(i), weight.read_f64(i)))
        };
        if matches!(kind, Algorithm::Cache | Algorithm::Csr) {
            let name = args[0].read_str(row);
            let directed = args[1].read_i32(row);
            if name.trim().is_empty() || name.contains('\0') || !matches!(directed, 0 | 1) {
                return Err("expected nonempty graph name and directed = 0 or 1".into());
            }
            if range.is_empty() {
                return Err("expected nonempty edge list with finite weights".into());
            }
            let size = i32::try_from(range.len()).map_err(|_| "too many edges")?;
            if matches!(kind, Algorithm::Csr) {
                super::cache::publish_csr(name, range.map(edge), directed == 1, None)?;
            } else {
                let mut builder = super::staging::Builder::default();
                builder.reserve(range.len());
                for i in range {
                    let (a, b, w) = edge(i)?;
                    builder.push(a, b, w)?;
                }
                builder.publish(name, directed == 1)?;
            }
            *duckdb_vector_get_data(output).cast::<i32>().add(row) = size;
            continue;
        }
        let mut edges = Vec::with_capacity(range.len());
        for i in range {
            edges.push(edge(i)?);
        }
        if edges.is_empty() {
            let entries = duckdb_vector_get_data(output).cast::<duckdb_list_entry>();
            *entries.add(row) = duckdb_list_entry {
                offset: total as u64,
                length: 0,
            };
            continue;
        }
        let end = match kind {
            Algorithm::Edges => {
                triples.extend(edges);
                triples.len()
            }
            Algorithm::Connected => {
                let (graph, _, rev) = super::build_undigraph(&edges);
                labels.extend(
                    super::grouped::connected_components(&graph, &rev)
                        .map_err(|e| e.to_string())?,
                );
                labels.len()
            }
            Algorithm::Mst => {
                let (graph, _, rev) = super::build_undigraph(&edges);
                triples.extend(super::grouped::mst(&graph, &rev).map_err(|e| e.to_string())?);
                triples.len()
            }
            Algorithm::Between => {
                let (graph, _, rev) = super::build_undigraph(&edges);
                ranks.extend(
                    super::grouped::betweenness_centrality(&graph, &rev)
                        .map_err(|e| e.to_string())?,
                );
                ranks.len()
            }
            _ => {
                let (graph, ids, rev) = build_digraph(&edges);
                match kind {
                    Algorithm::Neighbors => {
                        ranks.extend(
                            super::grouped::neighbors(&graph, &rev, &ids, args[0].read_i32(row))
                                .map_err(|e| e.to_string())?,
                        );
                        ranks.len()
                    }
                    Algorithm::Close => {
                        ranks.extend(
                            super::grouped::closeness_centrality(&graph, &rev)
                                .map_err(|e| e.to_string())?,
                        );
                        ranks.len()
                    }
                    Algorithm::Eigen => {
                        ranks.extend(
                            super::grouped::eigenvector_centrality(
                                &graph,
                                &rev,
                                args[0].read_i32(row),
                                args[1].read_f64(row),
                            )
                            .map_err(|e| e.to_string())?,
                        );
                        ranks.len()
                    }
                    Algorithm::Triangles => {
                        labels.extend(
                            super::grouped::triangles(&graph, &rev).map_err(|e| e.to_string())?,
                        );
                        labels.len()
                    }
                    Algorithm::Clustering => {
                        ranks.extend(
                            super::grouped::clustering(&graph, &rev).map_err(|e| e.to_string())?,
                        );
                        ranks.len()
                    }
                    Algorithm::Topo => {
                        labels.extend(
                            super::grouped::toposort(&graph, &rev).map_err(|e| e.to_string())?,
                        );
                        labels.len()
                    }
                    Algorithm::Cycle => {
                        cycles.push(i32::from(super::has_cycle(&graph)));
                        cycles.len()
                    }
                    Algorithm::Source(task) => {
                        let params = if task == Task::Personal {
                            Some((args[1].read_f64(row), args[2].read_i32(row)))
                        } else {
                            None
                        };
                        if task == Task::Distance && !super::valid_path_weights(&graph) {
                            return Err(super::PATH_WEIGHT_ERROR.into());
                        }
                        ranks.extend(task.calculate(
                            &graph,
                            &ids,
                            &rev,
                            args[0].read_i32(row),
                            params,
                        )?);
                        ranks.len()
                    }
                    Algorithm::Louvain => {
                        labels.extend(super::community::communities(&graph, &rev)?);
                        labels.len()
                    }
                    Algorithm::Topology(method) => {
                        labels.extend(method.run(&graph, &rev)?);
                        labels.len()
                    }
                    Algorithm::Scc => {
                        labels.extend(components(&graph, &rev));
                        labels.len()
                    }
                    Algorithm::Rank => {
                        let (a, b) = (&args[0], &args[1]);
                        ranks.extend(pagerank::scores(
                            &graph,
                            &rev,
                            a.read_f64(row),
                            b.read_i32(row),
                        )?);
                        ranks.len()
                    }
                    Algorithm::Path => {
                        let (a, b) = (&args[0], &args[1]);

                        if !super::valid_path_weights(&graph) {
                            return Err(super::PATH_WEIGHT_ERROR.into());
                        }
                        paths.push(shortest(
                            &graph,
                            &ids,
                            &rev,
                            a.read_i32(row),
                            b.read_i32(row),
                        )?);
                        paths.len()
                    }
                    _ => unreachable!("undirected or raw input handled above"),
                }
            }
        };
        let entries = duckdb_vector_get_data(output).cast::<duckdb_list_entry>();
        *entries.add(row) = duckdb_list_entry {
            offset: total as u64,
            length: (end - total) as u64,
        };
        total = end;
    }
    if matches!(kind, Algorithm::Cache | Algorithm::Csr) {
        return Ok(());
    }
    let count = total as u64;
    if duckdb_list_vector_reserve(output, count) != duckdb_state_DuckDBSuccess
        || duckdb_list_vector_set_size(output, count) != duckdb_state_DuckDBSuccess
    {
        return Err("cannot allocate graph output".into());
    }
    // Reserve can relocate child buffers. Acquire all pointers after resizing.
    let child = duckdb_list_vector_get_child(output);
    let first = duckdb_struct_vector_get_child(child, 0);
    if matches!(kind, Algorithm::Cycle) {
        let ptr = duckdb_vector_get_data(first).cast::<i32>();
        for (i, value) in cycles.into_iter().enumerate() {
            *ptr.add(i) = value;
        }
        return Ok(());
    }
    let second = duckdb_struct_vector_get_child(child, 1);
    match kind {
        Algorithm::Topology(_) | Algorithm::Louvain | Algorithm::Scc => {
            write_pairs(first, second, labels)
        }
        Algorithm::Csr | Algorithm::Cache | Algorithm::Cycle => unreachable!(),
        Algorithm::Edges | Algorithm::Mst => {
            let a = duckdb_vector_get_data(first).cast::<i32>();
            let b = duckdb_vector_get_data(second).cast::<i32>();
            let c = duckdb_vector_get_data(duckdb_struct_vector_get_child(child, 2)).cast::<f64>();
            for (i, (u, v, w)) in triples.into_iter().enumerate() {
                *a.add(i) = u;
                *b.add(i) = v;
                *c.add(i) = w;
            }
        }
        Algorithm::Connected | Algorithm::Triangles | Algorithm::Topo => {
            write_pairs(first, second, labels)
        }
        Algorithm::Neighbors
        | Algorithm::Between
        | Algorithm::Close
        | Algorithm::Eigen
        | Algorithm::Clustering
        | Algorithm::Source(_)
        | Algorithm::Rank => write_pairs(first, second, ranks),
        Algorithm::Path => {
            let weights = duckdb_vector_get_data(second).cast::<f64>();
            for (i, (text, w)) in paths.into_iter().enumerate() {
                duckdb_vector_assign_string_element_len(
                    first,
                    i as u64,
                    text.as_ptr().cast(),
                    text.len() as u64,
                );
                *weights.add(i) = w;
            }
        }
    }
    Ok(())
}

// The registered STRUCT fields must be INTEGER and T respectively.
unsafe fn write_pairs<T>(first: duckdb_vector, second: duckdb_vector, values: Vec<(i32, T)>) {
    let nodes = duckdb_vector_get_data(first).cast::<i32>();
    let labels = duckdb_vector_get_data(second).cast::<T>();
    for (i, (node, value)) in values.into_iter().enumerate() {
        *nodes.add(i) = node;
        *labels.add(i) = value;
    }
}
