use petgraph::{
    algo,
    data::Element,
    graph::{DiGraph, NodeIndex, UnGraph},
    visit::{Dfs, EdgeRef, Reversed},
};
use rustworkx_core::centrality::{
    betweenness_centrality as rwc_betweenness, closeness_centrality as rwc_closeness,
};
use quack_rs::{
    prelude::*,
    table::TableFunctionBuilder,
    types::{LogicalType, TypeId},
};
use std::{
    collections::{HashMap, HashSet},
    error::Error,
    sync::{Arc, LazyLock, RwLock},
};

// ═══════════════════════════════════════════════
// Global Graph Registry
// ═══════════════════════════════════════════════

#[path = "indexes.rs"]
mod indexes;
#[path = "packed.rs"]
mod packed;
const CSR_UNSUPPORTED: &str = "CSR supports only Dijkstra and distance queries; use petgraph_cache for other algorithms";
#[path = "distance.rs"]
mod distance;
#[path = "routes.rs"]
mod routes;
use indexes::{Forward, Reverse};

#[derive(Clone)]
enum CachedGraph {
    Csr {
        graph: Arc<packed::Packed>,
        id_to_ni: Arc<Forward>,
        ni_to_id: Arc<Reverse>,
        edge_count: usize,
        directed: bool,
    },
    Directed {
        valid_path_weights: bool,
        graph: Arc<DiGraph<(), f64>>,
        id_to_ni: Arc<Forward>,
        ni_to_id: Arc<Reverse>,
        node_count: usize,
        edge_count: usize,
    },
    Undirected {
        valid_path_weights: bool,
        graph: Arc<UnGraph<(), f64>>,
        id_to_ni: Arc<Forward>,
        ni_to_id: Arc<Reverse>,
        node_count: usize,
        edge_count: usize,
    },
}

#[derive(Clone)]
struct StoredGraph {
    bytes: i64,
    graph: CachedGraph,
    dictionary: Option<Arc<typed_ids::Dictionary>>,
}

impl StoredGraph {
    fn integer(&self) -> Result<&CachedGraph, ExtensionError> {
        if self.dictionary.is_some() {
            return Err(ExtensionError::new("typed graph requires a matching BIGINT or VARCHAR query"));
        }
        Ok(&self.graph)
    }
}

#[path = "cache.rs"]
mod cache;
#[path = "staging.rs"]
mod staging;
static GRAPH_REGISTRY: LazyLock<RwLock<cache::Registry>> = LazyLock::new(Default::default);

// ═══════════════════════════════════════════════
// Utilities
// ═══════════════════════════════════════════════

type EdgeList = Vec<(i32, i32, f64)>;
type DiGraphParts = (DiGraph<(), f64>, Forward, Reverse);
type UnGraphParts = (UnGraph<(), f64>, Forward, Reverse);

fn parse_edges(raw: &str) -> std::result::Result<EdgeList, Box<dyn Error>> {
    let s = raw.trim();
    if !s.starts_with('[') || !s.ends_with(']') {
        return Err("edges: expected [...] format".into());
    }
    let inner = &s[1..s.len() - 1];
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut edges = Vec::new();
    let mut depth = 0;
    let mut current = String::new();
    for ch in inner.chars() {
        match ch {
            '(' => {
                if depth == 0 { current.clear(); }
                depth += 1;
                if depth > 1 { current.push(ch); }
            }
            ')' => {
                depth -= 1;
                if depth == 0 {
                    let cleaned = current.trim();
                    let parts: Vec<&str> = cleaned.splitn(3, ',').collect();
                    if parts.len() < 2 {
                        return Err(format!("edge: expected (src,dst[,weight]), got ({cleaned})").into());
                    }
                    let src: i32 = parts[0].trim().parse()?;
                    let dst: i32 = parts[1].trim().parse()?;
                    let weight: f64 = if parts.len() >= 3 { parts[2].trim().parse()? } else { 1.0 };
                    edges.push((src, dst, weight));
                } else { current.push(ch); }
            }
            ',' => { if depth != 0 { current.push(ch); } }
            _ => current.push(ch),
        }
    }
    Ok(edges)
}

fn build_digraph(edges: &[(i32, i32, f64)]) -> DiGraphParts {
    let mut graph = DiGraph::with_capacity(0, edges.len());
    let mut ids = Forward::default();
    let mut rev = Reverse::default();
    for &(a,b,w) in edges {
        let u = ids.intern(a, &mut rev, &mut graph);
        let v = ids.intern(b, &mut rev, &mut graph);
        graph.add_edge(u, v, w);
    }
    (graph, ids, rev)
}

fn build_undigraph(edges: &[(i32, i32, f64)]) -> UnGraphParts {
    let (graph, ids, rev) = build_digraph(edges);
    (graph.into_edge_type(), ids, rev)
}

type Snapshot<G> = (Arc<G>, Arc<Forward>, Arc<Reverse>);

const PATH_WEIGHT_ERROR: &str = "shortest path requires finite nonnegative weights";

fn valid_path_weights(g: &DiGraph<(), f64>) -> bool {
    g.raw_edges().iter().all(|e| e.weight.is_finite() && e.weight >= 0.)
}

fn resolve_digraph(param: &str) -> std::result::Result<Snapshot<DiGraph<(), f64>>, Box<dyn Error>> {
    resolve_directed(param, false)
}

fn resolve_directed(param: &str, for_path: bool) -> std::result::Result<Snapshot<DiGraph<(), f64>>, Box<dyn Error>> {
    if let Some(name) = param.strip_prefix('@') {
        let reg = GRAPH_REGISTRY.read().map_err(|e| e.to_string())?;
        match reg.get(name).map(StoredGraph::integer).transpose()? {
            Some(CachedGraph::Directed { valid_path_weights: false, .. }) if for_path => Err(PATH_WEIGHT_ERROR.into()),
            Some(CachedGraph::Directed { graph, id_to_ni, ni_to_id, .. }) => Ok((
                Arc::clone(graph), Arc::clone(id_to_ni), Arc::clone(ni_to_id),
            )),
            Some(CachedGraph::Csr { .. }) => Err(CSR_UNSUPPORTED.into()),
            Some(_) => Err(format!("graph '@{name}' is not a directed graph").into()),
            None => Err(format!("graph '@{name}' not found").into()),
        }
    } else {
        let edges = parse_edges(param)?;
        let (g, ids, rev) = build_digraph(&edges);
        if for_path && !valid_path_weights(&g) { return Err(PATH_WEIGHT_ERROR.into()); }
        Ok((Arc::new(g), Arc::new(ids), Arc::new(rev)))
    }
}

