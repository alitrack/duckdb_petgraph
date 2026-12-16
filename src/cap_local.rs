//! Greedy construction and best-improvement single and optional double swaps on sorted candidate indices.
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
// Count every proposed plan, including repeated and pruned subsets. Never return a partial
// neighborhood as a local optimum when the work allowance runs out.
#[derive(Default)]
pub(super) struct Work {
    pub evaluations: i64,
    pub pruned: i64,
    pub outages: i64,
    pairs: usize,
}
impl Work {
    pub fn charge(
        &mut self,
        sites: usize,
        demands: usize,
        robust: bool,
    ) -> Result<(), ExtensionError> {
        // Reserve the entire neighborhood of failures, independent of pruning order.
        let amount = sites as u128 * demands as u128 * if robust { sites as u128 } else { 1 };
        if amount > (10_000_000 - self.pairs) as u128 {
            return Err(ExtensionError::new(
                "local search exceeds 10000000 pair evaluations",
            ));
        }
        self.pairs += amount as usize;
        self.evaluations += 1;
        Ok(())
    }
}
pub(super) fn search_local(
    first: usize,
    end: usize,
    p: usize,
    pairs: bool,
    mut evaluate: impl FnMut(Vec<usize>, i64) -> Result<Option<Plan>, ExtensionError>,
) -> Result<(Plan, i64, i64), ExtensionError> {
    if p == end - first {
        return Ok((
            evaluate((first..end).collect(), 0)?
                .ok_or_else(|| ExtensionError::new("missing all-sites plan"))?,
            0,
            0,
        ));
    }
    let mut current = None;
    for _ in 0..p {
        let chosen = current
            .as_ref()
            .map_or(&[][..], |x: &Plan| x.sites.as_slice());
        let mut next: Option<Plan> = None;
        for id in first..end {
            if let Err(pos) = chosen.binary_search(&id) {
                let mut ids = chosen.to_vec();
                ids.insert(pos, id);
                // A partial construction competes only with other additions in this round.
                let floor = next.as_ref().map_or(0, |x| x.score.0);
                if let Some(plan) = evaluate(ids, floor)? {
                    plan.consider(&mut next);
                }
            }
        }
        current = next;
    }
    let mut current = current.ok_or_else(|| ExtensionError::new("no candidate plan"))?;
    let mut swaps = 0;
    let mut doubles = 0;
    // For one addition the construction already checked the entire neighborhood.
    if p == 1 {
        return Ok((current, 0, 0));
    }
    loop {
        let mut next: Option<Plan> = None;
        for incoming in first..end {
            if current.sites.binary_search(&incoming).is_ok() {
                continue;
            }
            for pos in 0..p {
                let mut ids = current.sites.clone();
                ids[pos] = incoming;
                ids.sort_unstable();
                let floor = next.as_ref().unwrap_or(&current).score.0;
                let Some(proposal) = evaluate(ids, floor)? else {
                    continue;
                };
                if proposal.score > current.score {
                    proposal.consider(&mut next);
                }
            }
        }
        // Finish single swaps before exploring pairs. A successful double
        // replacement returns to the single neighborhood on the next pass.
        if next.is_none() && pairs && end - first - p >= 2 {
            let unused: Vec<_> = (first..end)
                .filter(|id| current.sites.binary_search(id).is_err())
                .collect();
            for (&x, &y) in unused.iter().tuple_combinations() {
                for (i, j) in (0..p).tuple_combinations() {
                    let mut ids = current.sites.clone();
                    ids[i] = x;
                    ids[j] = y;
                    ids.sort_unstable();
                    let floor = next.as_ref().unwrap_or(&current).score.0;
                    if let Some(proposal) = evaluate(ids, floor)? {
                        if proposal.score > current.score {
                            proposal.consider(&mut next);
                        }
                    }
                }
            }
            if next.is_some() {
                doubles += 1;
            }
        }
        let Some(better) = next else { break };
        current = better;
        swaps += 1;
    }
    Ok((current, swaps, doubles))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn robust_work_includes_failed_sites() {
        let mut work = Work::default();
        work.charge(100, 1000, true).unwrap();
        assert!(work.charge(1, 1, true).is_err());
        assert!(Work::default().charge(1000000, 1, true).is_err());
    }
    #[test]
    fn work_limit_fails_before_extra_solve() {
        let mut work = Work::default();
        for _ in 0..10 {
            work.charge(1000, 1000, false).unwrap();
        }
        assert!(work.charge(1, 1, false).is_err());
        assert_eq!(work.evaluations, 10);
    }
}
