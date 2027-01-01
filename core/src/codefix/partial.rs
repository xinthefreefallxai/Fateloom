//! Keep the patches of an unsolved group exactly as the host sees them.
//! Only explicit player choices may take a mod's patch files out of play.
use super::*;
use crate::host::{kind, Kind};
mod omissions;
pub use omissions::{omission_choices, Omissions};
type Names = BTreeSet<String>;

pub(super) struct Request<'a> {
    pub scan: &'a Scan,
    pub root: &'a Path,
    pub ours: &'a [(u64, String, String)],
    pub build: Option<&'a str>,
    pub game: &'a Original,
    pub picks: &'a Picks,
}

fn subset(s: &Scan, excluded: &Names) -> Scan {
    let mut part = s.clone();
    part.patches.retain(|p| !excluded.contains(&p.mod_name));
    part.problems.retain(|e| {
        !s.incompatible_names
            .iter()
            .any(|(m, _, why)| excluded.contains(m) && why == e)
    });
    part.incompatible_names
        .retain(|(m, _, _)| !excluded.contains(m));
    part.patch_order.retain(|m| !excluded.contains(m));
    // Sites, DLLs and whole files still count. Never remove a hook to
    // simulate a patch choice.
    part
}
fn solved(p: &Plan) -> bool {
    p.refusal.is_none()
        && p.unseen.is_none()
        && unmet(p).is_none()
        && p.fixes.iter().all(|f| f.blocked.is_none())
        && p.odd.is_empty()
}
fn changed(p: &Plan) -> bool {
    !p.fixes.is_empty() || p.clashes.iter().any(|c| c.wins().is_some())
}

fn game_byte(g: &Original, a: u64) -> Option<u8> {
    if a < g.text_end() {
        return Some(g.word(a & !3)?.to_le_bytes()[a as usize & 3]);
    }
    if a < g.text_limit() {
        return Some(0);
    }
    let (lo, hi) = g.data_gap();
    if (lo..hi).contains(&a) {
        return Some(0);
    }
    g.code.data_parts.iter().enumerate().find_map(|(i, b)| {
        b.get(a.checked_sub(MAIN_BASE + g.code.parts.get(i + 1)?.0)? as usize)
            .copied()
    })
}

impl Original {
    /// Preview only. EmblemWeave can reject a file before looking for
    /// clashes between the other patches. Keep hooks and whole files.
    /// Recheck every proposed combination on the full scan before use.
    pub fn matching_patches(&self, scan: &Scan) -> Option<(BTreeSet<String>, Scan)> {
        if kind() != Kind::EmblemWeave || !self.clean() || !scan.keep_copies.is_empty() {
            return None;
        }
        let required = self.required_omissions(scan);
        (!required.is_empty()).then(|| {
            let remaining = subset(scan, &required);
            (required, remaining)
        })
    }

    fn required_omissions(&self, scan: &Scan) -> Names {
        scan
            .incompatible_names
            .iter()
            .filter(|(m, _, _)| scan.mods.contains(m))
            .map(|(m, _, _)| m.clone())
            .chain(
                scan
                    .patches
                    .iter()
                    .filter(|p| {
                        kind() == Kind::EmblemWeave
                            && !scan.patches.iter().any(|q| {
                                q.mod_name == p.mod_name
                                    && same_build(&q.build, &self.code.build)
                            })
                    })
                    .map(|p| p.mod_name.clone()),
            )
            .collect()
    }
}

