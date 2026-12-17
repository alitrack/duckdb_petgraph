//! Immutable adjacency rows. Parallel arcs remain distinct.
use petgraph::{
    graph::{DiGraph, NodeIndex},
    visit::{
        Data, EdgeRef, GraphBase, IntoEdgeReferences, IntoEdges, IntoNeighbors, NodeIndexable,
        Visitable,
    },
};
pub(super) type Edge = (u32, u32, f64);
pub(super) fn node(i: u32) -> NodeIndex {
    NodeIndex::new(i as usize)
}
// An undirected input becomes two independent traversal arcs except for loops.
// Arc IDs are local offsets, not persistent IDs of the input edges.
pub(super) struct Packed {
    offset: Vec<u32>,
    target: Vec<u32>,
    weight: Vec<f64>,
}
// Count during ID assignment. Replay into separate outgoing and incoming
// ranges, filling backwards to reproduce petgraph adjacency order.
pub(super) struct Degrees {
    out: Vec<u32>,
    incoming: Option<Vec<u32>>,
}
impl Degrees {
    pub(super) fn new(undirected: bool) -> Self {
        Self {
            out: vec![],
            incoming: undirected.then(Vec::new),
        }
    }
    // Counts may be filled directly when rows are already indexed by ID order.
    #[allow(dead_code)] // the standalone probe includes this module without the cache
    pub(super) fn from_counts(out: Vec<u32>, incoming: Option<Vec<u32>>) -> Self {
        Self { out, incoming }
    }
    pub(super) fn count(&mut self, u: u32, v: u32) -> Result<(), &'static str> {
        fn inc(row: &mut Vec<u32>, i: usize) -> Result<(), &'static str> {
            if i >= row.len() {
                row.resize(i + 1, 0);
            }
            row[i] = row[i].checked_add(1).ok_or("degree overflow")?;
            Ok(())
        }
        inc(&mut self.out, u as usize)?;
        if let Some(ins) = &mut self.incoming {
            if u != v {
                inc(ins, v as usize)?;
            }
        }
        Ok(())
    }
    pub(super) fn finish(
        mut self,
        n: usize,
        edges: impl Iterator<Item = Result<Edge, String>>,
    ) -> Result<Packed, String> {
        if self.out.len() > n || self.incoming.as_ref().is_some_and(|v| v.len() > n) {
            return Err("invalid node count".into());
        }
        let mut offset = Vec::with_capacity(n.checked_add(1).ok_or("too many nodes")?);
        let mut split = self.incoming.as_ref().map(|_| Vec::with_capacity(n));
        self.out.resize(n, 0);
        if let Some(ins) = &mut self.incoming {
            ins.resize(n, 0);
        }
        let mut arcs = 0u32;
        for (i, end) in self.out.iter_mut().enumerate() {
            offset.push(arcs);
            arcs = arcs.checked_add(*end).ok_or("arc offset overflow")?;
            *end = arcs;
            if let (Some(ins), Some(mid)) = (&mut self.incoming, &mut split) {
                mid.push(arcs);
                arcs = arcs.checked_add(ins[i]).ok_or("arc offset overflow")?;
                ins[i] = arcs;
            }
        }
        offset.push(arcs);
        let mut target = vec![0; arcs as usize];
        let mut weight = vec![0.; arcs as usize];
        let mut push = |end: &mut u32, start: u32, v: u32, w: f64| -> Result<(), String> {
            if *end <= start {
                return Err("CSR row overflow".into());
            }
            *end -= 1;
            target[*end as usize] = v;
            weight[*end as usize] = w;
            Ok(())
        };
        for edge in edges {
            let (u, v, w) = edge?;
            let (a, b) = (u as usize, v as usize);
            if a >= n || b >= n || !w.is_finite() || w < 0. {
                return Err("invalid edge".into());
            }
            push(&mut self.out[a], offset[a], v, w)?;
            if let (Some(ins), Some(mid)) = (&mut self.incoming, &split) {
                if a != b {
                    push(&mut ins[b], mid[b], u, w)?;
                }
            }
        }
        if self.out != offset[..n] || self.incoming != split {
            return Err("CSR row underflow".into());
        }
        Ok(Packed {
            offset,
            target,
            weight,
        })
    }
}
impl Packed {
    pub(super) fn storage(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.offset.capacity() * std::mem::size_of::<u32>()
            + self.target.capacity() * std::mem::size_of::<u32>()
            + self.weight.capacity() * std::mem::size_of::<f64>()
    }

