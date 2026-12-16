//! Forward facility distances shared by local search and exhaustive selection.
use super::*;
use libduckdb_sys::duckdb_vector;

use itertools::Itertools;
#[derive(Clone, Copy)]
pub(in super::super) enum Mode {
    Median,
    Center,
    MedianExact,
    CenterExact,
    CoverageExact,
}
impl Mode {
    pub(in super::super) fn exact(self) -> bool {
        !matches!(self, Self::Median | Self::Center)
    }
    pub(in super::super) fn coverage(self) -> bool {
        matches!(self, Self::CoverageExact)
    }
    fn center(self) -> bool {
        matches!(self, Self::Center | Self::CenterExact)
    }
    pub(in super::super) fn columns(self, id: TypeId) -> Vec<(&'static str, TypeId)> {
        use TypeId::{BigInt, Double};
        let objective = if self.coverage() {
            "covered_weight"
        } else if self.center() {
            "max_cost"
        } else {
            "total_cost"
        };
        if self.exact() {
            vec![
                ("site", id),
                (objective, Double),
                ("combinations_checked", BigInt),
            ]
        } else {
            vec![
                ("site", id),
                ("greedy_cost", Double),
                (objective, Double),
                ("swaps", BigInt),
            ]
        }
    }
}
// Compute the smaller binomial recurrence before searching the graph.
fn check_budget(n: usize, p: usize, width: usize) -> Result<(), ExtensionError> {
    let mut count = 1u128;
    for i in 1..=p.min(n - p) {
        count = count * (n - i + 1) as u128 / i as u128;
        if count > 1_000_000 {
            return Err(ExtensionError::new(
                "exact search exceeds 1000000 combinations",
            ));
        }
    }
    if count * p as u128 * width as u128 > 100_000_000 {
        return Err(ExtensionError::new(
            "exact search exceeds 100000000 site-demand evaluations",
        ));
    }
    Ok(())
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
        if cols.len() == 3 {
            *duckdb_vector_get_data(cols[1]).cast::<f64>().add(i) = self.cost;
            *duckdb_vector_get_data(cols[2]).cast::<i64>().add(i) = self.swaps;
            return;
        }
        *duckdb_vector_get_data(cols[1]).cast::<f64>().add(i) = self.initial;
        *duckdb_vector_get_data(cols[2]).cast::<f64>().add(i) = self.cost;
        *duckdb_vector_get_data(cols[3]).cast::<i64>().add(i) = self.swaps;
    }
}
type Demand = Option<(Vec<NodeIndex>, Vec<f64>)>;
impl CachedGraph {
    pub(in super::super) fn facilities(
        &self,
        existing: Vec<NodeIndex>,
        sites: Vec<NodeIndex>,
        p: i32,
        demand: Demand,
        mode: Mode,
        radius: f64,
    ) -> Result<Vec<Pick>, ExtensionError> {
        dispatch!(self, solve, existing, sites, p, demand, (mode, radius))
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
fn score(mode: Mode, distances: impl Iterator<Item = f64>) -> Score {
    let (mut missing, mut sum) = (0, 0f64);
    for d in distances {
        if d.is_nan() {
            missing += 1
        } else {
            if mode.center() {
                sum = sum.max(d)
            } else {
                sum += d
            }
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
    (mode, radius): (Mode, f64),
) -> Result<Vec<Pick>, ExtensionError> {
    if mode.coverage() && (!radius.is_finite() || radius < 0.) {
        return Err(ExtensionError::new("expected finite nonnegative radius"));
    }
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
            "facility distance matrix exceeds 256 MiB",
        ));
    }
    if mode.exact() {
        check_budget(sites.len(), p as usize, width)?;
    }
    let mut matrix = Vec::new();
    matrix
        .try_reserve_exact(width * sites.len())
        .map_err(|_| ExtensionError::new("cannot allocate facility distances"))?;
    // NaN represents no path. Infinity denotes a reachable but overflowing cost.
    let mut base = vec![f64::NAN; width];
    for (i, &s) in existing.iter().chain(&sites).enumerate() {
        let costs = search(g, s, HashSet::new(), None, false)?;
        for (j, &u) in nodes.iter().enumerate() {
            let raw = costs.get_item(u).copied().unwrap_or(f64::NAN);
            let d = if mode.coverage() {
                raw
            } else {
                raw * weights[u.index()]
            };
            if i < existing.len() {
                base[j] = base[j].min(d)
            } else {
                matrix.push(d)
            }
        }
    }
    let row = |i: usize| &matrix[i * width..(i + 1) * width];
    if mode.exact() {
        // sites are sorted by business ID. Strict comparisons preserve the first
        // lexicographic solution on equal objectives, including redundant sites.
        let mut best = None;
        let mut winner = Vec::new();
        let mut checked = 0;
        let mut nearest = base.clone();
        for combo in (0..sites.len()).combinations(p as usize) {
            checked += 1;
            nearest.copy_from_slice(&base);
            for &i in &combo {
                for (d, &x) in nearest.iter_mut().zip(row(i)) {
                    *d = d.min(x)
                }
            }
            let value = if mode.coverage() {
                nearest
                    .iter()
                    .zip(&nodes)
                    .filter(|(d, _)| **d <= radius)
                    .map(|(_, u)| weights[u.index()])
                    .sum::<f64>()
            } else {
                let result = score(mode, nearest.iter().copied());
                if result.0 > 0 {
                    continue;
                }
                result.cost()
            };
            if best.is_none_or(|v| {
                if mode.coverage() {
                    value > v
                } else {
                    value < v
                }
            }) {
                best = Some(value);
                winner = combo;
            }
        }
        let cost =
            best.ok_or_else(|| ExtensionError::new("no feasible combination: unreachable demand"))?;
        if !cost.is_finite() {
            return Err(ExtensionError::new("exact objective cost overflow"));
        }
        return Ok(winner
            .into_iter()
            .map(|i| Pick {
                site: rev[&sites[i]],
                initial: cost,
                cost,
                swaps: checked,
            })
            .collect());
    }
    let mut chosen = vec![false; sites.len()];
    let mut nearest = base.clone();
    for _ in 0..p {
        let i = (0..sites.len())
            .filter(|&i| !chosen[i])
            .min_by_key(|&i| score(mode, nearest.iter().zip(row(i)).map(|(&a, &b)| a.min(b))))
            .unwrap();
        chosen[i] = true;
        for (a, &b) in nearest.iter_mut().zip(row(i)) {
            *a = a.min(b)
        }
    }
    let mut current = score(mode, nearest.into_iter());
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
                let trial = score(mode, rest.iter().zip(row(i)).map(|(&a, &b)| a.min(b)));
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
            "facility search left unreachable demand; feasibility not proven",
        ));
    }
    if !current.cost().is_finite() {
        return Err(ExtensionError::new("facility cost overflow"));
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
pub(in super::super) fn table(
    name: &'static str,
    weighted: bool,
    mode: Mode,
) -> Result<TableFunctionBuilder, ExtensionError> {
    let mut builder = TableFunctionBuilder::new(name)
        .param(TypeId::Varchar)
        .param_logical(LogicalType::list(TypeId::Integer))
        .param_logical(LogicalType::list(TypeId::Integer))
        .param(TypeId::Integer);
    let col = if mode.coverage() {
        builder = builder.param(TypeId::Double);
        5
    } else {
        4
    };
    if weighted {
        builder = builder
            .param_logical(LogicalType::list(TypeId::Integer))
            .param_logical(LogicalType::list(TypeId::Double));
    }
    builder
        .with_state::<std::vec::IntoIter<Pick>, _>(move |bind| {
            for (name, t) in mode.columns(TypeId::Integer) {
                bind.add_result_column(name, t);
            }
            let g = input(bind)?;
            let ids = g.route_ids()?;
            let demand = if weighted {
                let values = distance::arg(bind, col + 1)?;
                let n = unsafe { duckdb_get_list_size(values.as_raw()) } as usize;
                let mut weights = Vec::with_capacity(n);
                for i in 0..n {
                    weights.push(list_child(&values, i)?.as_f64())
                }
                Some((indexes(bind, col, ids)?, weights))
            } else {
                None
            };
            Ok(g.facilities(
                indexes(bind, 1, ids)?,
                indexes(bind, 2, ids)?,
                distance::arg(bind, 3)?.as_i32(),
                demand,
                mode,
                if mode.coverage() {
                    distance::arg(bind, 4)?.as_f64()
                } else {
                    0.
                },
            )?
            .into_iter())
        })
        .scan(move |rows, chunk| {
            let raw = chunk.as_raw();
            unsafe {
                let n = rows.len().min(duckdb_vector_size() as usize);
                let mut cols = [std::ptr::null_mut(); 4];
                for (j, v) in cols
                    .iter_mut()
                    .enumerate()
                    .take(if mode.exact() { 3 } else { 4 })
                {
                    *v = duckdb_data_chunk_get_vector(raw, j as _);
                }
                for (i, row) in rows.take(n).enumerate() {
                    row.write(&cols[..if mode.exact() { 3 } else { 4 }], i, |v, i, x| {
                        *duckdb_vector_get_data(v).cast::<i32>().add(i) = x
                    });
                }
                duckdb_data_chunk_set_size(raw, n as _);
            }
            Ok(())
        })
        .build()
}
