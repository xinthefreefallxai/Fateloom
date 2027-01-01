//! Track the actual bytes between calls. Only a reviewed exact-file editor
//! gets a different input. A reset is never inferred to be accidental.
use fateloom::{
    dllmerge::{digest, Choices},
    merge::merge_table_bytes_in,
    order::Parts,
    sheet::{Body, Row, Sheets, Val},
    table::Table,
};
use std::collections::{BTreeMap, BTreeSet};

fn parse(b: &[u8]) -> Result<Sheets, String> {
    Sheets::read(&Table::read(b).map_err(|e| e.to_string())?)
}

fn rows(body: &Body) -> Vec<(Option<usize>, usize, &Row)> {
    match body {
        Body::Rows(rs) => rs.iter().enumerate().map(|(i, r)| (None, i, r)).collect(),
        Body::Groups(gs) => gs
            .iter()
            .enumerate()
            .flat_map(|(g, group)| {
                group
                    .rows
                    .iter()
                    .enumerate()
                    .map(move |(i, r)| (Some(g), i, r))
            })
            .collect(),
    }
}

// Exact editors receive a clean input. Combining it must not discard
// earlier rows. The core verifies order, fields and part replacements.
fn retains(base: &Sheets, other: &Sheets) -> bool {
    base.sheets.len() == other.sheets.len()
        && base.sheets.iter().zip(&other.sheets).all(|(a, b)| {
            if !a.same_layout(b) {
                return false;
            }
            if let (Body::Groups(x), Body::Groups(y)) = (&a.body, &b.body) {
                if !x.iter().map(|g| &g.key).eq(y.iter().map(|g| &g.key)) {
                    return false;
                }
            }
            let original = rows(&a.body);
            let mut src = original.iter().peekable();
            for (group, _, r) in rows(&b.body) {
                if src
                    .peek()
                    .is_some_and(|(g, _, old)| *g == group && old.key == r.key)
                {
                    src.next();
                }
            }
            src.next().is_none()
        })
}

#[cfg(test)]
fn combine(game: &[u8], current: &[u8], output: &[u8], owner: &str) -> Result<Vec<u8>, String> {
    combine_in(game, current, output, owner, &Parts::default())
}

pub(super) fn combine_in(
    game: &[u8],
    current: &[u8],
    output: &[u8],
    owner: &str,
    parts: &Parts,
) -> Result<Vec<u8>, String> {
    let mut base = parse(game)?;
    let mut previous = parse(current)?;
    let mut edited = parse(output)?;
    for copy in [&mut base, &mut previous, &mut edited] {
        parts.read_order(copy);
    }
    if [&previous, &edited].iter().any(|t| {
        t.sheets.len() != base.sheets.len()
            || t.sheets
                .iter()
                .zip(&base.sheets)
                .any(|(a, b)| !a.same_layout(b))
    }) {
        return Err(
            "the table columns differ. Check that both mods match your game version".into(),
        );
    }
    if !retains(&base, &previous) || !retains(&base, &edited) {
        return Err("an editor moved or removed original rows".into());
    }
    let (result, conflicts) = merge_table_bytes_in(
        game,
        &[(owner, output), ("Earlier edits", current)],
        &|_, _, _| None,
        parts,
    )
    .map_err(|e| e.to_string())?;
    let back = parse(&result)?;
    if !retains(&previous, &back)
        || !retains(&edited, &back)
        || conflicts
            .iter()
            .any(|c| matches!(c.what.as_str(), "whole row" | "whole list" | "added row"))
    {
        return Err("the combined rows cannot be verified".into());
    }
    Ok(result)
}

use std::sync::Arc;
type Writes = Vec<(String, Arc<Row>)>;
#[derive(Default)]
pub(super) struct Audit {
    last: String,
    first: String,
    writers: BTreeMap<(String, usize), Writes>,
    removed: BTreeMap<String, String>,
    // Only an exact, unique return can be identified without a row key.
    removed_anonymous: std::collections::HashMap<(String, Row), Option<String>>,
    notes: Vec<String>,
    omitted: usize,
    unsafe_ids: BTreeSet<String>,
    positions: BTreeMap<Position, String>,
    serial: usize,
    pub(super) parts: Parts,
    origin: Option<Sheets>,
}
const LIMIT: usize = 100;

