//! Append-only graphs assign contiguous node indexes in first-seen order.
use super::{DiGraph, HashMap, NodeIndex};
use std::{mem::size_of, ops::Index};

#[derive(Default)]
pub(super) struct Reverse(pub(super) Vec<i32>);
impl Reverse {
    pub(super) fn get(&self, n: &NodeIndex) -> Option<&i32> {
        self.0.get(n.index())
    }
}
impl Index<&NodeIndex> for Reverse {
    type Output = i32;
    fn index(&self, n: &NodeIndex) -> &i32 {
        &self.0[n.index()]
    }
}

pub(super) enum Forward {
    Dense { base: i32, slots: Vec<NodeIndex> },
    Sparse(HashMap<i32, NodeIndex>),
}
impl Default for Forward {
    fn default() -> Self {
        Self::Dense {
            base: 0,
            slots: Vec::new(),
        }
    }
}
impl Forward {
    #[cfg(test)]
    pub(super) fn is_dense(&self) -> bool {
        matches!(self, Self::Dense { .. })
    }
    pub(super) fn storage(&self) -> usize {
        match self {
            Self::Dense { slots, .. } => slots.capacity() * size_of::<NodeIndex>(),
            Self::Sparse(map) => map.capacity() * size_of::<(i32, NodeIndex)>(),
        }
    }
    pub(super) fn get(&self, id: &i32) -> Option<&NodeIndex> {
        match self {
            Self::Sparse(map) => map.get(id),
            Self::Dense { base, slots } => {
                let offset = usize::try_from(i64::from(*id) - i64::from(*base)).ok()?;
                slots.get(offset).filter(|&&n| n != NodeIndex::end())
            }
        }
    }
    pub(super) fn intern(
        &mut self,
        id: i32,
        rev: &mut Reverse,
        g: &mut DiGraph<(), f64>,
    ) -> NodeIndex {
        self.intern_with(id, rev, |_| g.add_node(()))
    }
    pub(super) fn intern_with(
        &mut self,
        id: i32,
        rev: &mut Reverse,
        mut add: impl FnMut(usize) -> NodeIndex,
    ) -> NodeIndex {
        if let Self::Dense { base, slots } = self {
            if slots.is_empty() {
                *base = if (0..=16).contains(&id) { 0 } else { id };
            }
            let offset = i64::from(id) - i64::from(*base);
            // Allow small out-of-order gaps but never size a vector from an arbitrary ID.
            if (0..(16 + 2 * rev.0.len() as i64)).contains(&offset) {
                let i = offset as usize;
                if i >= slots.len() {
                    slots.resize(i + 1, NodeIndex::end());
                }
                if slots[i] == NodeIndex::end() {
                    slots[i] = add(rev.0.len());
                    rev.0.push(id);
                }
                return slots[i];
            }
            *self = Self::Sparse(
                rev.0
                    .iter()
                    .enumerate()
                    .map(|(i, &k)| (k, NodeIndex::new(i)))
                    .collect(),
            );
        }
        let Self::Sparse(map) = self else {
            unreachable!()
        };
        *map.entry(id).or_insert_with(|| {
            let ni = add(rev.0.len());
            rev.0.push(id);
            ni
        })
    }
}
impl Index<&i32> for Forward {
    type Output = NodeIndex;
    fn index(&self, id: &i32) -> &NodeIndex {
        self.get(id).expect("known graph ID")
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capacity_is_bytes_and_fallback_keeps_all_keys() {
        for base in [0, 1, -50000, i32::MIN, i32::MAX - 10000] {
            let mut ids = Forward::default();
            let mut rev = Reverse::default();
            let mut g = DiGraph::new();
            let mut oracle = HashMap::new();
            for delta in (0..8192).flat_map(|i| [i, i + 7, i]) {
                let id = base + delta;
                let next = NodeIndex::new(oracle.len());
                assert_eq!(
                    ids.intern(id, &mut rev, &mut g),
                    *oracle.entry(id).or_insert(next)
                );
            }
            let Forward::Dense { slots, .. } = &ids else {
                panic!("expected dense mode")
            };
            assert_eq!(ids.storage(), slots.capacity() * std::mem::size_of::<u32>());
            let far = if base < 0 { i32::MAX } else { i32::MIN };
            oracle.insert(far, NodeIndex::new(oracle.len()));
            ids.intern(far, &mut rev, &mut g);
            let Forward::Sparse(map) = &ids else {
                panic!("expected sparse mode")
            };
            assert_eq!(
                ids.storage(),
                map.capacity() * std::mem::size_of::<(i32, u32)>()
            );
            assert_eq!(map, &oracle);
            for (&id, &index) in &oracle {
                assert_eq!(rev[&index], id);
            }
        }
    }
}
