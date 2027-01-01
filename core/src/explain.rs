//! Read-only explanations. The module lives under codefix to reuse its private
//! patch readers and unwind ranges. Nothing here decides which edits to apply.
use super::{Fix, Original, Plan, Winner};
use crate::clash::{Bytes, Clash};
use crate::code::{self, Report, Scan, SharedSite, MAIN_BASE};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[path = "explain/brief.rs"]
mod brief;
#[path = "explain/arm.rs"]
mod changes;
pub use brief::{CodeQuestion, OptionText, Question, State};
#[path = "explain/decision.rs"]
mod decision;
pub use decision::{followed, Alternatives};
#[path = "explain/clues.rs"]
mod clues;
#[path = "explain/files.rs"]
mod files;
#[path = "explain/groups.rs"]
mod groups;
#[path = "explain/report.rs"]
mod report;
pub use report::CodeReport;
#[path = "explain/tables.rs"]
mod tables;
pub use clues::{Dll, Observations, Words};
pub use groups::{column, table_page, table_questions, table_report, table_winners, TableLabels, TableQuestion, TableReport};
pub use tables::{Names, TableChoice};

/// How much of the local edit is understood. Even a known instruction
/// does not prove a particular effect in play.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Confidence {
    Unknown,
    Partial,
    Known,
}

#[derive(Clone, Debug)]
pub struct Change {
    pub name: String,
    pub effect: String,
    pub confidence: Confidence,
    pub author: Option<String>,
    /// What is lost if a different option is used.
    pub loss: String,
    pub unavailable: Option<String>,
}

#[derive(Debug)]
pub struct Explanation {
    pub at: u64,
    pub subject: Option<String>,
    pub changes: Vec<Change>,
    pub together: String,
    pub details: Vec<String>,
}

impl Explanation {
    pub fn confidence(&self) -> Confidence {
        self.changes
            .iter()
            .map(|c| c.confidence)
            .min()
            .unwrap_or(Confidence::Unknown)
    }
    pub fn print(&self, details: bool) {
        println!(
            "  {}. {}",
            self.subject.as_deref().unwrap_or("Function not known"),
            self.together
        );
        for c in &self.changes {
            let certainty = match c.confidence {
                Confidence::Known => "",
                Confidence::Partial => " (partial)",
                Confidence::Unknown => " (effect unknown)",
            };
            println!("    {} — {}{certainty}", plain(&c.name), c.effect);
            if let Some(note) = &c.author {
                println!("      Mod author's words — “{note}”");
            }
            if let Some(why) = &c.unavailable {
                println!("      Unavailable — {}", plain(why));
            } else if !c.loss.is_empty() {
                println!("      {}", c.loss);
            }
        }
        if details {
            println!("    At 0x{:x}", self.at);
            for line in &self.details {
                println!("      {line}")
            }
        }
    }
}

/// Single-line plain text only. The app must display these strings as text.
pub fn plain(s: &str) -> String {
    shorten(s, 160)
}
fn visible(c: char) -> char {
    if c.is_control() || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}') {' '} else {c}
}
fn shorten(s: &str, limit: usize) -> String {
    let mut chars = s.chars().map(visible);
    let t = chars.by_ref().take(limit).collect::<String>();
    let mut out = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if chars.next().is_some() {
        out.push('…')
    }
    out
}

/// Build once per version-filtered scan. All hints come from this install.
pub struct Context<'a> {
    scan: &'a Scan,
    game: Option<&'a Original>,
    report: &'a Report,
    sites: &'a [(u64, String, String)],
    patches: BTreeMap<String, Bytes>,
    comments: BTreeMap<(String, u64), String>,
    pub words: BTreeMap<String, Words>,
    hook_notes: BTreeMap<(&'a str, u64, &'a str), String>,
    pub descriptions: BTreeMap<String, String>,
    pub dlls: BTreeMap<String, Vec<Dll>>,
}