fn resolve_undigraph(param: &str) -> std::result::Result<Snapshot<UnGraph<(), f64>>, Box<dyn Error>> {
    if let Some(name) = param.strip_prefix('@') {
        let reg = GRAPH_REGISTRY.read().map_err(|e| e.to_string())?;
        match reg.get(name).map(StoredGraph::integer).transpose()? {
            Some(CachedGraph::Undirected { graph, id_to_ni, ni_to_id, .. }) => Ok((
                Arc::clone(graph), Arc::clone(id_to_ni), Arc::clone(ni_to_id),
            )),
            Some(CachedGraph::Csr { .. }) => Err(CSR_UNSUPPORTED.into()),
            Some(_) => Err(format!("graph '@{name}' is not an undirected graph").into()),
            None => Err(format!("graph '@{name}' not found").into()),
        }
    } else {
        let edges = parse_edges(param)?;
        let (g, ids, rev) = build_undigraph(&edges);
        Ok((Arc::new(g), Arc::new(ids), Arc::new(rev)))
    }
}

// ═══════════════════════════════════════════════
// FFI helpers for writing to DuckDB vectors
// ═══════════════════════════════════════════════

use libduckdb_sys::{
    duckdb_data_chunk, duckdb_data_chunk_get_vector, duckdb_data_chunk_set_size,
    duckdb_get_list_child, duckdb_get_list_size, duckdb_is_null_value,
    duckdb_vector_assign_string_element_len, duckdb_vector_get_data, idx_t,
};

unsafe fn write_i32_col(chunk: duckdb_data_chunk, col: usize, data: &[i32], n: usize) {
    let vec = duckdb_data_chunk_get_vector(chunk, col as idx_t);
    let ptr = duckdb_vector_get_data(vec).cast::<i32>();
    for (i, &v) in data.iter().enumerate().take(n) {
        *ptr.add(i) = v;
    }
}

unsafe fn write_f64_col(chunk: duckdb_data_chunk, col: usize, data: &[f64], n: usize) {
    let vec = duckdb_data_chunk_get_vector(chunk, col as idx_t);
    let ptr = duckdb_vector_get_data(vec).cast::<f64>();
    for (i, &v) in data.iter().enumerate().take(n) {
        *ptr.add(i) = v;
    }
}

unsafe fn write_varchar_col(chunk: duckdb_data_chunk, col: usize, data: &[String], n: usize) {
    let vec = duckdb_data_chunk_get_vector(chunk, col as idx_t);
    for (i, s) in data.iter().enumerate().take(n) {
        duckdb_vector_assign_string_element_len(
            vec,
            i as idx_t,
            s.as_ptr().cast::<std::os::raw::c_char>(),
            s.len() as idx_t,
        );
    }
}

// ═══════════════════════════════════════════════
// FFI helpers for reading LIST-typed parameters
// ═══════════════════════════════════════════════

fn list_child(list: &quack_rs::value::Value, i: usize) -> Result<quack_rs::value::Value, ExtensionError> {
    // The parent lives throughout the call. DuckDB gives ownership of each child to Value.
    let child = unsafe { quack_rs::value::Value::from_raw(duckdb_get_list_child(list.as_raw(), i as idx_t)) };
    if child.is_null() || unsafe { duckdb_is_null_value(child.as_raw()) } {
        return Err(ExtensionError::new(format!("NULL edge field at index {i}")));
    }
    Ok(child)
}

// ═══════════════════════════════════════════════
// 1. petgraph_build_graph
// ═══════════════════════════════════════════════

struct BuildGraphState { name: String, node_count: usize, edge_count: usize, directed: bool, done: bool }

fn cache_graph(name: &str, edges: &[(i32,i32,f64)], directed: bool) -> Result<(usize,usize), ExtensionError> {
    cache_with_ids(name, edges, directed, None)
}

fn cache_with_ids(name: &str, edges: &[(i32,i32,f64)], directed: bool,
                  dictionary: Option<Arc<typed_ids::Dictionary>>) -> Result<(usize,usize), ExtensionError> {
    publish_graph(name, build_digraph(edges), directed, dictionary)
}

fn publish_graph(name: &str, (g, id_to_ni, ni_to_id): DiGraphParts, directed: bool,
                 dictionary: Option<Arc<typed_ids::Dictionary>>) -> Result<(usize,usize), ExtensionError> {
    let (nc, ec, cached) = if directed {
        let nc = g.node_count();
        let ec = g.edge_count();
        (
            nc,
            ec,
            CachedGraph::Directed {
                valid_path_weights: valid_path_weights(&g), graph: Arc::new(g),
                id_to_ni: Arc::new(id_to_ni),
                ni_to_id: Arc::new(ni_to_id),
                node_count: nc,
                edge_count: ec,
            },
        )
    } else {
        let valid_path_weights = valid_path_weights(&g);
        let g = g.into_edge_type::<petgraph::Undirected>();
        let nc = g.node_count();
        let ec = g.edge_count();
        (
            nc,
            ec,
            CachedGraph::Undirected {
                valid_path_weights, graph: Arc::new(g),
                id_to_ni: Arc::new(id_to_ni),
                ni_to_id: Arc::new(ni_to_id),
                node_count: nc,
                edge_count: ec,
            },
        )
    };
    publish_snapshot(name, cached, dictionary, nc, ec)
}

fn publish_snapshot(name: &str, cached: CachedGraph, dictionary: Option<Arc<typed_ids::Dictionary>>,
                    nc: usize, ec: usize) -> Result<(usize,usize), ExtensionError> {
    let mut item = StoredGraph { graph: cached, dictionary, bytes: 0 };
    item.bytes = item.estimate(name)?;
    let mut reg = GRAPH_REGISTRY
        .write()
        .map_err(|e| ExtensionError::new(e.to_string()))?;
    let old = reg.insert(name.to_owned(), item)?;
    drop(reg);
    drop(old);
    Ok((nc, ec))
}

