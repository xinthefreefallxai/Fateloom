//! Independent, ordered audit of the game's sheets, the inputs and a candidate result.
//! Derive winners and choices independently, then compare with the reported choices. A pick
//! is an input (in particular, restoring a game value requires explicit consent).
//! Index named objects directly. Between exact anchors, count optimal alignments
//! with a separate dynamic program. Consume the result once, in expected order.

use crate::merge::{Conflict, Picks, GAME_VALUE, KEEP_ALL};
use crate::sheet::{Body, Group, Row, Sheets, Val};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, PartialEq, Eq)]
pub struct Change {
    pub sheet: String,
    pub row: String,
    pub what: String,
    pub by: String,
    /// Every input supplies this same non-game cell. This can suggest a
    /// modified original but is never used to choose a value.
    pub unanimous_cell: bool,
}

/// Compare the actual inputs, before alignment, picks or refusal. Count
/// only uniquely labelled rows with matching layouts and genuinely
/// different copies. A common edit in one table can be intentional.
pub(crate) fn shared_cells(base: &Sheets, mods: &[Sheets]) -> usize {
    if mods.len() < 2 || mods[1..].iter().all(|m| m == &mods[0]) { return 0; }
    fn labelled(rows: &[Row]) -> HashMap<&str, Option<&Row>> {
        let mut keys = HashMap::new();
        for r in rows.iter().filter(|r| r.labelled) {
            if let Some(k) = r.key.as_deref().filter(|k| *k != ">") {
                keys.entry(k).and_modify(|x| *x = None).or_insert(Some(r));
            }
        }
        keys
    }
    let mut total = 0;
    for (i, sheet) in base.sheets.iter().enumerate() {
        let Body::Rows(rs) = &sheet.body else { continue };
        let Some(copies) = mods.iter().map(|m| {
            let s = m.sheets.get(i).filter(|s| s.same_layout(sheet))?;
            let Body::Rows(rows) = &s.body else { return None };
            Some(labelled(rows))
        }).collect::<Option<Vec<_>>>() else { continue };
        for (key, row) in labelled(rs) {
            let Some(row) = row else { continue };
            let Some(first) = copies[0].get(key).copied().flatten() else { continue };
            for (j, (v, old)) in first.cells.iter().zip(&row.cells).enumerate() {
                if v != old && copies[1..].iter().all(|c| c.get(key).copied().flatten().is_some_and(|r| r.cells.get(j) == Some(v))) {
                    total += 1;
                }
            }
        }
    }
    total
}

#[derive(Default)]
pub(crate) struct Proof {
    pub changes: Vec<Change>,
    pub notes: Vec<String>,
    pub looks: Vec<crate::order::looks::Source>,
}

struct Audit<'a> {
    looks: Vec<crate::order::looks::Source>,
    notes: Vec<String>,
    neighbours: Vec<(u16,Entry<'a>)>,
    names: &'a [String],
    boundaries: Vec<u16>,
    sheet: &'a str,
    columns: Vec<String>,
    pick: Picks<'a>,
    report: Vec<Change>,
    origins: Vec<Option<usize>>,
    choices: Option<HashMap<(String, String, String), &'a Conflict>>,
}

#[derive(Clone, Copy)]
pub(crate) enum Entry<'a> {
    R(&'a Row),
    G(&'a Group),
}

#[derive(Hash, Eq, PartialEq)]
enum Id<'a> {
    Key(&'a str),
    Row(&'a Option<String>, bool, u16, u16, &'a [Val], &'a [u8]),
    Group(&'a Group),
}

pub(crate) type Data<'a> = (&'a Option<String>, bool, &'a [Val], &'a [u8]);
impl<'a> Entry<'a> {
    pub(crate) fn data(self) -> Option<Data<'a>> {
        let Entry::R(r) = self else { return None };
        Some((&r.key, r.labelled, &r.cells, &r.gaps))
    }
    pub(crate) fn conditional(self) -> bool {
        matches!(self, Entry::R(r) if matches!(r.cells.first(), Some(Val::List {items,..})
            if items.iter().any(|g| matches!(g, Val::List {items,..} if items.iter().any(|t| matches!(t, Val::Str(Some(_))))))))
    }

    fn key(self) -> Option<&'a str> {
        match self {
            Self::R(r) => r.key.as_deref(),
            Self::G(g) => g.key.as_deref(),
        }
        .filter(|k| *k != ">")
    }
    fn id(self, named: bool) -> Id<'a> {
        if let Some(k) = self.key().filter(|_| named) {
            return Id::Key(k);
        }
        match self {
            Self::R(r) => Id::Row(&r.key, r.labelled, r.f12, r.f14, &r.cells, &r.gaps),
            Self::G(g) => Id::Group(g),
        }
    }
    fn equal(self, other: Self) -> bool {
        match (self, other) {
            (Self::G(a), Self::G(b)) => {
                (a.key.as_ref(), a.labelled, a.f14, a.w28) == (b.key.as_ref(), b.labelled, b.f14, b.w28)
                    && a.rows.len() == b.rows.len()
                    && a.rows.iter().zip(&b.rows).all(|(r, s)| Entry::R(r).equal(Entry::R(s)))
            }
            _ => self.id(false) == other.id(false),
        }
    }
    fn same_addition(self, other: Self) -> bool {
        match (self, other) {
            (Self::R(a), Self::R(b)) => (&a.key, a.labelled, &a.cells, &a.gaps) == (&b.key, b.labelled, &b.cells, &b.gaps),
            (Self::G(a), Self::G(b)) => a.key == b.key && a.labelled == b.labelled && a.f14 == b.f14 && a.w28 == b.w28
                && a.rows.len() == b.rows.len() && a.rows.iter().zip(&b.rows).all(|(x,y)| Entry::R(x).same_addition(Entry::R(y))),
            _ => false,
        }
    }
    fn exact(self, other: Self) -> bool {
        match (self, other) {
            (Self::R(a), Self::R(b)) => a == b,
            (Self::G(a), Self::G(b)) => a == b,
            _ => false,
        }
    }
    fn text(self) -> Option<&'a str> {
        match self {
            Self::R(r) => r.first_text(),
            Self::G(g) => g.rows.iter().find_map(Row::first_text),
        }
    }
    fn score(self, other: Self) -> u64 {
        if self.equal(other) {
            return 1 << 40;
        }
        match (self, other) {
            (Self::R(a), Self::R(b)) if a.key == b.key => {
                let same = a.cells.iter().zip(&b.cells).filter(|(x, y)| x == y).count();
                if 2 * same >= a.cells.len() {
                    same as u64
                } else {
                    0
                }
            }
            (Self::G(a), Self::G(b)) if a.key == b.key => 1,
            _ => 0,
        }
    }
}

