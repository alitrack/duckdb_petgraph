//! Linux-only process measurements. Both backends receive the same sorted edge slice.
use petgraph::{
    algo::dijkstra,
    csr::Csr,
    graph::{DiGraph, NodeIndex},
};
use std::time::Instant;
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
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let n: u32 = args[2].parse().unwrap();
    assert!(n > 10);
    let edges: Vec<_> = (0..n)
        .flat_map(|i| {
            let mut row = [(i, (i + 1) % n, 2.), (i, (i + 10) % n, 3.)];
            row.sort_unstable_by_key(|e| e.1);
            row
        })
        .collect();
    let start = Instant::now();
    macro_rules! measure {
        ($graph:expr,$zero:expr,$node:expr) => {{
            let g = $graph;
            let build = start.elapsed().as_secs_f64() * 1000.;
            assert_eq!(
                (g.node_count(), g.edge_count()),
                (n as usize, n as usize * 2)
            );
            drop(edges);
            let resident = rss("VmRSS:");
            let peak = rss("VmHWM:");
            let start = Instant::now();
            let costs = dijkstra(&g, $zero, None, |e| *e.weight());
            let query = start.elapsed().as_secs_f64() * 1000.;
            assert_eq!(costs.len(), n as usize);
            for i in 0..n {
                assert_eq!(costs[&($node)(i)], f64::from(3 * (i / 10) + 2 * (i % 10)));
            }
            println!("{build} {resident} {peak} {query} {}", rss("VmHWM:"));
            std::hint::black_box((&g, &costs));
        }};
    }
    match args[1].as_str() {
        "csr" => measure!(
            Csr::<(), f64>::from_sorted_edges(&edges).unwrap(),
            0u32,
            |i: u32| i
        ),
        "graph" => measure!(
            {
                let mut g = DiGraph::<(), f64>::with_capacity(n as usize, edges.len());
                for _ in 0..n {
                    g.add_node(());
                }
                for &(a, b, w) in &edges {
                    g.add_edge(NodeIndex::new(a as usize), NodeIndex::new(b as usize), w);
                }
                g
            },
            NodeIndex::new(0),
            |i: u32| NodeIndex::new(i as usize)
        ),
        _ => panic!("expected graph or csr"),
    }
}
#[test]
fn repeated_edges_cannot_be_preserved_by_sorted_csr() {
    assert!(Csr::<(), f64>::from_sorted_edges(&[(0, 1, 1.), (0, 1, 2.)]).is_err());
}
