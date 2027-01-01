//! Merges any number of mods' copies of one data table, sheet by sheet, against the game's own copy.
//!
//! Each mod is compared with the game's copy on its own first (rows matched by their key where the key names one row, else by
//! content, in order), so rows no mod touched drop out. What is left is each mod's own changes: rows changed or removed (named
//! by the game's row) and rows added (placed after a game row). All mods' changes are then put together:
//! - a row several mods changed: each column takes the one new value mods gave it; a column mods changed in different ways is a
//!   conflict (the mod ahead in the load order wins unless the player picks another; for a row without a key of its own, such
//!   as AssetTable's, "keep both" writes each version, the winner's lowest, as the lower of two matching rows wins);
//! - a row one mod removed and another changed: a conflict between removing and keeping it;
//! - rows added after the same game row: each mod's run is kept whole, the winning mod's lowest; a row several mods added alike
//!   is written once; one key added by several mods in different ways is a conflict.
//! Groups (sheets of kind 2) merge the same way, by their keys, and the rows inside a group as above.
//!
//! Each mod's changes are checked to be in the result (or decided against by a conflict), and the merged sheets are written and
//! read back to the same, before a file is used.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};

use crate::sheet::{Body, Group, Row, Sheets};
use crate::table::Table;
use crate::order::trials::{same_family,Trial,Trials};

/// Explicitly restore a column, even when just one mod changed it.
pub const GAME_VALUE: &str = "Game value";

/// The option that keeps every mod's version of a row (rows without a key of their own).
pub const KEEP_ALL: &str = "Keep both";

/// A place where mods disagree, and what was used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub sheet: String,
    /// The row: its key, or its place in the game's list ("row 12 (JID_…)"), or an added key ("added PID_…"); inside a group,
    /// the group's key first.
    pub row: String,
    /// The column, or "whole row" (removed by one mod, changed by another), or "added row".
    pub what: String,
    /// The mods involved, the winner first, and KEEP_ALL where it is offered.
    pub options: Vec<String>,
    /// Each mod's value, in its words, for the player (same order as the mods in `options`).
    pub values: Vec<String>,
    /// Equal-looking summaries can hide a different column, row or list.
    /// Retain the evidence beside the options, never parse display text.
    pub context: Context,
    pub chosen: String,
    /// Chosen by a pick (the player's), not by the load order.
    pub picked: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Context {
    #[default]
    Cell,
    /// Column, original value and merged value (including unopposed edits).
    Linked(Vec<(String, String, String)>),
    /// Column, original value and each version. None means removal.
    Rows(Vec<(String, Option<String>, Vec<Option<String>>)>),
    /// Row count and the mods whose lists differ, in option order.
    Lists(Vec<(usize, Vec<String>)>),
}

fn differences(cols: &[String], base: Option<&Row>, rows: &[Option<&Row>]) -> Context {
    Context::Rows(cols.iter().enumerate().filter_map(|(i, col)| {
        let mut all = rows.iter().filter_map(|r| *r).chain(base);
        let first = all.next()?.cells.get(i)?;
        if all.all(|r| r.cells.get(i) == Some(first)) { return None; }
        let value = |r: &Row| r.cells.get(i).map(show);
        Some((col.clone(), base.and_then(value), rows.iter().map(|r| r.and_then(value)).collect()))
    }).collect())
}

/// The player's choice for a conflict: (sheet, row, what) -> an option.
pub type Picks<'a> = &'a dyn Fn(&str, &str, &str) -> Option<String>;

struct Cx<'a> {
    names: &'a [String],
    boundaries: Vec<u16>,
    neighbours: crate::order::rank::Neighbours,
    sheet: String,
    /// the sheet's column names, for conflicts
    cols: Vec<String>,
    conflicts: Vec<Conflict>,
    pick: Picks<'a>,
}

impl Cx<'_> {
    /// Decides between `options` (mod indexes, the winner first; plus KEEP_ALL when `keep_all`): the player's pick if it is one of
    /// them, else the first. Returns the chosen mod index, or None for KEEP_ALL.
    fn decide(&mut self, row: &str, what: &str, options: &[usize], values: Vec<String>, keep_all: bool) -> Option<usize> {
        let mut names: Vec<String> = options.iter().map(|&k| self.names[k].clone()).collect();
        if keep_all {
            names.push(KEEP_ALL.to_string());
        }
        let p = (self.pick)(&self.sheet, row, what).filter(|p| names.contains(p));
        let chosen = p.clone().unwrap_or_else(|| names[0].clone());
        self.conflicts.push(Conflict { sheet: self.sheet.clone(), row: row.into(), what: what.into(), options: names, values, context: Context::Cell, chosen: chosen.clone(), picked: p.is_some() });
        options.iter().copied().find(|&k| self.names[k] == chosen)
    }
}

fn hash<T: Hash>(t: &T) -> u64 {
    let mut h = DefaultHasher::new();
    t.hash(&mut h);
    h.finish()
}

/// What the merge needs of a row or a group.
trait Item: Clone {
    fn key(&self) -> Option<&str>;
    fn set_line(&mut self, line:u16);
    fn set_label(&mut self, labelled:bool);
    fn entry(&self) -> crate::check::Entry<'_>;
    fn same_addition(&self, other: &Self) -> bool { self.same(other) }
    fn describe(&self) -> String;
    fn same(&self, o: &Self) -> bool;
    fn content_hash(&self) -> u64;
    /// How alike two rows matched by content are; 0: too little to be the same row changed.
    fn likeness(&self, o: &Self) -> usize;
    /// For naming a row without a key.
    fn text(&self) -> Option<String>;
    /// Puts the changers' versions together over `base`; usually one row, several for KEEP_ALL.
    fn merge(base: &Self, changers: &[(usize, &Self)], cx: &mut Cx, id: &str, keyed: bool) -> Result<Vec<Self>, String>;
}

fn show(v: &crate::sheet::Val) -> String {
    use crate::sheet::Val;
    match v {
        Val::Bytes(b) if b.len() <= 8 => {
            let mut x = [0u8; 8];
            x[..b.len()].copy_from_slice(b);
            let n = u64::from_le_bytes(x);
            if b.len() == 4 && n > 0xffff {
                let f = f32::from_le_bytes(b[..4].try_into().unwrap());
                if f.is_finite() && f.abs() < 1e7 && f.abs() > 1e-6 {
                    return format!("{n} ({f})");
                }
            }
            n.to_string()
        }
        Val::Bytes(b) => b.iter().map(|c| format!("{c:02x}")).collect(),
        Val::Str(Some(s)) | Val::Data(Some(s), _) => s.clone(),
        Val::Str(None) | Val::Data(None, _) => "(empty)".into(),
        Val::Ref(Some((_, k))) => k.clone(),
        Val::Ref(None) => "(none)".into(),
        Val::List { items, .. } => format!("[{}]", items.iter().map(show).collect::<Vec<_>>().join(", ")),
    }
}

impl Item for Row {
    // Without its label the name would only make the row look like another
    // definition of the first one when the result is merged again.
    fn set_label(&mut self, labelled:bool) {
        self.labelled = labelled;
        if !labelled { self.key = None; }
    }
    fn set_line(&mut self, line:u16) { self.line = line; }
    fn entry(&self) -> crate::check::Entry<'_> { crate::check::Entry::R(self) }
    // Some writers clear +0x14 on grouped additions. Neither that header
    // nor a source line is a second occurrence of the same data.
    fn same_addition(&self, other: &Self) -> bool {
        self.key == other.key && self.labelled == other.labelled && self.cells == other.cells && self.gaps == other.gaps
    }
    fn describe(&self) -> String {
        self.cells.iter().map(show).collect::<Vec<_>>().join(", ")
    }
    fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }
    fn same(&self, o: &Row) -> bool {
        Row::same(self, o)
    }
    fn content_hash(&self) -> u64 {
        hash(&(&self.key, self.labelled, self.f12, self.f14, &self.cells, &self.gaps))
    }
    fn likeness(&self, o: &Row) -> usize {
        // columns only: key, header numbers and gaps match for almost any two unkeyed rows, so they say nothing
        let n = self.fields();
        let cols = n.saturating_sub(3);
        let eq = (3..n).filter(|&f| self.field_eq(o, f)).count();
        if eq * 2 >= cols { eq } else { 0 }
    }
    fn text(&self) -> Option<String> {
        self.first_text().map(String::from)
    }
    fn merge(base: &Row, changers: &[(usize, &Row)], cx: &mut Cx, id: &str, keyed: bool) -> Result<Vec<Row>, String> {
        // Between unchanged neighbours an equal-length replacement is
        // one alternative, not a removal plus an unrelated insertion.
        let replacement = !keyed && changers.len() > 1 && changers.iter().any(|(_, r)| base.likeness(r) == 0);
        if replacement && changers.iter().any(|(_, r)| !r.same_addition(changers[0].1)) {
            let mut options: Vec<_> = changers.iter().map(|(k, _)| cx.names[*k].clone()).collect();
            options.extend([GAME_VALUE.into(), KEEP_ALL.into()]);
            let values = changers.iter().map(|(_, r)| format!("replaces the row with {}", r.describe())).chain([base.describe()]).collect();
            let pick = (cx.pick)(&cx.sheet, id, "whole row").filter(|p| options.contains(p));
            let chosen = pick.clone().unwrap_or_else(|| options[0].clone());
            cx.conflicts.push(Conflict { sheet: cx.sheet.clone(), row: id.into(), what: "whole row".into(),
                context: differences(&cx.cols, Some(base), &changers.iter().map(|(_,r)| Some(*r)).chain([Some(base)]).collect::<Vec<_>>()),
                options, values, chosen: chosen.clone(), picked: pick.is_some() });
            let mut rows = Vec::new();
            for &(k, r) in changers {
                if (chosen == KEEP_ALL || chosen == cx.names[k]) && !rows.iter().any(|x: &Row| x.same_addition(r)) {
                    rows.push(r.clone());
                }
            }
            if chosen == GAME_VALUE { rows.push(base.clone()); }
            rows.reverse();
            return Ok(rows);
        }
        let mut out = base.clone();
        // fields decided "keep both", with the mods (and their rows) that set them in different ways
        let mut keep_all: Vec<(usize, Vec<(usize, &Row)>)> = Vec::new();
        let start = cx.conflicts.len();
        for f in 0..base.fields() {
            // Identical anonymous replacements can disagree only on the
            // writer's header. Preserve the game's numbers in this case.
            if replacement && f == 1 { continue; }
            let changed: Vec<(usize, &Row)> = changers.iter().copied().filter(|(_, r)| !r.field_eq(base, f)).collect();
            if changed.is_empty() {
                continue;
            }
            let distinct = changed.iter().skip(1).any(|(_, r)| !r.field_eq(changed[0].1, f));
            let what = match f {
                0 => "key".to_string(),
                1 => "row numbers".to_string(),
                2 => "unnamed bytes".to_string(),
                _ => cx.cols.get(f - 3).cloned().unwrap_or_else(|| format!("column {}", f - 2)),
            };
            let picked = (cx.pick)(&cx.sheet, id, &what);
            if !distinct && picked.as_deref() != Some(GAME_VALUE) {
                out.set_field(changed[0].1, f);
                continue;
            }
            let value = |r: &Row| match f {
                0 => format!("{}{}", r.key.as_deref().unwrap_or_default(), if r.labelled { "" } else { " (no label)" }),
                1 => format!("{} {}", r.f12, r.f14),
                2 => show(&crate::sheet::Val::Bytes(r.gaps.clone())),
                _ => show(&r.cells[f - 3]),
            };
            let mut options: Vec<_> = changed.iter().map(|&(k, _)| cx.names[k].clone()).collect();
            let values = changed.iter().map(|&(_, r)| value(r)).chain([value(base)]).collect();
            options.push(GAME_VALUE.into());
            if !keyed && distinct {
                options.push(KEEP_ALL.into());
            }
            let picked = picked.filter(|p| options.contains(p));
            let chosen = picked.clone().unwrap_or_else(|| options[0].clone());
            cx.conflicts.push(Conflict {
                sheet: cx.sheet.clone(),
                row: id.into(),
                what,
                options,
                values,
                context: Context::Cell,
                chosen: chosen.clone(),
                picked: picked.is_some(),
            });
            if chosen == KEEP_ALL {
                out.set_field(changed[0].1, f);
                keep_all.push((f, changed));
            } else if let Some((_, r)) = changed.iter().find(|(k, _)| cx.names[*k] == chosen) {
                out.set_field(r, f);
            }
        }
        if cx.sheet == "スカウト" && cx.conflicts.len() > start {
            let context = Context::Linked(cx.cols.iter().enumerate()
                .filter(|(_,c)| matches!(c.as_str(), "種類" | "必要アイテム" | "必要数" | "引数"))
                .map(|(i,c)| (c.clone(), show(&base.cells[i]), show(&out.cells[i]))).collect());
            for conflict in &mut cx.conflicts[start..] { conflict.context = context.clone(); }
        }
        if keep_all.is_empty() {
            return Ok(vec![out]);
        }
        // each other version of the rows in those conflicts, above the merged one (the lowest of matching rows wins), each once:
        // the merged row with that mod's values in the kept fields, so every change no one disputed is in each version
        let mut versions: Vec<usize> = keep_all.iter().flat_map(|(_, c)| c.iter().skip(1).map(|(k, _)| *k)).collect();
        versions.sort();
        versions.dedup();
        let mut rows: Vec<Row> = Vec::new();
        for &k in &versions {
            let mut v = out.clone();
            for (f, c) in &keep_all {
                if let Some((_, r)) = c.iter().find(|(x, _)| *x == k) {
                    v.set_field(r, *f);
                }
            }
            if !rows.iter().any(|x| x.same(&v)) && !v.same(&out) {
                rows.push(v);
            }
        }
        rows.reverse();
        rows.push(out);
        Ok(rows)
    }
}

