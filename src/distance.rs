//! Dijkstra for validated nonnegative, finite weights on compact node indexes.
use super::*;
use quack_rs::table::BindInfo;
use rustworkx_core::{distancemap::DistanceMap, shortest_path::dijkstra};

// NaN denotes unseen. A reachable +infinity is an overflow and must stay
// distinct until all finite alternatives have been considered.
struct Costs(Vec<f64>);
impl DistanceMap<NodeIndex, f64> for Costs {
    fn build(n: usize) -> Self {
        Self(vec![f64::NAN; n])
    }
    fn get_item(&self, i: NodeIndex) -> Option<&f64> {
        let d = &self.0[i.index()];
        (!d.is_nan()).then_some(d)
    }
    fn put_item(&mut self, i: NodeIndex, d: f64) {
        self.0[i.index()] = d;
    }
}
fn all<
    G: petgraph::visit::IntoEdges<NodeId = NodeIndex, EdgeWeight = f64>
        + petgraph::visit::Visitable
        + petgraph::visit::NodeIndexable,
>(
    g: G,
    start: NodeIndex,
) -> Result<Vec<f64>, String> {
    let Costs(mut costs) = dijkstra(g, start, None, |e| Ok::<_, String>(*e.weight()), None)?;
    for d in &mut costs {
        if d.is_nan() {
            *d = f64::INFINITY;
        } else if !d.is_finite() {
            return Err("path cost overflow".into());
        }
    }
    Ok(costs)
}
pub(super) fn rows<
    G: petgraph::visit::IntoEdges<NodeId = NodeIndex, EdgeWeight = f64>
        + petgraph::visit::Visitable
        + petgraph::visit::NodeIndexable,
>(
    g: G,
    start: NodeIndex,
    rev: &Reverse,
) -> Result<Vec<(i32, f64)>, String> {
    let mut result: Vec<_> = rev.0.iter().copied().zip(all(g, start)?).collect();
    if !rev.0.is_sorted() {
        result.sort_unstable_by_key(|x| x.0);
    }
    Ok(result)
}

// Target queries often settle only a small neighborhood. Allocate scores lazily.
const PAGE: usize = 512;
pub(super) struct Pages(Vec<Option<Box<[f64; PAGE]>>>);
impl DistanceMap<NodeIndex, f64> for Pages {
    fn build(n: usize) -> Self {
        Self(vec![None; n.div_ceil(PAGE)])
    }
    fn get_item(&self, i: NodeIndex) -> Option<&f64> {
        let k = i.index();
        let d = &self.0[k / PAGE].as_ref()?[k % PAGE];
        (!d.is_nan()).then_some(d)
    }
    fn put_item(&mut self, i: NodeIndex, d: f64) {
        let k = i.index();
        self.0[k / PAGE].get_or_insert_with(|| Box::new([f64::NAN; PAGE]))[k % PAGE] = d;
    }
}
fn target<
    G: petgraph::visit::IntoEdges<NodeId = NodeIndex, EdgeWeight = f64>
        + petgraph::visit::Visitable
        + petgraph::visit::NodeIndexable,
>(
    g: G,
    start: NodeIndex,
    goal: NodeIndex,
) -> Result<f64, String> {
    if start == goal {
        return Ok(0.);
    }
    let costs: Pages = dijkstra(g, start, Some(goal), |e| Ok::<_, String>(*e.weight()), None)?;
    match costs.get_item(goal) {
        Some(d) if !d.is_finite() => Err("path cost overflow".into()),
        Some(d) => Ok(*d),
        None => Ok(f64::INFINITY),
    }
}
pub(super) fn arg(bind: &BindInfo, i: u64) -> Result<quack_rs::value::Value, ExtensionError> {
    let v = unsafe { bind.get_parameter_value(i) };
    if v.is_null() || unsafe { duckdb_is_null_value(v.as_raw()) } {
        return Err(ExtensionError::new("NULL graph parameter"));
    }
    Ok(v)
}
pub(super) fn pair(bind: &BindInfo) -> Result<(String, i32, i32), ExtensionError> {
    Ok((
        arg(bind, 0)?.as_str_or("").to_string(),
        arg(bind, 1)?.as_i32(),
        arg(bind, 2)?.as_i32(),
    ))
}
fn node(ids: &Forward, id: i32) -> Result<NodeIndex, ExtensionError> {
    ids.get(&id)
        .copied()
        .ok_or_else(|| ExtensionError::new(format!("node '{id}' not in graph")))
}
impl CachedGraph {
    fn path_maps(&self) -> Result<(&Forward, &Arc<Reverse>), ExtensionError> {
        match self {
            Self::Directed {
                valid_path_weights: false,
                ..
            }
            | Self::Undirected {
                valid_path_weights: false,
                ..
            } => Err(ExtensionError::new(PATH_WEIGHT_ERROR)),
            Self::Directed {
                id_to_ni, ni_to_id, ..
            }
            | Self::Undirected {
                id_to_ni, ni_to_id, ..
            }
            | Self::Csr {
                id_to_ni, ni_to_id, ..
            } => Ok((id_to_ni, ni_to_id)),
        }
    }
    pub(super) fn distance_between(&self, a: i32, b: i32) -> Result<f64, ExtensionError> {
        let (ids, _) = self.path_maps()?;
        let start = node(ids, a)?;
        let end = node(ids, b)?;
        match self {
            Self::Directed { graph, .. } => target(graph.as_ref(), start, end),
            Self::Undirected { graph, .. } => target(graph.as_ref(), start, end),
            Self::Csr { graph, .. } => target(graph.as_ref(), start, end),
        }
        .map_err(ExtensionError::new)
    }
}
pub(super) fn single() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_distance")
        .param(TypeId::Varchar)
        .param(TypeId::Integer)
        .param(TypeId::Integer)
        .with_state::<Option<f64>, _>(|bind| {
            let graph = routes::input(bind)?;
            let d = graph.distance_between(arg(bind, 1)?.as_i32(), arg(bind, 2)?.as_i32())?;
            bind.add_result_column("distance", TypeId::Double);
            Ok(Some(d))
        })
        .scan(|state, chunk| {
            let raw = chunk.as_raw();
            unsafe {
                if let Some(d) = state.take() {
                    write_f64_col(raw, 0, &[d], 1);
                    duckdb_data_chunk_set_size(raw, 1)
                } else {
                    duckdb_data_chunk_set_size(raw, 0)
                }
            }
            Ok(())
        })
        .build()
}

