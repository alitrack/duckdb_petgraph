use super::{build_digraph, DiGraph, HashMap, NodeIndex};
use libduckdb_sys::*;
use quack_rs::prelude::*;

pub(super) fn scores(
    g: &DiGraph<(), f64>,
    ids: &HashMap<NodeIndex, i32>,
    alpha: f64,
    iterations: i32,
) -> Result<Vec<(i32, f64)>, &'static str> {
    if !(0.0..=1.0).contains(&alpha) || iterations < 1 {
        return Err("expected alpha in [0,1] and positive iterations");
    }
    let n = g.node_count();
    if n == 0 {
        return Ok(Vec::new());
    }
    let mut out = vec![0.0; n];
    for edge in g.raw_edges() {
        let w = edge.weight;
        let total = &mut out[edge.source().index()];
        *total += w;
        if w < 0.0 || !total.is_finite() {
            return Err("PageRank requires finite nonnegative weights and finite outgoing sums");
        }
    }
    let mut rank = vec![1.0 / n as f64; n];
    let mut next = vec![0.0; n];
    for _ in 0..iterations {
        let dangling: f64 = rank
            .iter()
            .zip(&out)
            .filter(|(_, w)| **w == 0.0)
            .map(|(r, _)| *r)
            .sum();
        next.fill(((1.0 - alpha) + alpha * dangling) / n as f64);
        for edge in g.raw_edges() {
            if edge.weight > 0.0 {
                let src = edge.source().index();
                next[edge.target().index()] += alpha * rank[src] * (edge.weight / out[src]);
            }
        }
        std::mem::swap(&mut next, &mut rank);
    }
    let mut result: Vec<_> = rank
        .into_iter()
        .enumerate()
        .map(|(i, r)| (ids[&NodeIndex::new(i)], r))
        .collect();
    result.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    Ok(result)
}

pub(super) fn register(reg: &impl Registrar) -> Result<(), ExtensionError> {
    let edge = LogicalType::struct_type(&[
        ("src", TypeId::Integer),
        ("dst", TypeId::Integer),
        ("weight", TypeId::Double),
    ]);
    let score = LogicalType::struct_type(&[("node", TypeId::Integer), ("score", TypeId::Double)]);
    let builder = ScalarFunctionBuilder::new("petgraph_pagerank_list")
        .param_logical(LogicalType::list_from_logical(&edge))
        .param(TypeId::Double)
        .param(TypeId::Integer)
        .returns_logical(LogicalType::list_from_logical(&score))
        .null_handling(NullHandling::SpecialNullHandling)
        .function(run);
    unsafe { reg.register_scalar(builder) }
}

unsafe extern "C" fn run(
    info: duckdb_function_info,
    input: duckdb_data_chunk,
    output: duckdb_vector,
) {
    let result = std::panic::catch_unwind(|| evaluate(input, output));
    if let Err(msg) = result.unwrap_or(Err("PageRank failed")) {
        let error = std::ffi::CString::new(msg).unwrap_or_default();
        duckdb_scalar_function_set_error(info, error.as_ptr());
    }
}

// DuckDB passes flattened scalar arguments. LIST offsets refer to the shared STRUCT child.
unsafe fn evaluate(input: duckdb_data_chunk, output: duckdb_vector) -> Result<(), &'static str> {
    let lists = duckdb_data_chunk_get_vector(input, 0);
    let entries = duckdb_vector_get_data(lists).cast::<duckdb_list_entry>();
    let valid = VectorReader::new(input, 0);
    let alpha = VectorReader::new(input, 1);
    let iters = VectorReader::new(input, 2);
    let len = duckdb_list_vector_get_size(lists) as usize;
    let child = duckdb_list_vector_get_child(lists);
    let rows = VectorReader::from_vector(child, len);
    let field = |i| VectorReader::from_vector(duckdb_struct_vector_get_child(child, i), len);
    let (src, dst, weight) = (field(0), field(1), field(2));
    let mut results = Vec::new();
    for row in 0..valid.row_count() {
        if !alpha.is_valid(row) || !iters.is_valid(row) {
            return Err("NULL PageRank parameter");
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
                    return Err("NULL edge field");
                }
                edges.push((src.read_i32(i), dst.read_i32(i), weight.read_f64(i)));
            }
        }
        let (graph, _, ids) = build_digraph(&edges);
        let data = scores(&graph, &ids, alpha.read_f64(row), iters.read_i32(row))?;
        let entry = duckdb_vector_get_data(output)
            .cast::<duckdb_list_entry>()
            .add(row);
        *entry = duckdb_list_entry {
            offset: results.len() as u64,
            length: data.len() as u64,
        };
        results.extend(data);
    }
    let count = results.len() as u64;
    if duckdb_list_vector_reserve(output, count) != duckdb_state_DuckDBSuccess
        || duckdb_list_vector_set_size(output, count) != duckdb_state_DuckDBSuccess
    {
        return Err("cannot allocate PageRank output");
    }
    let child = duckdb_list_vector_get_child(output);
    let nodes = duckdb_vector_get_data(duckdb_struct_vector_get_child(child, 0)).cast::<i32>();
    let ranks = duckdb_vector_get_data(duckdb_struct_vector_get_child(child, 1)).cast::<f64>();
    for (i, (node, rank)) in results.into_iter().enumerate() {
        *nodes.add(i) = node;
        *ranks.add(i) = rank;
    }
    Ok(())
}
