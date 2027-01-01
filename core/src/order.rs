//! Sheet loading, with source positions retained for the final check.
//! Offsets are from main 131072. The plain loader at 0x7f8c80 on 1.2.0
//! follows the same rules.
#[path = "order/looks.rs"]
pub mod looks;
pub(crate) mod rank;
pub mod trials;
#[path = "order/verify.rs"]
mod verify;
pub(crate) use verify::insertion_order;
use crate::sheet::{Body, Sheet, Sheets};
use std::collections::HashMap;

/// 0x66cc80. Keep the directory, including HubDispos.
pub const SUFFIXES: [&str; 6] = ["", "_P0", "_P1", "_P2", "_P3", "_2nd"];

pub fn family(path: &str) -> (&str, usize) {
    let stem = path
        .rsplit_once('.')
        .filter(|(_, ext)| ext.eq_ignore_ascii_case("bin"))
        .map_or(path, |(s, _)| s);
    for (i, suffix) in SUFFIXES.iter().enumerate().skip(1) {
        if let Some((base, tail)) = stem.split_at_checked(stem.len().saturating_sub(suffix.len())) {
            if tail.eq_ignore_ascii_case(suffix) {
                return (base, i);
            }
        }
    }
    (stem, 0)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Source {
    pub file: usize,
    pub group: Option<usize>,
    pub index: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LoadedRow {
    pub source: Source,
    pub line: u16,
    pub number: usize,
}

#[derive(Debug)]
pub struct LoadedGroup {
    pub file: usize,
    pub index: usize,
    pub line: u16,
    pub rows: Vec<LoadedRow>,
}

#[derive(Default, Debug)]
pub struct Loaded {
    pub files: usize,
    pub rows: Vec<LoadedRow>,
    pub groups: Vec<LoadedGroup>,
    /// The victim can differ from the row found by name.
    pub replacements: Vec<(Source, Source)>,
}

pub fn compatible(a: &Sheet, b: &Sheet) -> bool {
    a.name == b.name && a.kind == b.kind && a.date == b.date && a.row_size == b.row_size
}

fn register<'a>(names: &mut HashMap<&'a str, u16>, key: Option<&'a str>, line: u16, replace: bool) {
    if let Some(k) = key {
        for name in [Some(k), k.split_once('_').map(|(_, short)| short)]
            .into_iter()
            .flatten()
        {
            if replace {
                names.insert(name, line);
            } else {
                names.entry(name).or_insert(line);
            }
        }
    }
}

/// Supply files in SUFFIXES order. Count only compatible sheets.
pub fn load<'a>(sheet: &Sheet, files: impl IntoIterator<Item = (usize, &'a Sheets)>) -> Loaded {
    let parts: Vec<_> = files
        .into_iter()
        .filter_map(|(file, t)| Some((file, t.sheets.iter().find(|s| compatible(sheet, s))?)))
        .collect();
    let mut out = Loaded {
        files: parts.len(),
        ..Loaded::default()
    };
    let mut names = HashMap::new();
    let mut lines = HashMap::new();
    let mut groups = HashMap::new();
    for (n, (file, s)) in parts.into_iter().enumerate() {
        match &s.body {
            Body::Rows(rows) => {
                // 0x7f97bc..0x7f990c: queue replacements, then apply them
                // through the first slot registered for the old line.
                // Do not rebuild this map after a replacement.
                let mut pending = Vec::new();
                for (index, r) in rows.iter().enumerate() {
                    let source = Source {
                        file,
                        group: None,
                        index,
                    };
                    if n > 0 && r.labelled {
                        if let Some(&i) = r
                            .key
                            .as_deref()
                            .and_then(|k| names.get(k))
                            .and_then(|l| lines.get(l))
                        {
                            pending.push((i, source, r.key.as_deref()));
                            continue;
                        }
                    }
                    lines.entry(r.line).or_insert(out.rows.len());
                    register(&mut names, r.key.as_deref(), r.line, false);
                    out.rows.push(LoadedRow {
                        source,
                        line: r.line,
                        number: index,
                    });
                }
                for (i, source, key) in pending {
                    let old: LoadedRow = out.rows[i];
                    out.replacements.push((old.source, source));
                    let line = old.line.wrapping_add(1);
                    out.rows[i] = LoadedRow {
                        source,
                        line,
                        number: i,
                    };
                    register(&mut names, key, line, true);
                }
            }
            Body::Groups(gs) => {
                // 0x8ae814..0x8ae924: append children to the first group
                // with this label. Unlabelled groups share hash zero.
                for (index, g) in gs.iter().enumerate() {
                    let key = g.key.as_deref().filter(|_| g.labelled);
                    let i = if out.files > 1 {
                        *groups.entry(key).or_insert(out.groups.len())
                    } else {
                        out.groups.len()
                    };
                    if i == out.groups.len() {
                        out.groups.push(LoadedGroup {
                            file,
                            index,
                            line: g.line,
                            rows: Vec::new(),
                        });
                    }
                    out.groups[i]
                        .rows
                        .extend(g.rows.iter().enumerate().map(|(j, r)| LoadedRow {
                            source: Source {
                                file,
                                group: Some(index),
                                index: j,
                            },
                            line: r.line,
                            number: j,
                        }));
                }
            }
        }
    }
    // 0x7f9b20, 0x7fb0e0, 0x7fa02c and 0x8aec4c..0x8aec78.
    if out.files > 1 {
        out.groups.sort_by_key(|g| g.line);
        for list in std::iter::once(&mut out.rows).chain(out.groups.iter_mut().map(|g| &mut g.rows))
        {
            list.sort_by_key(|r| r.line);
            for (i, r) in list.iter_mut().enumerate() {
                r.number = i;
            }
        }
    }
    out
}