fn build_petgraph_build_graph() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_build_graph")
        .param(TypeId::Varchar).param(TypeId::Varchar).param(TypeId::Integer)
        .with_state::<BuildGraphState, _>(|bind| {
            if bind.parameter_count() < 3 {
                return Err(ExtensionError::new("petgraph_build_graph: expected 3 params (name, edges_str, directed)"));
            }
            let name = unsafe { bind.get_parameter_value(0) }.as_str_or("").to_string();
            let edges_str = unsafe { bind.get_parameter_value(1) }.as_str_or("").to_string();
            let directed = unsafe { bind.get_parameter_value(2) }.as_i64_or(0) != 0;
            let edges = parse_edges(&edges_str).map_err(|e| ExtensionError::new(e.to_string()))?;

            let (nc, ec) = cache_graph(&name, &edges, directed)?;
            bind.add_result_column("name", TypeId::Varchar);
            bind.add_result_column("nodes", TypeId::Integer);
            bind.add_result_column("edges", TypeId::Integer);
            bind.add_result_column("directed", TypeId::Integer);
            Ok(BuildGraphState { name, node_count: nc, edge_count: ec, directed, done: false })
        })
        .scan(|state, chunk| {
            if state.done { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            state.done = true;
            let raw = chunk.as_raw();
            unsafe { write_varchar_col(raw, 0, std::slice::from_ref(&state.name), 1) };
            unsafe { write_i32_col(raw, 1, &[state.node_count as i32], 1) };
            unsafe { write_i32_col(raw, 2, &[state.edge_count as i32], 1) };
            unsafe { write_i32_col(raw, 3, &[state.directed as i32], 1) };
            unsafe { duckdb_data_chunk_set_size(raw, 1) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 2. petgraph_list_graphs
// ═══════════════════════════════════════════════

struct ListGraphsState { entries: Vec<(String, usize, usize, bool)>, offset: usize }

fn build_petgraph_list_graphs() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_list_graphs")
        .with_state::<ListGraphsState, _>(|bind| {
            let reg = GRAPH_REGISTRY.read().map_err(|e| ExtensionError::new(e.to_string()))?;
            let mut entries = Vec::new();
            for (name, g) in reg.iter() {
                match &g.graph {
                    CachedGraph::Csr { ni_to_id, edge_count, directed, .. } => entries.push((name.clone(), ni_to_id.0.len(), *edge_count, *directed)),
                    CachedGraph::Directed { node_count, edge_count, .. } => entries.push((name.clone(), *node_count, *edge_count, true)),
                    CachedGraph::Undirected { node_count, edge_count, .. } => entries.push((name.clone(), *node_count, *edge_count, false)),
                }
            }
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            bind.add_result_column("name", TypeId::Varchar);
            bind.add_result_column("nodes", TypeId::Integer);
            bind.add_result_column("edges", TypeId::Integer);
            bind.add_result_column("directed", TypeId::Integer);
            Ok(ListGraphsState { entries, offset: 0 })
        })
        .scan(|state, chunk| {
            let remaining = state.entries.len().saturating_sub(state.offset);
            let n = remaining.min(2048);
            if n == 0 { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            let raw = chunk.as_raw();
            let slice = &state.entries[state.offset..state.offset + n];
            let names: Vec<String> = slice.iter().map(|e| e.0.clone()).collect();
            let nodes: Vec<i32> = slice.iter().map(|e| e.1 as i32).collect();
            let edges: Vec<i32> = slice.iter().map(|e| e.2 as i32).collect();
            let directed: Vec<i32> = slice.iter().map(|e| e.3 as i32).collect();
            unsafe { write_varchar_col(raw, 0, &names, n) };
            unsafe { write_i32_col(raw, 1, &nodes, n) };
            unsafe { write_i32_col(raw, 2, &edges, n) };
            unsafe { write_i32_col(raw, 3, &directed, n) };
            state.offset += n;
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 3. petgraph_drop_graph
// ═══════════════════════════════════════════════

struct DropGraphState { name: String, existed: bool, done: bool }

fn build_petgraph_drop_graph() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_drop_graph")
        .param(TypeId::Varchar)
        .with_state::<DropGraphState, _>(|bind| {
            if bind.parameter_count() < 1 {
                return Err(ExtensionError::new("petgraph_drop_graph: expected 1 param (name)"));
            }
            let name = unsafe { bind.get_parameter_value(0) }.as_str_or("").to_string();
            let mut reg = GRAPH_REGISTRY.write().map_err(|e| ExtensionError::new(e.to_string()))?;
            let removed = reg.remove(&name);
            drop(reg);
            let existed = removed.is_some();
            bind.add_result_column("name", TypeId::Varchar);
            bind.add_result_column("dropped", TypeId::Integer);
            Ok(DropGraphState { name, existed, done: false })
        })
        .scan(|state, chunk| {
            if state.done { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            state.done = true;
            let raw = chunk.as_raw();
            unsafe { write_varchar_col(raw, 0, std::slice::from_ref(&state.name), 1) };
            unsafe { write_i32_col(raw, 1, &[state.existed as i32], 1) };
            unsafe { duckdb_data_chunk_set_size(raw, 1) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 4. petgraph_shortest_path
// ═══════════════════════════════════════════════

struct SpState { path: String, weight: f64, done: bool }

fn build_petgraph_shortest_path() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_shortest_path")
        .param(TypeId::Varchar).param(TypeId::Integer).param(TypeId::Integer)
        .with_state::<SpState, _>(|bind| {
            if bind.parameter_count() < 3 {
                return Err(ExtensionError::new("petgraph_shortest_path: expected 3 params (graph, from, to)"));
            }
            let (graph_str, from, to) = distance::pair(bind)?;
            let (g, id_to_ni, ni_to_id) = resolve_directed(&graph_str, true).map_err(|e| ExtensionError::new(e.to_string()))?;

            let (path, total_weight) = edge_lists::shortest(&g, &id_to_ni, &ni_to_id, from, to)
                .map_err(ExtensionError::new)?;
            bind.add_result_column("path", TypeId::Varchar);
            bind.add_result_column("weight", TypeId::Double);
            Ok(SpState { path, weight: total_weight, done: false })
        })
        .scan(|state, chunk| {
            if state.done { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            state.done = true;
            let raw = chunk.as_raw();
            unsafe { write_varchar_col(raw, 0, std::slice::from_ref(&state.path), 1) };
            unsafe { write_f64_col(raw, 1, &[state.weight], 1) };
            unsafe { duckdb_data_chunk_set_size(raw, 1) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 5. petgraph_connected_components
// ═══════════════════════════════════════════════

struct CcState { data: Vec<(i32, i32)>, offset: usize }

fn build_petgraph_connected_components() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_connected_components")
        .param(TypeId::Varchar)
        .with_state::<CcState, _>(|bind| {
            let param = unsafe { bind.get_parameter_value(0) }.as_str_or("").to_string();
            let (g, _, ni_to_id) = resolve_undigraph(&param).map_err(|e| ExtensionError::new(e.to_string()))?;
            let data = grouped::connected_components(&g, &ni_to_id)?;
            bind.add_result_column("node", TypeId::Integer);
            bind.add_result_column("component_id", TypeId::Integer);
            Ok(CcState { data, offset: 0 })
        })
        .scan(|state, chunk| {
            let remaining = state.data.len().saturating_sub(state.offset);
            let n = remaining.min(2048);
            if n == 0 { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            let raw = chunk.as_raw();
            let slice = &state.data[state.offset..state.offset + n];
            let nodes: Vec<i32> = slice.iter().map(|r| r.0).collect();
            let comps: Vec<i32> = slice.iter().map(|r| r.1).collect();
            unsafe { write_i32_col(raw, 0, &nodes, n) };
            unsafe { write_i32_col(raw, 1, &comps, n) };
            state.offset += n;
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 6. petgraph_pagerank
// ═══════════════════════════════════════════════

struct PrState { data: Vec<(i32, f64)>, offset: usize }

#[path = "pagerank.rs"]
mod pagerank;
#[path = "edge_lists.rs"]
mod edge_lists;
#[path = "typed_ids.rs"]
mod typed_ids;
#[path = "grouped.rs"]
mod grouped;
#[path = "source.rs"]
mod source;

fn build_petgraph_pagerank() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_pagerank")
        .param(TypeId::Varchar).param(TypeId::Double).param(TypeId::Integer)
        .with_state::<PrState, _>(|bind| {
            if bind.parameter_count() < 3 {
                return Err(ExtensionError::new("petgraph_pagerank: expected 3 params (graph, alpha, iterations)"));
            }
            let (g, _, ni_to_id) = resolve_digraph(&unsafe { bind.get_parameter_value(0) }.as_str_or("")).map_err(|e| ExtensionError::new(e.to_string()))?;
            let alpha = unsafe { bind.get_parameter_value(1) }.as_f64_or(0.85);
            let iterations = unsafe { bind.get_parameter_value(2) }.as_i32_or(20);
            let data = pagerank::scores(&g, &ni_to_id, alpha, iterations).map_err(ExtensionError::new)?;
            bind.add_result_column("node", TypeId::Integer);
            bind.add_result_column("score", TypeId::Double);
            Ok(PrState { data, offset: 0 })
        })
        .scan(|state, chunk| {
            let remaining = state.data.len().saturating_sub(state.offset);
            let n = remaining.min(2048);
            if n == 0 { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            let raw = chunk.as_raw();
            let slice = &state.data[state.offset..state.offset + n];
            let nodes: Vec<i32> = slice.iter().map(|r| r.0).collect();
            let scores: Vec<f64> = slice.iter().map(|r| r.1).collect();
            unsafe { write_i32_col(raw, 0, &nodes, n) };
            unsafe { write_f64_col(raw, 1, &scores, n) };
            state.offset += n;
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 7. petgraph_betweenness_centrality
// ═══════════════════════════════════════════════

struct BcState { data: Vec<(i32, f64)>, offset: usize }

fn build_petgraph_betweenness_centrality() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_betweenness_centrality")
        .param(TypeId::Varchar)
        .with_state::<BcState, _>(|bind| {
            let (g, _, ni_to_id) = resolve_undigraph(&unsafe { bind.get_parameter_value(0) }.as_str_or("")).map_err(|e| ExtensionError::new(e.to_string()))?;
            let data = grouped::betweenness_centrality(&g, &ni_to_id)?;
            bind.add_result_column("node", TypeId::Integer);
            bind.add_result_column("score", TypeId::Double);
            Ok(BcState { data, offset: 0 })
        })
        .scan(|state, chunk| {
            let remaining = state.data.len().saturating_sub(state.offset);
            let n = remaining.min(2048);
            if n == 0 { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            let raw = chunk.as_raw();
            let slice = &state.data[state.offset..state.offset + n];
            let nodes: Vec<i32> = slice.iter().map(|r| r.0).collect();
            let scores: Vec<f64> = slice.iter().map(|r| r.1).collect();
            unsafe { write_i32_col(raw, 0, &nodes, n) };
            unsafe { write_f64_col(raw, 1, &scores, n) };
            state.offset += n;
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 8. petgraph_scc (iterative Kosaraju)
// ═══════════════════════════════════════════════

struct SccState { data: Vec<(i32, i32)>, offset: usize }

fn build_petgraph_scc() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_scc")
        .param(TypeId::Varchar)
        .with_state::<SccState, _>(|bind| {
            let (g, _, ni_to_id) = resolve_digraph(&unsafe { bind.get_parameter_value(0) }.as_str_or("")).map_err(|e| ExtensionError::new(e.to_string()))?;
            let data = edge_lists::components(&g, &ni_to_id);
            bind.add_result_column("node", TypeId::Integer);
            bind.add_result_column("scc_id", TypeId::Integer);
            Ok(SccState { data, offset: 0 })
        })
        .scan(|state, chunk| {
            let remaining = state.data.len().saturating_sub(state.offset);
            let n = remaining.min(2048);
            if n == 0 { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            let raw = chunk.as_raw();
            let slice = &state.data[state.offset..state.offset + n];
            let nodes: Vec<i32> = slice.iter().map(|r| r.0).collect();
            let comps: Vec<i32> = slice.iter().map(|r| r.1).collect();
            unsafe { write_i32_col(raw, 0, &nodes, n) };
            unsafe { write_i32_col(raw, 1, &comps, n) };
            state.offset += n;
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 9. petgraph_mst (Kruskal)
// ═══════════════════════════════════════════════

struct MstState { data: Vec<(i32, i32, f64)>, offset: usize }

fn build_petgraph_mst() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_mst")
        .param(TypeId::Varchar)
        .with_state::<MstState, _>(|bind| {
            let (g, _, ni_to_id) = resolve_undigraph(&unsafe { bind.get_parameter_value(0) }.as_str_or("")).map_err(|e| ExtensionError::new(e.to_string()))?;
            let data = grouped::mst(&g, &ni_to_id)?;
            bind.add_result_column("src", TypeId::Integer);
            bind.add_result_column("dst", TypeId::Integer);
            bind.add_result_column("weight", TypeId::Double);
            Ok(MstState { data, offset: 0 })
        })
        .scan(|state, chunk| {
            let remaining = state.data.len().saturating_sub(state.offset);
            let n = remaining.min(2048);
            if n == 0 { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            let raw = chunk.as_raw();
            let slice = &state.data[state.offset..state.offset + n];
            let srcs: Vec<i32> = slice.iter().map(|e| e.0).collect();
            let dsts: Vec<i32> = slice.iter().map(|e| e.1).collect();
            let weights: Vec<f64> = slice.iter().map(|e| e.2).collect();
            unsafe { write_i32_col(raw, 0, &srcs, n) };
            unsafe { write_i32_col(raw, 1, &dsts, n) };
            unsafe { write_f64_col(raw, 2, &weights, n) };
            state.offset += n;
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 10. petgraph_closeness_centrality
// ═══════════════════════════════════════════════

fn closeness_centrality(g: &DiGraph<(), f64>) -> Vec<f64> {
    let n = g.node_count();
    if n <= 1 { return vec![0.0; n]; }
    // rustworkx-core's closeness on Reversed(g) with wf_improved=false yields
    // (reachable-1) / sum(dist) per source — the Reversed wrapper makes its internal
    // BFS walk the original graph's OUT-edges, matching the convention this function
    // has always used. Dividing by (n-1) then reproduces the old
    // (reachable-1) / ((n-1) * sum(dist)) exactly while adding rayon parallelism
    // (kicks in above parallel_threshold; RAYON_NUM_THREADS can cap threads).
    let rwc = rwc_closeness(&Reversed(g), false, 1024);
    rwc.iter().map(|o| o.unwrap_or(0.0) / (n - 1) as f64).collect()
}

struct ClState { data: Vec<(i32, f64)>, offset: usize }

fn build_petgraph_closeness_centrality() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_closeness_centrality")
        .param(TypeId::Varchar)
        .with_state::<ClState, _>(|bind| {
            let (g, _, ni_to_id) = resolve_digraph(&unsafe { bind.get_parameter_value(0) }.as_str_or("")).map_err(|e| ExtensionError::new(e.to_string()))?;
            let data = grouped::closeness_centrality(&g, &ni_to_id)?;
            bind.add_result_column("node", TypeId::Integer);
            bind.add_result_column("centrality", TypeId::Double);
            Ok(ClState { data, offset: 0 })
        })
        .scan(|state, chunk| {
            let remaining = state.data.len().saturating_sub(state.offset);
            let n = remaining.min(2048);
            if n == 0 { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            let raw = chunk.as_raw();
            let slice = &state.data[state.offset..state.offset + n];
            let nodes: Vec<i32> = slice.iter().map(|r| r.0).collect();
            let scores: Vec<f64> = slice.iter().map(|r| r.1).collect();
            unsafe { write_i32_col(raw, 0, &nodes, n) };
            unsafe { write_f64_col(raw, 1, &scores, n) };
            state.offset += n;
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 11. petgraph_eigenvector_centrality
// ═══════════════════════════════════════════════

// petgraph's is_cyclic_directed uses recursive DFS and exhausts the host
// stack on long chains. Toposort uses an explicit stack.
fn has_cycle(g: &DiGraph<(), f64>) -> bool {
    algo::toposort(g, None).is_err()
}

fn eigenvector_centrality(g: &DiGraph<(), f64>, max_iter: usize, tolerance: f64) -> Vec<f64> {
    let n = g.node_count();
    if n == 0 { return Vec::new(); }
    // Shift the spectrum to prevent oscillation on periodic graphs. Preserve
    // the finite unshifted iteration for DAGs (nilpotent adjacency).
    let shift = has_cycle(g);
    let mut x = vec![1.0; n];
    let mut x_new = vec![0.0; n];
    for _ in 0..max_iter {
        if shift { x_new.copy_from_slice(&x); } else { x_new.fill(0.0); }
        for edge in g.raw_edges() {
            x_new[edge.target().index()] += x[edge.source().index()];
        }
        let norm: f64 = x_new.iter().map(|v| v * v).sum::<f64>().sqrt();
        if norm < 1e-15 { break; }
        for v in x_new.iter_mut() { *v /= norm; }
        let diff: f64 = x.iter().zip(x_new.iter()).map(|(a, b)| (a - b).abs()).sum();
        std::mem::swap(&mut x, &mut x_new);
        if diff < tolerance { break; }
    }
    let max_val = x.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let min_val = x.iter().cloned().fold(f64::INFINITY, f64::min);
    if (max_val - min_val).abs() > 1e-10 {
        x.iter_mut().for_each(|v| *v = (*v - min_val) / (max_val - min_val));
    }
    x
}

struct EvState { data: Vec<(i32, f64)>, offset: usize }

fn build_petgraph_eigenvector_centrality() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_eigenvector_centrality")
        .param(TypeId::Varchar).param(TypeId::Integer).param(TypeId::Double)
        .with_state::<EvState, _>(|bind| {
            let (g, _, ni_to_id) = resolve_digraph(&unsafe { bind.get_parameter_value(0) }.as_str_or("")).map_err(|e| ExtensionError::new(e.to_string()))?;
            let max_iter = unsafe { bind.get_parameter_value(1) }.as_i32_or(0);
            let tolerance = unsafe { bind.get_parameter_value(2) }.as_f64_or(0.0);
            let data = grouped::eigenvector_centrality(&g, &ni_to_id,max_iter,tolerance)?;
            bind.add_result_column("node", TypeId::Integer);
            bind.add_result_column("centrality", TypeId::Double);
            Ok(EvState { data, offset: 0 })
        })
        .scan(|state, chunk| {
            let remaining = state.data.len().saturating_sub(state.offset);
            let n = remaining.min(2048);
            if n == 0 { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            let raw = chunk.as_raw();
            let slice = &state.data[state.offset..state.offset + n];
            let nodes: Vec<i32> = slice.iter().map(|r| r.0).collect();
            let scores: Vec<f64> = slice.iter().map(|r| r.1).collect();
            unsafe { write_i32_col(raw, 0, &nodes, n) };
            unsafe { write_f64_col(raw, 1, &scores, n) };
            state.offset += n;
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 12. petgraph_louvain
// ═══════════════════════════════════════════════

#[path = "community.rs"]
mod community;
#[path = "topology.rs"]
mod topology;
#[path = "help.rs"]
mod help;

// ═══════════════════════════════════════════════
// 12a. petgraph_triangles
// ═══════════════════════════════════════════════

/// Count triangles per vertex or total for the graph.
struct TrState { data: Vec<(i32, i32)>, offset: usize }

fn build_petgraph_triangles() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_triangles")
        .param(TypeId::Varchar)
        .with_state::<TrState, _>(|bind| {
            let (g, _, ni_to_id) = resolve_digraph(&unsafe { bind.get_parameter_value(0) }.as_str_or(""))
                .map_err(|e| ExtensionError::new(e.to_string()))?;
            let data = grouped::triangles(&g, &ni_to_id)?;
            bind.add_result_column("node", TypeId::Integer);
            bind.add_result_column("triangle_count", TypeId::Integer);
            Ok(TrState { data, offset: 0 })
        })
        .scan(|state, chunk| {
            let remaining = state.data.len().saturating_sub(state.offset);
            let n = remaining.min(2048);
            if n == 0 { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            let raw = chunk.as_raw();
            let slice = &state.data[state.offset..state.offset + n];
            let nodes: Vec<i32> = slice.iter().map(|r| r.0).collect();
            let counts: Vec<i32> = slice.iter().map(|r| r.1).collect();
            unsafe { write_i32_col(raw, 0, &nodes, n) };
            unsafe { write_i32_col(raw, 1, &counts, n) };
            state.offset += n;
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 12b. petgraph_clustering
// ═══════════════════════════════════════════════

/// Local clustering coefficient: triangles(v) / (deg(v) * (deg(v)-1) / 2)
struct ClustState { data: Vec<(i32, f64)>, offset: usize }

fn build_petgraph_clustering() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_clustering")
        .param(TypeId::Varchar)
        .with_state::<ClustState, _>(|bind| {
            let (g, _, ni_to_id) = resolve_digraph(&unsafe { bind.get_parameter_value(0) }.as_str_or(""))
                .map_err(|e| ExtensionError::new(e.to_string()))?;
            let data = grouped::clustering(&g, &ni_to_id)?;
            bind.add_result_column("node", TypeId::Integer);
            bind.add_result_column("clustering_coefficient", TypeId::Double);
            Ok(ClustState { data, offset: 0 })
        })
        .scan(|state, chunk| {
            let remaining = state.data.len().saturating_sub(state.offset);
            let n = remaining.min(2048);
            if n == 0 { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            let raw = chunk.as_raw();
            let slice = &state.data[state.offset..state.offset + n];
            let nodes: Vec<i32> = slice.iter().map(|r| r.0).collect();
            let coeffs: Vec<f64> = slice.iter().map(|r| r.1).collect();
            unsafe { write_i32_col(raw, 0, &nodes, n) };
            unsafe { write_f64_col(raw, 1, &coeffs, n) };
            state.offset += n;
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}

struct LvState { data: Vec<(i32, i32)>, offset: usize }

fn build_petgraph_louvain() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_louvain")
        .param(TypeId::Varchar)
        .with_state::<LvState, _>(|bind| {
            let (g, _, ni_to_id) = resolve_digraph(&unsafe { bind.get_parameter_value(0) }.as_str_or("")).map_err(|e| ExtensionError::new(e.to_string()))?;
            let data = community::communities(&g, &ni_to_id).map_err(ExtensionError::new)?;
            bind.add_result_column("node", TypeId::Integer);
            bind.add_result_column("community_id", TypeId::Integer);
            Ok(LvState { data, offset: 0 })
        })
        .scan(|state, chunk| {
            let remaining = state.data.len().saturating_sub(state.offset);
            let n = remaining.min(2048);
            if n == 0 { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            let raw = chunk.as_raw();
            let slice = &state.data[state.offset..state.offset + n];
            let nodes: Vec<i32> = slice.iter().map(|r| r.0).collect();
            let comps: Vec<i32> = slice.iter().map(|r| r.1).collect();
            unsafe { write_i32_col(raw, 0, &nodes, n) };
            unsafe { write_i32_col(raw, 1, &comps, n) };
            state.offset += n;
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 13. petgraph_toposort
// ═══════════════════════════════════════════════

struct TsState { data: Vec<(i32, i32)>, offset: usize }

fn build_petgraph_toposort() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_toposort")
        .param(TypeId::Varchar)
        .with_state::<TsState, _>(|bind| {
            let (g, _, ni_to_id) = resolve_digraph(&unsafe { bind.get_parameter_value(0) }.as_str_or("")).map_err(|e| ExtensionError::new(e.to_string()))?;
            let data = grouped::toposort(&g, &ni_to_id)?;
            bind.add_result_column("position", TypeId::Integer);
            bind.add_result_column("node", TypeId::Integer);
            Ok(TsState { data, offset: 0 })
        })
        .scan(|state, chunk| {
            let remaining = state.data.len().saturating_sub(state.offset);
            let n = remaining.min(2048);
            if n == 0 { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            let raw = chunk.as_raw();
            let slice = &state.data[state.offset..state.offset + n];
            let positions: Vec<i32> = slice.iter().map(|r| r.0).collect();
            let nodes: Vec<i32> = slice.iter().map(|r| r.1).collect();
            unsafe { write_i32_col(raw, 0, &positions, n) };
            unsafe { write_i32_col(raw, 1, &nodes, n) };
            state.offset += n;
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 14. petgraph_is_cyclic
// ═══════════════════════════════════════════════

struct CyState { is_cyclic: bool, done: bool }

fn build_petgraph_is_cyclic() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_is_cyclic")
        .param(TypeId::Varchar)
        .with_state::<CyState, _>(|bind| {
            let (g, _, _) = resolve_digraph(&unsafe { bind.get_parameter_value(0) }.as_str_or("")).map_err(|e| ExtensionError::new(e.to_string()))?;
            bind.add_result_column("is_cyclic", TypeId::Integer);
            Ok(CyState { is_cyclic: has_cycle(&g), done: false })
        })
        .scan(|state, chunk| {
            if state.done { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            state.done = true;
            let raw = chunk.as_raw();
            unsafe { write_i32_col(raw, 0, &[state.is_cyclic as i32], 1) };
            unsafe { duckdb_data_chunk_set_size(raw, 1) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 15. petgraph_edges
// ═══════════════════════════════════════════════

struct EdState { data: Vec<(i32, i32, f64)>, offset: usize }

fn build_petgraph_edges() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_edges")
        .param(TypeId::Varchar)
        .with_state::<EdState, _>(|bind| {
            let param = unsafe { bind.get_parameter_value(0) }.as_str_or("").to_string();
            let data: Vec<(i32, i32, f64)> = if let Ok((g, _, ni_to_id)) = resolve_digraph(&param) {
                g.edge_references().map(|e| {
                    let (u, v) = g.edge_endpoints(e.id()).unwrap();
                    (ni_to_id.get(&u).copied().unwrap_or(-1), ni_to_id.get(&v).copied().unwrap_or(-1), *e.weight())
                }).collect()
            } else if let Ok((g, _, ni_to_id)) = resolve_undigraph(&param) {
                g.edge_references().map(|e| {
                    let (u, v) = g.edge_endpoints(e.id()).unwrap();
                    (ni_to_id.get(&u).copied().unwrap_or(-1), ni_to_id.get(&v).copied().unwrap_or(-1), *e.weight())
                }).collect()
            } else {
                return Err(ExtensionError::new("petgraph_edges: invalid graph (not inline edges nor @cached)"));
            };
            bind.add_result_column("src", TypeId::Integer);
            bind.add_result_column("dst", TypeId::Integer);
            bind.add_result_column("weight", TypeId::Double);
            Ok(EdState { data, offset: 0 })
        })
        .scan(|state, chunk| {
            let remaining = state.data.len().saturating_sub(state.offset);
            let n = remaining.min(2048);
            if n == 0 { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            let raw = chunk.as_raw();
            let slice = &state.data[state.offset..state.offset + n];
            let srcs: Vec<i32> = slice.iter().map(|e| e.0).collect();
            let dsts: Vec<i32> = slice.iter().map(|e| e.1).collect();
            let weights: Vec<f64> = slice.iter().map(|e| e.2).collect();
            unsafe { write_i32_col(raw, 0, &srcs, n) };
            unsafe { write_i32_col(raw, 1, &dsts, n) };
            unsafe { write_f64_col(raw, 2, &weights, n) };
            state.offset += n;
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 11. petgraph_neighbors
// ═══════════════════════════════════════════════

struct NbState { data: Vec<(i32, f64)>, offset: usize }

fn build_petgraph_neighbors() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_neighbors")
        .param(TypeId::Varchar).param(TypeId::Integer)
        .with_state::<NbState, _>(|bind| {
            if bind.parameter_count() < 2 {
                return Err(ExtensionError::new("petgraph_neighbors: expected 2 params (graph, node)"));
            }
            let (g, id_to_ni, ni_to_id) = resolve_digraph(&unsafe { bind.get_parameter_value(0) }.as_str_or("")).map_err(|e| ExtensionError::new(e.to_string()))?;
            let node = unsafe { bind.get_parameter_value(1) }.as_i64_or(0) as i32;
            let data = grouped::neighbors(&g, &ni_to_id,&id_to_ni,node)?;
            bind.add_result_column("neighbor", TypeId::Integer);
            bind.add_result_column("weight", TypeId::Double);
            Ok(NbState { data, offset: 0 })
        })
        .scan(|state, chunk| {
            let remaining = state.data.len().saturating_sub(state.offset);
            let n = remaining.min(2048);
            if n == 0 { unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) }; return Ok(()); }
            let raw = chunk.as_raw();
            let slice = &state.data[state.offset..state.offset + n];
            let nodes: Vec<i32> = slice.iter().map(|r| r.0).collect();
            let weights: Vec<f64> = slice.iter().map(|r| r.1).collect();
            unsafe { write_i32_col(raw, 0, &nodes, n) };
            unsafe { write_f64_col(raw, 1, &weights, n) };
            state.offset += n;
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// 17. petgraph_build_graph_list (LIST-typed, no string_agg)
// ═══════════════════════════════════════════════

fn build_petgraph_build_graph_list(
) -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_build_graph_list")
        .param(TypeId::Varchar)
        .param(TypeId::Integer)
        .param_logical(LogicalType::list(TypeId::Integer))
        .param_logical(LogicalType::list(TypeId::Integer))
        .param_logical(LogicalType::list(TypeId::Double))
        .param(TypeId::Integer)
        .with_state::<BuildGraphState, _>(|bind| {
            if bind.parameter_count() < 6 {
                return Err(ExtensionError::new(
                    "petgraph_build_graph_list: expected 6 params (name, n_edges, src_list, dst_list, weight_list, directed)",
                ));
            }
            let name = unsafe { bind.get_parameter_value(0) }
                .as_str_or("")
                .to_string();
            let count = unsafe { bind.get_parameter_value(1) }.as_i32_or(0);
            if count <= 0 {
                return Err(ExtensionError::new("n_edges must be > 0"));
            }
            let directed = unsafe { bind.get_parameter_value(5) }.as_i64_or(0) != 0;
            let src = unsafe { bind.get_parameter_value(2) };
            let dst = unsafe { bind.get_parameter_value(3) };
            let weights = unsafe { bind.get_parameter_value(4) };
            for list in [&src, &dst, &weights] {
                if list.is_null() || unsafe { duckdb_is_null_value(list.as_raw()) }
                    || unsafe { duckdb_get_list_size(list.as_raw()) } != count as idx_t {
                    return Err(ExtensionError::new("list length mismatch: all lists must match n_edges"));
                }
            }
            let mut edges = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let weight = list_child(&weights, i)?.as_f64();
                if !weight.is_finite() {
                    return Err(ExtensionError::new("edge weight must be finite"));
                }
                edges.push((list_child(&src, i)?.as_i32(), list_child(&dst, i)?.as_i32(), weight));
            }

            let (nc, ec) = cache_graph(&name, &edges, directed)?;
            bind.add_result_column("name", TypeId::Varchar);
            bind.add_result_column("nodes", TypeId::Integer);
            bind.add_result_column("edges", TypeId::Integer);
            bind.add_result_column("directed", TypeId::Integer);
            Ok(BuildGraphState {
                name,
                node_count: nc,
                edge_count: ec,
                directed,
                done: false,
            })
        })
        .scan(|state, chunk| {
            if state.done {
                unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) };
                return Ok(());
            }
            state.done = true;
            let raw = chunk.as_raw();
            unsafe { write_varchar_col(raw, 0, std::slice::from_ref(&state.name), 1) };
            unsafe { write_i32_col(raw, 1, &[state.node_count as i32], 1) };
            unsafe { write_i32_col(raw, 2, &[state.edge_count as i32], 1) };
            unsafe { write_i32_col(raw, 3, &[state.directed as i32], 1) };
            unsafe { duckdb_data_chunk_set_size(raw, 1) };
            Ok(())
        })
        .build()
}

// ═══════════════════════════════════════════════
// Entrypoint
// ═══════════════════════════════════════════════

use libduckdb_sys::{
    duckdb_extension_access, duckdb_extension_info,
};
use quack_rs::{
    connection::Registrar,
    entry_point::init_extension_v2,
};

fn register_all(reg: &impl Registrar) -> Result<(), ExtensionError> {
    macro_rules! reg {
        ($builder:expr) => { unsafe { reg.register_table($builder?) }?; };
    }
    reg!(help::table());
    reg!(build_petgraph_build_graph());
    reg!(build_petgraph_list_graphs());
    reg!(cache::stats());
    reg!(cache::usage());
    cache::register(reg)?;
    staging::register(reg)?;
    reg!(staging::pending());
    reg!(build_petgraph_drop_graph());
    reg!(build_petgraph_shortest_path());
    reg!(build_petgraph_connected_components());
    reg!(build_petgraph_pagerank());
    reg!(source::table("petgraph_personalized_pagerank", source::Task::Personal));
    reg!(distance::table());
    reg!(distance::single());
    reg!(routes::multi());
    reg!(routes::od());
    reg!(routes::radius());
    reg!(routes::assignment::outage::table(false));
    reg!(routes::assignment::outage::table(true));
    for mode in [
        routes::assignment::Mode::Fixed,
        routes::assignment::Mode::Select,
        routes::assignment::Mode::Local,
        routes::assignment::Mode::Robust,
        routes::assignment::Mode::RobustLocal,
        routes::assignment::Mode::Pair,
        routes::assignment::Mode::RobustPair,
        routes::assignment::Mode::Multi,
        routes::assignment::Mode::RobustMulti,
        routes::assignment::Mode::Diverse,
        routes::assignment::Mode::RobustDiverse,
    ] {
        reg!(routes::assignment::table(false, mode));
        reg!(routes::assignment::table(true, mode));
    }
    reg!(routes::median::table(
        "petgraph_p_median",
        false,
        routes::median::Mode::Median
    ));
    reg!(routes::median::table(
        "petgraph_p_median_weighted",
        true,
        routes::median::Mode::Median
    ));
    reg!(routes::median::table(
        "petgraph_p_center",
        false,
        routes::median::Mode::Center
    ));
    reg!(routes::median::table(
        "petgraph_p_center_weighted",
        true,
        routes::median::Mode::Center
    ));
    reg!(routes::median::table(
        "petgraph_p_median_exact",
        false,
        routes::median::Mode::MedianExact
    ));
    reg!(routes::median::table(
        "petgraph_p_median_weighted_exact",
        true,
        routes::median::Mode::MedianExact
    ));
    reg!(routes::median::table(
        "petgraph_p_center_exact",
        false,
        routes::median::Mode::CenterExact
    ));
    reg!(routes::median::table(
        "petgraph_p_center_weighted_exact",
        true,
        routes::median::Mode::CenterExact
    ));
    reg!(routes::median::table(
        "petgraph_max_coverage_exact",
        false,
        routes::median::Mode::CoverageExact
    ));
    reg!(routes::median::table(
        "petgraph_max_coverage_weighted_exact",
        true,
        routes::median::Mode::CoverageExact
    ));
    reg!(routes::location::table(false));
    reg!(routes::location::table(true));
    reg!(routes::service::table(false));
    reg!(routes::service::table(true));
    reg!(routes::ranked::table(false));
    reg!(routes::ranked::table(true));
    reg!(source::table("petgraph_jaccard", source::Task::Jaccard));
    reg!(source::table("petgraph_adamic_adar", source::Task::Adamic));
    edge_lists::register(reg)?;
    typed_ids::register(reg)?;
    reg!(build_petgraph_betweenness_centrality());
    reg!(build_petgraph_scc());
    reg!(topology::table("petgraph_label_propagation", topology::Method::Propagation));
    reg!(topology::table("petgraph_k_core", topology::Method::Core));
    reg!(build_petgraph_mst());
    reg!(build_petgraph_closeness_centrality());
    reg!(build_petgraph_eigenvector_centrality());
    reg!(build_petgraph_triangles());
    reg!(build_petgraph_clustering());
    reg!(build_petgraph_louvain());
    reg!(build_petgraph_toposort());
    reg!(build_petgraph_is_cyclic());
    reg!(build_petgraph_edges());
    reg!(build_petgraph_neighbors());
    reg!(build_petgraph_build_graph_list());
    Ok(())
}

/// # Safety
/// DuckDB must supply valid extension info and access pointers during initialization.
#[no_mangle]
pub unsafe extern "C" fn petgraph_ext_init_c_api(
    info: duckdb_extension_info,
    access: *const duckdb_extension_access,
) -> bool {
    unsafe {
        init_extension_v2(info, access, quack_rs::DUCKDB_API_VERSION, |reg| {
            edge_lists::init_validity(info, access)?;
            register_all(reg)
        })
    }
}

// ═══════════════════════════════════════════════
// WASM re-export
// ═══════════════════════════════════════════════

// Exported by wasm_lib.rs
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_indexes_preserve_order_holes_and_sparse_extremes() {
        let mut edges = vec![(0, 10, 2.), (0, 1, 3.), (10, 0, 1.)];
        let (_, ids, rev) = build_digraph(&edges);
        assert!(ids.is_dense());
        assert!(ids.get(&2).is_none());
        assert_eq!(rev.0, [0, 10, 1]);
        edges.extend([(i32::MAX, i32::MIN, 1.), (1, -1, 1.), (0, 10, 3.)]);
        let (g, ids, rev) = build_digraph(&edges);
        assert!(!ids.is_dense());
        assert_eq!(rev.0, [0, 10, 1, i32::MAX, i32::MIN, -1]);
        assert_eq!(g.node_count(), rev.0.len());
        for i in g.node_indices() { assert_eq!(ids[&rev[&i]], i); }
    }

    #[test]
    fn weighted_step_splits_mass_and_redistributes_dangling_nodes() {
        let (g, _, rev) = build_digraph(&[(1, 2, 1.0), (1, 2, 1.0), (1, 3, 4.0), (3, 1, 0.0)]);
        let scores = pagerank::scores(&g, &rev, 1.0, 1).unwrap();
        for ((id, score), (expected, ninths)) in scores.iter().zip([(3, 4.0), (2, 3.0), (1, 2.0)]) {
            assert_eq!(*id, expected);
            assert!((score - ninths / 9.0).abs() < 1e-14);
        }
        assert_eq!(scores.len(), 3);
        assert!(pagerank::scores(&g, &rev, f64::NAN, 1).is_err());
        assert!(pagerank::scores(&g, &rev, 0.85, 0).is_err());
    }

    #[test]
    fn cached_reads_share_snapshot_after_drop() {
        cache_graph("snapshot", &[(1, 2, 1.0)], true).unwrap();
        let a = resolve_digraph("@snapshot").unwrap();
        let b = resolve_digraph("@snapshot").unwrap();
        GRAPH_REGISTRY.write().unwrap().remove("snapshot");
        assert!(std::ptr::eq(a.0.raw_edges().as_ptr(), b.0.raw_edges().as_ptr()));
        assert!(std::ptr::eq(&a.1[&1], &b.1[&1]));
        assert!(std::ptr::eq(&a.2[&a.1[&1]], &b.2[&b.1[&1]]));
        assert_eq!(a.0.edge_count(), 1);
    }
}