impl Item for Group {
    fn set_label(&mut self, labelled:bool) { self.labelled = labelled; }
    fn set_line(&mut self, line:u16) { self.line = line; }
    fn entry(&self) -> crate::check::Entry<'_> { crate::check::Entry::G(self) }
    fn describe(&self) -> String {
        format!("{} rows, numbers {} {} [{}]", self.rows.len(), self.f14, self.w28,
            self.rows.iter().map(Item::describe).collect::<Vec<_>>().join(" / "))
    }
    fn same_addition(&self, other: &Self) -> bool {
        self.key == other.key && self.labelled == other.labelled && self.f14 == other.f14 && self.w28 == other.w28
            && self.rows.len() == other.rows.len() && self.rows.iter().zip(&other.rows).all(|(x,y)| x.same_addition(y))
    }
    fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }
    fn same(&self, o: &Group) -> bool {
        self.key == o.key
            && self.labelled == o.labelled
            && self.f14 == o.f14
            && self.w28 == o.w28
            && self.rows.len() == o.rows.len()
            && self.rows.iter().zip(&o.rows).all(|(a, b)| a.same(b))
    }
    fn content_hash(&self) -> u64 {
        hash(&(&self.key, self.labelled, self.f14, self.w28, self.rows.iter().map(|r| r.content_hash()).collect::<Vec<_>>()))
    }
    fn likeness(&self, o: &Group) -> usize {
        (self.key == o.key) as usize
    }
    fn text(&self) -> Option<String> {
        self.rows.iter().find_map(|r| r.text())
    }
    fn merge(base: &Group, changers: &[(usize, &Group)], cx: &mut Cx, id: &str, _keyed: bool) -> Result<Vec<Group>, String> {
        let mut out = base.clone();
        // Labels are independent of the group numbers and of edits to its children.
        if changers.iter().any(|(_, g)| g.labelled != base.labelled) {
            out.labelled = !base.labelled;
        }
        // the group's own numbers
        let head: Vec<(usize, &Group)> = changers.iter().copied().filter(|(_, g)| (g.f14, g.w28) != (base.f14, base.w28)).collect();
        if let Some((_, first)) = head.first() {
            if head.iter().any(|(_, g)| (g.f14, g.w28) != (first.f14, first.w28)) {
                let opts: Vec<usize> = head.iter().map(|(k, _)| *k).collect();
                let k = cx.decide(id, "group numbers", &opts, head.iter().map(|(_, g)| format!("{} {}", g.f14, g.w28)).collect(), false).unwrap_or(opts[0]);
                let g = head.iter().find(|(x, _)| *x == k).unwrap().1;
                (out.f14, out.w28) = (g.f14, g.w28);
            } else {
                (out.f14, out.w28) = (first.f14, first.w28);
            }
        }
        // its rows, merged as a list of their own
        let lists: Vec<(usize, &[Row])> = changers.iter().map(|(k, g)| (*k, g.rows.as_slice())).collect();
        out.rows = merge_list(&base.rows, &lists, cx, &format!("{id} "))?;
        Ok(vec![out])
    }
}

/// One mod's changes to a list.
#[derive(Debug, Default)]
struct Changes {
    /// game row -> the mod's row (changed), or None (removed)
    touched: BTreeMap<usize, Option<usize>>,
    /// after game row (None: at the start) -> the mod's added rows there, in order
    added: BTreeMap<Option<usize>, Vec<usize>>,
    moved: Option<Vec<usize>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edit {
    Same(usize, usize),
    Insert(usize),
    Delete(usize),
}

/// Most edits a list comparison follows before giving up (memory grows with the square of the edits).
const MAX_EDITS: usize = 4000;

/// Shortest edit script from `a` to `b`. Past `MAX_EDITS`, lists of the same length are compared place by place. Others are compared
/// in parts, between the rows that are in each list once. In a part that is still too much, the rows that only one side has are set
/// aside first: they are added or removed in any case, and a mod can add thousands.
fn diff(a: &[u64], b: &[u64]) -> Result<Vec<Edit>, String> {
    diff_parts(a, b, 8)
}

/// `splits`: how many more times a part may be split (a row can be there once in its part alone, and so on without end).
fn diff_parts(a: &[u64], b: &[u64], splits: usize) -> Result<Vec<Edit>, String> {
    if let Some(edits) = shortest(a, b) {
        return Ok(edits);
    }
    let edit = |i: usize, j: usize| if a[i] == b[j] { vec![Edit::Same(i, j)] } else { vec![Edit::Delete(i), Edit::Insert(j)] };
    if a.len() == b.len() {
        // a mod that changed nearly every row in place
        return Ok((0..a.len()).flat_map(|i| edit(i, i)).collect());
    }
    let once = |x: &[u64]| {
        let mut at = HashMap::new();
        for (i, &t) in x.iter().enumerate() {
            at.entry(t).and_modify(|p| *p = None).or_insert(Some(i));
        }
        at
    };
    let (oa, ob) = (once(a), once(b));
    let fixed: Vec<(usize, usize)> = a.iter().enumerate().filter_map(|(i, t)| Some((oa[t]?, (*ob.get(t)?)?)).filter(|p| p.0 == i)).collect();
    if splits > 0 && !fixed.is_empty() && fixed.is_sorted_by_key(|p| p.1) {
        let (mut out, mut x, mut y) = (Vec::new(), 0, 0);
        for (i, j) in fixed.into_iter().chain([(a.len(), b.len())]) {
            out.extend(diff_parts(&a[x..i], &b[y..j], splits - 1)?.into_iter().map(|e| match e {
                Edit::Same(p, q) => Edit::Same(x + p, y + q),
                Edit::Insert(q) => Edit::Insert(y + q),
                Edit::Delete(p) => Edit::Delete(x + p),
            }));
            if i < a.len() {
                out.push(Edit::Same(i, j));
            }
            (x, y) = (i + 1, j + 1);
        }
        return Ok(out);
    }
    let shared = |x: &[u64], y: &[u64]| -> (Vec<usize>, Vec<u64>) {
        let y: HashSet<&u64> = y.iter().collect();
        x.iter().enumerate().filter(|(_, t)| y.contains(t)).map(|(i, t)| (i, *t)).unzip()
    };
    let ((ia, sa), (ib, sb)) = (shared(a, b), shared(b, a));
    let edits = shortest(&sa, &sb).ok_or("too many of its rows are moved or repeated to tell them apart")?;
    let same = edits.into_iter().filter_map(|e| if let Edit::Same(i, j) = e { Some((ia[i], ib[j])) } else { None });
    let (mut out, mut x, mut y) = (Vec::new(), 0, 0);
    for (i, j) in same.chain([(a.len(), b.len())]) {
        out.extend((x..i).map(Edit::Delete));
        out.extend((y..j).map(Edit::Insert));
        if i < a.len() {
            out.push(Edit::Same(i, j));
        }
        (x, y) = (i + 1, j + 1);
    }
    Ok(out)
}

/// Myers 1986, common head and tail taken off first. None past `MAX_EDITS`.
fn shortest(a: &[u64], b: &[u64]) -> Option<Vec<Edit>> {
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (ma, mb) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut out: Vec<Edit> = (0..head).map(|i| Edit::Same(i, i)).collect();
    let (n, m) = (ma.len() as isize, mb.len() as isize);
    if n + m > 0 {
        let mut trace: Vec<Vec<u32>> = Vec::new();
        let get = |t: &Vec<u32>, d: isize, k: isize| -> isize { if k < -d || k > d { -1 } else { t[(k + d) as usize] as isize } };
        let mut d: isize = 0;
        'outer: loop {
            if d as usize > MAX_EDITS {
                return None;
            }
            let mut cur = vec![0u32; (2 * d + 1) as usize];
            let mut k = -d;
            let mut done = false;
            while k <= d {
                let mut x = if d == 0 {
                    0
                } else {
                    let prev = &trace[(d - 1) as usize];
                    if k == -d || (k != d && get(prev, d - 1, k - 1) < get(prev, d - 1, k + 1)) { get(prev, d - 1, k + 1) } else { get(prev, d - 1, k - 1) + 1 }
                };
                let mut y = x - k;
                while x < n && y < m && ma[x as usize] == mb[y as usize] {
                    x += 1;
                    y += 1;
                }
                cur[(k + d) as usize] = x as u32;
                if x >= n && y >= m {
                    done = true;
                }
                k += 2;
            }
            trace.push(cur);
            if done {
                break 'outer;
            }
            d += 1;
        }
        let mut edits = Vec::new();
        let (mut x, mut y) = (n, m);
        for d in (0..trace.len() as isize).rev() {
            let k = x - y;
            if d == 0 {
                while x > 0 && y > 0 {
                    x -= 1;
                    y -= 1;
                    edits.push(Edit::Same(x as usize, y as usize));
                }
                break;
            }
            let prev = &trace[(d - 1) as usize];
            let prev_k = if k == -d || (k != d && get(prev, d - 1, k - 1) < get(prev, d - 1, k + 1)) { k + 1 } else { k - 1 };
            let prev_x = get(prev, d - 1, prev_k);
            let prev_y = prev_x - prev_k;
            while x > prev_x && y > prev_y {
                x -= 1;
                y -= 1;
                edits.push(Edit::Same(x as usize, y as usize));
            }
            if x == prev_x {
                y -= 1;
                edits.push(Edit::Insert(y as usize));
            } else {
                x -= 1;
                edits.push(Edit::Delete(x as usize));
            }
        }
        edits.reverse();
        for e in edits {
            out.push(match e {
                Edit::Same(x, y) => Edit::Same(x + head, y + head),
                Edit::Insert(y) => Edit::Insert(y + head),
                Edit::Delete(x) => Edit::Delete(x + head),
            });
        }
    }
    out.extend((0..tail).map(|i| Edit::Same(a.len() - tail + i, b.len() - tail + i)));
    Some(out)
}

/// Keys that name exactly one row in both lists (rows are matched by them; '>' marks section heads, never a key).
fn unique_keys<'a, T: Item>(a: &'a [T], b: &'a [T]) -> HashSet<&'a str> {
    let count = |l: &'a [T]| {
        let mut c: HashMap<&'a str, usize> = HashMap::new();
        for r in l {
            if let Some(k) = r.key().filter(|k| *k != ">") {
                *c.entry(k).or_insert(0) += 1;
            }
        }
        c
    };
    let (ca, cb) = (count(a), count(b));
    ca.iter().filter(|(k, &n)| n == 1 && cb.get(*k) == Some(&1)).map(|(k, _)| *k).collect()
}