impl Request<'_> {
    fn names(&self) -> Names {
        self.scan
            .patches
            .iter()
            .filter(|p| same_build(&p.build, &self.game.code.build))
            .map(|p| p.mod_name.clone())
            .chain(self.required())
            .collect()
    }
    fn try_without(&self, set: &Names) -> Plan {
        complete(
            &subset(self.scan, set),
            self.root,
            self.ours,
            self.build,
            Some(self.game),
            self.picks,
        )
    }

    // ObeliskChamber fefw_build.py:1652-1673. A previous owner of a
    // padding byte makes Set up skip the entire later patch set. For
    // ordinary writes restore the selected image through the last folder.
    // Accept neither technique until a full re-read agrees byte for byte.
    fn omit(&self, set: &Names) -> Option<Plan> {
        let mut p = self.try_without(set);
        if !solved(&p) {
            return None;
        }
        p.omitted = set.clone();
        let g = self.game;
        let apply = |p: &Plan| verify::apply(self.scan, self.root, p, g, self.ours).ok();
        let desired = std::mem::take(&mut p.checked);
        if kind() == Kind::ObeliskChamber {
            let (lo, hi) = g.data_gap();
            let cave =
                |a: u64| (g.text_end()..g.text_limit()).contains(&a) || (lo..hi).contains(&a);
            for m in set {
                if self.scan.whole.iter().any(|(n, _)| n == m) {
                    return None;
                }
                let mut candidates = Vec::new();
                for file in self
                    .scan
                    .patches
                    .iter()
                    .filter(|f| f.mod_name == *m && same_build(&f.build, &g.code.build))
                {
                    candidates.extend(flat(bytes(file)?.iter()).into_keys().filter(|&a| cave(a)));
                }
                if let Some(&a) = candidates.iter().min_by_key(|a| desired.contains_key(a)) {
                    p.guard.insert(a, desired.get(&a).copied().unwrap_or(0));
                }
            }
            let actual = apply(&p)?;
            for &a in actual.keys().chain(desired.keys()) {
                if actual.get(&a) == desired.get(&a) {
                    continue;
                }
                let v = desired.get(&a).copied().or_else(|| game_byte(g, a))?;
                if cave(a) {
                    p.guard.insert(a, v);
                } else {
                    p.corrections.insert(a, v);
                }
            }
        }
        let actual = apply(&p)?;
        for &a in actual.keys().chain(desired.keys()) {
            if actual.get(&a).copied() != desired.get(&a).copied().or_else(|| game_byte(g, a)) {
                return None;
            }
        }
        p.checked = actual;
        Some(p)
    }

    fn required(&self) -> Names {
        self.game.required_omissions(self.scan)
    }

    // Try an actual alternative with all other choices unchanged. A
    // second failure must never send the player back to the same choice.
    fn advice(&self, plan: &mut Plan) {
        let Some(reason) = &mut plan.refusal else {
            return;
        };
        if !reason.contains("still needs the code replaced") {
            return;
        }
        for c in &plan.clashes {
            for name in c.mods.iter().filter(|m| Some(*m) != c.winner.as_ref()) {
                let mut other = self.picks.clone();
                other.clashes.insert(c.at, (c.end, name.clone()));
                let alternative = complete(
                    self.scan,
                    self.root,
                    self.ours,
                    self.build,
                    Some(self.game),
                    &other,
                );
                if solved(&alternative)
                    && alternative
                        .clashes
                        .iter()
                        .any(|v| v.meets(c.at, c.end) && v.winner.as_ref() == Some(name))
                {
                    *reason = format!(
                        "{}. Choose {name} at 0x{:x} to keep both mods.",
                        reason.trim_end_matches(". Check the mods or switch one off."),
                        c.at
                    );
                    return;
                }
            }
        }
    }
    pub fn resolve(&self, mut original: Plan) -> Plan {
        self.advice(&mut original);
        if solved(&original) || !self.scan.keep_copies.is_empty() {
            return original;
        }
        let names = self.names();
        let picked = names
            .iter()
            .filter(|m| self.picks.omit.get(*m) == Some(&true))
            .cloned()
            .collect();
        if let Some(p) = self.selected(picked) {
            return p;
        }
        if !self.scan.incompatible_names.is_empty()
            || names.len() < 2
            || self
                .scan
                .whole
                .iter()
                .any(|(_, f)| f.file_name().is_some_and(|x| x == "main"))
        {
            return original;
        }
        // Locate a failing connected group by its original writes and
        // reads, then re-plan *all* surviving groups together. The final
        // footprint test includes new code, literals, relays and hooks.
        let Some(parts) = self.footprints() else {
            return original;
        };
        let mut issues = Vec::new();
        let mut rest = Names::new();
        for group in groups(&parts) {
            if group == names {
                return original;
            }
            let p = self.try_without(&names.difference(&group).cloned().collect());
            if !solved(&p) {
                let why = p
                    .refusal
                    .or(p.unseen)
                    .or_else(|| p.odd.into_values().next())
                    .or_else(|| p.fixes.into_iter().find_map(|f| f.blocked))
                    .unwrap_or_else(|| "An earlier choice cannot be applied.".into());
                let names = group.iter().cloned().collect::<Vec<_>>().join(", ");
                let why = why.strip_prefix(&format!("{names}: ")).unwrap_or(&why);
                issues.push(format!("{names} — {why}"));
                rest.extend(group);
            }
        }
        if rest.is_empty() || rest == names {
            return original;
        }
        let mut part = self.try_without(&rest);
        if !solved(&part) || !changed(&part) {
            return original;
        }
        let touched: BTreeSet<_> = part.checked.keys().map(|a| a & !3).collect();
        if rest.iter().any(|m| parts[m].overlaps(&touched)) {
            return original;
        }
        let g = self.game;
        // Eden and ObeliskChamber can play through a conflict. All
        // unresolved bytes must have the exact outcome of the unaided
        // load, including any whole-mod skip, in the final load order.
        {
            let before = Plan {
                build: g.code.build.clone(),
                ..Default::default()
            };
            let raw = verify::apply(self.scan, self.root, &before, g, self.ours);
            if let Ok(raw) = raw {
                let Ok(actual) = verify::apply(self.scan, self.root, &part, g, self.ours) else {
                    return original;
                };
                let mut expected = part.checked.clone();
                for (a, x) in raw {
                    if rest.iter().any(|m| parts[m].writes.contains(&(a & !3))) {
                        expected.insert(a, x);
                    }
                }
                if actual != expected {
                    return original;
                }
                part.checked = actual;
            } else if kind() != Kind::FefwRecomp
                || verify::apply(self.scan, self.root, &part, g, self.ours).is_ok()
            {
                // Do not turn a stopped build into one running an unchecked
                // group. For EmblemWeave even an error here is inconclusive:
                // patches.rs:1464-1517 can write bytes our verifier rejects.
                return original;
            }
        }
        part.unresolved = issues;
        part.unresolved_mods = rest;
        // Keep open choices available to the app. Only unresolved clashes
        // with no emitted writes are safe to append.
        part.clashes.extend(original.clashes.drain(..).filter(|c| {
            c.pick.is_none()
                && c.wins().is_none()
                && c.mods.iter().all(|m| part.unresolved_mods.contains(m))
        }));
        part
    }

    fn footprints(&self) -> Option<BTreeMap<String, Footprint>> {
        let mut parts = BTreeMap::new();
        for m in self.names() {
            let mut b = Bytes::new();
            for p in self
                .scan
                .patches
                .iter()
                .filter(|p| p.mod_name == m && same_build(&p.build, &self.game.code.build))
            {
                b.extend(flat(bytes(p)?.iter()));
            }
            let graph = gaps::Graph::read(&b, self.game);
            let mut footprint = Footprint {
                writes: b.keys().map(|a| a & !3).collect(),
                reads: graph.references,
                pages: graph.pages,
            };
            for (&a, &w) in &graph.words {
                if let Some(t) = arm::reach(w, a) {
                    footprint.reads.extend(
                        (0..gaps::literal_words(w).max(1)).map(|i| (t & !3) + i as u64 * 4),
                    );
                }
                if arm::goes_on(w) {
                    footprint.reads.insert(a + 4);
                }
            }
            // Two halves of a possible data pointer belong together.
            for (&a, _) in b.range(self.game.text_limit()..) {
                footprint.reads.extend(((a - 7) & !3..=a + 7).step_by(4));
            }
            parts.insert(m, footprint);
        }
        Some(parts)
    }
}