fn value(r: &Row, f: usize) -> String {
    match f {
        0 => format!("{:?} (labelled {})", r.key, r.labelled),
        1 => format!("{}, {}", r.f12, r.f14),
        2 => format!("{:?}", r.gaps),
        _ => match &r.cells[f - 3] {
            Val::Bytes(bytes) if bytes.len() <= 8 => {
                let mut n = [0; 8];
                n[..bytes.len()].copy_from_slice(bytes);
                u64::from_le_bytes(n).to_string()
            }
            x => format!("{x:?}"),
        },
    }
}
type Position = (usize, Option<usize>, usize);
fn at(s: &mut Sheets, (sheet, group, i): Position) -> &mut Row {
    match &mut s.sheets[sheet].body {
        Body::Rows(v) => &mut v[i],
        Body::Groups(g) => &mut g[group.unwrap()].rows[i],
    }
}
type Index<'a> = BTreeMap<String, (Position, &'a Row)>;

// Match anonymous rows within one group only. Unique equal content supplies
// anchors even across insertions. For a changed run, use order only between
// consistent anchors and with equal counts. Ambiguous runs get no choices.
fn align(old: &[&Row], new: &[&Row]) -> (Vec<(usize, usize)>, bool) {
    use std::hash::{Hash, Hasher};
    let key = |r: &Row| {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (&r.key, r.labelled, r.f12, r.f14, &r.cells, &r.gaps).hash(&mut h);
        h.finish()
    };
    let unique = |rs: &[&Row]| {
        let mut m = BTreeMap::new();
        for (i, r) in rs.iter().enumerate() {
            m.entry(key(r)).and_modify(|x| *x = None).or_insert(Some(i));
        }
        m
    };
    let a = unique(old);
    let b = unique(new);
    let mut anchors = vec![];
    for (i, r) in old.iter().enumerate() {
        let k = key(r);
        if let (Some(_), Some(&Some(j))) = (a[&k], b.get(&k)) {
            if r.same(new[j]) {
                anchors.push((i, j))
            }
        }
    }
    if anchors.windows(2).any(|w| w[0].1 >= w[1].1) {
        return (anchors, false);
    }
    let mut safe = true;
    let (mut x, mut y) = (0, 0);
    let mut pairs = vec![];
    for (i, j) in anchors.into_iter().chain([(old.len(), new.len())]) {
        while x < i && y < j && old[x].same(new[y]) {
            pairs.push((x, y));
            x += 1;
            y += 1;
        }
        let (mut u, mut v) = (i, j);
        while x < u && y < v && old[u - 1].same(new[v - 1]) {
            u -= 1;
            v -= 1;
            pairs.push((u, v));
        }
        if u - x == v - y {
            for (p, q) in (x..u).zip(y..v) {
                if old[p].key == new[q].key {
                    pairs.push((p, q));
                    if u - x > 1 || a[&key(old[p])].is_none() || b[&key(new[q])].is_none() {
                        safe = false
                    }
                } else {
                    safe = false
                }
            }
        } else if u > x && v > y {
            safe = false
        }
        if i < old.len() {
            pairs.push((i, j))
        }
        x = i + 1;
        y = j + 1;
    }
    (pairs, safe)
}
fn anonymous(body: &Body) -> BTreeMap<String, Vec<(Option<usize>, usize, &Row)>> {
    let mut out = BTreeMap::<_, Vec<_>>::new();
    let all = rows(body);
    let mut counts = BTreeMap::new();
    for (g, _, r) in &all {
        *counts.entry((*g, &r.key)).or_insert(0) += 1
    }
    for (g, i, r) in all {
        if r.key
            .as_deref()
            .is_some_and(|k| k != ">" && counts[&(g, &r.key)] == 1)
        {
            continue;
        }
        let group = match body {
            Body::Groups(gs) => format!(" group {:?}", gs[g.unwrap()].key),
            _ => String::new(),
        };
        out.entry(group).or_default().push((g, i, r));
    }
    out
}
fn index<'a>(s: &'a Sheets, positions: &BTreeMap<Position, String>) -> Result<Index<'a>, String> {
    let mut map = BTreeMap::new();
    for (n, sheet) in s.sheets.iter().enumerate() {
        for (g, i, r) in rows(&sheet.body) {
            let pos = (n, g, i);
            let id = if let Some(id) = positions.get(&pos) {
                id.clone()
            } else {
                let group = match &sheet.body {
                    Body::Groups(gs) => format!(" group {:?}", gs[g.unwrap()].key),
                    _ => String::new(),
                };
                format!(
                    "{:?}{group} key {:?}",
                    sheet.name,
                    r.key.as_deref().ok_or("unmatched row")?
                )
            };
            if map.insert(id.clone(), (pos, r)).is_some() {
                return Err(format!("{id} is repeated"));
            }
        }
    }
    Ok(map)
}
impl Audit {
    fn note(&mut self, text: String) {
        if self.notes.len() < LIMIT {
            self.notes.push(text)
        } else {
            self.omitted += 1
        }
    }
    fn compare(
        &mut self,
        path: &str,
        owner: &str,
        before: &Sheets,
        after: &Sheets,
    ) -> Result<(), String> {
        if before.extra != after.extra
            || before.sheets.len() != after.sheets.len()
            || !before
                .sheets
                .iter()
                .zip(&after.sheets)
                .all(|(a, b)| a.same_layout(b))
        {
            return Err("the table layout changed".into());
        }
        let mut next = BTreeMap::new();
        let mut previous = BTreeMap::new();
        for (n, (a, b)) in before.sheets.iter().zip(&after.sheets).enumerate() {
            let mut groups = anonymous(&a.body);
            let mut current = anonymous(&b.body);
            for group in groups
                .keys()
                .chain(current.keys())
                .cloned()
                .collect::<BTreeSet<_>>()
            {
                let from = groups.remove(&group).unwrap_or_default();
                let to = current.remove(&group).unwrap_or_default();
                let label = format!("{:?}{group}", a.name);
                let mut fresh = || {
                    self.serial += 1;
                    format!("{label} anonymous row {}", self.serial)
                };
                for &(g, i, _) in &from {
                    let pos = (n, g, i);
                    previous.insert(
                        pos,
                        self.positions.get(&pos).cloned().unwrap_or_else(&mut fresh),
                    );
                }
                let (pairs, safe) = align(
                    &from.iter().map(|t| t.2).collect::<Vec<_>>(),
                    &to.iter().map(|t| t.2).collect::<Vec<_>>(),
                );

                for (i, j) in pairs {
                    let (g, x, _) = from[i];
                    let (h, y, _) = to[j];

                    next.insert((n, h, y), previous[&(n, g, x)].clone());
                }
                for &(g, i, row) in &to {
                    if next.contains_key(&(n, g, i)) {
                        continue;
                    }
                    let returned = if self.removed_anonymous.is_empty() {
                        None
                    } else {
                        self.removed_anonymous
                            .remove(&(label.clone(), row.clone()))
                            .flatten()
                            .filter(|_| to.iter().filter(|t| t.2 == row).count() == 1)
                    };
                    next.insert((n, g, i), returned.unwrap_or_else(&mut fresh));
                }
                if to.len() < from.len() {
                    let kept: BTreeSet<_> = to.iter().map(|&(g, i, _)| &next[&(n, g, i)]).collect();
                    for &(g, i, row) in &from {
                        let id = &previous[&(n, g, i)];
                        if !kept.contains(id) {
                            self.removed_anonymous
                                .entry((label.clone(), row.clone()))
                                .and_modify(|m| *m = None)
                                .or_insert_with(|| Some(id.clone()));
                        }
                    }
                }
                if !safe {
                    for &(g, i, _) in &to {
                        self.unsafe_ids.insert(next[&(n, g, i)].clone());
                    }
                    self.note(format!("{owner} left row matches unclear in {path} {label}. No choices for rows without a unique key here."));
                }
            }
        }
        let old = index(before, &previous)?;
        let new = index(after, &next)?;
        self.positions = next;
        for (id, &(_, r)) in &new {
            let prev = old.get(id).map(|(_, r)| *r);
            if prev == Some(r) {
                continue;
            }
            if prev.is_none() {
                if let Some(earlier) = self.removed.remove(id).filter(|m| m != owner) {
                    self.note(format!("Conflict in {path} {id}. {earlier} removed the row, {owner} brought it back."));
                }
            }
            if prev.is_some_and(|p| p.same(r)) {
                continue;
            }
            let row = Arc::new(r.clone());
            for f in 0..r.fields() {
                if prev.is_some_and(|p| p.field_eq(r, f)) {
                    continue;
                }
                let writes = self.writers.entry((id.clone(), f)).or_default();
                // Only the final value of each writer is selectable.
                writes.retain(|(name, _)| name != owner);
                writes.push((owner.into(), row.clone()));
            }
        }
        for (id, &(_, r)) in &old {
            if new.contains_key(id) {
                continue;
            }
            let mut prior = BTreeSet::new();
            for f in 0..r.fields() {
                for (mod_name, _) in self.writers.remove(&(id.clone(), f)).unwrap_or_default() {
                    if mod_name != owner {
                        prior.insert(mod_name);
                    }
                }
            }
            if !prior.is_empty() {
                self.note(format!("Conflict in {path} {id}. {} edited the row, {owner} removed the row. Kept the removal.",prior.into_iter().collect::<Vec<_>>().join(", ")));
            }

            self.removed.insert(id.clone(), owner.to_owned());
        }
        Ok(())
    }