fn tokens<T: Item>(l: &[T], keyed: &HashSet<&str>) -> Vec<u64> {
    l.iter().map(|r| match r.key().filter(|k| keyed.contains(k)) { Some(k) => hash(&("key", k)), None => hash(&("row", r.content_hash())) }).collect()
}

/// Which added row each removed one became, both in order: the pairs that are the most alike together. `alike(a, b)` is 0 for two
/// rows that are not the same one changed.
fn pair_up(n: usize, m: usize, alike: &dyn Fn(usize, usize) -> usize) -> Result<Vec<(usize, usize)>, String> {
    // too many to try every way: only pairs that are at most this many places off, besides the rows one side has more
    const OFF: usize = 64;
    let large = n * m > 400_000;
    let (up, down) = if large { (m.saturating_sub(n) + OFF, n.saturating_sub(m) + OFF) } else { (m, n) };
    let wide = up + down + 1;
    if large && n > m && n * wide > 1 << 22 {
        // thousands removed and few added: fewer places to look at from the other side
        return Ok(pair_up(m, n, &|b, a| alike(a, b))?.into_iter().map(|(b, a)| (a, b)).collect());
    }
    if large && n * wide > 1 << 22 {
        return Err("too many rows are changed and added to tell them apart".into());
    }
    // (row a's cells: b from a - down on)
    let at = |a: usize, b: usize| a * wide + (b + down - a);
    let within = |a: usize, b: usize| b + down >= a && b <= a + up;
    // best: the most alike the rows from a and b on can be together
    let (mut l, mut best) = (vec![0u64; (n + 1) * wide], vec![0u64; (n + 1) * wide]);
    let get = |best: &[u64], a: usize, b: usize| if a <= n && b <= m && within(a, b) { best[at(a, b)] } else { 0 };
    for a in (0..n).rev() {
        for b in (a.saturating_sub(down)..m.min(a + up + 1)).rev() {
            // (as alike either way: the one in the same place, from the start or the end)
            let x = match alike(a, b) as u64 { 0 => 0, x => (x << 24) + (a == b || n - a == m - b) as u64 };
            l[at(a, b)] = x;
            let both = if x > 0 { x + get(&best, a + 1, b + 1) } else { 0 };
            best[at(a, b)] = both.max(get(&best, a + 1, b)).max(get(&best, a, b + 1));
        }
    }
    let (mut a, mut b, mut out) = (0, 0, Vec::new());
    while a < n && b < m {
        let here = get(&best, a, b);
        let x = if within(a, b) { l[at(a, b)] } else { 0 };
        if x > 0 && here == x + get(&best, a + 1, b + 1) {
            out.push((a, b));
            (a, b) = (a + 1, b + 1);
        } else if within(a + 1, b) && here == get(&best, a + 1, b) {
            a += 1;
        } else if within(a, b + 1) {
            b += 1;
        } else {
            a += 1;
        }
    }
    // as many rows as before, yet most look like the row next to theirs: the rows moved, or each has a running number the mod raised
    if large && n == m && out.iter().filter(|(a, b)| a != b).count() * 2 > n {
        return Err("nearly every row is changed, and most look like another row's, so they can't be told apart".into());
    }
    Ok(out)
}

/// The first row a mod changed, or may have, where `test` (the game's row, the mod's) says something, and whether it is only a maybe.
/// Rows are matched as the merge matches them. Beside repeated rows, or a copy the mod added, a changed row can look like an added
/// one. So a game row is also tested with every added row that has its key and is as much like it as the one it is matched with, or
/// is like no other game row more.
pub(crate) fn find_change<R>(base: &Body, m: &Body, test: &dyn Fn(&Row, &Row) -> Option<R>) -> Result<Option<(R, bool)>, String> {
    fn of<T: Item, R>(a: &[T], b: &[T], test: &dyn Fn(&T, &T) -> Result<Option<(R, bool)>, String>) -> Result<Option<(R, bool)>, String> {
        let c = changes(a, b)?;
        let mut added: HashMap<Option<&str>, Vec<usize>> = HashMap::new();
        for &y in c.added.values().flatten() {
            added.entry(b[y].key()).or_default().push(y);
        }
        // how much an added row is like the game's row that it is the most like
        let mut most: HashMap<usize, usize> = HashMap::new();
        for (&x, y) in &c.touched {
            if let Some(y) = y {
                if let Some(r) = test(&a[x], &b[*y])? {
                    return Ok(Some(r));
                }
            }
            let least = y.map_or(1, |y| a[x].likeness(&b[y]).max(1));
            for &z in added.get(&a[x].key()).into_iter().flatten() {
                // (the test first: it says nothing for most, and is quicker)
                if let Some((r, _)) = test(&a[x], &b[z])?.filter(|_| {
                    let like = a[x].likeness(&b[z]);
                    like >= least || like > 0 && like >= *most.entry(z).or_insert_with(|| a.iter().filter(|r| r.key() == b[z].key()).map(|r| r.likeness(&b[z])).max().unwrap_or(0))
                }) {
                    return Ok(Some((r, true)));
                }
            }
        }
        Ok(None)
    }
    let rows = |a: &[Row], b: &[Row]| of(a, b, &|x, y| Ok(test(x, y).map(|r| (r, false))));
    match (base, m) {
        (Body::Rows(a), Body::Rows(b)) => rows(a, b),
        (Body::Groups(a), Body::Groups(b)) => of(a, b, &|x: &Group, y: &Group| rows(&x.rows, &y.rows)),
        _ => Ok(None),
    }
}

/// Keys have identity even after a move. An unkeyed row can move only if its
/// complete content identifies it. A new key is an addition, never permission
/// to transfer another mod's edits from a deleted key.
fn changes<T: Item>(base: &[T], m: &[T]) -> Result<Changes, String> {
    let keyed = unique_keys(base, m);
    let (a, b) = (tokens(base, &keyed), tokens(m, &keyed));
    let mut matched = vec![None; m.len()];
    let mut used = vec![false; base.len()];
    let mut unique = HashMap::new();
    for (i, &t) in a.iter().enumerate() {
        unique.entry(t).and_modify(|x| *x = None).or_insert(Some(i));
    }
    let mut count = HashMap::new();
    for &t in &b {
        *count.entry(t).or_insert(0) += 1;
    }
    for (j, &t) in b.iter().enumerate() {
        if let Some(&Some(i)) = unique.get(&t).filter(|_| count[&t] == 1) {
            if !base[i].same(&m[j]) && !base[i].key().is_some_and(|k| keyed.contains(k) && m[j].key() == Some(k)) {
                return Err("two different rows look identical to the matcher".into());
            }
            matched[j] = Some(i);
            used[i] = true;
        }
    }
    if used.contains(&false) && matched.contains(&None) {
        let edits = diff(&a, &b)?;
        let (mut from, mut to) = (Vec::new(), Vec::new());

        for edit in edits.into_iter().chain([Edit::Same(base.len(), m.len())]) {
            match edit {
                Edit::Delete(i) if !used[i] => from.push(i),
                Edit::Insert(j) if matched[j].is_none() => to.push(j),
                Edit::Same(i, j) => {
                    if !from.is_empty() && !to.is_empty() {
                        let pairs = if from.len() == to.len() && from.iter().zip(&to).all(|(&i, &j)| base[i].key() == m[j].key()) {
                            (0..from.len()).map(|i| (i, i)).collect()
                        } else { pair_up(from.len(), to.len(), &|x, y| {
                            let (r, s) = (&base[from[x]], &m[to[y]]);
                            if r.key() == s.key() {
                                r.likeness(s)
                            } else {
                                0
                            }
                        })? };
                        for (x, y) in pairs {
                            matched[to[y]] = Some(from[x]);
                            used[from[x]] = true;
                        }
                    }
                    from.clear();
                    to.clear();
                    if i < base.len() && !used[i] && matched[j].is_none() {
                        if !base[i].same(&m[j]) {
                            return Err("unclear row match".into());
                        }
                        matched[j] = Some(i);
                        used[i] = true;
                    }
                }
                _ => {}
            }
        }
    }
    // An LCS can pair the intact second twin with the first original.
    // Prefer the in-place edit when the preceding donor fits that slot.
    for j in (1..m.len()).rev() {
        let Some(i) = matched[j] else { continue };
        if matched[j-1].is_none() && i+1 < base.len()
            && base[i].same(&base[i+1]) && base[i].same(&m[j])
            && base[i].key() == m[j-1].key() && base[i].likeness(&m[j-1]) > 0 {
            if used[i+1] {
                // An isolated insertion just below the twins can also have
                // been paired by position. Only dislodge a poorer match.
                if matched.get(j+1) != Some(&Some(i+1))
                    || base[i].likeness(&m[j+1]) >= base[i].likeness(&m[j-1]) { continue; }
                matched[j+1] = None;
            }
            matched[j-1] = Some(i);
            matched[j] = Some(i+1);
            used[i+1] = true;
        }
    }
    let mut c = Changes::default();
    let mut last = None;
    let order: Vec<_> = matched.iter().flatten().copied().collect();
    if !order.is_sorted() {
        c.moved = Some(order);
    }
    for (j, x) in matched.into_iter().enumerate() {
        if let Some(i) = x {
            if !base[i].same(&m[j]) {
                c.touched.insert(i, Some(j));
            }
            last = Some(i);
        } else {
            c.added.entry(last).or_default().push(j);
        }
    }
    for (i, &found) in used.iter().enumerate() {
        if !found {
            c.touched.insert(i, None);
        }
    }
    Ok(c)
}

