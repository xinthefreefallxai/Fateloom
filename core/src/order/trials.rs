use crate::folder::{Dump, FolderReport, SavedPick};
use crate::merge::{checked_sheets, roundtrip, Refusal};
use crate::sheet::Sheets;
use std::collections::HashMap;
use std::ops::Range;

/// Kept only by a read-only window preview. Drop this with the report if
/// the inputs change or an answer fails. The writer always starts fresh.
#[derive(Default)]
pub struct Preview {
    pub(crate) links: crate::references::Links,
    pub(crate) looks: super::looks::Review,
    pub(crate) file_notes: HashMap<String, Range<usize>>,
    pub(crate) derived: Range<usize>,
    pub labels: crate::explain::TableLabels,
}

impl Preview {
    pub fn answer(
        &mut self,
        dump: &Dump,
        report: &mut FolderReport,
        delta: &[SavedPick],
    ) -> Result<(), String> {
        let path = &delta.first().ok_or("Choose a table first.")?.path;
        if crate::assets::kind(path).is_some() {
            return files(report, delta);
        }
        if !delta.iter().all(|p| same_family(&p.path, path)) {
            return Err("These choices need a new preview.".into());
        }
        let mut replacements = HashMap::new();
        let mut parts = HashMap::new();
        let replay = report
            .trials
            .replay(path, delta, &mut |t, siblings, mods, merged, proof| {
                let mut notes = Vec::new();
                siblings.replacement_notes(&t.path, &t.base, mods, &t.names, merged, &mut notes);
                notes.extend(proof.notes.iter().map(|n| format!("In {}, {n}", t.path)));
                replacements.insert(t.path.clone(), notes);
                self.links.record(&t.path, &t.base, mods, &t.names, merged);
                self.looks.merged(&t.path, &t.names, merged, &proof.looks);
                if siblings.file != 0 {
                    parts.insert(siblings.file, merged.clone());
                }
            })
            .map_err(|e| e.to_string())?;
        if !crate::explain::table_winners(&replay, delta) {
            return Err("These choices no longer work together. Check your table choices.".into());
        }
        for file in replay.files {
            if let Some(old) = report.files.iter_mut().find(|f| f.path == file.path) {
                old.outcome = file.outcome;
            }
        }
        report.changes.extend(replay.changes);
        // Commit the new choices and the siblings on which subsequent
        // option trials depend, including a later question in the main file.
        // The folder pass processes parts in file-name order and the main
        // table last. That can differ from the numeric suffix order.
        let mut earlier = std::collections::HashSet::new();
        for t in report
            .trials
            .0
            .iter_mut()
            .filter(|t| same_family(&t.path, path))
        {
            for p in delta
                .iter()
                .filter(|p| p.path.eq_ignore_ascii_case(&t.path))
            {
                t.selected.insert(
                    (p.sheet.clone(), p.row.clone(), p.what.clone()),
                    p.choice.clone(),
                );
            }
            if t.downstream {
                for (file, table) in &mut t.parts.siblings {
                    if let Some(other) = parts.get(file).filter(|_| earlier.contains(file)) {
                        table.clone_from(other);
                    }
                }
            }
            earlier.insert(t.parts.file);
        }
        if same_family(path, "GameData/AssetTable") || same_family(path, "GameData/Person") {
            if same_family(path, "GameData/Person") {
                self.looks.read_people(dump);
            }
            report.look_details = self.looks.notes();
            report.look_original_warnings = self.looks.warnings();
            report
                .look_warnings
                .clone_from(&report.look_original_warnings);
            self.labels
                .localize(dump, &mut report.look_details, &mut report.look_warnings);
            report.look_notes.clear();
            if report.look_details.len() <= super::looks::FEW {
                report.look_notes.clone_from(&report.look_details);
            }
        }
        let mut notes = super::looks::summarize(&report.look_details);
        notes.extend(report.look_warnings.iter().map(ToString::to_string));
        notes.extend(self.links.missing());
        let mut ranges = self
            .file_notes
            .iter_mut()
            .map(|(k, r)| (r, replacements.remove(k)))
            .collect::<Vec<_>>();
        ranges.sort_by_key(|(r, _)| (r.start, r.end));
        ranges.push((&mut self.derived, Some(notes)));
        let mut shift = 0isize;
        for (range, replace) in ranges {
            *range =
                range.start.saturating_add_signed(shift)..range.end.saturating_add_signed(shift);
            if let Some(lines) = replace {
                shift += lines.len() as isize - range.len() as isize;
                let len = lines.len();
                report.notes.splice(range.clone(), lines);
                range.end = range.start + len;
            }
        }
        Ok(())
    }
}

/// Texts, layouts and whole files never depend on each other, so each answer stands by itself.
fn files(report: &mut FolderReport, delta: &[SavedPick]) -> Result<(), String> {
    let mut requested: HashMap<_, _> = delta.iter().map(|p| (p.key(), &p.choice)).collect();
    for f in &mut report.files {
        if crate::assets::kind(&f.path).is_none() { continue; }
        if let crate::folder::Outcome::Merged { conflicts } = &mut f.outcome {
            for c in conflicts {
                let key = crate::folder::pick_key(&f.path, &c.sheet, &c.row, &c.what);
                if let Some(choice) = requested.remove(&key) {
                    if !c.options.contains(choice) { return Err("These choices need a new preview.".into()); }
                    c.chosen.clone_from(choice);
                    c.picked = true;
                    report.changes.entry(f.path.clone()).or_default();
                }
            }
        }
    }
    if !requested.is_empty() { return Err("These choices need a new preview.".into()); }
    Ok(())
}

#[derive(Default)]
pub struct Trials(pub(crate) Vec<Trial>);

