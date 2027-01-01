//! Checked plans become player decisions. No raw planner diagnostics in a summary.
use super::*;
use crate::{
    codefix::{self, Picks},
    host::{self, Kind},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Note,
    Works,
    Choice,
    Fixed,
    Refused,
    Unchecked,
    Partial,
    Omission,
}

#[derive(Debug)]
pub struct OptionText<T> {
    pub name: String,
    pub effect: String,
    pub cost: String,
    pub apply: T,
}

#[derive(Debug)]
pub struct Question<T> {
    pub state: State,
    pub subject: String,
    pub options: Vec<OptionText<T>>,
    /// Independently tested exceptions to a group result. Never apply as a batch.
    pub individual: Vec<OptionText<T>>,
    pub current: Option<String>,
    pub by_load_order: bool,
    pub reason: String,
    pub details: Vec<String>,
}

impl<T> Question<T> {
    pub(super) fn new(state: State, subject: String) -> Self {
        Self {
            state,
            subject,
            options: vec![],
            individual: vec![],
            current: None,
            by_load_order: false,
            reason: String::new(),
            details: vec![],
        }
    }
    pub fn lines(&self, details: bool) -> Vec<String> {
        let mut lines = vec![self.subject.clone()];
        for (i, o) in self.options.iter().enumerate() {
            let action = if self.state == State::Omission && i > 0 {
                "Or use"
            } else if !self.individual.is_empty() {
                "Across all places —"
            } else if self.state == State::Fixed {
                if self.current.as_ref() == Some(&o.name) {
                    "Used here —"
                } else {
                    "Only checked option —"
                }
            } else {
                "Use"
            };
            // Truncating an omission command can leave out one of the
            // required arguments. Its individual names are sanitized below.
            let name = if self.state == State::Omission {
                o.name.clone()
            } else {
                plain(&o.name)
            };
            lines.push(
                format!("  {action} {name} — {} {}", o.effect, o.cost)
                    .trim_end()
                    .to_owned(),
            );
        }
        if let Some(m) = self
            .current
            .as_ref()
            .filter(|m| self.state != State::Fixed || !self.options.iter().any(|o| &o.name == *m))
        {
            lines.push(format!(
                "  Used now{} — {}",
                if self.by_load_order {
                    " by load order"
                } else {
                    ""
                },
                plain(m)
            ))
        }
        if !self.reason.is_empty() {
            lines.push(format!("  {}", self.reason))
        }
        if details {
            lines.extend(self.details.iter().map(|l| format!("  {l}")));
        }
        lines
    }
}
pub type CodeQuestion = Question<Picks>;

fn places(k: usize) -> String {
    format!("{k} place{}", if k == 1 { "" } else { "s" })
}
fn names(ms: &[String]) -> String {
    ms.iter()
        .map(|m| plain(m))
        .collect::<Vec<_>>()
        .join(" and ")
}
fn quotes(notes: &BTreeSet<String>) -> String {
    let mut words = notes
        .iter()
        .take(4)
        .map(|n| format!("“{}”", n.replace('_', " ")))
        .collect::<Vec<_>>()
        .join(", ");
    if notes.len() > 4 {
        words.push_str(&format!(" and {} more", notes.len() - 4))
    }
    words
}

pub(super) fn program() -> &'static str {
    match host::kind() {
        Kind::ObeliskChamber => "ObeliskChamber",
        Kind::FefwRecomp => "fefw-recomp",
        Kind::EmblemWeave => "EmblemWeave",
        _ => "the emulator",
    }
}