type List<'a> = Vec<Entry<'a>>;
fn entries(b: &Body) -> List<'_> {
    match b {
        Body::Rows(r) => r.iter().map(Entry::R).collect(),
        Body::Groups(g) => g.iter().map(Entry::G).collect(),
    }
}

fn counts<'a>(list: &[Entry<'a>]) -> HashMap<&'a str, usize> {
    let mut map = HashMap::new();
    for key in list.iter().filter_map(|r| r.key()) {
        *map.entry(key).or_default() += 1;
    }
    map
}

fn ambiguous() -> String {
    "two rows without a unique key look equally likely. Ask the author which row to change or switch off one of the mods.".into()
}

/// Compute prefixes, then follow *all* optimal predecessors. Different paths
/// skipping unrelated removals and additions are harmless. A row with two
/// possible partners (including deletion) is not.
fn gap(a: &[Entry], b: &[Entry], start: usize, found: &mut [Option<usize>]) -> Result<(), String> {
    if a.is_empty() || b.is_empty() {
        return Ok(());
    }
    // A same-size stretch between anchors has one slot per input.
    // Never explain a rewritten slot as two separate insertions.
    if a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.key() == y.key()) {
        for (j, entry) in found.iter_mut().enumerate() { *entry = Some(start + j); }
        return Ok(());
    }
    let width = b.len() + 1;
    let size = (a.len() + 1).saturating_mul(width);
    if size > 4_000_000 {
        // Even a single insertion in a long repeated section can exceed
        // the matrix limit. If all originals survive in order, each one's
        // earliest and latest possible match must agree.
        let mut first = b.iter().enumerate();
        for (i, x) in a.iter().enumerate() {
            let Some((j, _)) = first.find(|(_, y)| x.equal(**y)) else {
                return Err("too many rows without keys to verify their positions safely".into());
            };
            found[j] = Some(start + i);
        }
        let mut last = b.iter().enumerate().rev();
        for (i, x) in a.iter().enumerate().rev() {
            let (j, _) = last.find(|(_, y)| x.equal(**y)).ok_or_else(ambiguous)?;
            if found[j] != Some(start + i) { return Err(ambiguous()); }
        }
        return Ok(());
    }
    let mut best = vec![0u64; size];
    for (i, x) in a.iter().enumerate() {
        for (j, y) in b.iter().enumerate() {
            let p = i * width + j;
            best[p + width + 1] = best[p + 1].max(best[p + width]).max(best[p] + x.score(*y));
        }
    }
    let mut follow = vec![false; size];
    follow[size - 1] = true;
    let mut skipped = vec![false; b.len()];
    for i in (0..=a.len()).rev() {
        for j in (0..=b.len()).rev() {
            let p = i * width + j;
            if !follow[p] {
                continue;
            }
            if i > 0 && best[p] == best[p - width] {
                follow[p - width] = true;
            }
            if j == 0 {
                continue;
            }
            if best[p] == best[p - 1] {
                if found[j - 1].is_some() {
                    return Err(ambiguous());
                }
                skipped[j - 1] = true;
                follow[p - 1] = true;
            }
            if i > 0 {
                let score = a[i - 1].score(b[j - 1]);
                if score > 0 && best[p] == best[p - width - 1] + score {
                    if skipped[j - 1] || found[j - 1].is_some() {
                        return Err(ambiguous());
                    }
                    found[j - 1] = Some(start + i - 1);
                    follow[p - width - 1] = true;
                }
            }
        }
    }
    Ok(())
}

/// Independently locate every input row by a unique key or exact content.
/// A permutation must identify every original, otherwise which row moved
/// cannot be established with confidence.
fn locate(a: &[Entry], b: &[Entry], keys: &HashMap<&str, usize>) -> Result<Vec<Option<usize>>, String> {
    if a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.equal(*y)) {
        return Ok((0..b.len()).map(Some).collect());
    }
    let other = counts(b);
    let id = |r: Entry| r.key().is_some_and(|k| keys.get(k) == Some(&1) && other.get(k) == Some(&1));
    let mut index = HashMap::new();
    for (i, x) in a.iter().enumerate() {
        index.entry(x.id(id(*x))).and_modify(|p| *p = None).or_insert(Some(i));
    }
    let mut seen = HashSet::new();
    let mut many = HashSet::new();
    for r in b {
        if !seen.insert(r.id(id(*r))) {
            many.insert(r.id(id(*r)));
        }
    }
    let mut map: Vec<_> = b
        .iter()
        .map(|y| {
            let k = y.id(id(*y));
            if many.contains(&k) {
                None
            } else {
                index.get(&k).copied().flatten()
            }
        })
        .collect();
    let anchors: Vec<_> = map.iter().enumerate().filter_map(|(j, x)| Some(((*x)?, j))).collect();
    if !anchors.is_sorted() {
        if anchors.len() != a.len() {
            return Err("a move with other changed or removed rows can't be verified. Choose one order.".into());
        }
    } else {
        let (mut x, mut y) = (0, 0);
        for (i, j) in anchors.into_iter().chain([(a.len(), b.len())]) {
            gap(&a[x..i], &b[y..j], x, &mut map[y..j])?;
            x = i + 1;
            y = j + 1;
        }
    }
    Ok(map)
}

/// The whole-list fallback still needs to retain the lines of identifiable
/// originals. Ambiguous anonymous slots keep their positions where possible.
pub(crate) fn alignment(a:&[Entry],b:&[Entry])->Vec<Option<usize>> {
    let keys = counts(a);
    locate(a,b,&keys).unwrap_or_else(|_| {
        // A previously merged copy can contain an insertion and an edit
        // with identical content. If every distinct original line survives
        // in order under its own key, preserve the first occurrence there.
        // This fallback is only for placing rows. Never use lines to infer
        // a change or to resolve an ambiguous choice between mods.
        if b.len() > a.len() && a.windows(2).all(|p| p[0].line() < p[1].line())
            && b.iter().map(|r| r.line()).is_sorted()
        {
            let mut i = 0;
            let map: Vec<_> = b.iter().map(|r| {
                let old = a.get(i)?;
                if old.line() != r.line() || old.key() != r.key() { return None; }
                i += 1;
                Some(i - 1)
            }).collect();
            if i == a.len() { return map; }
        }
        let mut positions = HashMap::new();
        for (i,r) in a.iter().enumerate().rev() {
            let named = r.key().is_some_and(|k|keys.get(k)==Some(&1));
            positions.entry(r.id(named)).or_insert_with(Vec::new).push(i);
        }
        let mut used = vec![false;a.len()];
        let mut map: Vec<_> = b.iter().map(|r|{
            let named = r.key().is_some_and(|k|keys.get(k)==Some(&1));
            let i = positions.get_mut(&r.id(named))?.pop()?;
            used[i] = true;
            Some(i)
        }).collect();
        for (i,x) in map.iter_mut().enumerate().take(a.len()) {
            if x.is_none() && !used[i] && a[i].key()==b[i].key() { *x=Some(i); }
        }
        map
    })
}