/// Siblings that will be installed next to this file. The file being
/// merged isn't a sibling, even if several mods supply it.
#[derive(Default)]
pub struct Parts {
    pub file: usize,
    pub siblings: Vec<(usize, Sheets)>,
}

impl Parts {
    pub fn sorted(&self, s: &Sheet) -> bool {
        self.siblings
            .iter()
            .any(|(i, t)| *i != self.file && t.sheets.iter().any(|a| compatible(s, a)))
    }

    pub fn read_order(&self, t: &mut Sheets) {
        for s in &mut t.sheets {
            if !self.sorted(s) {
                continue;
            }
            match &mut s.body {
                Body::Rows(rs) => rs.sort_by_key(|r| r.line),
                Body::Groups(gs) => {
                    gs.sort_by_key(|g| g.line);
                    for g in gs {
                        g.rows.sort_by_key(|r| r.line);
                    }
                }
            }
        }
    }
}

use crate::check::Entry;
use std::collections::HashSet;

impl Entry<'_> {
    pub(crate) fn line(self) -> u16 {
        match self {
            Entry::R(r) => r.line,
            Entry::G(g) => g.line,
        }
    }
}

// A longest increasing subsequence identifies stationary originals. Moving
// one row to the top must not renumber all the rows it passed.
pub(crate) fn stationary(map: &[Option<usize>]) -> Vec<bool> {
    let mut tails: Vec<usize> = Vec::new();
    let mut prev = vec![None; map.len()];
    for (j, &x) in map.iter().enumerate() {
        if x.is_none() {
            continue;
        }
        let i = tails.partition_point(|&k| map[k] < x);
        if i > 0 {
            prev[j] = Some(tails[i - 1]);
        }
        if i == tails.len() {
            tails.push(j);
        } else {
            tails[i] = j;
        }
    }
    let mut keep = vec![false; map.len()];
    let mut at = tails.last().copied();
    while let Some(j) = at {
        keep[j] = true;
        at = prev[j];
    }
    keep
}

