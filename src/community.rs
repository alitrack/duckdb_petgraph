use super::{DiGraph, HashMap, NodeIndex};

// Weighted undirected projection. Keep each original edge once, including parallel edges.
pub(super) fn communities(
    g: &DiGraph<(), f64>,
    rev: &HashMap<NodeIndex, i32>,
) -> Result<Vec<(i32, i32)>, &'static str> {
    let mut n = g.node_count();
    let mut members: Vec<_> = (0..n).collect();
    let mut edges = Vec::with_capacity(g.edge_count());
    let mut total = 0.0;
    for edge in g.raw_edges() {
        total += edge.weight;
        if edge.weight < 0.0 || !total.is_finite() {
            return Err("Louvain requires finite nonnegative weights and a finite total");
        }
        if edge.weight > 0.0 {
            edges.push((edge.source().index(), edge.target().index(), edge.weight));
        }
    }
    // Normalize once to avoid squaring large weights in modularity computations.
    for (_, _, w) in &mut edges {
        *w /= total;
    }
    while !edges.is_empty() {
        let (groups, count) = local_moves(n, &edges)?;
        if count == n {
            break;
        }
        for id in &mut members {
            *id = groups[*id];
        }
        for (a, b, _) in &mut edges {
            *a = groups[*a];
            *b = groups[*b];
        }
        n = count;
    }
    let mut rows: Vec<_> = members
        .into_iter()
        .enumerate()
        .map(|(i, c)| (rev[&NodeIndex::new(i)], c as i32))
        .collect();
    rows.sort_unstable_by_key(|&(node, c)| (c, node));
    Ok(rows)
}

fn local_moves(
    n: usize,
    edges: &[(usize, usize, f64)],
) -> Result<(Vec<usize>, usize), &'static str> {
    let mut adj = vec![Vec::new(); n];
    let mut degree = vec![0.; n];
    for &(a, b, w) in edges {
        degree[a] += w;
        degree[b] += w;
        // Loops contribute twice to degree, but never change internal status in a move.
        if a != b {
            adj[a].push((b, w));
            adj[b].push((a, w));
        }
    }
    let mut groups: Vec<_> = (0..n).collect();
    let mut totals = degree.clone();
    let mut weights = vec![0.; n];
    let mut touched = Vec::new();
    for _ in 0..100 {
        let mut moved = false;
        for i in 0..n {
            let old = groups[i];
            totals[old] -= degree[i];
            for &(j, w) in &adj[i] {
                let c = groups[j];
                if weights[c] == 0. {
                    touched.push(c);
                }
                weights[c] += w;
            }
            // Relative insertion gain for total edge weight one, including the option to stay.
            let gain = |c: usize| weights[c] - 0.5 * degree[i] * totals[c];
            let mut best = old;
            for &c in &touched {
                let (candidate, current) = (gain(c), gain(best));
                let tolerance = 32.0 * f64::EPSILON * candidate.abs().max(current.abs());
                if candidate - current > tolerance {
                    best = c;
                }
            }
            for c in touched.drain(..) {
                weights[c] = 0.;
            }
            groups[i] = best;
            totals[best] += degree[i];
            moved |= best != old;
        }
        if !moved {
            let mut ids = HashMap::new();
            for c in &mut groups {
                let next = ids.len();
                *c = *ids.entry(*c).or_insert(next);
            }
            return Ok((groups, ids.len()));
        }
    }
    Err("Louvain did not converge in 100 passes at one level")
}
