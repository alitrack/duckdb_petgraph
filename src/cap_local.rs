//! Greedy construction and best-improvement single swaps on sorted candidate indices.
use super::*;

pub(super) struct Plan {
    pub sites: Vec<usize>,
    pub score: (i64, i128, Min<i128>),
    pub critical: (i64, i32),
    pub rows: Vec<Allocation>,
}
impl Plan {
    pub(super) fn consider(self, best: &mut Option<Self>) {
        if best.as_ref().is_none_or(|old| {
            self.score > old.score || (self.score == old.score && self.sites < old.sites)
        }) {
            *best = Some(self);
        }
    }
}
// Count every flow solve, including repeated subsets. Never return a partial
// neighborhood as a local optimum when the work allowance runs out.
#[derive(Default)]
pub(super) struct Work {
    pub evaluations: i64,
    pairs: usize,
}
impl Work {
    pub fn charge(&mut self, sites: usize, demands: usize) -> Result<(), ExtensionError> {
        let amount = sites * demands; // bounded by the one-million-pair input check
        if amount > 10_000_000 - self.pairs {
            return Err(ExtensionError::new(
                "local search exceeds 10000000 pair evaluations",
            ));
        }
        self.pairs += amount;
        self.evaluations += 1;
        Ok(())
    }
}
pub(super) fn search_local(
    first: usize,
    end: usize,
    p: usize,
    mut evaluate: impl FnMut(Vec<usize>) -> Result<Plan, ExtensionError>,
) -> Result<(Plan, i64), ExtensionError> {
    if p == end - first {
        return Ok((evaluate((first..end).collect())?, 0));
    }
    let mut current = None;
    for _ in 0..p {
        let chosen = current
            .as_ref()
            .map_or(&[][..], |x: &Plan| x.sites.as_slice());
        let mut next = None;
        for id in first..end {
            if let Err(pos) = chosen.binary_search(&id) {
                let mut ids = chosen.to_vec();
                ids.insert(pos, id);
                evaluate(ids)?.consider(&mut next);
            }
        }
        current = next;
    }
    let mut current = current.ok_or_else(|| ExtensionError::new("no candidate plan"))?;
    let mut swaps = 0;
    // For one addition the construction already checked the entire neighborhood.
    if p == 1 {
        return Ok((current, 0));
    }
    loop {
        let mut next = None;
        for incoming in first..end {
            if current.sites.binary_search(&incoming).is_ok() {
                continue;
            }
            for pos in 0..p {
                let mut ids = current.sites.clone();
                ids[pos] = incoming;
                ids.sort_unstable();
                let proposal = evaluate(ids)?;
                if proposal.score > current.score {
                    proposal.consider(&mut next);
                }
            }
        }
        let Some(better) = next else { break };
        current = better;
        swaps += 1;
    }
    Ok((current, swaps))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn work_limit_fails_before_extra_solve() {
        let mut work = Work::default();
        for _ in 0..10 {
            work.charge(1000, 1000).unwrap();
        }
        assert!(work.charge(1, 1).is_err());
        assert_eq!(work.evaluations, 10);
    }
}
