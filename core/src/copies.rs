//! Each mod's own copy of a data table, before the merge:
//! - a table made from the game version before an update is brought over to the newer version (`bring_over`), so the merge does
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

use crate::merge::{changed_rows, merge_sheets};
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

fn same_shape(a: &Sheets, b: &Sheets) -> bool {
    a.sheets.len() == b.sheets.len() && a.sheets.iter().zip(&b.sheets).all(|(x, y)| x.same_layout(y))
}

/// Where the two game versions differ: how often `m` has it as the older one, and as the newer one.
fn sides(old: &Sheets, new: &Sheets, m: &Sheets) -> (usize, usize) {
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
                    for f in (0..a.fields()).filter(|&f| !a.field_eq(b, f)) {
                        o += c.field_eq(a, f) as usize;
                        n += c.field_eq(b, f) as usize;
                    }
                }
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
            if bm.contains(r) { o += 1 } else { n += 1 }
        }
        for r in bn.difference(&bo) {
            if bm.contains(r) { n += 1 } else { o += 1 }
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
    let (o, n) = if by_columns { (1, 0) } else { sides(&so, &sn, &sm) };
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
            for (a, b) in changed_rows(&o.body, &m.body)? {
                for (k, col) in o.cols.iter().enumerate().filter(|&(k, _)| a.cells[k] != b.cells[k]) {
                    let lost = match cols.iter().find(|c| matches!(c, Source::Same(x) | Source::Changed(x, _) if *x == k)) {
                        Some(Source::Changed(_, became)) => became.get(&a.cells[k]) == became.get(&b.cells[k]),
                        Some(_) => false,
                        None => true,
                    };
                    if lost {
                        return Err(format!("the update took out or changed the column {} of the sheet {}, which the mod changes", col.label(k), o.name));
                    }
                }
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

/// What `m` changed of `old`, put on `new`.
fn put_on(so: &Sheets, sn: Sheets, sm: Sheets) -> Result<Table, String> {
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
    // (the merge the copy goes into checks that the table it ends up in reads back the same)
    let two = [sm, sn];
    let (mut out, _) = merge_sheets(so, &two, &["the mod".into(), "the game's update".into()], &|_, _, _| None).map_err(|e| e.to_string())?;
    let [sm, sn] = &two;
    // a row the update moved and the mod changed or removed is in the merge as the mod's and, where it moved to, as the game's:
    // the game's goes
    for (i, s) in out.sheets.iter_mut().enumerate() {
        if sm.sheets[i].body == so.sheets[i].body || sn.sheets[i].body == so.sheets[i].body {
            continue;
        }
        let count = |b: &Body| -> HashMap<(Option<String>, u64), i64> {
            let mut c = HashMap::new();
            match b {
                Body::Rows(r) => r.iter().for_each(|r| *c.entry((None, says(r))).or_insert(0) += 1),
                Body::Groups(g) => g.iter().for_each(|g| g.rows.iter().for_each(|r| *c.entry((g.key.clone(), says(r))).or_insert(0) += 1)),
            }
            c
        };
        let (co, cn, cm) = (count(&so.sheets[i].body), count(&sn.sheets[i].body), count(&sm.sheets[i].body));
        let mut have = count(&s.body);
        let mut keep = |g: &Option<String>, r: &Row| -> bool {
            let k = (g.clone(), says(r));
            let of = |c: &HashMap<(Option<String>, u64), i64>| c.get(&k).copied().unwrap_or(0);
            let taken = of(&co) - of(&cm);
            if taken <= 0 || of(&cn) == 0 || of(&have) <= (of(&cn) - taken).max(0) {
                return true;
            }
            *have.get_mut(&k).unwrap() -= 1;
            false
        };
        match &mut s.body {
            Body::Rows(r) => r.retain(|r| keep(&None, r)),
            Body::Groups(g) => g.iter_mut().for_each(|g| { let k = g.key.clone(); g.rows.retain(|r| keep(&k, r)) }),
        }
    }
    let none = unknown();
    if let Some(s) = out.sheets.iter().find(|s| rows(&s.body).iter().any(|(_, r)| r.cells.contains(&none))) {
        return Err(format!("the update added a column to the sheet {}, and nobody knows its value for the mod's rows", s.name));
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
    let table = |b: &[u8]| Table::read(b).map_err(|_| "a mod's copy is not a data table".to_string());
    let (new_t, old_t) = (table(game)?, old.and_then(|b| Table::read(b).ok()));
    let patch = ips.map(|p| fs::read(p).map_err(|e| format!("{}: {e}", p.display()))).transpose()?;
    let from_old = |t: Table| -> Result<Copy, String> {
        let Some(o) = &old_t else { return Ok(Copy { table: t, older: false, unsure: None }) };
        match bring_over(o, &new_t, &t) {
            Ok(None) => Ok(Copy { table: t, older: false, unsure: None }),
            Ok(Some(t)) => Ok(Copy { table: t, older: true, unsure: None }),
            Err(e) => Err(format!("a mod's copy was made for the game version before the update and can't be brought over: {e}")),
        }
    };
    if let Some(p) = own {
        let b = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        return from_old(table(&match &patch {
            Some(i) => apply_ips(i, &b).unwrap_or(b),
            None => b,
        })?);
    }
    let patch = patch.ok_or("no copy")?;
    // a patch alone: made for the game's file, for the one before the update, or as an add-on for the winning mod's
    let mut fits: Vec<(Fit, String, bool)> = Vec::new();
    if let Some(f) = fit(&patch, game) {
        fits.push((f, "the game's own table".into(), false));
    }
    if let (Some(b), Some(o)) = (old, &old_t) {
        if let Some(mut f) = fit(&patch, b) {
            match Sheets::read(o).and_then(|so| put_on(&so, Sheets::read(&new_t)?, Sheets::read(&f.table)?)) {
                Ok(t) => {
                    f.table = t;
                    fits.push((f, "the table from before the update".into(), true));
                }
                Err(e) if fits.is_empty() => return Err(format!("it was made for the game version before the update and can't be brought over: {e}")),
                Err(_) => {}
            }
        }
    }
    if let Some((name, p)) = winner {
        if let Some(f) = fs::read(p).ok().and_then(|b| fit(&patch, &b)) {
            let c = from_old(f.table)?;
            fits.push((Fit { bad: f.bad, table: c.table }, format!("{name}'s table"), c.older));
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
mod tests {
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
        let mut v = vals(&bring_over(&old, &new, &t(&[("a", 10), ("b", 2), ("c", 3)])).unwrap().unwrap());
        v.sort();
        assert_eq!(v, [2, 3, 8, 10]);
        // the update adds a sheet: it comes along
        let two = table_of(&Sheets { extra: [0; 16], sheets: vec![sheet("S", vec![r3(None, "a", 1, &["a"]), r3(None, "b", 5, &["b"]), r3(None, "c", 3, &["c"])]), sheet("T", vec![r3(None, "a", 1, &[])])] });
        let got = Sheets::read(&bring_over(&old, &two, &t(&[("a", 10), ("b", 2), ("c", 3)])).unwrap().unwrap()).unwrap();
        assert_eq!(got.sheets[1], Sheets::read(&two).unwrap().sheets[1]);
        assert_eq!(vals(&table_of(&got)), [10, 5, 3]);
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