// Index the inputs without looking at the candidate. A tie in one
// group does not make the rest of its sheet ambiguous.
fn positions(base: &[Entry], inputs: &[(usize, List)]) -> Option<Vec<Vec<Option<usize>>>> {
    let keys = counts(base);
    let mut order = None;
    let mut fixed_additions = false;
    let mut maps = Vec::new();
    for (_, list) in inputs {
        let map = locate(base, list, &keys).ok()?;
        // A shift of values within a fixed-size anonymous list also
        // looks like a remove plus an insert. Never send edits sideways.
        if list.len() == base.len() && map.iter().enumerate().any(|(j, x)| x.is_some_and(|i|
            i != j && !base[i].key().is_some_and(|k| keys.get(k) == Some(&1)))) {
            return None;
        }
        let seq: Vec<_> = map.iter().flatten().copied().collect();
        if !seq.is_sorted() {
            if order.as_ref().is_some_and(|o| *o != seq) || seq.len() != base.len() {
                return None;
            }
            order = Some(seq);
        } else if map.contains(&None) {
            fixed_additions = true;
        }
        maps.push(map);
    }
    if fixed_additions && order.is_some() { return None; }
    // Equal anonymous additions in separate gaps are separate occurrences.
    // Coalesce only after deleted anchors have been folded together. A new
    // name instead has one owner across the whole list (see new_keys).
    Some(maps)
}

pub(crate) fn unclear(base: &[Entry], inputs: &[(usize, List)]) -> bool {
    positions(base, inputs).is_none()
}

// Compare the stored values directly, independently of Row::field_eq / set_field.
fn same_field(a: &Row, b: &Row, f: usize) -> bool {
    match f {
        0 => a.key == b.key && a.labelled == b.labelled,
        1 => a.f12 == b.f12 && a.f14 == b.f14,
        2 => a.gaps == b.gaps,
        _ => a.cells.get(f - 3) == b.cells.get(f - 3),
    }
}

// Independent of the rank calculation: each donor must be a subsequence
// at its line, even across a shared row. Check actual row identity, not tags.
fn check_run(inputs: &[(usize, Entry)], result: &[(usize, Entry)]) -> Result<(), String> {
    let mut next = HashMap::new();
    for &(k,r) in inputs {
        let from = next.entry((k,r.line())).or_insert(0usize);
        let Some(n) = result[*from..].iter().position(|(_,x)| x.line()==r.line() && x.same_addition(r)) else {
            return Err("A mod's added looks would change order.".into());
        };
        *from += n + 1;
    }
    Ok(())
}

