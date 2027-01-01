use super::*;

pub struct Patches {
    pub(super) game: Option<codefix::Original>,
    pub plan: codefix::Plan,
    pub state: Result<codefix::State, String>,
    pub summary: explain::CodeReport,
    pub notes: Vec<String>,
    pub details: Vec<String>,
    pub omissions: Vec<String>,
    pub omission_hint: String,
    pub alternatives: Vec<Vec<String>>,
    /// The unsaved answers this plan was made with.
    pub(super) asked: codefix::Picks,
    /// Those of them whose clash is still there.
    pub(super) live: codefix::Picks,
    /// Why the last click on an unchecked choice was taken back.
    pub declined: Option<String>,
}

pub(super) fn plan(
    s: &Settings,
    p: &Picks,
    v: &version::Report,
    progress: Option<&dyn Fn(&str)>,
) -> Result<Patches, String> {
    v.check()?;
    let root = s.mods_root();
    let scan = &v.code;
    let places = movehook::own_mains(&s.dump().roots, s.game_dir());
    // Even one patch can require a correction on EmblemWeave. A plan
    // without the clean code can refuse before it discovers any fixes.
    let game = if scan.patches.is_empty() && scan.sites.is_empty() && scan.incompatible_names.is_empty() {
        None
    } else {
        codefix::Original::find(&places, v.game.build_id.as_deref(), scan, &root)
    };
    plan_with(s, p, v, progress, game)
}

