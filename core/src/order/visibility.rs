//! Compare the actual final writer for a concrete intersection of branches
//! in four loads: game, each mod alone, and the chosen merge.
use super::*;
use crate::sheet::Col;

#[derive(Default)]
pub(super) struct People {
    files: BTreeMap<usize, Sheets>,
    pub(super) gender: HashMap<String, u8>,
}

impl People {
    pub(super) fn insert(&mut self, file: usize, table: &Sheets) {
        self.files.insert(file, table.clone());
    }
    pub(super) fn read(&mut self, dump: &crate::folder::Dump) {
        // A new choice in Person can remove or change a previous entry.
        self.gender.clear();
        for (i, suffix) in super::super::SUFFIXES.iter().enumerate() {
            if self.files.contains_key(&i) {
                continue;
            }
            let Some(path) = dump.find(&format!("GameData/Person{suffix}.bin")) else {
                continue;
            };
            let Ok(bytes) = std::fs::read(path) else {
                continue;
            };
            let Ok(t) = crate::table::Table::read(&bytes) else {
                continue;
            };
            if let Ok(s) = Sheets::read(&t) {
                self.files.insert(i, s);
            }
        }
        let Some(sheet) = self
            .files
            .values()
            .flat_map(|s| &s.sheets)
            .find(|s| s.name == "個人")
        else {
            return;
        };
        let Some(gender) = sheet
            .cols
            .iter()
            .position(|c| c.name.as_deref() == Some("性別"))
        else {
            return;
        };
        for r in super::super::load(sheet, self.files.iter().map(|(&i, t)| (i, t))).rows {
            let t = &self.files[&r.source.file];
            let Some(rows) = rows(t, sheet) else { continue };
            let row = &rows[r.source.index];
            let Some(Val::Bytes(v)) = row.cells.get(gender) else {
                continue;
            };
            let value = match v.first() {
                Some(1) => 1,
                Some(2) => 2,
                _ => 3,
            };
            for id in row
                .key
                .iter()
                .chain(row.cells.iter().filter_map(|c| match c {
                    Val::Str(Some(k)) | Val::Data(Some(k), _) if k.starts_with("AID_") => Some(k),
                    _ => None,
                }))
            {
                *self.gender.entry(id.clone()).or_default() |= value;
            }
        }
    }
}

fn rows<'a>(table: &'a Sheets, sheet: &Sheet) -> Option<&'a [Row]> {
    let Body::Rows(rs) = &table.sheets.iter().find(|t| sheet.same_layout(t))?.body else {
        return None;
    };
    Some(rs)
}

