//! Conditional appearance rows. 131072 main 0x7ea938, 0x7ed738 and
//! 0x7f1ac0: walk matching rows in order and update each set column.
//! 0x7f7160..0x7f74b0: any group, all terms within a group.
use crate::check::Entry;
use crate::sheet::{Body, Row, Sheet, Sheets, Val};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
#[path = "visibility.rs"]
mod visibility;

pub(crate) const SHEET: &str = "アセットテーブル";

type Terms<'a> = Vec<Vec<&'a str>>;
fn terms(row: &Row) -> Terms<'_> {
    let Some(Val::List { items, .. }) = row.cells.first() else {
        return vec![];
    };
    let mut groups = Vec::new();
    for g in items {
        let Val::List { items, .. } = g else { continue };
        let words: Vec<_> = items
            .iter()
            .filter_map(|v| match v {
                Val::Str(Some(t)) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        if !words.is_empty() {
            groups.push(words);
        }
    }
    if items.is_empty() && row.key.is_none() {
        groups.push(Vec::new());
    }
    groups
}

fn family(term: &str) -> Option<&str> {
    let (id, _) = term.split_once('_')?;
    (!term.starts_with('!') && id.ends_with("ID")).then_some(id)
}
fn kinds(t: &Terms) -> BTreeSet<String> {
    t.iter()
        .flatten()
        .filter_map(|s| family(s).map(str::to_owned))
        .collect()
}
pub(super) fn section(r: Entry) -> Option<BTreeSet<String>> {
    let Entry::R(r) = r else { return None };
    let k = kinds(&terms(r));
    (!k.is_empty()).then_some(k)
}

// Only positive conditions identify a section. A generic soldier is a
// class look even when the condition uses the character ID namespace.
pub(super) fn rank(r: Entry) -> Option<u8> {
    let Entry::R(row) = r else { return None };
    let t = terms(row);
    if t.is_empty() {
        return None;
    }
    Some(
        t.iter()
            .flatten()
            .map(|&term| match family(term) {
                Some("SID") => 3,
                Some("AID") if term == "AID_モブ" => 1,
                Some("PID" | "AID") => 2,
                Some(_) => 1,
                None => 0,
            })
            .max()
            .unwrap_or(0),
    )
}

fn sets(col: &crate::sheet::Col, v: &Val) -> bool {
    match v {
        Val::Str(k) | Val::Data(k, _) => k.is_some(),
        Val::Ref(k) => k.is_some(),
        Val::Bytes(v) if col.type_name.as_deref() == Some("color") => {
            v.get(3).is_some_and(|&a| a != 0)
        }
        Val::Bytes(v) => {
            v.iter().any(|&b| b != 0)
                && !(col.type_name.as_deref() == Some("f32") && v == &[0, 0, 0, 128])
        }
        // Only the footprint list replaces a whole list. Animation
        // and keyword lists combine, accessories overwrite by slot.
        Val::List { items, .. } => matches!(col.off, 0xa8 | 0x98) && !items.is_empty(),
    }
}

fn different_where(s: &Sheet, a: &Row, b: &Row, accept: impl Fn(usize) -> bool) -> Option<usize> {
    (1..s.cols.len().min(a.cells.len()).min(b.cells.len()))
        .find(|&i| accept(i) && different(&s.cols[i], &a.cells[i], &b.cells[i]))
}

// 0x7f1ac0. Compare the effect of a write. A list of accessories can
// replace several slots, while a keyword or animation only adds to a set.
fn different(col: &crate::sheet::Col, x: &Val, y: &Val) -> bool {
    if x == y || !sets(col, x) || !sets(col, y) {
        return false;
    }
    match (x, y) {
        (Val::Str(Some(a)), Val::Str(Some(b))) => !(a.starts_with("null") && b.starts_with("null")),
        (Val::List { items: a, .. }, Val::List { items: b, .. }) if col.off == 0x98 => {
            fn slot(v: &Val) -> Option<&str> {
                let Val::Str(Some(s)) = v else { return None };
                s.trim().strip_suffix(')')?.rsplit_once('(').map(|(_, k)| k)
            }
            a.iter().filter_map(slot).any(|k| {
                let in_slot = |v: &&Val| slot(v) == Some(k);
                b.iter().any(|v| in_slot(&v))
                    && a.iter().filter(in_slot).ne(b.iter().filter(in_slot))
            })
        }
        (Val::List { items: a, .. }, Val::List { items: b, .. }) => a != b,
        _ => true,
    }
}

fn subject_of<'a>(a: &[&'a str], b: &[&'a str]) -> Option<&'a str> {
    ["PID", "AID", "JID"]
        .into_iter()
        .find_map(|kind| a.iter().chain(b).copied().find(|x| family(x) == Some(kind)))
}
fn subject<'a>(t: &Terms<'a>) -> Option<&'a str> {
    t.iter().find_map(|g| subject_of(g, &[]))
}

/// Donors for a verified output occurrence. Use the audit's position, since
/// aligning the result again can mistake an edited row for an insertion.
#[derive(Clone)]
pub(crate) struct Source {
    index: usize,
    original: Option<usize>,
    whole: Vec<usize>,
    fields: Vec<Vec<usize>>,
    opponents: Vec<Vec<usize>>,
    mixed: Vec<(usize, usize, usize)>,
}

impl Source {
    pub(crate) fn added(index: usize, owners: Vec<usize>) -> Self {
        Self {
            index,
            original: None,
            whole: owners,
            opponents: vec![],
            fields: vec![],
            mixed: vec![],
        }
    }

    pub(crate) fn moved(mut self, owner: Option<usize>) -> Self {
        self.whole.extend(owner);
        self
    }