// The smallest line in this file that follows a sibling row. On a
// tie earlier files precede later ones. Replacement rows occupy slots
// in the original file, not the part's ordinary tie position.
#[derive(Default)]
struct Slots {
    after: Vec<u16>,
    blocked: HashSet<u16>,
}
impl Slots {
    fn add(&mut self, file: usize, other: usize, line: u16) {
        if other == file {
            return;
        }
        if let Some(next) = line.checked_add(u16::from(other > file)) {
            self.after.push(next);
        }
    }

    fn assign(&mut self, base: &[Entry], copy: &[Entry]) -> (Vec<Option<usize>>, Vec<u16>) {
        let map = crate::check::alignment(base, copy);
        let fixed = stationary(&map);
        let renumbered = map
            .iter()
            .enumerate()
            .any(|(j, x)| fixed[j] && x.is_some_and(|i| base[i].line() != copy[j].line()));
        let first = map
            .iter()
            .enumerate()
            .find_map(|(j, x)| x.filter(|_| fixed[j]).map(|i| base[i].line()));
        let mut above = first.map(|l| l.saturating_sub(1)).unwrap_or(0);
        self.after.sort_unstable();
        let mut lines = Vec::with_capacity(copy.len());
        let mut started = false;
        for (j, r) in copy.iter().enumerate() {
            if let Some(i) = map[j].filter(|_| fixed[j]) {
                above = base[i].line();
                started = true;
            } else if !renumbered {
                let donor = r.line();
                let n = self.after.partition_point(|&x| x <= donor);
                let slot = n.checked_sub(1).map(|i| self.after[i]);
                if !started {
                    if first.is_none() {
                        above = donor;
                    }
                    if let Some(&next) = self.after.get(n) {
                        above = above.min(next.saturating_sub(1));
                    }
                }
                if let Some(l) = slot.filter(|l| !self.blocked.contains(l)) {
                    above = above.max(l);
                }
            }
            lines.push(above);
        }
        (map, lines)
    }
}

impl Parts {
    // Two insertions after the same row of this file can still be on
    // opposite sides of a sibling. Use the loaded positions, after label
    // replacement, and ignore line differences inside an empty gap.
    pub(crate) fn boundaries(&self, base: &Sheets, s: &Sheet) -> Vec<u16> {
        if !self.sorted(s) || !matches!(s.body, Body::Rows(_)) {
            return vec![];
        }
        let mut slots = Slots::default();
        for r in self.loaded(base, s).rows {
            slots.add(self.file, r.source.file, r.line);
        }
        slots.after.sort_unstable();
        slots.after
    }

    pub fn loaded(&self, t: &Sheets, s: &Sheet) -> Loaded {
        let mut files: Vec<_> = self.siblings.iter().map(|(i, x)| (*i, x)).collect();
        files.push((self.file, t));
        files.sort_by_key(|p| p.0);
        load(s, files)
    }

