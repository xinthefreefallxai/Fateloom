//! Each mod's own copy of a data table, before the merge:
//! - when the player asks for it, a table from before an update is brought over to the newer version (`bring_over`), so the merge does
//!   not take the older version's values for the mod's changes;
//! - a mod's `romfs_ext/<path>.ips` is applied to the file it was made for (`apply_ips`), since its places in the file mean nothing
//!   once rows move;
//! - `romfs_ext/<path>.stub` takes a file or folder out of the game, whoever has a copy of it (`Ext::removed_by`).
//!
//! romfs_ext follows ObeliskChamber's runtime/src/services/fs_romfs.cpp (`apply_ips_all_or_nothing`, `RomfsExt`), which reads it as
//! Eden does (src/core/file_sys/ips_layer.cpp, fsmitm_romfsbuild.cpp).

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use crate::merge::{find_change, merge_sheets};
use crate::sheet::{Body, Col, Group, Row, Sheets, Val};
use crate::table::Table;

/// Applies an IPS (PATCH ... EOF) or IPS32 (IPS32 ... EEOF) patch as the game program does: a bad start, a record past the end of
/// the file, a cut-off record or a missing end mark reject all of it; a run is cut at the end of the file; the file never grows.
pub fn apply_ips(ips: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let (size, end): (usize, &[u8]) = if ips.starts_with(b"IPS32") {
        (4, b"EEOF")
    } else if ips.starts_with(b"PATCH") {
        (3, b"EOF")
    } else {
        return Err("not an IPS or IPS32 file".into());
    };
    if data.is_empty() {
        return Err("the file it patches is empty".into());
    }
    let cut = || "the patch ends inside a record".to_string();
    let mut out = data.to_vec();
    let mut at = 5;
    loop {
        let o = ips.get(at..at + size).ok_or("the patch has no end mark")?;
        at += size;
        if o == end {
            return Ok(out);
        }
        let off = o.iter().fold(0usize, |v, &b| v << 8 | b as usize);
        if off > out.len() {
            return Err("a record starts past the end of the file".into());
        }
        let n = ips.get(at..at + 2).map(|b| (b[0] as usize) << 8 | b[1] as usize).ok_or_else(cut)?;
        at += 2;
        if n == 0 {
            let r = ips.get(at..at + 3).ok_or_else(cut)?;
            at += 3;
            let stop = (off + ((r[0] as usize) << 8 | r[1] as usize)).min(out.len());
            out[off..stop].fill(r[2]);
        } else {
            let to = out.get_mut(off..off + n).ok_or("a record reaches past the end of the file")?;
            to.copy_from_slice(ips.get(at..at + n).ok_or_else(cut)?);
            at += n;
        }
    }
}

/// A patch that changes nothing. The merged mod ships one beside a merged file, so the mods' own patches of it, which are in the
/// merged file already, are not applied again: of two patches for one file the game uses the winning mod's.
pub const NO_CHANGE: &[u8] = b"PATCHEOF";

/// The mods' romfs_ext/ folders: (mod, path) by the file's path in lower case.
#[derive(Default)]
pub struct Ext {
    stubs: BTreeMap<String, Vec<usize>>,
    pub ips: BTreeMap<String, Vec<(usize, PathBuf)>>,
}

impl Ext {
    pub fn add(&mut self, k: usize, dir: &Path, files: &[String]) {
        for f in files {
            let low = f.to_ascii_lowercase();
            if let Some(p) = low.strip_suffix(".stub") {
                self.stubs.entry(p.into()).or_default().push(k);
            } else if let Some(p) = low.strip_suffix(".ips") {
                self.ips.entry(p.into()).or_default().push((k, dir.join(f)));
            }
        }
    }
    /// The mods that take the file, or a folder it is in, out of the game.
    pub fn removed_by(&self, lower: &str) -> Vec<usize> {
        if self.stubs.is_empty() {
            return Vec::new();
        }
        let ends = lower.match_indices('/').map(|(i, _)| i).chain(std::iter::once(lower.len()));
        let mut by: Vec<usize> = ends.filter_map(|i| self.stubs.get(&lower[..i])).flatten().copied().collect();
        by.sort();
        by.dedup();
        by
    }
}

/// The rows of a sheet, those of groups named by their group too.
fn rows(b: &Body) -> Vec<(Option<String>, &Row)> {
    let key = |k: &Option<String>| k.clone().filter(|k| k != ">");
    match b {
        Body::Rows(r) => r.iter().map(|r| (key(&r.key), r)).collect(),
        Body::Groups(g) => g.iter().flat_map(|g| g.rows.iter().map(move |r| (key(&g.key).zip(key(&r.key)).map(|(g, r)| format!("{g}\u{1}{r}")), r))).collect(),
    }
}

/// What a row says: everything but its line number.
fn says(r: &Row) -> u64 {
    let mut h = DefaultHasher::new();
    (&r.key, r.f12, r.f14, &r.cells, &r.gaps).hash(&mut h);
    h.finish()
}

pub(crate) fn same_shape(a: &Sheets, b: &Sheets) -> bool {
    a.sheets.len() == b.sheets.len() && a.sheets.iter().zip(&b.sheets).all(|(x, y)| x.same_layout(y))
}

/// Where the two game versions differ: how often `m` has it as the older one, and as the newer one.
pub(crate) fn sides(old: &Sheets, new: &Sheets, m: &Sheets, by_row: bool) -> (usize, usize) {
    count_sides(old, new, m, by_row, !by_row)
}

/// For a verdict, absence is not a match. An edited anonymous row
/// need not have come from either version, even when one is missing.
pub(crate) fn matching_fields(old: &Sheets, new: &Sheets, m: &Sheets) -> (usize, usize) {
    count_sides(old, new, m, false, false)
}

/// Only a hint for the player and a tie breaker for an explicit update.
/// Never count a missing row as a vote for excluding a mod.
pub(crate) fn clues(old: &Sheets, new: &Sheets, m: &Sheets) -> (usize, usize, &'static str) {
    let (o, n) = matching_fields(old, new, m);
    if o != n {
        return (o, n, "column values");
    }
    let (mut counts, mut order) = ((0, 0), (0, 0));
    for ((a, b), c) in old.sheets.iter().zip(&new.sheets).zip(&m.sheets) {
        if a.body == b.body { continue }
        if a.row_count() != b.row_count() {
            counts.0 += usize::from(c.row_count() == a.row_count());
            counts.1 += usize::from(c.row_count() == b.row_count());
        } else if a.row_count() == c.row_count() {
            for (((_, x), (_, y)), (_, z)) in rows(&a.body).into_iter().zip(rows(&b.body)).zip(rows(&c.body)) {
                if !x.same(y) {
                    order.0 += usize::from(z.same(x));
                    order.1 += usize::from(z.same(y));
                }
            }
        }
    }
    if counts.0 != counts.1 { (counts.0, counts.1, "row counts") } else { (order.0, order.1, "row order") }
}