pub(super) struct Conditions<'a> {
    together: HashMap<&'a str, HashSet<&'a str>>,
    gender: &'a HashMap<String, u8>,
    flags: HashMap<&'a str, Vec<(Terms<'a>, Vec<&'a str>)>>,
}
impl<'a> Conditions<'a> {
    pub(super) fn from(review: &'a Review) -> Self {
        let mut c = Self {
            together: HashMap::new(),
            gender: &review.people.gender,
            flags: HashMap::new(),
        };
        for (_, t) in &review.game {
            if let Some(Body::Rows(rs)) = t.sheets.first().map(|s| &s.body) {
                for r in rs {
                    c.observe(r);
                }
            }
        }
        for e in review.edits.values().flatten() {
            c.observe(&e.row);
        }
        for (f, t) in &review.game {
            let t = review.results.get(f).map_or(t, |r| &r.table);
            if let Some(Body::Rows(rs)) = t
                .sheets
                .iter()
                .find(|s| s.name == "条件セット")
                .map(|s| &s.body)
            {
                for r in rs {
                    let (Some(k), Some(Val::List { items, .. })) =
                        (r.key.as_deref(), r.cells.get(1))
                    else {
                        continue;
                    };
                    let adds = items
                        .iter()
                        .filter_map(|x| {
                            if let Val::Str(Some(s)) = x {
                                Some(s.as_str())
                            } else {
                                None
                            }
                        })
                        .collect();
                    c.flags.entry(k).or_default().push((terms(r), adds));
                }
            }
        }
        c
    }
    fn observe(&mut self, r: &'a Row) {
        for g in terms(r) {
            let ids = || g.iter().copied().filter(|x| family(x) == Some("AID"));
            for x in ids() {
                for y in ids().filter(|&y| x != y) {
                    self.together.entry(x).or_default().insert(y);
                }
            }
        }
    }
    pub(super) fn fits(&self, a: &[&str], b: &[&str]) -> bool {
        let all = || a.iter().chain(b).copied();
        let mut sex = 3;
        for x in all() {
            if let Some(no) = x.strip_prefix('!') {
                if all().any(|y| y == no) {
                    return false;
                }
                continue;
            }
            match family(x) {
                Some(k @ ("PID" | "JID")) if all().any(|y| x != y && family(y) == Some(k)) => {
                    return false
                }
                Some("AID")
                    if all().any(|y| {
                        x != y
                            && family(y) == Some("AID")
                            && !self.together.get(x).is_some_and(|v| v.contains(y))
                    }) =>
                {
                    return false
                }
                _ => {}
            }
            sex &= match x {
                "男" => 1,
                "女" => 2,
                _ => self.gender.get(x).copied().unwrap_or(3),
            };
        }
        sex != 0
    }
    fn witnesses(
        &self,
        a: &[&'a str],
        b: &[&'a str],
        mut test: impl FnMut(&[&str]) -> bool,
    ) -> bool {
        if !self.fits(a, b) {
            return false;
        }
        let mut keys = Vec::new();
        for sex in ["男", "女"] {
            keys.clear();
            keys.push(sex);
            keys.extend(a.iter().chain(b).copied().filter(|x| !x.starts_with('!')));
            if !self.fits(&keys, &[]) {
                continue;
            }
            let mut i = 0;
            while i < keys.len() {
                if let Some(flags) = self.flags.get(keys[i]) {
                    for (when, adds) in flags {
                        if when.is_empty() || when.iter().any(|g| matches(g, &keys)) {
                            for add in adds {
                                if !keys.contains(add) {
                                    keys.push(add);
                                }
                            }
                        }
                    }
                }
                i += 1;
            }
            if matches(a, &keys) && matches(b, &keys) && test(&keys) {
                return true;
            }
        }
        false
    }
}

fn matches(g: &[&str], keys: &[&str]) -> bool {
    g.iter().all(|x| {
        x.strip_prefix('!')
            .map_or_else(|| keys.contains(x), |no| !keys.contains(&no))
    })
}

// Keep only the keys and lines of unchanged rows. The loader needs them
// for part replacement. Values come from the untouched game by index.
pub(super) struct Donor {
    table: Sheets,
    old: Vec<Option<usize>>,
}
impl Donor {
    pub(super) fn new(sheet: &Sheet, original: &[Row], map: Vec<Option<usize>>) -> Self {
        let Body::Rows(rs) = &sheet.body else {
            unreachable!()
        };
        let mut old = map;
        let compact = rs
            .iter()
            .enumerate()
            .map(|(i, r)| {
                if old[i].is_some_and(|j| original[j].same(r)) {
                    Row {
                        key: r.key.clone(),
                        labelled: r.labelled,
                        line: r.line,
                        f12: r.f12,
                        f14: r.f14,
                        cells: vec![],
                        gaps: vec![],
                    }
                } else {
                    old[i] = None;
                    r.clone()
                }
            })
            .collect();
        let sh = Sheet {
            date: sheet.date,
            kind: sheet.kind,
            name: sheet.name.clone(),
            row_size: sheet.row_size,
            cols: sheet.cols.clone(),
            d30: sheet.d30,
            d34: sheet.d34,
            d38: sheet.d38,
            body: Body::Rows(compact),
        };
        Self {
            table: Sheets {
                extra: [0; 16],
                sheets: vec![sh],
            },
            old,
        }
    }
}

struct Rule<'a> {
    row: &'a Row,
    groups: Terms<'a>,
    source: super::super::Source,
}

// A branch is indexed by one required positive term, or the empty key.
// Lookup examines only branches which could match this set of conditions.
struct View<'a> {
    rules: Vec<Rule<'a>>,
    index: HashMap<&'a str, Vec<(usize, usize)>>,
}

fn slot(v: &Val) -> Option<&str> {
    let Val::Str(Some(s)) = v else { return None };
    s.trim().strip_suffix(')')?.rsplit_once('(').map(|(_, k)| k)
}

fn write<'a>(col: &Col, v: &'a Val, part: Option<&str>) -> Option<&'a Val> {
    if let Some(part) = part {
        let Val::List { items, .. } = v else {
            return None;
        };
        return items.iter().rev().find(|x| slot(x) == Some(part));
    }
    sets(col, v).then_some(v)
}

fn same(x: Option<&Val>, y: Option<&Val>) -> bool {
    x == y
        || matches!((x,y),(Some(Val::Str(Some(a))),Some(Val::Str(Some(b)))) if a.starts_with("null") && b.starts_with("null"))
}