/// Merges the mods' copies of one list (each with its mod's index; the winner first) into the game's list.
fn merge_list<T: Item>(base: &[T], mods: &[(usize, &[T])], cx: &mut Cx, scope: &str) -> Result<Vec<T>, String> {
    // Ask the independent aligner *before* emitting conflicts. A tie
    // should replace only this list, leaving sibling groups mergeable.
    fn entries<T: Item>(rows: &[T]) -> Vec<crate::check::Entry<'_>> {
        rows.iter().map(Item::entry).collect()
    }
    let original = entries(base);
    let inputs: Vec<_> = mods.iter().map(|(k, m)| (*k, entries(m))).collect();
    let same = |a: &[T], b: &[T]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.same(y));
    let changed: Vec<_> = mods.iter().copied().filter(|(_, m)| !same(m, base)).collect();
    if changed.is_empty() {
        return Ok(base.to_vec());
    }
    if crate::check::unclear(&original, &inputs) {
        let first = changed[0].1;
        if changed.iter().all(|(_, m)| same(m, first)) {
            return Ok(first.to_vec());
        }
        let id = if scope.is_empty() { "sheet" } else { scope.trim_end() };
        let mut options: Vec<_> = changed.iter().map(|(k, _)| cx.names[*k].clone()).collect();
        options.push(GAME_VALUE.into());
        let lists: Vec<_> = changed.iter().map(|(_, m)| *m).chain([base]).map(|list| {
            let lost = changed.iter().filter(|(_, m)| !same(m, list)).map(|(k, _)| cx.names[*k].clone()).collect();
            (list.len(), lost)
        }).collect();
        let values = lists.iter().map(|(n, _)| format!("{n} rows")).collect();
        let p = (cx.pick)(&cx.sheet, id, "whole list").filter(|p| options.contains(p));
        let chosen = p.clone().unwrap_or_else(|| options[0].clone());
        let list = changed.iter().find(|(k, _)| cx.names[*k] == chosen).map_or(base, |(_, m)| *m);
        cx.conflicts.push(Conflict { sheet: cx.sheet.clone(), row: id.into(), what: "whole list".into(),
            options, values, context: Context::Lists(lists), chosen, picked: p.is_some() });
        return Ok(list.to_vec());
    }
    let mut ch: Vec<Changes> = mods.iter().map(|(k, m)| changes(base, m).map_err(|e| format!("{}: {e}", cx.names[*k]))).collect::<Result<_, _>>()?;
    let mut order: Vec<_> = (0..base.len()).collect();
    let mut moved_lines = HashMap::new();
    if let Some((mi, moved)) = ch.iter().enumerate().find_map(|(i, c)| Some((i, c.moved.as_ref()?))) {
        if moved.len() != base.len() || ch.iter().any(|c| c.moved.as_ref().is_some_and(|x| x != moved) || (c.moved.is_none() && !c.added.is_empty())) {
            return Err(format!("{} moves rows and their positions can't be kept alongside the other changes. Choose which order to keep by switching off one of these mods.", cx.names[mods[mi].0]));
        }
        order.clone_from(moved);
        let added: HashSet<_> = ch[mi].added.values().flatten().copied().collect();
        for (i,(_,r)) in moved.iter().zip(mods[mi].1.iter().enumerate().filter(|(j,_)|!added.contains(j))) {
            moved_lines.insert(*i,r.entry().line());
        }
    }
    let base_keys = {
        let mut c: HashMap<&str, usize> = HashMap::new();
        for r in base {
            if let Some(k) = r.key().filter(|k| *k != ">") {
                *c.entry(k).or_insert(0) += 1;
            }
        }
        c
    };
    let has_own_key = |r: &T| r.key().is_some_and(|k| k != ">" && base_keys.get(k).map_or(true, |&n| n == 1));
    // [p,q,n] and [p,n] agree on n. When n also occurs as an
    // insertion next to q, count the second copy as deletion + insertion.
    // Then combine runs whose anchors disappeared from the final order.
    for i in 0..base.len() {
        if has_own_key(&base[i]) { continue; }
        let prior = i.checked_sub(1);
        for mi in 0..ch.len() {
            let Some(&Some(y)) = ch[mi].touched.get(&i) else { continue };
            let row = &mods[mi].1[y];
            if ch.iter().enumerate().any(|(other, c)| other != mi && !c.touched.contains_key(&i)
                && c.added.get(&Some(i)).is_some_and(|ys| ys.iter().any(|&j| row.same_addition(&mods[other].1[j])))) {
                ch[mi].touched.insert(i, None);
                ch[mi].added.entry(prior).or_default().push(y);
            }
        }
    }
    let name_of = |i: usize| -> String {
        match base[i].key().filter(|k| *k != ">" && base_keys.get(k) == Some(&1)) {
            Some(k) => format!("{scope}{k}"),
            None => match base[i].text() {
                Some(t) => format!("{scope}row {} ({t})", i + 1),
                None => format!("{scope}row {}", i + 1),
            },
        }
    };
    let mut anchor = None;
    let mut anchors = vec![None; base.len()];
    for &i in &order {
        let mut touched = ch.iter().enumerate().filter_map(|(mi, c)| Some((mods[mi].0, c.touched.get(&i)?)));
        let keep = match touched.next() {
            None => true,
            Some((first, value)) => {
                let mut keep = value.is_some();
                if let Some(pick) = (cx.pick)(&cx.sheet, &name_of(i), "whole row") {
                    if cx.names[first] != pick {
                        if let Some((_, v)) = touched.find(|(k, _)| cx.names[*k] == pick) { keep = v.is_some(); }
                    }
                }
                keep
            }
        };
        if keep { anchor = Some(i); }
        anchors[i] = anchor;
    }
    // One mod changes a row, another makes the same change and also moves the
    // row. Where the changed row stays as it is, the moved copy would be a
    // second one. Any other edit or pick there keeps both.
    let looks = cx.sheet == crate::order::looks::SHEET && scope.is_empty();
    let mut seen = HashSet::new();
    if !looks && base.iter().filter_map(|r| r.entry().data()).all(|id| seen.insert(id)) {
        for i in (0..base.len()).filter(|&i| anchors[i] == Some(i) && matches!(base[i].entry(), crate::check::Entry::R(_))) {
            let edits: Vec<&T> = ch.iter().enumerate().filter_map(|(mi, c)| (*c.touched.get(&i)?).map(|y| &mods[mi].1[y])).collect();
            let back = |what: &str| (cx.pick)(&cx.sheet, &name_of(i), what).as_deref() == Some(GAME_VALUE);
            if edits.iter().any(|e| !e.same_addition(edits[0])) || ["key", "unnamed bytes"].into_iter().chain(cx.cols.iter().map(String::as_str)).any(back) {
                continue;
            }
            for (mi, c) in ch.iter_mut().enumerate().filter(|(_, c)| c.touched.get(&i) == Some(&None)) {
                let copy = |y: usize| edits.first().is_some_and(|e| e.same_addition(&mods[mi].1[y]));
                if c.added.values().flatten().filter(|&&y| copy(y)).count() == 1 {
                    for ys in c.added.values_mut() { ys.retain(|&y| !copy(y)); }
                }
            }
        }
    }
    for c in &mut ch {
        for (after, ys) in std::mem::take(&mut c.added) {
            c.added.entry(after.and_then(|i| anchors[i])).or_default().extend(ys);
        }
        for ys in c.added.values_mut() { ys.sort_unstable(); }
    }
    // added rows: one key added by several mods is written once (or decided between them)
    let mut repeated = HashSet::new();
    let mut added_key_owner: HashMap<String, usize> = HashMap::new();
    {
        let mut by_key: BTreeMap<String, Vec<(usize, &T)>> = BTreeMap::new();
        for (mi, c) in ch.iter().enumerate() {
            for ys in c.added.values() {
                for &y in ys {
                    let r = &mods[mi].1[y];
                    // only a new key can clash: rows that share a key the game's list already uses (a group's rows carry the group's
                    // key) are all kept
                    if let Some(k) = r.key().filter(|k| scope.is_empty() && *k != ">" && !base_keys.contains_key(k)) {
                        by_key.entry(k.to_string()).or_default().push((mi, r));
                    }
                }
            }
        }
        for (k, v) in by_key {
            let mut mis: Vec<usize> = v.iter().map(|(mi, _)| *mi).collect();
            mis.dedup();
            // a key one mod adds more than once is not one row's name: keep every row
            if mis.len() < 2 || mis.len() != v.len() {
                continue;
            }
            let all_same = v.iter().all(|(_, r)| r.same_addition(v[0].1));
            if all_same && looks && v[0].1.entry().conditional() {
                repeated.insert(k);
                continue;
            }
            let owner = if all_same {
                mis[0]
            } else {
                let opts: Vec<usize> = mis.iter().map(|&mi| mods[mi].0).collect();
                let values = mis.iter().map(|&mi| v.iter().find(|(x, _)| *x == mi).map(|(_, r)| r.describe()).unwrap_or_default()).collect();
                let k_mod = cx.decide(&format!("{scope}added {k}"), "added row", &opts, values, false).unwrap_or(opts[0]);
                let rows: Vec<_> = v.iter().map(|(_,r)| if let crate::check::Entry::R(v) = r.entry() { Some(v) } else { None }).collect();
                cx.conflicts.last_mut().unwrap().context = differences(&cx.cols, None, &rows);
                mis.iter().copied().find(|&mi| mods[mi].0 == k_mod).unwrap()
            };
            added_key_owner.insert(k, owner);
        }
    }
    // A shared patch may have landed on opposite sides of a surviving
    // row. Collapse it only in lists without any precedent for repetition.
    let mut once = HashMap::new();
    if !looks && mods.len() > 1 {
        let mut seen = HashSet::new();
        if base.iter().filter_map(|r| r.entry().data()).all(|id| seen.insert(id)) {
            for (mi, c) in ch.iter().enumerate() {
                let mut own = HashSet::new();
                for &y in c.added.values().flatten() {
                    let row = &mods[mi].1[y];
                    // An explicit choice of another identical provider also
                    // chooses its placement. Do not discard that provider.
                    if row.key().is_some_and(|k| added_key_owner.contains_key(k)) { continue; }
                    if let Some(id) = row.entry().data() {
                        let winner = once.entry(id).or_insert(Some(mi));
                        if !own.insert(id) { *winner = None; }
                    }
                }
            }
        }
    }
    let mut out: Vec<T> = Vec::new();
    let emit_added = |anchor: Option<usize>, out: &mut Vec<T>, cx: &Cx| -> Result<(), String> {
        // the lowest-priority mod's run first, the winner's last (lowest), so it wins among matching rows
        let mut emitted = Vec::<(usize, &T)>::new();
        let mut copies = Vec::new();
        let gap = |r: &T| cx.boundaries.partition_point(|&line| line <= r.entry().line());
        for mi in (0..mods.len()).rev() {
            let Some(ys) = ch[mi].added.get(&anchor) else { continue };
            for &y in ys {
                let r = &mods[mi].1[y];
                if let Some(k) = r.key().filter(|k| *k != ">") {
                    if added_key_owner.get(k).is_some_and(|&o| o != mi) {
                        continue;
                    }
                }
                if r.entry().data().and_then(|id| once.get(&id)).is_some_and(|o| o.is_some_and(|owner| owner != mi)) {
                    continue;
                }
                if looks { copies.push((mi, r.entry())); }
                // added alike by another mod at this place: once, moved into the higher mod's run so that run stays whole
                if let Some(p) = emitted.iter().position(|(from, e)| *from != mi && e.same_addition(r) && gap(e) == gap(r)) {
                    emitted.remove(p);
                }
                emitted.push((mi, r));
            }
        }
        emitted.sort_by_key(|(_,r)| r.entry().line());
        if looks && emitted.len() > 1 {
            let run: Vec<_> = emitted.iter().map(|(k,r)|(*k,r.entry())).collect();
            for i in crate::order::rank::ordered(&original, anchor, &run, &copies, &cx.neighbours)? {
                out.push(emitted[i].1.clone());
            }
        } else {
            out.extend(emitted.into_iter().map(|(_,r)|r.clone()));
        }
        Ok(())
    };
    emit_added(None, &mut out, cx)?;
    for i in order {
        let begin = out.len();
        let mut changers: Vec<(usize, &T)> = Vec::new();
        let mut removers: Vec<usize> = Vec::new();
        for (mi, c) in ch.iter().enumerate() {
            match c.touched.get(&i) {
                Some(Some(y)) => changers.push((mods[mi].0, &mods[mi].1[*y])),
                Some(None) => removers.push(mods[mi].0),
                None => {}
            }
        }
        if changers.is_empty() && removers.is_empty() {
            out.push(base[i].clone());
        } else if changers.is_empty() {
            // removed by every mod that touched it
        } else {
            let keep = if removers.is_empty() {
                true
            } else {
                let mut opts: Vec<usize> = changers.iter().map(|(k, _)| *k).chain(removers.iter().copied()).collect();
                opts.sort();
                let values = opts.iter().map(|k| changers.iter().find(|(n, _)| n == k)
                    .map_or_else(|| "removes the row".into(), |(_, r)| format!("changes the row to {}", r.describe()))).collect();
                let k = cx.decide(&name_of(i), "whole row", &opts, values, false).unwrap_or(opts[0]);
                if let crate::check::Entry::R(b) = base[i].entry() {
                    let rows: Vec<_> = opts.iter().map(|k| {
                        match changers.iter().find(|(n, _)| n == k)?.1.entry() {
                            crate::check::Entry::R(r) => Some(r), _ => None
                        }
                    }).collect();
                    cx.conflicts.last_mut().unwrap().context = differences(&cx.cols, Some(b), &rows);
                }
                !removers.contains(&k)
            };
            if keep {
                let keyed = has_own_key(&base[i]);
                let v = T::merge(&base[i], &changers, cx, &name_of(i), keyed || !removers.is_empty())?;
                out.extend(v);
            }
        }
        if let Some(&line) = moved_lines.get(&i) {
            for r in &mut out[begin..] { r.set_line(line); }
        }
        emit_added(Some(i), &mut out, cx)?;
    }
    if !repeated.is_empty() {
        let mut seen = HashSet::new();
        for r in &mut out {
            if let Some(k) = r.key().filter(|k| repeated.contains(*k)) {
                let first = seen.insert(k.to_owned());
                r.set_label(first);
            }
        }
    }
    Ok(out)
}

/// Why a table can't be merged row by row, in player words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The game's own copy can't be read as sheets.
    Game(String),
    /// A mod's copy can't (the mod's name, why).
    Mod(String, String),
    /// A mod changed a sheet's columns or the list of sheets.
    Layout(String),
    /// The merge could not be finished (too many differences, a ref to a removed row, a failed check).
    Failed(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Refusal::Game(e) => write!(f, "the game's own copy is laid out in a way Fateloom does not know ({e})"),
            Refusal::Mod(m, e) => write!(f, "{m}'s copy is laid out in a way Fateloom does not know ({e})"),
            Refusal::Layout(m) => write!(f, "{m}'s table has other columns than the game's, so its rows can't be matched. It was most likely made for another game version. Get the one for yours, or switch it off so the others can be merged. If you play a newer version than it was made for, setting the RomFS from before the update on the Overview can be enough"),
            Refusal::Failed(e) => write!(f, "the merge could not be finished safely ({e})"),
        }
    }
}