impl<'a> Context<'a> {
    pub fn new(
        root: &Path,
        scan: &'a Scan,
        game: Option<&'a Original>,
        report: &'a Report,
        sites: &'a [(u64, String, String)],
    ) -> Self {
        let mut cx = Self {
            scan,
            game,
            report,
            sites,
            patches: Default::default(),
            comments: Default::default(),
            words: Default::default(),
            hook_notes: Default::default(),
            descriptions: Default::default(),
            dlls: Default::default(),
        };
        for m in &report.code_mods {
            let dir = root.join(&m.name);
            let words = cx.words.entry(m.name.clone()).or_default();
            let mut counts = BTreeMap::new();
            let mut files = BTreeSet::new();
            for h in &m.hooks {
                *counts.entry(&h.note).or_insert(0usize) += 1;
                if let Some((path, _)) =
                    h.at.rsplit_once(':')
                        .filter(|(p, _)| p.to_ascii_lowercase().ends_with(".sites"))
                {
                    if files.insert(path)
                        && Path::new(path)
                            .components()
                            .all(|c| matches!(c, std::path::Component::Normal(_)))
                    {
                        words.hook_file(&root.join(path))
                    }
                }
            }
            for h in &m.hooks {
                if let Some(n) = clues::note(&h.note) {
                    let count = counts[&h.note];
                    if count > 8 {
                        if words.titles.len() < 3 {
                            words.titles.insert(n);
                        }
                        continue;
                    }
                    let local = if count > 1 {
                        format!("{n} (group of {count} hooks)")
                    } else {
                        n
                    };
                    cx.hook_notes.insert((&m.name, h.addr, &h.kind), local);
                }
            }
            if let Some(s) = clues::description(&dir, &m.about) {
                cx.descriptions.insert(m.name.clone(), s);
            }
            for file in &m.dlls {
                if let Some(dll) = Dll::read(&dir.join("exefs").join(file)) {
                    cx.dlls.entry(m.name.clone()).or_default().push(dll);
                }
            }
        }
        if let Some(g) = game {
            let mut unreadable = BTreeSet::new();
            for p in scan
                .patches
                .iter()
                .filter(|p| code::patch_matches(&g.code.build, &p.build))
            {
                let Some(recs) = super::bytes(p) else {
                    unreadable.insert(&p.mod_name);
                    continue;
                };
                cx.patches
                    .entry(p.mod_name.clone())
                    .or_default()
                    .extend(super::flat(recs.iter()));
                if super::is_pchtxt(&p.path) {
                    clues::comments(
                        p,
                        &mut cx.comments,
                        cx.words.entry(p.mod_name.clone()).or_default(),
                    );
                }
            }
            for m in unreadable {
                cx.patches.remove(m);
            }
        }
        cx
    }

    fn subject(&self, at: u64) -> Option<String> {
        let range = self.game.and_then(|g| g.padding().function(at));
        self.sites
            .iter()
            .filter(|(_, _, n)| !n.is_empty() && n != "a built-in hook")
            .filter(|(a, _, _)| *a == at)
            .next()
            .map(|(_, _, n)| format!("PC port's note — {}", plain(n)))
            .or_else(|| clues::game_text(self.game?, range?))
    }

    fn explanation(&self, at: u64, together: &str) -> Explanation {
        Explanation {
            at,
            subject: self.subject(at),
            changes: vec![],
            together: together.into(),
            details: vec![],
        }
    }

    fn patch_change(&self, m: &str, places: &[u64], details: &mut Vec<String>) -> Change {
        let author = places
            .iter()
            .find_map(|a| self.comments.get(&(m.to_owned(), *a)))
            .cloned();
        let before = details.len();
        let (effect, confidence) = match (self.game, self.patches.get(m)) {
            (Some(g), Some(b)) => changes::describe(g, b, places, self.sites, details),
            _ => (
                "Can't compare this patch. Supply the matching original game code.".into(),
                Confidence::Unknown,
            ),
        };
        if details.len() > before {
            details.insert(before, format!("Original addition from {}", plain(m)));
        }
        Change {
            name: m.into(),
            effect,
            confidence,
            author,
            loss: "Another pick drops this change here. Other edits may depend on it.".into(),
            unavailable: None,
        }
    }