impl Audit<'_> {
    fn note(&mut self, row: &str, what: &str, k: usize) {
        self.report.push(Change {
            sheet: self.sheet.into(),
            row: row.into(),
            what: what.into(),
            by: self.names[k].clone(),
            unanimous_cell: false,
        });
    }
    fn choice(&mut self, row: &str, what: &str, donors: &[usize], game: bool, keep: bool) -> Result<(), String> {
        let Some(choices) = &mut self.choices else { return Ok(()) };
        let mut names: Vec<_> = donors.iter().map(|&k| self.names[k].as_str()).collect();
        if game { names.push(GAME_VALUE); }
        if keep { names.push(KEEP_ALL); }
        let picked = (self.pick)(self.sheet, row, what).filter(|s| names.contains(&s.as_str()));
        let winner = picked.as_deref().unwrap_or(names[0]);
        let key = (self.sheet.to_owned(), row.to_owned(), what.to_owned());
        if !choices.remove(&key).is_some_and(|c| c.options == names && c.chosen == winner && c.picked == picked.is_some()
            && c.values.len() == names.len() - usize::from(keep)) {
            return Err(format!("{row}, {what} has a missing or incorrect choice"));
        }
        Ok(())
    }
    fn winner(&self, row: &str, what: &str, options: &[usize]) -> usize {
        let pick = (self.pick)(self.sheet, row, what);
        options
            .iter()
            .copied()
            .find(|&k| Some(&self.names[k]) == pick.as_ref())
            .unwrap_or(options[0])
    }

    fn row(&mut self, id: &str, base: &Row, line: u16, edits: &[(usize, &Row)], named: bool, output: &[Entry]) -> Result<usize, String> {
        let replacement = |r: &Row| {
            let changes = r.cells.iter().zip(&base.cells).filter(|(a,b)| a != b).count();
            changes * 2 > base.cells.len()
        };
        let replacing = !named && edits.len() > 1 && edits.iter().any(|(_, r)| replacement(r));
        if replacing && edits.iter().any(|(_, r)| !Entry::R(r).same_addition(Entry::R(edits[0].1))) {
            let opts: Vec<_> = edits.iter().map(|(k, _)| *k).collect();
            self.choice(id, "whole row", &opts, true, true)?;
            let pick = (self.pick)(self.sheet, id, "whole row");
            let mut expected = Vec::new();
            if pick.as_deref() == Some(GAME_VALUE) {
                expected.push(Entry::R(base));
            } else {
                let winner = self.winner(id, "whole row", &opts);
                for &(k, r) in edits {
                    if (pick.as_deref() == Some(KEEP_ALL) || k == winner) && !expected.iter().any(|x| x.same_addition(Entry::R(r))) {
                        expected.push(Entry::R(r));
                        self.note(id, "whole row", k);
                    }
                }
            }
            if output.len() < expected.len() || expected.iter().rev().zip(output).any(|(a,b)| !a.exact(*b)) {
                return Err(format!("{id} differs from the chosen replacement"));
            }
            return Ok(expected.len());
        }
        // A column has an independent set of donors. Never exempt a losing mod's other columns.
        let mut donors = Vec::new();
        let mut versions = Vec::new();
        for f in 0..3 + base.cells.len() {
            if replacing && f == 1 {
                donors.push((base, Vec::new()));
                continue;
            }
            let options: Vec<_> = edits.iter().copied().filter(|(_, r)| !same_field(base, r, f)).collect();
            if options.is_empty() {
                donors.push((base, Vec::new()));
                continue;
            }
            let what = if f < 3 {
                ["key", "row numbers", "unnamed bytes"][f].to_owned()
            } else {
                self.columns[f - 3].clone()
            };
            let pick = (self.pick)(self.sheet, id, &what);
            let distinct = options.iter().any(|(_, x)| !same_field(x, options[0].1, f));
            if distinct || pick.as_deref() == Some(GAME_VALUE) {
                self.choice(id, &what, &options.iter().map(|(k, _)| *k).collect::<Vec<_>>(), true, !named && distinct)?;
            }
            if pick.as_deref() == Some(GAME_VALUE) {
                donors.push((base, Vec::new()));
                continue;
            }
            let (k, r) = options
                .iter()
                .copied()
                .find(|(k, _)| Some(&self.names[*k]) == pick.as_ref())
                .unwrap_or(options[0]);
            self.note(id, &what, k);
            if f >= 3 && options.len() == self.names.len() && options.iter().all(|(_, x)| same_field(x, r, f)) {
                self.report.last_mut().unwrap().unanimous_cell = true;
            }
            if !named && pick.as_deref() == Some(KEEP_ALL) && options.iter().any(|(_, x)| !same_field(x, r, f)) {
                for &(n, _) in &options[1..] {
                    versions.push(n);
                    self.note(id, &what, n);
                }
                donors.push((r, options));
            } else {
                donors.push((r, Vec::new()));
            }
        }
        versions.sort_unstable();
        versions.dedup();
        let mut expected: Vec<Vec<&Row>> = Vec::new();
        for k in std::iter::once(usize::MAX).chain(versions.iter().copied()) {
            let v: Vec<_> = donors
                .iter()
                .map(|(r, choices)| choices.iter().find(|(n, _)| *n == k).map_or(*r, |(_, s)| *s))
                .collect();
            if !expected
                .iter()
                .any(|p| p.iter().zip(&v).enumerate().all(|(f, (x, y))| same_field(x, y, f)))
            {
                expected.push(v);
            }
        }
        for (i, fields) in expected.iter().rev().enumerate() {
            let Some(Entry::R(r)) = output.get(i) else {
                return Err(format!("{id} is missing"));
            };
            if r.line != line || r.cells.len() != base.cells.len() {
                return Err(format!("{id} changed place or header"));
            }
            for (f, x) in fields.iter().enumerate() {
                if !same_field(r, x, f) {
                    return Err(format!("{id}, field {} differs from the game and the chosen changes", f + 1));
                }
            }
        }
        Ok(expected.len())
    }

    fn list(&mut self, base: List, inputs: Vec<(usize, List)>, out: List, scope: &str) -> Result<(), String> {
        let keys = counts(&base);
        let appearance = self.sheet == crate::order::looks::SHEET && scope.is_empty();
        let mut repeated = HashSet::new();
        // Identical, conditional looks under one new name, one in each of
        // several inputs. Every place counts, but only the first keeps the name.
        if appearance {
            let mut named = HashMap::<_, Vec<_>>::new();
            for (owner, list) in &inputs {
                for &r in list {
                    if let Some(k) = r.key().filter(|k| !keys.contains_key(k)) { named.entry(k).or_default().push((*owner, r)); }
                }
            }
            for (k, rs) in named {
                let owners: HashSet<_> = rs.iter().map(|x| x.0).collect();
                let first = rs[0].1;
                if owners.len() > 1 && owners.len() == rs.len() && first.conditional() && rs.iter().all(|x| x.1.same_addition(first)) {
                    repeated.insert(k);
                }
            }
        }
        // A child's key can be its group's name repeated any number of times.
        if scope.is_empty() {
            for (k, n) in counts(&out) {
                if n > 1 && keys.get(k).copied().unwrap_or(0) < n {
                    return Err(format!("two rows would have the same key {k}. Ask the authors for distinct keys."));
                }
            }
        }
        let name = |i: usize| match base[i].key().filter(|k| keys.get(k) == Some(&1)) {
            Some(k) => format!("{scope}{k}"),
            None => format!("{scope}row {}{}", i + 1, base[i].text().map_or(String::new(), |t| format!(" ({t})"))),
        };
        let mut order: Vec<_> = (0..base.len()).collect();
        let mut moved = false;
        let mut moved_by = HashMap::new();
        let mut lines: Vec<_> = base.iter().map(|r|r.line()).collect();
        let mut rows = vec![Vec::new(); base.len()];
        let mut removed = vec![Vec::new(); base.len()];
        let mut additions: BTreeMap<Option<usize>, Vec<(usize, Entry)>> = BTreeMap::new();
        let mut new_keys: HashMap<&str, Vec<usize>> = HashMap::new();
        let Some(maps) = positions(&base, &inputs) else {
            let same = |a: &[Entry], b: &[Entry]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.equal(*y));
            let changed: Vec<_> = inputs.iter().filter(|(_, v)| !same(v, &base)).collect();
            let id = if scope.is_empty() { "sheet" } else { scope.trim_end() };
            let (mut k, mut source) = (None, &base);
            if let Some(first) = changed.first() {
                k = Some(first.0);
                source = &first.1;
                if changed.iter().any(|(_, v)| !same(v, source)) {
                    let options: Vec<_> = changed.iter().map(|(k, _)| *k).collect();
                    self.choice(id, "whole list", &options, true, false)?;
                    if (self.pick)(self.sheet, id, "whole list").as_deref() == Some(GAME_VALUE) {
                        k = None;
                        source = &base;
                    } else {
                        let winner = self.winner(id, "whole list", &options);
                        k = Some(winner);
                        source = &inputs.iter().find(|(i, _)| *i == winner).unwrap().1;
                    }
                }
            }
            if source.len() != out.len() || source.iter().zip(out).any(|(x, y)| !x.exact(y)) {
                return Err(format!("{id} differs from the chosen list"));
            }
            if scope.is_empty() { self.origins = alignment(&base,source); }
            if let Some(k) = k { self.note(id, "whole list", k); }
            return Ok(());
        };
        for ((k, list), m) in inputs.iter().zip(maps) {
            let sequence: Vec<_> = m.iter().flatten().copied().collect();
            if !sequence.is_sorted() {
                if sequence.len() != base.len() || (moved && order != sequence) {
                    return Err(format!("{}'s move can't be kept. Choose one order.", self.names[*k]));
                }
                if !moved {
                    if appearance {
                        for (origin, fixed) in m.iter().zip(crate::order::stationary(&m)) {
                            if let Some(i) = origin.filter(|_| !fixed) { moved_by.insert(i, *k); }
                        }
                    }
                    for (x,r) in m.iter().zip(list) {
                        if let Some(i) = x { lines[*i] = r.line(); }
                    }
                }
                order = sequence;
                moved = true;
                self.note(scope, "order", *k);
            }
            let mut present = vec![false; base.len()];
            let mut anchor = None;
            for (x, r) in m.into_iter().zip(list) {
                if let Some(i) = x {
                    present[i] = true;
                    anchor = x;
                    if !base[i].equal(*r) {
                        rows[i].push((*k, *r));
                    }
                } else {
                    additions.entry(anchor).or_default().push((*k, *r));
                    if let Some(key) = r.key().filter(|key| scope.is_empty() && !keys.contains_key(key)) {
                        new_keys.entry(key).or_default().push(*k);
                    }
                }
            }
            for (i, yes) in present.into_iter().enumerate() {
                if !yes {
                    removed[i].push(*k);
                }
            }
        }
        // Test against the *other* input as a whole. If it retains q
        // and adds n beside it, [p,n] already supplies that insertion.
        for (i, edits) in rows.iter_mut().enumerate() {
            if base[i].key().is_some_and(|k| keys.get(k) == Some(&1)) { continue; }
            let mut as_added = Vec::new();
            edits.retain(|&(k, r)| {
                let shared = additions.get(&Some(i)).is_some_and(|run| run.iter().any(|(n, x)|
                    *n != k && x.same_addition(r) && inputs.iter().any(|(m, list)| m == n && list.windows(2)
                        .any(|w| w[0].equal(base[i]) && w[1].same_addition(r)))));
                if shared {
                    removed[i].push(k);
                    as_added.push((k, r));
                }
                !shared
            });
            if !as_added.is_empty() {
                additions.entry(i.checked_sub(1)).or_default().extend(as_added);
            }
        }
        // A row that stays takes the place of the copy that a mod with the
        // same change put elsewhere, if the two are the same in the end.
        // Lists with repeated entries keep both.
        let mut unlike = HashSet::new();
        if !appearance && base.iter().filter_map(|x| x.data()).all(|x| unlike.insert(x)) {
            let mut moves = BTreeMap::new();
            for i in 0..base.len() {
                let (Entry::R(_), Some(&(other, kept)), false) = (base[i], rows[i].first(), removed[i].is_empty()) else { continue };
                let mut options = removed[i].clone();
                options.extend(rows[i].iter().map(|x| x.0));
                options.sort_unstable();
                let game = |what: &str| (self.pick)(self.sheet, &name(i), what).as_deref() == Some(GAME_VALUE);
                if removed[i].contains(&self.winner(&name(i), "whole row", &options))
                    || rows[i].iter().any(|(_, r)| !r.same_addition(kept))
                    || game("key") || game("unnamed bytes") || self.columns.iter().any(|c| game(c)) { continue; }
                for &k in &removed[i] {
                    let twin = |x: &(usize, Entry)| x.0 == k && kept.same_addition(x.1);
                    if additions.values().flatten().filter(|x| twin(x)).count() == 1 {
                        for run in additions.values_mut() { run.retain(|x| !twin(x)); }
                        // Another mod can still add the entry on its own.
                        if !additions.values().flatten().any(|x| kept.same_addition(x.1)) {
                            *moves.entry((k, other)).or_insert(0usize) += 1;
                        }
                    }
                }
            }
            for ((k, other), n) in moves {
                let (what, them) = if n == 1 { ("an entry".into(), "it") } else { (format!("{n} entries"), "them") };
                self.notes.push(format!("{} and {} change {what} in the same way, and {0} also moves {them}. Fateloom kept one copy where the game has {them}.", self.names[k], self.names[other]));
            }
        }
        // Place insertions by the closest *surviving* predecessor. Count
        // each occurrence within one input before comparing across mods.
        let mut last = None;
        for &i in &order {
            let gone = &removed[i];
            let mut options = gone.clone();
            options.extend(rows[i].iter().map(|(k, _)| k));
            options.sort_unstable();
            if gone.is_empty() || !gone.contains(&self.winner(&name(i), "whole row", &options)) {
                last = Some(i);
            } else if let Some(run) = additions.remove(&Some(i)) {
                additions.entry(last).or_default().extend(run);
            }
        }
        // Count by occurrence in each donor, independently of the merge's
        // key ownership. A repeated event in this list may be deliberate.
        let mut once = HashMap::new();
        if !appearance && inputs.len() > 1 {
            let mut originals = HashSet::new();
            let repeats = base.iter().filter_map(|x| x.data()).any(|x| !originals.insert(x));
            let mut occurrences = HashMap::new();
            for (&at,run) in &additions {
                for &(k,r) in run {
                    if let Some(id) = r.data() {
                        let part = self.boundaries.iter().filter(|&&l| l <= r.line()).count();
                        occurrences.entry(id).or_insert_with(Vec::new).push((k,at,part));
                    }
                }
            }
            let mut messages = BTreeMap::new();
            for (id, rows) in occurrences {
                let mut owners = rows.iter().map(|r| r.0).collect::<Vec<_>>();
                owners.sort_unstable();
                owners.dedup();
                if owners.len() < 2 || rows.iter().all(|x| (x.1,x.2)==(rows[0].1,rows[0].2)) { continue; }
                // A new key with conflicting definitions has its own
                // question. Only that answer determines the position.
                let named = id.0.as_deref().filter(|&k| k != ">").and_then(|k| new_keys.get(k));
                if named.is_some_and(|mods| mods != &owners) { continue; }
                let single = named.is_some() || !repeats && rows.len() == owners.len();
                if single && named.is_none() { once.insert(id, owners[0]); }
                *messages.entry((owners,single)).or_insert(0usize) += 1;
            }
            // A whole new row in place of a game row, and the same row added
            // or put in place of another one by a second mod.
            if !repeats {
                let mut places = HashMap::<_, Vec<_>>::new();
                for (i, edits) in rows.iter().enumerate() {
                    for &(k, r) in edits.iter().filter(|(_, r)| base[i].score(*r) == 0) {
                        if let Some(id) = r.data() { places.entry(id).or_default().push((k, Some(i))); }
                    }
                }
                for &(k, r) in additions.values().flatten() {
                    if let Some(at) = r.data().and_then(|id| places.get_mut(&id)) { at.push((k, None)); }
                }
                let mut pairs = BTreeMap::new();
                for (id, at) in places {
                    let owners: std::collections::BTreeSet<_> = at.iter().map(|x| x.0).collect();
                    if owners.len() < 2 || at.iter().all(|x| x.1 == at[0].1) { continue; }
                    if out.iter().filter(|r| r.data() == Some(id)).count() > 1 { *pairs.entry(owners).or_insert(0usize) += 1; }
                }
                for (owners, n) in pairs {
                    let names = owners.iter().map(|&k| self.names[k].as_str()).collect::<Vec<_>>().join(" and ");
                    let what = if n == 1 { "entry".into() } else { format!("{n} entries") };
                    self.notes.push(format!("{names} put the same {what} in different places. Fateloom kept each place."));
                }
            }
            for ((owners,single),n) in messages {
                let names = owners.iter().map(|&k| self.names[k].as_str()).collect::<Vec<_>>();
                let what = if single { format!("kept one copy of each where {} put it", names[0]) }
                    else if repeats { "kept the separate positions because this list uses repeated entries".into() }
                    else { "kept the separate positions because one of these mods adds it more than once".into() };
                self.notes.push(format!("{} put the same {} in different places. Fateloom {what}.",names.join(" and "),if n==1 {"entry".into()} else {format!("{n} entries")}));
            }
        }
        let mut labelled = HashSet::new();
        let mut pos = 0;
        for at in std::iter::once(None).chain(order.into_iter().map(Some)) {
            if let Some(i) = at {
                let begin = pos;
                let id = name(i);
                let edits = &rows[i];
                let gone = &removed[i];
                let mut options: Vec<_> = edits.iter().map(|(k, _)| *k).chain(gone.iter().copied()).collect();
                options.sort_unstable();
                if !gone.is_empty() && !edits.is_empty() {
                    self.choice(&id, "whole row", &options, false, false)?;
                }
                let drop = !gone.is_empty() && (edits.is_empty() || gone.contains(&self.winner(&id, "whole row", &options)));
                if drop {
                    self.note(&id, "removed", gone[0]);
                } else if edits.is_empty() {
                    let intact = match (base[i], out.get(pos)) {
                        (Entry::R(a), Some(Entry::R(b))) => a.same(b) && b.line == lines[i],
                        (Entry::G(a), Some(Entry::G(b))) => b.line == lines[i] && a.rows == b.rows && base[i].equal(Entry::G(b)),
                        _ => false,
                    };
                    if !intact {
                        return Err(format!("{id} was changed, moved or lost without a mod doing so"));
                    }
                    if let (Some(&k), Entry::R(r)) = (moved_by.get(&i), base[i]) {
                        self.looks.push(crate::order::looks::Source::edited(
                            pos, i, r, r, &[],
                        ).moved(Some(k)));
                    }
                    pos += 1;
                } else {
                    match base[i] {
                        Entry::R(b) => {
                            let vs: Vec<_> = edits
                                .iter()
                                .filter_map(|&(k, r)| if let Entry::R(v) = r { Some((k, v)) } else { None })
                                .collect();
                            pos += self.row(&id, b, lines[i], &vs, !gone.is_empty() || base[i].key().is_some_and(|k| keys.get(k) == Some(&1)), &out[pos..])?;
                            if appearance {
                                for (offset, entry) in out[begin..pos].iter().enumerate() {
                                    let Entry::R(row) = entry else { unreachable!() };
                                    self.looks.push(crate::order::looks::Source::edited(
                                        begin + offset, i, b, row, &vs,
                                    ).moved(moved_by.get(&i).copied()));
                                }
                            }
                        }
                        Entry::G(b) => {
                            let Some(Entry::G(g)) = out.get(pos) else {
                                return Err(format!("group {id} is missing"));
                            };
                            let mut label = b.labelled;
                            let mut numbers = Vec::new();
                            let mut children = Vec::new();
                            for &(k, v) in edits {
                                let Entry::G(x) = v else { return Err("expected a group".into()) };
                                if x.labelled != b.labelled {
                                    label = x.labelled;
                                    self.note(&id, "label", k);
                                }
                                if (x.f14, x.w28) != (b.f14, b.w28) {
                                    numbers.push((k, x));
                                }
                                children.push((k, x.rows.iter().map(Entry::R).collect()));
                            }
                            let h = if numbers.is_empty() {
                                b
                            } else {
                                let options: Vec<_> = numbers.iter().map(|(k, _)| *k).collect();
                                let first = numbers[0].1;
                                if numbers.iter().any(|(_, g)| (g.f14, g.w28) != (first.f14, first.w28)) {
                                    self.choice(&id, "group numbers", &options, false, false)?;
                                }
                                let k = self.winner(&id, "group numbers", &options);
                                self.note(&id, "group numbers", k);
                                numbers.iter().find(|(n, _)| *n == k).unwrap().1
                            };
                            if g.key != b.key || g.line != lines[i] || g.labelled != label || (g.f14, g.w28) != (h.f14, h.w28) {
                                return Err(format!("group {id} changed place or header"));
                            }
                            self.list(
                                b.rows.iter().map(Entry::R).collect(),
                                children,
                                g.rows.iter().map(Entry::R).collect(),
                                &format!("{id} "),
                            )?;
                            pos += 1;
                        }
                    }
                }
                if scope.is_empty() && pos > begin {
                    self.origins.resize(pos,None);
                    self.origins[begin]=Some(i);
                }
            }
            // Verify each run, including the multiplicity of repeated additions.
            // Higher-priority copies consume matching occurrences from lower runs.
            let Some(run) = additions.get(&at) else { continue };
            let mut kept: Vec<(usize, Entry)> = Vec::new();
            for &(k, r) in run {
                if r.data().and_then(|id| once.get(&id)).is_some_and(|&owner| owner != k) { continue; }
                if let Some(key) = r.key() {
                    if let Some(owners) = new_keys.get(key).filter(|o| o.len() > 1 && !o.windows(2).any(|w| w[0] == w[1])) {
                        let addr = format!("{scope}added {key}");
                        let same = additions
                            .values()
                            .flatten()
                            .filter(|(_, x)| x.key() == Some(key))
                            .all(|(_, x)| x.same_addition(r));
                        if same && appearance && r.conditional() {
                            kept.push((k,r));
                            continue;
                        }
                        if !same && k == owners[0] {
                            self.choice(&addr, "added row", owners, false, false)?;
                        }
                        let winner = if same { owners[0] } else { self.winner(&addr, "added row", owners) };
                        if k != winner {
                            continue;
                        }
                    }
                }
                kept.push((k, r));
            }
            kept.sort_by_key(|(k, _)| *k);
            let mut expected = Vec::new();
            for (i, &(k, r)) in kept.iter().enumerate() {
                let same_place = |x: Entry| {
                    let (lo, hi) = (x.line().min(r.line()), x.line().max(r.line()));
                    x.same_addition(r) && !self.boundaries.iter().any(|&l| lo < l && l <= hi)
                };
                let ordinal = kept[..i].iter().filter(|(n, x)| *n == k && same_place(*x)).count();
                let mut higher = HashMap::new();
                for (n, x) in &kept[..i] {
                    if *n < k && same_place(*x) { *higher.entry(n).or_insert(0usize) += 1; }
                }
                if higher.values().all(|&count| count <= ordinal) { expected.push((k, r)); }
            }
            expected.sort_by_key(|(k, r)| (r.line(), std::cmp::Reverse(*k)));
            if appearance && expected.len()>1 {
                let (order,cut) = crate::order::insertion_order(&base,at,&expected,&kept,&self.neighbours)?;
                expected = order.into_iter().map(|i| expected[i]).collect();
                let (whole,gave): (Vec<_>,Vec<_>) = kept.iter().copied().partition(|(k,_)| !cut.iter().any(|(c,_)| c == k));
                check_run(&whole,&expected)?;
                for (k,against) in cut {
                    let own: Vec<_> = gave.iter().copied().filter(|(c,_)| *c == k).collect();
                    // Its order can still hold when a look is there twice.
                    if check_run(&own,&expected).is_ok() { continue; }
                    let others = against.iter().map(|&m| self.names[m].as_str()).collect::<Vec<_>>().join(" and ");
                    let note = format!("{others} and {} add some of the same looks in different orders. Fateloom uses the order of {others}.",self.names[k]);
                    if !self.notes.contains(&note) { self.notes.push(note); }
                }
            }
            for (k,r) in expected {
                let id = format!(
                    "{scope}added {}",
                    r.key().map(str::to_owned).unwrap_or_else(|| format!("row {}", pos + 1))
                );
                let yes = match (r, out.get(pos)) {
                    (Entry::R(x), Some(Entry::R(y))) if r.key().is_some_and(|k| repeated.contains(k)) => {
                        let mut wanted = x.clone();
                        wanted.labelled = labelled.insert(r.key().unwrap());
                        if !wanted.labelled { wanted.key = None; }
                        &wanted == *y
                    }
                    (Entry::R(x), Some(Entry::R(y))) => x == *y,
                    (Entry::G(x), Some(Entry::G(y))) => x == *y,
                    _ => false,
                };
                if !yes {
                    return Err(format!("{}'s {id} is missing or misplaced", self.names[k]));
                }
                if appearance {
                    let owners = kept.iter().filter(|(_,x)| x.line()==r.line() && x.same_addition(r))
                        .map(|(m,_)| *m).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
                    self.looks.push(crate::order::looks::Source::added(pos,owners));
                }
                self.note(&id, "added row", k);
                pos += 1;
            }
        }
        if scope.is_empty() { self.origins.resize(pos,None); }
        if pos != out.len() {
            return Err(format!("{scope}has unexplained extra rows"));
        }
        Ok(())
    }
}