pub(super) fn plan_with(
    s: &Settings,
    p: &Picks,
    v: &version::Report,
    progress: Option<&dyn Fn(&str)>,
    game: Option<codefix::Original>,
) -> Result<Patches, String> {
    v.check()?;
    let root = s.mods_root();
    let scan = &v.code;
    let build = v.game.build_id.clone().or_else(|| build_of_mods(scan));
    let (ours, sites) = s.game_sites(build.as_deref())?;
    let mut picks = codefix::saved_picks(&root);
    let saved = picks.clone();
    picks.extend(&p.code);
    let mut plan = codefix::plan(scan, &root, &ours, build.as_deref(), game.as_ref(), &picks);
    let mut live = p.code.clone();
    if !explain::followed(&plan, &live) {
        // A clash can end when a mod changes or is left out. The answer
        // waits for it then.
        let mut left_out = saved.clone();
        left_out.extend(&codefix::Picks { clashes: Default::default(), spots: Default::default(), ..p.code.clone() });
        let bare = codefix::plan(scan, &root, &ours, build.as_deref(), game.as_ref(), &left_out);
        live.clashes.retain(|&at, (end, m)| {
            !scan.mods.contains(m) || bare.clashes.iter().any(|c| c.meets(at, *end) && (m.is_empty() || c.mods.contains(m)))
        });
        live.spots.retain(|(m, at), _| {
            !scan.mods.contains(m) || bare.fixes.iter().any(|f| f.mod_name == *m && f.spots.contains_key(at))
        });
        if live != p.code {
            picks = saved;
            picks.extend(&live);
            plan = codefix::plan(scan, &root, &ours, build.as_deref(), game.as_ref(), &picks);
        }
    }
    let state = if !scan.keep_copies.is_empty() {
        Err(scan.keep_copies.join("\n"))
    } else if let Some(e) = &plan.refusal {
        Err(e.clone())
    } else if let Some(e) = incomplete(s.host, &plan, &p.code) {
        Err(e)
    } else if !explain::followed(&plan, &live) {
        Err("These code choices no longer work together. Clear your unsaved choices or check the mods again.".into())
    } else {
        codefix::state(scan, &root, &plan)
    };

    // The report already describes skips, omissions and partial repairs.
    // Keep scan problems and unused winner choices separate from it.
    let mut notes = Vec::new();
    notes.extend(scan.problems.iter().cloned());
    let mut details = Vec::new();
    let mut summary = explain::CodeReport::default();
    let mut alternatives = Vec::new();
    let mut omission_hint = String::new();
    if let Some(progress) = progress {
        if let Err(why) = &state {
            if plan.clashes.iter().any(|c| c.winner.is_none()) {
                progress("Choose which mod should win");
            } else {
                progress(explain::refusal(&plan).as_deref().unwrap_or(why));
            }
        } else if let Some(why) = plan.unresolved.first() {
            progress(why);
        }
        let build = build.as_deref();
        let describe = |scan: &code::Scan, plan: &codefix::Plan, picks: &codefix::Picks| {
            let report = code::report(scan, build, &Default::default(), &ours);
            explain::Context::new(&root, scan, game.as_ref(), &report, &ours)
                .code_report(&root, build, plan, picks, true)
        };
        // EmblemWeave rejects incompatible patches before comparing the rest.
        // Show the independent winner question too. The projected scan is
        // never passed to the writer and a winner never grants an omission.
        let paired = game
            .as_ref()
            .filter(|_| plan.refusal.is_some())
            .and_then(|g| g.matching_patches(scan))
            .and_then(|(required, remaining)| {
                let mut winners = picks.clone();
                winners.omit.clear();
                winners.prefer.clear();
                let trial = codefix::plan(&remaining, &root, &ours, build, game.as_ref(), &winners);
                if trial.clashes.is_empty() {
                    return None;
                }
                let mut questions = describe(&remaining, &trial, &winners);
                let mut together = winners.clone();
                together.extend(&codefix::Picks {
                    omit: required.iter().map(|m| (m.clone(), true)).collect(),
                    ..Default::default()
                });
                let works = |o: &explain::OptionText<codefix::Picks>| {
                    let mut both = together.clone();
                    both.extend(&o.apply);
                    let checked = codefix::plan(scan, &root, &ours, build, game.as_ref(), &both);
                    checked.omitted == required && explain::followed(&checked, &o.apply)
                };
                let mut found = false;
                for q in &mut questions.questions {
                    if q.state != explain::State::Omission {
                        q.options.retain(works);
                        q.individual.retain(works);
                        found |= actionable(q);
                    }
                }
                if !found {
                    return None;
                }
                questions.questions.retain(|q| q.state != explain::State::Omission);
                let names: Vec<_> = required.into_iter().collect();
                alternatives.push(names);
                omission_hint = if trial.refusal.is_none() {
                    "To use the winner below, leave out these incompatible patches."
                } else if required_selected(&picks, &alternatives[0]) {
                    "Leaving these patches out isn’t enough. Choose a winner below too."
                } else {
                    "EmblemWeave also needs a winner below."
                }
                .into();
                Some(questions)
            });
        summary = paired.unwrap_or_else(|| describe(scan, &plan, &picks));
        if plan.refusal.is_none() {
            notes.extend(codefix::unused_picks(&root, &plan));
        }
        summary.questions.retain(|q| {
            if q.state != explain::State::Omission {
                // The command-line lead-in has no content or actions of its own.
                return q.state != explain::State::Choice || actionable(q);
            }
            omission_hint = q.subject.clone();
            if !q.reason.is_empty() {
                omission_hint.push(' ');
                omission_hint.push_str(&q.reason);
            }
            for option in &q.options {
                let names = option
                    .apply
                    .omit
                    .iter()
                    .filter_map(|(m, yes)| yes.then_some(m.clone()))
                    .collect::<Vec<_>>();
                if !names.is_empty() && !alternatives.contains(&names) {
                    alternatives.push(names);
                }
            }
            false
        });
        // A successful answer clears the refusal and therefore the question.
        // Still allow switching to another checked answer from the same read.
        if alternatives.is_empty() && !plan.omitted.is_empty() && p.alternatives.len() > 1 {
            alternatives.clone_from(&p.alternatives);
            omission_hint = "Choosing a different option replaces the previous one.".into();
        }
        if !alternatives.is_empty() {
            // The concrete refusal and checked actions replace the general
            // fallback advice. Keep specific warnings about earlier picks.
            summary.questions.retain(|q| {
                !(q.state == explain::State::Unchecked && q.subject.starts_with("Fateloom couldn't check that "))
            });
        }
        for q in &mut summary.questions {
            for o in &mut q.individual {
                if let Some(at) = o
                    .apply
                    .clashes
                    .keys()
                    .next()
                    .or_else(|| o.apply.spots.keys().next().map(|(_, at)| at))
                {
                    o.effect = format!("At 0x{at:x} — {}", o.effect);
                }
            }
            q.details
                .retain(|s| !s.starts_with("--win ") && !s.starts_with("One place only —"));
        }
        if let Err(problem) = &state {
            details.push(problem.clone());
        }
        summary
            .questions
            .sort_by_key(|q| q.options.is_empty() && q.individual.is_empty());
        if !sites.is_empty() && (!scan.sites.is_empty() || !scan.patches.is_empty()) {
            notes.push(sites)
        }
        match s.hook_check(scan) {
            Err(e) => notes.push(e),
            Ok((hooks, more)) => {
                notes.extend(more);
                for hook in hooks {
                    let what = match hook.verdict {
                        Verdict::Fine => "No change here.".to_owned(),
                        Verdict::Changed(by) => format!("{} changes this place.", by.join(" and ")),
                        Verdict::Gone => "Couldn’t find this place in your game.".into(),
                        Verdict::Moved(to) => format!("Moved to 0x{to:x} in your game."),
                        Verdict::OtherVersion => "Made for another game version.".into(),
                    };
                    details.push(format!("{} · {}  0x{:x} · {what}", hook.mod_name, hook.at, hook.addr));
                }
            }
        }
        for e in &summary.places {
            details.push(format!(
                "{}  0x{:x} · {}",
                e.subject.as_deref().unwrap_or("Game code"),
                e.at,
                e.together
            ));
            details.extend(
                e.changes
                    .iter()
                    .map(|c| format!("{} · {} {}", c.name, c.effect, c.loss)),
            );
            details.extend(e.details.iter().cloned());
        }
        details.extend(
            summary
                .diagnostics
                .iter()
                .skip(usize::from(plan.refusal.is_some()))
                .cloned(),
        );
        let mut seen = BTreeSet::new();
        notes.retain(|line| !plan.refusal.as_ref().is_some_and(|why| why.contains(line)) && seen.insert(line.clone()));
        details.retain(|line| seen.insert(line.clone()));
    }
    let omissions = picks
        .omit
        .iter()
        .filter_map(|(m, yes)| yes.then_some(m.clone()))
        .collect();
    Ok(Patches {
        game,
        plan,
        state,
        summary,
        notes,
        details,
        omissions,
        alternatives,
        omission_hint,
        asked: p.code.clone(),
        live,
        declined: None,
    })
}

