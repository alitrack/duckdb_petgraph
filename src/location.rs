//! Greedy maximum coverage with lazy marginal gains and one reusable search buffer.
use super::*;
use libduckdb_sys::duckdb_vector;

pub(in super::super) fn columns(id: TypeId) -> [(&'static str, TypeId); 6] {
    use TypeId::{BigInt, Double, Integer};
    [
        ("step", Integer),
        ("site", id),
        ("added_count", BigInt),
        ("added_weight", Double),
        ("covered_count", BigInt),
        ("covered_weight", Double),
    ]
}
pub(in super::super) struct Selection {
    step: i32,
    site: i32,
    added: i64,
    gain: f64,
    count: i64,
    total: f64,
}
impl Selection {
    pub(in super::super) unsafe fn write(
        &self,
        cols: &[duckdb_vector],
        i: usize,
        id: impl FnOnce(duckdb_vector, usize, i32),
    ) {
        let data = |j: usize| duckdb_vector_get_data(cols[j]);
        *data(0).cast::<i32>().add(i) = self.step;
        id(cols[1], i, self.site);
        *data(2).cast::<i64>().add(i) = self.added;
        *data(3).cast::<f64>().add(i) = self.gain;
        *data(4).cast::<i64>().add(i) = self.count;
        *data(5).cast::<f64>().add(i) = self.total;
    }
}
type Demand = Option<(Vec<NodeIndex>, Vec<f64>)>;
impl CachedGraph {
    pub(in super::super) fn locate(
        &self,
        existing: Vec<NodeIndex>,
        candidates: Vec<NodeIndex>,
        k: i32,
        radius: f64,
        demand: Demand,
    ) -> Result<Vec<Selection>, ExtensionError> {
        dispatch!(self, greedy, existing, candidates, k, radius, demand)
    }
}
fn greedy<T: petgraph::EdgeType>(
    g: &petgraph::Graph<(), f64, T>,
    rev: Arc<Reverse>,
    mut existing: Vec<NodeIndex>,
    mut candidates: Vec<NodeIndex>,
    k: i32,
    radius: f64,
    demand: Demand,
) -> Result<Vec<Selection>, ExtensionError> {
    if k < 0 {
        return Err(ExtensionError::new("k must be nonnegative"));
    }
    if !radius.is_finite() || radius < 0. {
        return Err(ExtensionError::new("expected finite nonnegative radius"));
    }
    let weighted = demand.is_some();
    let mut remaining = demand_values(g.node_count(), demand)?;
    if k == 0 {
        return Ok(Vec::new());
    }
    existing.sort_unstable_by_key(|s| rev[s]);
    existing.dedup();
    candidates.sort_unstable();
    candidates.dedup();
    let mut reached = Vec::new();
    let mut evaluate = |site, weights: &[f64]| -> Result<(Vec<NodeIndex>, f64), ExtensionError> {
        reached.clear();
        search(g, site, HashSet::new(), Some((radius, &mut reached)), false)?;
        let mut hits: Vec<_> = reached
            .iter()
            .map(|&(u, _)| u)
            .filter(|u| weights[u.index()] > 0.)
            .collect();
        // Fixed summation order keeps the bound monotone when a subset is removed.
        if weighted {
            hits.sort_unstable_by_key(|u| rev[u]);
        }
        let gain = hits.iter().map(|u| weights[u.index()]).sum::<f64>();
        if !gain.is_finite() {
            return Err(ExtensionError::new("coverage weight overflow"));
        }
        Ok((hits, gain))
    };
    let mut total = 0.;
    let mut count = 0i64;
    let mut cover =
        |hits: Vec<NodeIndex>, gain: f64, weights: &mut [f64]| -> Result<_, ExtensionError> {
            total += gain;
            if !total.is_finite() {
                return Err(ExtensionError::new("coverage weight overflow"));
            }
            count += hits.len() as i64;
            for u in hits {
                weights[u.index()] = 0.;
            }
            Ok((count, total))
        };
    for &site in &existing {
        let (hits, gain) = evaluate(site, &remaining)?;
        cover(hits, gain, &mut remaining)?;
    }
    let mut heap = BinaryHeap::new();
    for site in candidates {
        if existing
            .binary_search_by_key(&rev[&site], |u| rev[u])
            .is_err()
        {
            heap.push((f64::INFINITY.to_bits(), Min(rev[&site]), site));
        }
    }
    let mut selected = Vec::new();
    while selected.len() < k as usize {
        let Some((_, id, site)) = heap.pop() else {
            break;
        };
        let (hits, gain) = evaluate(site, &remaining)?;
        if hits.is_empty() {
            continue;
        }
        let score = (gain.to_bits(), id, site);
        // An old gain is an upper bound. Select only when the exact gain also
        // beats the next upper bound including the original-ID tie break.
        if heap.peek().is_some_and(|next| score < *next) {
            heap.push(score);
            continue;
        }
        let added = hits.len() as i64;
        let (count, total) = cover(hits, gain, &mut remaining)?;
        selected.push(Selection {
            step: selected.len() as i32 + 1,
            site: id.0,
            added,
            gain,
            count,
            total,
        });
    }
    Ok(selected)
}
pub(in super::super) fn table(weighted: bool) -> Result<TableFunctionBuilder, ExtensionError> {
    let name = if weighted {
        "petgraph_max_coverage_weighted"
    } else {
        "petgraph_max_coverage"
    };
    let mut builder = TableFunctionBuilder::new(name)
        .param(TypeId::Varchar)
        .param_logical(LogicalType::list(TypeId::Integer))
        .param_logical(LogicalType::list(TypeId::Integer))
        .param(TypeId::Integer)
        .param(TypeId::Double);
    if weighted {
        builder = builder
            .param_logical(LogicalType::list(TypeId::Integer))
            .param_logical(LogicalType::list(TypeId::Double));
    }
    builder
        .with_state::<std::vec::IntoIter<Selection>, _>(move |bind| {
            for (name, t) in columns(TypeId::Integer) {
                bind.add_result_column(name, t);
            }
            let g = input(bind)?;
            let ids = g.route_ids()?;
            let demand = if weighted {
                let values = distance::arg(bind, 6)?;
                let n = unsafe { duckdb_get_list_size(values.as_raw()) } as usize;
                let mut weights = Vec::with_capacity(n);
                for i in 0..n {
                    weights.push(list_child(&values, i)?.as_f64())
                }
                Some((indexes(bind, 5, ids)?, weights))
            } else {
                None
            };
            Ok(g.locate(
                indexes(bind, 1, ids)?,
                indexes(bind, 2, ids)?,
                distance::arg(bind, 3)?.as_i32(),
                distance::arg(bind, 4)?.as_f64(),
                demand,
            )?
            .into_iter())
        })
        .scan(|rows, chunk| {
            let raw = chunk.as_raw();
            unsafe {
                let n = rows.len().min(duckdb_vector_size() as usize);
                let cols: [_; 6] =
                    std::array::from_fn(|j| duckdb_data_chunk_get_vector(raw, j as _));
                for (i, row) in rows.take(n).enumerate() {
                    row.write(&cols, i, |v, i, x| {
                        *duckdb_vector_get_data(v).cast::<i32>().add(i) = x
                    });
                }
                duckdb_data_chunk_set_size(raw, n as _);
            }
            Ok(())
        })
        .build()
}
pub(super) fn demand_values(size: usize, demand: Demand) -> Result<Vec<f64>, ExtensionError> {
    Ok(if let Some((nodes, weights)) = demand {
        if nodes.len() != weights.len() {
            return Err(ExtensionError::new("demand length mismatch"));
        }
        let mut values = vec![0.; size];
        let mut seen = HashSet::new();
        for (node, w) in nodes.into_iter().zip(weights) {
            if !w.is_finite() || w < 0. {
                return Err(ExtensionError::new(
                    "demand requires finite nonnegative weights",
                ));
            }
            if !seen.insert(node) {
                return Err(ExtensionError::new("duplicate demand node"));
            }
            values[node.index()] = w;
        }
        values
    } else {
        vec![1.; size]
    })
}
