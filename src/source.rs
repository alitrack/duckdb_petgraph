use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Task {
    Personal,
    Distance,
    Jaccard,
    Adamic,
}

pub(super) fn distances<T: petgraph::EdgeType>(
    g: &petgraph::Graph<(), f64, T>,
    start: NodeIndex,
    rev: &Reverse,
) -> Result<Vec<(i32, f64)>, String> {
    let distances = algo::dijkstra(g, start, None, |edge| *edge.weight());
    if distances.values().any(|d| !d.is_finite()) {
        return Err("path cost overflow".into());
    }
    let mut rows: Vec<_> = rev
        .0
        .iter()
        .enumerate()
        .map(|(i, id)| {
            (
                *id,
                distances
                    .get(&NodeIndex::new(i))
                    .copied()
                    .unwrap_or(f64::INFINITY),
            )
        })
        .collect();
    rows.sort_unstable_by_key(|r| r.0);
    Ok(rows)
}

impl Task {
    pub(super) fn value_name(self) -> &'static str {
        match self {
            Self::Distance => "distance",
            _ => "score",
        }
    }
    pub(super) fn calculate(
        self,
        g: &DiGraph<(), f64>,
        ids: &Forward,
        rev: &Reverse,
        source: i32,
        params: Option<(f64, i32)>,
    ) -> Result<Vec<(i32, f64)>, String> {
        if g.node_count() == 0 {
            return Ok(Vec::new());
        }
        let start = *ids
            .get(&source)
            .ok_or_else(|| format!("node '{source}' not in graph"))?;
        match self {
            Self::Jaccard | Self::Adamic => Ok(predict(g, rev, start, self)),
            Self::Distance => distances(g, start, rev),
            Self::Personal => {
                let (alpha, steps) = params.ok_or("missing ranking parameters")?;
                Ok(pagerank::compute(g, rev, alpha, steps, Some(start))?)
            }
        }
    }
}

pub(super) fn table(
    name: &'static str,
    task: Task,
) -> Result<TableFunctionBuilder, ExtensionError> {
    let mut builder = TableFunctionBuilder::new(name)
        .param(TypeId::Varchar)
        .param(TypeId::Integer);
    if task == Task::Personal {
        builder = builder.param(TypeId::Double).param(TypeId::Integer);
    }
    builder
        .with_state::<PrState, _>(move |bind| {
            let arg = |i| {
                let v = unsafe { bind.get_parameter_value(i) };
                if v.is_null() || unsafe { duckdb_is_null_value(v.as_raw()) } {
                    return Err(ExtensionError::new("NULL graph parameter"));
                }
                Ok(v)
            };
            let graph = arg(0)?.as_str_or("");

            let source = arg(1)?.as_i32();
            let params = if task == Task::Personal {
                Some((arg(2)?.as_f64(), arg(3)?.as_i32()))
            } else {
                None
            };
            let undirected =
                if matches!(task, Task::Jaccard | Task::Adamic) && graph.starts_with('@') {
                    let reg = GRAPH_REGISTRY
                        .read()
                        .map_err(|e| ExtensionError::new(e.to_string()))?;
                    match reg.get(&graph[1..]).map(StoredGraph::integer).transpose()? {
                        Some(CachedGraph::Undirected {
                            graph,
                            id_to_ni,
                            ni_to_id,
                            ..
                        }) => Some((graph.clone(), id_to_ni.clone(), ni_to_id.clone())),
                        _ => None,
                    }
                } else {
                    None
                };
            let data = if let Some((g, ids, rev)) = undirected {
                let start = *ids
                    .get(&source)
                    .ok_or_else(|| ExtensionError::new(format!("node '{source}' not in graph")))?;
                predict(&g, &rev, start, task)
            } else {
                let (g, ids, rev) = resolve_directed(&graph, task == Task::Distance)
                    .map_err(|e| ExtensionError::new(e.to_string()))?;
                task.calculate(&g, &ids, &rev, source, params)
                    .map_err(ExtensionError::new)?
            };
            bind.add_result_column("node", TypeId::Integer);
            bind.add_result_column(task.value_name(), TypeId::Double);
            Ok(PrState { data, offset: 0 })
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
            let scores: Vec<f64> = slice.iter().map(|r| r.1).collect();
            unsafe { write_i32_col(raw, 0, &nodes, n) };
            unsafe { write_f64_col(raw, 1, &scores, n) };
            state.offset += n;
            unsafe { duckdb_data_chunk_set_size(raw, n as idx_t) };
            Ok(())
        })
        .build()
}

// Only visit two-hop candidates. In either orientation, parallel edges
// identify one neighbor and self-loops never contribute to a degree.
fn predict<T: petgraph::EdgeType>(
    g: &petgraph::Graph<(), f64, T>,
    rev: &Reverse,
    start: NodeIndex,
    task: Task,
) -> Vec<(i32, f64)> {
    let neighbors = |u| {
        g.neighbors_undirected(u)
            .filter(|&v| v != u)
            .collect::<HashSet<_>>()
    };
    let direct = neighbors(start);
    let mut centers: Vec<_> = direct.iter().copied().collect();
    centers.sort_unstable_by_key(|n| rev[n]);
    let mut candidates = HashMap::new();
    for center in centers {
        let around = neighbors(center);
        if around.len() < 2 {
            continue;
        }
        let add = if task == Task::Adamic {
            1.0 / (around.len() as f64).ln()
        } else {
            1.0
        };
        for other in around {
            if other != start && !direct.contains(&other) {
                *candidates.entry(other).or_insert(0.0) += add;
            }
        }
    }
    let mut result: Vec<_> = candidates
        .into_iter()
        .map(|(node, common)| {
            let score = if task == Task::Jaccard {
                common / ((direct.len() + neighbors(node).len()) as f64 - common)
            } else {
                common
            };
            (rev[&node], score)
        })
        .collect();
    result.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    result
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personalized_dangling_mass_returns_to_seed() {
        let (g, ids, rev) = build_digraph(&[(7, -4, 3.0)]);
        let rows = Task::Personal
            .calculate(&g, &ids, &rev, 7, Some((0.8, 2)))
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, 7);
        assert!((rows[0].1 - 0.84).abs() < 1e-14);
        assert!((rows[1].1 - 0.16).abs() < 1e-14);
    }

    #[test]
    fn projection_deduplicates_parallel_edges_and_ignores_loops() {
        let (g, ids, rev) =
            build_digraph(&[(1, 2, 1.), (2, 1, 2.), (2, 2, 3.), (3, 2, 4.), (3, 2, 5.)]);
        assert_eq!(predict(&g, &rev, ids[&1], Task::Jaccard), vec![(3, 1.)]);
        assert_eq!(
            predict(&g, &rev, ids[&1], Task::Adamic),
            vec![(3, 1. / 2f64.ln())]
        );
    }
}