/// Names the source of each change, or refuses a result with no such explanation.
/// The order of the copies is the load order, winner first. No merge metadata needed.
pub fn verify(base: &Sheets, mods: &[Sheets], names: &[String], result: &Sheets, pick: Picks) -> Result<Vec<Change>, String> {
    verify_raw(base, mods, names, result, pick, None)
}

/// Check the published choices as well as the rows, including omissions and
/// surplus entries. No reported choice is used as evidence for its own winner.
pub fn verify_choices(base: &Sheets, mods: &[Sheets], names: &[String], result: &Sheets, pick: Picks, conflicts: &[Conflict]) -> Result<Vec<Change>, String> {
    verify_raw(base, mods, names, result, pick, Some(conflicts))
}

fn verify_raw(base: &Sheets, mods: &[Sheets], names: &[String], result: &Sheets, pick: Picks, conflicts: Option<&[Conflict]>) -> Result<Vec<Change>, String> {
    let mut copies = mods.to_vec();
    for m in &mut copies { crate::order::Parts::default().prepare(base,m); }
    audit(base,&copies,names,result,pick,conflicts)
}

pub(crate) fn audit(base: &Sheets, mods: &[Sheets], names: &[String], result: &Sheets, pick: Picks, conflicts: Option<&[Conflict]>) -> Result<Vec<Change>, String> {
    audit_in(base,mods,names,result,pick,conflicts,&crate::order::Parts::default()).map(|p| p.changes)
}

