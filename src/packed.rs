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
pub(super) fn validate(n: u32, edges: &[Edge]) -> Result<(), &'static str> {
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
    pub(super) fn storage(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.offset.capacity() * std::mem::size_of::<u32>()
            + self.target.capacity() * std::mem::size_of::<u32>()
            + self.weight.capacity() * std::mem::size_of::<f64>()
    }

    pub(super) fn build(n: u32, edges: &[Edge], undirected: bool) -> Result<Self, &'static str> {
        validate(n, edges)?;
        let mut offset = vec![0u32; n as usize + 1];
        for &(u, v, _) in edges {
            offset[u as usize] += 1;
            if undirected && u != v {
                offset[v as usize] += 1;
            }
        }
        // Inclusive ends become starts as rows are filled backwards.
        let mut arcs = 0u32;
        for x in &mut offset {
            arcs = arcs.checked_add(*x).ok_or("arc offset overflow")?;
            *x = arcs;
        }
        let mut target = vec![0; arcs as usize];
        let mut weight = vec![0.; arcs as usize];
        let mut push = |u: u32, v, w| {
            let end = &mut offset[u as usize];
            *end -= 1;
            target[*end as usize] = v;
            weight[*end as usize] = w;
        };
        // Match petgraph adjacency order: outgoing before incoming, newest first.
        if undirected {
            for &(u, v, w) in edges {
                if u != v {
                    push(v, u, w);
                }
            }
        }
        for &(u, v, w) in edges {
            push(u, v, w);
        }
        Ok(Self {
            offset,
            target,
            weight,
        })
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
