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
    // A gapless business-ID range mapped without a lookup table. The
    // internal index is the ID offset, so replay can use arithmetic.
    Offset { base: i32, len: u32 },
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
    // Cap speculative storage at two bytes per input edge.
    pub(super) fn bounded(base: i32, high: i32, edges: usize) -> Option<Self> {
        let width = usize::try_from(i64::from(high) - i64::from(base) + 1).ok()?;
        (width <= edges / 2).then(|| Self::Dense {
            base,
            slots: vec![NodeIndex::end(); width],
        })
    }

    // Once the dictionary is complete, a bad first-seen order need not force
    // hash lookups during replay. Only convert a gapless, cheaper domain.
    pub(super) fn compact(&mut self, rev: &Reverse) {
        if matches!(self, Self::Offset { .. }) {
            return;
        }
        if let Self::Dense { slots, .. } = self {
            if slots.len() > 16 + 2 * rev.0.len() {
                *self = Self::Sparse(
                    rev.0
                        .iter()
                        .enumerate()
                        .map(|(i, &k)| (k, NodeIndex::new(i)))
                        .collect(),
                );
            }
            return;
        }
        if rev.0.is_empty() {
            return;
        }
        let (base, high) = rev
            .0
            .iter()
            .fold((i32::MAX, i32::MIN), |(a, b), &k| (a.min(k), b.max(k)));
        if i64::from(high) - i64::from(base) + 1 != rev.0.len() as i64 {
            return;
        }
        let mut slots = vec![NodeIndex::end(); rev.0.len()];
        for (i, &k) in rev.0.iter().enumerate() {
            slots[(i64::from(k) - i64::from(base)) as usize] = NodeIndex::new(i);
        }
        *self = Self::Dense { base, slots };
    }

    #[cfg(test)]
    pub(super) fn is_dense(&self) -> bool {
        matches!(self, Self::Dense { .. })
    }
    pub(super) fn storage(&self) -> usize {
        match self {
            Self::Dense { slots, .. } => slots.capacity() * size_of::<NodeIndex>(),
            Self::Sparse(map) => map.capacity() * size_of::<(i32, NodeIndex)>(),
            Self::Offset { .. } => 0,
        }
    }
    pub(super) fn get(&self, id: &i32) -> Option<NodeIndex> {
        match self {
            Self::Sparse(map) => map.get(id).copied(),
            Self::Dense { base, slots } => {
                let offset = usize::try_from(i64::from(*id) - i64::from(*base)).ok()?;
                slots
                    .get(offset)
                    .filter(|&&n| n != NodeIndex::end())
                    .copied()
            }
            Self::Offset { base, len } => {
                let offset = i64::from(*id) - i64::from(*base);
                (0..i64::from(*len))
                    .contains(&offset)
                    .then(|| NodeIndex::new(offset as usize))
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
            if (0..(16 + 2 * rev.0.len() as i64).max(slots.len() as i64)).contains(&offset) {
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
        match self {
            Self::Dense { base, slots } => {
                let offset = usize::try_from(i64::from(*id) - i64::from(*base))
                    .ok()
                    .and_then(|i| slots.get(i))
                    .filter(|&&n| n != NodeIndex::end())
                    .expect("known graph ID");
                offset
            }
            Self::Sparse(map) => map.get(id).expect("known graph ID"),
            Self::Offset { .. } => {
                panic!("offset index has no addressable slot")
            }
        }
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
#[test]
fn compact_shuffled_ids_without_renumbering() {
    for base in [i32::MIN, -10, i32::MAX - 63] {
        let mut ids = Forward::default();
        let mut rev = Reverse::default();
        for i in (0..64).rev() {
            ids.intern_with(base + i, &mut rev, NodeIndex::new);
        }
        assert!(!ids.is_dense());
        ids.compact(&rev);
        assert!(ids.is_dense());
        for (i, key) in rev.0.iter().enumerate() {
            assert_eq!(ids.get(key), Some(NodeIndex::new(i)));
        }
    }
}
#[test]
fn bounded_slots_handle_gaps_and_extremes() {
    assert!(Forward::bounded(i32::MIN, i32::MAX, 100).is_none());
    let mut ids = Forward::bounded(-500, 499, 2000).unwrap();
    let mut rev = Reverse::default();
    for k in [499, -500, 499] {
        ids.intern_with(k, &mut rev, NodeIndex::new);
    }
    assert!(ids.is_dense());
    assert_eq!(ids.get(&0), None);
    ids.compact(&rev);
    assert!(!ids.is_dense());
    assert_eq!(ids.get(&499), Some(NodeIndex::new(0)));
    assert_eq!(ids.get(&-500), Some(NodeIndex::new(1)));
}
#[test]
fn offset_maps_a_gapless_range_without_storage() {
    let ids = Forward::Offset { base: -3, len: 5 };
    assert_eq!(ids.storage(), 0);
    assert_eq!(ids.get(&-4), None);
    assert_eq!(ids.get(&-3), Some(NodeIndex::new(0)));
    assert_eq!(ids.get(&1), Some(NodeIndex::new(4)));
    assert_eq!(ids.get(&2), None);
}