    /// The comparison uses the game's lines. Carry only the effect of a
    /// donor line across a gap occupied by another file, never its value.
    pub fn prepare(&self, base: &Sheets, m: &mut Sheets) {
        for (s, t) in base.sheets.iter().zip(&mut m.sheets) {
            if s.body == t.body || !s.same_layout(t) {
                continue;
            }
            let loaded = if self.sorted(s) {
                self.loaded(base, s)
            } else {
                Loaded::default()
            };
            let mut slots = Slots::default();
            match (&s.body, &mut t.body) {
                (Body::Rows(a), Body::Rows(b)) => {
                    let mut seen = HashSet::new();
                    for r in b.iter_mut() {
                        r.labelled = r.key.as_deref().is_some_and(|k| seen.insert(k));
                    }
                    for &(victim, _) in &loaded.replacements {
                        if victim.file == self.file {
                            slots.blocked.insert(a[victim.index].line);
                        }
                    }
                    for r in loaded.rows {
                        slots.add(self.file, r.source.file, r.line);
                    }
                    place_rows(&mut slots, a, b);
                }
                (Body::Groups(a), Body::Groups(b)) => {
                    let mut children = HashMap::new();
                    for g in loaded.groups {
                        slots.add(self.file, g.file, g.line);
                        if g.file == self.file {
                            let child = children.entry(g.index).or_insert_with(Slots::default);
                            for r in g.rows {
                                child.add(self.file, r.source.file, r.line);
                            }
                        }
                    }
                    let (map, lines) = slots.assign(
                        &a.iter().map(Entry::G).collect::<Vec<_>>(),
                        &b.iter().map(Entry::G).collect::<Vec<_>>(),
                    );
                    for ((g, line), x) in b.iter_mut().zip(lines).zip(map) {
                        g.labelled = g.key.is_some();
                        g.line = line;
                        if let Some(i) = x {
                            place_rows(
                                &mut children.remove(&i).unwrap_or_default(),
                                &a[i].rows,
                                &mut g.rows,
                            );
                        } else {
                            let mut prev = 0;
                            for r in &mut g.rows {
                                r.line = r.line.max(prev);
                                prev = r.line;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn place_rows(slots: &mut Slots, a: &[crate::sheet::Row], b: &mut [crate::sheet::Row]) {
    let (_, lines) = slots.assign(
        &a.iter().map(Entry::R).collect::<Vec<_>>(),
        &b.iter().map(Entry::R).collect::<Vec<_>>(),
    );
    for (r, l) in b.iter_mut().zip(lines) {
        r.line = l;
    }
}

pub fn siblings(path: &str) -> impl Iterator<Item = (usize, String)> + '_ {
    let (stem, file) = family(path);
    SUFFIXES
        .iter()
        .enumerate()
        .filter(move |(i, _)| *i != file)
        .map(move |(i, s)| (i, format!("{stem}{s}.bin").to_ascii_lowercase()))
}

impl Parts {
    pub fn read(
        path: &str,
        mut read: impl FnMut(&str) -> Result<Option<Vec<u8>>, String>,
    ) -> Result<Self, String> {
        let mut parts = Parts {
            file: family(path).1,
            ..Default::default()
        };
        for (i, other) in siblings(path) {
            if let Some(data) = read(&other)? {
                let t = crate::table::Table::read(&data)
                    .map_err(|e| format!("Can't read {other}. {e}"))?;
                let sheets =
                    Sheets::read(&t).map_err(|e| format!("Can't check rows in {other}. {e}"))?;
                parts.siblings.push((i, sheets));
            }
        }
        Ok(parts)
    }

    pub fn replacement_notes(
        &self,
        path: &str,
        base: &Sheets,
        mods: &[Sheets],
        names: &[String],
        out: &Sheets,
        notes: &mut Vec<String>,
    ) {
        for (i, s) in out.sheets.iter().enumerate() {
            if !self.sorted(s) {
                continue;
            }
            let Body::Rows(rows) = &s.body else {
                continue;
            };
            let Body::Rows(old) = &base.sheets[i].body else {
                continue;
            };
            for (victim, by) in self.loaded(out, s).replacements {
                if victim.file != self.file {
                    continue;
                }
                let row = &rows[victim.index];
                let Some(key) = row.key.as_ref().filter(|k| !k.starts_with('>')) else { continue };
                let original = old.iter().find(|r| r.key.as_ref() == Some(key));
                if original.is_some_and(|r| r.same(row)) {
                    continue;
                }
                for (m, name) in mods.iter().zip(names) {
                    let Body::Rows(copy) = &m.sheets[i].body else {
                        continue;
                    };
                    if copy.iter().find(|r| r.key.as_ref() == Some(key))
                        .is_some_and(|r| !original.is_some_and(|a| a.same(r)))
                    {
                        notes.push(format!("The game replaces {name}'s change to {key} in {path} with a row from {}{}.bin. Ask the author to edit that file too.",family(path).0,SUFFIXES[by.file]));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::{
        tests::{r3, sheet},
        Group,
    };
    fn file(data: &[(&str, u16)]) -> Sheets {
        let mut s = sheet("s", vec![]);
        s.body = Body::Rows(
            data.iter()
                .map(|&(key, line)| {
                    let mut r = r3(Some(key), "", 0, &[]);
                    r.line = line;
                    r
                })
                .collect(),
        );
        Sheets {
            extra: [0; 16],
            sheets: vec![s],
        }
    }
    #[test]
    fn compare_the_effective_order_and_ignore_renumbering() {
        let a = file(&[("a", 10), ("b", 20)]);
        let moved = file(&[("b", 40), ("a", 20)]);
        let inserted = file(&[("a", 10), ("new", 60000), ("b", 20)]);
        let parts = Parts {
            file: 0,
            siblings: vec![(1, file(&[]))],
        };
        let run = |ctx: &Parts, m: &Sheets| {
            let (t, c, proof) = crate::merge::audited(
                &a.write().unwrap(),
                &[("mod".into(), m.write().unwrap())],
                &|_, _, _| None,
                ctx,
                &mut |_, _| {},
                &mut |_, _, _, _, _| {},
            )
            .unwrap();
            assert!(c.is_empty());
            let t = Sheets::read(&t).unwrap();
            let Body::Rows(r) = &t.sheets[0].body else {
                unreachable!()
            };
            (
                r.iter().map(|r| r.key.clone().unwrap()).collect::<Vec<_>>(),
                proof.changes.len(),
            )
        };
        assert_eq!(run(&parts, &moved).1, 0);
        assert_eq!(run(&parts, &inserted).0, ["a", "b", "new"]);
        assert_eq!(run(&Parts::default(), &inserted).0, ["a", "new", "b"]);
    }
    #[test]
    fn unique_list_merges_shared_additions_even_across_a_part() {
        let base = file(&[("a", 10), ("b", 20)]);
        let parts = Parts { file: 0, siblings: vec![(1, file(&[("part", 15)]))] };
        let add = |line| {
            let mut m = file(&[("a", 10), ("n", line), ("b", 20)]);
            let Body::Rows(rs) = &mut m.sheets[0].body else { unreachable!() };
            rs[1].key = None;
            rs[1].labelled = false;
            m.write().unwrap()
        };
        for (line, count) in [(14, 3), (16, 3)] {
            let (out, c) = crate::merge::merge_table_bytes_in(
                &base.write().unwrap().write(), &[("A", &add(13).write()), ("B", &add(line).write())],
                &|_, _, _| None, &parts,
            ).unwrap();
            assert!(c.is_empty());
            let t = Sheets::read(&crate::table::Table::read(&out).unwrap()).unwrap();
            assert_eq!(t.sheets[0].row_count(), count);
        }
    }

    #[test]
    fn place_on_both_sides_of_a_part_and_avoid_the_heading_trap() {
        let a = file(&[("h", 10), ("head", 11), ("end", 20)]);
        let mut m = file(&[
            ("top", 3),
            ("h", 10),
            ("new", 11),
            ("head", 11),
            ("before", 13),
            ("after", 17),
            ("end", 20),
        ]);
        let parts = Parts {
            file: 0,
            siblings: vec![
                (1, file(&[("h", 40), ("part", 15)])),
                (2, file(&[("h", 50)])),
            ],
        };
        parts.prepare(&a, &mut m);
        let Body::Rows(rs) = &m.sheets[0].body else {
            unreachable!()
        };
        assert_eq!(
            rs.iter().map(|r| r.line).collect::<Vec<_>>(),
            [9, 10, 10, 11, 13, 16, 20]
        );
        let o = parts.loaded(&m, &m.sheets[0]);
        assert_eq!(o.replacements[1].0.index, 3);
        assert_eq!(
            o.rows
                .iter()
                .filter(|r| r.source.file == 0)
                .map(|r| r.source.index)
                .collect::<Vec<_>>(),
            [0, 2, 4, 5, 6]
        );
    }

    #[test]
    fn moved_row_and_group_children_use_their_new_neighbour() {
        let a = file(&[("a", 10), ("b", 20), ("c", 30)]);
        let b = file(&[("b", 20), ("c", 30), ("a", 60)]);
        let (out, _) =
            crate::merge::merge_sheets(&a, &[b], &["M".into()], &|_, _, _| None).unwrap();
        let Body::Rows(rs) = &out.sheets[0].body else {
            unreachable!()
        };
        assert_eq!(rs.iter().map(|r| r.line).collect::<Vec<_>>(), [20, 30, 30]);
        let grouped = |mut t: Sheets| {
            let Body::Rows(rows) = t.sheets[0].body.clone() else {
                unreachable!()
            };
            t.sheets[0].kind = 2;
            t.sheets[0].body = Body::Groups(vec![Group {
                key: Some("g".into()),
                labelled: true,
                f14: 0,
                line: 1,
                w28: 0,
                rows,
            }]);
            t
        };
        let mut m = grouped(file(&[("a", 20), ("new", 21), ("b", 40), ("c", 60)]));
        Parts::default().prepare(&grouped(a), &mut m);
        let Body::Groups(gs) = &m.sheets[0].body else {
            unreachable!()
        };
        assert_eq!(
            gs[0].rows.iter().map(|r| r.line).collect::<Vec<_>>(),
            [10, 10, 20, 30]
        );
    }

    #[test]
    fn new_hub_part_switches_only_its_sheet_and_reports_hidden_edits() {
        let main = file(&[("a", 10), ("b", 20)]);
        let mut changed = file(&[("b", 20), ("a", 10)]);
        let part = file(&[("a", 100)]);
        let parts =
            Parts::read("GameData/HubDispos/Hub_000.bin", |path| {
                Ok((path == "gamedata/hubdispos/hub_000_p2.bin")
                    .then(|| part.write().unwrap().write()))
            })
            .unwrap();
        let Body::Rows(rs) = &mut changed.sheets[0].body else {
            unreachable!()
        };
        rs[1].cells[1] = crate::sheet::tests::n(42);
        parts.read_order(&mut changed);
        let mut notes = Vec::new();
        parts.replacement_notes(
            "Hub_000.bin",
            &main,
            &[changed.clone()],
            &["First".into()],
            &changed,
            &mut notes,
        );
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("First") && notes[0].contains("Hub_000_P2.bin"));
        let mut untouched = main.clone();
        untouched.sheets[0].name = "other".into();
        assert!(!parts.sorted(&untouched.sheets[0]));
    }

    #[test]
    fn repeated_labels_and_headings_do_not_blame_the_other_mod() {
        let mut base = file(&[(">",10),("entry",11),("entry",12)]);
        let Body::Rows(rs) = &mut base.sheets[0].body else {unreachable!()};
        rs[0].labelled=true;
        rs[2].labelled=false;
        let mut changed=base.clone();
        let Body::Rows(rs)=&mut changed.sheets[0].body else {unreachable!()};
        rs[0].cells[1]=crate::sheet::tests::n(2);
        rs[1].cells[1]=crate::sheet::tests::n(3);
        let mut part=file(&[(">",30),("entry",31)]);
        let Body::Rows(rs)=&mut part.sheets[0].body else {unreachable!()};
        rs[0].labelled=true;
        let parts=Parts {file:0,siblings:vec![(1,part)]};
        let mut notes=vec![];
        parts.replacement_notes("demo.bin",&base,&[base.clone(),changed.clone()],&["Other".into(),"Author".into()],&changed,&mut notes);
        assert_eq!(notes.len(),1);
        assert!(notes[0].contains("Author") && notes[0].contains("entry"));
    }

    #[test]
    fn final_load_detects_hidden_additions_and_interleaved_originals() {
        let a = file(&[("heading", 10), ("next", 11), ("tail", 30)]);
        let parts = Parts {
            file: 0,
            siblings: vec![
                (1, file(&[("heading", 40), ("part", 20)])),
                (2, file(&[("heading", 50)])),
            ],
        };
        let mut broken = file(&[("heading", 10), ("new", 11), ("next", 11), ("tail", 30)]);
        assert!(parts.verify(&a, &broken).is_err());
        parts.prepare(&a, &mut broken);
        parts.verify(&a, &broken).unwrap();
        let Body::Rows(rs) = &mut broken.sheets[0].body else {
            panic!()
        };
        rs[3].line = 18;
        assert!(parts.verify(&a, &broken).is_err());
    }
    #[test]
    fn an_edit_can_make_an_original_identical_to_its_new_neighbour() {
        let a = r3(None, "a", 1, &[]);
        let b = r3(None, "b", 2, &[]);
        let c = r3(None, "b", 3, &[]);
        let make = |rs| {
            Sheets {
                extra: [0; 16],
                sheets: vec![sheet("s", rs)],
            }
            .write()
            .unwrap()
        };
        let base = make(vec![a.clone(), b.clone()]);
        let mods = [
            ("insert".into(), make(vec![a.clone(), c.clone(), b])),
            ("edit".into(), make(vec![a, c])),
        ];
        let parts = Parts {
            file: 0,
            siblings: vec![(1, file(&[]))],
        };
        let (out, cs, _) = crate::merge::audited(
            &base,
            &mods,
            &|_, _, _| None,
            &parts,
            &mut |_, _| {},
            &mut |_, _, _, _, _| {},
        )
        .unwrap();
        assert!(cs.is_empty());
        let t = Sheets::read(&out).unwrap();
        let Body::Rows(rs) = &t.sheets[0].body else {
            panic!()
        };
        assert!(rs[1].same(&rs[2]));
        assert_eq!([rs[1].line, rs[2].line], [10, 11]);
        // The DLL host receives the merged file later, without audit
        // metadata. A second pass must keep the two occurrences distinct.
        let original = Sheets::read(&base).unwrap();
        let mut again = t.clone();
        parts.prepare(&original, &mut again);
        assert!(again == t);
        parts.verify(&original, &again).unwrap();
    }

    #[test]
    fn sheet_presence_and_stable_unsigned_ties() {
        assert_eq!(family("HubDispos/Hub_000_p1.bin"), ("HubDispos/Hub_000", 2));
        let a = file(&[("a", 65535), ("b", 0)]);
        let mut b = file(&[("c", 0)]);
        b.sheets[0].row_size += 8;
        let rows = load(&a.sheets[0], [(0, &a), (3, &b)]).rows;
        assert_eq!(rows[0].line, 65535);
        b.sheets[0].row_size -= 8;
        let rows = load(&a.sheets[0], [(0, &a), (3, &b)]).rows;
        assert_eq!(
            rows.iter()
                .map(|r| (r.source.file, r.source.index, r.number))
                .collect::<Vec<_>>(),
            [(0, 1, 0), (3, 0, 1), (0, 0, 2)]
        );
    }
    #[test]
    fn replacement_chain_uses_original_line_slots() {
        let a = file(&[("h", 10), ("insert", 11), ("next", 11)]);
        let p = file(&[("h", 200)]);
        let o = load(&a.sheets[0], [(0, &a), (1, &p), (2, &p)]);
        assert_eq!(o.replacements[1].0.index, 1);
        assert_eq!(
            o.rows
                .iter()
                .map(|r| (r.source.file, r.line))
                .collect::<Vec<_>>(),
            [(1, 11), (0, 11), (2, 12)]
        );
    }
    #[test]
    fn join_groups_before_sorting_children() {
        let make = |line| {
            let mut a = file(&[("child", line)]);
            let Body::Rows(rows) = a.sheets[0].body.clone() else {
                unreachable!()
            };
            a.sheets[0].kind = 2;
            a.sheets[0].body = Body::Groups(vec![Group {
                key: Some("g".into()),
                labelled: true,
                f14: 0,
                w28: 0,
                line,
                rows,
            }]);
            a
        };
        let (a, b) = (make(40), make(20));
        let o = load(&a.sheets[0], [(0, &a), (1, &b)]);
        assert_eq!(o.groups.len(), 1);
        assert_eq!(o.groups[0].line, 40);
        assert_eq!(o.groups[0].rows[0].source.file, 1);
        assert_eq!(o.groups[0].rows[1].number, 1);
    }
}
