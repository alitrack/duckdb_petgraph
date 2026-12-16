//! Greedy construction and best-improvement single and optional double swaps on sorted candidate indices.
use super::*;

#[derive(Clone)]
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
    pub hits: i64,
    pub bound_hits: i64,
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
    seed: Option<Vec<usize>>,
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
    let seeded = seed.is_some();
    let mut current = match seed {
        Some(ids) => evaluate(ids, 0)?,
        None => None,
    };
    for _ in 0..if seeded { 0 } else { p } {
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
// A full single/double neighborhood already covers every subset when
// at most two sites are selected or omitted.
pub(super) fn extra_starts(n: usize, p: usize) -> usize {
    if p.min(n - p) <= 2 {
        0
    } else {
        n.min(8)
    }
}

// The three rankings only seed the search. The exact transportation objective
// still decides every move and the final winner.
pub(super) fn service_seeds(
    first: usize,
    p: usize,
    sites: &[(NodeIndex, i64)],
    demands: &[(NodeIndex, i64)],
    arcs: &Routes,
) -> Vec<Vec<usize>> {
    if extra_starts(sites.len() - first, p) == 0 {
        return Vec::new();
    }
    let mut choices = vec![0u128; demands.len()];
    // Count distinct demand sets only for scarcity. Never remove a site
    // from the feasible set: identical routes can still add independent capacity.
    let mut profiles = HashSet::new();
    for row in arcs {
        // routes emits demand indices in sorted order, at most once per row.
        let key = row.iter().map(|&(j, _)| j).collect::<Vec<_>>();
        if profiles.insert(key) {
            for &(j, _) in row {
                choices[j] += 1;
            }
        }
    }
    drop(profiles);
    let mut seeds = Vec::new();
    for policy in 0..3 {
        let mut selected = vec![false; sites.len()];
        let mut cover = vec![0u128; demands.len()];
        for row in &arcs[..first] {
            for &(j, _) in row {
                cover[j] += 1;
            }
        }
        let mut seed = Vec::with_capacity(p);
        for _ in 0..p {
            let rank = |&id: &usize| {
                let mut exclusive = 0u128;
                let mut gain = 0u128;
                let scale = 1_000_000u128;
                for &(j, d) in &arcs[id] {
                    let units = demands[j].1 as u128;
                    gain += match policy {
                        // Only reachable arcs are iterated, so their profile was counted.
                        0 if cover[j] == 0 => {
                            if choices[j] == 1 {
                                exclusive += units;
                            }
                            units * scale / choices[j]
                        }
                        1 if cover[j] == 0 => units * scale,
                        2 => units * ((scale as f64 / (1.0 + d)) as u128) / (1 + cover[j]),
                        _ => 0,
                    };
                }
                let cap = sites[id].1 as u128 * scale;
                (
                    exclusive.min(sites[id].1 as u128),
                    gain.min(cap),
                    gain,
                    cap,
                    Min(id),
                )
            };
            let id = (first..sites.len())
                .filter(|&id| !selected[id])
                .max_by_key(rank)
                .expect("validated candidate count");
            selected[id] = true;
            seed.push(id);
            for &(j, _) in &arcs[id] {
                cover[j] += 1;
            }
        }
        seed.sort_unstable();
        if !seeds.contains(&seed) {
            seeds.push(seed);
        }
    }
    seeds
}

pub(super) fn multistart(
    first: usize,
    end: usize,
    p: usize,
    service: Option<Vec<Vec<usize>>>,
    mut evaluate: impl FnMut(Vec<usize>, i64) -> Result<Option<Plan>, ExtensionError>,
) -> Result<(Plan, i64, i64, usize), ExtensionError> {
    let (initial, mut swaps, mut doubles) = search_local(first, end, p, true, None, &mut evaluate)?;
    let mut best = Some(initial);
    let n = end - first;
    let count = extra_starts(n, p);
    let seeds = if let Some(mut sets) = service {
        sets.retain(|seed| seed != &best.as_ref().unwrap().sites);
        sets
    } else {
        (0..count)
            .map(|k| {
                let offset = k * n / count;
                let mut seed: Vec<_> = (0..p).map(|i| first + (offset + i) % n).collect();
                seed.sort_unstable();
                seed
            })
            .collect()
    };
    let starts = 1 + seeds.len();
    for seed in seeds {
        let (plan, s, d) = search_local(first, end, p, true, Some(seed), &mut evaluate)?;
        plan.consider(&mut best);
        swaps += s;
        doubles += d;
    }
    Ok((best.unwrap(), swaps, doubles, starts))
}

// Cache only fully scored plans. Keep a bounded payload per SQL invocation.
#[derive(Default)]
pub(super) struct Memo {
    entries: std::collections::HashMap<Vec<usize>, Plan>,
    upper: std::collections::HashMap<Vec<usize>, i64>,
    bytes: usize,
}
impl Memo {
    // A partial minimum is an upper bound on worst service, never a score.
    pub fn rejects(&self, ids: &[usize], floor: i64) -> bool {
        self.upper.get(ids).is_some_and(|&limit| limit < floor)
    }
    pub fn limit(&mut self, ids: Vec<usize>, limit: i64) {
        if let Some(old) = self.upper.get_mut(&ids) {
            *old = (*old).min(limit);
            return;
        }
        let bytes =
            std::mem::size_of_val(ids.as_slice()) + std::mem::size_of::<(Vec<usize>, i64)>();
        if self.bytes + bytes <= 8 * 1024 * 1024 {
            self.bytes += bytes;
            self.upper.insert(ids, limit);
        }
    }
    pub fn get(&self, ids: &[usize]) -> Option<Plan> {
        self.entries.get(ids).cloned()
    }
    pub fn remember(&mut self, plan: &Plan) {
        let bytes = std::mem::size_of::<Plan>()
            + std::mem::size_of_val(plan.rows.as_slice())
            + 2 * std::mem::size_of_val(plan.sites.as_slice());
        if self.bytes + bytes <= 8 * 1024 * 1024 {
            self.entries.insert(plan.sites.clone(), plan.clone());
            self.bytes += bytes;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seeds_preserve_capacity_and_skip_unreachable_demand() {
        let sites = (0..6)
            .map(|i| (NodeIndex::new(i), i as i64 + 1))
            .collect::<Vec<_>>();
        let demands = [(NodeIndex::new(6), 8), (NodeIndex::new(7), 1)];
        let arcs = vec![vec![(0, 0.)]; 6];
        assert_eq!(
            service_seeds(0, 3, &sites, &demands, &arcs),
            vec![vec![3, 4, 5]]
        );
        assert!(service_seeds(0, 2, &sites, &demands, &arcs).is_empty());
        assert!(service_seeds(0, 5, &sites, &demands, &arcs).is_empty());
    }
    #[test]
    fn bounds_are_strict_and_subset_specific() {
        let mut memo = Memo::default();
        memo.limit(vec![1, 3], 7);
        assert!(!memo.rejects(&[1, 3], 7));
        assert!(!memo.rejects(&[1, 2], 9));
        memo.limit(vec![1, 3], 5);
        memo.limit(vec![1, 3], 6);
        assert!(memo.rejects(&[1, 3], 6));
        assert!(!memo.rejects(&[1, 3], 4));
    }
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