impl std::fmt::Debug for Trials {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|t| &t.path))
            .finish()
    }
}

pub(crate) struct Trial {
    pub(crate) path: String,
    pub(crate) base: Sheets,
    pub(crate) mods: Vec<Sheets>,
    pub(crate) names: Vec<String>,
    pub(crate) parts: crate::order::Parts,
    pub(crate) selected: HashMap<(String, String, String), String>,
    pub(crate) downstream: bool,
}

pub(crate) fn same_family(x: &str, y: &str) -> bool {
    crate::order::family(x)
        .0
        .eq_ignore_ascii_case(crate::order::family(y).0)
}

impl Trials {
    /// A checked group option remains valid when a later click only changes
    /// keys that option overwrites. Every other pick in the family counts.
    pub(crate) fn option_key(&self, delta: &[SavedPick]) -> Vec<String> {
        let mut key = delta
            .iter()
            .map(crate::folder::pick_line)
            .collect::<Vec<_>>();
        key.push(String::new());
        for t in self
            .0
            .iter()
            .filter(|t| same_family(&t.path, &delta[0].path))
        {
            for ((sheet, row, what), choice) in &t.selected {
                if !delta.iter().any(|p| p.fits(&t.path, sheet, row, what)) {
                    key.push(crate::folder::pick_line(&SavedPick {
                        path: t.path.clone(),
                        sheet: sheet.clone(),
                        row: row.clone(),
                        what: what.clone(),
                        choice: choice.clone(),
                    }));
                }
            }
        }
        key[delta.len() + 1..].sort();
        key
    }
    pub(crate) fn check(
        &self,
        picks: &[crate::folder::SavedPick],
    ) -> Option<Result<crate::folder::FolderReport, String>> {
        let family = &picks.first()?.path;
        if !self.0.iter().any(|t| same_family(&t.path, family)) {
            return None;
        }
        Some(
            self.replay(family, picks, &mut |_, _, _, _, _| {})
                .map_err(|e| e.to_string()),
        )
    }

    fn replay(
        &self,
        family: &str,
        picks: &[crate::folder::SavedPick],
        observe: &mut dyn FnMut(&Trial, &super::Parts, &[Sheets], &Sheets, &crate::check::Proof),
    ) -> Result<crate::folder::FolderReport, Refusal> {
        use crate::folder::{FileClash, FolderReport, Outcome};
        let mut out = FolderReport::default();
        let mut changed = HashMap::new();
        for t in self.0.iter().filter(|t| same_family(family, &t.path)) {
            if changed.is_empty() && !picks.iter().any(|p| p.path.eq_ignore_ascii_case(&t.path)) {
                continue;
            }
            let choose = |s: &str, r: &str, c: &str| {
                picks
                    .iter()
                    .rev()
                    .find(|p| p.fits(&t.path, s, r, c))
                    .map(|p| p.choice.clone())
                    .or_else(|| {
                        t.selected
                            .get(&(s.to_owned(), r.to_owned(), c.to_owned()))
                            .cloned()
                    })
            };
            let (mut siblings, mut inputs);
            let (parts, mods) = if t.downstream {
                siblings = crate::order::Parts {
                    file: t.parts.file,
                    siblings: t.parts.siblings.clone(),
                };
                for (i, table) in &mut siblings.siblings {
                    if let Some(other) = changed.get(i) {
                        table.clone_from(other);
                    }
                }
                inputs = t.mods.clone();
                for m in &mut inputs {
                    siblings.read_order(m);
                    siblings
                        .prepare_checked(&t.base, m)
                        .map_err(Refusal::Failed)?;
                }
                (&siblings, &inputs)
            } else {
                (&t.parts, &t.mods)
            };
            let (merged, conflicts, proof) =
                checked_sheets(&t.base, mods, &t.names, &choose, parts)?;
            roundtrip(&merged)?;
            observe(t, parts, mods, &merged, &proof);
            out.changes.insert(t.path.clone(), proof.changes);
            changed.insert(parts.file, merged);
            out.files.push(FileClash {
                path: t.path.clone(),
                mods: t.names.clone(),
                outcome: Outcome::Merged { conflicts },
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use crate::folder::{Dump, FileClash, FolderReport, Outcome};
    use crate::sheet::{
        tests::{r3, sheet, table_of},
        Sheets,
    };
    #[test]
    fn each_answer_uses_only_the_recorded_table_family() {
        let table = |v| {
            table_of(&Sheets {
                extra: [0; 16],
                sheets: vec![sheet("demo", vec![r3(Some("key"), "toy", v, &[])])],
            })
        };
        let mut report = FolderReport::default();
        for path in ["GameData/First.bin", "GameData/Second.bin"] {
            let mods = [("Rain".into(), table(2)), ("Mist".into(), table(3))];
            let (_, conflicts, _) = crate::merge::audited_for_report(
                &table(1),
                &mods,
                &|_, _, _| None,
                &Default::default(),
                &mut |_, _| {},
                &mut |_, _, _, _, _| {},
                Some((path, &mut report.trials)),
            )
            .unwrap();
            report.files.push(FileClash {
                path: path.into(),
                mods: vec![],
                outcome: Outcome::Merged { conflicts },
            });
        }
        let qs = crate::explain::table_questions(
            &Dump::one(std::path::Path::new(".")),
            &report,
            "USen",
            &|_| panic!("whole folder replay"),
        );
        assert_eq!(qs.len(), 2);
        for q in qs {
            assert!(q.question.options.len() >= 2);
            for o in q.question.options {
                let checked = report.trials.check(&o.apply).unwrap().unwrap();
                assert!(crate::explain::table_winners(&checked, &o.apply));
                assert_eq!(checked.files.len(), 1);
            }
        }
    }
}