/// Merges mods' copies of a table (name, table; the winner first) into the game's. Picks answer conflicts.
pub fn merge_tables(base: &Table, mods: &[(String, Table)], pick: Picks) -> Result<(Table, Vec<Conflict>), Refusal> {
    audited(base, mods, pick, &crate::order::Parts::default(), &mut |_, _| {}, &mut |_, _, _, _, _| {}).map(|(t, c, _)| (t, c))
}

/// For in-memory editors. Supply copies made independently from the same
/// game bytes, in winning order. Keep the native result if an unresolved
/// choice cannot be shown to the player. No editor or file is loaded here.
pub fn merge_table_bytes(game: &[u8], edits: &[(&str, &[u8])], pick: Picks) -> Result<(Vec<u8>, Vec<Conflict>), Refusal> {
    merge_table_bytes_in(game, edits, pick, &crate::order::Parts::default())
}

/// As above, with the siblings the game will load alongside this file.
pub fn merge_table_bytes_in(game: &[u8], edits: &[(&str, &[u8])], pick: Picks, parts: &crate::order::Parts) -> Result<(Vec<u8>, Vec<Conflict>), Refusal> {
    let base = Table::read(game).map_err(|e| Refusal::Game(e.to_string()))?;
    let mods = edits.iter().map(|&(name, bytes)| {
        let t = Table::read(bytes).map_err(|e| Refusal::Mod(name.into(), e.to_string()))?;
        Ok((name.to_owned(), t))
    }).collect::<Result<Vec<_>, Refusal>>()?;
    let (table, choices, _) = audited(&base, &mods, pick, parts, &mut |_,_|{}, &mut |_,_,_,_,_|{})?;
    Ok((table.write(), choices))
}

/// A folder merge also needs the proof and cross-table references. Collect
/// those here while the parsed copies are still available.
pub(crate) fn audited(
    base: &Table,
    mods: &[(String, Table)],
    pick: Picks,
    parts: &crate::order::Parts,
    inspect: &mut dyn FnMut(&Sheets, &[Sheets]),
    observe: &mut dyn FnMut(&Sheets, &[Sheets], &[String], &Sheets, &[crate::order::looks::Source]),
) -> Result<(Table, Vec<Conflict>, crate::check::Proof), Refusal> {
    audited_for_report(base,mods,pick,parts,inspect,observe,None)
}

// Keep the parsed inputs of a disputed file and any later files in its
// family. A trial never scans the installation, re-runs conversion, or
// writes anything. The actual combined selection still gets a full merge.
pub(crate) fn audited_for_report(
    base: &Table,
    mods: &[(String, Table)],
    pick: Picks,
    parts: &crate::order::Parts,
    inspect: &mut dyn FnMut(&Sheets, &[Sheets]),
    observe: &mut dyn FnMut(&Sheets, &[Sheets], &[String], &Sheets, &[crate::order::looks::Source]),
    report: Option<(&str, &mut Trials)>,
) -> Result<(Table, Vec<Conflict>, crate::check::Proof), Refusal> {
    let mut b = Sheets::read(base).map_err(Refusal::Game)?;
    let mut ms: Vec<Sheets> = mods.iter().map(|(n, t)| Sheets::read(t).map_err(|e| Refusal::Mod(n.clone(), e))).collect::<Result<_, _>>()?;
    let names: Vec<String> = mods.iter().map(|(n, _)| n.clone()).collect();
    parts.read_order(&mut b);
    let downstream = report.as_ref().is_some_and(|(p,trials)| trials.0.iter().any(|f| same_family(p,&f.path)));
    // A choice in an earlier sibling can move a boundary. Preserve raw
    // lines for those downstream inputs so they can be placed afresh.
    let raw = downstream.then(|| ms.clone());
    for (name,m) in names.iter().zip(&mut ms) {
        parts.read_order(m);
        parts.prepare_checked(&b,m).map_err(|e| Refusal::Mod(name.clone(),e))?;
    }
    inspect(&b, &ms);
    let selected = std::cell::RefCell::new(HashMap::new());
    let remember = |s:&str,r:&str,c:&str| {
        let value = pick(s,r,c)?;
        selected.borrow_mut().insert((s.to_owned(),r.to_owned(),c.to_owned()),value.clone());
        Some(value)
    };
    let (merged, conflicts, proof) = checked_sheets(&b, &ms, &names, &remember, parts)?;
    let back = roundtrip(&merged)?;
    observe(&b, &ms, &names, &merged, &proof.looks);
    if let Some((path,trials)) = report.filter(|_| downstream || !conflicts.is_empty()) {
        trials.0.push(Trial {
            path:path.to_owned(),base:b,mods:raw.unwrap_or(ms),names,
            parts:crate::order::Parts {file:parts.file,siblings:parts.siblings.clone()},
            selected:selected.into_inner(),downstream,
        });
    }
    Ok((back, conflicts, proof))
}

pub(crate) fn roundtrip(merged:&Sheets) -> Result<Table,Refusal> {
    let t = merged.write().map_err(Refusal::Failed)?;
    let back = Table::read(&t.write()).map_err(|e| Refusal::Failed(e.to_string()))?;
    let again = Sheets::read(&back).map_err(|e| Refusal::Failed(format!("the merged table does not read back: {e}")))?;
    if &again != merged {
        return Err(Refusal::Failed("the merged table reads back differently".into()));
    }
    Ok(back)
}

/// The merge of parsed copies (no writing).
pub fn merge_sheets(base: &Sheets, mods: &[Sheets], names: &[String], pick: Picks) -> Result<(Sheets, Vec<Conflict>), Refusal> {
    let mut copies = mods.to_vec();
    for m in &mut copies { crate::order::Parts::default().prepare(base,m); }
    checked_sheets(base, &copies, names, pick, &crate::order::Parts::default()).map(|(s, c, _)| (s, c))
}

