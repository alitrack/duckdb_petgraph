//! Multi-source, paired origin/destination and bounded searches.
use super::*;
use libduckdb_sys::{
    duckdb_validity_set_row_validity, duckdb_vector_ensure_validity_writable,
    duckdb_vector_get_validity, duckdb_vector_size,
};
use quack_rs::table::BindInfo;
use rustworkx_core::distancemap::DistanceMap;
use std::{cmp::Reverse as Min, collections::BinaryHeap};

pub(super) fn input(bind: &BindInfo) -> Result<CachedGraph, ExtensionError> {
    let arg = distance::arg(bind, 0)?;
    let text = arg.as_str_or("");
    if let Some(name) = text.strip_prefix('@') {
        let reg = GRAPH_REGISTRY
            .read()
            .map_err(|e| ExtensionError::new(e.to_string()))?;
        return Ok(reg
            .get(name)
            .ok_or_else(|| ExtensionError::new("graph not found"))?
            .integer()?
            .clone());
    }
    let (graph, id_to_ni, ni_to_id) =
        resolve_directed(&text, true).map_err(|e| ExtensionError::new(e.to_string()))?;
    Ok(CachedGraph::Directed {
        node_count: graph.node_count(),
        edge_count: graph.edge_count(),
        graph,
        id_to_ni,
        ni_to_id,
        valid_path_weights: true,
    })
}
impl CachedGraph {
    pub(super) fn route_ids(&self) -> Result<&Forward, ExtensionError> {
        match self {
            Self::Directed {
                valid_path_weights: true,
                id_to_ni,
                ..
            }
            | Self::Undirected {
                valid_path_weights: true,
                id_to_ni,
                ..
            } => Ok(id_to_ni),
            Self::Csr { .. } => Err(ExtensionError::new(CSR_UNSUPPORTED)),
            _ => Err(ExtensionError::new(PATH_WEIGHT_ERROR)),
        }
    }
}
// Only the graph type varies. Both variants retain the same immutable ID snapshot.
macro_rules! dispatch {
    ($g:expr, $kernel:ident, $($arg:expr),+) => {
        match $g {
            CachedGraph::Csr{..}=>Err(ExtensionError::new(CSR_UNSUPPORTED)),
            CachedGraph::Directed { graph, ni_to_id, .. } => $kernel(graph, ni_to_id.clone(), $($arg),+),
            CachedGraph::Undirected { graph, ni_to_id, .. } => $kernel(graph, ni_to_id.clone(), $($arg),+),
        }
    };
}
impl CachedGraph {
    pub(super) fn nearest(&self, sources: &[NodeIndex]) -> Result<Nearest, ExtensionError> {
        dispatch!(self, nearest, sources)
    }
    pub(super) fn trips(
        &self,
        a: Vec<NodeIndex>,
        b: Vec<NodeIndex>,
    ) -> Result<Pairs, ExtensionError> {
        dispatch!(self, pairs, a, b)
    }
    pub(super) fn within(
        &self,
        start: NodeIndex,
        radius: f64,
    ) -> Result<Vec<(i32, f64)>, ExtensionError> {
        dispatch!(self, within, start, radius)
    }
}
fn indexes(bind: &BindInfo, col: u64, ids: &Forward) -> Result<Vec<NodeIndex>, ExtensionError> {
    let list = distance::arg(bind, col)?;
    let n = unsafe { duckdb_get_list_size(list.as_raw()) } as usize;
    (0..n)
        .map(|i| {
            let id = list_child(&list, i)
                .map_err(|_| ExtensionError::new(format!("NULL node at index {i}")))?
                .as_i32();
            ids.get(&id)
                .copied()
                .ok_or_else(|| ExtensionError::new(format!("node '{id}' not in graph")))
        })
        .collect()
}
// Scores start at +0 and weights are finite and nonnegative. IEEE bits therefore
// sort by cost, including +infinity. The second key resolves zero-cost ties.
pub(super) struct Nearest {
    pub(super) rev: Arc<Reverse>,
    pub(super) costs: Vec<f64>,
    pub(super) owners: Vec<i32>,
    pos: usize,
}
fn nearest<T: petgraph::EdgeType>(
    g: &petgraph::Graph<(), f64, T>,
    rev: Arc<Reverse>,
    sources: &[NodeIndex],
) -> Result<Nearest, ExtensionError> {
    if sources.is_empty() {
        return Err(ExtensionError::new("expected nonempty source list"));
    }
    let mut costs = vec![f64::NAN; g.node_count()];
    let mut owners = vec![0; g.node_count()];
    let mut heap = BinaryHeap::new();
    // When rounding can collapse different prefixes into an equal final cost,
    // propagate smaller owners first. A previous owner dominates an equal or
    // worse arrival for every suffix (nonnegative DOUBLE addition is monotone).
    let exact = sources.len() == 1 || reversible(g);
    let mut starts = sources.to_vec();
    if !exact {
        starts.sort_unstable_by_key(|s| rev[s]);
        starts.dedup();
    }
    for (i, &s) in starts.iter().enumerate() {
        if costs[s.index()] != 0. {
            costs[s.index()] = 0.;
            owners[s.index()] = rev[&s];
            heap.push(Min((0u64, rev[&s], s)));
        }
        if exact && i + 1 < starts.len() {
            continue;
        }
        while let Some(Min((bits, owner, u))) = heap.pop() {
            let cost = f64::from_bits(bits);
            if cost != costs[u.index()] || owner != owners[u.index()] {
                continue;
            }

            for edge in g.edges(u) {
                let v = edge.target();
                let i = v.index();
                let d = cost + edge.weight();
                if costs[i].is_nan() || d < costs[i] || (d == costs[i] && owner < owners[i]) {
                    costs[i] = d;
                    owners[i] = owner;
                    heap.push(Min((d.to_bits(), owner, v)));
                }
            }
        }
    }
    if costs.iter().any(|d| d.is_infinite()) {
        return Err(ExtensionError::new("path cost overflow"));
    }
    Ok(Nearest {
        rev,
        costs,
        owners,
        pos: 0,
    })
}
pub(super) fn multi() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_multi_source_dijkstra")
        .param(TypeId::Varchar)
        .param_logical(LogicalType::list(TypeId::Integer))
        .with_state::<Nearest, _>(|bind| {
            let g = input(bind)?;
            let ids = g.route_ids()?;
            let state = g.nearest(&indexes(bind, 1, ids)?)?;
            bind.add_result_column("node", TypeId::Integer);
            bind.add_result_column("nearest_source", TypeId::Integer);
            bind.add_result_column("distance", TypeId::Double);
            Ok(state)
        })
        .scan(|s, chunk| {
            let raw = chunk.as_raw();
            unsafe {
                let n = (s.costs.len() - s.pos).min(duckdb_vector_size() as usize);
                if n > 0 {
                    write_i32_col(raw, 0, &s.rev.0[s.pos..], n);
                    write_i32_col(raw, 1, &s.owners[s.pos..], n);
                    let col = duckdb_data_chunk_get_vector(raw, 1);
                    duckdb_vector_ensure_validity_writable(col);
                    let mask = duckdb_vector_get_validity(col);
                    let out =
                        duckdb_vector_get_data(duckdb_data_chunk_get_vector(raw, 2)).cast::<f64>();
                    for i in 0..n {
                        let d = s.costs[s.pos + i];
                        duckdb_validity_set_row_validity(mask, i as _, !d.is_nan());
                        *out.add(i) = if d.is_nan() { f64::INFINITY } else { d };
                    }
                }
                s.pos += n;
                duckdb_data_chunk_set_size(raw, n as _);
            }
            Ok(())
        })
        .build()
}