// An older mod may have added as many rows as the update. A count alone
// cannot justify silently replacing the game's additions with the mod's.
fn check_additions(old: &Sheets, new: &Sheets, m: &Sheets) -> Result<(), String> {
    for ((a, b), c) in old.sheets.iter().zip(&new.sheets).zip(&m.sheets) {
        if a.row_count() >= b.row_count() || b.row_count() != c.row_count() { continue }
        let old_rows = rows(&a.body);
        let old_content: HashSet<_> = old_rows.iter().map(|(_, r)| says(r)).collect();
        for ((key, added), (own_key, own)) in rows(&b.body).into_iter().zip(rows(&c.body)) {
            if old_content.contains(&says(added)) || added.same(own) { continue }
            if key != own_key || (key.is_none() && (0..added.fields()).filter(|&f| !added.field_eq(own, f)).count() > 1) {
                return Err(format!("can't tell whether the extra rows in {} are the game's or the mod's. Get a mod for 1.2.0", b.name));
            }
        }
    }
    Ok(())
}

fn count_sides(old: &Sheets, new: &Sheets, m: &Sheets, by_row: bool, count_absent: bool) -> (usize, usize) {
    let (mut o, mut n) = (0, 0);
    for ((so, sn), sm) in old.sheets.iter().zip(&new.sheets).zip(&m.sheets) {
        if so.body == sn.body {
            continue;
        }
        let (ro, rn, rm) = (rows(&so.body), rows(&sn.body), rows(&sm.body));
        // rows with a name used once are compared column by column, the others whole
        fn named<'a>(l: &'a [(Option<String>, &'a Row)]) -> HashMap<&'a str, Option<&'a Row>> {
            let mut out: HashMap<&str, Option<&Row>> = HashMap::new();
            for (k, r) in l {
                if let Some(k) = k {
                    out.entry(k).and_modify(|x| *x = None).or_insert(Some(*r));
                }
            }
            out
        }
        let (ko, kn, km) = (named(&ro), named(&rn), named(&rm));
        let mut keys: HashSet<&str> = ko.keys().copied().collect();
        keys.extend(kn.keys());
        for k in keys {
            match (ko.get(k), kn.get(k), km.get(k)) {
                (Some(Some(a)), Some(Some(b)), Some(Some(c))) if a.fields() == b.fields() && b.fields() == c.fields() => {
                    if by_row {
                        // One vote per untouched row. A single edit of many cells is still only one clue.
                        if !a.same(b) {
                            o += c.same(a) as usize;
                            n += c.same(b) as usize;
                        }
                        continue;
                    }
                    for f in (0..a.fields()).filter(|&f| !a.field_eq(b, f)) {
                        o += c.field_eq(a, f) as usize;
                        n += c.field_eq(b, f) as usize;
                    }
                }
                (Some(Some(a)), None, Some(Some(c))) if !count_absent => o += c.same(a) as usize,
                (None, Some(Some(b)), Some(Some(c))) if !count_absent => n += c.same(b) as usize,
                _ if !count_absent => {}
                (Some(Some(_)), None, c) => if c.is_some() { o += 1 } else { n += 1 },
                (None, Some(Some(_)), c) => if c.is_some() { n += 1 } else { o += 1 },
                _ => {}
            }
        }
        let bare = |l: &[(Option<String>, &Row)]| -> HashSet<u64> {
            l.iter().filter(|(k, _)| k.as_deref().map_or(true, |k| [&ko, &kn, &km].iter().any(|m| m.get(k) == Some(&None)))).map(|(_, r)| says(r)).collect()
        };
        let (bo, bn, bm) = (bare(&ro), bare(&rn), bare(&rm));
        for r in bo.difference(&bn) {
            if bm.contains(r) { o += 1 } else if count_absent { n += 1 }
        }
        for r in bn.difference(&bo) {
            if bm.contains(r) { n += 1 } else if count_absent { o += 1 }
        }
        // a group's own numbers
        if let (Body::Groups(a), Body::Groups(b), Body::Groups(c)) = (&so.body, &sn.body, &sm.body) {
            let head = |g: &[crate::sheet::Group]| -> HashMap<String, (u16, u64)> { g.iter().filter_map(|g| Some((g.key.clone()?, (g.f14, g.w28)))).collect() };
            let (a, b, c) = (head(a), head(b), head(c));
            for (k, x) in a.iter().filter(|(k, x)| b.get(*k).is_some_and(|y| y != *x)) {
                o += (c.get(k) == Some(x)) as usize;
                n += (c.get(k) == b.get(k)) as usize;
            }
        }
    }
    (o, n)
}

/// A mod's copy of a table as made for the game's newer version, or None when it was not made from the older one. Where the two versions
/// differ, a copy that mostly has the older version's values was made from that: only what the mod itself changed is then put on the
/// newer version (a place both changed goes to the mod). Err: made from the older version, but its changes can't be brought over.
pub fn bring_over(old: &Table, new: &Table, m: &Table) -> Result<Option<Table>, String> {
    let (Ok(so), Ok(sn), Ok(sm)) = (Sheets::read(old), Sheets::read(new), Sheets::read(m)) else { return Ok(None) };
    // (other columns than the game's own now, and those of before: older whatever the rows say)
    let by_columns = same_shape(&sm, &so) && !same_shape(&sm, &sn);
    let (o, n) = if by_columns { (1, 0) } else { sides(&so, &sn, &sm, false) };
    if o <= n {
        return Ok(None);
    }
    put_on(&so, sn, sm).map(Some)
}

/// How an update changed a table's sheets and columns: what an older copy needs to have the new ones. A column is the same when its
/// name is. A new column holds what most rows of the updated table have there, in the game's older copy and the mod's alike, so the
/// merge sees the update's own values as the update's change.
struct Columns<'a> {
    old: &'a Sheets,
    new: &'a Sheets,
    /// Per new sheet: the older sheet, and per new column where it comes from. None: a sheet the update added.
    from: Vec<Option<(usize, Vec<Source>)>>,
}

enum Source {
    Same(usize),
    /// The column's type changed: what each older value became, seen in the game's own rows.
    Changed(usize, HashMap<Val, Val>),
    /// A new column's value. `unknown()` when no value is most rows': the game's own rows get the update's in the merge, and a
    /// table where a row is left without one is refused.
    Fill(Val),
}

/// Stands for a value nobody knows (no table has it).
fn unknown() -> Val {
    Val::Str(Some("\0unknown".into()))
}

fn most<T: Clone + Eq + Hash>(l: impl Iterator<Item = T>) -> Option<T> {
    let mut c: HashMap<T, (usize, usize)> = HashMap::new();
    for (i, v) in l.enumerate() {
        c.entry(v).or_insert((0, usize::MAX - i)).0 += 1;
    }
    c.into_iter().max_by_key(|(_, n)| *n).map(|(v, _)| v)
}

