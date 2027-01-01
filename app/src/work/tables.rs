use super::*;
use fateloom::order::looks;

pub struct RowChoice {
    pub pick: SavedPick,
    pub options: Vec<String>,
}

pub struct Tables {
    state: Preview,
    pub(super) report: FolderReport,
    pub count: usize,
    pub order_blocked: bool,
    pub questions: Vec<explain::TableQuestion>,
    pub rows: Vec<Vec<RowChoice>>,
    pub combined: Vec<String>,
    pub single: Vec<String>,
    pub other: Vec<String>,
    pub looks: Vec<String>,
    /// Every pair of mods behind a summary in `looks`, else empty.
    pub look_pairs: Vec<String>,
    pub notes: Vec<String>,
}

use fateloom::order::trials::Preview;

fn choose<'a>(picks: &'a Picks, saved: &'a [SavedPick]) -> impl Fn(&str, &str, &str, &str) -> Option<String> + 'a {
    folder::pick_lookup(saved.iter().chain(&picks.tables))
}

fn live(report: &FolderReport) -> impl Fn(&SavedPick) -> bool + '_ {
    let conflicts = report.conflicts();
    let donors = std::cell::OnceCell::new();
    move |p| {
        conflicts.get(&p.key()).is_some_and(|c| c.options.contains(&p.choice))
            || donors.get_or_init(|| report.donors()).contains(&(p.key(), p.choice.as_str()))
    }
}

/// Put aside the waiting answers that hide a saved one for the same place.
/// The saved one counts again, so the tables have to be merged once more.
fn uncover(report: &FolderReport, picks: &mut Picks, saved: &[SavedPick]) -> bool {
    if picks.tables.is_empty() || saved.is_empty() { return false; }
    let all = picks.tables.len();
    let keys: std::collections::HashSet<_> = saved.iter().map(SavedPick::key).collect();
    let active = live(report);
    picks.tables.retain(|p| !keys.contains(&p.key()) || active(p));
    picks.tables.len() < all
}

fn winners(report: &FolderReport, picks: &Picks) -> Result<(), String> {
    if picks.tables.is_empty() { return Ok(()); }
    let active = live(report);
    let live: Vec<_> = picks.tables.iter().filter(|p| active(p)).cloned().collect();
    if !explain::table_winners(report, &live) {
        return Err(
            "These table choices no longer work together. Clear your unsaved choices and check the mods again.".into(),
        );
    }
    Ok(())
}

pub(super) fn write(
    s: &Settings,
    picks: &Picks,
    cap: Option<&Path>,
    review: &dyn Fn(&FolderReport) -> Result<(), String>,
) -> Result<FolderReport, String> {
    let root = s.mods_root();
    let name = s.out_name();
    let saved = own::picks(&root, &folder::previous_output(&root, name));
    let mut picks = picks.clone();
    loop {
        let again = std::cell::RefCell::new(None);
        let result = version::output::with_priority(&root, name, true, &s.dump(), Some(&picks.versions), |dump| {
            folder::write_reviewed(
                dump,
                &root,
                name,
                !s.last_wins(),
                cap,
                &choose(&picks, &saved),
                &picks.versions,
                &|report| {
                    let mut fewer = picks.clone();
                    if uncover(report, &mut fewer, &saved) {
                        *again.borrow_mut() = Some(fewer);
                        return Err("The saved table choices count again.".into());
                    }
                    review(report)?;
                    winners(report, &picks)
                },
            )
        });
        match again.into_inner() {
            Some(fewer) => picks = fewer,
            None => return result,
        }
    }
}

