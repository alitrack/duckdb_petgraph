//! Capacitated transportation on forward shortest-path costs.
use super::*;
use ac_library::MinCostFlowGraph;
use itertools::Itertools;
use libduckdb_sys::duckdb_vector;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Mode {
    Fixed,
    Select,
    Local,
    Robust,
    RobustLocal,
    Pair,
    RobustPair,
    Multi,
    RobustMulti,
    Diverse,
    RobustDiverse,
}
impl Mode {
    fn layout(self) -> Self {
        match self {
            Self::Diverse => Self::Multi,
            Self::RobustDiverse => Self::RobustMulti,
            other => other,
        }
    }
    pub(in super::super) fn width(self) -> usize {
        match self {
            Self::Fixed => 6,
            Self::Select => 8,
            Self::Local => 9,
            Self::Robust => 11,
            Self::RobustLocal => 14,
            Self::Pair => 10,
            Self::RobustPair => 15,
            Self::Multi | Self::Diverse => 12,
            Self::RobustMulti | Self::RobustDiverse => 18,
        }
    }
}
pub(in super::super) fn columns(id: TypeId, mode: Mode) -> Vec<(&'static str, TypeId)> {
    let mode = mode.layout();
    use TypeId::{BigInt, Double};
    let mut cols = vec![
        ("demand", id),
        ("site", id),
        ("assigned", BigInt),
        ("unmet", BigInt),
        ("unit_cost", Double),
        ("total_cost", Double),
    ];
    if matches!(
        mode,
        Mode::Local
            | Mode::RobustLocal
            | Mode::Pair
            | Mode::RobustPair
            | Mode::Multi
            | Mode::RobustMulti
    ) {
        cols.extend([
            ("is_new", TypeId::Integer),
            ("plans_evaluated", BigInt),
            ("swaps", BigInt),
        ]);
    } else if mode != Mode::Fixed {
        cols.extend([
            ("is_new", TypeId::Integer),
            ("combinations_checked", BigInt),
        ]);
    }
    if matches!(
        mode,
        Mode::Robust | Mode::RobustLocal | Mode::RobustPair | Mode::RobustMulti
    ) {
        cols.extend([
            ("worst_site", id),
            ("worst_served", BigInt),
            ("worst_unmet", BigInt),
        ]);
    }
    if matches!(
        mode,
        Mode::RobustLocal | Mode::RobustPair | Mode::RobustMulti
    ) {
        cols.extend([("plans_pruned", BigInt), ("outages_evaluated", BigInt)]);
    }
    if matches!(
        mode,
        Mode::Pair | Mode::RobustPair | Mode::Multi | Mode::RobustMulti
    ) {
        cols.push(("double_swaps", BigInt));
    }
    if matches!(mode, Mode::Multi | Mode::RobustMulti) {
        cols.extend([("starts", BigInt), ("cache_hits", BigInt)]);
    }
    if mode == Mode::RobustMulti {
        cols.push(("bound_hits", BigInt));
    }
    cols
}
#[derive(Default, Clone)]
pub(in super::super) struct Allocation {
    demand: Option<i32>,
    new_site: bool,
    checked: i64,
    swaps: i64,
    doubles: i64,
    starts: i64,
    hits: i64,
    bound_hits: i64,
    pruned: i64,
    outages: i64,
    worst: (i32, i64, i64),
    site: Option<i32>,
    assigned: i64,
    unmet: i64,
    unit: f64,
}
impl Allocation {
    pub(in super::super) unsafe fn write(
        &self,
        v: &[duckdb_vector],
        i: usize,
        id: impl Fn(duckdb_vector, usize, i32),
    ) {
        let v = if matches!(v.len(), 12 | 18) {
            let (base, stats) = v.split_at(if v.len() == 18 { 15 } else { 10 });
            if stats.len() == 3 {
                *duckdb_vector_get_data(stats[2]).cast::<i64>().add(i) = self.bound_hits;
            }
            *duckdb_vector_get_data(stats[0]).cast::<i64>().add(i) = self.starts;
            *duckdb_vector_get_data(stats[1]).cast::<i64>().add(i) = self.hits;
            base
        } else {
            v
        };
        if matches!(v.len(), 10 | 15) {
            *duckdb_vector_get_data(v[v.len() - 1]).cast::<i64>().add(i) = self.doubles;
        }
        if matches!(v.len(), 9 | 10 | 14 | 15) {
            *duckdb_vector_get_data(v[8]).cast::<i64>().add(i) = self.swaps;
        }
        if v.len() >= 14 {
            *duckdb_vector_get_data(v[12]).cast::<i64>().add(i) = self.pruned;
            *duckdb_vector_get_data(v[13]).cast::<i64>().add(i) = self.outages;
        }
        if matches!(v.len(), 11 | 14 | 15) {
            let base = if v.len() >= 14 { 9 } else { 8 };
            id(v[base], i, self.worst.0);
            *duckdb_vector_get_data(v[base + 1]).cast::<i64>().add(i) = self.worst.1;
            *duckdb_vector_get_data(v[base + 2]).cast::<i64>().add(i) = self.worst.2;
        }
        if v.len() >= 8 {
            *duckdb_vector_get_data(v[6]).cast::<i32>().add(i) = i32::from(self.new_site);
            *duckdb_vector_get_data(v[7]).cast::<i64>().add(i) = self.checked;
            duckdb_vector_ensure_validity_writable(v[0]);
            duckdb_validity_set_row_validity(
                duckdb_vector_get_validity(v[0]),
                i as _,
                self.demand.is_some(),
            );
        }
        if let Some(d) = self.demand {
            id(v[0], i, d);
        }
        *duckdb_vector_get_data(v[2]).cast::<i64>().add(i) = self.assigned;
        *duckdb_vector_get_data(v[3]).cast::<i64>().add(i) = self.unmet;
        for j in [1, 4, 5] {
            duckdb_vector_ensure_validity_writable(v[j]);
            duckdb_validity_set_row_validity(
                duckdb_vector_get_validity(v[j]),
                i as _,
                self.site.is_some() && (j == 1 || self.demand.is_some()),
            );
        }
        if let Some(s) = self.site {
            id(v[1], i, s);
            if self.demand.is_none() {
                return;
            }
            *duckdb_vector_get_data(v[4]).cast::<f64>().add(i) = self.unit;
            *duckdb_vector_get_data(v[5]).cast::<f64>().add(i) = self.unit * self.assigned as f64;
        }
    }
}
// A positive finite DOUBLE is exactly an odd integer times 2^exponent.
// Removing trailing zeros keeps the common integer scale as small as possible.
fn parts(x: f64) -> (u64, i32) {
    if x == 0. {
        return (0, 0);
    }
    let bits = x.to_bits();
    let exp = (bits >> 52) as i32;
    let m = (bits & ((1 << 52) - 1)) | (u64::from(exp != 0) << 52);
    let zeros = m.trailing_zeros();
    (m >> zeros, exp.max(1) - 1075 + zeros as i32)
}
fn scale(x: f64, exp: i32, limit: i128) -> Result<i128, ExtensionError> {
    let (m, e) = parts(x);
    if m == 0 {
        return Ok(0);
    }
    let shift = e - exp;
    if !(0..127).contains(&shift) || i128::from(m) > (limit >> shift) {
        return Err(ExtensionError::new(
            "assignment cost range exceeds exact integer solver",
        ));
    }
    Ok(i128::from(m) << shift)
}
type Quantities = (Vec<NodeIndex>, Vec<i64>);
fn validated(input: Quantities, rev: &Reverse) -> Result<Vec<(NodeIndex, i64)>, ExtensionError> {
    let (ids, units) = input;
    if ids.len() != units.len() {
        return Err(ExtensionError::new("assignment quantity length mismatch"));
    }
    let mut pairs: Vec<_> = ids.into_iter().zip(units).collect();
    pairs.sort_unstable_by_key(|(u, _)| rev[u]);
    if pairs.windows(2).any(|p| p[0].0 == p[1].0) {
        return Err(ExtensionError::new("duplicate assignment ID"));
    }
    if pairs.iter().any(|&(_, q)| q < 0) {
        return Err(ExtensionError::new("expected nonnegative quantities"));
    }

    Ok(pairs)
}
impl CachedGraph {
    pub(in super::super) fn assign(
        &self,
        sites: Quantities,
        demands: Quantities,
        radius: Option<f64>,
        plan: Option<(Quantities, i32, Mode)>,
    ) -> Result<Vec<Allocation>, ExtensionError> {
        dispatch!(self, solve, sites, demands, radius, plan)
    }
}
#[path = "cap_local.rs"]
mod local;
fn solve<T: petgraph::EdgeType>(
    g: &petgraph::Graph<(), f64, T>,
    rev: Arc<Reverse>,
    sites: Quantities,
    demands: Quantities,
    radius: Option<f64>,
    plan: Option<(Quantities, i32, Mode)>,
) -> Result<Vec<Allocation>, ExtensionError> {
    if radius.is_some_and(|x| !x.is_finite() || x < 0.) {
        return Err(ExtensionError::new("expected finite nonnegative radius"));
    }
    let mut sites = validated(sites, &rev)?;
    let mut demands = validated(demands, &rev)?;
    demands.retain(|&(_, q)| q > 0);
    let diverse = matches!(&plan, Some((_, _, Mode::Diverse | Mode::RobustDiverse)));
    let plan = plan.map(|(input, p, mode)| (input, p, mode.layout()));
    let multi = matches!(&plan, Some((_, _, Mode::Multi | Mode::RobustMulti)));
    let pairs = matches!(
        &plan,
        Some((
            _,
            _,
            Mode::Pair | Mode::RobustPair | Mode::Multi | Mode::RobustMulti
        ))
    );
    let local = matches!(
        &plan,
        Some((
            _,
            _,
            Mode::Local
                | Mode::RobustLocal
                | Mode::Pair
                | Mode::RobustPair
                | Mode::Multi
                | Mode::RobustMulti
        ))
    );
    let robust = matches!(
        &plan,
        Some((
            _,
            _,
            Mode::Robust | Mode::RobustLocal | Mode::RobustPair | Mode::RobustMulti
        ))
    );
    let total = if robust {
        demands
            .iter()
            .try_fold(0i64, |sum, (_, q)| sum.checked_add(*q))
            .ok_or_else(|| ExtensionError::new("total demand exceeds BIGINT"))?
    } else {
        0
    };
    let (candidates, p) = if let Some((input, p, _)) = plan {
        let candidates = validated(input, &rev)?;
        if p <= 0 || p as usize > candidates.len() {
            return Err(ExtensionError::new(
                "p must be positive and within candidate count",
            ));
        }
        if candidates
            .iter()
            .any(|(s, _)| sites.binary_search_by_key(&rev[s], |(u, _)| rev[u]).is_ok())
        {
            return Err(ExtensionError::new("candidate overlaps existing site"));
        }
        if candidates.iter().any(|&(_, q)| q == 0) {
            return Err(ExtensionError::new("expected positive candidate capacity"));
        }
        if demands.is_empty() {
            return Err(ExtensionError::new("expected positive demand"));
        }
        (candidates, p as usize)
    } else {
        (Vec::new(), 0)
    };
    sites.retain(|&(_, q)| q > 0);
    let fixed = sites.len();
    let n = candidates.len();
    sites.extend(candidates);
    if demands.is_empty() {
        return Ok(vec![]);
    }
    if sites.is_empty() {
        return Ok(demands
            .iter()
            .map(|&(u, q)| Allocation {
                demand: Some(rev[&u]),
                unmet: q,
                ..Default::default()
            })
            .collect());
    }
    if sites.len() > 1_000_000 / demands.len() {
        return Err(ExtensionError::new(
            "assignment exceeds 1000000 active site-demand pairs",
        ));
    }
    // Service seed deduplication depends on the routes and the initial winner.
    // Charge actual extra passes through Work instead of assuming all three run.
    let extra = if multi && !diverse {
        local::extra_starts(n, p)
    } else {
        0
    };
    // At least the greedy rounds and one complete swap pass must fit.
    let weight = |k: usize| {
        if robust {
            (k as u128).pow(2)
        } else {
            k as u128
        }
    };
    if local && weight(fixed + p) * demands.len() as u128 > 10_000_000 {
        return Err(ExtensionError::new(
            "local search exceeds 10000000 pair evaluations",
        ));
    }
    if local && p < n {
        let additions = (1..=p)
            .map(|k| (n - k + 1) as u128 * weight(fixed + k))
            .sum::<u128>();
        let pass = if p > 1 {
            p as u128 * (n - p) as u128 * weight(fixed + p)
        } else {
            0
        };
        let choose_two = |x: usize| x as u128 * x.saturating_sub(1) as u128 / 2;
        let pair_pass = if pairs {
            choose_two(p) * choose_two(n - p) * weight(fixed + p)
        } else {
            0
        };
        let restarts = extra as u128 * (weight(fixed + p) + pass + pair_pass);
        if (additions + pass + pair_pass + restarts) * demands.len() as u128 > 10_000_000 {
            return Err(ExtensionError::new(
                "local search exceeds 10000000 pair evaluations",
            ));
        }
    }
    if p > 0 && !local {
        let mut count = 1u128;
        for i in 1..=p.min(n - p) {
            count = count * (n - i + 1) as u128 / i as u128;
            if count > 10000 {
                return Err(ExtensionError::new(
                    "capacitated search exceeds 10000 combinations",
                ));
            }
        }
        let k = (fixed + p) as u128;
        let factor = if robust { k * k } else { k };
        if count * factor * demands.len() as u128 > 10_000_000 {
            return Err(ExtensionError::new(
                "capacitated search exceeds 10000000 pair evaluations",
            ));
        }
    }
    let (arcs, exp) = routes(g, &sites, &demands, radius)?;
    // One common binary exponent makes integer objectives comparable across plans.
    let mut work = local::Work::default();
    let mut memo = local::Memo::default();
    let mut evaluate =
        |combo: Vec<usize>, floor: i64| -> Result<Option<local::Plan>, ExtensionError> {
            work.charge(fixed + combo.len(), demands.len(), robust)?;
            if multi {
                if let Some(cached) = memo.get(&combo) {
                    work.hits += 1;
                    return Ok(Some(cached));
                }
                if robust && memo.rejects(&combo, floor) {
                    work.bound_hits += 1;
                    work.pruned += 1;
                    return Ok(None);
                }
            }
            let selected: Vec<_> = (0..fixed).chain(combo.iter().copied()).collect();
            let outage = if robust {
                let worst = worst_outage(
                    &selected,
                    &sites,
                    &demands,
                    &arcs,
                    &rev,
                    floor,
                    &mut work.outages,
                );
                if worst.0 < floor {
                    if multi {
                        memo.limit(combo, worst.0);
                    }
                    work.pruned += 1;
                    return Ok(None);
                };
                worst
            } else {
                (0, 0)
            };
            let active: Vec<_> = selected.iter().map(|&i| sites[i]).collect();
            let edges = selected
                .iter()
                .enumerate()
                .flat_map(|(local, &i)| arcs[i].iter().map(move |&(j, d)| (local, j, d)))
                .collect();
            let (flow, cost, rows) = transport(&rev, &active, &demands, edges, exp)?;
            let score = (outage.0, flow, Min(cost));
            let plan = local::Plan {
                sites: combo,
                score,
                critical: outage,
                rows,
            };
            if multi {
                memo.remember(&plan);
            }
            Ok(Some(plan))
        };
    let mut starts = 1;
    let (plan, swaps, doubles) = if multi {
        let seeds = diverse.then(|| local::service_seeds(fixed, p, &sites, &demands, &arcs));
        let (winner, s, d, count) = local::multistart(fixed, sites.len(), p, seeds, evaluate)?;
        starts = count as i64;
        (winner, s, d)
    } else if local {
        local::search_local(fixed, sites.len(), p, pairs, None, evaluate)?
    } else {
        let mut best = None;
        for combo in (fixed..sites.len()).combinations(p) {
            if let Some(plan) = evaluate(combo, 0)? {
                plan.consider(&mut best);
            }
        }
        (
            best.ok_or_else(|| ExtensionError::new("no assignment plan"))?,
            0,
            0,
        )
    };
    let local::Plan {
        sites: winner,
        critical,
        rows: mut result,
        ..
    } = plan;
    let checked = work.evaluations;
    if p > 0 {
        let selected: Vec<_> = winner.iter().map(|&i| rev[&sites[i].0]).collect();
        let mut idle: HashSet<_> = selected.iter().copied().collect();
        for row in &mut result {
            row.checked = checked;
            row.swaps = swaps;
            row.doubles = doubles;
            if let Some(id) = row.site {
                row.new_site = selected.binary_search(&id).is_ok();
                idle.remove(&id);
            }
        }
        for id in selected {
            if idle.contains(&id) {
                result.push(Allocation {
                    site: Some(id),
                    new_site: true,
                    checked,
                    swaps,
                    doubles,
                    ..Default::default()
                });
            }
        }
    }
    if multi {
        for row in &mut result {
            row.starts = starts;
            row.hits = work.hits;
            row.bound_hits = work.bound_hits;
        }
    }
    if robust {
        for row in &mut result {
            row.pruned = work.pruned;
            row.outages = work.outages;
            row.worst = (critical.1, critical.0, total - critical.0);
        }
    }
    Ok(result)
}
// Costs are irrelevant during outages. Reuse forward reachability, retaining
// the disabled site as a transit vertex in the underlying road graph.
fn worst_outage(
    selected: &[usize],
    sites: &[(NodeIndex, i64)],
    demands: &[(NodeIndex, i64)],
    arcs: &Routes,
    rev: &Reverse,
    floor: i64,
    solves: &mut i64,
) -> (i64, i32) {
    let source = selected.len() + demands.len();
    let sink = source + 1;
    let mut worst = (i64::MAX, i32::MAX);
    for &failed in selected {
        let mut net = ac_library::MfGraph::<i64>::new(sink + 1);
        for (local, &s) in selected.iter().enumerate() {
            if s == failed {
                continue;
            }
            let capacity = sites[s].1;
            net.add_edge(source, local, capacity);
            for &(j, _) in &arcs[s] {
                net.add_edge(local, selected.len() + j, capacity.min(demands[j].1));
            }
        }
        for (j, &(_, units)) in demands.iter().enumerate() {
            net.add_edge(selected.len() + j, sink, units);
        }
        *solves += 1;
        worst = worst.min((net.flow(source, sink), rev[&sites[failed].0]));
        // The minimum over more outages can only decrease. Equality still
        // needs normal flow, cost and the sorted candidate IDs to break ties.
        if worst.0 < floor {
            break;
        }
    }
    worst
}
type Routes = Vec<Vec<(usize, f64)>>;
fn routes<T: petgraph::EdgeType>(
    g: &petgraph::Graph<(), f64, T>,
    sites: &[(NodeIndex, i64)],
    demands: &[(NodeIndex, i64)],
    radius: Option<f64>,
) -> Result<(Routes, i32), ExtensionError> {
    let mut arcs = vec![Vec::new(); sites.len()];
    let mut exp = i32::MAX;
    let mut hits = Vec::new();
    for (i, &(s, _)) in sites.iter().enumerate() {
        hits.clear();
        let goals = if radius.is_none() {
            demands.iter().map(|&(u, _)| u).collect()
        } else {
            HashSet::new()
        };
        let costs = search(g, s, goals, radius.map(|r| (r, &mut hits)), false)?;
        for (j, &(u, _)) in demands.iter().enumerate() {
            let Some(&d) = costs.get_item(u) else {
                continue;
            };
            if !d.is_finite() {
                return Err(ExtensionError::new("assignment path cost overflow"));
            }
            if d > 0. {
                exp = exp.min(parts(d).1)
            }
            arcs[i].push((j, d));
        }
    }
    Ok((arcs, exp))
}
fn transport(
    rev: &Reverse,
    sites: &[(NodeIndex, i64)],
    demands: &[(NodeIndex, i64)],
    arcs: Vec<(usize, usize, f64)>,
    exp: i32,
) -> Result<(i128, i128, Vec<Allocation>), ExtensionError> {
    let source = sites.len() + demands.len();
    let sink = source + 1;
    let mut network = MinCostFlowGraph::<i128>::new(sink + 1);
    let mut supply = 0;
    let mut request = 0;
    for (i, &(_, q)) in sites.iter().enumerate() {
        network.add_edge(source, i, i128::from(q), 0);
        supply += i128::from(q);
    }
    for (j, &(_, q)) in demands.iter().enumerate() {
        network.add_edge(sites.len() + j, sink, i128::from(q), 0);
        request += i128::from(q);
    }
    let limit = supply.min(request);
    // Bound both the complete objective and reduced-cost path arithmetic.
    let bound = i128::MAX / limit.max(8 * (sink as i128 + 1));
    let first = source;
    for &(i, j, d) in &arcs {
        network.add_edge(
            i,
            sites.len() + j,
            i128::from(sites[i].1.min(demands[j].1)),
            scale(d, exp, bound)?,
        );
    }
    let (flow, cost) = network.flow(source, sink, limit);
    let mut result = Vec::new();
    for (k, (i, j, d)) in arcs.into_iter().enumerate() {
        let assigned = network.get_edge(first + k).flow as i64;
        if assigned == 0 {
            continue;
        }
        if !(d * assigned as f64).is_finite() {
            return Err(ExtensionError::new("assignment total cost overflow"));
        }
        result.push(Allocation {
            demand: Some(rev[&demands[j].0]),
            site: Some(rev[&sites[i].0]),
            assigned,
            unmet: 0,
            unit: d,
            ..Default::default()
        });
    }
    for (j, &(u, q)) in demands.iter().enumerate() {
        let unmet = q - network.get_edge(sites.len() + j).flow as i64;
        if unmet > 0 {
            result.push(Allocation {
                demand: Some(rev[&u]),
                site: None,
                assigned: 0,
                unmet,
                unit: 0.,
                ..Default::default()
            });
        }
    }
    Ok((flow, cost, result))
}
fn read_pairs(bind: &BindInfo, col: u64, ids: &Forward) -> Result<Quantities, ExtensionError> {
    let v = distance::arg(bind, col + 1)?;
    let n = unsafe { duckdb_get_list_size(v.as_raw()) } as usize;
    let mut amounts = Vec::with_capacity(n);
    for i in 0..n {
        amounts.push(list_child(&v, i)?.as_i64())
    }
    Ok((indexes(bind, col, ids)?, amounts))
}
#[path = "outage.rs"]
pub(in super::super) mod outage;
pub(in super::super) fn table(
    bounded: bool,
    mode: Mode,
) -> Result<TableFunctionBuilder, ExtensionError> {
    let planning = mode != Mode::Fixed;
    let name = if mode == Mode::Diverse {
        if bounded {
            "petgraph_capacitated_p_median_within_diverse"
        } else {
            "petgraph_capacitated_p_median_diverse"
        }
    } else if mode == Mode::RobustDiverse {
        if bounded {
            "petgraph_robust_p_median_within_diverse"
        } else {
            "petgraph_robust_p_median_diverse"
        }
    } else if mode == Mode::Multi {
        if bounded {
            "petgraph_capacitated_p_median_within_multistart"
        } else {
            "petgraph_capacitated_p_median_multistart"
        }
    } else if mode == Mode::RobustMulti {
        if bounded {
            "petgraph_robust_p_median_within_multistart"
        } else {
            "petgraph_robust_p_median_multistart"
        }
    } else if mode == Mode::Pair {
        if bounded {
            "petgraph_capacitated_p_median_within_2swap"
        } else {
            "petgraph_capacitated_p_median_2swap"
        }
    } else if mode == Mode::RobustPair {
        if bounded {
            "petgraph_robust_p_median_within_2swap"
        } else {
            "petgraph_robust_p_median_2swap"
        }
    } else if mode == Mode::RobustLocal {
        if bounded {
            "petgraph_robust_p_median_within"
        } else {
            "petgraph_robust_p_median"
        }
    } else if mode == Mode::Local {
        if bounded {
            "petgraph_capacitated_p_median_within"
        } else {
            "petgraph_capacitated_p_median"
        }
    } else if mode == Mode::Robust {
        if bounded {
            "petgraph_robust_p_median_within_exact"
        } else {
            "petgraph_robust_p_median_exact"
        }
    } else if planning {
        if bounded {
            "petgraph_capacitated_p_median_within_exact"
        } else {
            "petgraph_capacitated_p_median_exact"
        }
    } else if bounded {
        "petgraph_min_cost_assignment_within"
    } else {
        "petgraph_min_cost_assignment"
    };
    let mut f = TableFunctionBuilder::new(name).param(TypeId::Varchar);
    for _ in 0..2 {
        f = f
            .param_logical(LogicalType::list(TypeId::Integer))
            .param_logical(LogicalType::list(TypeId::BigInt));
    }
    if planning {
        f = f
            .param(TypeId::Integer)
            .param_logical(LogicalType::list(TypeId::Integer))
            .param_logical(LogicalType::list(TypeId::BigInt));
    }
    if bounded {
        f = f.param(TypeId::Double)
    }
    f.with_state::<std::vec::IntoIter<Allocation>, _>(move |bind| {
        for (name, t) in columns(TypeId::Integer, mode) {
            bind.add_result_column(name, t);
        }
        let g = input(bind)?;
        let ids = g.route_ids()?;
        let pairs = |col| read_pairs(bind, col, ids);
        let radius = if bounded {
            Some(distance::arg(bind, if planning { 8 } else { 5 })?.as_f64())
        } else {
            None
        };
        let plan = if planning {
            Some((pairs(3)?, distance::arg(bind, 5)?.as_i32(), mode))
        } else {
            None
        };
        Ok(g.assign(
            pairs(1)?,
            pairs(if planning { 6 } else { 3 })?,
            radius,
            plan,
        )?
        .into_iter())
    })
    .scan(move |rows, chunk| {
        unsafe {
            let raw = chunk.as_raw();
            let n = rows.len().min(duckdb_vector_size() as usize);
            let cols: Vec<_> = (0..mode.width() as u64)
                .map(|j| duckdb_data_chunk_get_vector(raw, j))
                .collect();
            for (i, row) in rows.take(n).enumerate() {
                row.write(&cols, i, |v, i, id| {
                    *duckdb_vector_get_data(v).cast::<i32>().add(i) = id
                });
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
    fn exact_scale_handles_subnormals_and_adjacent_costs() {
        let tiny = f64::from_bits(1);
        assert_eq!(parts(tiny), (1, -1074));
        assert_eq!(scale(tiny, -1074, 10).unwrap(), 1);
        assert_eq!(scale(0., i32::MAX, 1).unwrap(), 0);
        let next = f64::from_bits(1f64.to_bits() + 1);
        let e = parts(next).1;
        assert_eq!(
            scale(next, e, i128::MAX).unwrap() - scale(1., e, i128::MAX).unwrap(),
            1
        );
        assert!(scale(1., -1074, i128::MAX).is_err());
        assert!(scale(0.75, -2, 2).is_err());
    }
}