impl Context<'_> {
    fn changes(&self, m: &str) -> Vec<(u64, u64)> {
        let mut out: Vec<(u64, u64)> = vec![];
        if let (Some(g), Some(b)) = (self.game, self.patches.get(m)) {
            for a in b.keys().map(|a| a & !3).collect::<BTreeSet<_>>() {
                let own = g.word(a);
                if own.is_none() || g.addition(a) || crate::clash::word(b, own, a).flatten() == own
                {
                    continue;
                }
                match out.last_mut() {
                    Some(r) if r.1 == a => r.1 += 4,
                    _ => out.push((a, a + 4)),
                }
            }
        }
        out
    }
    fn describe_group(&self, g: &Alternatives) -> CodeQuestion {
        let mut q = Question::new(
            if g.timed_out && g.options.is_empty() {
                State::Unchecked
            } else if g.options.len() > 1 || g.timed_out {
                State::Choice
            } else {
                State::Fixed
            },
            format!(
                "{} change the same part of the game ({}).",
                names(&g.mods),
                places(g.ranges.len())
            ),
        );
        q.current = g.current.clone();
        q.by_load_order = g.by_load_order;
        let mut hooks = BTreeSet::new();
        let mut warning = false;
        for m in g.mods.iter().skip(1).filter(|_| g.patcher.is_some()) {
            for &(a, _) in &g.ranges {
                for k in self.kinds(m, a) {
                    hooks.extend(self.hook(m, k, a).author);
                    warning |= self.weak_mid(k, a) && !self.kinds(m, a).contains(&"entryhook");
                }
            }
        }
        for (m, p) in &g.options {
            let keep_hooks = p.spots.values().next() == Some(&Winner::Hook);
            let words = if keep_hooks {
                hooks.clone()
            } else {
                g.ranges
                    .iter()
                    .flat_map(|&(a, b)| {
                        self.comments
                            .range((m.clone(), a)..(m.clone(), b))
                            .map(|(_, v)| v.clone())
                    })
                    .collect()
            };
            let mut effect = if words.is_empty() {
                "Its files don't say what it changes here.".to_owned()
            } else {
                format!("{}.", quotes(&words))
            };
            if keep_hooks && warning {
                effect.push_str(" The program normally skips this kind of hook on the first step. Keeping it may give up the patch for nothing.");
            }
            let cost = if g.patcher.is_some() && !keep_hooks {
                format!("What the hooks from {} do here won't run.", names(&g.mods[1..]))
            } else {
                g.mods
                    .iter()
                    .filter(|n| {
                        if keep_hooks {
                            Some(*n) == g.patcher.as_ref()
                        } else {
                            *n != m
                        }
                    })
                    .map(|n| {
                        let all = self.changes(n);
                        let lost = all
                            .iter()
                            .filter(|r| g.ranges.iter().any(|s| s.0 < r.1 && r.0 < s.1))
                            .count();
                        if lost == 0 {
                            format!("{} gives way where the patches differ.", plain(n))
                        } else {
                            format!(
                                "{} loses {} of its {} code changes.",
                                plain(n),
                                lost,
                                all.len()
                            )
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            q.options.push(OptionText {
                name: m.clone(),
                effect,
                cost,
                apply: p.clone(),
            });
            let mut args = vec![];
            for ((n, a), w) in &p.spots {
                args.push(format!(
                    "--win \"{}@0x{a:x}={}\"",
                    plain(n),
                    if *w == Winner::Patch { "patch" } else { "hook" }
                ))
            }
            for (a, (_, n)) in &p.clashes {
                args.push(format!("--win \"{}@0x{a:x}\"", plain(n)))
            }
            q.details.push(args.join(" "));
        }
        for (m, p) in &g.unchecked {
            q.state = State::Choice;
            q.options.push(OptionText {
                name: m.clone(),
                effect: "Not checked yet. Fateloom checks it when you choose it.".into(),
                cost: String::new(),
                apply: p.clone(),
            });
        }
        if g.reasons.contains(&codefix::comparison_lost()) {
            q.details.push(format!("The patch can't win at every place, because {}.", codefix::comparison_lost()));
        }
        if !g.individual.is_empty() {
            q.state = State::Choice;
            q.reason = "Some changes also work at individual places. See --details. Check again before combining picks.".into();
            if g.reasons.contains(&codefix::comparison_lost()) {
                q.reason.push_str(&format!(" Not at every place, because {}.", codefix::comparison_lost()));
            }
            for (name, one) in &g.individual {
                let ranges = g
                    .ranges
                    .iter()
                    .copied()
                    .filter(|(a, _)| {
                        one.clashes.contains_key(a) || one.spots.keys().any(|(_, at)| at == a)
                    })
                    .collect::<Vec<_>>();
                let mut single = self.describe_group(&Alternatives {
                    ranges,
                    mods: g.mods.clone(),
                    patcher: g.patcher.clone(),
                    options: vec![(name.clone(), one.clone())],
                    ..Default::default()
                });
                let opt = single.options.remove(0);
                q.details.push(format!(
                    "One place only — {} — {} {} {}",
                    plain(name),
                    opt.effect,
                    opt.cost,
                    single.details[0]
                ));
                q.individual.push(opt);
            }
        } else if !g.timed_out && g.options.len() <= 1 {
            let why = g
                .reasons
                .iter()
                .filter(|s| !s.contains("0x"))
                .collect::<Vec<_>>();
            q.reason = match why.as_slice() {
                [] if g.options.is_empty() => "No single choice works throughout. See --details for each place.".into(),
                [] => "Fateloom found no safe way to use the other change throughout.".into(),
                [one] => format!("The other change can't be used here because {}.",plain(one)),
                _ => "The other choice fails safety checks at several places. See --details for each reason.".into(),
            };
        }
        if g.individual.is_empty()
            && !g.options.is_empty()
            && (g.current.is_none() || g.options.len() > 1)
        {
            q.reason.push_str(if q.reason.is_empty() {
                "See --details for the --win choices."
            } else {
                " See --details for the --win choices."
            });
        }
        q
    }

    pub fn code_questions(
        &self,
        root: &Path,
        build: Option<&str>,
        p: &Plan,
        picks: &Picks,
    ) -> Vec<CodeQuestion> {
        let groups = self.alternatives(root, build, p, picks);
        let mut qs = vec![];
        let mut note = |state, subject| qs.push(Question::new(state, subject));
        for (m, msg) in &p.skipped {
            note(State::Fixed, format!("{} — {}", plain(m), plain(msg)));
        }
        for m in &p.omitted {
            note(State::Fixed,format!("All code patches from {} are left out. Its tables, DLLs and hooks stay enabled and may need those patches.",plain(m)));
        }
        if !p.unresolved.is_empty() {
            let ms = p.unresolved_mods.iter().cloned().collect::<Vec<_>>();
            note(State::Partial,format!("Partial code merge. The original patches for {} still apply under {}'s rules. {}",names(&ms),program(),match host::kind(){Kind::ObeliskChamber=>"Set up can skip those patches.",Kind::YuzuFamily=>"The later patch can overwrite code the other still needs.",_=>"The build can still stop."}));
        }
        let untried = groups.iter().any(|g| !g.unchecked.is_empty());
        let open = groups.iter().any(Alternatives::available);
        let timed_out = groups.iter().any(|g| g.timed_out);
        if untried {
            note(State::Note, "Fateloom didn't have time to check every choice in advance. It checks a choice when you pick it.".into());
        }
        let mut blocked = false;
        for f in &p.fixes {
            if let Some(why) = &f.blocked {
                blocked = true;
                let m = plain(&f.mod_name);
                let ms = f
                    .spots
                    .values()
                    .flat_map(|s| s.hooks.iter().cloned())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>();
                let where_ = if ms.is_empty() {
                    String::new()
                } else {
                    format!(" with {} at {}", names(&ms), places(f.spots.len()))
                };
                let why = if why.contains("several instructions") {
                    " The patch can't be split safely."
                } else if why.contains("program itself hooks") {
                    " The program itself hooks this place."
                } else {
                    ""
                };
                note(
                    State::Refused,
                    format!(
                        "Fateloom can't combine {m}'s patches{where_}.{why} {}.",
                        host::when_not_fixed(&m)
                    ),
                );
            }
        }
        let moved = p.refusal.as_deref().is_some_and(|w| w.contains("changed during the merge"));
        if !checked(p) && !open {
            let why: BTreeSet<_> = p.clashes.iter().flat_map(|c| c.no.values()).collect();
            for w in why {
                note(State::Refused, format!("No choice can be used here because {}.", plain(w)));
            }
        }
        // A refusal that starts with a mod is about that mod, and not about
        // the mods that only need a winner.
        let why = p.refusal.as_deref().unwrap_or_default();
        let cause = self
            .scan
            .patch_order
            .iter()
            .filter(|m| why.strip_prefix(m.as_str()).is_some_and(|r| r.starts_with(": ")))
            .max_by_key(|m| m.len());
        let told = blocked && cause.is_none_or(|c| p.fixes.iter().any(|f| f.mod_name == *c && f.blocked.is_some()));
        if !open && !told && !moved && (p.refusal.is_some() || !p.odd.is_empty() || p.unseen.is_some()) {
            let ms = self
                .scan
                .patch_order
                .iter()
                // The order lists every mod folder, also those without code.
                .filter(|m| self.scan.patches.iter().any(|x| x.mod_name == **m))
                .cloned()
                .chain(self.scan.sites.iter().filter(|_| p.unseen.is_some()).map(|s| s.mod_name.clone()))
                // Name the mods that clash, not every mod with code.
                .filter(|m| groups.is_empty() || groups.iter().any(|g| g.mods.contains(m)))
                .filter(|m| !p.skipped.contains_key(m) && !p.omitted.contains(m))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>();
            let others: Vec<_> = cause.map_or(vec![], |c| {
                self.scan.patch_order.iter().filter(|m| *m != c && self.scan.patches.iter().any(|x| x.mod_name == **m) && why[c.len()..].contains(m.as_str())).cloned().collect()
            });
            let ms = match cause {
                Some(c) => [c.clone()].into_iter().chain(others.iter().cloned()).collect(),
                None => ms,
            };
            let who = if ms.is_empty() {
                "these patches".to_owned()
            } else {
                names(&ms)
            };
            let (state, text) = if p.unseen.is_some() {
                (State::Unchecked,format!("Fateloom couldn't compare {who}. Supply the matching original main with --game-code."))
            } else if why.contains("game program itself hooks") {
                (State::Refused,format!("A patch in {who} changes a place {} itself hooks. Switch off the patch or get a compatible version.",program()))
            } else if why.contains("wrong place") || why.contains("different place") && others.is_empty() && cause.is_some() {
                (State::Refused,format!("{} can't use the patches from {who}. They would end up in the wrong place.",program()))
            } else if why.contains("free space") || why.contains("different place") {
                (State::Refused,format!("Fateloom can't safely combine {who}. Their added code or data needs the same space."))
            } else if timed_out {
                (
                    State::Unchecked,
                    format!("Fateloom couldn't verify a choice for {who} in time."),
                )
            } else if !groups.is_empty() {
                (State::Refused,format!("Fateloom found no safe way to combine {who}. They change the same part of the game and choosing a side didn't settle it."))
            } else {
                (State::Unchecked,format!("Fateloom couldn't check that {who} will work with {}. Check for compatible versions.",program()))
            };
            note(state, text);
        }
        let requested: BTreeSet<_> = picks
            .omit
            .iter()
            .filter(|(m, v)| **v && !p.omitted.contains(*m))
            .map(|(m, _)| m.clone())
            .collect();
        if !requested.is_empty() {
            let mods = names(&requested.iter().cloned().collect::<Vec<_>>());
            let message = if checked(p) {
                format!("Leaving out {mods} isn't needed. That choice wasn't used.")
            } else {
                format!("Leaving out {mods} isn't enough. That choice wasn't applied.")
            };
            note(State::Note, message);
        }
        if !checked(p) && !open && !moved {
            if let Some(game) = self.game {
                let answers =
                    codefix::omission_choices(self.scan, root, self.sites, build, game, picks);
                let subject = if answers.minimum {
                    "Leave out the fewest mods' patches with one of these checked choices."
                } else if answers.timed_out {
                    "The search ran out of time. These choices work, but a smaller one may exist."
                } else {
                    "These choices work, but a smaller one may exist."
                };
                let mut q = Question::new(State::Omission, subject.into());
                for set in answers.choices {
                    let mut delta = Picks {
                        omit: set.iter().map(|m| (m.clone(), true)).collect(),
                        ..Default::default()
                    };
                    let mut next = picks.clone();
                    next.extend(&delta);
                    let other = codefix::plan(self.scan, root, self.sites, build, self.game, &next);
                    // Replaying a timed-out search can restore patches
                    // that the first pass hadn't tried keeping yet.
                    // Offer exactly the checked subset, never extra losses.
                    let Some(set) = verified_omissions(&other, &set) else {
                        continue;
                    };
                    delta.omit.retain(|m, _| set.contains(m));
                    if !requested.is_empty() && requested.is_subset(set) && q.reason.is_empty() {
                        let more = set.difference(&requested).cloned().collect::<Vec<_>>();
                        if !more.is_empty() {
                            q.reason = format!(
                                "To keep your choice, also leave out {} in the same run.",
                                names(&more)
                            );
                        }
                    }
                    q.options.push(OptionText {
                        name: set
                            .iter()
                            .map(|m| format!("--leave-out-code \"{}\"", m.chars().map(visible).collect::<String>()))
                            .collect::<Vec<_>>()
                            .join(" "),
                        effect: "with --resolve.".into(),
                        cost: "All their patches stop working. Tables, DLLs and hooks stay enabled and may need them.".into(),
                        apply: delta,
                    });
                }
                if q.options.is_empty() {
                    let why = if answers.timed_out {
                        "The search ran out of time before Fateloom could verify which patches to leave out."
                    } else {
                        "Fateloom couldn't verify a way to leave out patches."
                    };
                    qs.push(Question::new(
                        State::Unchecked,
                        format!("{why} Switch off one of the conflicting mods and check again."),
                    ));
                } else {
                    qs.push(q);
                }
            }
        }
        if open && !checked(p) {
            qs.push(Question::new(
                State::Choice,
                if untried {
                    "The current plan can't be used. Try one of these choices."
                } else {
                    "The current plan can't be used. These choices passed a new check."
                }
                .into(),
            ));
        }
        for g in groups.iter().filter(|g| g.available() || checked(p)) {
            qs.push(self.describe_group(g))
        }
        if checked(p) {
            for f in &p.fixes {
                if let Some(m) = &f.moved {
                    if m.dropped {
                        qs.push(Question::new(
                            State::Fixed,
                            format!(
                                "Part of {}'s added code is left out with the change that used it.",
                                plain(&f.mod_name)
                            ),
                        ))
                    }
                    if self.scan.mods.contains(&m.with) && (m.same || m.from != m.to) {
                        qs.push(Question::new(
                            State::Works,
                            format!(
                                "{} and {} {} Nothing to choose there.",
                                plain(&m.with),
                                plain(&f.mod_name),
                                if m.same {
                                    "add the same code. It is used once."
                                } else {
                                    "have separate space for the code they keep."
                                }
                            ),
                        ));
                    }
                }
            }
        }
        self.shared_questions(&mut qs);
        if qs.is_empty() && self.report.code_mods.len() > 1 {
            qs.push(Question::new(
                State::Works,
                "No conflicting changes found in the code checked here.".into(),
            ));
        }
        for (m, words) in &self.words {
            for t in &words.titles {
                qs.push(Question::new(
                    State::Note,
                    format!("{}'s file is titled “{t}”.", plain(m)),
                ));
            }
            for a in &words.compatibility {
                qs.push(Question::new(
                    State::Note,
                    format!("{}'s author writes “{a}”.", plain(m)),
                ));
            }
        }
        qs
    }
}
use super::decision::checked;

fn verified_omissions<'a>(
    other: &'a Plan,
    offered: &BTreeSet<String>,
) -> Option<&'a BTreeSet<String>> {
    (checked(other) && !other.omitted.is_empty() && other.omitted.is_subset(offered))
        .then_some(&other.omitted)
}

// recomp/nxrecomp/program.py in ObeliskChamber 602–605,622,645,
// fefw-recomp 369–372,387 and EmblemWeave 390–393,408. The first
// two omit a midhook at entry (fallthrough can still reach one).
impl Context<'_> {
    pub(super) fn weak_mid(&self, k: &str, a: u64) -> bool {
        k == "midhook"
            && matches!(host::kind(), Kind::ObeliskChamber | Kind::FefwRecomp)
            && self
                .game
                .filter(|g| g.clean())
                .and_then(|g| g.padding().function(a))
                .is_some_and(|(s, _)| s == a)
    }
    pub(super) fn kinds(&self, m: &str, a: u64) -> BTreeSet<&str> {
        self.report
            .code_mods
            .iter()
            .filter(|v| v.name == m)
            .flat_map(|v| {
                v.hooks
                    .iter()
                    .filter(move |h| h.addr == a)
                    .map(|h| h.kind.as_str())
            })
            .collect()
    }
    pub(super) fn rule(&self, x: &SharedSite) -> String {
        let mut entry = vec![];
        let mut mid = vec![];
        let mut inline = vec![];
        let mut weak = vec![];
        for (m, _, _) in &x.by {
            let kinds = self.kinds(m, x.addr);
            for &k in &kinds {
                match k {
                    "entryhook" => entry.push(m.clone()),
                    "midhook" if self.weak_mid(k, x.addr) => {
                        if !kinds.contains("entryhook") {
                            weak.push(m.clone())
                        }
                    }
                    "midhook" => mid.push(m.clone()),
                    "inline" => inline.push(m.clone()),
                    _ => return "The hook order and effects aren't known.".into(),
                }
            }
        }
        let mut rule = if entry.len() > 1 {
            "The hooks at the start run in registration order. If one takes over, later hooks don't run that time. The order isn't known before play.".into()
        } else if !entry.is_empty() {
            format!("{} goes first. If it takes over the function, other hooks here don't run that time.",names(&entry))
        } else if mid.len() > 1 {
            "If one hook ends the function early, later hooks of that kind don't run. Their order isn't known before play.".into()
        } else if !weak.is_empty() {
            String::new()
        } else if mid.len() == 1 && !inline.is_empty() {
            format!("{} runs first, then {}, which can end the function early. Neither blocks the other.",names(&inline),names(&mid))
        } else {
            "All registered hooks here can run. A later one can overwrite an earlier change.".into()
        };
        if !weak.is_empty() {
            rule.push_str(&format!(
                " {} normally skips this kind of hook from {} on a function's first step.",
                program(),
                names(&weak)
            ))
        }
        rule.trim().to_string()
    }
    fn shared_questions(&self, out: &mut Vec<CodeQuestion>) {
        let mut by = BTreeMap::new();
        for s in &self.report.shared_sites {
            let mods = s.by.iter().map(|v| v.0.clone()).collect::<Vec<_>>();
            let (n, notes) = by
                .entry((mods, self.rule(s)))
                .or_insert((0, BTreeMap::<_, BTreeSet<_>>::new()));
            *n += 1;
            for (m, _, _) in &s.by {
                for k in self.kinds(m, s.addr) {
                    if let Some(words) = self.hook(m, k, s.addr).author {
                        notes.entry(m.clone()).or_default().insert(words);
                    }
                }
            }
        }
        for ((mods, rule), (n, words)) in by {
            // Say whose words these are. A list without names can't tell the
            // player which mod does what.
            let mut said = words
                .iter()
                .map(|(m, w)| format!("{}: {}", plain(m), quotes(w)))
                .collect::<Vec<_>>()
                .join("; ");
            if !said.is_empty() {
                said.push_str(". ");
            }
            out.push(Question::new(
                State::Fixed,
                format!(
                    "{} have hooks at {}. {said}{rule} There is nothing to choose before playing. If you combine these DLLs, a choice can appear here after you play.",
                    names(&mods),
                    places(n)
                ),
            ));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn rule(kinds: &[(&str, &str)]) -> String {
        let mut report = Report::default();
        let mut site = SharedSite {
            addr: MAIN_BASE,
            by: vec![],
        };
        for &(m, k) in kinds {
            if !site.by.iter().any(|v| v.0 == m) {
                site.by.push((m.into(), k.into(), "".into()))
            }
            report.code_mods.push(code::CodeMod {
                name: m.into(),
                hooks: vec![code::HookInfo {
                    addr: MAIN_BASE,
                    kind: k.into(),
                    function: None,
                    note: String::new(),
                    place: "own".into(),
                    ours_in_function: None,
                    at: String::new(),
                }],
                ..Default::default()
            });
        }
        Context::new(Path::new("."), &Scan::default(), None, &report, &[]).rule(&site)
    }
    #[test]
    fn all_kinds_at_a_site_matter() {
        assert!(rule(&[("Blue", "inline"), ("Red", "midhook")]).contains("Blue runs first"));
        assert!(
            rule(&[("Blue", "inline"), ("Blue", "entryhook"), ("Red", "inline")])
                .contains("Blue goes first")
        );
        assert!(rule(&[("Blue", "inline"), ("Red", "inline")]).contains("All registered"));
        assert!(rule(&[("Blue", "entryhook"), ("Red", "entryhook")]).contains("registration"));
    }

    #[test]
    fn shared_hook_notes_name_whose_words_they_are() {
        let mut report = Report::default();
        let mut site = SharedSite {
            addr: MAIN_BASE,
            by: vec![],
        };
        for (m, note) in [("Cloud", "Hides the sun"), ("Rain", "Doubles the rain"), ("Mist", "")] {
            site.by.push((m.into(), "inline".into(), "".into()));
            report.code_mods.push(code::CodeMod {
                name: m.into(),
                hooks: vec![code::HookInfo {
                    addr: MAIN_BASE,
                    kind: "inline".into(),
                    function: None,
                    note: note.into(),
                    place: "own".into(),
                    ours_in_function: None,
                    at: String::new(),
                }],
                ..Default::default()
            });
        }
        report.shared_sites.push(site);
        let mut out = vec![];
        Context::new(Path::new("."), &Scan::default(), None, &report, &[]).shared_questions(&mut out);
        let text = &out[0].subject;
        assert!(
            text.contains("Cloud: “Hides the sun”; Rain: “Doubles the rain”. All") && !text.contains("Mist:"),
            "{text}"
        );
    }

    fn toy_report(plan: &Plan, mods: &[&str]) -> CodeReport {
        let s = Scan {
            mods: mods.iter().map(|m| m.to_string()).collect(),
            patch_order: mods.iter().map(|m| m.to_string()).collect(),
            ..Default::default()
        };
        let r = Report::default();
        let root = Path::new(".");
        let cx = Context::new(root, &s, None, &r, &[]);
        cx.code_report(root, None, plan, &Picks::default(), true)
    }
    #[test]
    fn a_port_hook_skips_only_the_patching_mod() {
        let mut p = Plan::default();
        p.skipped
            .insert("Wide".into(), "Set up leaves out its patches.".into());
        let r = toy_report(&p, &["Wide", "Rest"]);
        assert_eq!(r.questions.len(), 1);
        assert_eq!(r.questions[0].state, State::Fixed);
        assert!(!r.questions[0].subject.contains("Rest"));
    }
    #[test]
    fn compatibility_is_attributed_even_when_verification_fails() {
        let s = Scan {
            mods: vec!["East".into(), "West".into()],
            patch_order: vec!["East".into(), "West".into()],
            ..Default::default()
        };
        let mut p = Plan::default();
        p.refusal = Some("the destination at 0x7101234567 would change".into());
        let r = Report::default();
        let mut cx = Context::new(Path::new("."), &s, None, &r, &[]);
        cx.words
            .entry("East".into())
            .or_default()
            .compatibility
            .insert("Works alone or with West".into());
        let report = cx.code_report(Path::new("."), None, &p, &Picks::default(), true);
        assert_eq!(report.questions[0].state, State::Unchecked);
        assert_eq!(report.questions[1].state, State::Note);
        assert!(!report
            .questions
            .iter()
            .flat_map(|q| q.lines(false))
            .any(|s| s.contains("0x")));
        assert_eq!(report.diagnostics.len(), 1);
    }
    #[test]
    fn a_refusal_about_one_mod_names_that_mod() {
        let mut p = Plan::default();
        p.refusal = Some("Wide: EmblemWeave needs a different place for the added code".into());
        let text = toy_report(&p, &["Cloud", "Rain", "Wide", "Wide Two"]).questions[0].subject.clone();
        assert!(text.contains("from Wide.") && text.contains("wrong place"), "{text}");
        assert!(!text.contains("Cloud") && !text.contains("Rain"), "{text}");
    }
    #[test]
    fn blocked_spots_are_one_result_with_no_choices() {
        let mut p = Plan::default();
        let mut f = Fix::new("Cloud");
        f.blocked = Some("several instructions at 0x7101111111".into());
        for n in 0..7 {
            f.spots
                .entry(MAIN_BASE + 4 * n)
                .or_default()
                .hooks
                .insert("Rain".into());
        }
        p.fixes.push(f);
        let report = toy_report(&p, &["Cloud", "Rain"]);
        assert_eq!(report.questions.len(), 1);
        assert!(report.questions[0].subject.contains("7 places"));
        assert!(report.questions[0].options.is_empty() && report.places.is_empty());
    }
    #[test]
    fn one_verified_alternative_is_not_the_current_result_of_a_refusal() {
        let mut q = Question::new(State::Fixed, "Cloud and Rain".into());
        q.options.push(OptionText {
            name: "Rain".into(),
            effect: "rain".into(),
            cost: String::new(),
            apply: (),
        });
        assert!(q.lines(false)[1].contains("Only checked option"));
        q.current = Some("mixed changes".into());
        assert!(q.lines(false)[2].contains("mixed changes"));
    }
    #[test]
    fn replay_can_reduce_the_offer_but_never_expand_it() {
        let offered = BTreeSet::from(["A".into(), "B".into()]);
        let mut plan = Plan::default();
        plan.omitted.insert("B".into());
        assert_eq!(verified_omissions(&plan, &offered), Some(&plan.omitted));
        plan.omitted.insert("C".into());
        assert!(verified_omissions(&plan, &offered).is_none());
        plan.omitted.remove("C");
        plan.refusal = Some("blocked".into());
        assert!(verified_omissions(&plan, &offered).is_none());
    }

    #[test]
    fn no_checked_omission_still_explains_what_to_try() {
        let s = Scan::default();
        let r = Report::default();
        let game = codefix::Original::new(crate::movehook::Code::new("ab".repeat(20), vec![0; 32]));
        let root = Path::new(".");
        let cx = Context::new(root, &s, Some(&game), &r, &[]);
        let mut plan = Plan::default();
        plan.refusal = Some("failed".into());
        let qs = cx.code_questions(root, None, &plan, &Picks::default());
        assert!(qs
            .iter()
            .any(|q| q.subject.contains("leave out patches") && q.subject.contains("check again")));
    }

    #[test]
    fn every_required_omission_is_printed_even_in_a_long_command() {
        let mut q = Question::new(State::Omission, String::new());
        let args = format!("--leave-out-code \"{}\" --leave-out-code \"Moon\"", "a".repeat(150));
        q.options.push(OptionText {
            name: args.clone(),
            effect: String::new(),
            cost: String::new(),
            apply: (),
        });
        assert!(q.lines(false)[1].contains(&args));
    }
    #[test]
    fn single_exceptions_are_actions_only_in_the_expanded_view() {
        let s = Scan::default();
        let r = Report::default();
        let cx = Context::new(Path::new("."), &s, None, &r, &[]);
        let mut one = Picks::default();
        one.clashes
            .insert(MAIN_BASE, (MAIN_BASE + 4, "Moon".into()));
        let q = cx.describe_group(&Alternatives {
            mods: vec!["Moon".into(), "Sun".into()],
            ranges: vec![(MAIN_BASE, MAIN_BASE + 4), (MAIN_BASE + 4, MAIN_BASE + 8)],
            individual: vec![("Moon".into(), one)],
            ..Default::default()
        });
        assert_eq!(q.individual[0].apply.clashes.len(), 1);
        assert!(q.lines(true).iter().any(|l| l.contains("--win")));
        assert!(!q.lines(false).iter().any(|l| l.contains("0x")));
    }
    #[test]
    fn one_or_seven_lost_patches_are_named_once() {
        let s = Scan::default();
        let r = Report::default();
        let mut cx = Context::new(Path::new("."), &s, None, &r, &[]);
        cx.hook_notes
            .insert(("Book", MAIN_BASE, "inline"), "training".into());
        for n in [1, 7] {
            let ranges = (0..n)
                .map(|i| (MAIN_BASE + i * 4, MAIN_BASE + i * 4 + 4))
                .collect::<Vec<_>>();
            let mut delta = Picks::default();
            for &(a, _) in &ranges {
                delta.spots.insert(("Rain".into(), a), Winner::Hook);
            }
            let q = cx.describe_group(&Alternatives {
                mods: vec!["Rain".into(), "Book".into()],
                ranges,
                patcher: Some("Rain".into()),
                options: vec![("Book".into(), delta)],
                current: Some("Book".into()),
                reasons: BTreeSet::from(["another hook is too close".into()]),
                ..Default::default()
            });
            assert_eq!(q.state, State::Fixed);
            assert!(q.subject.contains(&places(n as usize)));
            assert!(q.options[0].cost.contains("Rain"));
            assert!(q.reason.contains("too close"));
        }
    }
    #[test]
    fn a_heading_is_never_a_hook_note_and_all_four_places_are_named() {
        let mut report = Report::default();
        let mut a = code::CodeMod {
            name: "A".into(),
            ..Default::default()
        };
        let mut b = code::CodeMod {
            name: "B".into(),
            ..Default::default()
        };
        for i in 0..10 {
            let addr = MAIN_BASE + 4 * i;
            let hook = code::HookInfo {
                addr,
                kind: "inline".into(),
                function: None,
                note: "Whole file".into(),
                place: "own".into(),
                ours_in_function: None,
                at: String::new(),
            };
            a.hooks.push(hook.clone());
            if i < 4 {
                b.hooks.push(code::HookInfo {
                    note: format!("Room {i}"),
                    ..hook
                });
                report.shared_sites.push(SharedSite {
                    addr,
                    by: vec![
                        ("A".into(), "inline".into(), "".into()),
                        ("B".into(), "inline".into(), "".into()),
                    ],
                });
            }
        }
        report.code_mods = vec![a, b];
        let s = Scan::default();
        let cx = Context::new(Path::new("."), &s, None, &report, &[]);
        assert!(cx.hook_note("A", "inline", MAIN_BASE).is_none());
        let qs = cx.code_questions(Path::new("."), None, &Plan::default(), &Picks::default());
        assert_eq!(qs.len(), 2);
        assert_eq!(qs[0].subject.matches("Room").count(), 4);
        assert!(!qs[0].subject.contains("Whole file"));
        assert!(qs[1].subject.contains("Whole file"));
    }
}
