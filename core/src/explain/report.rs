use super::*;
use crate::{arm, clash};

/// Other edits within one verified function, including disjoint patches
/// missed by a byte-overlap report. No padding or guessed last function.
impl Context<'_> {
    pub fn functions(&self) -> Vec<Explanation> {
        let Some(g) = self.game.filter(|g| g.clean()) else {
            return vec![];
        };
        let mut by = BTreeMap::<u64, BTreeMap<&str, Vec<(u64, &str)>>>::new();
        for (m, b) in &self.patches {
            let mut last = None;
            for a in b.keys().map(|a| a & !3) {
                if last == Some(a) {
                    continue;
                }
                last = Some(a);
                let Some((start, _)) = g.padding().function(a) else {
                    continue;
                };
                let own = g.word(a);
                if clash::word(b, own, a).flatten() != own {
                    by.entry(start)
                        .or_default()
                        .entry(m)
                        .or_default()
                        .push((a, "patch"));
                }
            }
        }
        for m in &self.report.code_mods {
            for h in &m.hooks {
                if let Some((start, _)) = g.padding().function(h.addr) {
                    by.entry(start)
                        .or_default()
                        .entry(&m.name)
                        .or_default()
                        .push((h.addr, &h.kind));
                }
            }
        }
        let mut out = vec![];
        for (start, mods) in by {
            if mods.len() < 2 {
                continue;
            }
            // At an overlapping address the more specific reports (or a
            // refusal) apply. Don't tell players to choose between matches.
            let mut addresses = BTreeSet::new();
            if mods.values().flatten().any(|(a, _)| !addresses.insert(*a)) {
                continue;
            }
            let mut e=self.explanation(start,"Different places in one function. They don't overwrite each other here, but one change may affect the other.");
            for (m, edits) in &mods {
                if edits.iter().any(|(_, k)| *k == "entryhook") {
                    e.together=format!("If {} takes over the function, other changes inside it don't run that time.",plain(m));
                }
            }
            for (m, edits) in mods {
                let patches: Vec<_> = edits
                    .iter()
                    .filter(|x| x.1 == "patch")
                    .map(|x| x.0)
                    .collect();
                if !patches.is_empty() {
                    let mut change = self.patch_change(m, &patches, &mut e.details);
                    change.loss.clear();
                    e.changes.push(change);
                    for &a in &patches {
                        let own = g.word(a);
                        if let (Some(old), Some(new)) =
                            (own, clash::word(&self.patches[m], own, a).flatten())
                        {
                            e.details.push(format!(
                                "{} 0x{a:x}  {} → {}",
                                plain(m),
                                arm::text(old, a),
                                arm::text(new, a)
                            ));
                        }
                    }
                }
                for (a, k) in edits.into_iter().filter(|x| x.1 != "patch") {
                    e.changes.push(self.hook(m, k, a));
                    e.details.push(format!("{} {k} 0x{a:x}", plain(m)));
                }
            }
            out.push(e)
        }
        out
    }

    /// code::scan intentionally omits DLLs on emulators, including when
    /// the player has installed a mixed DLL and table mod. This describes
    /// the host capability without claiming a specific DLL is installed.
    pub fn dll_notice(kind: crate::host::Kind) -> Option<&'static str> {
        use crate::host::Kind;
        matches!(kind,Kind::YuzuFamily|Kind::Ryujinx).then_some(
            "DLL mods only work on PC recompilations. Their DLL changes won't run on this emulator."
        )
    }

    /// Shared by the CLI and the app. The technical view is optional
    /// because a pair of hook lists can share thousands of sites.
    pub fn code_report(
        &self,
        root: &Path,
        build: Option<&str>,
        plan: &Plan,
        picks: &super::super::Picks,
        details: bool,
    ) -> CodeReport {
        let mut questions = self.code_questions(root, build, plan, picks);
        if let Some(msg) = Self::dll_notice(crate::host::kind()) {
            questions.insert(0, Question::new(State::Note, msg.into()));
        }
        let mut missed = BTreeSet::new();
        for ((m, a), w) in &picks.spots {
            let spot = plan
                .fixes
                .iter()
                .find(|f| &f.mod_name == m && f.blocked.is_none())
                .and_then(|f| f.spots.get(a));
            if spot.and_then(|s| s.winner) != Some(*w) {
                let label = if !self.scan.mods.contains(m) {
                    "a mod no longer active".into()
                } else if *w == Winner::Patch {
                    format!("{}'s patch", plain(m))
                } else {
                    format!("the hooks over {}'s patch", plain(m))
                };
                missed.insert(label);
            }
        }
        for (&a, (end, m)) in &picks.clashes {
            if !m.is_empty()
                && !plan.clashes.iter().any(|c| {
                    c.meets(a, *end) && c.pick.as_ref() == Some(m) && c.winner.as_ref() == Some(m)
                })
            {
                missed.insert(if self.scan.mods.contains(m) {
                    plain(m)
                } else {
                    "a mod no longer active".into()
                });
            }
        }
        for which in missed {
            questions.insert(0,Question::new(State::Unchecked,format!("Your pick of {which} can't be used here. Check the current choices under --details.")));
        }
        let mut report = CodeReport {
            questions,
            ..Default::default()
        };
        if !details {
            return report;
        }
        report.hooks = self
            .hook_notes
            .iter()
            .map(|((m, at, k), words)| ((m.to_string(), k.to_string(), *at), words.clone()))
            .collect();
        report.diagnostics = plan
            .refusal
            .iter()
            .chain(&plan.unresolved)
            .chain(&plan.unseen)
            .chain(plan.odd.values())
            .chain(plan.fixes.iter().filter_map(|f| f.blocked.as_ref()))
            .map(|s| super::shorten(s, 600))
            .collect();
        if decision::checked(plan) {
            for f in &plan.fixes {
                if let Some(m) = &f.moved {
                    if m.from != m.to {
                        report.diagnostics.push(format!(
                            "{} moves from 0x{:x} to 0x{:x}.",
                            plain(&f.mod_name),
                            m.from,
                            m.to
                        ))
                    }
                }
            }
        }
        for c in &plan.clashes {
            report.places.push(self.clash(c))
        }
        for f in &plan.fixes {
            if f.blocked.is_some() {
                continue;
            }
            for &a in f.spots.keys() {
                if let Some(e) = self.spot(f, a) {
                    report.places.push(e)
                }
            }
        }
        if !decision::checked(plan) {
            for e in &mut report.places {
                e.together = "Original changes at this place. The plan isn't settled.".into();
                for change in &mut e.changes {
                    change.loss.clear();
                }
            }
        }
        report
            .places
            .extend(self.report.shared_sites.iter().map(|s| self.shared(s)));
        report.places.extend(self.functions());
        report
    }

    pub fn print_clues(&self, m: &str, details: bool) {
        if let Some(d) = self.descriptions.get(m) {
            println!("    Mod author's words — “{d}”")
        }
        for dll in self.dlls.get(m).into_iter().flatten() {
            let mut hints: Vec<_> = dll
                .keys
                .iter()
                .chain(&dll.mentions)
                .map(String::as_str)
                .collect();
            if hints.is_empty() {
                continue;
            }
            if !details && hints.len() > 4 {
                hints.truncate(4);
                hints.push("…")
            }
            println!(
                "    {} mentions {}. These are clues only.",
                dll.file,
                hints.join(", ")
            );
        }
    }
}

#[derive(Default, Debug)]
pub struct CodeReport {
    pub questions: Vec<CodeQuestion>,
    pub diagnostics: Vec<String>,
    pub places: Vec<Explanation>,
    /// What the authors write about their hooks, by mod, kind and place.
    pub hooks: BTreeMap<(String, String, u64), String>,
}
impl CodeReport {
    pub fn print(&self, details: bool) {
        for q in &self.questions {
            for line in q.lines(details) {
                println!("  {line}")
            }
        }
        if details {
            for d in &self.diagnostics {
                println!("  {d}")
            }
            for e in &self.places {
                e.print(true)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Kind;

    #[test]
    fn emulator_notice_does_not_require_an_entry_in_the_filtered_dll_list() {
        assert!(Context::dll_notice(Kind::YuzuFamily)
            .unwrap()
            .contains("emulator"));
        assert!(Context::dll_notice(Kind::ObeliskChamber).is_none());
    }
}
