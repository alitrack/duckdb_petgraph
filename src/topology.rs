use super::*;

#[derive(Clone, Copy)]
pub(super) enum Method {
    Core,
    Propagation,
}

impl Method {
    pub(super) fn run<T: petgraph::EdgeType>(
        self,
        g: &petgraph::Graph<(), f64, T>,
        rev: &Reverse,
    ) -> Result<Vec<(i32, i32)>, &'static str> {
        let simple = projection(g);
        let mut rows: Vec<_> = match self {
            Self::Propagation => propagate(&simple, rev),
            Self::Core => rustworkx_core::connectivity::core_number(simple)
                .into_iter()
                .map(|(i, k)| (rev[&i], k as i32))
                .collect(),
        };
        rows.sort_unstable_by_key(|r| r.0);
        Ok(rows)
    }
}

pub(super) fn table(
    name: &'static str,
    method: Method,
) -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new(name)
        .param(TypeId::Varchar)
        .with_state::<SccState, _>(move |bind| {
            let value = unsafe { bind.get_parameter_value(0) };
            let param = value.as_str_or("");
            let data = if let Some(key) = param.strip_prefix('@') {
                let snapshot = GRAPH_REGISTRY
                    .read()
                    .map_err(|e| ExtensionError::new(e.to_string()))?
                    .get(key)
                    .cloned()
                    .ok_or_else(|| ExtensionError::new(format!("graph '@{key}' not found")))?;
                match snapshot.integer()? {
                    CachedGraph::Csr { .. } => Err(CSR_UNSUPPORTED),
                    CachedGraph::Directed {
                        graph, ni_to_id, ..
                    } => method.run(graph, ni_to_id),
                    CachedGraph::Undirected {
                        graph, ni_to_id, ..
                    } => method.run(graph, ni_to_id),
                }
            } else {
                let (g, _, rev) =
                    resolve_digraph(&param).map_err(|e| ExtensionError::new(e.to_string()))?;
                method.run(&g, &rev)
            }
            .map_err(ExtensionError::new)?;
            bind.add_result_column("node", TypeId::Integer);
            bind.add_result_column(
                match method {
                    Method::Core => "core_number",
                    Method::Propagation => "community_id",
                },
                TypeId::Integer,
            );
            Ok(SccState { data, offset: 0 })
        })
        .scan(|state, chunk| {
            let remaining = state.data.len().saturating_sub(state.offset);
            let n = remaining.min(2048);
            if n == 0 {
                unsafe { duckdb_data_chunk_set_size(chunk.as_raw(), 0) };
                return Ok(());
            }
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

// Visit by degree then external ID. One asynchronous change affects only incident
// edges, increasing the global agreeing-edge count by votes(new) - votes(old) > 0.
// This integer is bounded by the edge count, so a sweep eventually makes no changes.
fn propagate(g: &UnGraph<(), ()>, rev: &Reverse) -> Vec<(i32, i32)> {
    let mut order: Vec<_> = g.node_indices().collect();
    let degrees: Vec<_> = g.node_indices().map(|i| g.neighbors(i).count()).collect();
    order.sort_unstable_by_key(|i| (degrees[i.index()], rev[i]));
    let mut labels: Vec<_> = g.node_indices().map(|i| rev[&i]).collect();
    let mut counts = HashMap::<i32, usize>::new();
    loop {
        let mut changed = false;
        for &i in &order {
            counts.clear();
            let current = labels[i.index()];
            let mut best = current;
            let mut maximum = 0;
            for j in g.neighbors(i) {
                let label = labels[j.index()];
                let count = counts.entry(label).or_default();
                *count += 1;
                if *count > maximum || (*count == maximum && label < best) {
                    maximum = *count;
                    best = label;
                }
            }
            if counts.get(&current).copied().unwrap_or(0) < maximum {
                labels[i.index()] = best;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    order.sort_unstable_by_key(|i| rev[i]);
    let mut minima = HashMap::new();
    order
        .into_iter()
        .map(|i| {
            let id = rev[&i];
            (id, *minima.entry(labels[i.index()]).or_insert(id))
        })
        .collect()
}

fn projection<T: petgraph::EdgeType>(g: &petgraph::Graph<(), f64, T>) -> UnGraph<(), ()> {
    let mut simple = UnGraph::<(), ()>::with_capacity(g.node_count(), g.edge_count());
    for _ in g.node_indices() {
        simple.add_node(());
    }
    let mut seen = HashSet::new();
    for e in g.raw_edges() {
        let (a, b) = (e.source(), e.target());
        if a != b && seen.insert((a.min(b), a.max(b))) {
            simple.add_edge(a, b, ());
        }
    }
    drop(seen);
    simple
}

// Orient by degree and index. Only the smallest two vertices of a triangle
// have its highest vertex in both forward neighborhoods.
pub(super) fn triangles(g: &DiGraph<(), f64>, rev: &Reverse) -> Vec<(i32, u64, u64)> {
    let simple = projection(g);
    let degree: Vec<_> = simple
        .node_indices()
        .map(|i| simple.neighbors(i).count() as u64)
        .collect();
    let mut forward = vec![HashSet::new(); simple.node_count()];
    for edge in simple.raw_edges() {
        let (mut a, mut b) = (edge.source().index(), edge.target().index());
        if (degree[a], a) > (degree[b], b) {
            std::mem::swap(&mut a, &mut b);
        }
        forward[a].insert(b);
    }
    let mut counts = vec![0u64; simple.node_count()];
    for (i, out) in forward.iter().enumerate() {
        for &j in out {
            for &k in out.intersection(&forward[j]) {
                counts[i] += 1;
                counts[j] += 1;
                counts[k] += 1;
            }
        }
    }
    let mut rows: Vec<_> = simple
        .node_indices()
        .map(|i| (rev[&i], counts[i.index()], degree[i.index()]))
        .collect();
    rows.sort_unstable_by_key(|r| r.0);
    rows
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_projection_preserves_loop_only_vertex() {
        let (g, _, rev) = build_digraph(&[(1, 2, 1.), (2, 1, 2.), (1, 2, 3.), (3, 3, 0.)]);
        assert_eq!(
            Method::Core.run(&g, &rev).unwrap(),
            vec![(1, 1), (2, 1), (3, 0)]
        );
        assert_eq!(
            Method::Propagation.run(&g, &rev).unwrap(),
            vec![(1, 1), (2, 1), (3, 3)]
        );
    }

    #[test]
    fn overlapping_triangles_count_each_vertex_once_per_triangle() {
        let (g, _, rev) =
            build_digraph(&[(1, 2, 1.), (1, 3, 1.), (2, 3, 1.), (4, 2, 1.), (3, 4, 1.)]);
        assert_eq!(
            triangles(&g, &rev),
            vec![(1, 1, 2), (2, 2, 3), (3, 2, 3), (4, 1, 2)]
        );
    }
}
