//! Linux experiment using the extension's shared adjacency layout.
#[path = "../src/packed.rs"]
mod packed;
use packed::{node, Edge, Packed};
#[cfg(test)]
use petgraph::visit::IntoEdgeReferences;
use petgraph::{
    graph::NodeIndex,
    visit::{EdgeRef, IntoEdges, NodeIndexable, Visitable},
    Directed, EdgeType, Graph, Undirected,
};
use rustworkx_core::{distancemap::DistanceMap, shortest_path::dijkstra};
use std::time::Instant;
fn validate(n: u32, edges: &[Edge]) -> Result<(), &'static str> {
    if edges.len() >= u32::MAX as usize {
        return Err("too many edges");
    }
    if edges
        .iter()
        .any(|&(u, v, w)| u >= n || v >= n || !w.is_finite() || w < 0.)
    {
        return Err("invalid edge");
    }
    Ok(())
}
impl Packed {
    fn build(n: u32, edges: &[Edge], undirected: bool) -> Result<Self, String> {
        validate(n, edges)?;
        let mut degrees = packed::Degrees::new(undirected);
        for &(u, v, _) in edges {
            degrees.count(u, v)?;
        }
        degrees.finish(n as usize, edges.iter().copied().map(Ok))
    }
}
struct Costs(Vec<f64>);
impl DistanceMap<NodeIndex, f64> for Costs {
    fn build(n: usize) -> Self {
        Self(vec![f64::NAN; n])
    }
    fn get_item(&self, i: NodeIndex) -> Option<&f64> {
        let d = &self.0[i.index()];
        (!d.is_nan()).then_some(d)
    }
    fn put_item(&mut self, i: NodeIndex, d: f64) {
        self.0[i.index()] = d;
    }
}
fn distances<G>(g: G, src: u32) -> Result<Vec<f64>, &'static str>
where
    G: IntoEdges<NodeId = NodeIndex, EdgeWeight = f64> + Visitable + NodeIndexable,
{
    if src as usize >= g.node_bound() {
        return Err("invalid source");
    }
    let Costs(mut costs) = dijkstra(
        g,
        node(src),
        None,
        |e| Ok::<_, &'static str>(*e.weight()),
        None,
    )?;
    for d in &mut costs {
        if d.is_nan() {
            *d = f64::INFINITY;
        } else if !d.is_finite() {
            return Err("path cost overflow");
        }
    }
    Ok(costs)
}
fn baseline<T: EdgeType>(n: u32, edges: &[Edge]) -> Graph<(), f64, T> {
    validate(n, edges).unwrap();
    let mut g = Graph::with_capacity(n as usize, edges.len());
    for _ in 0..n {
        g.add_node(());
    }
    for &(u, v, w) in edges {
        g.add_edge(node(u), node(v), w);
    }
    g
}
fn rss(field: &str) -> usize {
    let text = std::fs::read_to_string("/proc/self/status").unwrap();
    text.lines()
        .find(|s| s.starts_with(field))
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap()
}
fn check(costs: &[f64], n: u32, undirected: bool) {
    assert_eq!(costs.len(), n as usize);
    for (i, &d) in costs.iter().enumerate() {
        let x = i as u32;
        let x = if undirected { x.min(n - x) } else { x };
        let r = x % 10;
        let tail = if undirected {
            (2 * r).min(3 + 2 * (10 - r))
        } else {
            2 * r
        };
        assert_eq!(d, f64::from(3 * (x / 10) + tail));
    }
}
fn main() {
    let args: Vec<_> = std::env::args().collect();
    assert_eq!(
        args.len(),
        5,
        "graph|csr N directed|undirected ordered|shuffled"
    );
    let n: u32 = args[2].parse().unwrap();
    assert!((20..=100_000_000).contains(&n) && n.is_multiple_of(10));
    let undirected = match args[3].as_str() {
        "undirected" => true,
        "directed" => false,
        _ => panic!("unknown direction"),
    };
    let mut edges = Vec::with_capacity(n as usize * 4);
    for i in 0..n {
        edges.extend([
            (i, (i + 1) % n, 2.),
            (i, (i + 10) % n, 3.),
            (i, (i + 1) % n, 5.),
            (i, i, 0.),
        ]);
    }
    match args[4].as_str() {
        "ordered" => (),
        "shuffled" => {
            let mut state = 1629u64;
            for i in (1..edges.len()).rev() {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                edges.swap(i, (state % (i + 1) as u64) as usize);
            }
        }
        _ => panic!("unknown order"),
    }
    let input = rss("VmRSS:");
    let input_peak = rss("VmHWM:");
    macro_rules! measure {($build:expr)=>{{
        let start=Instant::now();let g=$build;let build=start.elapsed().as_nanos();
        drop(edges);let resident=rss("VmRSS:");let peak=rss("VmHWM:");
        let query=||{let t=Instant::now();let costs=distances(&g,0).unwrap();let ns=t.elapsed().as_nanos();check(&costs,n,undirected);ns};
        let first=query();let first_peak=rss("VmHWM:");let repeat=query();let repeat_peak=rss("VmHWM:");
        println!("{} {} {} {} {input} {input_peak} {build} {resident} {peak} {first} {first_peak} {repeat} {repeat_peak}",args[1],n,args[3],args[4]);
        std::hint::black_box(&g);
    }}}
    match args[1].as_str() {
        "graph" if undirected => measure!(baseline::<Undirected>(n, &edges)),
        "graph" => measure!(baseline::<Directed>(n, &edges)),
        "csr" => measure!({
            let g = Packed::build(n, &edges, undirected).unwrap();
            std::hint::black_box(g.storage());
            g
        }),
        _ => panic!("unknown backend"),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parallel_zero_loop_and_isolate() {
        let edges = [(0, 1, 4.), (1, 1, 0.), (0, 1, 0.), (1, 2, 1.5)];
        for undirected in [false, true] {
            let g = Packed::build(4, &edges, undirected).unwrap();
            assert_eq!(g.edge_references().count(), if undirected { 7 } else { 4 });
            assert_eq!(
                g.edges(node(0)).map(|e| *e.weight()).collect::<Vec<_>>(),
                vec![0., 4.]
            );
            assert_eq!(distances(&g, 0).unwrap(), [0., 0., 1.5, f64::INFINITY]);
            assert_eq!(
                distances(&g, 2).unwrap()[0],
                if undirected { 1.5 } else { f64::INFINITY }
            );
        }
    }
    #[test]
    fn invalid_input_and_overflow() {
        for w in [-1., f64::INFINITY, f64::NAN] {
            assert!(Packed::build(2, &[(0, 1, w)], false).is_err());
        }
        assert!(Packed::build(1, &[(0, 1, 1.)], false).is_err());
        assert!(Packed::build(0, &[], false)
            .unwrap()
            .edge_references()
            .next()
            .is_none());
        let g = Packed::build(3, &[(0, 1, f64::MAX), (1, 2, f64::MAX)], false).unwrap();
        assert!(distances(&g, 0).is_err());
    }
    fn compare<T: EdgeType>(n: u32, edges: &[Edge]) {
        let b = baseline::<T>(n, edges);
        let p = Packed::build(n, edges, !T::is_directed()).unwrap();
        for i in 0..n {
            let adjacent = |u: NodeIndex| {
                b.edges(u)
                    .map(|e| (e.target(), e.weight().to_bits()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                adjacent(node(i)),
                p.edges(node(i))
                    .map(|e| (e.target(), e.weight().to_bits()))
                    .collect::<Vec<_>>()
            );
            assert_eq!(distances(&p, i), distances(&b, i));
        }
    }
    #[test]
    fn unsorted_multigraphs() {
        let mut s = 29u64;
        let mut next = || {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
            (s >> 32) as u32
        };
        for _ in 0..100 {
            let edges = (0..90)
                .map(|_| (next() % 16, next() % 16, (next() % 21) as f64 / 4.))
                .collect::<Vec<_>>();
            compare::<Directed>(17, &edges);
            compare::<Undirected>(17, &edges);
        }
    }
    #[test]
    fn opaque_external_dictionary() {
        fn verify<K: Eq + std::fmt::Debug>(ids: [K; 3]) {
            let encode = |k: &K| ids.iter().position(|v| v == k).unwrap() as u32;
            let edges = [
                (encode(&ids[2]), encode(&ids[0]), 0.),
                (encode(&ids[0]), encode(&ids[1]), 1.),
            ];
            let g = Packed::build(3, &edges, false).unwrap();
            let d = distances(&g, encode(&ids[2])).unwrap();
            let out: Vec<_> = ids.iter().zip(d).collect();
            assert_eq!(out, [(&ids[0], 0.), (&ids[1], 1.), (&ids[2], 0.)]);
        }
        verify([i64::MIN, 9007199254740993, i64::MAX]);
        verify(["001", "1", "杭州"]);
        verify([i32::MAX, 0, i32::MIN]);
    }
}