pub(crate) fn checked_sheets(base: &Sheets, mods: &[Sheets], names: &[String], pick: Picks, parts:&crate::order::Parts) -> Result<(Sheets, Vec<Conflict>, crate::check::Proof), Refusal> {
    if mods.len() != names.len() || names.iter().collect::<HashSet<_>>().len() != names.len() || names.iter().any(|n| n == KEEP_ALL || n == GAME_VALUE) {
        return Err(Refusal::Failed("Give each mod a different name, avoiding ‘Keep both’ and ‘Game value’.".into()));
    }
    for (m, n) in mods.iter().zip(names) {
        if m.sheets.len() != base.sheets.len() || m.sheets.iter().zip(&base.sheets).any(|(a, b)| !a.same_layout(b)) {
            return Err(Refusal::Layout(n.clone()));
        }
    }
    let mut cx = Cx { names, boundaries: vec![], neighbours: vec![], sheet: String::new(), cols: Vec::new(), conflicts: Vec::new(), pick };
    let mut out = base.clone();
    for (si, s) in out.sheets.iter_mut().enumerate() {
        cx.sheet = s.name.clone();
        cx.cols = s.field_names();
        cx.boundaries = parts.boundaries(base, s);
        cx.neighbours = crate::order::rank::neighbours(parts, base, s);
        // only mods whose copy of this sheet differs take part (faster; same result)
        let touching: Vec<usize> = (0..mods.len()).filter(|&k| mods[k].sheets[si].body != base.sheets[si].body).collect();
        if touching.is_empty() {
            continue;
        }
        let r = match &base.sheets[si].body {
            Body::Rows(rows) => {
                let lists: Vec<(usize, &[Row])> = touching.iter().map(|&k| (k, if let Body::Rows(r) = &mods[k].sheets[si].body { r.as_slice() } else { unreachable!() })).collect();
                merge_list(rows, &lists, &mut cx, "").map(Body::Rows)
            }
            Body::Groups(groups) => {
                let lists: Vec<(usize, &[Group])> = touching.iter().map(|&k| (k, if let Body::Groups(g) = &mods[k].sheets[si].body { g.as_slice() } else { unreachable!() })).collect();
                merge_list(groups, &lists, &mut cx, "").map(Body::Groups)
            }
        };
        s.body = r.map_err(|e| Refusal::Failed(format!("sheet {}: {e}", s.name)))?;
    }
    let proof = crate::check::audit_in(base, mods, names, &out, pick, Some(&cx.conflicts), parts).map_err(Refusal::Failed)?;
    Ok((out, cx.conflicts, proof))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::tests::{r3, sheet, table_of};
    use crate::sheet::Val;

    fn one(rows: Vec<Row>) -> Sheets {
        Sheets { extra: [0; 16], sheets: vec![sheet("表", rows)] }
    }
    fn rows(s: &Sheets) -> Vec<Row> {
        match &s.sheets[0].body {
            Body::Rows(r) => r.clone(),
            _ => unreachable!(),
        }
    }
    fn names(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("M{i}")).collect()
    }
    fn merge(base: &Sheets, mods: &[Sheets], pick: Picks) -> (Sheets, Vec<Conflict>) {
        let ts: Vec<(String, Table)> = mods.iter().enumerate().map(|(i, m)| (format!("M{i}"), table_of(m))).collect();
        let (t, c) = merge_tables(&table_of(base), &ts, pick).unwrap();
        (Sheets::read(&t).unwrap(), c)
    }
    #[test]
    fn matching_replacements_keep_game_header_in_either_order() {
        let mut original = r3(None, "old", 1, &["old"]);
        original.f14 = 1;
        let mut new = r3(None, "new", 2, &["new"]);
        new.f14 = 0;
        let mut other = new.clone();
        other.f14 = 1;
        for (a,b) in [(&new,&other),(&other,&new)] {
            let (out, choices) = merge(&one(vec![original.clone()]), &[one(vec![a.clone()]),one(vec![b.clone()])], &none);
            assert!(choices.is_empty());
            assert_eq!(rows(&out)[0].cells,new.cells);
            assert_eq!(rows(&out)[0].f14,1);
        }
    }
    fn none(_: &str, _: &str, _: &str) -> Option<String> {
        None
    }
    fn texts(s: &Sheets) -> Vec<String> {
        rows(s).iter().map(|r| r.first_text().unwrap_or("").to_string()).collect()
    }

    fn base5() -> Sheets {
        one(vec![r3(Some("A"), "a", 1, &["x"]), r3(Some("B"), "b", 2, &[]), r3(Some("C"), "c", 3, &[]), r3(Some("D"), "d", 4, &[]), r3(Some("E"), "e", 5, &[])])
    }

    #[test]
    fn partial_moves_and_identical_copies_survive_alone() {
        let base = base5();
        let mut changed = rows(&base);
        changed.swap(0, 2);
        changed.remove(3);
        let expected = one(changed);
        for mods in [vec![expected.clone()], vec![expected.clone(), base.clone(), expected.clone()]] {
            let (out, conflicts) = merge(&base, &mods, &none);
            let mut wanted = expected.clone();
            let Body::Rows(rs) = &mut wanted.sheets[0].body else { unreachable!() };
            for (r,l) in rs.iter_mut().zip([9,9,10,14]) { r.line=l; }
            assert_eq!(out, wanted);
            assert!(conflicts.is_empty());
        }
    }

    #[test]
    fn check_rejects_missing_wrong_and_surplus_choices() {
        let base = base5();
        let mods = [12, 15].map(|v| {
            let mut a = rows(&base);
            a[0].cells[1] = crate::sheet::tests::n(v);
            one(a)
        });
        let (out, mut cs) = merge(&base, &mods, &none);
        let verify = |cs: &[Conflict]| crate::check::verify_choices(&base, &mods, &names(2), &out, &none, cs);
        assert!(verify(&cs).is_ok());
        assert!(verify(&[]).is_err());
        assert!(verify(&[cs[0].clone(), cs[0].clone()]).is_err());
        cs[0].chosen = "M1".into();
        assert!(verify(&cs).is_err());
    }

    #[test]
    fn addition_header_variants_preserve_the_winners_copy_and_repetitions() {
        let base = one(vec![]);
        let mods = [1, 0].map(|f14| {
            let mut a = r3(None, "a", 1, &[]);
            a.f14 = f14;
            one(vec![a.clone(), a])
        });
        for pair in [mods.clone(), [mods[1].clone(), mods[0].clone()]] {
            let (out, c) = merge(&base, &pair, &none);
            assert!(c.is_empty());
            assert_eq!(out, pair[0]);
            let mut bad = rows(&out);
            bad.extend(rows(&pair[1]));
            assert!(crate::check::verify(&base, &pair, &names(2), &one(bad), &none).is_err());
        }
    }

    #[test]
    fn anonymous_replacements_shifts_and_shared_additions() {
        for grouped in [false, true] {
            let make = |rs: Vec<Row>| {
                let mut out = one(rs);
                if grouped {
                    let children = rows(&out);
                    out.sheets[0].kind = 2;
                    out.sheets[0].body = Body::Groups(vec![Group {
                        key: Some("G".into()), labelled: true, f14: 1, line: 1, w28: 0, rows: children,
                    }]);
                }
                out
            };
            let p = r3(None, "p", 1, &[]);
            let q = r3(None, "q", 2, &["a"]);
            let n = r3(None, "n", 7, &["x"]);
            let base = make(vec![p.clone(), q.clone()]);
            let a = make(vec![p.clone(), q.clone(), n.clone()]);
            let b = make(vec![p.clone(), n.clone()]);
            let doubled = make(vec![p.clone(), n.clone(), n.clone()]);
            for ms in [[a.clone(), b.clone()], [b.clone(), a.clone()]] {
                let (out, c) = merge(&base, &ms, &none);
                assert!(c.is_empty());
                assert_eq!(out.sheets[0].row_count(), 2);
                assert!(crate::check::verify(&base, &ms, &names(2), &doubled, &none).is_err());
            }
            let ms = [make(vec![r3(None, "lance", 5, &[]), q.clone()]), make(vec![r3(None, "bow", 9, &[]), q.clone()])];
            for (pick, expected) in [("M0", &ms[0]), ("M1", &ms[1]), (GAME_VALUE, &base)] {
                let (out, c) = merge(&base, &ms, &|_, _, _| Some(pick.into()));
                assert_eq!(&out, expected);
                assert_eq!(c.len(), 1);
                assert_eq!(c[0].what, "whole row");
            }
            let (out, _) = merge(&base, &ms, &|_, _, _| Some(KEEP_ALL.into()));
            assert_eq!(out.sheets[0].row_count(), 3);
            assert!(crate::check::verify(&base, &ms, &names(2), &out, &none).is_err());

            let steps = |v: [u32; 3], j| make(v.into_iter().enumerate().map(|(i, x)|
                r3(None, "w", x, &[if i == j { "changed" } else { "x" }])).collect());
            let base = steps([10, 20, 30], 3);
            let ms = [steps([20, 30, 40], 3), steps([10, 20, 30], 1)];
            let (out, c) = merge(&base, &ms, &none);
            let mut wanted = ms[0].clone();
            let rs = match &mut wanted.sheets[0].body {
                Body::Rows(rs) => rs,
                Body::Groups(gs) => &mut gs[0].rows,
            };
            for (r,l) in rs.iter_mut().zip([11,12,12]) { r.line=l; }
            assert_eq!(out, wanted);
            assert_eq!(c[0].what, "whole list");
            assert_eq!(c[0].row, if grouped { "G" } else { "sheet" });
            let bad = steps([20, 30, 40], 0);
            assert!(crate::check::verify(&base, &ms, &names(2), &bad, &none).is_err());
        }
    }

    #[test]
    fn repeated_lower_value_does_not_reorder_keep_both() {
        let set = |v| one(vec![r3(None, "a", v, &[])]);
        let (out, _) = merge(&set(1), &[10, 20, 30, 20].map(set), &|_, _, _| Some(KEEP_ALL.into()));
        assert_eq!(rows(&out).iter().map(|r| r.cells[1].clone()).collect::<Vec<_>>(), [30, 20, 10].map(crate::sheet::tests::n));
    }

    #[test]
    fn unique_lists_keep_shared_additions_at_the_winners_place() {
        for (grouped, keyed) in [(false, false), (true, false), (false, true)] {
            let make = |rs: Vec<Row>| {
                let mut out = one(rs);
                if grouped {
                    let mut children = rows(&out);
                    for r in &mut children {
                        r.key = Some("G".into());
                        r.labelled = false;
                    }
                    out.sheets[0].kind = 2;
                    out.sheets[0].body = Body::Groups(vec![Group {
                        key: Some("G".into()), labelled: true, f14: 1, line: 1, w28: 0, rows: children,
                    }]);
                }
                out
            };
            let a = r3(None, "a", 1, &[]);
            let b = r3(None, "b", 2, &[]);
            let n = r3(keyed.then_some("new"), "new", 3, &[]);
            let mut alternate = n.clone();
            alternate.f14 = 1;
            let base = make(vec![a.clone(), b.clone()]);
            let ms = [make(vec![a.clone(), n, b.clone()]),
                make(vec![a, b, alternate, r3(None, "extra", 4, &[])])];
            let (out, cs) = merge(&base, &ms, &none);
            assert!(cs.is_empty());
            let rs = match &out.sheets[0].body {
                Body::Rows(rs) => rs,
                Body::Groups(gs) => &gs[0].rows,
            };
            let want = vec![1, 3, 2, 4];
            assert_eq!(rs.iter().map(|r| r.cells[1].clone()).collect::<Vec<_>>(),
                want.into_iter().map(crate::sheet::tests::n).collect::<Vec<_>>());
            assert!(crate::check::verify(&base, &ms, &names(2), &ms[0], &none).is_err());
        }
    }

    #[test]
    fn choosing_another_copy_of_a_disputed_key_keeps_its_position() {
        let a = r3(Some("A"), "original", 1, &[]);
        let n = r3(Some("N"), "same", 2, &[]);
        let base = one(vec![a.clone()]);
        let mods = [
            one(vec![n.clone(), a.clone()]),
            one(vec![a.clone(), n]),
            one(vec![a, r3(Some("N"), "other", 3, &[])]),
        ];
        let (out, choices) = merge(&base, &mods, &|_, _, _| Some("M1".into()));
        assert_eq!(choices.len(), 1);
        assert_eq!(texts(&out), ["original", "same"]);
    }

    #[test]
    fn repeated_events_keep_both_places_and_explain_why() {
        let event = |n| r3(None,"event",n,&[]);
        for (before,after,count) in [(1,2,3),(1,1,4)] {
            let base=one(vec![event(before),event(after)]);
            let mods=[one(vec![event(3),event(before),event(after)]),one(vec![event(before),event(after),event(3)])];
            let mut inputs=mods.clone();
            for m in &mut inputs { crate::order::Parts::default().prepare(&base,m); }
            let (out,_,proof)=checked_sheets(&base,&inputs,&names(2),&none,&crate::order::Parts::default()).unwrap();
            assert_eq!(rows(&out).len(),count);
            assert_eq!(proof.notes.len(),1);
            assert_eq!(proof.notes[0].contains("repeated"),before==after);
        }
    }

    #[test]
    fn the_same_row_kept_twice_is_told_with_the_true_reason() {
        let event = |v| r3(None, "e", v, &["Dialog"]);
        let other = |v| r3(None, "row", v, &[]);
        let run = |base: Vec<Row>, mods: [Vec<Row>; 2]| {
            let base = one(base);
            let mut mods = mods.map(one);
            for m in &mut mods { crate::order::Parts::default().prepare(&base, m); }
            let (out, _, proof) = checked_sheets(&base, &mods, &names(2), &none, &crate::order::Parts::default()).unwrap();
            let Body::Rows(rs) = &out.sheets[0].body else { panic!() };
            let same = rs.iter().filter(|r| r.cells == event(9).cells).count();
            (same, proof.notes)
        };
        let game = || vec![other(1), other(2), other(3), other(4)];
        // One mod puts it in place of a row, the other adds it further down.
        let (n, notes) = run(game(), [
            vec![other(1), event(9), other(3), other(4)],
            vec![other(1), other(2), other(3), other(4), event(9)],
        ]);
        assert_eq!(n, 2);
        assert!(notes.len() == 1 && notes[0].contains("in different places") && notes[0].contains("kept each place"), "{notes:?}");
        // The game's list has no repeats. It is the first mod that adds two.
        let (n, notes) = run(game(), [
            vec![other(1), event(9), other(2), other(3), event(9), other(4)],
            vec![other(1), other(2), event(9), other(3), other(4)],
        ]);
        assert_eq!(n, 3);
        assert!(notes.len() == 1 && notes[0].contains("adds it more than once"), "{notes:?}");
    }

    #[test]
    fn the_same_change_with_and_without_a_move_gives_one_row() {
        let row = |t: &str, v| r3(None, t, v, &[t, "x"]);
        let list = |names: &str, v| names.chars().map(|c| row(&c.to_string(), if c == 'b' { v } else { c as u32 })).collect::<Vec<_>>();
        let base = one(list("abcdefgh", 1));
        let (stays, moves) = (one(list("abcdefgh", 9)), one(list("acdefghbz", 9)));
        for (mods, first) in [([stays.clone(), moves.clone()], "abcdefghz"), ([moves, stays], "acdefghbz")] {
            let mut mods = mods;
            for m in &mut mods { crate::order::Parts::default().prepare(&base, m); }
            for winner in [None, Some("M0"), Some("M1")] {
                let pick = |_: &str, _: &str, what: &str| winner.filter(|_| what == "whole row").map(str::to_owned);
                let (out, choices, proof) = checked_sheets(&base, &mods, &names(2), &pick, &crate::order::Parts::default()).unwrap();
                let got = texts(&out).concat();
                assert_eq!((got.len(), choices.len(), choices[0].what.as_str()), (9, 1, "whole row"), "{got} {choices:?}");
                if winner.is_none() { assert_eq!(got, first); }
                let told = proof.notes.iter().any(|n| n.contains("also moves it"));
                assert_eq!(told, got.starts_with("ab"), "{:?}", proof.notes);
            }
        }
    }

    #[test]
    fn a_moved_row_stays_unless_the_kept_one_has_its_change() {
        let row = |t: &str, v, l: &str| r3(None, t, v, &[l]);
        let list = |names: &str, v, l: &str| one(names.chars().map(|c| if c == 'c' { row("c", v, l) } else { row(&c.to_string(), c as u32, "x") }).collect());
        let base = list("abcde", 1, "x");
        let run = |mods: [Sheets; 3]| {
            let mut mods = mods;
            for m in &mut mods { crate::order::Parts::default().prepare(&base, m); }
            let (out, _, proof) = checked_sheets(&base, &mods, &names(3), &none, &crate::order::Parts::default()).unwrap();
            (rows(&out), proof.notes)
        };
        // Another row stands in c's place, and its text wins there.
        let (out, notes) = run([list("abcde", 9, "x"), list("abyde", 9, "x"), list("abdezc", 9, "x")]);
        assert!(out.iter().any(|r| r.cells == row("c", 9, "x").cells), "{notes:?}");
        // The kept row gets another number, so the moved one isn't a copy of it.
        let (out, _) = run([list("abcde", 7, "x"), list("abcde", 9, "x"), list("abdezc", 9, "x")]);
        assert!(out.iter().any(|r| r.cells == row("c", 9, "x").cells));
        // Even where the kept row would only get more, both stay.
        let (out, _) = run([list("abcde", 1, "other"), list("abcde", 9, "x"), list("abdezc", 9, "x")]);
        assert!(out.iter().any(|r| r.cells == row("c", 9, "x").cells));
        // Two mods with the same change, a third that also moves the row.
        let (out, notes) = run([list("abcde", 9, "x"), list("abcde", 9, "x"), list("abdezc", 9, "x")]);
        assert_eq!(out.iter().filter(|r| r.cells == row("c", 9, "x").cells).count(), 1);
        assert!(notes.iter().any(|n| n.starts_with("M2 and M0 change an entry")), "{notes:?}");
    }

    #[test]
    fn new_group_child_headers_are_not_a_conflict() {
        let mut base = one(vec![]);
        base.sheets[0].kind = 2;
        base.sheets[0].body = Body::Groups(vec![]);
        let mods = [1, 0].map(|f14| {
            let mut child = r3(Some("G"), "new", 1, &[]);
            child.labelled = false;
            child.gaps = vec![0; 4];
            child.f14 = f14;
            child.line = 9 + f14;
            let mut copy = base.clone();
            copy.sheets[0].body = Body::Groups(vec![Group {
                key: Some("G".into()), labelled: true, f14: 0, line: 1, w28: 0, rows: vec![child],
            }]);
            copy
        });
        let (out, cs) = merge(&base, &mods, &none);
        assert_eq!(out, mods[0]);
        assert!(cs.is_empty());
    }

    #[test]
    fn shifting_after_insertions_is_never_a_series_of_row_edits() {
        let mut base = one(vec![r3(None, "class", 1, &[]), r3(None, "character", 2, &[]), r3(None, "status", 3, &[])]);
        let Body::Rows(rs) = &mut base.sheets[0].body else { panic!() };
        for (i, r) in rs.iter_mut().enumerate() { r.line = 900 + i as u16; }
        let mods = ["first", "second"].map(|text| {
            let mut t = base.clone();
            let Body::Rows(rs) = &mut t.sheets[0].body else { panic!() };
            let mut inserted = rs[0].clone();
            inserted.cells[0] = crate::sheet::tests::s(text);
            rs.insert(1, inserted);
            for (i, r) in rs.iter_mut().enumerate() {
                r.line = (900 + i as u16) * if text == "first" { 1 } else { 2 };
            }
            t
        });
        let (out, cs) = merge(&base, &mods, &none);
        assert!(cs.is_empty());
        assert_eq!(texts(&out), ["class", "second", "first", "character", "status"]);
        let proof = crate::check::verify_choices(&base, &mods, &names(2), &out, &none, &cs).unwrap();
        assert_eq!(proof.len(), 2);
        assert!(proof.iter().all(|c| c.what == "added row"));
        assert_eq!(rows(&out).iter().map(|r| r.line).collect::<Vec<_>>(), [900,900,900,901,902]);
    }

    #[test]
    fn insertions_among_many_repeated_rows_stay_in_their_section() {
        let base = one(vec![r3(None, "condition", 1, &[]); 2_100]);
        let mods = ["first", "second"].map(|name| {
            let mut entries = rows(&base);
            entries.insert(900, r3(None, name, 2, &[]));
            for (i, r) in entries.iter_mut().enumerate() { r.line = i as u16 + 1; }
            one(entries)
        });
        let (out, choices) = merge(&base, &mods, &none);
        assert!(choices.is_empty());
        assert_eq!(rows(&out).len(), 2_102);
        assert_eq!(texts(&out)[899..903], ["condition", "second", "first", "condition"]);
        assert_eq!(crate::check::verify(&base, &mods, &names(2), &out, &none).unwrap().len(), 2);
    }

    #[test]
    fn in_memory_edits_get_the_same_verified_choices() {
        let base = base5();
        let make = |v| {
            let mut rs = rows(&base);
            rs[0].cells[1] = crate::sheet::tests::n(v);
            table_of(&one(rs)).write()
        };
        let (a, b) = (make(7), make(9));
        let edits = [("first", a.as_slice()), ("second", b.as_slice())];
        let (result, choices) = merge_table_bytes(&table_of(&base).write(), &edits, &|_,_,_| Some("second".into())).unwrap();
        assert_eq!(result, b);
        assert_eq!(choices[0].chosen, "second");
        assert!(matches!(merge_table_bytes(&a, &[("broken", b"?")], &none), Err(Refusal::Mod(n, _)) if n == "broken"));
    }

    #[test]
    fn many_mods_on_one_table() {
        let base = base5();
        // M0 changes A's number, M1 changes A's list, M2 removes D, M3 adds F after B, M4 changes E's text
        let mut m = vec![base.clone(), base.clone(), base.clone(), base.clone(), base.clone()];
        let mut r = rows(&base);
        r[0].cells[1] = Val::Bytes(9u32.to_le_bytes().to_vec());
        m[0] = one(r);
        let mut r = rows(&base);
        r[0].cells[2] = crate::sheet::tests::list(vec![crate::sheet::tests::s("x"), crate::sheet::tests::s("z")]);
        m[1] = one(r);
        let mut r = rows(&base);
        r.remove(3);
        m[2] = one(r);
        let mut r = rows(&base);
        r.insert(2, r3(Some("F"), "f", 6, &["x"]));
        m[3] = one(r);
        let mut r = rows(&base);
        r[4].cells[0] = crate::sheet::tests::s("ee");
        m[4] = one(r);
        let (out, c) = merge(&base, &m, &none);
        assert!(c.is_empty(), "{c:?}");
        let o = rows(&out);
        assert_eq!(texts(&out), ["a", "b", "f", "c", "ee"]);
        assert_eq!(o[0].cells[1], Val::Bytes(9u32.to_le_bytes().to_vec()));
        assert_eq!(o[0].cells[2], crate::sheet::tests::list(vec![crate::sheet::tests::s("x"), crate::sheet::tests::s("z")]));
    }

    #[test]
    fn same_column_three_ways_is_one_conflict_with_every_mod() {
        let base = base5();
        let mk = |v: u32| {
            let mut r = rows(&base);
            r[1].cells[1] = Val::Bytes(v.to_le_bytes().to_vec());
            one(r)
        };
        let m = vec![mk(10), mk(20), mk(30)];
        let (out, c) = merge(&base, &m, &none);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].options, ["M0", "M1", "M2", GAME_VALUE]);
        assert_eq!(c[0].row, "B");
        assert_eq!(c[0].what, "値");
        assert_eq!(rows(&out)[1].cells[1], Val::Bytes(10u32.to_le_bytes().to_vec()));
        // the player picks the third mod
        let (out, c) = merge(&base, &m, &|_, row, what| (row == "B" && what == "値").then(|| "M2".to_string()));
        assert!(c[0].picked);
        assert_eq!(rows(&out)[1].cells[1], Val::Bytes(30u32.to_le_bytes().to_vec()));
    }

    #[test]
    fn same_change_by_two_mods_is_no_conflict() {
        let base = base5();
        let mut r = rows(&base);
        r[2].cells[1] = Val::Bytes(7u32.to_le_bytes().to_vec());
        r.push(r3(Some("G"), "g", 1, &[]));
        let m = vec![one(r.clone()), one(r)];
        let (out, c) = merge(&base, &m, &none);
        assert!(c.is_empty());
        assert_eq!(texts(&out), ["a", "b", "c", "d", "e", "g"]);
    }

    #[test]
    fn removed_and_changed_is_a_conflict() {
        let base = base5();
        let mut r = rows(&base);
        r.remove(1);
        let mut r2 = rows(&base);
        r2[1].cells[1] = Val::Bytes(8u32.to_le_bytes().to_vec());
        // the remover wins by default
        let (out, c) = merge(&base, &[one(r.clone()), one(r2.clone())], &none);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].what, "whole row");
        assert_eq!(texts(&out), ["a", "c", "d", "e"]);
        let (out, _) = merge(&base, &[one(r), one(r2)], &|_, _, _| Some("M1".into()));
        assert_eq!(texts(&out), ["a", "b", "c", "d", "e"]);
    }

    #[test]
    fn unkeyed_rows_keep_both_and_added_runs_stay_whole() {
        // AssetTable-like: rows without keys, matched by content
        let base = one(vec![r3(None, "JID_A", 1, &["c1"]), r3(None, "JID_A", 2, &["c2"]), r3(None, "JID_B", 3, &["c3"])]);
        let mut a = rows(&base);
        a[1].cells[1] = Val::Bytes(20u32.to_le_bytes().to_vec());
        a.insert(2, r3(None, "JID_A", 4, &["a-new1"]));
        a.insert(3, r3(None, "JID_A", 5, &["a-new2"]));
        let mut b = rows(&base);
        b[1].cells[1] = Val::Bytes(30u32.to_le_bytes().to_vec());
        b.insert(2, r3(None, "JID_A", 6, &["b-new"]));
        let ms = [one(a), one(b)];
        let (out, c) = merge(&base, &ms, &none);
        assert_eq!(c.len(), 1);
        assert!(c[0].options.contains(&KEEP_ALL.to_string()));
        assert_eq!(c[0].row, "row 2 (JID_A)");
        let nums: Vec<u32> = rows(&out).iter().map(|r| if let Val::Bytes(b) = &r.cells[1] { u32::from_le_bytes(b[..4].try_into().unwrap()) } else { 0 }).collect();
        // the winner's (M0) run lowest, after M1's; each run whole
        assert_eq!(nums, [1, 20, 6, 4, 5, 3]);
        let (out, _) = merge(&base, &ms, &|_, _, _| Some(KEEP_ALL.into()));
        let nums: Vec<u32> = rows(&out).iter().map(|r| if let Val::Bytes(b) = &r.cells[1] { u32::from_le_bytes(b[..4].try_into().unwrap()) } else { 0 }).collect();
        assert_eq!(nums, [1, 30, 20, 6, 4, 5, 3]);
    }

    #[test]
    fn one_key_added_two_ways() {
        let base = base5();
        let mut a = rows(&base);
        a.push(r3(Some("NEW"), "n1", 1, &[]));
        let mut b = rows(&base);
        b.insert(0, r3(Some("NEW"), "n2", 2, &[]));
        let (out, c) = merge(&base, &[one(a.clone()), one(b.clone())], &none);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].what, "added row");
        assert_eq!(texts(&out), ["a", "b", "c", "d", "e", "n1"]);
        let (out, _) = merge(&base, &[one(a), one(b)], &|_, _, _| Some("M1".into()));
        assert_eq!(texts(&out), ["n2", "a", "b", "c", "d", "e"]);
    }

    #[test]
    fn groups_merge_by_key_and_rows_inside() {
        use crate::sheet::Group;
        let g = |k: &str, rs: Vec<Row>, line| Group { key: Some(k.into()), labelled: true, f14: 0, line, w28: 0, rows: rs };
        let mut s = sheet("組", Vec::new());
        s.kind = 2;
        let gr = |k: &str, t: &str, v| {
            let mut r = r3(Some(k), t, v, &[]);
            r.labelled = false;
            r.gaps = vec![0; 4];
            r
        };
        s.body = Body::Groups(vec![g("G1", vec![gr("G1", "p", 1), gr("G1", "q", 2)], 1), g("G2", vec![gr("G2", "r", 3)], 5)]);
        let base = Sheets { extra: [0; 16], sheets: vec![s.clone()] };
        let mut a = s.clone();
        let mut b = s.clone();
        if let Body::Groups(gs) = &mut a.body {
            gs[0].rows.push(gr("G1", "a-add", 9));
        }
        if let Body::Groups(gs) = &mut b.body {
            gs[0].rows[0].cells[1] = Val::Bytes(5u32.to_le_bytes().to_vec());
            gs.push(g("G3", vec![gr("G3", "new", 1)], 9));
        }
        let ms = [Sheets { extra: [0; 16], sheets: vec![a] }, Sheets { extra: [0; 16], sheets: vec![b] }];
        let ts: Vec<(String, Table)> = ms.iter().enumerate().map(|(i, m)| (format!("M{i}"), table_of(m))).collect();
        let (t, c) = merge_tables(&table_of(&base), &ts, &none).unwrap();
        assert!(c.is_empty());
        let out = Sheets::read(&t).unwrap();
        let Body::Groups(gs) = &out.sheets[0].body else { panic!() };
        assert_eq!(gs.len(), 3);
        assert_eq!(gs[0].rows.len(), 3);
        assert_eq!(gs[0].rows[0].cells[1], Val::Bytes(5u32.to_le_bytes().to_vec()));
        assert_eq!(gs[2].key.as_deref(), Some("G3"));
    }

    #[test]
    fn two_mods_adding_rows_to_one_group_keep_both() {
        use crate::sheet::Group;
        let mut s = sheet("組", Vec::new());
        s.kind = 2;
        let gr = |t: &str, v| {
            let mut r = r3(Some("G1"), t, v, &[]);
            r.labelled = false;
            r.gaps = vec![0; 4];
            r
        };
        s.body = Body::Groups(vec![Group { key: Some("G1".into()), labelled: true, f14: 0, line: 1, w28: 0, rows: vec![gr("p", 1), gr("q", 2)] }]);
        let base = Sheets { extra: [0; 16], sheets: vec![s.clone()] };
        let (mut a, mut b) = (s.clone(), s.clone());
        if let Body::Groups(gs) = &mut a.body {
            gs[0].rows.push(gr("a-add", 9));
        }
        if let Body::Groups(gs) = &mut b.body {
            gs[0].rows.push(gr("b-add", 8));
        }
        let ms = [Sheets { extra: [0; 16], sheets: vec![a] }, Sheets { extra: [0; 16], sheets: vec![b] }];
        let ts: Vec<(String, Table)> = ms.iter().enumerate().map(|(i, m)| (format!("M{i}"), table_of(m))).collect();
        let (t, c) = merge_tables(&table_of(&base), &ts, &none).unwrap();
        assert!(c.is_empty(), "{c:?}");
        let out = Sheets::read(&t).unwrap();
        let Body::Groups(gs) = &out.sheets[0].body else { panic!() };
        let t: Vec<&str> = gs[0].rows.iter().map(|r| r.first_text().unwrap()).collect();
        assert_eq!(t, ["p", "q", "b-add", "a-add"]);
    }

    #[test]
    fn children_added_to_an_empty_group_share_its_key() {
        let mut sheet = sheet("test", vec![]);
        sheet.kind = 2;
        sheet.body = Body::Groups(vec![Group { key: Some("G".into()), labelled: true, f14: 0, line: 1, w28: 0, rows: vec![] }]);
        let base = Sheets { extra: [0; 16], sheets: vec![sheet] };
        let mods = ["one", "two"].map(|n| {
            let mut copy = base.clone();
            let Body::Groups(groups) = &mut copy.sheets[0].body else { panic!() };
            let mut child = r3(Some("G"), n, 1, &[]);
            child.labelled = false;
            child.gaps = vec![0; 4];
            groups[0].rows.push(child);
            copy
        });
        let (out, c) = merge(&base, &mods, &none);
        assert!(c.is_empty());
        assert_eq!(out.sheets[0].row_count(), 2);
    }

    #[test]
    fn a_replaced_unkeyed_row_does_not_take_another_mods_edit() {
        let base = one(vec![r3(None, "a", 1, &["x"]), r3(None, "b", 2, &["y"]), r3(None, "c", 3, &["z"])]);
        let mut m0 = base.clone();
        if let Body::Rows(r) = &mut m0.sheets[0].body {
            r[1] = r3(None, "new", 7, &["w"]);
        }
        let mut m1 = base.clone();
        if let Body::Rows(r) = &mut m1.sheets[0].body {
            r[1].cells[1] = Val::Bytes(50u32.to_le_bytes().to_vec());
        }
        let (out, c) = merge(&base, &[m0, m1], &none);
        // M0 removed b (and added new), M1 changed b: a conflict, not M1's 50 on M0's new row
        assert!(c.iter().any(|c| c.what == "whole row"), "{c:?}");
        assert!(rows(&out).iter().all(|r| !(r.first_text() == Some("new") && r.cells[1] == Val::Bytes(50u32.to_le_bytes().to_vec()))));
    }

    #[test]
    fn keep_both_writes_only_the_versions_in_the_conflict() {
        let base = one(vec![r3(None, "a", 1, &["x"]), r3(None, "b", 2, &[])]);
        let set = |v: u32| {
            let mut m = base.clone();
            if let Body::Rows(r) = &mut m.sheets[0].body {
                r[0].cells[1] = Val::Bytes(v.to_le_bytes().to_vec());
            }
            m
        };
        let mut m2 = base.clone();
        if let Body::Rows(r) = &mut m2.sheets[0].body {
            r[0].cells[2] = crate::sheet::tests::list(vec![crate::sheet::tests::s("zz")]);
        }
        let (out, _) = merge(&base, &[set(20), set(30), m2], &|_, _, _| Some(KEEP_ALL.into()));
        let r = rows(&out);
        assert_eq!(r.len(), 3, "{r:?}");
        // M1's version above, the merged (winner's) lowest, both with M2's list
        assert_eq!(r[0].cells[1], Val::Bytes(30u32.to_le_bytes().to_vec()));
        assert_eq!(r[1].cells[1], Val::Bytes(20u32.to_le_bytes().to_vec()));
        assert_eq!(r[0].cells[2], r[1].cells[2]);
        assert_eq!(r[0].cells[2], crate::sheet::tests::list(vec![crate::sheet::tests::s("zz")]));
    }

    #[test]
    fn a_changed_layout_is_refused() {
        let base = base5();
        let mut m = base.clone();
        m.sheets[0].cols[1].name = Some("other".into());
        let r = merge_tables(&table_of(&base), &[("M0".into(), table_of(&m)), ("M1".into(), table_of(&base))], &none);
        assert!(matches!(r, Err(Refusal::Layout(_))));
    }

    #[test]
    fn changed_rows_pair_with_the_most_alike() {
        // the first is a little like the second's new version: the best pairs together win over the first one found
        let l = [[0, 5, 0], [0, 9, 0], [0, 0, 7]];
        assert_eq!(pair_up(3, 3, &|a, b| l[a][b]).unwrap(), [(1, 1), (2, 2)]);
        // in order, and never one row twice
        assert_eq!(pair_up(2, 2, &|_, _| 1).unwrap(), [(0, 0), (1, 1)]);
        assert_eq!(pair_up(2, 2, &|a, b| if a != b { 4 } else { 0 }).unwrap().len(), 1);
        // too many to try every way
        assert_eq!(pair_up(700, 700, &|a, _| (a != 3) as usize).unwrap().len(), 699);
        assert_eq!(pair_up(700, 701, &|a, b| (b == a + 1) as usize).unwrap()[..2], [(0, 1), (1, 2)]);
        // one row more at 100, one less at 160: only the rows between are off by one
        let now = |a: usize| if a < 100 || a > 160 { a } else { a + 1 };
        let p = pair_up(700, 700, &|a, b| if a != 160 && now(a) == b { 9 } else { 5 }).unwrap();
        assert!(p.contains(&(99, 99)) && p.contains(&(130, 131)) && p.contains(&(161, 161)));
        let p = pair_up(700, 701, &|a, b| if a + (a >= 100) as usize == b { 9 } else { 5 }).unwrap();
        assert!(p.len() == 700 && p.contains(&(99, 99)) && p.contains(&(130, 131)));
        let p = pair_up(701, 700, &|a, b| if b + (b >= 100) as usize == a { 9 } else { 5 }).unwrap();
        assert!(p.len() == 700 && p.contains(&(99, 99)) && p.contains(&(131, 130)));
        // most look like the next one
        assert!(pair_up(700, 700, &|a, b| if a + 1 == b { 9 } else { 5 }).is_err());
        assert!(pair_up(40, 100_000, &|_, _| 0).unwrap().is_empty());
        assert!(pair_up(4000, 10_000, &|_, _| 0).is_err());
        assert!(pair_up(0, 5, &|_, _| 1).unwrap().is_empty());
        // most rows removed, some of the others changed
        let p = pair_up(2100, 200, &|a, b| if a == 10 * b + 3 { 9 } else { 0 }).unwrap();
        assert!(p.len() == 200 && p.iter().all(|&(a, b)| a == 10 * b + 3));
    }

    #[test]
    fn a_change_is_seen_beside_an_added_copy_that_is_more_alike() {
        use crate::sheet::tests::n;
        let game: Vec<Row> = (0..20).map(|i| crate::sheet::tests::row(None, (0..12).map(|k| n(i * 100 + k)).collect())).collect();
        let first = |a: &Row, b: &Row| (a.cells[0] != b.cells[0]).then_some(());
        let seen = |m: Vec<Row>| find_change(&Body::Rows(game.clone()), &Body::Rows(m), &first).unwrap();
        for below in [0, 1] {
            // two columns of the row changed, one of its copy
            let mut m = game.clone();
            (m[9].cells[0], m[9].cells[5]) = (n(5000), n(5001));
            let mut copy = game[9].clone();
            copy.cells[3] = n(5002);
            m.insert(9 + below, copy);
            assert!(seen(m).is_some(), "{below}");
        }
        // (thousands of pairs to look at, and nothing to see)
        let long: Vec<Row> = (0..1000).map(|i| crate::sheet::tests::row(None, [vec![n(i)], vec![n(0); 11]].concat())).collect();
        let mut m = long.clone();
        m[..500].iter_mut().for_each(|r| r.cells[5] = n(1));
        m.extend((0..1000).map(|i| {
            let mut r = long[995 + i % 5].clone();
            (r.cells[6], r.cells[7]) = (n(i as u32 + 1), n(1));
            r
        }));
        let t = std::time::Instant::now();
        assert!(find_change(&Body::Rows(long), &Body::Rows(m), &first).unwrap().is_none());
        assert!(t.elapsed().as_secs() < 10);
        // another column changed, and a row added that is like none of the game's: nothing to see
        let mut m = game.clone();
        m[9].cells[5] = n(5001);
        m.push(crate::sheet::tests::row(None, (0..12).map(|k| n(9000 + k)).collect()));
        assert!(seen(m).is_none());
    }

    #[test]
    fn diff_gives_up_on_huge_differences() {
        let a: Vec<u64> = (0..20000).collect();
        // all of them in another order
        let b: Vec<u64> = (0..20000).rev().chain([5]).collect();
        assert!(diff(&a, &b).is_err());
        // thousands added: the game's rows are still found, with a changed, a removed and two repeated ones between
        let mut a: Vec<u64> = (0..2000).collect();
        (a[700], a[1500]) = (5, 5);
        let mut b: Vec<u64> = a.iter().flat_map(|&x| [x, 10_000 + 3 * x, 10_001 + 3 * x, 10_002 + 3 * x]).collect();
        b[4 * 300] = 50_000;
        b.remove(4 * 900);
        assert!(shortest(&a, &b).is_none());
        let e = diff(&a, &b).unwrap();
        let (mut x, mut y, mut same) = (0, 0, 0);
        for e in &e {
            match *e {
                Edit::Same(i, j) => {
                    assert!((i, j) == (x, y) && a[i] == b[j]);
                    (x, y, same) = (x + 1, y + 1, same + 1);
                }
                Edit::Delete(i) => { assert!(i == x && (i == 300 || i == 900)); x += 1 }
                Edit::Insert(j) => { assert_eq!(j, y); y += 1 }
            }
        }
        assert_eq!((x, y, same), (a.len(), b.len(), 1998));
        // a changed row and one beside it, between two that are alike: the one left is the second, above thousands of added rows or below
        let a: Vec<u64> = (0..50).chain([5000, 5001, 5000]).chain(50..99).collect();
        for n in [100, 6000] {
            let b: Vec<u64> = (10_000..10_000 + n).chain(0..50).chain([5002, 5003, 5000]).chain(50..99).collect();
            assert!(diff(&a, &b).unwrap().contains(&Edit::Same(52, n as usize + 52)), "{n}");
        }
        // in each part another row is there once, hundreds of times over
        // (split without end this takes over 15 seconds, and a longer list ends the program)
        let a: Vec<u64> = (1..400).flat_map(|i| [i, i - 1]).chain([399, 99_999]).collect();
        let b: Vec<u64> = a[..a.len() - 1].iter().copied().chain(10_000..14_500).collect();
        let t = std::time::Instant::now();
        assert_eq!(diff(&a, &b).unwrap().iter().filter(|e| matches!(e, Edit::Same(i, j) if i == j)).count(), 799);
        assert!(t.elapsed().as_secs() < 10);
        let a: Vec<u64> = (0..20000).collect();
        let b: Vec<u64> = (20000..40001).collect();
        assert_eq!(diff(&a, &b).unwrap().len(), 40001);
        // as many rows on both sides: place by place
        let mut b: Vec<u64> = (20000..40000).collect();
        b[5] = 5;
        let e = diff(&a, &b).unwrap();
        assert_eq!(e.iter().filter(|e| matches!(e, Edit::Same(5, 5))).count(), 1);
        assert_eq!(e.len(), 2 * 19999 + 1);
        let _ = names(1);
    }
}
