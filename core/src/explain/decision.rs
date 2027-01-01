//! A candidate is a delta over the player's existing picks. Never treat a
//! successful call to plan as evidence that the requested side actually won.
use super::*;
use crate::codefix::{self, Picks};
use std::time::{Duration, Instant};

pub fn followed(p: &Plan, delta: &Picks) -> bool {
    delta.spots.iter().all(|((m, a), w)| {
        p.fixes.iter().any(|f| {
            f.mod_name == *m
                && f.blocked.is_none()
                && f.spots.get(a).is_some_and(|s| s.winner == Some(*w))
        })
    }) && delta.clashes.iter().all(|(&a, (end, m))| {
        p.clashes.iter().any(|c| {
            c.meets(a, *end)
                && if m.is_empty() {
                    c.pick.is_none()
                } else {
                    c.winner.as_ref() == Some(m) && c.pick.as_ref() == Some(m)
                }
        })
    })
}

pub(super) fn checked(p: &Plan) -> bool {
    p.refusal.is_none()
        && p.unresolved.is_empty()
        && p.unseen.is_none()
        && p.odd.is_empty()
        && p.fixes.iter().all(|f| f.blocked.is_none())
        && codefix::unmet(p).is_none()
}

#[derive(Debug, Default)]
pub struct Alternatives {
    pub mods: Vec<String>,
    pub ranges: Vec<(u64, u64)>,
    pub patcher: Option<String>,
    pub options: Vec<(String, Picks)>,
    /// A side that fails across the whole pair can still work at one place.
    pub individual: Vec<(String, Picks)>,
    pub current: Option<String>,
    pub reasons: BTreeSet<String>,
    pub by_load_order: bool,
    /// Some options remain unchecked. A missing side need not have failed.
    pub timed_out: bool,
    /// Offered all the same: the answer itself is always checked in full.
    pub unchecked: Vec<(String, Picks)>,
    /// Sides that can't win everywhere. Their single places are tried last.
    pub(super) failed: Vec<(String, Picks)>,
}

// Spot feasibility is decided before applying picks in codefix::complete.
// On an already refused plan, spelling out the same hook/patch winner
// changes no code. A changed clash pick, in contrast, can change a copy.
fn cannot_repair(p: &Plan, delta: &Picks) -> bool {
    if p.refusal.is_none() || delta.spots.is_empty() || !delta.clashes.is_empty() {
        return false;
    }
    let mut unchanged = true;
    for ((m, a), w) in &delta.spots {
        let Some(s) = p
            .fixes
            .iter()
            .find(|f| &f.mod_name == m)
            .and_then(|f| f.spots.get(a))
        else {
            return false;
        };
        if !s.can(*w) {
            return true;
        }
        unchanged &= s.winner == Some(*w) && s.pick.is_none_or(|was| was == *w);
    }
    unchanged
}

impl Alternatives {
    pub(super) fn available(&self) -> bool {
        !self.options.is_empty() || !self.individual.is_empty() || !self.unchecked.is_empty()
    }

    fn check_side(
        &mut self,
        name: String,
        all: Picks,
        deadline: Instant,
        works: impl Fn(&Picks) -> bool,
    ) {
        if Instant::now() >= deadline {
            self.timed_out = true;
            self.unchecked.push((name, all));
            return;
        }
        if works(&all) {
            self.options.push((name, all));
        } else {
            self.failed.push((name, all));
        }
    }

    /// Run after every whole side of every group, so that these smaller
    /// answers never use up the time a main answer needs.
    fn check_places(&mut self, deadline: Instant, works: impl Fn(&Picks) -> bool) {
        let failed = std::mem::take(&mut self.failed);
        if self.ranges.len() < 2 {
            return;
        }
        for (name, all) in failed {
            for &(a, _) in &self.ranges {
                if Instant::now() >= deadline {
                    self.timed_out = true;
                    return;
                }
                let mut one = Picks::default();
                if let Some(m) = &self.patcher {
                    let key = (m.clone(), a);
                    one.spots.insert(key.clone(), all.spots[&key]);
                } else {
                    one.clashes.insert(a, all.clashes[&a].clone());
                }
                if works(&one) {
                    self.individual.push((name.clone(), one));
                }
            }
        }
    }
}

/// A refused plan needs a way out. Go on past the limit until one whole side
/// works or all have failed. Only then do places and leaving out patches help.
fn prove_one(groups: &mut [Alternatives], works: impl Fn(&Picks) -> bool) {
    if groups.iter().any(|g| !g.options.is_empty()) {
        return;
    }
    for group in groups {
        while !group.unchecked.is_empty() {
            let (name, all) = group.unchecked.remove(0);
            if works(&all) {
                group.options.push((name, all));
                group.timed_out = !group.unchecked.is_empty();
                return;
            }
            group.failed.push((name, all));
        }
        group.timed_out = false;
    }
}

