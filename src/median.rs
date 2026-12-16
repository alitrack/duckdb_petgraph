//! Forward p-median distances, greedy initialization and best improving swaps.
use super::*;
use libduckdb_sys::duckdb_vector;

pub(in super::super) fn columns(id: TypeId) -> [(&'static str, TypeId); 4] {
    [
        ("site", id),
        ("greedy_cost", TypeId::Double),
        ("total_cost", TypeId::Double),
        ("swaps", TypeId::BigInt),
    ]
}
pub(in super::super) struct Pick {
    site: i32,
    initial: f64,
    cost: f64,
    swaps: i64,
}
impl Pick {
    pub(in super::super) unsafe fn write(
        &self,
        cols: &[duckdb_vector],
        i: usize,
        id: impl FnOnce(duckdb_vector, usize, i32),
    ) {
        id(cols[0], i, self.site);
        *duckdb_vector_get_data(cols[1]).cast::<f64>().add(i) = self.initial;
        *duckdb_vector_get_data(cols[2]).cast::<f64>().add(i) = self.cost;
        *duckdb_vector_get_data(cols[3]).cast::<i64>().add(i) = self.swaps;
    }
}
type Demand = Option<(Vec<NodeIndex>, Vec<f64>)>;
impl CachedGraph {
    pub(in super::super) fn median(
        &self,
        existing: Vec<NodeIndex>,
        sites: Vec<NodeIndex>,
        p: i32,
        demand: Demand,
    ) -> Result<Vec<Pick>, ExtensionError> {
        dispatch!(self, solve, existing, sites, p, demand)
    }
}
// Prefer fewer unreachable demand nodes until a feasible assignment exists.
// All finite terms are nonnegative, so their bit order matches numeric order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Score(usize, u64);
impl Score {
    fn cost(self) -> f64 {
        if self.0 > 0 {
            f64::INFINITY
        } else {
            f64::from_bits(self.1)
        }
    }
}
fn score(distances: impl Iterator<Item = f64>) -> Score {
    let (mut missing, mut sum) = (0, 0f64);
    for d in distances {
        if d.is_nan() {
            missing += 1
        } else {
            sum += d
        }
    }
    Score(missing, sum.to_bits())
}
fn solve<T: petgraph::EdgeType>(
    g: &petgraph::Graph<(), f64, T>,
    rev: Arc<Reverse>,
    mut existing: Vec<NodeIndex>,
    mut sites: Vec<NodeIndex>,
    p: i32,
    demand: Demand,
) -> Result<Vec<Pick>, ExtensionError> {
    existing.sort_unstable();
    existing.dedup();
    sites.retain(|s| existing.binary_search(s).is_err());
    sites.sort_unstable_by_key(|s| rev[s]);
    sites.dedup();
    if p <= 0 || p as usize > sites.len() {
        return Err(ExtensionError::new(
            "p must be positive and cannot exceed distinct new candidates",
        ));
    }
    let weights = location::demand_values(g.node_count(), demand)?;
    let mut nodes: Vec<_> = g
        .node_indices()
        .filter(|u| weights[u.index()] > 0.)
        .collect();
    if nodes.is_empty() {
        return Err(ExtensionError::new("expected positive demand"));
    }
    nodes.sort_unstable_by_key(|u| rev[u]);
    let width = nodes.len();
    if sites.len() > 33_554_432 / width {
        return Err(ExtensionError::new(
            "p-median distance matrix exceeds 256 MiB",
        ));
    }
    let mut matrix = Vec::new();
    matrix
        .try_reserve_exact(width * sites.len())
        .map_err(|_| ExtensionError::new("cannot allocate p-median distances"))?;
    // NaN represents no path. Infinity denotes a reachable but overflowing cost.
    let mut base = vec![f64::NAN; width];
    for (i, &s) in existing.iter().chain(&sites).enumerate() {
        let costs = search(g, s, HashSet::new(), None, false)?;
        for (j, &u) in nodes.iter().enumerate() {
            let d = costs.get_item(u).copied().unwrap_or(f64::NAN) * weights[u.index()];
            if i < existing.len() {
                base[j] = base[j].min(d)
            } else {
                matrix.push(d)
            }
        }
    }
    let row = |i: usize| &matrix[i * width..(i + 1) * width];
    let mut chosen = vec![false; sites.len()];
    let mut nearest = base.clone();
    for _ in 0..p {
        let i = (0..sites.len())
            .filter(|&i| !chosen[i])
            .min_by_key(|&i| score(nearest.iter().zip(row(i)).map(|(&a, &b)| a.min(b))))
            .unwrap();
        chosen[i] = true;
        for (a, &b) in nearest.iter_mut().zip(row(i)) {
            *a = a.min(b)
        }
    }
    let mut current = score(nearest.into_iter());
    let initial = current.cost();
    let mut swaps = 0;
    loop {
        // A fixed facility can never be removed. For each outgoing site rebuild
        // the remaining minima once, then reuse them for all incoming sites.
        let mut best = current;
        let mut change = None;
        for out in 0..sites.len() {
            if !chosen[out] {
                continue;
            }
            let mut rest = base.clone();
            for (i, &take) in chosen.iter().enumerate() {
                if take && i != out {
                    for (a, &b) in rest.iter_mut().zip(row(i)) {
                        *a = a.min(b)
                    }
                }
            }
            for (i, &take) in chosen.iter().enumerate() {
                if take {
                    continue;
                }
                let trial = score(rest.iter().zip(row(i)).map(|(&a, &b)| a.min(b)));
                if trial < best {
                    best = trial;
                    change = Some((out, i));
                }
            }
        }
        let Some((out, incoming)) = change else { break };
        chosen[out] = false;
        chosen[incoming] = true;
        current = best;
        swaps += 1;
    }
    if current.0 > 0 {
        return Err(ExtensionError::new(
            "p-median search left unreachable demand; feasibility not proven",
        ));
    }
    if !current.cost().is_finite() {
        return Err(ExtensionError::new("p-median cost overflow"));
    }
    Ok(sites
        .iter()
        .enumerate()
        .filter(|(i, _)| chosen[*i])
        .map(|(_, s)| Pick {
            site: rev[s],
            initial,
            cost: current.cost(),
            swaps,
        })
        .collect())
}
pub(in super::super) fn table(weighted: bool) -> Result<TableFunctionBuilder, ExtensionError> {
    let name = if weighted {
        "petgraph_p_median_weighted"
    } else {
        "petgraph_p_median"
    };
    let mut builder = TableFunctionBuilder::new(name)
        .param(TypeId::Varchar)
        .param_logical(LogicalType::list(TypeId::Integer))
        .param_logical(LogicalType::list(TypeId::Integer))
        .param(TypeId::Integer);
    if weighted {
        builder = builder
            .param_logical(LogicalType::list(TypeId::Integer))
            .param_logical(LogicalType::list(TypeId::Double));
    }
    builder
        .with_state::<std::vec::IntoIter<Pick>, _>(move |bind| {
            for (name, t) in columns(TypeId::Integer) {
                bind.add_result_column(name, t);
            }
            let g = input(bind)?;
            let ids = g.route_ids()?;
            let demand = if weighted {
                let values = distance::arg(bind, 5)?;
                let n = unsafe { duckdb_get_list_size(values.as_raw()) } as usize;
                let mut weights = Vec::with_capacity(n);
                for i in 0..n {
                    weights.push(list_child(&values, i)?.as_f64())
                }
                Some((indexes(bind, 4, ids)?, weights))
            } else {
                None
            };
            Ok(g.median(
                indexes(bind, 1, ids)?,
                indexes(bind, 2, ids)?,
                distance::arg(bind, 3)?.as_i32(),
                demand,
            )?
            .into_iter())
        })
        .scan(|rows, chunk| {
            let raw = chunk.as_raw();
            unsafe {
                let n = rows.len().min(duckdb_vector_size() as usize);
                let cols: [_; 4] =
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
