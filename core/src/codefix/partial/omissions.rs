//! Search only failing groups, then verify every proposed answer with
//! all surviving groups and the real host's load order.
use super::*;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(3);
const OPTIONS: usize = 5;

#[derive(Default, Debug)]
pub struct Omissions {
    pub choices: Vec<BTreeSet<String>>,
    /// True only after ruling out every smaller choice.
    pub minimum: bool,
    /// The search stopped before checking all candidates at this size.
    pub timed_out: bool,
}

// Try keeping a batch, subdividing only rejected batches. Each successful
// test includes every mod already kept and all remaining omissions. Thus
// interruption cannot turn an unchecked subset into an answer.
fn grow(
    names: &Names,
    required: &Names,
    mut trial: impl FnMut(&Names) -> Option<bool>,
) -> Option<Names> {
    let candidates: Vec<_> = names.difference(required).collect();
    let mut work = vec![candidates.as_slice()];
    let mut out = names.clone();
    let mut found = false;
    while let Some(batch) = work.pop() {
        for m in batch {
            out.remove(*m);
        }
        // Keeping everything is the original failed plan.
        if !out.is_empty() {
            match trial(&out) {
                Some(true) => {
                    found = true;
                    continue;
                }
                Some(false) => {}
                None => {
                    out.extend(batch.iter().copied().cloned());
                    break;
                }
            }
        }
        out.extend(batch.iter().copied().cloned());
        if batch.len() > 1 {
            let (left, right) = batch.split_at(batch.len() / 2);
            work.extend([right, left]);
        }
    }
    found.then_some(out)
}

// Visit fixed-size subsets without recursing once per installed mod.
fn combinations(names: &[String], n: usize, mut visit: impl FnMut(Names) -> bool) -> bool {
    let mut indices: Vec<_> = (0..n).collect();
    loop {
        if !visit(indices.iter().map(|&i| names[i].clone()).collect()) {
            return false;
        }
        let Some(i) = (0..n).rev().find(|&i| indices[i] < names.len() - n + i) else {
            return true;
        };
        indices[i] += 1;
        for j in i + 1..n {
            indices[j] = indices[j - 1] + 1;
        }
    }
}

impl Request<'_> {
    // A new choice takes precedence over a saved one. Try it first,
    // adding only as many older choices as the plan still needs.
    pub(super) fn selected(&self, choices: Names) -> Option<Plan> {
        let required = self.required();
        if choices.is_empty() || !required.is_subset(&choices) {
            return None;
        }
        let deadline = Instant::now() + LIMIT;
        let mut fresh = required.clone();
        fresh.extend(self.picks.prefer.intersection(&choices).cloned());
        let mut answer = None;
        for base in [&fresh, &required] {
            let rest: Vec<_> = choices.difference(base).cloned().collect();
            for n in usize::from(base.is_empty())..=rest.len() {
                let done = combinations(&rest, n, |mut set| {
                    if Instant::now() >= deadline {
                        return false;
                    }
                    set.extend(base.iter().cloned());
                    answer = self.omit(&set);
                    answer.is_none()
                });
                if !done {
                    break;
                }
            }
            if fresh == required || answer.is_some() {
                break;
            }
        }
        // A batch of new choices can include an unrelated mod. Release
        // it if the others suffice. Never add an unrequested omission.
        let mut answer = answer.or_else(|| self.omit(&choices))?;
        // The answer already works. Bound optional pruning separately:
        // this runs again when the report replays a suggested command.
        let deadline = deadline.min(Instant::now() + Duration::from_secs(1));
        for m in fresh.difference(&required) {
            if Instant::now() >= deadline || !answer.omitted.contains(m) {
                continue;
            }
            let mut fewer = answer.omitted.clone();
            fewer.remove(m);
            if !fewer.is_empty() {
                if let Some(p) = self.omit(&fewer) {
                    answer = p;
                }
            }
        }
        Some(answer)
    }

    fn suggestions(&self) -> Omissions {
        let names = self.names();
        let required = self.required();
        // Larger sets need more full-plan trials to retain both halves.
        // Check time between trials only. Never interrupt verification.
        let until = Instant::now()
            + if names.len() > 24 {
                Duration::from_secs(7)
            } else {
                LIMIT
            };
        let best = grow(&names, &required, |set| {
            (Instant::now() < until).then(|| self.omit(set).is_some())
        });
        let improve = if names.len() > 12 && best.is_some() {
            Duration::from_secs(1)
        } else {
            LIMIT
        };
        let mut result = self.search(names, required, best.as_ref(), Instant::now() + improve);
        if result.choices.is_empty() {
            result.choices.extend(best);
        }
        result
    }

    fn search(
        &self,
        names: Names,
        required: Names,
        best: Option<&Names>,
        deadline: Instant,
    ) -> Omissions {
        let mut result = Omissions::default();
        let timeout = || Omissions {
            timed_out: true,
            ..Default::default()
        };
        let mut alone = required.clone();
        for m in names.difference(&required) {
            if Instant::now() >= deadline {
                return timeout();
            }
            let mut rest = names.clone();
            rest.remove(m);
            if !solved(&self.try_without(&rest)) {
                alone.insert(m.clone());
            }
        }
        let mut failing = alone.clone();
        if let Some(parts) = self.footprints() {
            for group in groups(&parts) {
                if Instant::now() >= deadline {
                    return timeout();
                }
                if group.len() > 1
                    && (!alone.is_disjoint(&group)
                        || !solved(&self.try_without(&names.difference(&group).cloned().collect())))
                {
                    failing.extend(group);
                }
            }
        } else {
            return result;
        }
        // Contention for free space may exist only with all groups present.
        if failing.is_empty() {
            failing = names;
        }
        if Instant::now() >= deadline {
            return timeout();
        }
        let mut order: Vec<_> = failing.difference(&required).cloned().collect();
        order.sort_by_key(|m| (!alone.contains(m), !self.picks.prefer.contains(m)));
        let max = best.map_or(order.len(), |s| order.len().min(s.len() - required.len()));
        for n in usize::from(required.is_empty())..=max {
            let done = combinations(&order, n, |mut set| {
                if Instant::now() >= deadline {
                    return false;
                }
                set.extend(required.iter().cloned());
                if Some(&set) == best || self.omit(&set).is_some() {
                    result.choices.push(set);
                }
                result.choices.len() < OPTIONS
            });
            if !result.choices.is_empty() {
                result.timed_out = !done && result.choices.len() < OPTIONS;
                result.minimum = !result.timed_out;
                return result;
            }
            if !done {
                result.timed_out = true;
                break;
            }
        }
        result
    }
}