enum Order {
    Sequential,
    Slots(Arc<Forward>),
    Sorted(Vec<NodeIndex>),
}
struct Scan {
    rev: Arc<Reverse>,
    costs: Vec<f64>,
    order: Order,
    pos: usize,
}
impl Scan {
    fn new(ids: Arc<Forward>, rev: Arc<Reverse>, costs: Vec<f64>) -> Self {
        let order = if rev.0.is_sorted() {
            Order::Sequential
        } else if matches!(&*ids, Forward::Dense { .. }) {
            Order::Slots(ids)
        } else {
            let mut order: Vec<_> = (0..costs.len()).map(NodeIndex::new).collect();
            order.sort_unstable_by_key(|i| rev[i]);
            Order::Sorted(order)
        };
        Self {
            rev,
            costs,
            order,
            pos: 0,
        }
    }
    fn next_index(&mut self) -> Option<usize> {
        let i = match &self.order {
            Order::Sequential => {
                if self.pos >= self.costs.len() {
                    return None;
                }
                self.pos
            }
            Order::Sorted(order) => order.get(self.pos)?.index(),
            Order::Slots(ids) => {
                let Forward::Dense { slots, .. } = &**ids else {
                    unreachable!()
                };
                while slots.get(self.pos) == Some(&NodeIndex::end()) {
                    self.pos += 1;
                }
                slots.get(self.pos)?.index()
            }
        };
        self.pos += 1;
        Some(i)
    }
}
fn scan_parts<
    G: petgraph::visit::IntoEdges<NodeId = NodeIndex, EdgeWeight = f64>
        + petgraph::visit::Visitable
        + petgraph::visit::NodeIndexable,
>(
    g: G,
    ids: Arc<Forward>,
    rev: Arc<Reverse>,
    source: i32,
) -> Result<Scan, ExtensionError> {
    let costs = if rev.0.is_empty() {
        vec![]
    } else {
        all(g, node(&ids, source)?).map_err(ExtensionError::new)?
    };
    Ok(Scan::new(ids, rev, costs))
}
pub(super) fn table() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_dijkstra")
        .param(TypeId::Varchar)
        .param(TypeId::Integer)
        .with_state::<Scan, _>(|bind| {
            let graph = routes::input(bind)?;
            let source = arg(bind, 1)?.as_i32();
            graph.path_maps()?;
            let scan = match graph {
                CachedGraph::Directed {
                    graph,
                    id_to_ni,
                    ni_to_id,
                    ..
                } => scan_parts(graph.as_ref(), id_to_ni, ni_to_id, source)?,
                CachedGraph::Undirected {
                    graph,
                    id_to_ni,
                    ni_to_id,
                    ..
                } => scan_parts(graph.as_ref(), id_to_ni, ni_to_id, source)?,
                CachedGraph::Csr {
                    graph,
                    id_to_ni,
                    ni_to_id,
                    ..
                } => scan_parts(graph.as_ref(), id_to_ni, ni_to_id, source)?,
            };
            bind.add_result_column("node", TypeId::Integer);
            bind.add_result_column("distance", TypeId::Double);
            Ok(scan)
        })
        .scan(|state, chunk| {
            let raw = chunk.as_raw();
            let mut n = 0;
            unsafe {
                let nodes =
                    duckdb_vector_get_data(duckdb_data_chunk_get_vector(raw, 0)).cast::<i32>();
                let distances =
                    duckdb_vector_get_data(duckdb_data_chunk_get_vector(raw, 1)).cast::<f64>();
                let capacity = libduckdb_sys::duckdb_vector_size() as usize;
                while n < capacity {
                    let Some(i) = state.next_index() else { break };
                    *nodes.add(n) = state.rev.0[i];
                    *distances.add(n) = state.costs[i];
                    n += 1;
                }
                duckdb_data_chunk_set_size(raw, n as _);
            }
            Ok(())
        })
        .build()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn goal_stops_before_overflow_and_keeps_unreachable_distinct() {
        let (g, ids, _) = build_digraph(&[(0, 1, 1e308), (1, 2, 1e308), (0, 3, 1.), (5, 6, 0.)]);
        assert_eq!(target(&g, ids[&0], ids[&3]).unwrap(), 1.);
        assert_eq!(target(&g, ids[&0], ids[&5]).unwrap(), f64::INFINITY);
        assert_eq!(
            target(&g, ids[&0], ids[&2]).unwrap_err(),
            "path cost overflow"
        );
        assert!(all(&g, ids[&0]).is_err());
    }
    #[test]
    fn pages_only_allocate_on_first_write() {
        let mut map = Pages::build(2 * PAGE + 1);
        for k in [0, PAGE - 1, 2 * PAGE] {
            map.put_item(NodeIndex::new(k), k as f64);
        }
        assert!(map.0[1].is_none());
        assert_eq!(map.get_item(NodeIndex::new(1)), None);
        assert_eq!(
            map.get_item(NodeIndex::new(2 * PAGE)),
            Some(&((2 * PAGE) as f64))
        );
    }
}