impl<'a> Columns<'a> {
    fn of(old: &'a Sheets, new: &'a Sheets) -> Result<Columns<'a>, String> {
        let mut from = Vec::new();
        for n in &new.sheets {
            let mut at = old.sheets.iter().enumerate().filter(|(_, o)| o.name == n.name);
            let Some((oi, o)) = at.next() else {
                from.push(None);
                continue;
            };
            let cant = |why: &str| Err(format!("the update changed the columns of the sheet {}{why}", n.name));
            if at.next().is_some() || o.kind != n.kind {
                return cant("");
            }
            let mut cols = Vec::new();
            for (ci, c) in n.cols.iter().enumerate() {
                // (two columns can share a name: the first is the first in both, as long as there are as many)
                let nth = n.cols[..ci].iter().filter(|x| x.name == c.name).count();
                let many = |l: &[Col]| l.iter().filter(|x| x.name == c.name).count();
                let same = o.cols.iter().enumerate().filter(|(_, x)| x.name == c.name).nth(nth);
                if many(&o.cols) > 0 && many(&o.cols) != many(&n.cols) {
                    return cant(": two have the same name");
                }
                cols.push(match same {
                    Some((k, x)) if x.type_name == c.type_name && x.size == c.size => Source::Same(k),
                    Some((k, _)) => {
                        // rows with a key of their own in both, in the table's order
                        let (ro, rn) = (keyed(&o.body), keyed(&n.body));
                        let mut became = HashMap::new();
                        for (g, r) in rows(&o.body) {
                            let Some(key) = r.key.clone().map(|k| (g, k)) else { continue };
                            let (Some(Some(a)), Some(Some(b))) = (ro.get(&key), rn.get(&key)) else { continue };
                            became.entry(a.cells[k].clone()).or_insert_with(Vec::new).push(b.cells[ci].clone());
                        }
                        Source::Changed(k, became.into_iter().filter_map(|(a, b)| Some((a, most(b.into_iter())?))).collect())
                    }
                    None => {
                        let rows = rows(&n.body);
                        let v = most(rows.iter().map(|(_, r)| &r.cells[ci])).filter(|v| rows.iter().filter(|(_, r)| r.cells[ci] == **v).count() * 2 > rows.len());
                        Source::Fill(v.cloned().unwrap_or_else(unknown))
                    }
                });
            }
            from.push(Some((oi, cols)));
        }
        Ok(Columns { old, new, from })
    }

    /// Whether the mod's copy changes something the new table has no place for: a sheet or column the update took out, or a value
    /// that is the same one as before in the column's new type.
    fn loses(&self, m: &Sheets) -> Result<(), String> {
        let kept: HashMap<usize, &Vec<Source>> = self.from.iter().flatten().map(|(i, c)| (*i, c)).collect();
        for (i, (o, m)) in self.old.sheets.iter().zip(&m.sheets).enumerate() {
            let Some(cols) = kept.get(&i) else {
                if o.body != m.body {
                    return Err(format!("the update took out the sheet {}, which the mod changes", o.name));
                }
                continue;
            };
            if cols.len() == o.cols.len() && cols.iter().all(|c| matches!(c, Source::Same(_))) {
                continue;
            }
            // the older columns that are not the same any more, with what their values became (None: taken out)
            let gone: Vec<_> = (0..o.cols.len()).filter_map(|k| match cols.iter().find(|c| matches!(c, Source::Same(x) | Source::Changed(x, _) if *x == k)) {
                Some(Source::Changed(_, became)) => Some((k, Some(became))),
                Some(_) => None,
                None => Some((k, None)),
            }).collect();
            let lost = |a: &Row, b: &Row| gone.iter().find(|(k, became)| a.cells[*k] != b.cells[*k] && became.map_or(true, |x| x.get(&a.cells[*k]) == x.get(&b.cells[*k]))).map(|(k, _)| *k);
            if let Some((k, maybe)) = find_change(&o.body, &m.body, &lost)? {
                return Err(format!("the update took out or changed the column {} of the sheet {}, which the mod {}", o.cols[k].label(k), o.name, if maybe { "may change" } else { "changes" }));
            }
        }
        Ok(())
    }

    /// An older copy with the new columns.
    fn widen(&self, s: &Sheets) -> Result<Sheets, String> {
        if !same_shape(s, self.old) {
            return Err("its columns are not the older version's".into());
        }
        let mut out = self.new.clone();
        for (n, from) in out.sheets.iter_mut().zip(&self.from) {
            let Some((oi, cols)) = from else { continue };
            let gaps = most(rows(&n.body).iter().map(|(_, r)| r.gaps.clone()));
            let row = |r: &Row| -> Result<Row, String> {
                let mut cells = Vec::new();
                for (c, col) in cols.iter().zip(&n.cols) {
                    cells.push(match c {
                        Source::Same(k) => r.cells[*k].clone(),
                        Source::Fill(v) => v.clone(),
                        Source::Changed(k, became) => became.get(&r.cells[*k]).cloned().ok_or_else(|| format!("the update changed what the column {} of the sheet {} holds", col.label(0), n.name))?,
                    });
                }
                // (the bytes between columns have another length when the row's size changed)
                let gaps = gaps.clone().filter(|g| g.len() != r.gaps.len()).unwrap_or_else(|| r.gaps.clone());
                Ok(Row { cells, gaps, ..r.clone() })
            };
            n.body = match &s.sheets[*oi].body {
                Body::Rows(l) => Body::Rows(l.iter().map(row).collect::<Result<_, _>>()?),
                Body::Groups(l) => Body::Groups(l.iter().map(|g| Ok(Group { rows: g.rows.iter().map(row).collect::<Result<_, String>>()?, ..g.clone() })).collect::<Result<_, String>>()?),
            };
        }
        Ok(out)
    }
}

/// Rows by key, with their group's; None: a key more than one row has.
fn keyed(b: &Body) -> HashMap<(Option<String>, String), Option<&Row>> {
    let mut m = HashMap::new();
    for (g, r) in rows(b) {
        if let Some(k) = &r.key {
            m.entry((g, k.clone())).and_modify(|x| *x = None).or_insert(Some(r));
        }
    }
    m
}