fn incomplete(host: Choice, plan: &codefix::Plan, requested: &codefix::Picks) -> Option<String> {
    if host == Choice::EmblemWeave && !plan.unresolved.is_empty() {
        return Some(format!(
            "EmblemWeave can’t safely use only part of this repair. {}",
            plan.unresolved.join(" ")
        ));
    }
    // Redundant leave-out requests are harmless. The report explains
    // which were unnecessary. Never continue after a failed re-inclusion.
    requested.omit.iter().find_map(|(name, &omit)| {
        (!omit && plan.omitted.contains(name))
            .then(|| format!("Couldn’t include the patches from {name} again. Check the other choices."))
    })
}

fn required_selected(picks: &codefix::Picks, names: &[String]) -> bool {
    names.iter().all(|m| picks.omit.get(m) == Some(&true))
}

fn actionable(q: &explain::CodeQuestion) -> bool {
    !q.options.is_empty() || !q.individual.is_empty()
}

impl Patches {
    /// Whether the plan `now` refused a choice clicked in this one. Where
    /// other places still need an answer, an open plan is no refusal.
    pub(super) fn declines(&self, now: &Patches) -> bool {
        now.refuses(&self.asked, self.state.is_ok())
    }

    /// The same, where only the earlier answers are left to compare with.
    pub(crate) fn refuses(&self, old: &codefix::Picks, worked: bool) -> bool {
        let now = self;
        let new = &now.asked;
        let clicked = new.clashes.iter().any(|(k, v)| old.clashes.get(k) != Some(v))
            || new.spots.iter().any(|(k, v)| old.spots.get(k) != Some(v));
        clicked
            && now.state.is_err()
            && (worked
                || !explain::followed(&now.plan, &now.live)
                || !now.needs_winner() && !now.needs_omission())
    }