    /// A choice between patches. The planner has already removed shared padding
    /// and identical edits. Its lines may include corrected jump destinations.
    pub fn clash(&self, c: &Clash) -> Explanation {
        let mut e = self.explanation(
            c.at,
            if c.code {
                "The patches overlap here."
            } else {
                "These mods write different data in the same place."
            },
        );
        if !c.code {
            e.subject = Some("Game data".into())
        }
        let choice = match &c.winner {
            Some(m) if c.pick.is_some() => format!(" Picked {}.", plain(m)),
            Some(m) => format!(" Planned by load order — {}.", plain(m)),
            None if !crate::host::last_patch_counts() => {
                " A choice is required to build the game.".into()
            }
            None if c.mixed => {
                " Without a pick the last mod leaves parts of earlier edits in place.".into()
            }
            None => format!(
                " Without a pick {} comes last.",
                plain(c.mods.last().map_or("the last mod", String::as_str))
            ),
        };
        e.together.push_str(&choice);
        for (i, m) in c.mods.iter().enumerate() {
            let mut change = if c.code {
                let places: Vec<_> = c
                    .lines
                    .iter()
                    .filter(|(_, _, by)| by[i].is_some())
                    .map(|l| l.0)
                    .collect();
                let mut x = self.patch_change(m, &places, &mut e.details);
                if c.more > 0 {
                    x.effect.push_str(&format!(
                        " {} more instructions in this clash aren't shown.",
                        c.more
                    ));
                    x.confidence = x.confidence.min(Confidence::Partial);
                }
                x
            } else {
                Change {
                    name: m.clone(),
                    effect: format!("Writes data across a {}-byte range.", c.end - c.at),
                    confidence: Confidence::Unknown,
                    author: None,
                    loss: "Another pick takes priority where the data differs.".into(),
                    unavailable: None,
                }
            };
            change.unavailable = c.no.get(m).cloned();
            e.changes.push(change);
        }
        if c.code
            && e.changes.len() >= 2
            && e.changes.windows(2).all(|p| p[0].effect == p[1].effect)
        {
            let jumps = self.game.is_some_and(|g| {
                c.lines.iter().any(|(at, _, _)| {
                    let targets: BTreeSet<_> = c
                        .mods
                        .iter()
                        .filter_map(|m| {
                            let w = crate::clash::word(self.patches.get(m)?, g.word(*at), *at)??;
                            crate::arm::target(w, *at)
                        })
                        .collect();
                    targets.len() > 1
                })
            });
            let same = c.more == 0
                && c.lines.len() == 1
                && self.game.is_some_and(|g| {
                    c.mods.windows(2).all(|p| {
                        match (self.patches.get(&p[0]), self.patches.get(&p[1])) {
                            (Some(a), Some(b)) => changes::same_path(g, a, b, c.at),
                            _ => false,
                        }
                    })
                });
            e.together.push_str(if same {
                " Both mods run the same steps here and end at the same place."
            } else if jumps {
                " They send the game to different places. The difference in play isn't known."
            } else {
                " The edits differ, but Fateloom can't tell what the difference does in play."
            });
        }
        for (a, own, by) in &c.lines {
            e.details
                .push(format!("0x{a:x}  game  {}", own.as_deref().unwrap_or("?")));
            for (m, t) in c.mods.iter().zip(by) {
                if let Some(t) = t {
                    e.details.push(format!("  {}  {t}", plain(m)))
                }
            }
        }
        e
    }

    pub fn hook_note<'b>(&'b self, m: &'b str, k: &'b str, at: u64) -> Option<&'b str> {
        self.hook_notes.get(&(m, at, k)).map(String::as_str)
    }

    fn hook(&self, m: &str, k: &str, at: u64) -> Change {
        let author = self.hook_note(m, k, at).map(str::to_owned);
        let effect = match k {
            "inline" => {
                "Can run before this instruction and change what the game sees. The game continues."
            }
            "entryhook" => "Can run at the start and replace the entire function.",
            "midhook" if self.weak_mid(k, at) => {
                "The program normally skips this kind of hook on a function’s first step."
            }
            "midhook" => "Can run inside the function and end it early.",
            _ => "The mod mentions this place. How it uses it isn't known.",
        };
        let mut change = Change {
            name: m.into(),
            effect: effect.into(),
            confidence: if k == "hook" {
                Confidence::Unknown
            } else {
                Confidence::Partial
            },
            author,
            loss: String::new(),
            unavailable: None,
        };
        if let Some(answer) = self
            .dlls
            .get(m)
            .filter(|ds| ds.len() == 1)
            .and_then(|ds| ds[0].answer(k, at))
        {
            change.effect.push(' ');
            change.effect.push_str(answer);
        }
        change
    }

    /// ObeliskChamber, fefw-recomp, EmblemWeave runtime/src/core/hooks.cpp
    /// 109–156,254–292 / 101–148,212–250 / 109–156,412–450 respectively.
    pub fn shared(&self, x: &SharedSite) -> Explanation {
        let mut e = self.explanation(x.addr, &self.rule(x));
        for (m, _, source) in &x.by {
            for k in self.kinds(m, x.addr) {
                e.changes.push(self.hook(m, k, x.addr));
                e.details
                    .push(format!("{} {k}  {}", plain(m), plain(source)));
            }
        }
        e
    }

    /// One patch against all the hooks at that instruction.
    pub fn spot(&self, f: &Fix, at: u64) -> Option<Explanation> {
        let x = f.spots.get(&at)?;
        let mut e = self.explanation(at, "A patch overlaps a hook here.");
        let mut patch = self.patch_change(&f.mod_name, &[at], &mut e.details);
        patch.loss = "Keeping the hooks leaves out this patch here.".into();
        patch.unavailable = f.blocked.clone().or_else(|| x.no_patch.clone());
        e.changes.push(patch);
        for m in &x.hooks {
            let mut kinds = self.kinds(m, at);
            if kinds.is_empty() {
                kinds.insert("hook");
            }
            for kind in kinds {
                let mut h = self.hook(m, kind, at);
                h.loss = "Keeping the patch bypasses this hook.".into();
                h.unavailable = f.blocked.clone().or_else(|| x.no_hook.clone());
                e.changes.push(h);
            }
        }
        e.together
            .push_str(match x.winner.filter(|_| f.blocked.is_none()) {
                Some(Winner::Patch) => " The patch wins. The hooks here are bypassed.",
                Some(Winner::Hook) => " The hook wins. The patch at this place is left out.",
                None => " Neither choice is available.",
            });
        let v = super::view(self.scan, f, at, self.game);
        for (a, own, now) in v.lines {
            e.details.push(format!(
                "0x{a:x}  {}  {}",
                own.as_deref().unwrap_or("?"),
                now.unwrap_or_default()
            ));
        }
        if self.game.is_none() {
            for (a, t) in v.added {
                e.details.push(format!("Added 0x{a:x}  {t}"));
            }
        }
        Some(e)
    }
}