/// When the update only moved or inserted rows, the nth copy of a row
/// maps to its nth copy in the update. Leave other edits and structural
/// changes to the checked three-way merge. Never prune a row afterwards.
fn align_moves(old: &mut Vec<Row>, new: &[Row], own: &mut Vec<Row>) -> Result<(), String> {
    if old.len() > new.len() || old.len() != own.len() || old.is_empty() { return Ok(()) }
    let mut positions: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, row) in old.iter().enumerate().rev() {
        positions.entry(says(row)).or_default().push(i);
    }
    let mut order = Vec::new();
    for (j, row) in new.iter().enumerate() {
        if let Some(i) = positions.get_mut(&says(row)).and_then(Vec::pop) {
            if !row.same(&old[i]) { return Err("can't identify a moved game row".into()) }
            order.push((i, j));
        }
    }
    if order.len() != old.len() || order.is_sorted() { return Ok(()) }
    if old.iter().zip(own.iter()).any(|(a, b)| a.key != b.key || (!a.same(b) && positions.contains_key(&says(b)))) {
        return Err("both the game and the mod moved rows. Get a mod for 1.2.0".into());
    }
    let mut updated = new.to_vec();
    for (i, j) in order {
        if !old[i].same(&own[i]) {
            updated[j] = own[i].clone();
            updated[j].line = new[j].line;
        }
    }
    *own = updated;
    *old = new.to_vec();
    Ok(())
}

/// What `m` changed of `old`, put on `new`.
fn put_on(so: &Sheets, sn: Sheets, sm: Sheets) -> Result<Table, String> {
    put_on_in(so, sn, sm, &crate::order::Parts::default())
}