    pub(crate) fn before(&self) -> (codefix::Picks, bool) {
        (self.asked.clone(), self.state.is_ok())
    }

    /// Keep this plan and don't offer the refused choice again.
    pub(super) fn decline(&mut self, now: Patches) {
        let within = |a: &codefix::Picks, b: &codefix::Picks| {
            a.clashes.iter().all(|(k, v)| b.clashes.get(k) == Some(v))
                && a.spots.iter().all(|(k, v)| b.spots.get(k) == Some(v))
        };
        let (old, new) = (&self.asked, &now.asked);
        let tried = |o: &explain::OptionText<codefix::Picks>| within(&o.apply, new) && !within(&o.apply, old);
        let mut names = BTreeSet::new();
        for q in &mut self.summary.questions {
            for o in q.options.iter().chain(&q.individual).filter(|o| tried(o)) {
                names.insert(o.name.clone());
            }
            q.options.retain(|o| !tried(o));
            q.individual.retain(|o| !tried(o));
        }
        let who = names.into_iter().collect::<Vec<_>>().join(" and ");
        self.declined = Some(if who.is_empty() {
            "That choice can’t be used with your other mods. Your earlier choices are back.".into()
        } else {
            format!("{who} can’t win here with your other mods. Your earlier choices are back.")
        });
        if let Err(why) = &now.state {
            self.details.push(why.clone());
        }
        self.game = now.game;
    }

    pub fn refusal(&self) -> Option<String> {
        let problem = self.state.as_ref().err()?;
        if self.needs_omission() {
            return Some("Can't combine all these code changes. Choose below which patches to leave out.".into());
        }
        if self.needs_winner() {
            return None; // The link beside Weave already asks for the winner.
        }
        Some(explain::refusal(&self.plan).unwrap_or_else(|| problem.clone()))
    }

    pub fn needs_winner(&self) -> bool {
        self.state.is_err()
            && self
                .summary
                .questions
                .iter()
                .any(|q| actionable(q) && q.current.is_none())
    }

    pub fn needs_omission(&self) -> bool {
        self.state.is_err() && !self.alternatives.is_empty() && !self.alternatives.contains(&self.omissions)
    }

    pub fn partial(&self) -> bool {
        !self.plan.unresolved.is_empty()
            || !self.plan.skipped.is_empty()
            || !self.plan.omitted.is_empty()
            || self.plan.unseen.is_some()
            || !self.plan.odd.is_empty()
            || self.plan.fixes.iter().any(|f| f.blocked.is_some())
    }

    pub fn write(&self, root: &Path, scan: &code::Scan) -> Result<Outcome, String> {
        use codefix::State::*;
        let mut notes = vec![];
        let mut message = match self.state.clone()? {
            None => "No code copies needed.".into(),
            Current => "The code copies were already up to date.".into(),
            Needed | Outdated => {
                let (state, changes) = codefix::write_with_notes(scan, root, &self.plan)?;
                notes = changes;
                if state == Current {
                    format!("Wrote the code copies. {}", host::after_code_change())
                } else {
                    format!("Removed obsolete code copies. {}", host::after_code_change())
                }
            }
        };
        let partial = self.partial() || !scan.problems.is_empty();
        if partial {
            message.push_str(" Some code changes were left out or couldn't be checked. See Code and hooks.");
        }
        Ok(Outcome::with_notes(message, notes, !partial))
    }
}

#[test]
fn block_unresolved_emblem_repairs_and_failed_reinclusion() {
    let mut plan = codefix::Plan::default();
    let mut picks = codefix::Picks::default();
    plan.unresolved.push("Cloud and Rain collide.".into());
    assert!(incomplete(Choice::EmblemWeave, &plan, &picks)
        .unwrap()
        .contains("Cloud"));
    assert!(incomplete(Choice::FefwRecomp, &plan, &picks).is_none());
    plan.unresolved.clear();
    picks.omit.insert("Rain".into(), true);
    assert!(incomplete(Choice::EmblemWeave, &plan, &picks).is_none());
    plan.omitted.insert("Rain".into());
    picks.omit.insert("Rain".into(), false);
    assert!(incomplete(Choice::EmblemWeave, &plan, &picks).unwrap().contains("Rain"));
}