/// Up to five equally small, verified options. When the search times
/// out, keep the best verified answer without claiming optimality.
pub fn omission_choices(
    s: &Scan,
    root: &Path,
    ours: &[(u64, String, String)],
    build: Option<&str>,
    game: &Original,
    picks: &Picks,
) -> Omissions {
    let request = Request {
        scan: s,
        root,
        ours,
        build,
        game,
        picks,
    };
    if !game.clean()
        || !s.keep_copies.is_empty()
        || s.problems.iter().any(|problem| {
            if s.incompatible_names
                .iter()
                .any(|(_, _, why)| why == problem)
            {
                return false;
            }
            let s = problem.to_ascii_lowercase();
            (crate::host::recomp_patch_rules()
                && [".ips:", ".ips32:", ".pchtxt:"]
                    .iter()
                    .any(|ext| s.contains(ext)))
                || kind() == Kind::YuzuFamily && s.contains(".pchtxt:")
        })
    {
        return Omissions::default();
    }
    request.suggestions()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_interrupted_search_retains_only_the_last_checked_batch() {
        let names = Names::from(["A".into(), "B".into(), "C".into(), "D".into()]);
        let mut trials = 0;
        let best = grow(&names, &Names::new(), |set| {
            trials += 1;
            match trials {
                1 => Some(false), // A and B cannot both stay.
                2 => Some(set == &Names::from(["B".into(), "C".into(), "D".into()])),
                _ => None,
            }
        });
        assert_eq!(trials, 3);
        assert_eq!(
            best.unwrap(),
            Names::from(["B".into(), "C".into(), "D".into()])
        );
        assert!(grow(&names, &Names::new(), |_| None).is_none());
        assert_eq!(grow(&names, &names, |s| Some(s == &names)), Some(names));
    }

    #[test]
    fn visit_each_subset_once_and_stop_on_request() {
        let names = ["A".into(), "B".into(), "C".into()];
        for (n, count) in [1, 3, 3, 1].into_iter().enumerate() {
            let mut seen = BTreeSet::new();
            assert!(combinations(&names, n, |s| seen.insert(s)));
            assert_eq!(seen.len(), count);
            assert!(!combinations(&names, n, |_| false));
        }
    }
}
