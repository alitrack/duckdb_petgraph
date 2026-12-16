//! Independent loss of service capacity. Transit paths remain open.
use super::*;
use std::collections::HashMap;

pub(in super::super::super) fn columns(id: TypeId) -> [(&'static str, TypeId); 15] {
    use TypeId::{BigInt, Double};
    [
        ("site", id),
        ("baseline_load", BigInt),
        ("baseline_served", BigInt),
        ("baseline_unmet", BigInt),
        ("served", BigInt),
        ("unmet", BigInt),
        ("added_unmet", BigInt),
        ("lost", BigInt),
        ("gained", BigInt),
        ("reassigned", BigInt),
        ("unreachable_unmet", BigInt),
        ("capacity_unmet", BigInt),
        ("baseline_cost", Double),
        ("total_cost", Double),
        ("cost_delta", Double),
    ]
}
pub(in super::super::super) struct Impact {
    site: i32,
    units: [i64; 11],
    costs: [f64; 3],
}
impl Impact {
    pub(in super::super::super) unsafe fn write(
        &self,
        cols: &[duckdb_vector; 15],
        i: usize,
        id: impl FnOnce(duckdb_vector, usize, i32),
    ) {
        id(cols[0], i, self.site);
        for (j, &x) in self.units.iter().enumerate() {
            *duckdb_vector_get_data(cols[j + 1]).cast::<i64>().add(i) = x;
        }
        for (j, &x) in self.costs.iter().enumerate() {
            *duckdb_vector_get_data(cols[j + 12]).cast::<f64>().add(i) = x;
        }
    }
}
// Convert only after subtracting the two exact, identically scaled objectives.
fn amount(value: i128, exp: i32) -> Result<f64, ExtensionError> {
    if value == 0 {
        return Ok(0.);
    }
    let factor = if exp < -1022 {
        f64::from_bits(1u64 << (exp + 1074))
    } else {
        f64::from_bits(((exp + 1023) as u64) << 52)
    };
    let x = value as f64 * factor;
    if !x.is_finite() {
        return Err(ExtensionError::new("outage cost overflow"));
    }
    Ok(x)
}
#[derive(Default)]
struct Plan {
    served: i64,
    cost: i128,
    unreachable: i64,
    by_demand: HashMap<i32, i64>,
    load: HashMap<i32, i64>,
    shipments: HashMap<(i32, i32), i64>,
}
impl Plan {
    fn compare(
        &self,
        site: i32,
        after: &Self,
        total: i64,
        exp: i32,
    ) -> Result<Impact, ExtensionError> {
        let retained: i64 = self
            .by_demand
            .iter()
            .map(|(d, &qty)| qty.min(*after.by_demand.get(d).unwrap_or(&0)))
            .sum();
        let unchanged: i64 = self
            .shipments
            .iter()
            .map(|(edge, &qty)| qty.min(*after.shipments.get(edge).unwrap_or(&0)))
            .sum();
        let unmet = total - after.served;
        Ok(Impact {
            site,
            units: [
                *self.load.get(&site).unwrap_or(&0),
                self.served,
                total - self.served,
                after.served,
                unmet,
                self.served - after.served,
                self.served - retained,
                after.served - retained,
                retained - unchanged,
                after.unreachable,
                unmet - after.unreachable,
            ],
            costs: [
                amount(self.cost, exp)?,
                amount(after.cost, exp)?,
                amount(after.cost - self.cost, exp)?,
            ],
        })
    }
}
impl CachedGraph {
    pub(in super::super::super) fn outages(
        &self,
        sites: Quantities,
        demands: Quantities,
        radius: Option<f64>,
    ) -> Result<Vec<Impact>, ExtensionError> {
        dispatch!(self, outages, sites, demands, radius)
    }
}
fn outages<T: petgraph::EdgeType>(
    g: &petgraph::Graph<(), f64, T>,
    rev: Arc<Reverse>,
    sites: Quantities,
    demands: Quantities,
    radius: Option<f64>,
) -> Result<Vec<Impact>, ExtensionError> {
    if radius.is_some_and(|x| !x.is_finite() || x < 0.) {
        return Err(ExtensionError::new("expected finite nonnegative radius"));
    }
    let all = validated(sites, &rev)?;
    let mut demands = validated(demands, &rev)?;
    demands.retain(|&(_, q)| q > 0);
    let total = demands
        .iter()
        .try_fold(0i64, |sum, (_, q)| sum.checked_add(*q))
        .ok_or_else(|| ExtensionError::new("total demand exceeds BIGINT"))?;
    let sites: Vec<_> = all.iter().copied().filter(|&(_, q)| q > 0).collect();
    let n = sites.len() as u128;
    let d = demands.len() as u128;
    if n * d > 1_000_000 {
        return Err(ExtensionError::new(
            "outage exceeds 1000000 active site-demand pairs",
        ));
    }
    // Baseline n*d plus n scenarios of (n-1)*d. Idle scenarios reuse the baseline.
    if n * n * d > 10_000_000 {
        return Err(ExtensionError::new(
            "outage exceeds 10000000 pair evaluations",
        ));
    }
    let (arcs, exp) = if total == 0 {
        (vec![], 0)
    } else {
        routes(g, &sites, &demands, radius)?
    };
    let evaluate = |disabled: Option<i32>| -> Result<Plan, ExtensionError> {
        if total == 0 {
            return Ok(Plan::default());
        }
        let mut active = Vec::new();
        let mut edges = Vec::new();
        let mut reached = vec![false; demands.len()];
        for (i, &site) in sites.iter().enumerate() {
            if Some(rev[&site.0]) == disabled {
                continue;
            }
            for &(j, distance) in &arcs[i] {
                reached[j] = true;
                edges.push((active.len(), j, distance));
            }
            active.push(site);
        }
        let (flow, cost, rows) = transport(&rev, &active, &demands, edges, exp)?;
        let unreachable = demands
            .iter()
            .zip(reached)
            .filter_map(|(&(_, q), hit)| (!hit).then_some(q))
            .sum();
        let mut plan = Plan {
            served: flow as i64,
            cost,
            unreachable,
            ..Default::default()
        };
        for row in rows {
            if let (Some(site), Some(demand)) = (row.site, row.demand) {
                *plan.load.entry(site).or_default() += row.assigned;
                *plan.by_demand.entry(demand).or_default() += row.assigned;
                plan.shipments.insert((site, demand), row.assigned);
            }
        }
        Ok(plan)
    };
    let base = evaluate(None)?;
    let mut result = Vec::with_capacity(all.len());
    for (u, _) in all {
        let id = rev[&u];
        if !base.load.contains_key(&id) {
            // An unused site may be the only route to a demand only when it has no
            // capacity. A positive-capacity idle site could otherwise serve that deficit.
            let unmet = total - base.served;
            let cost = amount(base.cost, exp)?;
            result.push(Impact {
                site: id,
                units: [
                    0,
                    base.served,
                    unmet,
                    base.served,
                    unmet,
                    0,
                    0,
                    0,
                    0,
                    base.unreachable,
                    unmet - base.unreachable,
                ],
                costs: [cost, cost, 0.],
            });
        } else {
            result.push(base.compare(id, &evaluate(Some(id))?, total, exp)?);
        }
    }
    Ok(result)
}
pub(in super::super::super) fn table(
    bounded: bool,
) -> Result<TableFunctionBuilder, ExtensionError> {
    let mut f = TableFunctionBuilder::new(if bounded {
        "petgraph_capacitated_failure_impact_within"
    } else {
        "petgraph_capacitated_failure_impact"
    })
    .param(TypeId::Varchar);
    for _ in 0..2 {
        f = f
            .param_logical(LogicalType::list(TypeId::Integer))
            .param_logical(LogicalType::list(TypeId::BigInt));
    }
    if bounded {
        f = f.param(TypeId::Double)
    }
    f.with_state::<std::vec::IntoIter<Impact>, _>(move |bind| {
        for (name, t) in columns(TypeId::Integer) {
            bind.add_result_column(name, t);
        }
        let g = input(bind)?;
        let ids = g.route_ids()?;
        let radius = if bounded {
            Some(distance::arg(bind, 5)?.as_f64())
        } else {
            None
        };
        Ok(
            g.outages(read_pairs(bind, 1, ids)?, read_pairs(bind, 3, ids)?, radius)?
                .into_iter(),
        )
    })
    .scan(|rows, chunk| {
        unsafe {
            let raw = chunk.as_raw();
            let n = rows.len().min(duckdb_vector_size() as usize);
            let cols = std::array::from_fn(|j| duckdb_data_chunk_get_vector(raw, j as _));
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