/// Never infer a winner from a failed plan. Preserve the original reason
/// even if later versions of the planner introduce a new diagnostic.
pub fn refusal(plan: &Plan) -> Option<String> {
    let why = plan.refusal.as_deref()?;
    let help = if why.contains("still needs the code replaced") {
        "Another change still relies on the part that would be removed."
    } else if why.contains("free space") || why.contains("different place") {
        "The mods need the same space and moving the changes could break them. Switch off one of the listed mods or get compatible versions."
    } else if why.contains("original code") {
        "Choose the original main file for this game version."
    } else {
        "Check the mods against your game version and program, or switch off the affected mod."
    };
    Some(format!(
        "Can't combine these code changes. {help} {}",
        shorten(why, 480)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        clash::{self, Layer},
        movehook::Code,
    };
    #[test]
    fn different_helpers_versus_same_patch() {
        let g = Original::new(Code::new("toy".into(), vec![0xd503201f, 0, 0, 0, 0]));
        let scan = Scan::default();
        let report = Report::default();
        let mut cx = Context::new(Path::new("."), &scan, Some(&g), &report, &[]);
        let layer = |name: &str, jump: u32| Layer {
            name: name.into(),
            bytes: (MAIN_BASE..).zip(jump.to_le_bytes()).collect(),
            copied: false,
            beyond: None,
        };
        let both = |a, b| {
            clash::find(
                &[layer("Blue", a), layer("Gold", b)],
                &g,
                &[],
                &BTreeMap::new(),
            )
        };
        assert!(both(0x14000001, 0x14000001).is_empty());
        for (m, j) in [("Blue", 1), ("Gold", 3)] {
            let mut b = layer(m, 0x14000000 + j).bytes;
            b.extend((MAIN_BASE + 4 * u64::from(j)..).zip(0xd503201fu32.to_le_bytes()));
            cx.patches.insert(m.into(), b);
        }
        let e = cx.clash(&both(0x14000001, 0x14000003)[0]);
        assert!(e.together.contains("different places"));
        assert_eq!(e.confidence(), Confidence::Partial);
        assert!(e.changes.iter().all(|x| !x.loss.is_empty()));
    }

    #[test]
    fn refusal_keeps_the_names_and_unknown_reasons() {
        let mut p = Plan::default();
        assert!(refusal(&p).is_none());
        p.refusal = Some("Blue: Gold adds data in the same free space".into());
        let s = refusal(&p).unwrap();
        assert!(s.contains("Blue") && s.contains("Gold") && s.contains("Switch off"));
        p.refusal = Some("Blue still needs the code replaced by Red".into());
        assert!(!refusal(&p).unwrap().contains("other choice"));
        p.refusal = Some("unexpected reason".into());
        assert!(refusal(&p).unwrap().contains("unexpected reason"));
    }
}