    fn settle(
        &mut self,
        path: &str,
        after: &mut Sheets,
        choices: &Choices,
    ) -> Result<bool, String> {
        let new = index(after, &self.positions)?;
        let columns: Vec<_> = after
            .sheets
            .iter()
            .map(|s| {
                let mut names = vec!["key".into(), "row numbers".into(), "unnamed bytes".into()];
                names.extend(s.field_names());
                names
            })
            .collect();
        let mut restore = vec![];
        for ((id, f), writes) in std::mem::take(&mut self.writers) {
            if writes.len() < 2 {
                continue;
            }
            let Some(&(pos, r)) = new.get(&id) else {
                continue;
            };
            let column = &columns[pos.0][f];
            let values: Vec<_> = writes.iter().map(|(m, row)| (m, value(row, f))).collect();
            let context = if self.positions.contains_key(&pos) {
                format!("{}-{}", self.first, self.last)
            } else {
                String::new()
            };
            let token =
                digest(format!("{path:?}:{id:?}:{context}:{f}:{column:?}:{values:?}").as_bytes());
            let safe = !self.unsafe_ids.contains(&id);
            let chosen = choices
                .cells
                .get(&token)
                .filter(|_| safe)
                .and_then(|name| writes.iter().find(|(m, _)| m == name));
            let (winner, row) = chosen.unwrap_or_else(|| writes.last().unwrap());
            if chosen.is_some() && !r.field_eq(row, f) {
                restore.push((pos, row.clone(), f))
            }
            let detail = values
                .iter()
                .map(|(m, v)| {
                    let mut text = v.chars().take(120).collect::<String>();
                    if text.len() < v.len() {
                        text.push_str("...")
                    }
                    format!("{m} set {text}")
                })
                .collect::<Vec<_>>()
                .join(", ");
            let offer = if safe {
                format!(" choice {token}")
            } else {
                String::new()
            };
            self.note(format!(
                "Conflict in {path} {id} {column}. {detail}. Selected {winner}.{offer}"
            ));
        }
        let changed = !restore.is_empty();
        for (pos, row, f) in restore {
            at(after, pos).set_field(&row, f)
        }
        Ok(changed)
    }
    pub(super) fn observe(
        &mut self,
        path: &str,
        owner: &str,
        game: Option<&[u8]>,
        overlay: Option<&String>,
        before: &[u8],
        output: &[u8],
        choices: &Choices,
        last: bool,
        mut log: impl FnMut(String),
    ) -> Result<Option<Vec<u8>>, String> {
        let mut after = parse(output)?;
        let mut previous = parse(before)?;
        self.parts.read_order(&mut previous);
        self.parts.read_order(&mut after);
        let current = digest(before);
        if self.last.is_empty() {
            self.first = current.clone();
            let disk = overlay == Some(&current);
            let mut origin = game
                .map(parse)
                .transpose()?
                .unwrap_or_else(|| previous.clone());
            self.parts.read_order(&mut origin);
            if game.is_some_and(|b| b != before) {
                self.compare(
                    path,
                    if disk {
                        "Table mod"
                    } else {
                        "Earlier runtime edits"
                    },
                    &origin,
                    &previous,
                )?;
            }
            self.origin = Some(origin);
        } else if self.last != current {
            // An intervening native edit or failed comparison broke continuity.
            // Keep earlier evidence but never apply a choice across the gap.
            self.unsafe_ids
                .extend(self.writers.keys().map(|(id, _)| id.clone()));
        }
        self.compare(path, owner, &previous, &after)?;
        self.last = digest(output);
        if !last {
            return Ok(None);
        }
        let picked = self.settle(path, &mut after, choices)?;
        let origin = self.origin.as_ref().ok_or("missing the first table")?;
        self.parts.prepare(origin, &mut after);
        self.parts.verify(origin, &after)?;
        let mut replacement = None;
        if picked || after != parse(output)? {
            let b = after.write()?.write();
            if parse(&b)? != after {
                return Err("the selected values would change other fields".into());
            }
            replacement = Some(b);
        }
        for line in self.notes.drain(..) {
            log(line)
        }
        if self.omitted != 0 {
            log(format!("{path}: {} more changes omitted.", self.omitted))
        }
        Ok(replacement)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fateloom::sheet::{Col, Sheet};
    fn fixture(a: u32, b: u32, line: u16) -> Vec<u8> {
        let row = Row {
            key: Some("K".into()),
            labelled: true,
            f12: 1,
            f14: 0,
            line,
            cells: [a, b]
                .into_iter()
                .map(|x| Val::Bytes(x.to_le_bytes().to_vec()))
                .collect(),
            gaps: vec![],
        };
        let sheet = Sheet {
            name: "Test".into(),
            kind: 1,
            date: 20260101,
            row_size: 40,
            d30: 0,
            d34: 0,
            d38: 0,
            body: Body::Rows(vec![row]),
            cols: (0..2)
                .map(|i| Col {
                    name: Some(format!("Field{i}")),
                    type_name: Some("u32".into()),
                    flags: 0,
                    size: 4,
                    off: 32 + i * 4,
                })
                .collect(),
        };
        Sheets {
            extra: [0; 16],
            sheets: vec![sheet],
        }
        .write()
        .unwrap()
        .write()
    }
    #[test]
    fn exact_output_joins_other_edits_but_never_reverts_lines() {
        let base = fixture(1, 2, 10);
        let a = fixture(3, 2, 10);
        let b = fixture(1, 4, 10);
        assert_eq!(combine(&base, &a, &b, "B").unwrap(), fixture(3, 4, 10));
        assert_eq!(
            combine(&base, &fixture(3, 2, 20), &b, "B").unwrap(),
            fixture(3, 4, 10)
        );
        assert_eq!(
            combine(&base, &a, &fixture(1, 4, 20), "B").unwrap(),
            fixture(3, 4, 10)
        );
        assert_eq!(combine(&base, &a, &base, "B").unwrap(), a);
        assert_eq!(combine(&base, &base, &b, "B").unwrap(), b);
    }
    #[test]
    fn disk_reset_and_increment_are_reported_and_only_a_bound_choice_rewrites() {
        let game = fixture(1, 2, 10);
        let disk = fixture(1, 9, 10);
        let a = fixture(2, 9, 10);
        let b = fixture(3, 2, 10);
        let mut choices = Choices::default();
        let run = |p: &Choices, b: &[u8]| {
            let mut log = vec![];
            let mut audit = Audit::default();
            assert!(audit
                .observe(
                    "test",
                    "A",
                    Some(&game),
                    Some(&digest(&disk)),
                    &disk,
                    &a,
                    p,
                    false,
                    |m| log.push(m)
                )
                .unwrap()
                .is_none());
            let result = audit
                .observe(
                    "test",
                    "B",
                    Some(&game),
                    Some(&digest(&disk)),
                    &a,
                    b,
                    p,
                    true,
                    |m| log.push(m),
                )
                .unwrap();
            (result, log)
        };
        let (out, log) = run(&choices, &b);
        assert!(out.is_none());
        assert!(log[0].contains("A set 2, B set 3"));
        assert!(log[1].contains("Table mod set 9, B set 2"));
        choices.cells.insert(
            log[1].split_whitespace().last().unwrap().into(),
            "Table mod".into(),
        );
        assert_eq!(run(&choices, &b).0.unwrap(), fixture(3, 9, 10));
        assert!(run(&choices, &fixture(3, 4, 10)).0.is_none());
    }

    #[test]
    fn one_choice_covers_all_writers_and_ignores_self_overwrites() {
        let run = |p: &Choices, mods: &[&str]| {
            let mut log = vec![];
            let mut audit = Audit::default();
            let mut data = fixture(0, 1, 10);
            for (i, owner) in mods.iter().enumerate() {
                let next = fixture(11 + i as u32, 1, 10);
                data = audit
                    .observe(
                        "x",
                        owner,
                        None,
                        None,
                        &data,
                        &next,
                        p,
                        i + 1 == mods.len(),
                        |m| log.push(m),
                    )
                    .unwrap()
                    .unwrap_or(next);
            }
            (data, log)
        };
        let mut choices = Choices::default();
        let mods = ["A", "B", "C"];
        let (_, log) = run(&choices, &mods);
        assert_eq!(log.len(), 1);
        assert!(log[0].contains("A set 11, B set 12, C set 13"));
        choices
            .cells
            .insert(log[0].split_whitespace().last().unwrap().into(), "A".into());
        assert_eq!(run(&choices, &mods).0, fixture(11, 1, 10));
        assert_eq!(run(&choices, &["A", "B", "D"]).0, fixture(13, 1, 10));
        assert!(run(&choices, &["A", "A"]).1.is_empty());
    }
    #[test]
    fn returned_rows_and_comparison_gaps_are_reported() {
        let game = fixture(1, 2, 10);
        let mut s = parse(&game).unwrap();
        s.sheets[0].body = Body::Rows(vec![]);
        let removed = s.write().unwrap().write();
        let mut log = vec![];
        let choices = Choices::default();
        let mut audit = Audit::default();
        audit
            .observe(
                "x",
                "B",
                Some(&game),
                Some(&digest(&removed)),
                &removed,
                &game,
                &choices,
                true,
                |s| log.push(s),
            )
            .unwrap();
        assert!(log
            .iter()
            .any(|s| s.contains("Table mod removed the row, B brought it back")));
        let mut audit = Audit::default();
        let changed = fixture(7, 2, 10);
        audit
            .observe("x", "A", None, None, &game, &changed, &choices, false, drop)
            .unwrap();
        assert!(audit
            .observe(
                "x",
                "broken",
                None,
                None,
                &changed,
                &[0],
                &choices,
                false,
                drop
            )
            .is_err());
        audit
            .observe("x", "C", None, None, &changed, &game, &choices, true, |s| {
                log.push(s)
            })
            .unwrap();
        assert!(log.iter().any(|s| s.contains("A set 7, C set 1")));
    }

    fn many(keyed: bool, items: &[(u32, u32, u16)]) -> Vec<u8> {
        let mut s = parse(&fixture(0, 0, 0)).unwrap();
        let Body::Rows(rows) = &mut s.sheets[0].body else {
            unreachable!()
        };
        let template = rows.pop().unwrap();
        for &(id, value, line) in items {
            let mut r = template.clone();
            r.labelled = keyed;
            r.key = keyed.then(|| format!("K{id}"));
            r.cells = vec![
                Val::Bytes(id.to_le_bytes().to_vec()),
                Val::Bytes(value.to_le_bytes().to_vec()),
            ];
            r.line = line;
            rows.push(r);
        }
        s.write().unwrap().write()
    }
    fn trace(inputs: &[Vec<u8>], choices: &Choices) -> (Vec<u8>, Vec<String>) {
        let mut a = Audit::default();
        let mut log = vec![];
        let mut previous = inputs[0].clone();
        for (i, next) in inputs.iter().skip(1).enumerate() {
            previous = a
                .observe(
                    "rows",
                    ["A", "B", "C"][i],
                    None,
                    None,
                    &previous,
                    next,
                    choices,
                    i + 2 == inputs.len(),
                    |s| log.push(s),
                )
                .unwrap()
                .unwrap_or_else(|| next.clone());
        }
        (previous, log)
    }
    #[test]
    fn shared_numbers_are_valid_for_added_rows() {
        for keyed in [true, false] {
            let base = many(keyed, &[(10, 1, 1), (20, 2, 2)]);
            let edited = many(keyed, &[(10, 1, 1), (20, 2, 2), (30, 3, 1)]);
            let current = many(keyed, &[(10, 9, 1), (20, 2, 2)]);
            assert_eq!(
                combine(&base, &current, &edited, "added").unwrap(),
                many(keyed, &[(10, 9, 1), (20, 2, 2), (30, 3, 2)])
            );
        }
    }
    #[test]
    fn appended_template_line_takes_effect_in_the_middle_with_parts() {
        let base = many(false, &[(10, 1, 10), (20, 2, 20)]);
        let disk = many(false, &[(10, 9, 20), (20, 2, 40)]);
        let editor = many(false, &[(10, 1, 10), (20, 2, 20), (30, 3, 10)]);
        let parts = Parts {
            file: 0,
            siblings: vec![(1, parse(&many(false, &[(50, 4, 15)])).unwrap())],
        };
        let merged = combine_in(&base, &disk, &editor, "Editor", &parts).unwrap();
        assert_eq!(
            merged,
            many(false, &[(10, 9, 10), (30, 3, 10), (20, 2, 20)])
        );
    }
    #[test]
    fn inserts_and_renumbering_never_redirect_a_choice() {
        let base = many(false, &[(10, 1, 10), (20, 2, 11), (30, 3, 12)]);
        let first = many(false, &[(10, 1, 10), (20, 2, 11), (30, 777, 12)]);
        let wrong = many(
            false,
            &[(5, 5, 10), (10, 1, 11), (20, 2, 12), (30, 777, 13)],
        );
        let reset = many(false, &[(10, 1, 10), (20, 2, 11), (30, 42, 12)]);
        let mut choices = Choices::default();
        let inputs = [base.clone(), first.clone(), reset];
        let (_, log) = trace(&inputs, &choices);
        assert_eq!(log.len(), 1);
        choices
            .cells
            .insert(log[0].split_whitespace().last().unwrap().into(), "A".into());
        assert_eq!(trace(&inputs, &choices).0, first);
        assert!(combine(&base, &wrong, &first, "A").is_ok());
        let (result, log) = trace(&[base, first, wrong.clone()], &choices);
        assert_eq!(
            result,
            many(false, &[(5, 5, 9), (10, 1, 10), (20, 2, 11), (30, 777, 12)])
        );
        assert!(log.is_empty());
        assert!(!log
            .iter()
            .any(|m| m.contains(" choice ") || m.contains("removed")));
    }
    #[test]
    fn repeated_lines_preserve_prior_writers() {
        let a = many(false, &[(1, 1, 10)]);
        let b = many(false, &[(1, 7, 10)]);
        let c = many(false, &[(1, 7, 10), (2, 2, 10), (3, 3, 10)]);
        let d = many(false, &[(1, 1, 10), (2, 2, 10), (3, 3, 10)]);
        let (_, log) = trace(&[a, b, c, d], &Choices::default());
        assert_eq!(log.len(), 1);
        assert!(log[0].contains("A set 7, C set 1"));
        assert!(log[0].contains("choice "));
    }
    #[test]
    fn a_unique_anonymous_row_can_return() {
        let all = many(false, &[(1, 1, 10), (2, 2, 10)]);
        let some = many(false, &[(1, 1, 10)]);
        let (_, log) = trace(&[all.clone(), some, all], &Choices::default());
        assert!(log
            .iter()
            .any(|s| s.contains("A removed the row, B brought it back")));
    }
    #[test]
    fn pure_renumbering_makes_no_choices() {
        let make = |line: u16| many(true, &(1..=120).map(|i| (i, i, line)).collect::<Vec<_>>());
        let (_, log) = trace(&[make(10), make(20), make(10)], &Choices::default());
        assert!(log.is_empty());
    }

    #[test]
    fn pick_follows_renumbered_insertions() {
        let inputs = [
            many(false, &[(10, 1, 10), (20, 2, 11)]),
            many(false, &[(10, 1, 10), (20, 9, 11)]),
            many(false, &[(5, 3, 18), (10, 1, 20), (20, 9, 22)]),
            many(false, &[(5, 3, 18), (10, 1, 20), (20, 7, 22)]),
        ];
        let mut choices = Choices::default();
        let (_, log) = trace(&inputs, &choices);
        assert_eq!(log.len(), 1);
        assert!(log[0].contains("A set 9, C set 7"));
        choices
            .cells
            .insert(log[0].split_whitespace().last().unwrap().into(), "A".into());
        assert_eq!(
            trace(&inputs, &choices).0,
            many(false, &[(5, 3, 9), (10, 1, 10), (20, 9, 11)])
        );
    }
}