    fn range(&self, u: NodeIndex) -> std::ops::Range<usize> {
        self.offset[u.index()] as usize..self.offset[u.index() + 1] as usize
    }
}
impl GraphBase for Packed {
    type NodeId = NodeIndex;
    type EdgeId = usize;
}
impl Data for Packed {
    type NodeWeight = ();
    type EdgeWeight = f64;
}
impl NodeIndexable for Packed {
    fn node_bound(&self) -> usize {
        self.offset.len() - 1
    }
    fn to_index(&self, u: NodeIndex) -> usize {
        u.index()
    }
    fn from_index(&self, i: usize) -> NodeIndex {
        NodeIndex::new(i)
    }
}
impl Visitable for Packed {
    type Map = <DiGraph<(), f64> as Visitable>::Map;
    fn visit_map(&self) -> Self::Map {
        Self::Map::with_capacity(self.node_bound())
    }
    fn reset_map(&self, map: &mut Self::Map) {
        map.clear();
        map.grow(self.node_bound());
    }
}
#[derive(Clone, Copy)]
pub(super) struct ArcRef<'a> {
    graph: &'a Packed,
    src: NodeIndex,
    pos: usize,
}
impl EdgeRef for ArcRef<'_> {
    type NodeId = NodeIndex;
    type EdgeId = usize;
    type Weight = f64;
    fn source(&self) -> NodeIndex {
        self.src
    }
    fn target(&self) -> NodeIndex {
        node(self.graph.target[self.pos])
    }
    fn id(&self) -> usize {
        self.pos
    }
    fn weight(&self) -> &f64 {
        &self.graph.weight[self.pos]
    }
}
pub(super) struct Row<'a> {
    graph: &'a Packed,
    src: NodeIndex,
    positions: std::ops::Range<usize>,
}
impl<'a> Iterator for Row<'a> {
    type Item = ArcRef<'a>;
    fn next(&mut self) -> Option<Self::Item> {
        Some(ArcRef {
            graph: self.graph,
            src: self.src,
            pos: self.positions.next()?,
        })
    }
}
impl<'a> IntoEdges for &'a Packed {
    type Edges = Row<'a>;
    fn edges(self, u: NodeIndex) -> Self::Edges {
        Row {
            graph: self,
            src: u,
            positions: self.range(u),
        }
    }
}
impl<'a> IntoNeighbors for &'a Packed {
    type Neighbors = std::iter::Map<Row<'a>, fn(ArcRef<'a>) -> NodeIndex>;
    fn neighbors(self, u: NodeIndex) -> Self::Neighbors {
        self.edges(u).map(|e| e.target())
    }
}
impl<'a> IntoEdgeReferences for &'a Packed {
    type EdgeRef = ArcRef<'a>;
    type EdgeReferences = Box<dyn Iterator<Item = ArcRef<'a>> + 'a>;
    fn edge_references(self) -> Self::EdgeReferences {
        Box::new((0..self.node_bound()).flat_map(move |i| self.edges(NodeIndex::new(i))))
    }
}
#[test]
fn replay_preserves_rows_and_rejects_changed_counts() {
    let degrees = || {
        let mut d = Degrees::new(true);
        for (u, v) in [(1, 0), (0, 1), (0, 0), (0, 1)] {
            d.count(u, v).unwrap();
        }
        d
    };
    let edges = [(1, 0, 1.), (0, 1, 2.), (0, 0, 3.), (0, 1, 4.)];
    let g = degrees().finish(3, edges.into_iter().map(Ok)).unwrap();
    assert_eq!(g.offset, [0, 4, 7, 7]);
    assert_eq!(g.target, [1, 0, 1, 1, 0, 0, 0]);
    assert_eq!(g.weight, [4., 3., 2., 1., 1., 4., 2.]);
    assert!(degrees()
        .finish(3, edges.into_iter().take(3).map(Ok))
        .is_err());
    assert!(degrees()
        .finish(3, [(0, 0, 1.); 4].into_iter().map(Ok))
        .is_err());
}