fn put_on_in(so: &Sheets, sn: Sheets, mut sm: Sheets, parts: &crate::order::Parts) -> Result<Table, String> {
    parts.read_order(&mut sm);
    let wide;
    let (so, sm) = if same_shape(so, &sn) {
        (so, sm)
    } else {
        // the update changed columns: both older copies get the new ones first
        let c = Columns::of(so, &sn)?;
        wide = c.widen(so)?;
        let sm2 = c.widen(&sm)?;
        c.loses(&sm)?;
        (&wide, sm2)
    };
    // Bring both older lists into the update's order first. The normal
    // merge can then check the edits without treating a moved occurrence
    // of a repeated row as a deletion followed by a new, unrelated row.
    let (mut base, mut own) = (so.clone(), sm);
    for ((a, b), c) in base.sheets.iter_mut().zip(&sn.sheets).zip(&mut own.sheets) {
        if a.body == b.body || c.body == b.body { continue }
        match (&mut a.body, &b.body, &mut c.body) {
            (Body::Rows(x), Body::Rows(y), Body::Rows(z)) => align_moves(x, y, z)?,
            (Body::Groups(x), Body::Groups(y), Body::Groups(z)) => {
                if x.len() == y.len() && x.len() == z.len() {
                    for ((i, j), k) in x.iter_mut().zip(y).zip(z) {
                        if i.key == j.key && i.key == k.key {
                            align_moves(&mut i.rows, &j.rows, &mut k.rows)?;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let (mut out, clashes) = merge_sheets(&base, &[own, sn.clone()], &["the mod".into(), "the game's update".into()], &|_, _, _| None)
        .map_err(|e| e.to_string())?;
    parts.prepare(&sn, &mut out);
    let none = unknown();
    if let Some(s) = out.sheets.iter().find(|s| rows(&s.body).iter().any(|(_, r)| r.cells.contains(&none))) {
        return Err(format!("the update added a column to the sheet {}, and nobody knows its value for the mod's rows", s.name));
    }
    // (a choice between whole lists: the mod's would take the place of the update's rows. Where the update only moved some of the
    // game's rows none is lost, and the mod's order is kept)
    let holds = |s: &Sheets, name: &str| {
        let list = |r: &[Row]| {
            let mut l: Vec<u64> = r.iter().map(says).collect();
            l.sort();
            l
        };
        let mut l: Vec<_> = s.sheets.iter().filter(|x| x.name == name).flat_map(|x| match &x.body {
            Body::Rows(r) => vec![(None, 0, 0, list(r))],
            Body::Groups(g) => g.iter().map(|g| (g.key.clone(), g.f14, g.w28, list(&g.rows))).collect(),
        }).collect();
        l.sort();
        l
    };
    if let Some(c) = clashes.iter().find(|c| c.what == "whole list" && holds(&base, &c.sheet) != holds(&sn, &c.sheet)) {
        return Err(format!("the update and the mod both change the sheet {}, and its rows can't be told apart", c.sheet));
    }
    out.write()
}

/// A patch put on one file it may have been made for.
struct Fit {
    /// (records that begin or end with the byte that is there already: a tool that writes patches makes none on the file it
    /// was given; rows changed): the less, the better it fits.
    bad: (usize, usize),
    table: Table,
}

pub(crate) fn score(ips: &[u8], bytes: &[u8]) -> Option<(usize, usize)> {
    fit(ips, bytes).map(|f| f.bad)
}

fn fit(ips: &[u8], bytes: &[u8]) -> Option<Fit> {
    let out = apply_ips(ips, bytes).ok()?;
    let table = Table::read(&out).ok()?;
    let (a, b) = (Sheets::read(&Table::read(bytes).ok()?).ok()?, Sheets::read(&table).ok()?);
    if !same_shape(&a, &b) || a.sheets.iter().zip(&b.sheets).any(|(x, y)| x.row_count() != y.row_count()) {
        return None;
    }
    let rows = a.sheets.iter().zip(&b.sheets).map(|(x, y)| rows(&x.body).iter().zip(rows(&y.body)).filter(|(p, q)| !p.1.same(q.1)).count()).sum();
    // (apply_ips has checked every record)
    let (size, mut at, mut idle) = (if ips.starts_with(b"IPS32") { 4 } else { 3 }, 5, 0);
    while ips.get(at..at + size).is_some_and(|o| o != b"EOF" && o != b"EEOF") {
        let off = ips[at..at + size].iter().fold(0usize, |v, &b| v << 8 | b as usize);
        let n = (ips[at + size] as usize) << 8 | ips[at + size + 1] as usize;
        at += size + 2;
        let (first, last, len) = if n == 0 { (ips[at + 2], ips[at + 2], (ips[at] as usize) << 8 | ips[at + 1] as usize) } else { (ips[at], ips[at + n - 1], n) };
        at += if n == 0 { 3 } else { n };
        if len > 0 {
            idle += (bytes.get(off) == Some(&first)) as usize + (bytes.get(off + len - 1) == Some(&last)) as usize;
        }
    }
    Some(Fit { bad: (idle, rows), table })
}

/// A mod's copy of a table, ready for the merge.
pub struct Copy {
    pub table: Table,
    /// Made for the game version before the update, and brought over.
    pub older: bool,
    /// A patch that could as well be made for another copy of the table, where it would change something else: which one, in words.
    pub unsure: Option<String>,
}

/// `own`: the mod's file; `ips`: its patch of the file. `old`: the older version's file, when it differs from the game's.
/// `winner`: the mod whose file the game would run the patch on, when the patching mod has none: the patch may be an add-on to it.
/// Err: why the copy can't be used.
pub fn copy_of(own: Option<&Path>, ips: Option<&Path>, game: &[u8], old: Option<&[u8]>, winner: Option<(&str, &Path)>) -> Result<Copy, String> {
    copy_with_reader(own, ips, game, old, winner, old.is_some(), old.is_some(), &crate::order::Parts::default(), &|p| fs::read(p).map_err(|e| format!("{}: {e}", p.display())))
}

/// Folder merges verify every read (including the winning copy used by an add-on)
/// against the snapshot that will be recorded on disk.
pub(crate) fn copy_with_reader(
    own: Option<&Path>,
    ips: Option<&Path>,
    game: &[u8],
    old: Option<&[u8]>,
    winner: Option<(&str, &Path)>,
    update_own: bool,
    update_winner: bool,
    parts: &crate::order::Parts,
    read: &dyn Fn(&Path) -> Result<Vec<u8>, String>,
) -> Result<Copy, String> {
    let table = |b: &[u8]| Table::read(b).map_err(|_| "a mod's copy is not a data table".to_string());
    let (new_t, old_t) = (table(game)?, old.and_then(|b| Table::read(b).ok()));
    let patch = ips.map(read).transpose()?;
    // Decide on the unpatched source. An add-on can itself change the
    // last distinguishing field, but cannot cancel the winner's update.
    let from_old = |source: &[u8], t: Table| -> Result<Copy, String> {
        let raw = || Copy { table: t.clone(), older: false, unsure: None };
        let Some(o) = &old_t else { return Ok(raw()) };
        let (so, sn, original) = (Sheets::read(o)?, Sheets::read(&new_t)?, Sheets::read(&table(source)?)?);
        if !same_shape(&so, &original) {
            return Ok(raw());
        }
        if same_shape(&sn, &original) {
            let (a, b, clue) = clues(&so, &sn, &original);
            if b > a && clue == "row counts" {
                check_additions(&so, &sn, &original)?;
            }
            if b > a || original == sn {
                return Ok(raw());
            }
        }
        // Even a tie can be a pure reorder. The player chose to bring
        // this mod over. Transfer its edits relative to the old ordering.
        let table = put_on_in(&so, sn, Sheets::read(&t)?,parts)?;
        Ok(Copy { table, older: true, unsure: None })
    };
    if let Some(p) = own {
        let b = read(p)?;
        let t = match &patch {
            Some(i) => table(&apply_ips(i, &b)?)?,
            None => table(&b)?,
        };
        return from_old(&b, t);
    }
    let patch = patch.ok_or("no copy")?;
    // a patch alone: made for the game's file, for the one before the update, or as an add-on for the winning mod's
    let mut fits: Vec<(Fit, String, bool)> = Vec::new();
    if let Some(f) = fit(&patch, game) {
        fits.push((f, "the game's own table".into(), false));
    }
    // The older original is a candidate only for a chosen patch.
    // For an unchosen add-on we only need it to convert the winner.
    if let (Some(b), Some(o)) = (old.filter(|_| update_own), &old_t) {
        if let Some(mut f) = fit(&patch, b) {
            match Sheets::read(o).and_then(|so| put_on_in(&so, Sheets::read(&new_t)?, Sheets::read(&f.table)?,parts)) {
                Ok(t) => {
                    f.table = t;
                    fits.insert(0, (f, "the table from before the update".into(), true));
                }
                Err(e) if fits.first().is_none_or(|g| f.bad <= g.0.bad) => return Err(format!("it was made for the game version before the update and can't be brought over: {e}")),
                Err(_) => {}
            }
        }
    }
    if let Some((name, p)) = winner {
        let bytes = read(p)?;
        if let Some(f) = fit(&patch, &bytes) {
            let t = if update_winner { from_old(&bytes, f.table)?.table } else { f.table };
            fits.push((Fit { bad: f.bad, table: t }, format!("{name}'s table"), false));
        }
    }
    // the first of the best
    let best = fits.iter().map(|f| f.0.bad).min().ok_or("it does not fit the table")?;
    fits.retain(|f| f.0.bad == best);
    let changed = |t: &Table| -> Option<BTreeMap<u64, i64>> {
        // what the copy changes of the game's table
        let mut c = BTreeMap::new();
        for (s, by) in [(Sheets::read(t).ok()?, 1), (Sheets::read(&new_t).ok()?, -1)] {
            s.sheets.iter().flat_map(|s| rows(&s.body)).for_each(|(_, r)| *c.entry(says(r)).or_insert(0) += by);
        }
        c.retain(|_, n| *n != 0);
        Some(c)
    };
    let mut fits = fits.into_iter();
    let (f, _, older) = fits.next().unwrap();
    let mine = changed(&f.table);
    // (an add-on's table holds the other mod's changes too: it says the same when it holds all of the patch's)
    let unsure = fits.find(|(g, _, _)| !matches!((&mine, changed(&g.table)), (Some(a), Some(b)) if a.iter().all(|(k, n)| b.get(k) == Some(n)))).map(|x| x.1);
    Ok(Copy { table: f.table, older, unsure })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sheet::tests::{row_keys, row_table, row_value};

    pub fn ips(recs: &[(usize, &[u8])]) -> Vec<u8> {
        let mut b = b"PATCH".to_vec();
        for (o, d) in recs {
            b.extend_from_slice(&(*o as u32).to_be_bytes()[1..]);
            b.extend_from_slice(&(d.len() as u16).to_be_bytes());
            b.extend_from_slice(d);
        }
        b.extend_from_slice(b"EOF");
        b
    }

    #[test]
    fn a_patch_is_read_as_the_game_reads_it() {
        let d = [0u8; 8];
        assert_eq!(apply_ips(&ips(&[(1, &[5, 6]), (7, &[9])]), &d).unwrap(), [0, 5, 6, 0, 0, 0, 0, 9]);
        assert_eq!(apply_ips(NO_CHANGE, &d).unwrap(), d);
        // a run is cut at the end of the file, a plain record past it refuses the patch
        assert_eq!(apply_ips(b"PATCH\0\0\x06\0\0\0\x09\x07EOF", &d).unwrap(), [0, 0, 0, 0, 0, 0, 7, 7]);
        assert!(apply_ips(&ips(&[(7, &[1, 2])]), &d).is_err());
        assert!(apply_ips(&ips(&[(9, &[1])]), &d).is_err());
        assert_eq!(apply_ips(b"IPS32\0\0\0\x02\0\x01\x03EEOF", &d).unwrap()[2], 3);
        for bad in [&b"PATCH"[..], b"PATCH\0\0\x01", b"PATCH\0\0\x01\0\x05\x01EOF", b"NOPE", b""] {
            assert!(apply_ips(bad, &d).is_err());
        }
        assert!(apply_ips(NO_CHANGE, &[]).is_err());
    }

    #[test]
    fn stubs_take_out_files_and_folders() {
        let mut e = Ext::default();
        e.add(0, Path::new("x"), &["GameData/A.bin.stub".into(), "Model.STUB".into(), "GameData/B.bin.ips".into()]);
        e.add(1, Path::new("y"), &["GameData/a.bin.stub".into()]);
        assert_eq!(e.removed_by("gamedata/a.bin"), [0, 1]);
        assert_eq!(e.removed_by("model/x/y.bfres"), [0]);
        assert!(e.removed_by("models/x").is_empty() && e.removed_by("gamedata/b.bin").is_empty());
        assert_eq!(e.ips["gamedata/b.bin"][0].1, Path::new("x").join("GameData/B.bin.ips"));
    }

    #[test]
    fn a_copy_of_the_older_version_keeps_only_its_own_changes() {
        // the update changes B and D, removes E and adds F
        let old = row_table(&[(1, "A", 7), (2, "B", 3), (3, "C", 9), (4, "D", 1), (5, "E", 4)]);
        let new = row_table(&[(1, "A", 7), (2, "B", 30), (3, "C", 9), (4, "D", 10), (6, "F", 6)]);
        // made from the older one: A changed, B changed too, N added
        let m = row_table(&[(1, "A", 70), (2, "B", 33), (3, "C", 9), (9, "N", 5), (4, "D", 1), (5, "E", 4)]);
        let t = bring_over(&old, &new, &m).unwrap().unwrap();
        let keys = row_keys(&t);
        assert_eq!(keys.iter().collect::<HashSet<_>>().len(), 6);
        let v = |k: &str| row_value(&t, keys.iter().position(|x| x == k).unwrap());
        assert_eq!([v("A"), v("B"), v("C"), v("N"), v("D"), v("F")], [70, 33, 9, 5, 10, 6]);
        // made from the newer one: nothing to bring over, also when it removes a row the update added
        assert!(bring_over(&old, &new, &row_table(&[(1, "A", 70), (2, "B", 30), (3, "C", 9), (4, "D", 10)])).unwrap().is_none());
        // the older table itself, unchanged: the update's table
        assert_eq!(row_keys(&bring_over(&old, &new, &old).unwrap().unwrap()), row_keys(&new));
        assert!(bring_over(&old, &new, &new).unwrap().is_none());
    }

    #[test]
    fn rows_without_names_and_moved_rows() {
        use crate::sheet::tests::{r3, sheet, table_of};
        let t = |v: &[(&str, u32)]| table_of(&Sheets { extra: [0; 16], sheets: vec![sheet("S", v.iter().map(|(n, x)| r3(None, n, *x, &[n])).collect())] });
        let vals = |t: &Table| -> Vec<u32> { (0..Sheets::read(t).unwrap().sheets[0].row_count()).map(|i| row_value(t, i)).collect() };
        let old = t(&[("a", 1), ("b", 2), ("c", 3)]);
        // the update only adds rows: a copy without them is the older one
        let new = t(&[("a", 1), ("b", 2), ("c", 3), ("u", 8), ("v", 9)]);
        assert_eq!(vals(&bring_over(&old, &new, &t(&[("a", 1), ("b", 20), ("c", 3)])).unwrap().unwrap()), [1, 20, 3, 8, 9]);
        assert!(bring_over(&old, &new, &t(&[("a", 1), ("b", 20), ("c", 3), ("u", 8), ("v", 9)])).unwrap().is_none());
        // the update moves a row the mod changed: the mod's stays, once
        let new = t(&[("b", 2), ("c", 3), ("a", 1), ("u", 8)]);
        let v = vals(&bring_over(&old, &new, &t(&[("a", 10), ("b", 2), ("c", 3)])).unwrap().unwrap());
        assert_eq!(v, [2, 3, 10, 8]);
        // the update adds a sheet: it comes along
        let two = table_of(&Sheets { extra: [0; 16], sheets: vec![sheet("S", vec![r3(None, "a", 1, &["a"]), r3(None, "b", 5, &["b"]), r3(None, "c", 3, &["c"])]), sheet("T", vec![r3(None, "a", 1, &[])])] });
        let got = Sheets::read(&bring_over(&old, &two, &t(&[("a", 10), ("b", 2), ("c", 3)])).unwrap().unwrap()).unwrap();
        assert_eq!(got.sheets[1], Sheets::read(&two).unwrap().sheets[1]);
        assert_eq!(vals(&table_of(&got)), [10, 5, 3]);
    }

    #[test]
    fn edit_either_side_of_a_move_without_losing_an_earlier_identical_row() {
        use crate::sheet::tests::{r3, sheet};
        let rows = |v: &[u32]| Sheets { extra: [0; 16], sheets: vec![
            sheet("S", v.iter().map(|&x| r3(None, "a", x, &[])).collect())
        ] };
        let old = rows(&[1, 2, 1, 3, 4]);
        let new = rows(&[1, 2, 3, 1, 4]);
        for (mine, expected) in [
            ([1, 2, 9, 3, 4], [1, 2, 3, 9, 4]),
            ([1, 2, 1, 9, 4], [1, 2, 9, 1, 4]),
        ] {
            let result = put_on(&old, new.clone(), rows(&mine)).unwrap();
            assert_eq!(Sheets::read(&result).unwrap(), rows(&expected));
        }
    }

    #[test]
    fn already_updated_copy_editing_the_added_row_is_used_once() {
        let old = row_table(&[(0, "A", 1), (0, "B", 2)]).write();
        let new = row_table(&[(0, "A", 1), (0, "X", 3), (0, "B", 2)]).write();
        let check = |key: &str| {
            let mine = row_table(&[(0, "A", 1), (0, key, 9), (0, "B", 2)]).write();
            copy_with_reader(Some(Path::new("M")), None, &new, Some(&old), None, true, false, &crate::order::Parts::default(), &|_| Ok(mine.clone()))
        };
        let got = check("X").unwrap();
        assert!(!got.older);
        assert_eq!(row_keys(&got.table), ["A", "X", "B"]);
        assert_eq!(row_value(&got.table, 1), 9);
        assert!(check("Y").is_err());
    }

    #[test]
    fn a_column_the_update_added() {
        use crate::sheet::tests::{r3, s as text, sheet, table_of};
        // (two of the columns share a name, as in the game's Skill table)
        let sheets = |v: Vec<Row>| {
            let mut s = sheet("S", v);
            let name = s.cols[1].name.clone();
            s.cols[2].name = name;
            Sheets { extra: [0; 16], sheets: vec![s] }
        };
        let old = sheets(vec![r3(Some("A"), "a", 1, &["x"]), r3(Some("B"), "b", 2, &["x"]), r3(None, "c", 3, &["y"]), r3(Some("D"), "d", 4, &["x"])]);
        // 1.2.0-like: a text column in second place, most rows empty; B's number changes, E is new
        let widen = |s: &Sheets, v: &[Val]| {
            let mut s = s.clone();
            let sh = &mut s.sheets[0];
            let at = sh.cols[1].off;
            sh.cols.iter_mut().skip(1).for_each(|c| c.off += 8);
            sh.cols.insert(1, Col { name: Some("new".into()), type_name: Some("string".into()), flags: 0, size: 8, off: at });
            sh.row_size += 8;
            let Body::Rows(r) = &mut sh.body else { panic!() };
            r.iter_mut().zip(v).for_each(|(r, v)| r.cells.insert(1, v.clone()));
            s
        };
        let mut n = old.clone();
        let Body::Rows(r) = &mut n.sheets[0].body else { panic!() };
        r[1].cells[1] = crate::sheet::tests::n(20);
        r.push(r3(Some("E"), "e", 5, &["x"]));
        let none = Val::Str(None);
        let new = widen(&n, &[text("voice"), none.clone(), none.clone(), none.clone(), none.clone()]);
        let mut m = old.clone();
        let Body::Rows(r) = &mut m.sheets[0].body else { panic!() };
        r[0].cells[1] = crate::sheet::tests::n(100);
        r.push(r3(Some("M"), "m", 9, &["x"]));
        let got = Sheets::read(&bring_over(&table_of(&old), &table_of(&new), &table_of(&m)).unwrap().unwrap()).unwrap();
        assert!(got.sheets[0].same_layout(&new.sheets[0]));
        let Body::Rows(r) = &got.sheets[0].body else { panic!() };
        let mut all: Vec<_> = r.iter().map(|r| (r.first_text().unwrap().to_string(), r.cells[1].clone(), r.cells[2].clone())).collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        let num = crate::sheet::tests::n;
        assert_eq!(all, [("a".into(), text("voice"), num(100)), ("b".into(), none.clone(), num(20)), ("c".into(), none.clone(), num(3)), ("d".into(), none.clone(), num(4)), ("e".into(), none.clone(), num(5)), ("m".into(), none, num(9))]);
        // a mod made for the new version is left as it is
        assert!(bring_over(&table_of(&old), &table_of(&new), &table_of(&new)).unwrap().is_none());
    }

    #[test]
    fn a_column_the_update_changed_or_took_out() {
        use crate::sheet::tests::{n as num, r3, sheet, table_of};
        let of = |v: Vec<Row>| Sheets { extra: [0; 16], sheets: vec![sheet("S", v)] };
        // (the columns: text, number, list)
        let old = of(vec![r3(Some("A"), "a", 1, &["x"]), r3(Some("B"), "b", 1, &["x"]), r3(Some("C"), "c", 1, &["x"]), r3(Some("D"), "d", 2, &["x"])]);
        let edit = |s: &Sheets, k: usize, v: Val| {
            let mut s = s.clone();
            let Body::Rows(r) = &mut s.sheets[0].body else { panic!() };
            r[3].cells[k] = v;
            s
        };
        let bring = |new: &Sheets, m: &Sheets| bring_over(&table_of(&old), &table_of(new), &table_of(m));
        // the number's column is new under another name: what a mod changed in the old one has no place
        let mut new = old.clone();
        new.sheets[0].cols[1].name = Some("other".into());
        assert!(bring(&new, &edit(&old, 1, num(7))).unwrap_err().contains("took out or changed the column"));
        assert!(bring(&new, &edit(&old, 0, crate::sheet::tests::s("dd"))).unwrap().is_some());
        // a new column where each row has its own number: nobody knows what the mod's rows would have
        let Body::Rows(r) = &mut new.sheets[0].body else { panic!() };
        r.iter_mut().enumerate().for_each(|(i, r)| r.cells[1] = num(100 + i as u32));
        // (its changes to the game's rows are fine: those rows get the update's value)
        let t = bring(&new, &edit(&old, 0, crate::sheet::tests::s("dd"))).unwrap().unwrap();
        let Body::Rows(r) = &Sheets::read(&t).unwrap().sheets[0].body else { panic!() };
        assert_eq!(r.iter().map(|r| r.cells[1].clone()).collect::<Vec<_>>(), (100..104u32).map(num).collect::<Vec<_>>());
        assert_eq!(r[3].cells[0], crate::sheet::tests::s("dd"));
        let mut m = old.clone();
        let Body::Rows(r) = &mut m.sheets[0].body else { panic!() };
        r.push(r3(Some("E"), "e", 1, &["x"]));
        assert!(bring(&new, &m).unwrap_err().contains("nobody knows its value"));
        // rows without a name: one taken out and another added; one flips a value the other rows have too, in the column that is gone
        let no_name = |s: &Sheets| { let mut s = s.clone(); let Body::Rows(r) = &mut s.sheets[0].body else { panic!() }; r.iter_mut().for_each(|r| r.key = None); s };
        let (o, n) = (no_name(&old), no_name(&new));
        let bring = |m: &Sheets| bring_over(&table_of(&o), &table_of(&n), &table_of(m));
        let mut m = no_name(&m);
        let Body::Rows(r) = &mut m.sheets[0].body else { panic!() };
        r[4].cells = r3(None, "new", 9, &["other"]).cells;
        r.remove(1);
        assert!(bring(&m).unwrap_err().contains("nobody knows its value"));
        assert!(bring(&edit(&o, 1, num(1))).unwrap_err().contains("took out"));
        // two rows that are alike, with one between: the first of them and that one changed, with rows added above or below. The
        // change can look like one row taken out and another added, and is still seen
        let twins = [r3(None, "r", 1, &["x"]), r3(None, "s", 1, &["x"]), r3(None, "r", 1, &["x"])];
        let named = |p: &str, n: usize| (0..n).map(|i| r3(Some(&format!("{p}{i}")), "k", 1, &["x"])).collect::<Vec<_>>();
        let game = [named("K", 50), twins.to_vec(), named("L", 49)].concat();
        let o = of(game.clone());
        let mut new = o.clone();
        new.sheets[0].cols[1].name = Some("other".into());
        let refused = |m: Vec<Row>, what: &str| {
            let e = bring_over(&table_of(&o), &table_of(&new), &table_of(&of(m))).unwrap_err();
            assert!(e.contains("took out or changed the column"), "{what}: {e}");
        };
        for n in [0, 1, 100, 4500] {
            for below in [false, true] {
                let mut m = game.clone();
                (m[50].cells[1], m[51].cells[1]) = (num(77), num(78));
                let at = if below { m.len() } else { 0 };
                m.splice(at..at, named("N", n));
                refused(m, &format!("{n} {below}"));
                // the one between changed, and a copy of it with another list above or below it
                let mut m = game.clone();
                m[51].cells[1] = num(78);
                m.insert(51 + below as usize, r3(None, "s", 1, &["y"]));
                m.extend(named("N", n));
                refused(m, &format!("copy {n} {below}"));
            }
        }
        // (the same rows added and nothing changed)
        let m = of([game.clone(), named("N", 4500)].concat());
        assert!(bring_over(&table_of(&o), &table_of(&new), &table_of(&m)).unwrap().is_some());
    }

    #[test]
    fn rows_that_cant_be_told_apart_never_replace_the_updates() {
        use crate::sheet::tests::{r3, sheet, table_of};
        let of = |v: Vec<Row>| table_of(&Sheets { extra: [0; 16], sheets: vec![sheet("S", v)] });
        let game: Vec<Row> = (0..30).map(|i| r3(None, &format!("t{i}"), i, &["x"])).collect();
        let mut new = game.clone();
        new[3] = r3(None, "t3", 300, &["x"]);
        new.push(r3(None, "the update's", 99, &["x"]));
        // one row in two versions, and one row twice
        let mut two = game.clone();
        two[10] = r3(None, "t10", 11, &["x"]);
        two.insert(11, r3(None, "t10", 12, &["x"]));
        let mut twice = game.clone();
        twice.insert(20, game[20].clone());
        // (where the update only moved two rows, none of them can be lost)
        let only_moved = |m: &[Row]| {
            let twin = |v: &[Row]| [v, &game[5..6]].concat();
            let mut new = twin(&game);
            new.swap(5, 6);
            put_on(&Sheets::read(&of(twin(&game))).unwrap(), Sheets::read(&of(new)).unwrap(), Sheets::read(&of(twin(m))).unwrap())
        };
        for m in [two, twice] {
            assert_eq!(Sheets::read(&only_moved(&m).unwrap()).unwrap().sheets[0].row_count(), 32);
            assert!(bring_over(&of(game.clone()), &of(new.clone()), &of(m)).unwrap_err().contains("can't be told apart"));
        }
        // (two rows the update put in each other's group are no such move)
        let groups = |a: &[Row], b: &[Row]| {
            let mut s = Sheets { extra: [0; 16], sheets: vec![sheet("S", Vec::new())] };
            s.sheets[0].kind = 2;
            s.sheets[0].body = Body::Groups([a, b].iter().zip(["G1", "G2"]).map(|(r, k)| Group { key: Some(k.into()), labelled: true, f14: 0, line: 0, w28: 0, rows: r.iter().map(|r| Row { gaps: vec![0; 4], ..r.clone() }).collect() }).collect());
            s
        };
        let (g1, g2) = (&game[..10], &game[10..20]);
        let (mut u1, mut u2) = (g1.to_vec(), g2.to_vec());
        std::mem::swap(&mut u1[2], &mut u2[7]);
        let twice = [&g1[..6], &g1[5..]].concat();
        assert!(put_on(&groups(g1, g2), groups(&u1, &u2), groups(&twice, g2)).unwrap_err().contains("can't be told apart"));
        // a row added beside another is no such case
        let mut m = game.clone();
        m.insert(20, r3(None, "mine", 7, &["z"]));
        let t = bring_over(&of(game), &of(new), &of(m)).unwrap().unwrap();
        assert_eq!(Sheets::read(&t).unwrap().sheets[0].row_count(), 32);
    }

    #[test]
    fn random_updates_and_mods_come_together() {
        let mut x = 0x2545f491u32;
        let mut r = |n: u32| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x % n
        };
        let names: Vec<String> = (0..60).map(|i| format!("K{i}")).collect();
        for _ in 0..300 {
            let old: BTreeMap<usize, u32> = (0..20).map(|i| (i, r(5))).collect();
            // an update changes, removes and adds rows; the mod changes and adds other rows
            let mut new = old.clone();
            for _ in 0..3 + r(6) {
                let i = r(10) as usize;
                if r(4) == 0 { new.remove(&i); } else { new.insert(i, 100 + r(50)); }
            }
            new.insert(20 + r(10) as usize, 7);
            let mine: Vec<(usize, u32)> = (0..1 + r(5)).map(|_| if r(3) == 0 { (40 + r(10) as usize, 8) } else { (10 + r(10) as usize, 200 + r(50)) }).collect();
            let with = |b: &BTreeMap<usize, u32>| { let mut b = b.clone(); b.extend(mine.iter().copied()); b };
            let t = |b: &BTreeMap<usize, u32>| row_table(&b.iter().map(|(&i, &v)| (0, names[i].as_str(), v)).collect::<Vec<_>>());
            let got = bring_over(&t(&old), &t(&new), &t(&with(&old))).unwrap().unwrap();
            let mut have: Vec<(String, u32)> = row_keys(&got).into_iter().enumerate().map(|(i, k)| (k, row_value(&got, i))).collect();
            let mut want: Vec<(String, u32)> = with(&new).into_iter().map(|(i, v)| (names[i].clone(), v)).collect();
            have.sort();
            want.sort();
            assert_eq!(have, want);
            assert!(bring_over(&t(&old), &t(&new), &t(&with(&new))).unwrap().is_none());
        }
    }

    #[test]
    fn a_patch_goes_on_the_version_it_fits() {
        let dir = std::env::temp_dir().join(format!("fateloom_copies_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let old = row_table(&[(1, "A", 7), (2, "B", 3), (3, "C", 9)]);
        let new = row_table(&[(6, "F", 6), (1, "A", 7), (2, "B", 3), (3, "C", 9)]);
        let made = row_table(&[(1, "A", 7), (2, "B", 3), (3, "C", 90)]);
        let (o, n, m) = (old.write(), new.write(), made.write());
        let recs: Vec<(usize, &[u8])> = (0..o.len()).filter(|&i| o[i] != m[i]).map(|i| (i, &m[i..i + 1])).collect();
        let p = dir.join("t.ips");
        fs::write(&p, ips(&recs)).unwrap();
        let c = copy_of(None, Some(&p), &o, None, None).unwrap();
        assert_eq!((row_value(&c.table, 2), c.older, c.unsure.is_some()), (90, false, false));
        // both versions take it, in another row: this version's is used, as the game does, and it is said
        let c = copy_of(None, Some(&p), &n, Some(&o), None).unwrap();
        assert!(c.older && row_value(&c.table, 3) == 90 || c.unsure.is_some());
        // where a byte the patch writes is there already in this version, it was made for the other
        let same = row_table(&[(6, "F", 6), (1, "A", 7), (2, "B", 90), (3, "C", 9)]);
        let c = copy_of(None, Some(&p), &same.write(), Some(&o), None).unwrap();
        assert_eq!((c.older, row_value(&c.table, 3), c.unsure), (true, 90, None));
        // an add-on for another mod's table: the same between the game's and that mod's
        let q = dir.join("big.bin");
        fs::write(&q, same.write()).unwrap();
        let c = copy_of(None, Some(&p), &o, None, Some(("Big", &q))).unwrap();
        assert_eq!((row_value(&c.table, 2), c.unsure), (90, None));
        fs::write(&q, &n).unwrap();
        assert_eq!(copy_of(None, Some(&p), &o, None, Some(("Big", &q))).unwrap().unsure.unwrap(), "Big's table");
        fs::write(&p, b"junk").unwrap();
        assert!(copy_of(None, Some(&p), &o, None, None).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