    pub(crate) fn edited(
        index: usize,
        original: usize,
        base: &Row,
        row: &Row,
        edits: &[(usize, &Row)],
    ) -> Self {
        let mut fields = vec![Vec::new(); row.cells.len()];
        let mut opponents = fields.clone();
        for (i, v) in row.cells.iter().enumerate() {
            if *v == base.cells[i] {
                continue;
            }
            for &(k, r) in edits {
                if r.cells[i] == *v {
                    fields[i].push(k);
                } else if r.cells[i] != base.cells[i] {
                    opponents[i].push(k);
                }
            }
        }
        let mut mixed = vec![];
        for (i, owners) in fields.iter().enumerate().skip(1) {
            if !owners.iter().any(|k| fields[0].contains(k)) {
                for &when in &fields[0] {
                    for &look in owners {
                        mixed.push((when, look, i));
                    }
                }
            }
        }
        Self {
            index,
            original: Some(original),
            whole: vec![],
            opponents,
            fields,
            mixed,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Hash)]
pub enum Kind {
    Mixed,
    Overlap,
}

/// One note per unordered pair and kind, across all loaded files. In a
/// mixed row the named mod supplies the look and its partner the conditions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Note {
    pub kind: Kind,
    pub mods: [String; 2],
    pub count: usize,
    /// In an overlap by_mod[i] counts the looks where mods[i] applies last.
    pub by_mod: [usize; 2],
    /// One for each count. The text picks up to three it can name.
    pub examples: Vec<Example>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Example {
    /// Original ID for lookup in the player's language. None for a general rule.
    pub subject: Option<String>,
    pub column: String,
    pub name: Option<String>,
    /// Index in Note::mods of the mod supplying the look that shows.
    pub by: usize,
}

#[derive(Default)]
struct Notes<'a> {
    seen: HashSet<(Kind, &'a str, &'a str, Option<&'a str>)>,
    entries: BTreeMap<(Kind, [&'a str; 2]), Note>,
    evidence: BTreeMap<(Kind, [&'a str; 2]), Vec<((usize, usize, usize), Option<&'a str>)>>,
}
impl<'a> Notes<'a> {
    fn has(&self, kind: Kind, a: &str, b: &str, subject: Option<&str>) -> bool {
        self.seen.contains(&(kind, a, b, subject))
    }
    fn record(
        &mut self,
        kind: Kind,
        first: &'a str,
        last: &'a str,
        who: Option<&'a str>,
        column: String,
        source: (usize, usize, usize),
    ) {
        if !self.seen.insert((kind, first, last, who)) {
            return;
        }
        let mut mods = [first, last];
        mods.sort();
        self.evidence
            .entry((kind, mods))
            .or_default()
            .push((source, who));
        let by = usize::from(mods[1] == last);
        let n = self.entries.entry((kind, mods)).or_insert_with(|| Note {
            kind,
            mods: mods.map(str::to_owned),
            count: 0,
            by_mod: [0; 2],
            examples: vec![],
        });
        n.by_mod[by] += 1;
        n.count += 1;
        n.examples.push(Example {
            subject: who.map(str::to_owned),
            name: None,
            column,
            by,
        });
    }
    fn finish(self) -> Vec<Note> {
        // Name joint owners together only when *every* subject came from
        // exactly the same pair of loaded rows and column.
        let mut out: Vec<Note> = vec![];
        let mut shared = BTreeMap::<_, (usize, usize)>::new();
        for (key, n) in self.entries {
            if let Some(by) = n.by_mod.iter().position(|&v| v == n.count) {
                let evidence = &self.evidence[&key];
                let k = (key.0, n.mods[by].clone(), evidence);
                if let Some(&(index, side)) = shared.get(&k) {
                    let prior: &mut Note = &mut out[index];
                    prior.mods[side].push_str(" and ");
                    prior.mods[side].push_str(&n.mods[1 - by]);
                    continue;
                }
                shared.insert(k, (out.len(), 1 - by));
            }
            out.push(n);
        }
        out
    }
}

impl std::fmt::Display for Note {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut sentences = Vec::new();
        for (by, &n) in self.by_mod.iter().enumerate() {
            if n == 0 {
                continue;
            }
            let (a, b) = (&self.mods[1 - by], &self.mods[by]);
            let (n, mut examples) = self.shown(by, n);
            let what = if examples.len() == 1 {
                examples.remove(0)
            } else {
                let last = examples.pop().unwrap();
                format!("{} and {last}", examples.join(", "))
            };
            let count = if n > 3 && !what.starts_with("some ") {
                format!(" for {n} characters or classes, including {what}")
            } else {
                format!(" for {what}")
            };
            sentences.push(match self.kind {
                Kind::Overlap if n == 1 => {
                    format!("Where the changes to {what} overlap, you will see {b}'s instead of {a}'s.")
                }
                Kind::Overlap => format!("{b} takes precedence over {a}{count}."),
                Kind::Mixed if n == 1 => {
                    let (first, rest) = what.split_at(what.chars().next().map_or(0, char::len_utf8));
                    let first = first.to_uppercase();
                    format!("{first}{rest} comes from {b}, but only in the situations {a} chose.")
                }
                Kind::Mixed => {
                    format!("{b}'s looks{count} show only in the situations {a} chose.")
                }
            });
        }
        f.write_str(&sentences.join(" "))
    }
}

impl Note {
    /// How many people or classes, and up to three examples. Two IDs can
    /// belong to one person, and some have no name a player knows.
    fn shown(&self, by: usize, n: usize) -> (usize, Vec<String>) {
        let mut who = BTreeSet::new();
        let (mut known, mut other) = (Vec::new(), Vec::new());
        for e in self.examples.iter().filter(|e| e.by == by) {
            let name = e.name.as_deref().or_else(|| e.subject.as_deref().map(display_name));
            let nameless = matches!(name, Some("a class" | "a character"));
            who.insert(if nameless { e.subject.as_deref() } else { name });
            let text = name.map_or_else(|| e.column.clone(), |who| format!("{who}'s {}", e.column));
            let list = if nameless { &mut other } else { &mut known };
            if !list.contains(&text) {
                list.push(text);
            }
        }
        known.truncate(3);
        if known.is_empty() && who.len() == 1 {
            other.truncate(1);
            known = other;
        } else if known.len() < 3 && !other.is_empty() {
            let class = |s: &String| s.starts_with("a class");
            let kind = match (other.iter().any(class), other.iter().all(class)) {
                (_, true) => "classes",
                (false, _) => "characters",
                _ => "characters and classes",
            };
            let which = if known.is_empty() { "some" } else { "other" };
            known.push(format!("{which} {kind}"));
        }
        if known.is_empty() {
            known.push("the same look".into());
        }
        (if who.is_empty() { n } else { who.len() }, known)
    }
}

/// Limit the initial report to one sentence per theme for large sets.
/// Details retain each direction, examples and all the participating mods.
/// More pairs of mods than this get one summary, with every pair in the details.
pub const FEW: usize = 10;

pub fn summarize(notes: &[Note]) -> Vec<String> {
    if notes.len() <= FEW {
        return notes.iter().map(ToString::to_string).collect();
    }
    let mut out = Vec::new();
    for kind in [Kind::Mixed, Kind::Overlap] {
        let names: BTreeSet<_> = notes
            .iter()
            .filter(|n| n.kind == kind)
            .flat_map(|n| &n.mods)
            .collect();
        let n = names.len();
        if n == 0 {
            continue;
        }
        let sample = names
            .iter()
            .take(3)
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        out.push(match kind {
            Kind::Mixed => format!(
                "{n} mods combine looks with other mods' conditions, including {sample}."
            ),
            Kind::Overlap => format!(
                "{n} mods change some of the same looks, including {sample}. The last matching change to each part shows."
            ),
        });
    }
    out
}

struct ResultFile {
    table: Sheets,
    sources: HashMap<usize, Source>,
    names: Vec<String>,
}

/// A possible change in appearance, not a choice or a required action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reach {
    pub name: String,
    pub count: usize,
    pub examples: Vec<String>,
    pub overridden_mods: BTreeSet<String>,
}
impl std::fmt::Display for Reach {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = if self.count == 1 {
            "look applies"
        } else {
            "looks apply"
        };
        write!(f,"In {}, {} {what} later than usual. This can replace looks from other sections, including {}. Fateloom keeps this order.",self.name,self.count,self.examples.join(", "))
    }
}

struct Effect<'a> {
    row: &'a Row,
    terms: Terms<'a>,
    kind: BTreeSet<String>,
    original: Option<&'a Row>,
    moved: bool,
}
impl<'a> Effect<'a> {
    fn new(row: &'a Row, original: Option<&'a Row>, moved: bool) -> Option<Self> {
        let terms = terms(row);
        if terms.is_empty() {
            return None;
        }
        Some(Self {
            row,
            kind: kinds(&terms),
            terms,
            original,
            moved,
        })
    }
}

