//! Logical cache budget. Outstanding readers and temporary builders are outside it.
use super::*;
use libduckdb_sys::*;
use std::mem::size_of;
use typed_ids::Dictionary;

fn graph_bytes(capacity: (usize, usize)) -> usize {
    size_of::<DiGraph<(), f64>>()
        + capacity.0 * size_of::<petgraph::graph::Node<()>>()
        + capacity.1 * size_of::<petgraph::graph::Edge<f64>>()
}

pub(super) fn publish_csr(
    name: &str,
    edges: impl ExactSizeIterator<Item = Result<(i32, i32, f64), String>> + Clone,
    directed: bool,
    dictionary: Option<Arc<Dictionary>>,
) -> Result<(), String> {
    let mut ids = Forward::default();
    let mut rev = Reverse::default();
    let ec = edges.len();
    // A large first source outside the usual zero-based prefix often
    // triggers an immediate sparse fallback. Probe the span before hashing.
    if ec >= 4096 && matches!(edges.clone().next(),Some(Ok((a,_,_))) if !(0..=16).contains(&a)) {
        let (mut low, mut high) = (i32::MAX, i32::MIN);
        for edge in edges.clone() {
            let (a, b, w) = edge?;
            if !w.is_finite() || w < 0. {
                return Err(PATH_WEIGHT_ERROR.into());
            }
            low = low.min(a).min(b);
            high = high.max(a).max(b);
            if i64::from(high) - i64::from(low) + 1 > (ec / 2) as i64 {
                break;
            }
        }
        ids = Forward::bounded(low, high, ec).unwrap_or_default();
    }
    let mut degrees = packed::Degrees::new(!directed);
    for edge in edges.clone() {
        let (a, b, w) = edge?;
        if !w.is_finite() || w < 0. {
            return Err(PATH_WEIGHT_ERROR.into());
        }
        let u = ids.intern_with(a, &mut rev, NodeIndex::new);
        let v = ids.intern_with(b, &mut rev, NodeIndex::new);
        degrees.count(u.index() as u32, v.index() as u32)?;
    }
    let nc = rev.0.len();
    ids.compact(&rev);
    let lookup = |key| {
        ids.get(&key)
            .map(|n| n.index() as u32)
            .ok_or("unknown CSR node")
    };
    let g = degrees.finish(
        nc,
        edges.map(|edge| {
            let (a, b, w) = edge?;
            Ok((lookup(a)?, lookup(b)?, w))
        }),
    )?;
    let snapshot = CachedGraph::Csr {
        graph: Arc::new(g),
        id_to_ni: Arc::new(ids),
        ni_to_id: Arc::new(rev),
        edge_count: ec,
        directed,
    };
    publish_snapshot(name, snapshot, dictionary, nc, ec).map_err(|e| e.to_string())?;
    Ok(())
}
impl StoredGraph {
    fn metadata(&self) -> (usize, usize, bool, &'static str) {
        let kind = match self.dictionary.as_deref() {
            None => "INTEGER",
            Some(Dictionary::Numbers(_)) => "BIGINT",
            Some(Dictionary::Strings(_)) => "VARCHAR",
        };
        match self.graph {
            CachedGraph::Csr {
                ref ni_to_id,
                edge_count,
                directed,
                ..
            } => (ni_to_id.0.len(), edge_count, directed, kind),
            CachedGraph::Directed {
                node_count,
                edge_count,
                ..
            } => (node_count, edge_count, true, kind),
            CachedGraph::Undirected {
                node_count,
                edge_count,
                ..
            } => (node_count, edge_count, false, kind),
        }
    }
    pub(super) fn estimate(&self, name: &str) -> Result<i64, ExtensionError> {
        let (layout, maps) = match &self.graph {
            CachedGraph::Csr {
                graph,
                id_to_ni,
                ni_to_id,
                ..
            } => (
                graph.storage(),
                id_to_ni.storage() + ni_to_id.0.capacity() * size_of::<i32>(),
            ),
            CachedGraph::Directed {
                graph,
                id_to_ni,
                ni_to_id,
                ..
            } => (
                graph_bytes(graph.capacity()),
                id_to_ni.storage() + ni_to_id.0.capacity() * size_of::<i32>(),
            ),
            CachedGraph::Undirected {
                graph,
                id_to_ni,
                ni_to_id,
                ..
            } => (
                graph_bytes(graph.capacity()),
                id_to_ni.storage() + ni_to_id.0.capacity() * size_of::<i32>(),
            ),
        };
        let dictionary = match self.dictionary.as_deref() {
            None => 0,
            Some(Dictionary::Numbers(v)) => v.capacity() * size_of::<i64>(),
            Some(Dictionary::Strings(v)) => {
                v.capacity() * size_of::<String>() + v.iter().map(String::capacity).sum::<usize>()
            }
        };
        let bytes = size_of::<(String, StoredGraph)>()
            + name.len()
            + layout
            + size_of::<Forward>()
            + size_of::<Reverse>()
            + maps
            + dictionary;
        i64::try_from(bytes).map_err(|_| ExtensionError::new("cache size overflow"))
    }
}
#[derive(Default)]
pub(super) struct Registry {
    graphs: HashMap<String, StoredGraph>,
    used: i64,
    limit: i64,
}
impl Registry {
    pub(super) fn get(&self, name: &str) -> Option<&StoredGraph> {
        self.graphs.get(name)
    }
    pub(super) fn iter(&self) -> impl Iterator<Item = (&String, &StoredGraph)> {
        self.graphs.iter()
    }
    pub(super) fn insert(
        &mut self,
        name: String,
        item: StoredGraph,
    ) -> Result<Option<StoredGraph>, ExtensionError> {
        let old = self.get(&name).map_or(0, |g| g.bytes);
        let next = (self.used - old)
            .checked_add(item.bytes)
            .ok_or_else(|| ExtensionError::new("cache size overflow"))?;
        if self.limit != 0 && next > self.limit {
            return Err(ExtensionError::new(format!(
                "cache limit exceeded: {next} estimated bytes, limit {}",
                self.limit
            )));
        }
        self.used = next;
        Ok(self.graphs.insert(name, item))
    }
    pub(super) fn remove(&mut self, name: &str) -> Option<StoredGraph> {
        let old = self.graphs.remove(name)?;
        self.used -= old.bytes;
        Some(old)
    }
}
struct Stats {
    rows: Vec<(String, usize, usize, bool, &'static str, i64)>,
    offset: usize,
}
pub(super) fn stats() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_cache_stats")
        .with_state::<Stats, _>(|bind| {
            use TypeId::*;
            for (name, ty) in [
                ("name", Varchar),
                ("nodes", BigInt),
                ("edges", BigInt),
                ("directed", Integer),
                ("id_type", Varchar),
                ("estimated_bytes", BigInt),
            ] {
                bind.add_result_column(name, ty);
            }
            let mut rows: Vec<_> = GRAPH_REGISTRY
                .read()
                .map_err(|e| ExtensionError::new(e.to_string()))?
                .iter()
                .map(|(name, g)| {
                    let (n, e, d, t) = g.metadata();
                    (name.clone(), n, e, d, t, g.bytes)
                })
                .collect();
            rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            Ok(Stats { rows, offset: 0 })
        })
        .scan(|state, chunk| {
            let raw = chunk.as_raw();
            let n = (state.rows.len() - state.offset).min(2048);
            let rows = &state.rows[state.offset..state.offset + n];
            unsafe {
                for (i, (name, nodes, edges, directed, kind, bytes)) in rows.iter().enumerate() {
                    for (col, s) in [(0, name.as_str()), (4, *kind)] {
                        duckdb_vector_assign_string_element_len(
                            duckdb_data_chunk_get_vector(raw, col),
                            i as _,
                            s.as_ptr().cast(),
                            s.len() as _,
                        );
                    }
                    for (col, value) in [(1, *nodes as i64), (2, *edges as i64), (5, *bytes)] {
                        *duckdb_vector_get_data(duckdb_data_chunk_get_vector(raw, col))
                            .cast::<i64>()
                            .add(i) = value;
                    }
                    *duckdb_vector_get_data(duckdb_data_chunk_get_vector(raw, 3))
                        .cast::<i32>()
                        .add(i) = i32::from(*directed);
                }
                duckdb_data_chunk_set_size(raw, n as _);
            }
            state.offset += n;
            Ok(())
        })
        .build()
}
pub(super) fn usage() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_cache_usage")
        .with_state::<bool, _>(|bind| {
            for col in ["graph_count", "estimated_bytes", "limit_bytes"] {
                bind.add_result_column(col, TypeId::BigInt);
            }
            Ok(false)
        })
        .scan(|done, chunk| {
            let raw = chunk.as_raw();
            unsafe {
                if *done {
                    duckdb_data_chunk_set_size(raw, 0);
                    return Ok(());
                }
                let reg = GRAPH_REGISTRY
                    .read()
                    .map_err(|e| ExtensionError::new(e.to_string()))?;
                for (i, value) in [reg.graphs.len() as i64, reg.used, reg.limit]
                    .into_iter()
                    .enumerate()
                {
                    *duckdb_vector_get_data(duckdb_data_chunk_get_vector(raw, i as _))
                        .cast::<i64>() = value;
                }
                duckdb_data_chunk_set_size(raw, 1);
            }
            *done = true;
            Ok(())
        })
        .build()
}
pub(super) fn register(reg: &impl Registrar) -> Result<(), ExtensionError> {
    let builder = |name, ty| {
        ScalarFunctionBuilder::new(name)
            .param(ty)
            .returns(TypeId::BigInt)
            .volatile()
            .null_handling(NullHandling::SpecialNullHandling)
    };
    unsafe {
        reg.register_scalar(
            builder("petgraph_set_cache_limit", TypeId::BigInt).function(change::<true>),
        )?;
        reg.register_scalar(
            builder("petgraph_drop_prefix", TypeId::Varchar).function(change::<false>),
        )?;
    }
    Ok(())
}
unsafe extern "C" fn change<const LIMIT: bool>(
    info: duckdb_function_info,
    input: duckdb_data_chunk,
    output: duckdb_vector,
) {
    let result = std::panic::catch_unwind(|| -> Result<(), String> {
        let arg = VectorReader::new(input, 0);
        for row in 0..arg.row_count() {
            if !arg.is_valid(row) {
                return Err("NULL cache parameter".into());
            }
            let value = if LIMIT {
                let bytes = arg.read_i64(row);
                if bytes < 0 {
                    return Err("expected nonnegative byte limit".into());
                }
                let mut reg = GRAPH_REGISTRY.write().map_err(|e| e.to_string())?;
                if bytes != 0 && bytes < reg.used {
                    return Err("cache limit below current estimated usage".into());
                }
                std::mem::replace(&mut reg.limit, bytes)
            } else {
                let prefix = arg.read_str(row);
                if prefix.is_empty() {
                    return Err("expected nonempty prefix".into());
                }
                let mut reg = GRAPH_REGISTRY.write().map_err(|e| e.to_string())?;
                let names: Vec<_> = reg
                    .graphs
                    .keys()
                    .filter(|k| k.starts_with(prefix))
                    .cloned()
                    .collect();
                let removed: Vec<_> = names.iter().filter_map(|name| reg.remove(name)).collect();
                drop(reg);
                removed.len() as i64
            };
            *duckdb_vector_get_data(output).cast::<i64>().add(row) = value;
        }
        Ok(())
    });
    if let Err(msg) = result.unwrap_or_else(|_| Err("cache operation failed".into())) {
        let err = std::ffi::CString::new(msg).unwrap_or_default();
        duckdb_scalar_function_set_error(info, err.as_ptr());
    }
}