fn groups(parts: &BTreeMap<String, Footprint>) -> Vec<Names> {
    let mut remaining: Names = parts.keys().cloned().collect();
    let mut result = Vec::new();
    while let Some(m) = remaining.pop_first() {
        let mut group = Names::from([m.clone()]);
        let mut q = vec![m];
        while let Some(a) = q.pop() {
            let joined = remaining
                .iter()
                .filter(|b| parts[&a].touches(&parts[*b]))
                .cloned()
                .collect::<Vec<_>>();
            for b in joined {
                remaining.remove(&b);
                group.insert(b.clone());
                q.push(b);
            }
        }
        result.push(group);
    }
    result
}

struct Footprint {
    writes: BTreeSet<u64>,
    reads: BTreeSet<u64>,
    pages: BTreeSet<u64>,
}
impl Footprint {
    fn overlaps(&self, words: &BTreeSet<u64>) -> bool {
        !self.writes.is_disjoint(words)
            || !self.reads.is_disjoint(words)
            || words.iter().any(|a| self.pages.contains(&(a & !4095)))
    }
    fn touches(&self, other: &Self) -> bool {
        self.overlaps(&other.writes) || other.overlaps(&self.writes)
    }
}

/// Only offer verified solutions. This search can involve several plans,
/// so callers need it only while displaying a refusal or partial result.
pub fn smallest_omission(
    s: &Scan,
    root: &Path,
    ours: &[(u64, String, String)],
    build: Option<&str>,
    game: &Original,
    picks: &Picks,
) -> Option<BTreeSet<String>> {
    omission_choices(s, root, ours, build, game, picks)
        .choices
        .into_iter()
        .next()
}

impl Plan {
    /// The byte image checked against the original patches, for independently
    /// testing a complete plan without installing the files.
    pub fn checked_image(&self) -> Option<&BTreeMap<u64, u8>> {
        (solved(self) && self.unresolved.is_empty() && !self.checked.is_empty())
            .then_some(&self.checked)
    }

    /// Messages for both the app and command line. Patches are the only
    /// part this choice controls, even when a DLL expects the patch.
    pub fn notices(&self) -> Vec<String> {
        let mut lines: Vec<_> = self
            .skipped
            .iter()
            .map(|(m, reason)| format!("{m} — {reason}"))
            .collect();
        for m in &self.omitted {
            lines.push(format!("This plan leaves out all code patches from {m}, including changes outside the clash. Its tables, DLLs and hooks stay enabled. If they need these patches, switch off the entire mod."));
        }
        if !self.unresolved.is_empty() {
            let effect=match kind() {
                Kind::ObeliskChamber=>"Set up still skips mods that overlap its hooks or another mod's added code. The remaining patches apply in order.",
                Kind::YuzuFamily=>"The emulator still applies the later patch over the earlier one. A jump can run the wrong code.",
                _=>"The build can still stop until you settle these patches.",
            };
            lines.push(format!("Partial code merge. {effect} Switch off one of the conflicting mods or choose which code to leave out."));
            lines.extend(self.unresolved.iter().cloned());
        }
        lines
    }
}
