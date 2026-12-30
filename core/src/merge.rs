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
    pub chosen: String,
    /// Chosen by a pick (the player's), not by the load order.
    pub picked: bool,
}

/// The player's choice for a conflict: (sheet, row, what) -> an option.
pub type Picks<'a> = &'a dyn Fn(&str, &str, &str) -> Option<String>;

struct Cx<'a> {
    names: &'a [String],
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
        self.conflicts.push(Conflict { sheet: self.sheet.clone(), row: row.into(), what: what.into(), options: names, values, chosen: chosen.clone(), picked: p.is_some() });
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
    fn same(&self, o: &Self) -> bool;
    fn content_hash(&self) -> u64;
    /// How alike two rows matched by content are; 0: too little to be the same row changed.
    fn likeness(&self, o: &Self) -> usize;
    /// For naming a row without a key.
    fn text(&self) -> Option<String>;
    /// Whether `out` holds every change `m` made to `base` (for groups: the group's own numbers; its rows are checked by their
    /// own list's merge).
    fn holds(out: &Self, base: &Self, m: &Self) -> bool;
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
    fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }
    fn same(&self, o: &Row) -> bool {
        Row::same(self, o)
    }
    fn content_hash(&self) -> u64 {
        hash(&(&self.key, self.f12, self.f14, &self.cells, &self.gaps))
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
    fn holds(out: &Row, base: &Row, m: &Row) -> bool {
        (0..base.fields()).all(|f| m.field_eq(base, f) || m.field_eq(out, f))
    }
    fn merge(base: &Row, changers: &[(usize, &Row)], cx: &mut Cx, id: &str, keyed: bool) -> Result<Vec<Row>, String> {
        let mut out = base.clone();
        // a row's own key, label and line follow the winning changer
        out.line = changers[0].1.line;
        // fields decided "keep both", with the mods (and their rows) that set them in different ways
        let mut keep_all: Vec<(usize, Vec<(usize, &Row)>)> = Vec::new();
        for f in 0..base.fields() {
            let changed: Vec<(usize, &Row)> = changers.iter().copied().filter(|(_, r)| !r.field_eq(base, f)).collect();
            if changed.is_empty() {
                continue;
            }
            let distinct = changed.iter().skip(1).any(|(_, r)| !r.field_eq(changed[0].1, f));
            if !distinct {
                out.set_field(changed[0].1, f);
                continue;
            }
            let what = match f {
                0 => "key".to_string(),
                1 => "row numbers".to_string(),
                2 => "unnamed bytes".to_string(),
                _ => cx.cols.get(f - 3).cloned().unwrap_or_else(|| format!("column {}", f - 2)),
            };
            let values = changed
                .iter()
                .map(|(_, r)| match f {
                    0 => r.key.clone().unwrap_or_default(),
                    1 | 2 => String::new(),
                    _ => show(&r.cells[f - 3]),
                })
                .collect();
            let opts: Vec<usize> = changed.iter().map(|(k, _)| *k).collect();
            match cx.decide(id, &what, &opts, values, !keyed) {
                Some(k) => out.set_field(changed.iter().find(|(x, _)| *x == k).unwrap().1, f),
                None => {
                    out.set_field(changed[0].1, f);
                    keep_all.push((f, changed));
                }
            }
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
        for &k in versions.iter().rev() {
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
        rows.push(out);
        Ok(rows)
    }
}

impl Item for Group {
    fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }
    fn same(&self, o: &Group) -> bool {
        self.key == o.key && self.f14 == o.f14 && self.w28 == o.w28 && self.rows.len() == o.rows.len() && self.rows.iter().zip(&o.rows).all(|(a, b)| a.same(b))
    }
    fn content_hash(&self) -> u64 {
        hash(&(&self.key, self.f14, self.w28, self.rows.iter().map(|r| r.content_hash()).collect::<Vec<_>>()))
    }
    fn likeness(&self, o: &Group) -> usize {
        (self.key == o.key) as usize
    }
    fn text(&self) -> Option<String> {
        self.rows.iter().find_map(|r| r.text())
    }
    fn holds(out: &Group, base: &Group, m: &Group) -> bool {
        ((m.f14, m.w28) == (base.f14, base.w28) || (m.f14, m.w28) == (out.f14, out.w28)) && out.key == m.key
    }
    fn merge(base: &Group, changers: &[(usize, &Group)], cx: &mut Cx, id: &str, _keyed: bool) -> Result<Vec<Group>, String> {
        let mut out = base.clone();
        out.line = changers[0].1.line;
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edit {
    Same(usize, usize),
    Insert(usize),
    Delete(usize),
}

/// Most edits a list comparison follows before giving up (memory grows with the square of the edits).
const MAX_EDITS: usize = 4000;

/// Shortest edit script from `a` to `b` (Myers 1986), common head and tail taken off first.
fn diff(a: &[u64], b: &[u64]) -> Result<Vec<Edit>, String> {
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
                // as many rows on both sides: a mod that changed nearly every row in place
                if n == m {
                    for i in 0..n as usize {
                        if ma[i] == mb[i] {
                            out.push(Edit::Same(head + i, head + i));
                        } else {
                            out.extend([Edit::Delete(head + i), Edit::Insert(head + i)]);
                        }
                    }
                    out.extend((0..tail).map(|i| Edit::Same(a.len() - tail + i, b.len() - tail + i)));
                    return Ok(out);
                }
                return Err(format!("more than {MAX_EDITS} rows differ"));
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
    Ok(out)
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

/// The rows a mod changed: the game's and the mod's, matched as the merge matches them.
pub(crate) fn changed_rows<'a>(base: &'a Body, m: &'a Body) -> Result<Vec<(&'a Row, &'a Row)>, String> {
    fn of<T: Item>(a: &[T], b: &[T]) -> Result<Vec<(usize, usize)>, String> {
        Ok(changes(a, b)?.touched.iter().filter_map(|(&x, y)| Some((x, (*y)?))).collect())
    }
    Ok(match (base, m) {
        (Body::Rows(a), Body::Rows(b)) => of(a, b)?.into_iter().map(|(x, y)| (&a[x], &b[y])).collect(),
        (Body::Groups(a), Body::Groups(b)) => {
            let mut out = Vec::new();
            for (x, y) in of(a, b)? {
                out.extend(of(&a[x].rows, &b[y].rows)?.into_iter().map(|(i, j)| (&a[x].rows[i], &b[y].rows[j])));
            }
            out
        }
        _ => Vec::new(),
    })
}

/// One mod's changes to the game's list.
fn changes<T: Item>(base: &[T], m: &[T]) -> Result<Changes, String> {
    let keyed = unique_keys(base, m);
    let edits = diff(&tokens(base, &keyed), &tokens(m, &keyed))?;
    let mut c = Changes::default();
    let mut last: Option<usize> = None;
    let mut i = 0;
    while i < edits.len() {
        if let Edit::Same(x, y) = edits[i] {
            if !base[x].same(&m[y]) {
                c.touched.insert(x, Some(y));
            }
            last = Some(x);
            i += 1;
            continue;
        }
        // a block of removed and added rows: an added row close to a removed one (in order, not keyed) is that row changed
        let start = i;
        while i < edits.len() && !matches!(edits[i], Edit::Same(..)) {
            i += 1;
        }
        let block = &edits[start..i];
        let dels: Vec<usize> = block.iter().filter_map(|e| if let Edit::Delete(x) = e { Some(*x) } else { None }).collect();
        let ins: Vec<usize> = block.iter().filter_map(|e| if let Edit::Insert(y) = e { Some(*y) } else { None }).collect();
        let free = |r: &T| !r.key().is_some_and(|k| keyed.contains(k));
        let (from, to): (Vec<usize>, Vec<usize>) = (dels.iter().copied().filter(|&x| free(&base[x])).collect(), ins.iter().copied().filter(|&y| free(&m[y])).collect());
        let likeness: &dyn Fn(usize, usize) -> usize = &|a, b| base[from[a]].likeness(&m[to[b]]);
        let paired: HashMap<usize, usize> = pair_up(from.len(), to.len(), likeness)?.into_iter().map(|(a, b)| (to[b], from[a])).collect();
        let paired_base: HashSet<usize> = paired.values().copied().collect();
        // an added row follows the last game row before it in the mod's order: a matched row, or a changed one of this block
        // (removed rows have no place in the mod's order, so they don't count)
        let mut block_last = last;
        for e in block {
            match *e {
                Edit::Delete(x) => {
                    if !paired_base.contains(&x) {
                        c.touched.insert(x, None);
                    }
                    block_last = Some(block_last.map_or(x, |a| a.max(x)));
                }
                Edit::Insert(y) => match paired.get(&y) {
                    Some(&x) => {
                        c.touched.insert(x, Some(y));
                    }
                    None => {
                        let anchor = paired.iter().filter(|(&yp, _)| yp < y).map(|(_, &x)| x).chain(last).max();
                        c.added.entry(anchor).or_default().push(y);
                    }
                },
                Edit::Same(..) => {}
            }
        }
        let anchor = block_last.into_iter().chain(paired_base.iter().copied()).max();
        last = anchor;
    }
    // a keyed row a mod moved: the same key removed in one place and added in another is that row, changed in place
    let removed: HashMap<&str, usize> = c.touched.iter().filter(|(_, v)| v.is_none()).filter_map(|(&x, _)| base[x].key().filter(|k| keyed.contains(k)).map(|k| (k, x))).collect();
    if !removed.is_empty() {
        for list in c.added.values_mut() {
            list.retain(|&y| match m[y].key().and_then(|k| removed.get(k)) {
                Some(&x) => {
                    if base[x].same(&m[y]) {
                        c.touched.remove(&x);
                    } else {
                        c.touched.insert(x, Some(y));
                    }
                    false
                }
                None => true,
            });
        }
        c.added.retain(|_, l| !l.is_empty());
    }
    Ok(c)
}

/// Merges the mods' copies of one list (each with its mod's index; the winner first) into the game's list.
fn merge_list<T: Item>(base: &[T], mods: &[(usize, &[T])], cx: &mut Cx, scope: &str) -> Result<Vec<T>, String> {
    let ch: Vec<Changes> = mods.iter().map(|(_, m)| changes(base, m)).collect::<Result<_, _>>()?;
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
    let name_of = |i: usize| -> String {
        match base[i].key().filter(|k| *k != ">" && base_keys.get(k) == Some(&1)) {
            Some(k) => format!("{scope}{k}"),
            None => match base[i].text() {
                Some(t) => format!("{scope}row {} ({t})", i + 1),
                None => format!("{scope}row {}", i + 1),
            },
        }
    };
    // added rows: one key added by several mods is written once (or decided between them)
    let mut added_key_owner: HashMap<String, usize> = HashMap::new();
    {
        let mut by_key: BTreeMap<String, Vec<(usize, &T)>> = BTreeMap::new();
        for (mi, c) in ch.iter().enumerate() {
            for ys in c.added.values() {
                for &y in ys {
                    let r = &mods[mi].1[y];
                    // only a new key can clash: rows that share a key the game's list already uses (a group's rows carry the group's
                    // key) are all kept
                    if let Some(k) = r.key().filter(|k| *k != ">" && !base_keys.contains_key(k)) {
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
            let all_same = v.iter().all(|(_, r)| r.same(v[0].1));
            let owner = if all_same {
                mis[0]
            } else {
                let opts: Vec<usize> = mis.iter().map(|&mi| mods[mi].0).collect();
                let values = mis.iter().map(|&mi| v.iter().find(|(x, _)| *x == mi).and_then(|(_, r)| r.text()).unwrap_or_default()).collect();
                let k_mod = cx.decide(&format!("{scope}added {k}"), "added row", &opts, values, false).unwrap_or(opts[0]);
                mis.iter().copied().find(|&mi| mods[mi].0 == k_mod).unwrap()
            };
            added_key_owner.insert(k, owner);
        }
    }
    let mut out: Vec<T> = Vec::new();
    // for each written item, the game's item it comes from (None: added by a mod)
    let mut origin: Vec<Option<usize>> = Vec::new();
    // mods that lost a conflict on a game item (left out of the check for it)
    let mut lost: HashMap<usize, HashSet<usize>> = HashMap::new();
    let emit_added = |anchor: Option<usize>, out: &mut Vec<T>, origin: &mut Vec<Option<usize>>| {
        // the lowest-priority mod's run first, the winner's last (lowest), so it wins among matching rows
        let mut emitted: Vec<(usize, T)> = Vec::new();
        for mi in (0..mods.len()).rev() {
            let Some(ys) = ch[mi].added.get(&anchor) else { continue };
            for &y in ys {
                let r = &mods[mi].1[y];
                if let Some(k) = r.key().filter(|k| *k != ">") {
                    if added_key_owner.get(k).is_some_and(|&o| o != mi) {
                        continue;
                    }
                }
                // added alike by another mod at this place: once, moved into the higher mod's run so that run stays whole
                if let Some(p) = emitted.iter().position(|(from, e)| *from != mi && e.same(r)) {
                    emitted.remove(p);
                }
                emitted.push((mi, r.clone()));
            }
        }
        origin.extend(emitted.iter().map(|_| None));
        out.extend(emitted.into_iter().map(|(_, r)| r));
    };
    emit_added(None, &mut out, &mut origin);
    for i in 0..base.len() {
        let mut changers: Vec<(usize, &T)> = Vec::new();
        let mut removers: Vec<usize> = Vec::new();
        for (mi, c) in ch.iter().enumerate() {
            match c.touched.get(&i) {
                Some(Some(y)) => changers.push((mods[mi].0, &mods[mi].1[*y])),
                Some(None) => removers.push(mods[mi].0),
                None => {}
            }
        }
        let decided = cx.conflicts.len();
        if changers.is_empty() && removers.is_empty() {
            out.push(base[i].clone());
            origin.push(Some(i));
        } else if changers.is_empty() {
            // removed by every mod that touched it
        } else {
            let keep = if removers.is_empty() {
                true
            } else {
                let mut opts: Vec<usize> = changers.iter().map(|(k, _)| *k).chain(removers.iter().copied()).collect();
                opts.sort();
                let values = opts.iter().map(|k| if removers.contains(k) { "removes the row".to_string() } else { "changes the row".to_string() }).collect();
                let k = cx.decide(&name_of(i), "whole row", &opts, values, false).unwrap_or(opts[0]);
                !removers.contains(&k)
            };
            if keep {
                let keyed = has_own_key(&base[i]);
                let v = T::merge(&base[i], &changers, cx, &name_of(i), keyed)?;
                origin.extend(v.iter().map(|_| Some(i)));
                out.extend(v);
            }
        }
        for c in &cx.conflicts[decided..] {
            for (k, n) in cx.names.iter().enumerate() {
                if c.options.contains(n) && &c.chosen != n {
                    lost.entry(i).or_default().insert(k);
                }
            }
        }
        emit_added(Some(i), &mut out, &mut origin);
    }
    // every mod's change is in the result, or decided against by a conflict
    for (mi, c) in ch.iter().enumerate() {
        let k = mods[mi].0;
        for (&x, v) in &c.touched {
            if lost.get(&x).is_some_and(|l| l.contains(&k)) {
                continue;
            }
            let mut from_x = out.iter().zip(&origin).filter(|(_, o)| **o == Some(x)).map(|(r, _)| r);
            let ok = match v {
                None => from_x.next().is_none(),
                Some(y) => from_x.any(|r| T::holds(r, &base[x], &mods[mi].1[*y])),
            };
            if !ok {
                let what = if v.is_none() { "removes" } else { "changes" };
                return Err(format!("{}'s change is missing: it {what} {}", cx.names[k], name_of(x)));
            }
        }
        for ys in c.added.values() {
            for &y in ys {
                let r = &mods[mi].1[y];
                let keyed_conflict = r.key().is_some_and(|key| added_key_owner.get(key).is_some_and(|&o| o != mi));
                if !keyed_conflict && !out.iter().zip(&origin).any(|(o, g)| g.is_none() && o.same(r)) {
                    return Err(format!("a row {} adds is missing", cx.names[k]));
                }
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
    let b = Sheets::read(base).map_err(Refusal::Game)?;
    let ms: Vec<Sheets> = mods.iter().map(|(n, t)| Sheets::read(t).map_err(|e| Refusal::Mod(n.clone(), e))).collect::<Result<_, _>>()?;
    let names: Vec<String> = mods.iter().map(|(n, _)| n.clone()).collect();
    let (merged, conflicts) = merge_sheets(&b, &ms, &names, pick)?;
    let t = merged.write().map_err(Refusal::Failed)?;
    let back = Table::read(&t.write()).map_err(|e| Refusal::Failed(e.to_string()))?;
    let again = Sheets::read(&back).map_err(|e| Refusal::Failed(format!("the merged table does not read back: {e}")))?;
    if again != merged {
        return Err(Refusal::Failed("the merged table reads back differently".into()));
    }
    Ok((back, conflicts))
}

/// The merge of parsed copies (no writing).
pub fn merge_sheets(base: &Sheets, mods: &[Sheets], names: &[String], pick: Picks) -> Result<(Sheets, Vec<Conflict>), Refusal> {
    for (m, n) in mods.iter().zip(names) {
        if m.sheets.len() != base.sheets.len() || m.sheets.iter().zip(&base.sheets).any(|(a, b)| !a.same_layout(b)) {
            return Err(Refusal::Layout(n.clone()));
        }
    }
    let mut cx = Cx { names, sheet: String::new(), cols: Vec::new(), conflicts: Vec::new(), pick };
    let mut out = base.clone();
    for (si, s) in out.sheets.iter_mut().enumerate() {
        cx.sheet = s.name.clone();
        cx.cols = s.cols.iter().enumerate().map(|(i, c)| c.label(i)).collect();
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
    Ok((out, cx.conflicts))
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
        assert_eq!(c[0].options, ["M0", "M1", "M2"]);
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
    }

    #[test]
    fn diff_gives_up_on_huge_differences() {
        let a: Vec<u64> = (0..20000).collect();
        let b: Vec<u64> = (20000..40001).collect();
        assert!(diff(&a, &b).is_err());
        // as many rows on both sides: place by place
        let mut b: Vec<u64> = (20000..40000).collect();
        b[5] = 5;
        let e = diff(&a, &b).unwrap();
        assert_eq!(e.iter().filter(|e| matches!(e, Edit::Same(5, 5))).count(), 1);
        assert_eq!(e.len(), 2 * 19999 + 1);
        let _ = names(1);
    }
}
