//! Keep at most k settled labels per node. Allocate labels only on first arrival.
use super::*;
type Label = (u64, i32);
pub(in super::super) struct Ranked {
    rev: Arc<Reverse>,
    labels: Vec<Vec<Label>>,
    node: usize,
    offset: usize,
}
impl Iterator for Ranked {
    type Item = (i32, i32, i32, f64);
    fn next(&mut self) -> Option<Self::Item> {
        while let Some(row) = self.labels.get(self.node) {
            if let Some(&(bits, source)) = row.get(self.offset) {
                self.offset += 1;
                return Some((
                    self.rev.0[self.node],
                    self.offset as i32,
                    source,
                    f64::from_bits(bits),
                ));
            }
            self.node += 1;
            self.offset = 0;
        }
        None
    }
}
impl CachedGraph {
    pub(in super::super) fn ranked(
        &self,
        seeds: Vec<NodeIndex>,
        k: i32,
        radius: Option<f64>,
    ) -> Result<Ranked, ExtensionError> {
        dispatch!(self, compute, seeds, k, radius)
    }
}
fn compute<T: petgraph::EdgeType>(
    g: &petgraph::Graph<(), f64, T>,
    rev: Arc<Reverse>,
    mut seeds: Vec<NodeIndex>,
    k: i32,
    radius: Option<f64>,
) -> Result<Ranked, ExtensionError> {
    if k <= 0 {
        return Err(ExtensionError::new("k must be positive"));
    }
    if seeds.is_empty() {
        return Err(ExtensionError::new("expected nonempty sources"));
    }
    if radius.is_some_and(|x| !x.is_finite() || x < 0.) {
        return Err(ExtensionError::new("expected finite nonnegative radius"));
    }
    seeds.sort_unstable_by_key(|s| rev[s]);
    seeds.dedup();
    let limit = (k as usize).min(seeds.len());
    let mut labels = vec![Vec::<Label>::new(); g.node_count()];
    let mut heap = BinaryHeap::new();
    // Exact costs permit a shared queue. Rounded sums can turn a longer prefix
    // into a tie. Process smaller IDs first so any k previous better arrivals
    // still dominate the new source after every possible suffix.
    let shared = seeds.len() == 1 || reversible(g);
    for (i, &start) in seeds.iter().enumerate() {
        heap.push(Min((0u64, rev[&start], start)));
        if shared && i + 1 < seeds.len() {
            continue;
        }
        while let Some(Min((bits, source, u))) = heap.pop() {
            let row = &mut labels[u.index()];
            let candidate = (bits, source);
            if row.len() == limit && row[limit - 1] <= candidate {
                continue;
            }
            if row.iter().any(|x| x.1 == source) {
                continue;
            }
            if row.len() == limit {
                row.pop();
            }
            let pos = row.partition_point(|old| *old < candidate);
            if row.len() == row.capacity() {
                let extra = row.len().max(4).min(limit - row.len());
                row.try_reserve_exact(extra)
                    .map_err(|_| ExtensionError::new("cannot allocate source rankings"))?;
            }
            row.insert(pos, candidate);
            let cost = f64::from_bits(bits);
            for edge in g.edges(u) {
                let d = cost + edge.weight();
                if radius.is_some_and(|r| d > r) {
                    continue;
                }
                let v = edge.target();
                let others = &labels[v.index()];
                if others.len() < limit || others[limit - 1] > (d.to_bits(), source) {
                    heap.push(Min((d.to_bits(), source, v)));
                }
            }
        }
    }
    if labels.iter().any(|row| {
        row.last()
            .is_some_and(|x| f64::from_bits(x.0).is_infinite())
    }) {
        return Err(ExtensionError::new("path cost overflow"));
    }
    Ok(Ranked {
        rev,
        labels,
        node: 0,
        offset: 0,
    })
}
pub(in super::super) fn table(bounded: bool) -> Result<TableFunctionBuilder, ExtensionError> {
    let mut builder = TableFunctionBuilder::new(if bounded {
        "petgraph_k_nearest_sources_within"
    } else {
        "petgraph_k_nearest_sources"
    })
    .param(TypeId::Varchar)
    .param_logical(LogicalType::list(TypeId::Integer))
    .param(TypeId::Integer);
    if bounded {
        builder = builder.param(TypeId::Double);
    }
    builder
        .with_state::<Ranked, _>(move |bind| {
            let g = input(bind)?;
            let sources = indexes(bind, 1, g.route_ids()?)?;
            let k = distance::arg(bind, 2)?.as_i32();
            let radius = if bounded {
                Some(distance::arg(bind, 3)?.as_f64())
            } else {
                None
            };
            for name in ["node", "rank", "source"] {
                bind.add_result_column(name, TypeId::Integer);
            }
            bind.add_result_column("distance", TypeId::Double);
            g.ranked(sources, k, radius)
        })
        .scan(|rows, chunk| {
            let raw = chunk.as_raw();
            unsafe {
                let col = |i| duckdb_vector_get_data(duckdb_data_chunk_get_vector(raw, i));
                let (nodes, ranks, sources, distances) = (
                    col(0).cast::<i32>(),
                    col(1).cast::<i32>(),
                    col(2).cast::<i32>(),
                    col(3).cast::<f64>(),
                );
                let mut n = 0;
                for (i, (node, rank, source, d)) in
                    rows.take(duckdb_vector_size() as usize).enumerate()
                {
                    *nodes.add(i) = node;
                    *ranks.add(i) = rank;
                    *sources.add(i) = source;
                    *distances.add(i) = d;
                    n += 1;
                }
                duckdb_data_chunk_set_size(raw, n);
            }
            Ok(())
        })
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn small_k_limits_capacity_and_disconnected_nodes_stay_empty() {
        let (g, ids, rev) = build_digraph(&[(0, 2, 1.), (1, 2, 1.), (3, 3, 0.)]);
        let state = compute(&g, Arc::new(rev), vec![ids[&0], ids[&1]], 1, None).unwrap();
        assert_eq!(state.labels[ids[&3].index()].capacity(), 0);
        assert_eq!(state.labels[ids[&2].index()].capacity(), 1);
    }
}