impl<'a> View<'a> {
    fn new(review: &'a Review, sheet: &Sheet, owner: Option<&str>, merged: bool) -> Self {
        let donor = owner.and_then(|n| review.donors.get(n));
        let selected = |f: &usize, t: &'a Sheets| {
            if merged {
                review.results.get(f).map_or(t, |x| &x.table)
            } else {
                donor.and_then(|files| files.get(f)).map_or(t, |d| &d.table)
            }
        };
        let loaded =
            super::super::load(sheet, review.game.iter().map(|(f, t)| (*f, selected(f, t))));
        let mut view = Self {
            rules: vec![],
            index: HashMap::new(),
        };
        for r in loaded.rows {
            let p = r.source;
            let Some((f, game)) = review.game.iter().find(|x| x.0 == p.file) else {
                continue;
            };
            let old = donor
                .and_then(|files| files.get(f))
                .and_then(|d| d.old[p.index]);
            let Some(rs) = rows(
                if old.is_some() {
                    game
                } else {
                    selected(f, game)
                },
                sheet,
            ) else {
                continue;
            };
            let row = &rs[old.unwrap_or(p.index)];
            let groups = terms(row);
            for (j, g) in groups.iter().enumerate() {
                let key = g
                    .iter()
                    .find(|x| family(x).is_some())
                    .copied()
                    .unwrap_or("");
                view.index
                    .entry(key)
                    .or_default()
                    .push((view.rules.len(), j));
            }
            view.rules.push(Rule {
                row,
                groups,
                source: p,
            });
        }
        view
    }

    fn last(
        &self,
        keys: &[&str],
        s: &Sheet,
        i: usize,
        part: Option<&str>,
    ) -> Option<(usize, &'a Val)> {
        let mut last = None;
        for key in std::iter::once("").chain(keys.iter().copied()) {
            let Some(entries) = self.index.get(key) else {
                continue;
            };
            for &(p, j) in entries.iter().rev() {
                if last.is_some_and(|(at, _)| at >= p) {
                    break;
                }
                let r = &self.rules[p];
                if matches(&r.groups[j], keys) {
                    if let Some(v) = r.row.cells.get(i).and_then(|v| write(&s.cols[i], v, part)) {
                        last = Some((p, v));
                        break;
                    }
                }
            }
        }
        last
    }
}

#[derive(Clone)]
struct Changed<'a> {
    pos: usize,
    source: &'a Source,
    names: &'a [String],
    rule: &'a Rule<'a>,
}

impl<'a> Changed<'a> {
    fn owners(&self, i: usize) -> &[usize] {
        let direct = self
            .source
            .fields
            .get(i)
            .map(Vec::as_slice)
            .unwrap_or_default();
        if !direct.is_empty() {
            direct
        } else if !self.source.whole.is_empty() {
            &self.source.whole
        } else {
            self.source
                .fields
                .first()
                .map(Vec::as_slice)
                .unwrap_or_default()
        }
    }

    fn questioned(&self, i: usize, name: &str) -> bool {
        self.source
            .opponents
            .get(i)
            .is_some_and(|others| others.iter().any(|&m| self.names[m] == name))
    }
}

