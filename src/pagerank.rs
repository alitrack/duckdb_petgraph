use super::{DiGraph, HashMap, NodeIndex};

pub(super) fn scores(
    g: &DiGraph<(), f64>,
    ids: &HashMap<NodeIndex, i32>,
    alpha: f64,
    iterations: i32,
) -> Result<Vec<(i32, f64)>, &'static str> {
    compute(g, ids, alpha, iterations, None)
}

pub(super) fn compute(
    g: &DiGraph<(), f64>,
    ids: &HashMap<NodeIndex, i32>,
    alpha: f64,
    iterations: i32,
    seed: Option<NodeIndex>,
) -> Result<Vec<(i32, f64)>, &'static str> {
    if !(0.0..=1.0).contains(&alpha) || iterations < 1 {
        return Err("expected alpha in [0,1] and positive iterations");
    }
    let n = g.node_count();
    if n == 0 {
        return Ok(Vec::new());
    }
    let mut out = vec![0.0; n];
    for edge in g.raw_edges() {
        let w = edge.weight;
        let total = &mut out[edge.source().index()];
        *total += w;
        if w < 0.0 || !total.is_finite() {
            return Err("PageRank requires finite nonnegative weights and finite outgoing sums");
        }
    }
    let mut rank = vec![1.0 / n as f64; n];
    if let Some(s) = seed {
        rank.fill(0.0);
        rank[s.index()] = 1.0;
    }
    let mut next = vec![0.0; n];
    for _ in 0..iterations {
        let dangling: f64 = rank
            .iter()
            .zip(&out)
            .filter(|(_, w)| **w == 0.0)
            .map(|(r, _)| *r)
            .sum();
        let restart = (1.0 - alpha) + alpha * dangling;
        if let Some(s) = seed {
            next.fill(0.0);
            next[s.index()] = restart;
        } else {
            next.fill(restart / n as f64);
        }
        for edge in g.raw_edges() {
            if edge.weight > 0.0 {
                let src = edge.source().index();
                next[edge.target().index()] += alpha * rank[src] * (edge.weight / out[src]);
            }
        }
        std::mem::swap(&mut next, &mut rank);
    }
    let mut result: Vec<_> = rank
        .into_iter()
        .enumerate()
        .map(|(i, r)| (ids[&NodeIndex::new(i)], r))
        .collect();
    result.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    Ok(result)
}
