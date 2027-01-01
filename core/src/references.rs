//! Hints only: neither a string nor a data column declares its target file.
//! Infer from this player's version, never from a mod or a bundled list.

use crate::folder::Dump;
use crate::sheet::{Body, Sheets, Val};
use crate::table::Table;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;

type Set = HashSet<String>;

#[derive(Default)]
struct Index {
    definitions: Set,
    values: Vec<Set>,
}

fn collect(value: &Val, set: &mut Set) {
    match value {
        Val::Data(Some(s), _) | Val::Str(Some(s)) if !s.is_empty() && s != ">" => {
            set.insert(s.clone());
        }
        Val::List { items, .. } => {
            for item in items {
                collect(item, set)
            }
        }
        _ => {}
    }
}

fn index(s: &Sheets) -> Vec<Index> {
    s.sheets
        .iter()
        .map(|sheet| {
            let mut i = Index {
                values: vec![Set::new(); sheet.cols.len()],
                ..Default::default()
            };
            let mut define = |key: &Option<String>, labelled: bool| {
                if let Some(k) = key.as_ref().filter(|k| labelled && !k.is_empty() && *k != ">") {
                    i.definitions.insert(k.clone());
                }
            };
            let mut add = |r: &crate::sheet::Row| {
                for (v, set) in r.cells.iter().zip(&mut i.values) {
                    collect(v, set)
                }
            };
            match &sheet.body {
                Body::Rows(rs) => {
                    for r in rs {
                        define(&r.key, r.labelled);
                        add(r)
                    }
                }
                Body::Groups(gs) => {
                    for g in gs {
                        define(&g.key, g.labelled);
                        for r in &g.rows {
                            add(r)
                        }
                    }
                }
            }
            i
        })
        .collect()
}

#[derive(Default)]
struct File {
    game: Vec<Index>,
    mods: BTreeMap<String, Vec<Index>>,
    merged: Option<Vec<Index>>,
}

impl File {
    fn result(&self, i: usize) -> &Index {
        &self.merged.as_ref().unwrap_or(&self.game)[i]
    }
    fn alone(&self, name: &str, i: usize) -> &Index {
        &self.mods.get(name).unwrap_or(&self.game)[i]
    }
}

#[derive(Default)]
pub(crate) struct Links(BTreeMap<String, File>);

impl Links {
    pub fn record(&mut self, path: &str, base: &Sheets, mods: &[Sheets], names: &[String], out: &Sheets) {
        self.0.insert(
            path.into(),
            File {
                game: index(base),
                mods: names.iter().cloned().zip(mods.iter().map(index)).collect(),
                merged: Some(index(out)),
            },
        );
    }

    pub fn warnings(&mut self, dump: &Dump) -> Vec<String> {
        if self.0.is_empty() {
            return vec![];
        }
        // Include untouched consumers too. Prefer the patch for every path.
        let mut paths = BTreeMap::new();
        for root in &dump.roots {
            let mut files = Vec::new();
            crate::folder::files_below(&root.join("GameData"), "GameData", &mut files);
            for p in files
                .into_iter()
                .filter(|p| p.to_ascii_lowercase().ends_with(".bin"))
            {
                paths
                    .entry(p.to_ascii_lowercase())
                    .or_insert((root.join(&p), p));
            }
        }
        // Independent original files can be indexed in parallel. Keep
        // the same patch precedence and deterministic map as a serial read.
        let paths = std::sync::Mutex::new(
            paths
                .into_values()
                .filter(|(_, path)| !self.0.contains_key(path)),
        );
        let count = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(4);
        let files = std::thread::scope(|scope| {
            let runs = (0..count)
                .map(|_| {
                    scope.spawn(|| {
                        let mut found = Vec::new();
                        loop {
                            let next = paths.lock().unwrap().next();
                            let Some((p, path)) = next else { break };
                            if let Some(s) = fs::read(p)
                                .ok()
                                .and_then(|b| Table::read(&b).ok())
                                .and_then(|t| Sheets::read(&t).ok())
                            {
                                found.push((
                                    path,
                                    File {
                                        game: index(&s),
                                        ..Default::default()
                                    },
                                ));
                            }
                        }
                        found
                    })
                })
                .collect::<Vec<_>>();
            runs.into_iter()
                .flat_map(|r| r.join().unwrap())
                .collect::<Vec<_>>()
        });
        self.0.extend(files);
        self.missing()
    }