pub(crate) fn audit_in(base: &Sheets, mods: &[Sheets], names: &[String], result: &Sheets, pick: Picks, conflicts: Option<&[Conflict]>, parts:&crate::order::Parts) -> Result<Proof, String> {
    if mods.len() != names.len() || base.extra != result.extra || mods.iter().chain([result]).any(|m| m.sheets.len() != base.sheets.len()) {
        return Err("table header or sheet count changed".into());
    }
    let mut choices = conflicts.map(|_| HashMap::new());
    if let (Some(map), Some(cs)) = (&mut choices, conflicts) {
        for c in cs {
            if map.insert((c.sheet.clone(), c.row.clone(), c.what.clone()), c).is_some() {
                return Err("duplicate choice for the same place".into());
            }
        }
    }
    let mut audit = Audit {
        choices,
        notes: vec![],
        neighbours: vec![],
        looks: Vec::new(),
        names,
        sheet: "",
        boundaries: vec![],
        columns: Vec::new(),
        pick,
        report: Vec::new(),
        origins: Vec::new(),
    };
    let mut origins = Vec::new();
    for (i, s) in base.sheets.iter().enumerate() {
        if mods
            .iter()
            .chain([result])
            .any(|m| !s.same_layout(&m.sheets[i]) || std::mem::discriminant(&s.body) != std::mem::discriminant(&m.sheets[i].body))
        {
            return Err(format!("{} changed columns or layout", s.name));
        }
        audit.sheet = &s.name;
        audit.columns = s.field_names();
        audit.boundaries = parts.boundaries(base, s);
        audit.neighbours.clear();
        if s.name==crate::order::looks::SHEET && parts.sorted(s) {
            for slot in parts.loaded(base,s).rows {
                let Some((f,file))=parts.siblings.iter().find(|(f,_)|*f==slot.source.file) else {continue};
                let Some(Body::Rows(rows))=file.sheets.iter().find(|sh|crate::order::compatible(sh,s)).map(|sh|&sh.body) else {continue};
                if let Some(after)=slot.line.checked_add(u16::from(*f>parts.file)) {
                    audit.neighbours.push((after,Entry::R(&rows[slot.source.index])));
                }
            }
        }
        let inputs = mods
            .iter()
            .enumerate()
            .filter(|(_, m)| m.sheets[i].body != s.body)
            .map(|(k, m)| (k, entries(&m.sheets[i].body)))
            .collect();
        audit
            .list(entries(&s.body), inputs, entries(&result.sheets[i].body), "")
            .map_err(|e| format!("sheet {}: {e}", s.name))?;
        origins.push(std::mem::take(&mut audit.origins));
    }
    parts.verify_mapped(base,result,&origins)?;
    if audit.choices.is_some_and(|map| !map.is_empty()) {
        return Err("a reported choice did not occur in the inputs".into());
    }
    Ok(Proof { notes: audit.notes, changes: audit.report, looks: audit.looks })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merge::merge_sheets;
    use crate::sheet::tests::{list, n, r3, s, sheet};

    fn table(rows: Vec<Row>) -> Sheets {
        Sheets {
            extra: [0; 16],
            sheets: vec![sheet("test", rows)],
        }
    }
    fn rows(t: &mut Sheets) -> &mut Vec<Row> {
        let Body::Rows(r) = &mut t.sheets[0].body else { panic!() };
        r
    }
    fn names() -> [String; 2] {
        ["First".into(), "Second".into()]
    }
    fn none(_: &str, _: &str, _: &str) -> Option<String> {
        None
    }

    #[test]
    fn a_losing_column_does_not_excuse_another_or_an_invented_change() {
        let base = table(vec![r3(Some("a"), "a", 1, &[]), r3(Some("b"), "b", 2, &[])]);
        let mut mods = [base.clone(), base.clone()];
        rows(&mut mods[0])[0].cells[1] = n(3);
        rows(&mut mods[1])[0].cells[1] = n(4);
        rows(&mut mods[1])[0].cells[2] = list(vec![s("item")]);
        rows(&mut mods[1]).push(r3(Some("c"), "c", 5, &[]));
        let (out, _) = merge_sheets(&base, &mods, &names(), &none).unwrap();
        let report = verify(&base, &mods, &names(), &out, &none).unwrap();
        assert_eq!(report.iter().filter(|c| c.by == "Second").count(), 2);
        for fault in 0..8 {
            let mut bad = out.clone();
            let r = rows(&mut bad);
            match fault {
                0 => r[0].cells[2] = list(vec![]),
                1 => r[0].cells[1] = n(4),
                2 => r[1].gaps[0] = 1,
                3 => r.swap(0, 1),
                4 => {
                    r.remove(2);
                }
                5 => r.push(r[2].clone()),
                6 => r[0].labelled = false,
                _ => r[1].cells[0] = s("invented"),
            }
            assert!(verify(&base, &mods, &names(), &bad, &none).is_err(), "fault {fault}");
        }
    }

    #[test]
    fn rename_and_add_compete_and_duplicate_keys_are_refused() {
        let base = table(vec![r3(Some("a"), "a", 1, &[])]);
        let mut mods = [base.clone(), base.clone()];
        rows(&mut mods[0])[0].key = Some("b".into());
        rows(&mut mods[1]).push(r3(Some("b"), "new", 5, &[]));
        let (mut out, c) = merge_sheets(&base, &mods, &names(), &none).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(rows(&mut out).len(), 1);
        let extra = rows(&mut mods[1])[1].clone();
        rows(&mut mods[1]).push(extra);
        assert!(merge_sheets(&base, &mods, &names(), &none).is_err());
    }

    #[test]
    fn tied_unnamed_matches_require_exactly_the_chosen_list() {
        for y in ["y", "x"] {
            let base = table(vec![r3(None, "x", 1, &[]), r3(None, y, 1, &[])]);
            let mut mods = [table(vec![r3(None, if y == "y" { "z" } else { "x" }, 1, &[])]), base.clone()];
            rows(&mut mods[1])[0].cells[1] = n(5);
            for wanted in [None, Some("Second"), Some(GAME_VALUE)] {
                let pick = |_: &str, _: &str, _: &str| wanted.map(String::from);
                let (out, cs) = merge_sheets(&base, &mods, &names(), &pick).unwrap();
                assert_eq!(cs.len(), 1);
                assert_eq!(cs[0].what, "whole list");
                assert_eq!(cs[0].picked, wanted.is_some());
                assert_eq!(&out, match wanted { None => &mods[0], Some(GAME_VALUE) => &base, _ => &mods[1] });
                assert!(verify_choices(&base, &mods, &names(), &out, &pick, &[]).is_err());
                let mut bad = out.clone();
                rows(&mut bad)[0].line += 1;
                assert!(verify(&base, &mods, &names(), &bad, &pick).is_err());
            }
        }
    }

    #[test]
    fn shared_evidence_does_not_depend_on_credited_winners() {
        let base = table(vec![r3(Some("a"), "a", 1, &[]), r3(Some("b"), "b", 2, &[])]);
        let mut mods = vec![base.clone(); 3];
        for m in &mut mods { rows(m)[0].cells[1] = n(42); }
        assert_eq!(shared_cells(&base, &mods), 0);
        rows(&mut mods[1])[1].cells[1] = n(3);
        assert_eq!(shared_cells(&base, &mods[..2]), 1);
        assert_eq!(shared_cells(&base, &mods), 1);
        rows(&mut mods[0])[0].cells[1] = n(1);
        assert_eq!(shared_cells(&base, &mods), 0);
    }

    #[test]
    fn explicit_restoration_and_column_ordinals() {
        let mut base = table(vec![r3(Some("a"), "a", 1, &[])]);
        base.sheets[0].cols[0].name = Some("same".into());
        base.sheets[0].cols[1].name = Some("same".into());
        let mut mods = [base.clone(), base.clone()];
        rows(&mut mods[0])[0].cells[1] = n(42);
        rows(&mut mods[1])[0].cells[0] = s("changed");
        let pick = |_: &str, _: &str, f: &str| (f == "same (column 2)").then(|| GAME_VALUE.to_owned());
        let (mut out, c) = merge_sheets(&base, &mods, &names(), &pick).unwrap();
        assert!(c[0].picked);
        assert_eq!(rows(&mut out)[0].cells[..2], [s("changed"), n(1)]);
        assert!(verify(&base, &mods, &names(), &out, &none).is_err());
    }

    #[test]
    fn groups_move_as_units_and_keep_labels_and_children() {
        let mut base = table(vec![]);
        base.sheets[0].kind = 2;
        base.sheets[0].body = Body::Groups(
            ["a", "b", "c"]
                .map(|k| Group {
                    key: Some(k.into()),
                    labelled: true,
                    f14: 0,
                    line: 1,
                    w28: 0,
                    rows: vec![r3(None, k, 1, &[])],
                })
                .to_vec(),
        );
        fn groups(s: &mut Sheets) -> &mut Vec<Group> {
            let Body::Groups(g) = &mut s.sheets[0].body else { panic!() };
            g
        }
        let mut mods = [base.clone(), base.clone()];
        groups(&mut mods[0]).swap(0, 1);
        groups(&mut mods[0])[1].labelled = false;
        groups(&mut mods[1])[0].rows[0].cells[1] = n(8);
        let (mut out, _) = merge_sheets(&base, &mods, &names(), &none).unwrap();
        assert!(groups(&mut out)[1].labelled);
        assert_eq!(groups(&mut out)[1].rows[0].cells[1], n(8));
        let mut bad = out.clone();
        groups(&mut bad).swap(0, 1);
        assert!(verify(&base, &mods, &names(), &bad, &none).is_err());
        let child = groups(&mut out)[1].rows.remove(0);
        groups(&mut out)[0].rows.push(child);
        assert!(verify(&base, &mods, &names(), &out, &none).is_err());
        groups(&mut mods[1]).swap(1, 2);
        let (out, choices) = merge_sheets(&base, &mods, &names(), &none).unwrap();
        groups(&mut mods[0])[1].labelled = true;
        groups(&mut mods[0])[0].line = 0;
        assert_eq!(out, mods[0]);
        assert_eq!(choices[0].what, "whole list");
    }
}
