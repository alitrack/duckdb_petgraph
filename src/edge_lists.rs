use super::source::Task;
use super::topology::Method;
use super::{build_digraph, pagerank, DiGraph, HashMap, NodeIndex};
use libduckdb_sys::*;
use quack_rs::prelude::*;

pub(super) fn shortest(
    g: &DiGraph<(), f64>,
    ids: &HashMap<i32, NodeIndex>,
    rev: &HashMap<NodeIndex, i32>,
    from: i32,
    to: i32,
) -> Result<(String, f64), String> {
    let node = |id| {
        ids.get(&id)
            .copied()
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

pub(super) fn components(g: &DiGraph<(), f64>, rev: &HashMap<NodeIndex, i32>) -> Vec<(i32, i32)> {
    let mut result = Vec::with_capacity(g.node_count());
    for (id, component) in petgraph::algo::tarjan_scc(g).into_iter().enumerate() {
        result.extend(component.into_iter().map(|n| (rev[&n], id as i32)));
    }
    result
}

#[derive(Clone, Copy)]
enum Algorithm {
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
callback!(louvain, Algorithm::Louvain);
callback!(propagate, Algorithm::Topology(Method::Propagation));
callback!(core_numbers, Algorithm::Topology(Method::Core));
callback!(scc, Algorithm::Scc);
callback!(dijkstra, Algorithm::Source(Task::Distance));
callback!(jaccard, Algorithm::Source(Task::Jaccard));
callback!(adamic_adar, Algorithm::Source(Task::Adamic));
callback!(personal, Algorithm::Source(Task::Personal));
callback!(rank, Algorithm::Rank);
callback!(path, Algorithm::Path);

// DuckDB flattens scalar inputs. LIST offsets address the shared STRUCT child.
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
        Algorithm::Rank | Algorithm::Path => 2,
        Algorithm::Source(Task::Personal) => 3,
        Algorithm::Source(_) => 1,
    };
    let args: Vec<_> = (1..=count).map(|i| VectorReader::new(input, i)).collect();
    let len = duckdb_list_vector_get_size(lists) as usize;
    let child = duckdb_list_vector_get_child(lists);
    let rows = VectorReader::from_vector(child, len);
    let field = |i| VectorReader::from_vector(duckdb_struct_vector_get_child(child, i), len);
    let (src, dst, weight) = (field(0), field(1), field(2));
    let mut labels = Vec::new();
    let mut ranks = Vec::new();
    let mut paths = Vec::new();
    let mut total = 0;
    for row in 0..valid.row_count() {
        if args.iter().any(|a| !a.is_valid(row)) {
            return Err("NULL graph parameter".into());
        }
        let mut edges = Vec::new();
        // LIST on an empty aggregate is NULL.
        if valid.is_valid(row) {
            let entry = &*entries.add(row);
            let end = entry
                .offset
                .checked_add(entry.length)
                .filter(|&v| v <= len as u64)
                .ok_or("invalid edge list")?;
            for i in entry.offset as usize..end as usize {
                if !rows.is_valid(i) || !src.is_valid(i) || !dst.is_valid(i) || !weight.is_valid(i)
                {
                    return Err("NULL edge field".into());
                }
                edges.push((src.read_i32(i), dst.read_i32(i), weight.read_f64(i)));
            }
        }
        let (graph, ids, rev) = build_digraph(&edges);
        let end = match kind {
            Algorithm::Source(task) => {
                let params = if task == Task::Personal {
                    Some((args[1].read_f64(row), args[2].read_i32(row)))
                } else {
                    None
                };
                if task == Task::Distance && !super::valid_path_weights(&graph) {
                    return Err(super::PATH_WEIGHT_ERROR.into());
                }
                ranks.extend(task.calculate(&graph, &ids, &rev, args[0].read_i32(row), params)?);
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
                if !edges.is_empty() {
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
                }
                paths.len()
            }
        };
        let entries = duckdb_vector_get_data(output).cast::<duckdb_list_entry>();
        *entries.add(row) = duckdb_list_entry {
            offset: total as u64,
            length: (end - total) as u64,
        };
        total = end;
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
    let second = duckdb_struct_vector_get_child(child, 1);
    match kind {
        Algorithm::Topology(_) | Algorithm::Louvain | Algorithm::Scc => {
            write_pairs(first, second, labels)
        }
        Algorithm::Source(_) | Algorithm::Rank => write_pairs(first, second, ranks),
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