/// Keep only changed rules per mod. Take the game's baseline once, before
/// the first sibling is merged, so a part mod cannot redefine "normal".
#[derive(Default)]
pub(crate) struct Review {
    game: Vec<(usize, Sheets)>,
    donors: BTreeMap<String, BTreeMap<usize, visibility::Donor>>,
    people: visibility::People,
    results: BTreeMap<usize, ResultFile>,
    edits: std::collections::BTreeMap<String, Vec<Edit>>,
}

// Line, tie-breaking file and position between original rows in that file.
type Position = (u16, usize, usize);
struct Edit {
    pos: Position,
    original: Option<Row>,
    moved: bool,
    row: Row,
}

impl Review {
    pub(crate) fn record(
        &mut self,
        path: &str,
        parts: &super::Parts,
        base: &Sheets,
        mods: &[Sheets],
        names: &[String],
    ) {
        if !super::family(path)
            .0
            .eq_ignore_ascii_case("GameData/AssetTable")
        {
            return;
        }
        if self.game.is_empty() {
            self.game = parts.siblings.clone();
            self.game.push((parts.file, base.clone()));
            self.game.sort_by_key(|x| x.0);
        }
        let Some(s) = self.game.first().and_then(|(_, t)| t.sheets.first()) else {
            return;
        };
        let Some(sh) = base.sheets.iter().find(|t| s.same_layout(t)) else {
            return;
        };
        let Body::Rows(rows) = &sh.body else { return };
        let a: Vec<_> = rows.iter().map(Entry::R).collect();
        for (m, name) in mods.iter().zip(names) {
            let Some(copy) = m.sheets.iter().find(|t| s.same_layout(t)) else {
                continue;
            };
            let Body::Rows(b) = &copy.body else { continue };
            let map = crate::check::alignment(&a, &b.iter().map(Entry::R).collect::<Vec<_>>());
            self.donors
                .entry(name.clone())
                .or_default()
                .insert(parts.file, visibility::Donor::new(copy, rows, map.clone()));
            let fixed = super::stationary(&map);
            let mut gap = 0;
            for (j, row) in b.iter().enumerate() {
                let old = map[j].map(|i| &rows[i]);
                let index = if let Some(i) = map[j].filter(|_| fixed[j]) {
                    gap = 2 * i + 2;
                    if rows[i].same(row) {
                        continue;
                    }
                    gap - 1
                } else {
                    gap
                };
                if terms(row).is_empty() {
                    continue;
                }
                self.edits.entry(name.clone()).or_default().push(Edit {
                    pos: (row.line, parts.file, index),
                    original: old.cloned(),
                    moved: !fixed[j],
                    row: row.clone(),
                });
            }
        }
    }

    pub(crate) fn merged(
        &mut self,
        path: &str,
        names: &[String],
        out: &Sheets,
        sources: &[Source],
    ) {
        let (family, file) = super::family(path);
        if family.eq_ignore_ascii_case("GameData/Person") {
            self.people.insert(file, out);
        }
        if !family.eq_ignore_ascii_case("GameData/AssetTable") {
            return;
        }
        self.results.insert(
            file,
            ResultFile {
                table: out.clone(),
                sources: sources.iter().map(|r| (r.index, r.clone())).collect(),
                names: names.to_vec(),
            },
        );
    }

    pub(crate) fn read_people(&mut self, dump: &crate::folder::Dump) {
        if !self.game.is_empty() {
            self.people.read(dump);
        }
    }
    pub(crate) fn notes(&self) -> Vec<Note> {
        let Some(sheet) = self.game.first().and_then(|(_, t)| t.sheets.first()) else {
            return vec![];
        };
        if self.donors.len() < 2 {
            return vec![];
        }
        visibility::notes(self, sheet)
    }

