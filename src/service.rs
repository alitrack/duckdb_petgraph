//! Service outages disable origins only. All nodes remain traversable.
use super::*;
use libduckdb_sys::duckdb_vector;
use std::collections::BTreeMap;

pub(in super::super) fn columns(impact: bool, id: TypeId) -> Vec<(&'static str, TypeId)> {
    use TypeId::{BigInt, Double};
    if impact {
        vec![
            ("source", id),
            ("assigned_count", BigInt),
            ("lost_count", BigInt),
            ("reassigned_count", BigInt),
            ("longer_count", BigInt),
            ("total_extra_distance", Double),
        ]
    } else {
        vec![
            ("node", id),
            ("nearest_source", id),
            ("nearest_distance", Double),
            ("backup_source", id),
            ("backup_distance", Double),
            ("coverage_count", BigInt),
            ("failure_penalty", Double),
        ]
    }
}
type Choice = (u64, i32);
#[derive(Default, Clone)]
struct Coverage {
    node: i32,
    count: i64,
    first: Option<Choice>,
    second: Option<Choice>,
}
impl Coverage {
    fn add(&mut self, id: i32, d: f64) {
        self.count += 1;
        let x = (d.to_bits(), id);
        if self.first.is_none_or(|v| x < v) {
            self.second = self.first.replace(x);
        } else if self.second.is_none_or(|v| x < v) {
            self.second = Some(x);
        }
    }
}
#[derive(Default)]
struct Impact {
    assigned: i64,
    lost: i64,
    longer: i64,
    extra: f64,
}
enum Data {
    Nodes(std::vec::IntoIter<Coverage>),
    Sources(std::collections::btree_map::IntoIter<i32, Impact>),
}
pub(in super::super) struct Report(Data);
impl Report {
    pub(in super::super) fn len(&self) -> usize {
        match &self.0 {
            Data::Nodes(v) => v.len(),
            Data::Sources(v) => v.len(),
        }
    }
    // Table and LIST writers share the schema. The caller pins the dictionary
    // and provides child vectors after reserve, with room for offset + n rows.
    pub(in super::super) unsafe fn write(
        &mut self,
        cols: &[duckdb_vector],
        offset: usize,
        n: usize,
        id: impl Fn(duckdb_vector, usize, i32),
    ) {
        let number = |col: usize, i: usize, x: i64| {
            *duckdb_vector_get_data(cols[col]).cast::<i64>().add(i) = x
        };
        let cost = |col: usize, i: usize, x: f64| {
            *duckdb_vector_get_data(cols[col]).cast::<f64>().add(i) = x
        };
        match &mut self.0 {
            Data::Sources(rows) => {
                for (j, (s, r)) in rows.take(n).enumerate() {
                    let i = offset + j;
                    id(cols[0], i, s);
                    number(1, i, r.assigned);
                    number(2, i, r.lost);
                    number(3, i, r.assigned - r.lost);
                    number(4, i, r.longer);
                    cost(5, i, r.extra);
                }
            }
            Data::Nodes(rows) => {
                for c in [1, 2, 3, 4, 6] {
                    duckdb_vector_ensure_validity_writable(cols[c]);
                }
                for (j, r) in rows.take(n).enumerate() {
                    let i = offset + j;
                    id(cols[0], i, r.node);
                    number(5, i, r.count);
                    for (col, choice) in [(1, r.first), (3, r.second)] {
                        for c in [col, col + 1] {
                            duckdb_validity_set_row_validity(
                                duckdb_vector_get_validity(cols[c]),
                                i as _,
                                choice.is_some(),
                            );
                        }
                        if let Some((bits, s)) = choice {
                            id(cols[col], i, s);
                            cost(col + 1, i, f64::from_bits(bits));
                        }
                    }
                    duckdb_validity_set_row_validity(
                        duckdb_vector_get_validity(cols[6]),
                        i as _,
                        r.second.is_some(),
                    );
                    if let (Some((a, _)), Some((b, _))) = (r.first, r.second) {
                        cost(6, i, f64::from_bits(b) - f64::from_bits(a));
                    }
                }
            }
        }
    }
}
fn coverage<T: petgraph::EdgeType>(
    g: &petgraph::Graph<(), f64, T>,
    rev: Arc<Reverse>,
    starts: Vec<NodeIndex>,
    radius: f64,
) -> Result<Report, ExtensionError> {
    let mut rows: Vec<_> = rev
        .0
        .iter()
        .map(|&node| Coverage {
            node,
            ..Default::default()
        })
        .collect();
    let mut reached = Vec::new();
    // One bounded search per distinct source. Discard distances before the next.
    for start in starts {
        search(
            g,
            start,
            HashSet::new(),
            Some((radius, &mut reached)),
            false,
        )?;
        for (u, d) in reached.drain(..) {
            rows[u.index()].add(rev[&start], d);
        }
    }
    Ok(Report(Data::Nodes(rows.into_iter())))
}
impl CachedGraph {
    pub(in super::super) fn service(
        &self,
        mut starts: Vec<NodeIndex>,
        radius: f64,
        impact: bool,
    ) -> Result<Report, ExtensionError> {
        if starts.is_empty() {
            return Err(ExtensionError::new("expected nonempty sources"));
        }
        if !radius.is_finite() || radius < 0. {
            return Err(ExtensionError::new("expected finite nonnegative radius"));
        }
        starts.sort_unstable();
        starts.dedup();
        if !impact {
            return dispatch!(self, coverage, starts, radius);
        }
        let rev = match self {
            Self::Csr { .. } => return Err(ExtensionError::new(CSR_UNSUPPORTED)),
            Self::Directed { ni_to_id, .. } | Self::Undirected { ni_to_id, .. } => ni_to_id,
        };
        let mut out: BTreeMap<_, _> = starts.iter().map(|s| (rev[s], Impact::default())).collect();
        // The ranked iterator emits adjacent, consecutive ranks for each node.
        let mut rows = self.ranked(starts, 2, Some(radius))?.peekable();
        while let Some((node, _, owner, d)) = rows.next() {
            let row = out
                .get_mut(&owner)
                .ok_or_else(|| ExtensionError::new("unknown service source"))?;
            row.assigned += 1;
            if let Some((_, _, _, backup)) = rows.next_if(|next| next.0 == node) {
                row.longer += i64::from(backup > d);
                row.extra += backup - d;
                if !row.extra.is_finite() {
                    return Err(ExtensionError::new("total extra distance overflow"));
                }
            } else {
                row.lost += 1;
            }
        }
        Ok(Report(Data::Sources(out.into_iter())))
    }
}
pub(in super::super) fn table(impact: bool) -> Result<TableFunctionBuilder, ExtensionError> {
    let name = if impact {
        "petgraph_service_failure_impact"
    } else {
        "petgraph_service_coverage"
    };
    TableFunctionBuilder::new(name)
        .param(TypeId::Varchar)
        .param_logical(LogicalType::list(TypeId::Integer))
        .param(TypeId::Double)
        .with_state::<Report, _>(move |bind| {
            for (name, t) in columns(impact, TypeId::Integer) {
                bind.add_result_column(name, t);
            }
            let g = input(bind)?;
            let seeds = indexes(bind, 1, g.route_ids()?)?;
            g.service(seeds, distance::arg(bind, 2)?.as_f64(), impact)
        })
        .scan(move |rows, chunk| {
            let raw = chunk.as_raw();
            unsafe {
                let n = rows.len().min(duckdb_vector_size() as usize);
                if n > 0 {
                    let cols: Vec<_> = (0..columns(impact, TypeId::Integer).len())
                        .map(|i| duckdb_data_chunk_get_vector(raw, i as _))
                        .collect();
                    rows.write(&cols, 0, n, |v, i, x| {
                        *duckdb_vector_get_data(v).cast::<i32>().add(i) = x
                    });
                }
                duckdb_data_chunk_set_size(raw, n as _);
            }
            Ok(())
        })
        .build()
}