impl Context<'_> {
    /// Group patch conflicts separately from hook conflicts. A hook choice
    /// keeps *all* the hooks at the spot, never just one mod's hook.
    pub fn alternatives(
        &self,
        root: &Path,
        build: Option<&str>,
        p: &Plan,
        picks: &Picks,
    ) -> Vec<Alternatives> {
        // Share one allowance across groups and individual places.
        // A full check already in progress must always finish.
        let deadline = Instant::now() + Duration::from_secs(1);
        // Where every clash needs a winner, one answer alone never passes.
        // Try it with a stand-in winner at the other open clashes.
        let mut stand_ins = vec![Picks::default()];
        if !checked(p) && p.clashes.iter().any(|c| c.winner.is_none()) {
            for last in [false, true] {
                let mut fill = Picks::default();
                for c in p.clashes.iter().filter(|c| c.winner.is_none()) {
                    let mut able = c.mods.iter().filter(|m| !c.no.contains_key(*m));
                    let m = if last { able.next_back() } else { able.next() };
                    fill.clashes.insert(c.at, (c.end, m.cloned().unwrap_or_default()));
                }
                stand_ins.push(fill);
            }
        }
        let lost = std::cell::RefCell::new(BTreeSet::new());
        let works = |candidate: &Picks| {
            if cannot_repair(p, candidate) {
                return false;
            }
            stand_ins.iter().any(|fill| {
                let mut next = picks.clone();
                next.extend(fill);
                next.extend(candidate);
                // A partial repair or a new omission can never pass
                // this test. Avoid repeating those searches for
                // every alternative to a refused plan.
                let check = if p.omitted.is_empty() {
                    codefix::complete
                } else {
                    codefix::plan
                };
                let q = check(self.scan, root, self.sites, build, self.game, &next);
                // Only the finished code shows this one.
                if q.refusal.as_ref().is_some_and(|why| {
                    candidate.spots.iter().any(|((m, a), w)| {
                        *w == Winner::Patch && why.starts_with(&codefix::lost_comparison(m, *a))
                    })
                }) {
                    lost.borrow_mut().insert(codefix::comparison_lost());
                }
                checked(&q)
                    && followed(&q, candidate)
                    && q.omitted == p.omitted
                    && q.skipped == p.skipped
            })
        };
        let mut groups = BTreeMap::new();
        for c in &p.clashes {
            let mut mods = c.mods.clone();
            mods.sort();
            let g = groups
                .entry((mods, None))
                .or_insert_with(Alternatives::default);
            g.ranges.push((c.at, c.end));
            g.reasons.extend(c.no.values().cloned());
        }
        for f in &p.fixes {
            for (&a, s) in &f.spots {
                let hooks: Vec<_> = s.hooks.iter().cloned().collect();
                let g = groups.entry((hooks, Some(f.mod_name.clone()))).or_default();
                g.ranges.push((a, a + 4));
                g.reasons
                    .extend(s.no_patch.iter().chain(&s.no_hook).cloned());
            }
        }
        let mut groups: Vec<_> = groups
            .into_iter()
            .map(|((mods, patcher), mut group)| {
                let sides = if let Some(m) = &patcher {
                    vec![m.clone(), mods.join(" and ")]
                } else {
                    mods.clone()
                };
                group.mods = patcher
                    .iter()
                    .cloned()
                    .chain(mods.iter().cloned())
                    .collect();
                group.patcher = patcher;
                if checked(p) && group.patcher.is_none() {
                    let clashes = p
                        .clashes
                        .iter()
                        .filter(|c| group.ranges.contains(&(c.at, c.end)));
                    group.by_load_order = clashes.clone().all(|c| c.pick.is_none());
                    let winners = clashes
                        .map(|c| {
                            c.winner.as_ref().or_else(|| {
                                (!c.mixed && crate::host::last_patch_counts())
                                    .then(|| c.mods.last())
                                    .flatten()
                            })
                        })
                        .collect::<BTreeSet<_>>();
                    group.current = match winners.len() {
                        1 => winners.first().copied().flatten().cloned(),
                        _ => Some("mixed changes".into()),
                    };
                }
                for (i, name) in sides.into_iter().enumerate() {
                    let mut delta = Picks::default();
                    for &(a, end) in &group.ranges {
                        if let Some(m) = &group.patcher {
                            delta.spots.insert(
                                (m.clone(), a),
                                if i == 0 { Winner::Patch } else { Winner::Hook },
                            );
                        } else {
                            delta.clashes.insert(a, (end, name.clone()));
                        }
                    }
                    if checked(p) && followed(p, &delta) {
                        group.current = Some(name.clone())
                    }
                    // The plan already says why this side can't win here.
                    let ruled_out = group.patcher.is_none()
                        && p.clashes
                            .iter()
                            .any(|c| group.ranges.contains(&(c.at, c.end)) && c.no.contains_key(&name));
                    if ruled_out || cannot_repair(p, &delta) {
                        group.failed.push((name, delta));
                    } else {
                        group.check_side(name, delta, deadline, &works);
                        group.reasons.append(&mut lost.borrow_mut());
                    }
                }
                if !checked(p) && group.patcher.is_none() {
                    // An answer already given, while another place is open.
                    let mut won = p
                        .clashes
                        .iter()
                        .filter(|c| group.ranges.contains(&(c.at, c.end)))
                        .map(|c| c.pick.as_ref().filter(|m| c.winner.as_ref() == Some(*m)));
                    if let Some(Some(m)) = won.next() {
                        if won.all(|w| w == Some(m)) {
                            group.current = Some(m.clone());
                        }
                    }
                }
                if checked(p) && group.current.is_none() {
                    group.current = Some("mixed changes".into());
                }
                group
            })
            .collect();
        if !checked(p) {
            prove_one(&mut groups, works);
        }
        for group in &mut groups {
            group.check_places(deadline, works);
        }
        groups
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_hook_defaults_cannot_rescue_a_refused_plan() {
        let mut p = Plan::default();
        let mut f = Fix::new("Cloud");
        f.spots.entry(8).or_default().winner = Some(Winner::Hook);
        p.fixes.push(f);
        let mut one = Picks::default();
        one.spots.insert(("Cloud".into(), 8), Winner::Hook);
        assert!(!cannot_repair(&p, &one));
        p.refusal = Some("failed".into());
        assert!(cannot_repair(&p, &one));
        one.spots.insert(("Cloud".into(), 8), Winner::Patch);
        assert!(!cannot_repair(&p, &one));
        p.fixes[0].spots.get_mut(&8).unwrap().no_patch = Some("blocked".into());
        assert!(cannot_repair(&p, &one));
    }
    #[test]
    fn an_expired_budget_never_runs_another_trial() {
        let mut g = Alternatives::default();
        g.check_side("Rain".into(), Picks::default(), Instant::now(), |_| {
            panic!("late trial")
        });
        // The player can still choose it. The answer gets the full check.
        assert!(g.timed_out && g.available() && g.options.is_empty());
        assert_eq!(g.unchecked.len(), 1);
    }

    #[test]
    fn a_refused_plan_gets_one_proven_side_or_none_to_click() {
        let side = |at: u64, m: &str| {
            let mut all = Picks::default();
            all.clashes.insert(at, (at + 4, m.into()));
            (m.to_string(), all)
        };
        let groups = || {
            [(4, ["Cloud", "Rain"]), (8, ["Mist", "Storm"])].map(|(at, mods)| Alternatives {
                unchecked: mods.iter().map(|m| side(at, m)).collect(),
                timed_out: true,
                ..Default::default()
            })
        };
        let mut g = groups();
        prove_one(&mut g, |p| p.clashes.values().any(|(_, m)| m == "Mist"));
        assert!(!g[0].available() && !g[0].timed_out && g[0].failed.len() == 2);
        assert_eq!((g[1].options.len(), g[1].unchecked.len()), (1, 1));
        // With nothing left to click, the search for patches to leave out runs.
        let mut g = groups();
        prove_one(&mut g, |_| false);
        assert!(g.iter().all(|g| !g.available() && !g.timed_out));
    }

    #[test]
    fn a_failed_group_keeps_only_the_individually_proven_places() {
        for patcher in [None, Some("Rain".to_string())] {
            let mut g = Alternatives {
                ranges: vec![(4, 8), (8, 12)],
                patcher,
                ..Default::default()
            };
            let mut all = Picks::default();
            for &(a, b) in &g.ranges {
                if let Some(m) = &g.patcher {
                    all.spots.insert((m.clone(), a), Winner::Patch);
                } else {
                    all.clashes.insert(a, (b, "Rain".into()));
                }
            }
            let later = Instant::now() + Duration::from_secs(1);
            let works =
                |p: &Picks| !p.clashes.contains_key(&4) && !p.spots.contains_key(&("Rain".into(), 4));
            g.check_side("Rain".into(), all, later, works);
            assert!(!g.available());
            g.check_places(later, works);
            assert!(g.available() && g.options.is_empty());
            assert_eq!(g.individual.len(), 1);
            let p = &g.individual[0].1;
            assert!(p.clashes.contains_key(&8) || p.spots.contains_key(&("Rain".into(), 8)));
        }
    }
    #[test]
    fn fallback_and_missing_spots_do_not_count_as_wins() {
        let mut p = Plan::default();
        let mut f = Fix::new("Patch");
        let mut picks = Picks::default();
        picks.spots.insert(("Patch".into(), 8), Winner::Patch);
        assert!(!followed(&p, &picks));
        f.spots.entry(8).or_default().winner = Some(Winner::Hook);
        p.fixes.push(f);
        assert!(!followed(&p, &picks));
        picks.spots.insert(("Patch".into(), 8), Winner::Hook);
        assert!(followed(&p, &picks));
        p.unresolved.push("failed".into());
        assert!(!checked(&p));
        p.unresolved.clear();
        p.fixes[0].blocked = Some("blocked".into());
        assert!(!followed(&p, &picks));
    }
}