    /// Compare only columns a later row can replace. The last ordinary
    /// writer of the same kind sets a conservative boundary for each column.
    pub(crate) fn warnings(&self) -> Vec<Reach> {
        if self.edits.is_empty() {
            return Vec::new();
        }
        let Some(s) = self.game.first().and_then(|(_, t)| t.sheets.first()) else {
            return Vec::new();
        };
        let loaded = super::load(s, self.game.iter().map(|(f, t)| (*f, t)));
        let mut game = Vec::new();
        let mut usual: HashMap<BTreeSet<String>, Vec<Option<Position>>> = HashMap::new();
        for r in &loaded.rows {
            let Some((_, t)) = self.game.iter().find(|(f, _)| *f == r.source.file) else {
                continue;
            };
            let Some(sh) = t.sheets.iter().find(|sh| s.same_layout(sh)) else {
                continue;
            };
            let Body::Rows(rs) = &sh.body else { continue };
            let row = &rs[r.source.index];
            let Some(e) = Effect::new(row, None, false) else {
                continue;
            };
            let pos = (r.line, r.source.file, 2 * r.source.index + 1);
            let end = usual
                .entry(e.kind.clone())
                .or_insert_with(|| vec![None; s.cols.len()]);
            for (i, (c, v)) in s.cols.iter().zip(&row.cells).enumerate().skip(1) {
                if sets(c, v) {
                    end[i] = Some(pos);
                }
            }
            game.push((pos, e));
        }
        let edits: Vec<_> = self
            .edits
            .iter()
            .map(|(name, rs)| {
                (
                    name,
                    rs.iter()
                        .filter_map(|r| {
                            Some((r.pos, Effect::new(&r.row, r.original.as_ref(), r.moved)?))
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        let conditions = visibility::Conditions::from(self);
        let mut warnings = Vec::new();
        for (name, changes) in &edits {
            let mut hit = Reach {
                name: (*name).clone(),
                count: 0,
                examples: vec![],
                overridden_mods: BTreeSet::new(),
            };
            for &(pos, ref e) in changes {
                if !e.moved && e.original.is_some_and(|r| kinds(&terms(r)) == e.kind) {
                    continue;
                }
                let Some(limits) = usual.get(&e.kind) else {
                    continue;
                };
                let Some(first) = limits
                    .iter()
                    .zip(&e.row.cells)
                    .enumerate()
                    .filter_map(|(i, (&l, v))| l.filter(|&n| n < pos && sets(&s.cols[i], v)))
                    .min()
                else {
                    continue;
                };
                let overlap = |at: Position, other: &Effect, changed: bool| {
                    if at <= first
                        || at >= pos
                        || other.kind == e.kind
                        || !e
                            .terms
                            .iter()
                            .any(|g| other.terms.iter().any(|h| conditions.fits(g, h)))
                    {
                        return None;
                    }
                    different_where(s, e.row, other.row, |i| {
                        limits[i].is_some_and(|end| end < at)
                            && (!changed
                                || other.original.is_none_or(|r| {
                                    r.cells[i] != other.row.cells[i]
                                        || r.cells[0] != other.row.cells[0]
                                }))
                    })
                };
                let mut example = None;
                for (at, other) in game
                    .iter()
                    .rev()
                    .skip_while(|(l, _)| *l >= pos)
                    .take_while(|(l, _)| *l > first)
                {
                    if let Some(i) = overlap(*at, other, false) {
                        example = Some((subject(&other.terms), i));
                        break;
                    }
                }
                for (n, others) in &edits {
                    if n == name {
                        continue;
                    }
                    for (at, other) in others {
                        if overlap(*at, other, true).is_some() {
                            hit.overridden_mods.insert((*n).clone());
                            break;
                        }
                    }
                }
                if let Some((who, i)) = example {
                    hit.count += 1;
                    if hit.examples.len() < 3 {
                        let person = who.or_else(|| subject(&e.terms)).unwrap_or("a character");
                        let text = format!("{} for {person}", column(s, i));
                        if !hit.examples.contains(&text) {
                            hit.examples.push(text);
                        }
                    }
                }
            }
            if hit.count > 0 {
                warnings.push(hit);
            }
        }
        warnings
    }
}

fn display_name(person: &str) -> &str {
    person.split_once('_').map_or(person, |(_, x)| x)
}
fn column(s: &Sheet, i: usize) -> String {
    match s.cols[i].off {
        0x30 => "outfit",
        0x40 => "head",
        0x48 => "hair",
        0x50 => "mount",
        0x98 => "accessories",
        0xa8 => "footprints",
        0xd8 => "footsteps",
        _ => return crate::explain::Names::look_column(&s.cols[i].label(i)),
    }
    .into()
}

#[cfg(test)]
fn reach(parts: &super::Parts, base: &Sheets, mods: &[Sheets], names: &[String]) -> Vec<Reach> {
    let mut review = Review::default();
    review.record("GameData/AssetTable.bin", parts, base, mods, names);
    review.warnings()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::tests::{list, n, row, s, sheet};
    fn rule(words: &[&str], v: u32) -> Row {
        row(
            None,
            vec![list(vec![list(words.iter().map(|w| s(w)).collect())]), n(v)],
        )
    }
    fn make(rs: Vec<Row>) -> Sheets {
        Sheets {
            extra: [0; 16],
            sheets: vec![sheet(SHEET, rs)],
        }
    }
    #[test]
    fn upper_section_precedes_lower_in_either_load_order() {
        let a = rule(&["JID_a"], 1);
        let b = rule(&["PID_b"], 2);
        let base = make(vec![a.clone(), b.clone()]);
        let inputs = [rule(&["JID_x"], 3), rule(&["PID_x"], 4)]
            .map(|new| make(vec![a.clone(), new, b.clone()]));
        for pair in [inputs.clone(), [inputs[1].clone(), inputs[0].clone()]] {
            let names = ["First".into(), "Last".into()];
            let (out, c) =
                crate::merge::merge_sheets(&base, &pair, &names, &|_, _, _| None).unwrap();
            assert!(c.is_empty());
            let Body::Rows(rows) = &out.sheets[0].body else {
                panic!()
            };
            assert_eq!(
                rows.iter().map(|r| r.cells[1].clone()).collect::<Vec<_>>(),
                [1, 3, 4, 2].map(n)
            );
        }
    }
    #[test]
    fn mixed_borders_rank_only_within_a_gap_and_preserve_late_rules() {
        for upper in [&["plain"][..], &["JID_a"], &["SID_effect", "AID_モブ"]] {
            let top = rule(upper, 1);
            let bottom = rule(&["AID_a", "JID_a"], 2);
            let insert = |mut rs: Vec<Row>| {
                rs.insert(0, top.clone());
                rs.push(bottom.clone());
                make(rs)
            };
            let high = insert(vec![rule(&["!PID_a"], 3), rule(&["AID_モブ"], 4)]);
            let low = insert(vec![rule(&["PID_b"], 5), rule(&["JID_b"], 6)]);
            let base = insert(vec![]);
            let mods = [high, low];
            let names = ["First".into(), "Second".into()];
            let (mut out, c) =
                crate::merge::merge_sheets(&base, &mods, &names, &|_, _, _| None).unwrap();
            assert!(c.is_empty());
            let Body::Rows(rs) = &mut out.sheets[0].body else {
                panic!()
            };
            assert_eq!(
                rs.iter().map(|r| r.cells[1].clone()).collect::<Vec<_>>(),
                [1, 3, 4, 5, 6, 2].map(n)
            );
            rs.swap(2, 3);
            assert!(crate::check::verify(&base, &mods, &names, &out, &|_, _, _| None).is_err());
        }
    }

    #[test]
    fn ranking_respects_shared_order_neutral_rows_and_status_borders() {
        let make_run = |run: Vec<Row>| {
            let mut rows = vec![rule(&["SID_base"], 1)];
            rows.extend(run);
            // This original class rule still overrides the character.
            rows.extend([rule(&["PID_base"], 2), rule(&["JID_base"], 3)]);
            make(rows)
        };
        let base = make_run(vec![]);
        let mut named = rule(&[], 4);
        named.key = Some("neutral".into());
        named.cells[0] = list(vec![]);
        let shared = rule(&["JID_shared"], 5);
        let mods = [
            make_run(vec![named, shared.clone(), rule(&["JID_a"], 6)]),
            make_run(vec![
                rule(&["plain"], 7),
                shared,
                rule(&["PID_a"], 8),
                rule(&["JID_b"], 9),
            ]),
            make_run(vec![rule(&["SID_added"], 10)]),
        ];
        let names = ["A".into(), "B".into(), "C".into()];
        let (out, _) = crate::merge::merge_sheets(&base, &mods, &names, &|_, _, _| None).unwrap();
        let Body::Rows(rs) = &out.sheets[0].body else {
            panic!()
        };
        assert_eq!(
            rs.iter().map(|r| r.cells[1].clone()).collect::<Vec<_>>(),
            [1, 7, 4, 5, 6, 10, 8, 9, 2, 3].map(n)
        );
    }

    #[test]
    fn named_conditional_additions_need_both_gaps_and_only_one_label() {
        let mut shared = rule(&["PID_a"], 3);
        shared.key = Some("named".into());
        let a = rule(&["JID_before"], 1);
        let b = rule(&["PID_after"], 2);
        let base = make(vec![a.clone(), b.clone()]);
        let mods = [
            make(vec![a.clone(), shared.clone(), b.clone()]),
            make(vec![a, b, shared]),
        ];
        let names = ["A".into(), "B".into()];
        let pick = |_: &str, _: &str, _: &str| None;
        let (mut out, _) = crate::merge::merge_sheets(&base, &mods, &names, &pick).unwrap();
        let Body::Rows(rs) = &mut out.sheets[0].body else {
            panic!()
        };
        assert_eq!(rs.len(), 4);
        assert!(rs[1].labelled && !rs[3].labelled);
        assert!(crate::check::verify(&base, &mods, &names, &mods[0], &pick).is_err());
        let Body::Rows(rs) = &mut out.sheets[0].body else {
            panic!()
        };
        assert_eq!(rs[3].key, None);
        rs[3].key = Some("named".into());
        assert!(crate::check::verify(&base, &mods, &names, &out, &pick).is_err());
        let Body::Rows(rs) = &mut out.sheets[0].body else {
            panic!()
        };
        rs[3].key = None;
        // The result can be merged again, alone or with either mod.
        for again in [vec![out.clone()], vec![mods[0].clone(), out.clone()]] {
            let (same, c) =
                crate::merge::merge_sheets(&base, &again, &names[..again.len()], &pick).unwrap();
            assert!(c.is_empty() && same == out);
        }
    }

    #[test]
    fn opposite_orders_of_shared_looks_keep_the_winners_order() {
        let (x, y, z) = (rule(&["PID_x"], 1), rule(&["PID_y"], 2), rule(&["PID_z"], 3));
        let base = make(vec![rule(&["PID_a"], 8), rule(&["PID_b"], 9)]);
        let with = |rs: &[&Row]| {
            let mut all = vec![rule(&["PID_a"], 8)];
            all.extend(rs.iter().map(|r| (*r).clone()));
            all.push(rule(&["PID_b"], 9));
            make(all)
        };
        let names = ["A".to_string(), "B".to_string(), "C".to_string()];
        let pick = |_: &str, _: &str, _: &str| None;
        let run = |mods: &[Sheets]| {
            let names = &names[..mods.len()];
            let parts = super::super::Parts::default();
            let mut mods = mods.to_vec();
            for m in &mut mods {
                parts.prepare(&base, m);
            }
            let (out, c) = crate::merge::merge_sheets(&base, &mods, names, &pick).unwrap();
            let proof =
                crate::check::audit_in(&base, &mods, names, &out, &pick, Some(&c), &parts).unwrap();
            let Body::Rows(rs) = &out.sheets[0].body else {
                panic!()
            };
            let order: Vec<_> = rs[1..rs.len() - 1].iter().map(|r| r.cells[1].clone()).collect();
            (order, proof.notes, out.clone())
        };
        let swapped = [with(&[&x, &y]), with(&[&y, &x])];
        let (order, notes, mut out) = run(&swapped);
        assert_eq!(order, [1, 2].map(n));
        assert_eq!(notes.len(), 1);
        assert!(notes[0].starts_with("A and B add") && notes[0].ends_with("the order of A."));
        let Body::Rows(rs) = &mut out.sheets[0].body else {
            panic!()
        };
        rs.swap(1, 2);
        let err = crate::check::verify(&base, &swapped, &names[..2], &out, &pick);
        assert!(err.is_err(), "only the winner's order is right");
        // No two of these disagree, but all three do.
        let (order, notes, _) = run(&[with(&[&x, &y]), with(&[&y, &z]), with(&[&z, &x])]);
        assert_eq!(order, [1, 2, 3].map(n));
        assert!(notes[0].starts_with("A and B and C add"), "{notes:?}");
        // X, Y, X already holds both orders, so nobody gave way.
        let (order, notes, _) = run(&[with(&[&x, &y, &x]), with(&[&y, &x])]);
        assert_eq!(order, [1, 2, 1].map(n));
        assert!(notes.is_empty(), "{notes:?}");
        // The lower mod's other looks stay in their places around the cut.
        let w = rule(&["PID_w"], 4);
        let (order, _, _) = run(&[with(&[&x, &y]), with(&[&y, &w, &x])]);
        assert_eq!(order.len(), 3);
        assert_eq!(order.iter().filter(|v| **v == n(4)).count(), 1);
    }

    #[test]
    fn an_emptied_part_tells_whose_look_fills_it() {
        let rows = |low: u32, high: u32| {
            make(vec![rule(&["PID_a"], low), rule(&["PID_a", "later"], high)])
        };
        // A takes the later look away and wins there. B's row above it shows.
        let notes = compare(rows(1, 2), [rows(1, 0), rows(3, 3)], &|_, _, _| None);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!((notes[0].kind, notes[0].by_mod), (Kind::Overlap, [0, 1]));
        // Without B's change the game's own look shows. Nothing to tell.
        assert!(compare(rows(1, 2), [rows(1, 0), rows(1, 4)], &|_, _, _| None).is_empty());
    }

    #[test]
    fn note_examples_name_each_person_once_and_known_ones_first() {
        let example = |id: &str, name: &str| Example {
            subject: Some(id.into()),
            column: "outfit".into(),
            name: Some(name.into()),
            by: 1,
        };
        let mut note = Note {
            kind: Kind::Overlap,
            mods: ["A".into(), "B".into()],
            count: 5,
            by_mod: [0, 5],
            examples: vec![
                example("JID_1", "a class"),
                example("JID_2", "a class"),
                example("PID_1", "Rose"),
                example("PID_2", "Rose"),
                example("PID_3", "Lily"),
            ],
        };
        assert_eq!(
            note.to_string(),
            "B takes precedence over A for 4 characters or classes, including Rose's outfit, Lily's outfit and other classes."
        );
        note.kind = Kind::Mixed;
        note.examples.truncate(2);
        assert_eq!(
            note.to_string(),
            "B's looks for some classes show only in the situations A chose."
        );
        note.examples.truncate(1);
        assert_eq!(
            note.to_string(),
            "A class's outfit comes from B, but only in the situations A chose."
        );
    }

    #[test]
    fn part_neighbour_and_part_gap_control_ranking_and_repeated_labels() {
        let table = |rs: Vec<(Row, u16)>| {
            let mut t = make(vec![]);
            let Body::Rows(rows) = &mut t.sheets[0].body else {
                unreachable!()
            };
            for (mut r, line) in rs {
                r.line = line;
                rows.push(r);
            }
            t
        };
        let base = table(vec![(rule(&["JID_top"], 1), 10), (rule(&["plain"], 2), 20)]);
        let parts = super::super::Parts {
            file: 1,
            siblings: vec![(0, table(vec![(rule(&["PID_between"], 3), 15)]))],
        };
        let mut named = rule(&["PID_new"], 4);
        named.key = Some("new".into());
        let mut donors = [
            table(vec![
                (rule(&["JID_top"], 1), 10),
                (rule(&["JID_new"], 5), 11),
                (named.clone(), 12),
                (rule(&["plain"], 2), 20),
            ]),
            table(vec![
                (rule(&["JID_top"], 1), 10),
                (rule(&["PID_other"], 6), 11),
                (named, 16),
                (rule(&["plain"], 2), 20),
            ]),
        ];
        for m in &mut donors {
            parts.prepare_checked(&base, m).unwrap();
        }
        let names = ["A".into(), "B".into()];
        let pick = |_: &str, _: &str, _: &str| None;
        let (out, _, _) =
            crate::merge::checked_sheets(&base, &donors, &names, &pick, &parts).unwrap();
        let Body::Rows(rs) = &out.sheets[0].body else {
            panic!()
        };
        assert_eq!(
            rs.iter().map(|r| r.cells[1].clone()).collect::<Vec<_>>(),
            [1, 5, 6, 4, 4, 2].map(n)
        );
        assert!(rs[3].labelled && !rs[4].labelled);
        assert_eq!(parts.loaded(&out, &out.sheets[0]).rows.len(), 7);
        let mut wrong = out.clone();
        let Body::Rows(rs) = &mut wrong.sheets[0].body else {
            panic!()
        };
        rs[4].line = 10;
        assert!(
            crate::check::audit_in(&base, &donors, &names, &wrong, &pick, None, &parts).is_err()
        );
    }

    #[test]
    fn first_twin_edit_stays_in_place_before_an_addition() {
        let twin = rule(&["PID_twins"], 1);
        let base = make(vec![twin.clone(), twin.clone()]);
        let m = make(vec![rule(&["PID_twins"], 2), twin, rule(&["JID_more"], 3)]);
        let (out, c) =
            crate::merge::merge_sheets(&base, &[m], &["A".into()], &|_, _, _| None).unwrap();
        assert!(c.is_empty());
        let Body::Rows(rs) = &out.sheets[0].body else {
            panic!()
        };
        assert_eq!(
            rs.iter().map(|r| r.cells[1].clone()).collect::<Vec<_>>(),
            [2, 1, 3].map(n)
        );
    }

    #[test]
    fn mixed_rows_follow_the_checked_pick_and_count_once_per_row() {
        let base = make(vec![rule(&["PID_old"], 1), rule(&["PID_old2"], 2)]);
        let when = make(vec![rule(&["PID_new"], 1), rule(&["PID_new2"], 2)]);
        let look = make(vec![rule(&["PID_old"], 3), rule(&["PID_old2"], 4)]);
        let other = make(vec![rule(&["PID_old"], 5), rule(&["PID_old2"], 6)]);
        let mixed = |mods: &[Sheets], pick: crate::merge::Picks| {
            let names = ["When".into(), "Look".into(), "Other".into()];
            let names = &names[..mods.len()];
            let parts = super::super::Parts::default();
            let (out, c) = crate::merge::merge_sheets(&base, mods, names, pick).unwrap();
            let proof =
                crate::check::audit_in(&base, mods, names, &out, pick, Some(&c), &parts).unwrap();
            let mut review = Review::default();
            let path = "GameData/AssetTable.bin";
            review.record(path, &parts, &base, mods, names);
            review.merged(path, names, &out, &proof.looks);
            review.notes()
        };
        let none = |_: &str, _: &str, _: &str| None;
        let ms = [when, look, other];
        let a = mixed(&ms, &none);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].count, 2);
        assert_eq!(a[0].by_mod, [2, 0]);
        assert_eq!(a[0].examples[0].subject.as_deref(), Some("PID_new"));
        let b = mixed(&ms, &|_, _, _| Some("Other".into()));
        assert_eq!(b[0].mods, ["Other", "When"]);
        assert!(mixed(&ms, &|_, _, _| Some(crate::merge::GAME_VALUE.into())).is_empty());
        let both = make(vec![rule(&["PID_new"], 3), rule(&["PID_new2"], 4)]);
        assert!(mixed(&[ms[0].clone(), both], &none).is_empty());
    }

    #[test]
    fn reach_needs_a_real_overwrite_outside_the_normal_section() {
        let base = make(vec![rule(&["JID_a"], 1), rule(&["PID_x"], 2)]);
        let before = rule(&["JID_a"], 1);
        let later = rule(&["PID_x"], 2);
        let inserted = |x| make(vec![before.clone(), later.clone(), x]);
        let other = make(vec![before.clone(), rule(&["PID_x"], 9)]);
        let parts = super::super::Parts::default();
        let names = ["Late".into(), "Other".into()];
        let mut pair = [inserted(rule(&["JID_b"], 3)), other];
        for m in &mut pair {
            parts.prepare(&base, m);
        }
        let warning = reach(&parts, &base, &pair, &names);
        assert_eq!(warning.len(), 1);
        assert_eq!(warning[0].count, 1);
        assert!(warning[0].overridden_mods.contains("Other"));
        assert!(reach(&parts, &base, &pair[..1], &names[..1])[0]
            .overridden_mods
            .is_empty());
        for safe in [
            inserted(rule(&["JID_b", "!PID_x"], 3)),
            inserted(rule(&["JID_b"], 2)),
            inserted(rule(&["JID_b"], 0)),
            make(vec![before.clone(), rule(&["JID_b"], 3), later.clone()]),
        ] {
            let mut m = safe;
            parts.prepare(&base, &mut m);
            assert!(reach(&parts, &base, &[m], &names[..1]).is_empty());
        }
    }
    #[test]
    fn part_can_override_an_edited_main_row_on_a_tied_line() {
        let main = make(vec![rule(&["JID_a"], 1), rule(&["PID_x"], 2)]);
        let other = make(vec![rule(&["JID_a"], 1), rule(&["PID_x"], 9)]);
        let mut part = make(vec![rule(&["JID_b"], 3)]);
        let Body::Rows(rows) = &mut part.sheets[0].body else {
            panic!()
        };
        let Body::Rows(game) = &main.sheets[0].body else {
            panic!()
        };
        rows[0].line = game[1].line;
        let mut empty = part.clone();
        empty.sheets[0].body = Body::Rows(vec![]);
        let mut review = Review::default();
        let parts = super::super::Parts {
            file: 1,
            siblings: vec![(0, main.clone())],
        };
        review.record(
            "GameData/AssetTable_P0.bin",
            &parts,
            &empty,
            &[part],
            &["Late".into()],
        );
        review.record(
            "GameData/AssetTable.bin",
            &super::super::Parts::default(),
            &main,
            &[other],
            &["Other".into()],
        );
        let notes = review.warnings();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].count, 1);
        assert!(notes[0].overridden_mods.contains("Other"));
    }

    fn reviewed(
        base: &Sheets,
        mods: &[Sheets],
        names: &[String],
        out: &Sheets,
        c: &[crate::merge::Conflict],
        pick: crate::merge::Picks,
    ) -> Vec<Note> {
        let parts = super::super::Parts::default();
        let proof = crate::check::audit_in(base, mods, names, out, pick, Some(c), &parts).unwrap();
        let mut review = Review::default();
        let path = "GameData/AssetTable.bin";
        review.record(path, &parts, base, mods, names);
        review.merged(path, names, out, &proof.looks);
        review.notes()
    }

    fn compare(base: Sheets, mut mods: [Sheets; 2], pick: crate::merge::Picks) -> Vec<Note> {
        let names = ["A".to_string(), "B".to_string()];
        for m in &mut mods {
            super::super::Parts::default().prepare(&base, m);
        }
        let (out, c) = crate::merge::merge_sheets(&base, &mods, &names, pick).unwrap();
        reviewed(&base, &mods, &names, &out, &c, pick)
    }

    #[test]
    fn originally_hidden_edits_stay_quiet_and_visible_edits_count_both_directions() {
        let make_rows = |owner| {
            make(
                (0..8)
                    .map(|i| {
                        let value = if i % 2 == owner {
                            20 + i
                        } else if owner == 3 || i % 2 == 0 {
                            i + 1
                        } else {
                            0
                        };
                        rule(&[&format!("PID_{}", i / 2)], value)
                    })
                    .collect(),
            )
        };
        // The later game row already hides the earlier edit.
        let mut hidden = make_rows(3);
        let Body::Rows(rs) = &mut hidden.sheets[0].body else {
            panic!()
        };
        for r in rs.iter_mut().step_by(2) {
            r.cells[1] = n(42);
        }
        assert!(compare(make_rows(3), [hidden, make_rows(1)], &|_, _, _| None).is_empty());
        let result = compare(make_rows(2), [make_rows(0), make_rows(1)], &|_, _, _| None);
        assert_eq!(result.len(), 1);
        let note = &result[0];
        assert_eq!(note.kind, Kind::Overlap);
        assert_eq!(note.count, 4);
        assert_eq!(note.by_mod, [0, 4]);
        assert_eq!(note.examples.len(), 4);
        let both = |a, b, c, d| {
            make(vec![
                rule(&["PID_x"], a),
                rule(&["PID_x"], b),
                rule(&["PID_y"], c),
                rule(&["PID_y"], d),
            ])
        };
        let reversed = compare(
            both(1, 0, 3, 0),
            [both(5, 0, 3, 8), both(1, 6, 7, 0)],
            &|_, _, _| None,
        );
        assert_eq!(reversed.len(), 1);
        assert_eq!(reversed[0].by_mod, [1, 1]);
    }

    #[test]
    fn edit_against_addition_needs_two_different_writes_on_a_compatible_branch() {
        let base = make(vec![rule(&["PID_a"], 1)]);
        for (term, value, count) in [
            ("JID_b", 3, 1),
            ("PID_a", 2, 0),
            ("PID_a", 0, 0),
            ("!PID_a", 3, 0),
        ] {
            let a = make(vec![rule(&["PID_a"], 2)]);
            let b = make(vec![rule(&["PID_a"], 1), rule(&[term], value)]);
            let notes = compare(base.clone(), [a, b], &|_, _, _| None);
            assert_eq!(notes.len(), count);
            if count == 1 {
                assert_eq!(notes[0].by_mod, [0, 1]);
            }
        }
        let changed = [2, 3].map(|v| make(vec![rule(&["PID_a"], v)]));
        assert!(compare(base, changed, &|_, _, _| Some(
            crate::merge::KEEP_ALL.into()
        ))
        .is_empty());
    }

    #[test]
    fn changing_conditions_only_affects_new_branches_and_names_the_matching_one() {
        let base = make(vec![rule(&["PID_a"], 1)]);
        let mut extra = rule(&["PID_a"], 1);
        extra.cells[0] = list(vec![list(vec![s("PID_a")]), list(vec![s("PID_b")])]);
        for (person, count) in [("PID_a", 0), ("PID_b", 1)] {
            let b = make(vec![rule(&["PID_a"], 1), rule(&[person], 2)]);
            let notes = compare(base.clone(), [make(vec![extra.clone()]), b], &|_, _, _| {
                None
            });
            assert_eq!(notes.len(), count);
            if count > 0 {
                assert_eq!(notes[0].examples[0].subject.as_deref(), Some("PID_b"));
            }
        }
    }

    #[test]
    fn unrelated_columns_and_accessory_slots_do_not_compete() {
        let two = |a, b, c, d| {
            let mut rs = vec![rule(&["PID_a"], a), rule(&["PID_a"], b)];
            rs[0].cells.push(n(c));
            rs[1].cells.push(n(d));
            make(rs)
        };
        assert!(compare(
            two(1, 2, 3, 4),
            [two(5, 2, 3, 4), two(1, 2, 3, 6)],
            &|_, _, _| None
        )
        .is_empty());
        let mut col = two(1, 2, 3, 4).sheets[0].cols[2].clone();
        col.off = 0x98;
        let a = list(vec![s("cap(head)"), s("pin(head)")]);
        assert!(!different(&col, &a, &list(vec![s("shoe(foot)")])));
        assert!(!different(
            &col,
            &a,
            &list(vec![s("cap(head)"), s("pin(head)"), s("shoe(foot)")])
        ));
        assert!(different(&col, &a, &list(vec![s("hat(head)")])));
        assert!(!different(&col, &s("null"), &s("null2")));
    }

    #[test]
    fn part_and_main_share_a_note_in_loaded_order() {
        let main = make(vec![rule(&["PID_a"], 1)]);
        let part = make(vec![rule(&["JID_b"], 0)]);
        let mut review = Review::default();
        let parts = super::super::Parts {
            file: 0,
            siblings: vec![(1, part.clone())],
        };
        for (file, base, word, v, name) in
            [(0, &main, "PID_a", 3, "Z"), (1, &part, "JID_b", 4, "A")]
        {
            let path = format!("GameData/AssetTable{}.bin", super::super::SUFFIXES[file]);
            let names = [name.to_owned()];
            let out = make(vec![rule(&[word], v)]);
            let mods = [out.clone()];
            let proof = crate::check::audit_in(
                base,
                &mods,
                &names,
                &out,
                &|_, _, _| None,
                None,
                &super::super::Parts::default(),
            )
            .unwrap();
            let part = super::super::Parts {
                file,
                siblings: parts.siblings.clone(),
            };
            review.record(&path, &part, base, &mods, &names);
            review.merged(&path, &names, &out, &proof.looks);
        }
        let notes = review.notes();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].mods, ["A", "Z"]);
        assert_eq!(notes[0].by_mod, [1, 0]);
    }

    #[test]
    fn one_folder_report_combines_main_and_three_edited_parts() {
        use crate::folder::{merge_folder, Dump};
        use std::fs;
        let dir = std::env::temp_dir().join(format!("fateloom_looks_{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let game = dir.join("game");
        let mods = dir.join("mods");
        let write = |root: &std::path::Path, part: usize, who: &str, value| {
            let mut t = make(vec![rule(&[who], value)]);
            let sh = &mut t.sheets[0];
            sh.row_size = 0x38;
            sh.cols.truncate(2);
            sh.cols[0].type_name = Some("string[,]".into());
            sh.cols[0].size = 16;
            sh.cols[1].off = 0x30;
            let path = root
                .join("GameData")
                .join(format!("AssetTable{}.bin", super::super::SUFFIXES[part]));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, t.write().unwrap().write()).unwrap();
        };
        let a = mods.join("A/romfs");
        let b = mods.join("B/romfs");
        for i in [0, 3] {
            write(&game, i, "PID_old", 1);
            write(&a, i, "PID_x", 1);
            write(&b, i, "PID_old", 2);
        }
        write(&game, 1, "JID_y", 3);
        write(&b, 1, "JID_y", 4);
        write(&game, 2, "JID_y", 5);
        write(&a, 2, "JID_y", 6);
        let report = merge_folder(
            &Dump::one(&game),
            &mods,
            "00-Merged",
            true,
            false,
            None,
            &|_, _, _, _| None,
        )
        .unwrap();
        // The game's second part already hides the first. The main
        // and third part supply the same mixed look for one character.
        assert_eq!(report.look_notes.len(), 1);
        let mixed = &report.look_notes[0];
        assert_eq!((mixed.kind, mixed.by_mod), (Kind::Mixed, [0, 1]));
        for note in &report.look_notes {
            assert_eq!(
                report
                    .notes
                    .iter()
                    .filter(|s| **s == note.to_string())
                    .count(),
                1
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_a_visible_change_can_win_and_two_character_terms_can_match() {
        let base = make(vec![]);
        let pair = |early, late| compare(base.clone(), [make(early), make(late)], &|_, _, _| None);
        let shared = rule(&["AID_a", "AID_mask"], 5);
        let hit = pair(vec![shared.clone()], vec![rule(&["AID_a"], 6)]);
        assert_eq!(hit[0].by_mod, [1, 0]);
        assert!(pair(vec![shared], vec![rule(&["AID_other"], 6)]).is_empty());
        let a = make(vec![
            rule(&["PID_a"], 1),
            rule(&["PID_a"], 0),
            rule(&["PID_a"], 0),
        ]);
        let b = make(vec![
            rule(&["PID_a"], 2),
            rule(&["PID_a"], 0),
            rule(&["PID_a"], 4),
        ]);
        let c = make(vec![
            rule(&["PID_a"], 1),
            rule(&["PID_a"], 3),
            rule(&["PID_a"], 0),
        ]);
        let result = compare(a, [b, c], &|_, _, _| None);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].by_mod, [1, 0]);
        let a = make(vec![rule(&["PID_a"], 1)]);
        let b = make(vec![rule(&["PID_a"], 2)]);
        let c = make(vec![rule(&["PID_a"], 1), rule(&["PID_a"], 1)]);
        assert!(compare(a, [b, c], &|_, _, _| None).is_empty());
    }

    #[test]
    fn a_later_rule_can_hide_an_answer_to_an_earlier_question() {
        let base = make(vec![rule(&["PID_a"], 1), rule(&["PID_a", "night"], 0)]);
        let a = make(vec![rule(&["PID_a"], 2), rule(&["PID_a", "night"], 0)]);
        let b = make(vec![rule(&["PID_a"], 3), rule(&["PID_a", "night"], 4)]);
        let notes = compare(base, [a, b], &|_, _, _| None);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].by_mod, [0, 1]);
    }

    #[test]
    fn a_question_or_a_late_mod_alone_does_not_create_a_second_notice() {
        let base = make(vec![rule(&["PID_a"], 1), rule(&["PID_a"], 0)]);
        let a = make(vec![rule(&["PID_a"], 1), rule(&["PID_a"], 2)]);
        let b = make(vec![rule(&["PID_a"], 3), rule(&["PID_a"], 4)]);
        assert!(compare(base, [a, b], &|_, _, _| None).is_empty());
        let class = rule(&["JID_base"], 1);
        let base = make(vec![class.clone()]);
        let late = make(vec![class.clone(), rule(&["JID_late"], 2)]);
        let other = make(vec![class, rule(&["PID_a"], 3)]);
        let parts = super::super::Parts::default();
        assert!(reach(&parts, &base, &[late, other], &["A".into(), "B".into()]).is_empty());
    }

    #[test]
    fn subjects_are_distinct_per_direction_and_examples_have_separate_limits() {
        let mut notes = Notes::default();
        let people = (0..10).map(|i| format!("PID_{i}")).collect::<Vec<_>>();
        for (i, name) in people.iter().enumerate() {
            for (a, b) in [("A", "B"), ("B", "A")] {
                for c in ["hair", "outfit"] {
                    notes.record(Kind::Overlap, a, b, Some(name), c.into(), (i, i + 1, 1));
                }
            }
        }
        let mut result = notes.finish();
        assert_eq!(result[0].by_mod, [10, 10]);
        for d in 0..2 {
            let (count, examples) = result[0].shown(d, 10);
            assert_eq!((count, examples.len()), (10, 3));
        }
        for i in 1..36 {
            let mut another = result[0].clone();
            another.mods[1] = format!("mod{i}");
            result.push(another);
        }
        assert_eq!(summarize(&result).len(), 1);
        assert_eq!(result.len(), 36);
    }

    #[test]
    fn an_added_row_that_matches_the_visible_game_value_cannot_hide_a_mod() {
        let base = make(vec![rule(&["PID_base"], 1)]);
        let a = make(vec![
            rule(&["PID_base"], 1),
            rule(&["PID_base", "female"], 1),
        ]);
        let b = make(vec![rule(&["PID_base"], 2)]);
        assert!(compare(base, [a, b], &|_, _, _| None).is_empty());
    }

    #[test]
    fn owners_of_the_same_edit_or_addition_are_all_reported() {
        for added in [true, false] {
            let base = make(if added {
                vec![]
            } else {
                vec![rule(&["PID_a"], 1)]
            });
            let a = make(vec![rule(&["PID_a"], 2)]);
            let c = make(if added {
                vec![rule(&["PID_a"], 3)]
            } else {
                vec![rule(&["PID_a"], 1), rule(&["PID_a"], 3)]
            });
            let mut mods = [c, a.clone(), a];
            let names = ["C".into(), "A".into(), "B".into()];
            let pick = |_: &str, _: &str, _: &str| None;
            for m in &mut mods {
                super::super::Parts::default().prepare(&base, m);
            }
            let (out, choices) = crate::merge::merge_sheets(&base, &mods, &names, &pick).unwrap();
            let notes = reviewed(&base, &mods, &names, &out, &choices, &pick);
            assert_eq!(notes.len(), 1);
            assert!(notes[0].mods.contains(&"A and B".into()));
            assert!(notes[0].mods.contains(&"C".into()));
        }
    }

    #[test]
    fn merged_person_controls_which_branches_can_meet() {
        let mut review = Review::default();
        let mut person = make(vec![row(Some("PID_a"), vec![s("AID_a"), n(2)])]);
        person.sheets[0].name = "個人".into();
        person.sheets[0].cols[1].name = Some("性別".into());
        review.merged("GameData/Person.bin", &[], &person, &[]);
        review
            .people
            .read(&crate::folder::Dump::one(std::path::Path::new(".")));
        let conditions = visibility::Conditions::from(&review);
        assert!(conditions.fits(&["AID_a"], &["女"]));
        assert!(!conditions.fits(&["AID_a"], &["男"]));
        assert!(!conditions.fits(&["PID_a"], &["男"]));
        assert!(conditions.fits(&["PID_new"], &["男"]));
    }

    #[test]
    fn matching_looks_are_notes_only_and_exclusions_are_respected() {
        let base = make(vec![rule(&["PID_a"], 1)]);
        let names = ["First".into(), "Last".into()];
        for (extra, expected) in [("JID_b", 1), ("!PID_a", 0), ("PID_other", 0)] {
            let mut pair = [rule(&["PID_a"], 2), rule(&[extra], 3)]
                .map(|new| make(vec![rule(&["PID_a"], 1), new]));
            for m in &mut pair {
                crate::order::Parts::default().prepare(&base, m);
            }
            let (out, c) =
                crate::merge::merge_sheets(&base, &pair, &names, &|_, _, _| None).unwrap();
            assert!(c.is_empty());
            let report = reviewed(&base, &pair, &names, &out, &c, &|_, _, _| None);
            assert_eq!(report.len(), expected);
            if expected == 1 {
                assert!(report[0].to_string().contains("you will see First"));
            }
        }
    }
}
