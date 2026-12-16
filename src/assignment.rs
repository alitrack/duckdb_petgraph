//! Capacitated transportation on forward shortest-path costs.
use super::*;
use ac_library::MinCostFlowGraph;
use libduckdb_sys::duckdb_vector;

pub(in super::super) fn columns(id: TypeId) -> [(&'static str, TypeId); 6] {
    use TypeId::{BigInt, Double};
    [
        ("demand", id),
        ("site", id),
        ("assigned", BigInt),
        ("unmet", BigInt),
        ("unit_cost", Double),
        ("total_cost", Double),
    ]
}
pub(in super::super) struct Allocation {
    demand: i32,
    site: Option<i32>,
    assigned: i64,
    unmet: i64,
    unit: f64,
}
impl Allocation {
    pub(in super::super) unsafe fn write(
        &self,
        v: &[duckdb_vector; 6],
        i: usize,
        id: impl Fn(duckdb_vector, usize, i32),
    ) {
        id(v[0], i, self.demand);
        *duckdb_vector_get_data(v[2]).cast::<i64>().add(i) = self.assigned;
        *duckdb_vector_get_data(v[3]).cast::<i64>().add(i) = self.unmet;
        for j in [1, 4, 5] {
            duckdb_vector_ensure_validity_writable(v[j]);
            duckdb_validity_set_row_validity(
                duckdb_vector_get_validity(v[j]),
                i as _,
                self.site.is_some(),
            );
        }
        if let Some(s) = self.site {
            id(v[1], i, s);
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
fn positive(input: Quantities, rev: &Reverse) -> Result<Vec<(NodeIndex, i64)>, ExtensionError> {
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
    pairs.retain(|&(_, q)| q > 0);
    Ok(pairs)
}
impl CachedGraph {
    pub(in super::super) fn assign(
        &self,
        sites: Quantities,
        demands: Quantities,
        radius: Option<f64>,
    ) -> Result<Vec<Allocation>, ExtensionError> {
        dispatch!(self, solve, sites, demands, radius)
    }
}
fn solve<T: petgraph::EdgeType>(
    g: &petgraph::Graph<(), f64, T>,
    rev: Arc<Reverse>,
    sites: Quantities,
    demands: Quantities,
    radius: Option<f64>,
) -> Result<Vec<Allocation>, ExtensionError> {
    if radius.is_some_and(|x| !x.is_finite() || x < 0.) {
        return Err(ExtensionError::new("expected finite nonnegative radius"));
    }
    let sites = positive(sites, &rev)?;
    let demands = positive(demands, &rev)?;
    if demands.is_empty() {
        return Ok(vec![]);
    }
    if sites.is_empty() {
        return Ok(demands
            .iter()
            .map(|&(u, q)| Allocation {
                demand: rev[&u],
                site: None,
                assigned: 0,
                unmet: q,
                unit: 0.,
            })
            .collect());
    }
    if sites.len() > 1_000_000 / demands.len() {
        return Err(ExtensionError::new(
            "assignment exceeds 1000000 active site-demand pairs",
        ));
    }
    let mut arcs = Vec::new();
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
            arcs.push((i, j, d));
        }
    }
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
    network.flow(source, sink, limit);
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
            demand: rev[&demands[j].0],
            site: Some(rev[&sites[i].0]),
            assigned,
            unmet: 0,
            unit: d,
        });
    }
    for (j, &(u, q)) in demands.iter().enumerate() {
        let unmet = q - network.get_edge(sites.len() + j).flow as i64;
        if unmet > 0 {
            result.push(Allocation {
                demand: rev[&u],
                site: None,
                assigned: 0,
                unmet,
                unit: 0.,
            });
        }
    }
    Ok(result)
}
pub(in super::super) fn table(bounded: bool) -> Result<TableFunctionBuilder, ExtensionError> {
    let name = if bounded {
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
    if bounded {
        f = f.param(TypeId::Double)
    }
    f.with_state::<std::vec::IntoIter<Allocation>, _>(move |bind| {
        for (name, t) in columns(TypeId::Integer) {
            bind.add_result_column(name, t);
        }
        let g = input(bind)?;
        let ids = g.route_ids()?;
        let pairs = |col| -> Result<Quantities, ExtensionError> {
            let v = distance::arg(bind, col + 1)?;
            let n = unsafe { duckdb_get_list_size(v.as_raw()) } as usize;
            let mut amounts = Vec::with_capacity(n);
            for i in 0..n {
                amounts.push(list_child(&v, i)?.as_i64())
            }
            Ok((indexes(bind, col, ids)?, amounts))
        };
        let radius = if bounded {
            Some(distance::arg(bind, 5)?.as_f64())
        } else {
            None
        };
        Ok(g.assign(pairs(1)?, pairs(3)?, radius)?.into_iter())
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