    pub(crate) fn missing(&self) -> Vec<String> {
        let mut definitions: HashMap<&str, Vec<(&str, usize)>> = HashMap::new();
        for (path, f) in &self.0 {
            for (i, s) in f.game.iter().enumerate() {
                for key in &s.definitions {
                    definitions.entry(key).or_default().push((path, i));
                }
            }
        }
        let mut warnings = BTreeMap::new();
        for (path, f) in &self.0 {
            for (i, s) in f.game.iter().enumerate() {
                for (c, col) in s.values.iter().enumerate() {
                    // Five distinct non-empty examples, complete coverage, only one
                    // possible labelled target across all sheets (including this one).
                    if col.len() < 5 {
                        continue;
                    }
                    let Some(candidates) = definitions.get(col.iter().next().unwrap().as_str()) else {
                        continue;
                    };
                    let mut matching = candidates
                        .iter()
                        .copied()
                        .filter(|&(p, j)| col.is_subset(&self.0[p].game[j].definitions));
                    let Some((target, j)) = matching.next() else { continue };
                    if target == path || matching.next().is_some() {
                        continue;
                    }
                    let provider = &self.0[target];
                    let users = &f.result(i).values[c];
                    let available = &provider.result(j).definitions;
                    if f.merged.is_none() && provider.merged.is_none() {
                        continue;
                    }
                    for key in users.difference(available) {
                        let info = warnings
                            .entry((target, j, key))
                            .or_insert_with(|| (path, BTreeSet::new(), BTreeSet::new()));
                        for name in f.mods.keys().chain(provider.mods.keys()) {
                            let uses = f.alone(name, i).values[c].contains(key);
                            let has = provider.alone(name, j).definitions.contains(key);
                            if uses && !has {
                                info.1.insert(name.as_str());
                            }
                            if uses != col.contains(key) || has != provider.game[j].definitions.contains(key) {
                                info.2.insert(name.as_str());
                            }
                        }
                    }
                }
            }
        }
        warnings.into_iter().map(|((target,_,key),(path,alone,affected))|{
            let reason=if alone.is_empty() {
                format!("Only missing when these mods are combined: {}.",affected.into_iter().collect::<Vec<_>>().join(", "))
            } else {
                format!("Already missing with each of these mods alone: {}.",alone.into_iter().collect::<Vec<_>>().join(", "))
            };
            format!("{path} may need {key}, which is missing from {target}. {reason} Check for a required companion mod or choose a different version.")
        }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::tests::{r3, sheet};
    fn data(keys: &[&str], users: bool) -> Sheets {
        let rs = keys
            .iter()
            .enumerate()
            .map(|(i, k)| {
                if users {
                    r3(Some(&format!("user{i}")), k, 1, &[k])
                } else {
                    r3(Some(k), "constant", 1, &[])
                }
            })
            .collect();
        Sheets {
            extra: [0; 16],
            sheets: vec![sheet("one", rs)],
        }
    }

    #[test]
    fn deduplicates_lists_and_scalar_links_and_distinguishes_preexisting_gaps() {
        let base = data(&["a", "b", "c", "d", "e", "f"], false);
        let removed = data(&["a", "b", "c", "d", "e", "g"], false);
        let source = data(&["a", "b", "c", "d", "e"], true);
        let uses = data(&["a", "b", "c", "d", "e", "f", "missing"], true);
        let mut links = Links::default();
        links.record("things", &base, &[removed.clone()], &["Renamer".into()], &removed);
        links.record("users", &source, &[uses.clone()], &["Consumer".into()], &uses);
        let w = links.missing();
        assert_eq!(w.len(), 2);
        assert!(w[0].contains("Only missing") && w[0].contains("Renamer") && w[0].contains("Consumer"));
        assert!(w[1].contains("Already missing") && w[1].contains("Consumer"));
        let fixed = data(&["a", "b", "c", "d", "e", "f", "missing"], false);
        links.record("things", &base, &[fixed.clone()], &["Companion".into()], &fixed);
        assert!(links.missing().is_empty());
        links.record("things", &base, &[removed.clone()], &["Renamer".into()], &removed);
        links.record("users", &uses, &[], &[], &uses);
        // A column with incomplete coverage in the original is not a reliable link.
        assert!(links.missing().is_empty());
        let all = data(&["a", "b", "c", "d", "e", "f"], true);
        links.record("users", &all, &[], &[], &all);
        assert!(links.missing()[0].contains("Renamer"));
    }
}