pub(super) fn read(
    s: &Settings,
    picks: &Picks,
    v: &version::Report,
    can_capture: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<Tables, String> {
    let dir = s.capture_dir();
    let cap = (can_capture && picks.capture && dir.join(folder::DLL_EDITS).is_file()).then_some(dir.as_path());
    let root = s.mods_root();
    let name = s.out_name();
    let saved = own::picks(&root, &folder::previous_output(&root, name));
    let mut picks = picks.clone();
    let (state, report) = loop {
        let mut state = Preview::default();
        let report = version::output::with_priority(&root, name, false, &s.dump(), Some(&picks.versions), |dump| {
            folder::preview_folder(
                dump,
                &root,
                name,
                !s.last_wins(),
                cap,
                &choose(&picks, &saved),
                v,
                &mut state,
                cancelled,
            )
        })?;
        if !uncover(&report, &mut picks, &saved) {
            break (state, report);
        }
    };
    winners(&report, &picks)?;
    describe(&s.dump(), v, state, report, None, cancelled)
}

impl Tables {
    /// None where only a fresh read can tell.
    pub(super) fn answer(
        mut self,
        s: &Settings,
        picks: &Picks,
        v: &version::Report,
        delta: &[SavedPick],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<Self>, String> {
        let dump = s.dump();
        // The winner can change which companion files are needed and which screens need a warning.
        if delta.iter().any(|p| matches!(p.sheet.as_str(), fateloom::assets::FILES | fateloom::assets::ARCHIVE)
            && fateloom::assets::kind(&p.path).is_some()) {
            return Ok(None);
        }
        self.state.answer(&dump, &mut self.report, delta)?;
        let root = s.mods_root();
        let saved = own::picks(&root, &folder::previous_output(&root, s.out_name()));
        // This preview can rest on a saved answer that an earlier one had
        // uncovered. A real refusal comes back from the fresh read.
        if uncover(&self.report, &mut picks.clone(), &saved) || winners(&self.report, picks).is_err() {
            return Ok(None);
        }
        describe(
            &dump,
            v,
            self.state,
            self.report,
            Some((&delta[0].path, self.questions)),
            cancelled,
        )
        .map(Some)
    }
}

fn describe(
    dump: &Dump,
    v: &version::Report,
    mut state: Preview,
    report: FolderReport,
    previous: Option<(&str, Vec<explain::TableQuestion>)>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Tables, String> {
    // Every conflict in a folder preview has retained its audited inputs.
    // Never fall back to a whole second folder read for a missing option.
    let mut summary = explain::table_page(
        dump,
        &report,
        "USen",
        &|_| Err("Read mods again.".into()),
        &mut state.labels,
        previous.as_ref().map(|p| p.0),
        cancelled,
    );
    for q in &mut summary.questions {
        let question = &mut q.question;
        question.details.retain(|l| !l.starts_with("--pick "));
        if q.picks.first().is_some_and(|p| fateloom::assets::kind(&p.path).is_some()) {
            continue;
        }
        // Missing translations can leave row IDs and model or column
        // codes in an otherwise plain subject. Keep those in Details.
        if technical(&question.subject) {
            let heading = if question.subject.starts_with("The look of") {
                "Which look should the game use?"
            } else {
                "Which changes should the game use?"
            };
            question
                .details
                .insert(0, std::mem::replace(&mut question.subject, heading.into()));
        }
        for o in question.options.iter_mut().chain(&mut q.extra) {
            if technical(&o.effect) {
                question.details.push(format!("{} — {}", o.name, o.effect));
                o.effect = format!("Use this version for {} values. See Details.", o.apply.len());
            } else if let Some(p) = o.apply.first() {
                if o.apply.iter().all(|k| k.what == p.what) {
                    label_number(&question.subject, &p.what, &mut o.effect);
                }
            }
        }
    }
    if let Some((path, mut questions)) = previous {
        let family = fateloom::order::family(path).0;
        // (questions about texts and other files are always asked anew)
        questions.retain(|q| fateloom::assets::kind(&q.picks[0].path).is_none() && !fateloom::order::family(&q.picks[0].path).0.eq_ignore_ascii_case(family));
        questions.append(&mut summary.questions);
        questions.sort_by_cached_key(|q| {
            let path = &q.picks[0].path;
            (fateloom::assets::kind(path).is_none()).then(|| fateloom::order::family(path).0.to_lowercase()).map_or((1, String::new()), |f| (0, f))
        });
        summary.questions = questions;
    }
    let (looks, mut notes) = group_notes(
        &summary.look_warnings,
        &summary.look_details,
        summary.notes,
        v.warnings().map(str::to_owned).collect(),
    );
    let look_pairs = if summary.look_details.len() > looks::FEW {
        summary.look_details.iter().map(ToString::to_string).collect()
    } else {
        vec![]
    };
    if report.capture_used {
        notes.push("This preview includes the previous recording. Weave records the edits again.".into());
    }
    for (m, path, why) in &report.kept_live {
        notes.push(format!("{m} still changes {path} in the game because {why}."));
    }
    let (mut combined, mut single, mut other) = (vec![], vec![], vec![]);
    let mut conflicts = HashMap::new();
    for f in &report.files {
        let line = format!("{}  ·  {}", f.path, f.mods.join(", "));
        match &f.outcome {
            folder::Outcome::Merged { conflicts: cs } if cs.is_empty() => {
                if report.changes.get(&f.path).is_some_and(|edits| edits.iter().any(|e| e.sheet == fateloom::assets::FILES))
                    && fateloom::assets::kind(&f.path).is_some() {
                    if f.mods.iter().any(|m| m == fateloom::merge::GAME_VALUE) {
                        other.push(format!("{} is kept as in the game.", f.path));
                    } else {
                        other.push(line);
                    }
                } else if f.mods.len() > 1 {
                    combined.push(line)
                } else {
                    single.push(line)
                }
            }
            folder::Outcome::Merged { conflicts: cs } => {
                for c in cs {
                    conflicts.insert((&f.path, &c.sheet, &c.row, &c.what), &c.options);
                }
            }
            folder::Outcome::Removed { by } => {
                other.push(format!("{} takes {} out of the game.", by.join(", "), f.path))
            }
            folder::Outcome::WholeFile { why, used } => {
                other.push(format!("{line}. The game uses {used}’s file. {why}"))
            }
        }
    }
    let rows = summary
        .questions
        .iter()
        .map(|q| {
            q.picks
                .iter()
                .filter_map(|p| {
                    let options = conflicts.get(&(&p.path, &p.sheet, &p.row, &p.what))?;
                    Some(RowChoice {
                        pick: p.clone(),
                        options: options.to_vec(),
                    })
                })
                .collect()
        })
        .collect();
    Ok(Tables {
        count: report.changes.len(),
        order_blocked: !report.order_blockers.is_empty(),
        state,
        report,
        questions: summary.questions,
        rows,
        combined,
        single,
        other,
        looks,
        look_pairs,
        notes,
    })
}

fn label_number(subject: &str, column: &str, effect: &mut String) {
    if !effect
        .split_whitespace()
        .next()
        .is_some_and(|n| n.trim_end_matches([',', '%']).parse::<f64>().is_ok())
    {
        return;
    }
    let translated = explain::column(column);
    let name = if technical(column) || translated.is_empty() || !translated.is_ascii() {
        "Value"
    } else {
        &translated
    };
    if !subject.to_lowercase().contains(&name.to_lowercase()) {
        *effect = format!("{name} {effect}");
    }
}

#[test]
fn numbers_keep_their_meaning_after_simplifying_a_heading() {
    for (title, col, expected) in [
        ("Shop", "Price", "Price 4"),
        ("Shop / price", "Price", "4"),
        ("Shop", "MID_PRICE", "Value 4"),
        ("Items / uses", "耐久", "4"),
        ("Shop", "未知", "Value 4"),
    ] {
        let mut effect = "4".to_owned();
        label_number(title, col, &mut effect);
        assert_eq!(effect, expected);
    }
}

fn technical(s: &str) -> bool {
    s.contains('_') || s.contains("0x") || s.contains("(column ") || s.contains("column #")
}

#[test]
fn headings_keep_unknown_ids_under_details() {
    assert!(technical("The look of ABC_12"));
    assert!(technical("one entry (column 3)"));
    assert!(!technical("Shop prices for 2 items"));
}

fn group_notes(
    late: &[looks::Reach],
    pairs: &[looks::Note],
    notes: Vec<String>,
    mut seen: BTreeSet<String>,
) -> (Vec<String>, Vec<String>) {
    let looks = late
        .iter()
        .map(ToString::to_string)
        .chain(looks::summarize(pairs))
        .filter(|s| seen.insert(s.clone()))
        .collect();
    (looks, notes.into_iter().filter(|s| seen.insert(s.clone())).collect())
}

#[test]
fn looks_are_only_listed_once_and_version_messages_stay_on_overview() {
    use looks::{Kind, Note, Reach};
    let warning = Reach {
        name: "Mist".into(),
        count: 1,
        examples: vec!["hair".into()],
        overridden_mods: BTreeSet::from(["Rain".into()]),
    };
    let note = Note {
        kind: Kind::Overlap,
        mods: ["Mist".into(), "Rain".into()],
        count: 1,
        by_mod: [1, 0],
        examples: vec![],
    };
    let all = vec![
        warning.to_string(),
        note.to_string(),
        "Wrong game".into(),
        "Other".into(),
    ];
    let (looks, notes) = group_notes(
        &[warning.clone()],
        &[note.clone(), note.clone()],
        all,
        BTreeSet::from(["Wrong game".into()]),
    );
    assert_eq!(looks, [warning.to_string(), note.to_string()]);
    assert_eq!(notes, ["Other"]);

    // Many pairs: the summary stands with the looks, not among the other notes.
    let many = vec![note.clone(); looks::FEW + 1];
    let summary = looks::summarize(&many);
    let (looks, notes) = group_notes(&[], &many, summary.clone(), BTreeSet::new());
    assert_eq!((looks, notes), (summary, vec![]));
}
