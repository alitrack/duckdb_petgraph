use super::*;
type Reverse = HashMap<NodeIndex, i32>;
pub(super) fn connected_components(
    g: &UnGraph<(), f64>,
    ni_to_id: &Reverse,
) -> Result<Vec<(i32, i32)>, ExtensionError> {
    let mut data = Vec::new();
    let mut visited = vec![false; g.node_count()];
    let mut comp_id = 0;
    for start in g.node_indices() {
        if visited[start.index()] {
            continue;
        }
        let mut dfs = Dfs::new(g, start);
        while let Some(n) = dfs.next(g) {
            if !visited[n.index()] {
                visited[n.index()] = true;
                data.push((ni_to_id.get(&n).copied().unwrap_or(-1), comp_id));
            }
        }
        comp_id += 1;
    }
    Ok(data)
}
pub(super) fn mst(
    g: &UnGraph<(), f64>,
    ni_to_id: &Reverse,
) -> Result<Vec<(i32, i32, f64)>, ExtensionError> {
    if g.raw_edges().iter().any(|e| !e.weight.is_finite()) {
        return Err(ExtensionError::new("MST requires finite weights"));
    }
    let data: Vec<(i32, i32, f64)> = algo::min_spanning_tree(g)
        .filter_map(|el| match el {
            Element::Edge {
                source,
                target,
                weight,
            } => {
                let s = NodeIndex::new(source);
                let t = NodeIndex::new(target);
                Some((
                    ni_to_id.get(&s).copied().unwrap_or(-1),
                    ni_to_id.get(&t).copied().unwrap_or(-1),
                    weight,
                ))
            }
            Element::Node { .. } => None,
        })
        .collect();
    Ok(data)
}
pub(super) fn betweenness_centrality(
    g: &UnGraph<(), f64>,
    ni_to_id: &Reverse,
) -> Result<Vec<(i32, f64)>, ExtensionError> {
    // rustworkx-core's unnormalized Brandes betweenness (include_endpoints=false,
    // normalized=false, parallel_threshold=1024). It counts each undirected edge
    // contribution at 0.5, i.e. exactly half of the convention this function has
    // always returned, so the ×2 below keeps the SQL output bit-identical to the
    // old hand-rolled implementation while gaining rayon parallelism.
    let cb = rwc_betweenness(g, false, false, 1024);
    let mut data: Vec<(i32, f64)> = cb
        .iter()
        .enumerate()
        .map(|(i, &s)| {
            let ni = NodeIndex::new(i);
            (
                ni_to_id.get(&ni).copied().unwrap_or(i as i32),
                s.unwrap_or(0.0) * 2.0,
            )
        })
        .collect();
    data.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    Ok(data)
}
pub(super) fn closeness_centrality(
    g: &DiGraph<(), f64>,
    ni_to_id: &Reverse,
) -> Result<Vec<(i32, f64)>, ExtensionError> {
    let scores = super::closeness_centrality(g);
    let mut data: Vec<(i32, f64)> = scores
        .iter()
        .enumerate()
        .map(|(i, &s)| {
            let ni = NodeIndex::new(i);
            (ni_to_id.get(&ni).copied().unwrap_or(i as i32), s)
        })
        .collect();
    data.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    Ok(data)
}
pub(super) fn eigenvector_centrality(
    g: &DiGraph<(), f64>,
    ni_to_id: &Reverse,
    max_iter: i32,
    tolerance: f64,
) -> Result<Vec<(i32, f64)>, ExtensionError> {
    if max_iter <= 0 || !tolerance.is_finite() || tolerance <= 0.0 {
        return Err(ExtensionError::new(
            "expected positive iterations and finite positive tolerance",
        ));
    }
    let scores = super::eigenvector_centrality(g, max_iter as usize, tolerance);
    let mut data: Vec<(i32, f64)> = scores
        .iter()
        .enumerate()
        .map(|(i, &s)| {
            let ni = NodeIndex::new(i);
            (ni_to_id.get(&ni).copied().unwrap_or(i as i32), s)
        })
        .collect();
    data.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    Ok(data)
}
pub(super) fn triangles(
    g: &DiGraph<(), f64>,
    ni_to_id: &Reverse,
) -> Result<Vec<(i32, i32)>, ExtensionError> {
    let data = topology::triangles(g, ni_to_id)
        .into_iter()
        .map(|(id, count, _)| {
            i32::try_from(count)
                .map(|n| (id, n))
                .map_err(|_| ExtensionError::new("triangle count exceeds INTEGER"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(data)
}
pub(super) fn clustering(
    g: &DiGraph<(), f64>,
    ni_to_id: &Reverse,
) -> Result<Vec<(i32, f64)>, ExtensionError> {
    let data = topology::triangles(g, ni_to_id)
        .into_iter()
        .map(|(id, count, degree)| {
            let coeff = if degree < 2 {
                0.0
            } else {
                2.0 * count as f64 / (degree * (degree - 1)) as f64
            };
            (id, coeff)
        })
        .collect();
    Ok(data)
}
pub(super) fn toposort(
    g: &DiGraph<(), f64>,
    ni_to_id: &Reverse,
) -> Result<Vec<(i32, i32)>, ExtensionError> {
    let data = match algo::toposort(g, None) {
        Ok(order) => order
            .iter()
            .enumerate()
            .map(|(pos, n)| (pos as i32, ni_to_id.get(n).copied().unwrap_or(-1)))
            .collect(),
        Err(cycle) => {
            let node_id = ni_to_id.get(&cycle.node_id()).copied().unwrap_or(-1);
            return Err(ExtensionError::new(format!(
                "graph contains a cycle at node {node_id}"
            )));
        }
    };
    Ok(data)
}
pub(super) fn neighbors(
    g: &DiGraph<(), f64>,
    ni_to_id: &Reverse,
    id_to_ni: &HashMap<i32, NodeIndex>,
    node: i32,
) -> Result<Vec<(i32, f64)>, ExtensionError> {
    let ni = *id_to_ni
        .get(&node)
        .ok_or_else(|| ExtensionError::new(format!("node '{node}' not in graph")))?;
    let mut data: Vec<(i32, f64)> = g
        .edges(ni)
        .map(|e| {
            let target = g.edge_endpoints(e.id()).unwrap().1;
            (ni_to_id.get(&target).copied().unwrap_or(-1), *e.weight())
        })
        .collect();
    data.sort_by_key(|a| a.0);
    Ok(data)
}