// Reversing a floating-point sum can change its rounded result. Require all
// simple paths to stay within the exact integer range of DOUBLE.
fn reversible<T: petgraph::EdgeType>(g: &petgraph::Graph<(), f64, T>) -> bool {
    let max = ((1u64 << 53) / g.node_count().saturating_sub(1).max(1) as u64) as f64;
    g.raw_edges()
        .iter()
        .all(|e| e.weight <= max && e.weight.fract() == 0.)
}
fn search<T: petgraph::EdgeType>(
    g: &petgraph::Graph<(), f64, T>,
    root: NodeIndex,
    mut goals: HashSet<NodeIndex>,
    mut bounded: Option<(f64, &mut Vec<(NodeIndex, f64)>)>,
    backward: bool,
) -> Result<distance::Pages, ExtensionError> {
    let mut costs = distance::Pages::build(g.node_count());
    costs.put_item(root, 0.);
    let mut heap = BinaryHeap::from([Min((0u64, root))]);
    let dir = if backward {
        petgraph::Incoming
    } else {
        petgraph::Outgoing
    };
    while let Some(Min((bits, u))) = heap.pop() {
        let cost = f64::from_bits(bits);
        if costs.get_item(u) != Some(&cost) {
            continue;
        }
        if let Some((_, rows)) = &mut bounded {
            rows.push((u, cost));
        } else if goals.remove(&u) {
            if !cost.is_finite() {
                return Err(ExtensionError::new("path cost overflow"));
            }
            if goals.is_empty() {
                break;
            }
        }
        for edge in g.edges_directed(u, dir) {
            let v = if backward {
                edge.source()
            } else {
                edge.target()
            };
            let d = cost + edge.weight();
            if bounded.as_ref().is_some_and(|(limit, _)| d > *limit) {
                continue;
            }
            if costs.get_item(v).is_none_or(|&old| d < old) {
                costs.put_item(v, d);
                heap.push(Min((d.to_bits(), v)));
            }
        }
    }
    Ok(costs)
}
pub(super) struct Pairs {
    pub(super) rev: Arc<Reverse>,
    pub(super) origins: Vec<NodeIndex>,
    pub(super) destinations: Vec<NodeIndex>,
    pub(super) values: Vec<f64>,
    pos: usize,
}
fn pairs<T: petgraph::EdgeType>(
    g: &petgraph::Graph<(), f64, T>,
    rev: Arc<Reverse>,
    origins: Vec<NodeIndex>,
    destinations: Vec<NodeIndex>,
) -> Result<Pairs, ExtensionError> {
    if origins.len() != destinations.len() {
        return Err(ExtensionError::new("OD list length mismatch"));
    }
    let count = |v: &[NodeIndex]| v.iter().copied().collect::<HashSet<_>>().len();
    let backward = count(&destinations) < count(&origins) && reversible(g);
    let (roots, targets) = if backward {
        (&destinations, &origins)
    } else {
        (&origins, &destinations)
    };
    let mut groups = HashMap::<NodeIndex, Vec<usize>>::new();
    let mut values = vec![0.; origins.len()];
    for (i, &root) in roots.iter().enumerate() {
        if root != targets[i] {
            groups.entry(root).or_default().push(i);
        }
    }
    for (root, requests) in groups {
        let goals = requests.iter().map(|&i| targets[i]).collect();
        let costs = search(g, root, goals, None, backward)?;
        for i in requests {
            values[i] = costs.get_item(targets[i]).copied().unwrap_or(f64::INFINITY);
        }
    }
    Ok(Pairs {
        rev,
        origins,
        destinations,
        values,
        pos: 0,
    })
}
pub(super) fn od() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_od_distances")
        .param(TypeId::Varchar)
        .param_logical(LogicalType::list(TypeId::Integer))
        .param_logical(LogicalType::list(TypeId::Integer))
        .with_state::<Pairs, _>(|bind| {
            let g = input(bind)?;
            let ids = g.route_ids()?;
            let state = g.trips(indexes(bind, 1, ids)?, indexes(bind, 2, ids)?)?;
            bind.add_result_column("request_id", TypeId::BigInt);
            bind.add_result_column("origin", TypeId::Integer);
            bind.add_result_column("destination", TypeId::Integer);
            bind.add_result_column("distance", TypeId::Double);
            Ok(state)
        })
        .scan(|s, chunk| {
            let raw = chunk.as_raw();
            unsafe {
                let n = (s.values.len() - s.pos).min(duckdb_vector_size() as usize);
                let data = |col| duckdb_vector_get_data(duckdb_data_chunk_get_vector(raw, col));
                let request = data(0).cast::<i64>();
                let origin = data(1).cast::<i32>();
                let destination = data(2).cast::<i32>();
                for i in 0..n {
                    let j = s.pos + i;
                    *request.add(i) = j as i64 + 1;
                    *origin.add(i) = s.rev[&s.origins[j]];
                    *destination.add(i) = s.rev[&s.destinations[j]];
                }
                write_f64_col(raw, 3, &s.values[s.pos..], n);
                s.pos += n;
                duckdb_data_chunk_set_size(raw, n as _);
            }
            Ok(())
        })
        .build()
}
fn within<T: petgraph::EdgeType>(
    g: &petgraph::Graph<(), f64, T>,
    rev: Arc<Reverse>,
    start: NodeIndex,
    radius: f64,
) -> Result<Vec<(i32, f64)>, ExtensionError> {
    if !radius.is_finite() || radius < 0. {
        return Err(ExtensionError::new("expected finite nonnegative radius"));
    }
    let mut rows = Vec::new();
    search(g, start, HashSet::new(), Some((radius, &mut rows)), false)?;
    Ok(rows.into_iter().map(|(u, d)| (rev[&u], d)).collect())
}
pub(super) fn radius() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_within_distance")
        .param(TypeId::Varchar)
        .param(TypeId::Integer)
        .param(TypeId::Double)
        .with_state::<std::vec::IntoIter<(i32, f64)>, _>(|bind| {
            let g = input(bind)?;
            let source = distance::arg(bind, 1)?.as_i32();
            let limit = distance::arg(bind, 2)?.as_f64();
            let start = *g
                .route_ids()?
                .get(&source)
                .ok_or_else(|| ExtensionError::new("node not in graph"))?;
            bind.add_result_column("node", TypeId::Integer);
            bind.add_result_column("distance", TypeId::Double);
            Ok(g.within(start, limit)?.into_iter())
        })
        .scan(|rows, chunk| {
            let raw = chunk.as_raw();
            unsafe {
                let n = rows.len().min(duckdb_vector_size() as usize);
                let nodes =
                    duckdb_vector_get_data(duckdb_data_chunk_get_vector(raw, 0)).cast::<i32>();
                let costs =
                    duckdb_vector_get_data(duckdb_data_chunk_get_vector(raw, 1)).cast::<f64>();
                for (i, (node, cost)) in rows.take(n).enumerate() {
                    *nodes.add(i) = node;
                    *costs.add(i) = cost;
                }
                duckdb_data_chunk_set_size(raw, n as _);
            }
            Ok(())
        })
        .build()
}

#[path = "assignment.rs"]
pub(super) mod assignment;
#[path = "location.rs"]
pub(super) mod location;
#[path = "median.rs"]
pub(super) mod median;
#[path = "ranked.rs"]
pub(super) mod ranked;
#[path = "service.rs"]
pub(super) mod service;