pub(super) fn notes(review: &Review, sheet: &Sheet) -> Vec<Note> {
    let mut notes = Notes::default();
    let conditions = Conditions::from(review);
    let merged = View::new(review, sheet, None, true);
    let game = View::new(review, sheet, None, false);
    let alone: HashMap<_, _> = review
        .donors
        .keys()
        .map(|n| (n.as_str(), View::new(review, sheet, Some(n), false)))
        .collect();
    let mut earlier = vec![Vec::<Changed>::new(); sheet.cols.len()];
    for (pos, rule) in merged.rules.iter().enumerate() {
        let p = rule.source;
        let Some(file) = review.results.get(&p.file) else {
            continue;
        };
        let Some(source) = file.sources.get(&p.index) else {
            continue;
        };
        if rule.groups.is_empty() {
            continue;
        }
        for (i, col) in sheet.cols.iter().enumerate().skip(1) {
            let now = Changed {
                pos,
                rule,
                source,
                names: &file.names,
            };
            let Some(v) = rule.row.cells.get(i) else {
                continue;
            };
            let emptied = match &source.original {
                Some(_) if !sets(col, v) => source.fields.get(i).map_or(&[][..], Vec::as_slice),
                _ => &[],
            };
            // This mod took the part away here, so that nothing shows. Another
            // mod's row further up can still fill it.
            for &b in emptied {
                let first = &now.names[b];
                let value = |name: &str, keys: &[&str]| {
                    alone.get(name)?.last(keys, sheet, i, None).map(|x| x.1)
                };
                for g in &rule.groups {
                    let who = subject_of(g, &[]);
                    conditions.witnesses(g, &[], |keys| {
                        let Some((j, shown)) = merged.last(keys, sheet, i, None) else {
                            return false;
                        };
                        let mine = value(first, keys);
                        let game = game.last(keys, sheet, i, None).map(|x| x.1);
                        if same(mine, Some(shown)) || same(mine, game) {
                            return false;
                        }
                        let Some(above) = earlier[i].iter().find(|x| x.pos == j) else {
                            return false;
                        };
                        for &a in above.owners(i) {
                            let last = &above.names[a];
                            if last != first && same(value(last, keys), Some(shown)) {
                                notes.record(
                                    Kind::Overlap,
                                    first,
                                    last,
                                    who,
                                    column(sheet, i),
                                    (j, pos, i),
                                );
                            }
                        }
                        // Look on. Other conditions can show another mod's row.
                        false
                    });
                }
            }
            if now.owners(i).is_empty() || !sets(col, v) {
                continue;
            }
            let parts = || match v {
                Val::List { items, .. } if col.off == 0x98 => {
                    items.iter().filter_map(slot).map(Some).collect::<Vec<_>>()
                }
                _ => vec![None],
            };
            for &(when, look, field) in &source.mixed {
                if field != i {
                    continue;
                }
                let (first, last) = (&file.names[when], &file.names[look]);
                for g in &rule.groups {
                    let who = subject_of(g, &[]);
                    if notes.has(Kind::Mixed, first, last, who) {
                        continue;
                    }
                    if conditions.witnesses(g, &[], |keys| {
                        parts().into_iter().any(|part| {
                            let Some((j, m)) = merged.last(keys, sheet, i, part) else {
                                return false;
                            };
                            if j != pos {
                                return false;
                            }
                            let value = |name: &str| {
                                alone.get(name)?.last(keys, sheet, i, part).map(|x| x.1)
                            };
                            // The look may already be visible with its author
                            // alone. If the conditions mod would change it,
                            // the combination still affects the result.
                            let original = game.last(keys, sheet, i, part).map(|x| x.1);
                            let when = value(first);
                            !same(Some(m), when)
                                && !same(Some(m), original)
                                && (!same(Some(m), value(last)) || !same(when, original))
                        })
                    }) {
                        notes.record(
                            Kind::Mixed,
                            first,
                            last,
                            who,
                            column(sheet, i),
                            (pos, pos, i),
                        );
                    }
                }
            }
            for old in &earlier[i] {
                if old.rule.source.file == p.file
                    && source.original.is_some()
                    && source.original == old.source.original
                {
                    continue;
                }
                if !different(col, v, &old.rule.row.cells[i]) {
                    continue;
                }
                for &a in old.owners(i) {
                    let first = &old.names[a];
                    // A question about the final write already explains that
                    // result. If the question was about the earlier write,
                    // the later override can hide the player's chosen value.
                    if now.questioned(i, first) {
                        continue;
                    }
                    for &b in now.owners(i) {
                        let last = &now.names[b];
                        if first == last {
                            continue;
                        }
                        for g in &rule.groups {
                            for h in &old.rule.groups {
                                let who = subject_of(g, h);
                                if notes.has(Kind::Overlap, first, last, who) {
                                    continue;
                                }
                                if conditions.witnesses(g, h, |keys| {
                                    parts().into_iter().any(|part| {
                                        let Some((j, m)) = merged.last(keys, sheet, i, part) else {
                                            return false;
                                        };
                                        if j != pos {
                                            return false;
                                        }
                                        let value = |name: &str| {
                                            alone.get(name)?.last(keys, sheet, i, part).map(|x| x.1)
                                        };
                                        let x = value(first);
                                        if x.is_none()
                                            || same(x, Some(m))
                                            || !same(x, write(col, &old.rule.row.cells[i], part))
                                            || !same(value(last), Some(m))
                                        {
                                            return false;
                                        }
                                        let original = game.last(keys, sheet, i, part).map(|x| x.1);
                                        !same(x, original) && !same(Some(m), original)
                                    })
                                }) {
                                    notes.record(
                                        Kind::Overlap,
                                        first,
                                        last,
                                        who,
                                        column(sheet, i),
                                        (old.pos, pos, i),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            earlier[i].push(now);
        }
    }
    notes.finish()
}
