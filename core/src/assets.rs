//! Mods' files that are not tables. Texts are merged message by message and archives (menu layouts) file by file, against the
//! game's own copy. For the rest (models, textures, sound, map scripts) one mod's version is used, and the player can pick whose.

use crate::check::Change;
use crate::merge::{Conflict, Context, GAME_VALUE};
use crate::msbt::{self, Message, Msbt, Setting};
use crate::sarc::Sarc;
use crate::zstd;
use std::collections::{BTreeMap, BTreeSet};

/// Places in a pick (file, sheet, row, column) for files that are not tables.
pub const TEXT: &str = "text";
pub const SETTINGS: &str = "voice and display settings";
pub const ARCHIVE: &str = "archive";
pub const FILES: &str = "files";
pub const WHOLE: &str = "all of them";
pub const COPY: &str = "copy";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Archive,
    Other,
}

/// None for a data table, which `merge` handles. The game's are all below GameData: a .bin of a sound bank or a movie is none.
pub fn kind(path: &str) -> Option<Kind> {
    let p = path.to_ascii_lowercase();
    if p.ends_with(".bin") && (p.starts_with("gamedata/") || p.contains("/gamedata/")) {
        return None;
    }
    let p = p.strip_suffix(".zst").unwrap_or(&p);
    Some(match p.rsplit_once('.').map_or("", |x| x.1) {
        "msbt" => Kind::Text,
        "arc" | "sarc" => Kind::Archive,
        _ => Kind::Other,
    })
}

pub fn mergeable(path: &str) -> bool {
    matches!(kind(path), Some(Kind::Text | Kind::Archive))
}

/// Files that only work together, such as a model and its materials: one folder, one name up to the first dot. A voice line
/// (Sound/stream/V_EN/V/EN/...) and its lip movement (Sound/lipsync/V/EN/...) are in two folders.
pub fn family(path: &str) -> String {
    let mut p = path.to_ascii_lowercase();
    if let Some((_, line)) = p.strip_prefix("sound/stream/v_").and_then(|p| p.split_once('/')) {
        p = format!("sound/lipsync/{line}");
    }
    let at = p.rfind('/').map_or(0, |i| i + 1);
    let end = p[at..].find('.').map_or(p.len(), |i| at + i);
    p[..end].to_owned()
}

/// The same place of a pick. One answer covers a whole family, whichever of its files it was given for.
pub fn same_place(a: &str, b: &str, sheet: &str) -> bool {
    a.eq_ignore_ascii_case(b) || sheet == FILES && family(a) == family(b)
}

fn content(path: &str, b: &[u8]) -> Result<Vec<u8>, String> {
    if path.to_ascii_lowercase().ends_with(".zst") { zstd::unpack(b) } else { Ok(b.to_vec()) }
}

fn packed(path: &str, b: Vec<u8>) -> Result<Vec<u8>, String> {
    if path.to_ascii_lowercase().ends_with(".zst") { zstd::pack(&b) } else { Ok(b) }
}

/// One mod's copy, and the game's file from the other version when this copy was made from that one.
pub struct Copy<'a> {
    pub name: &'a str,
    pub bytes: &'a [u8],
    pub older: Option<&'a [u8]>,
}

/// The other version's style numbers in this version: an update can put a new style between the others. One without a
/// counterpart keeps its number and is reported.
#[derive(Debug, Default)]
pub struct Styles(BTreeMap<i32, i32>);

impl Styles {
    /// From both versions' `Msg/<language>/Msg.msbp`.
    pub fn read(other: &[u8], game: &[u8]) -> Result<Styles, String> {
        let here: BTreeMap<_, _> = msbt::styles(game)?.into_iter().collect();
        Ok(Styles(msbt::styles(other)?.into_iter().map(|(name, n)| (n, here.get(&name).copied().unwrap_or(-1))).collect()))
    }
    fn translate(&self, f: &mut Msbt) -> bool {
        let mut missing = false;
        for s in f.messages.iter_mut().filter_map(|m| m.style.as_mut()).filter(|s| **s >= 0) {
            match self.0.get(s) {
                Some(&n) if n >= 0 => *s = n,
                _ => missing = true,
            }
        }
        missing
    }
}

#[derive(Debug)]
pub struct Merged {
    /// The new file. None when the first copy already is the result.
    pub bytes: Option<Vec<u8>>,
    pub conflicts: Vec<Conflict>,
    pub changes: Vec<Change>,
    /// One or more style numbers could not be translated by name.
    pub missing_styles: bool,
    /// Mods whose changes were brought over from the older file.
    pub updated: Vec<String>,
    /// How many of the game's texts a mod's copy doesn't have: it may be made for another version.
    pub lacking: BTreeMap<String, usize>,
    /// Screens and pictures the update changed too: which, the mods whose version is from the other game version, whose is used.
    pub stale: Vec<(String, Vec<String>, String)>,
}

pub type Pick<'a> = &'a dyn Fn(&str, &str, &str) -> Option<String>;

/// The first copy wins where two change the same thing and nobody picked.
pub fn merge(path: &str, game: Option<&[u8]>, copies: &[Copy], styles: Option<&Styles>, pick: Pick) -> Result<Merged, String> {
    match kind(path) {
        Some(Kind::Text) => texts(path, game, copies, styles, pick),
        Some(Kind::Archive) => archives(path, game, copies, pick),
        _ => Err("it is not a text or a layout".into()),
    }
}

/// How many of the things the update changed are as in the older file, and how many as in the newer one.
pub fn sides(path: &str, older: &[u8], newer: &[u8], copy: &[u8]) -> Result<(usize, usize), String> {
    let read = |b: &[u8]| content(path, b);
    Ok(match kind(path) {
        Some(Kind::Text) => text_sides(&Msbt::read(&read(older)?)?, &Msbt::read(&read(newer)?)?, &Msbt::read(&read(copy)?)?),
        Some(Kind::Archive) => archive_sides(&Sarc::read(&read(older)?)?, &Sarc::read(&read(newer)?)?, &Sarc::read(&read(copy)?)?),
        _ => (0, 0),
    })
}

fn count<T: PartialEq>(older: Option<T>, newer: Option<T>, copy: Option<T>, out: &mut (usize, usize)) {
    if older != newer {
        // a text the copy doesn't have at all is a clue only where one version lacks it too
        out.0 += (copy == older) as usize;
        out.1 += (copy == newer) as usize;
    }
}

fn text_sides(a: &Msbt, b: &Msbt, m: &Msbt) -> (usize, usize) {
    let (a, b, m) = (a.labels(), b.labels(), m.labels());
    let mut out = (0, 0);
    for l in a.keys().chain(b.keys().filter(|l| !a.contains_key(*l))) {
        count(a.get(l).map(|x| &x.text), b.get(l).map(|x| &x.text), m.get(l).map(|x| &x.text), &mut out);
        // many files differ only in the texts' styles or voices
        if let (Some(a), Some(b), Some(m)) = (a.get(l), b.get(l), m.get(l)) {
            let (a, b, m) = (parts(a), parts(b), parts(m));
            for p in a.keys().chain(b.keys().filter(|p| !a.contains_key(p))) {
                count(a.get(p), b.get(p), m.get(p), &mut out);
            }
        }
    }
    out
}

fn archive_sides(a: &Sarc, b: &Sarc, m: &Sarc) -> (usize, usize) {
    let mut out = (0, 0);
    for n in a.files.keys().chain(b.files.keys().filter(|n| !a.files.contains_key(*n))) {
        count(a.files.get(n), b.files.get(n), m.files.get(n), &mut out);
    }
    out
}

/// The mods whose version of one thing isn't the game's, in winning order. Equal versions are one answer.
struct Rivals<'a, T> {
    all: Vec<(&'a str, T)>,
}

impl<'a, T: PartialEq + Clone> Rivals<'a, T> {
    fn differ(&self) -> bool {
        self.all.iter().skip(1).any(|x| x.1 != self.all[0].1)
    }
    fn of(&self, name: &str) -> Option<&T> {
        self.all.iter().find(|x| x.0 == name).map(|x| &x.1)
    }
}

/// Asks for one place. `game`: the game has a version of its own to go back to.
fn ask(pick: Pick, sheet: &str, row: &str, what: &str, mut options: Vec<String>, mut values: Vec<String>, game: Option<String>) -> Conflict {
    if let Some(v) = game {
        options.push(GAME_VALUE.into());
        values.push(v);
    }
    let picked = pick(sheet, row, what).filter(|p| options.contains(p));
    Conflict {
        sheet: sheet.into(),
        row: row.into(),
        what: what.into(),
        chosen: picked.clone().unwrap_or_else(|| options[0].clone()),
        options,
        values,
        context: Context::Cell,
        picked: picked.is_some(),
    }
}

pub fn change(sheet: &str, row: &str, what: &str, by: &str) -> Change {
    Change { sheet: sheet.into(), row: row.into(), what: what.into(), by: by.into(), unanimous_cell: false }
}

/// Everything about a message but its words. Each can change on its own.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Part {
    Setting(usize),
    Style,
    Mark,
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum Value {
    Setting(Setting),
    Style(i32),
    Mark(u8),
}

fn parts(m: &Message) -> BTreeMap<Part, Value> {
    m.settings
        .iter()
        .map(|(&i, s)| (Part::Setting(i), Value::Setting(s.clone())))
        .chain(m.style.map(|s| (Part::Style, Value::Style(s))))
        .chain(m.mark.map(|s| (Part::Mark, Value::Mark(s))))
        .collect()
}

fn set(m: &mut Message, p: Part, v: &Value) {
    match (p, v) {
        (Part::Setting(i), Value::Setting(s)) => {
            m.settings.insert(i, s.clone());
        }
        (Part::Style, Value::Style(s)) => m.style = Some(*s),
        (Part::Mark, Value::Mark(s)) => m.mark = Some(*s),
        _ => unreachable!("a part keeps its kind"),
    }
}

/// Says nothing: a file may as well not have the place for it.
fn empty(v: &Value) -> bool {
    match v {
        Value::Setting(s) => s.is_empty(),
        Value::Style(s) => *s == -1,
        Value::Mark(s) => *s == msbt::NO_MARK,
    }
}

/// A copy and the file its changes are measured from.
struct Side<T> {
    copy: T,
    base: Option<T>,
}

fn of<T>(s: Result<T, String>, who: &str) -> Result<T, String> {
    s.map_err(|e| format!("{who} can't be merged because {e}"))
}

fn texts(path: &str, game: Option<&[u8]>, copies: &[Copy], styles: Option<&Styles>, pick: Pick) -> Result<Merged, String> {
    let read = |b: &[u8], who: &str| of(content(path, b).and_then(|b| Msbt::read(&b)), who);
    let game = game.map(|g| read(g, "The game's copy")).transpose()?;
    let mut sides = Vec::new();
    let mut updated = Vec::new();
    let mut missing_styles = false;
    for c in copies {
        let mut copy = read(c.bytes, &format!("{}'s copy", c.name))?;
        let mut base = None;
        if let (Some(o), Some(g)) = (c.older, &game) {
            let mut o = read(o, "The other version's copy")?;
            let (old, new) = text_sides(&o, g, &copy);
            if old > new {
                updated.push(c.name.to_owned());
                if let Some(styles) = styles {
                    missing_styles |= styles.translate(&mut copy);
                    styles.translate(&mut o);
                } else {
                    missing_styles = true;
                }
                base = Some(o);
            }
        }
        sides.push(Side { copy, base });
    }
    let first = sides.first().ok_or("no mod has it")?;
    let start = game.clone().unwrap_or_else(|| first.copy.empty());
    let mut out = start.clone();
    let here = start.labels();
    let (mut conflicts, mut changes) = (Vec::new(), Vec::new());
    let mut by_label: Vec<_> = sides.iter().map(|s| (s.copy.labels(), s.base.as_ref().unwrap_or(&start).labels())).collect();
    // Words of add-on content are left blank in a version that doesn't have them yet. That is a text the copy lacks.
    for (i, (mine, _)) in by_label.iter_mut().enumerate() {
        if sides[i].base.is_some() { continue; }
        mine.retain(|l, m| {
            let blank = msbt::plain(&m.text).is_empty() && m.mark.is_some_and(|x| x != msbt::NO_MARK);
            !(blank && here.get(l).is_some_and(|g| g.mark != m.mark && !msbt::plain(&g.text).is_empty()))
        });
    }
    let mut order: Vec<&[u8]> = start.messages.iter().map(|m| &m.label[..]).collect();
    let mut known: BTreeSet<&[u8]> = order.iter().copied().collect();
    for s in &sides {
        order.extend(s.copy.messages.iter().map(|m| &m.label[..]).filter(|l| known.insert(l)));
    }
    for (i, label) in order.iter().enumerate() {
        let now = here.get(label).copied();
        // A text missing from a mod's copy is never a wish: the game would show nothing. Mostly the update added it.
        let mut words = Rivals { all: vec![] };
        let mut rest: BTreeMap<Part, Rivals<Value>> = BTreeMap::new();
        for (c, (mine, base)) in copies.iter().zip(&by_label) {
            let Some(m) = mine.get(label) else { continue };
            let b = base.get(label);
            if b.is_none_or(|b| b.text != m.text) {
                words.all.push((c.name, m.text.clone()));
            }
            let old = b.map(|b| parts(b)).unwrap_or_default();
            for (p, v) in parts(m) {
                if old.get(&p) != Some(&v) {
                    rest.entry(p).or_insert_with(|| Rivals { all: vec![] }).all.push((c.name, v));
                }
            }
        }
        if words.all.is_empty() && rest.is_empty() {
            // as in the game, or a text of the older game that the mod never touched and the update took out
            continue;
        }
        let row = String::from_utf8_lossy(label).into_owned();
        let mut made = match now {
            Some(m) => m.clone(),
            None => {
                let Some(donor) = by_label.iter().find_map(|(mine, base)| mine.get(label).filter(|m| base.get(label).is_none_or(|b| b != *m))) else { continue };
                (*donor).clone()
            }
        };
        let mut by = words.all.first().map(|x| x.0);
        if words.differ() {
            let mut shown: Vec<String> = words.all.iter().map(|(_, t)| msbt::plain(t)).collect();
            for i in 0..shown.len() {
                if (0..i).any(|j| shown[j] == shown[i] && words.all[j].1 != words.all[i].1) {
                    shown[i].push_str(" (formatted differently)");
                }
            }
            let c = ask(pick, TEXT, &row, TEXT, words.all.iter().map(|x| x.0.to_owned()).collect(), shown, now.map(|m| msbt::plain(&m.text)));
            by = words.all.iter().map(|x| x.0).find(|n| *n == c.chosen);
            made.text = by.and_then(|n| words.of(n)).or(now.map(|m| &m.text)).unwrap().clone();
            conflicts.push(c);
        } else if let Some((_, t)) = words.all.first() {
            made.text = t.clone();
        }
        if let Some(by) = by.filter(|_| now.is_none_or(|m| m.text != made.text)) {
            changes.push(change(TEXT, &row, TEXT, by));
        }
        // one answer for all of a message's settings that two mods set differently
        let clash: Vec<Part> = rest.iter().filter(|(_, r)| r.differ()).map(|(p, _)| *p).collect();
        let mut who: Option<String> = None;
        if !clash.is_empty() {
            let names: Vec<String> = copies.iter().map(|c| c.name).filter(|n| clash.iter().any(|p| rest[p].of(n).is_some())).map(str::to_owned).collect();
            let values = names.iter().map(|_| "its own".to_owned()).collect();
            let c = ask(pick, TEXT, &row, SETTINGS, names, values, now.map(|_| "as in the game".into()));
            who = Some(c.chosen.clone());
            conflicts.push(c);
        }
        let mut setter = None;
        for (p, r) in &rest {
            let v = if clash.contains(p) {
                let chosen = who.as_deref().unwrap();
                r.of(chosen).map(|v| (chosen, v))
            } else {
                Some((r.all[0].0, &r.all[0].1))
            };
            if let Some((by, v)) = v {
                let before = made.clone();
                set(&mut made, *p, v);
                if before != made {
                    setter.get_or_insert(by.to_owned());
                }
            }
        }
        if let Some(by) = setter.filter(|_| now.is_some()) {
            changes.push(change(TEXT, &row, SETTINGS, &by));
        }
        if now.is_some() {
            out.fit(&mut made)?;
            out.messages[i] = made;
        } else {
            out.add(made)?;
        }
    }
    check_texts(&start, copies, &by_label, &out, &conflicts)?;
    let bytes = out.write()?;
    if Msbt::read(&bytes)? != out.clone().relisted() {
        return Err("the merged text didn't read back the same".into());
    }
    let same = first.base.is_none() && same_texts(&first.copy, &out);
    let lacking = copies.iter().zip(&sides).zip(&by_label).filter(|((_, s), _)| s.base.is_none()).map(|((c, _), (mine, _))| (c.name.to_owned(), here.keys().filter(|l| !mine.contains_key(*l)).count())).filter(|x| x.1 > 0).collect();
    Ok(Merged { bytes: (!same).then(|| packed(path, bytes)).transpose()?, conflicts, changes, updated, missing_styles, lacking, stale: vec![] })
}

/// Nothing a player could see differs. The order of the messages doesn't count, since the game finds them by label.
fn same_texts(a: &Msbt, b: &Msbt) -> bool {
    a.messages.len() == b.messages.len() && a.empty() == b.empty() && a.labels() == b.labels()
}

/// Looks at the finished file again, from the other side: every change a mod made is in it or lost to an answer, and nothing else
/// differs from the game.
type Labels<'a> = std::collections::HashMap<&'a [u8], &'a Message>;
fn check_texts(start: &Msbt, copies: &[Copy], sides: &[(Labels, Labels)], out: &Msbt, conflicts: &[Conflict]) -> Result<(), String> {
    let made = out.labels();
    let asked: BTreeSet<(&str, &str)> = conflicts.iter().map(|c| (c.row.as_str(), c.what.as_str())).collect();
    for (i, m) in start.messages.iter().enumerate() {
        if out.messages.get(i).is_none_or(|x| x.label != m.label) {
            return Err("a text of the game moved or went missing".into());
        }
    }
    for (c, (mine, base)) in copies.iter().zip(sides) {
        for (l, m) in mine {
            let row = String::from_utf8_lossy(l);
            let old = base.get(l);
            let lost = || format!("{}'s change of {row} went missing", c.name);
            if old.is_some_and(|b| b == m) {
                continue;
            }
            let x = made.get(l).ok_or_else(lost)?;
            if old.is_none_or(|b| b.text != m.text) && x.text != m.text && !asked.contains(&(&row, TEXT)) {
                return Err(lost());
            }
            let (had, got) = (old.map(|b| parts(b)).unwrap_or_default(), parts(x));
            if parts(m).iter().any(|(p, v)| had.get(p) != Some(v) && match got.get(p) {
                None => !empty(v),
                Some(x) => x != v && !asked.contains(&(&row, SETTINGS)),
            }) {
                return Err(lost());
            }
        }
    }
    let game = start.labels();
    for m in &out.messages {
        let theirs: Vec<&&Message> = sides.iter().filter_map(|(mine, _)| mine.get(&m.label[..])).collect();
        let own = game.get(&m.label[..]);
        if !own.iter().chain(&theirs).any(|x| x.text == m.text) {
            return Err("a text came from nowhere".into());
        }
        if let Some(own) = own {
            let (own, all) = (parts(own), theirs.iter().map(|x| parts(x)).collect::<Vec<_>>());
            if parts(m).iter().any(|(p, v)| own.get(p) != Some(v) && !all.iter().any(|x| x.get(p) == Some(v))) {
                return Err("a text's setting came from nowhere".into());
            }
        }
    }
    Ok(())
}

fn archives(path: &str, game: Option<&[u8]>, copies: &[Copy], pick: Pick) -> Result<Merged, String> {
    let read = |b: &[u8], who: &str| of(content(path, b).and_then(|b| Sarc::read(&b)), who);
    let game = game.map(|g| read(g, "The game's copy")).transpose()?;
    let (mut sides, mut updated) = (Vec::new(), Vec::new());
    for c in copies {
        let copy = read(c.bytes, &format!("{}'s copy", c.name))?;
        let mut base = None;
        if let (Some(o), Some(g)) = (c.older, &game) {
            let o = read(o, "The other version's copy")?;
            let (old, new) = archive_sides(&o, g, &copy);
            if old > new {
                updated.push(c.name.to_owned());
                base = Some(o);
            }
        }
        sides.push(Side { copy, base });
    }
    let first = sides.first().ok_or("no mod has it")?;
    let start = game.unwrap_or_else(|| {
        let mut s = first.copy.clone();
        s.files.clear();
        s
    });
    let mut out = start.clone();
    sides.iter().for_each(|s| out.learn(&s.copy));
    let names: BTreeSet<&String> = start.files.keys().chain(sides.iter().flat_map(|s| s.copy.files.keys())).collect();
    let (mut conflicts, mut changes, mut stale) = (Vec::new(), Vec::new(), Vec::new());
    for name in names {
        let now = start.files.get(name);
        let all: Vec<(&str, &Vec<u8>)> = copies
            .iter()
            .zip(&sides)
            .filter_map(|(c, s)| {
                let mine = s.copy.files.get(name)?;
                (s.base.as_ref().unwrap_or(&start).files.get(name) != Some(mine)).then_some((c.name, mine))
            })
            .collect();
        let rivals = Rivals { all };
        let Some(&(mut by, mut used)) = rivals.all.first() else { continue };
        let old = |s: &Side<Sarc>| s.base.as_ref().is_some_and(|b| b.files.get(name) != now);
        let old: Vec<String> = copies.iter().zip(&sides).filter(|(c, s)| old(s) && rivals.of(c.name).is_some()).map(|(c, _)| c.name.to_owned()).collect();
        if rivals.differ() {
            let values = rivals.all.iter().map(|_| "its own".to_owned()).collect();
            let c = ask(pick, ARCHIVE, name, COPY, rivals.all.iter().map(|x| x.0.to_owned()).collect(), values, now.map(|_| "as in the game".into()));
            let chosen = rivals.all.iter().find(|x| x.0 == c.chosen).copied();
            if !old.is_empty() {
                stale.push((name.clone(), old.clone(), c.chosen.clone()));
            }
            conflicts.push(c);
            match chosen {
                Some(x) => (by, used) = x,
                None => continue,
            }
        }
        if now != Some(used) {
            if !old.is_empty() && !rivals.differ() {
                stale.push((name.clone(), old, by.to_owned()));
            }
            changes.push(change(ARCHIVE, name, COPY, by));
            out.files.insert(name.clone(), used.clone());
        }
    }
    let bytes = out.write()?;
    let back = Sarc::read(&bytes)?;
    let lost = copies.iter().zip(&sides).any(|(_, s)| {
        s.copy.files.iter().any(|(n, b)| {
            s.base.as_ref().unwrap_or(&start).files.get(n) != Some(b) && back.files.get(n) != Some(b) && !conflicts.iter().any(|c| &c.row == n)
        })
    });
    if back.files != out.files || lost || start.files.keys().any(|n| !back.files.contains_key(n)) {
        return Err("the merged layout didn't read back the same".into());
    }
    let same = first.base.is_none() && first.copy.files == out.files;
    Ok(Merged { bytes: (!same).then(|| packed(path, bytes)).transpose()?, conflicts, changes, updated, missing_styles: false, lacking: BTreeMap::new(), stale })
}

/// The choice between mods that bring different versions of files that belong together.
pub fn whose(options: &[String], counts: &[usize], row: &str, pick: Pick) -> Conflict {
    let values = counts.iter().map(|n| if *n == 1 { "its file".into() } else { format!("its {n} files") }).collect();
    ask(pick, FILES, row, COPY, options.to_vec(), values, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{msbt::tests::{file, words as text_of}, sarc::tests::archive};

    const P: &str = "Msg/USen/Item.msbt.zst";

    fn z(f: &Msbt) -> Vec<u8> {
        zstd::pack(&f.write().unwrap()).unwrap()
    }
    fn words(b: &[u8]) -> Vec<(String, String)> {
        let f = Msbt::read(&zstd::unpack(b).unwrap()).unwrap();
        f.messages.iter().map(|m| (String::from_utf8(m.label.clone()).unwrap(), msbt::plain(&m.text))).collect()
    }
    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }
    fn copies<'a>(v: &'a [(&'a str, Vec<u8>)]) -> Vec<Copy<'a>> {
        v.iter().map(|(name, bytes)| Copy { name, bytes, older: None }).collect()
    }
    const NO: Pick = &|_, _, _| None;

    #[test]
    fn texts_of_two_mods_are_all_kept() {
        let game = z(&file(&[("A", "a"), ("B", "b"), ("C", "c")]));
        // One put a text in the middle. The other lacks a text, which must stay.
        let mods = [
            ("One", z(&file(&[("A", "one"), ("N1", "new"), ("B", "b"), ("C", "c")]))),
            ("Two", z(&file(&[("A", "a"), ("C", "two"), ("N2", "other")]))),
        ];
        let m = merge(P, Some(&game), &copies(&mods), None, NO).unwrap();
        assert!(m.conflicts.is_empty() && m.updated.is_empty());
        assert_eq!(words(m.bytes.as_ref().unwrap()), pairs(&[("A", "one"), ("B", "b"), ("C", "two"), ("N1", "new"), ("N2", "other")]));
        let by: Vec<_> = m.changes.iter().map(|c| (c.row.as_str(), c.by.as_str())).collect();
        assert_eq!(by, [("A", "One"), ("C", "Two"), ("N1", "One"), ("N2", "Two")]);
    }

    #[test]
    fn two_versions_of_one_text_are_a_choice_any_side_can_win() {
        let game = z(&file(&[("A", "a"), ("B", "b")]));
        let mods = [("One", z(&file(&[("A", "one"), ("B", "b")]))), ("Two", z(&file(&[("A", "two"), ("B", "both")]))), ("Three", z(&file(&[("A", "a"), ("B", "both")])))];
        for (wanted, text) in [(None, "one"), (Some("One"), "one"), (Some("Two"), "two"), (Some(GAME_VALUE), "a"), (Some("Three"), "one")] {
            let m = merge(P, Some(&game), &copies(&mods), None, &|_, row, _| (row == "A").then(|| wanted.map(str::to_owned)).flatten()).unwrap();
            assert_eq!(words(m.bytes.as_ref().unwrap()), pairs(&[("A", text), ("B", "both")]), "{wanted:?}");
            assert_eq!(m.conflicts.len(), 1);
            let c = &m.conflicts[0];
            assert_eq!((c.options.join(","), c.values.join(",")), (format!("One,Two,{GAME_VALUE}"), "one,two,a".into()));
            assert_eq!(c.picked, wanted.is_some_and(|w| w != "Three"));
        }
    }

    #[test]
    fn a_text_and_its_settings_can_come_from_two_mods() {
        let game = file(&[("A", "a")]);
        let mut voice = game.clone();
        voice.messages[0].settings.insert(0, Setting::Text(b"V_NEW".to_vec()));
        let mut style = voice.clone();
        style.messages[0].settings.insert(0, Setting::Text(b"V_OTHER".to_vec()));
        style.messages[0].style = Some(9);
        let mods = [("One", z(&file(&[("A", "one")]))), ("Two", z(&voice)), ("Three", z(&style))];
        let m = merge(P, Some(&z(&game)), &copies(&mods), None, &|_, _, w| (w == SETTINGS).then(|| "Three".into())).unwrap();
        let f = Msbt::read(&zstd::unpack(&m.bytes.unwrap()).unwrap()).unwrap();
        assert_eq!(f.messages[0].text, text_of("one"));
        assert_eq!((f.messages[0].style, &f.messages[0].settings[&0]), (Some(9), &Setting::Text(b"V_OTHER".to_vec())));
        assert_eq!(m.conflicts.len(), 1);
        assert_eq!(m.conflicts[0].options, ["Two", "Three", GAME_VALUE]);
    }

    #[test]
    fn a_mod_for_the_older_game_brings_only_its_own_texts() {
        let older = z(&file(&[("A", "a"), ("B", "b"), ("C", "c"), ("GONE", "x")]));
        let game = z(&file(&[("A", "a2"), ("B", "b2"), ("C", "c"), ("D", "d")]));
        let bytes = z(&file(&[("A", "mine"), ("B", "b"), ("C", "c"), ("GONE", "x")]));
        let m = merge(P, Some(&game), &[Copy { name: "Old", bytes: &bytes, older: Some(&older) }], None, NO).unwrap();
        assert_eq!(m.updated, ["Old"]);
        assert_eq!(words(&m.bytes.unwrap()), pairs(&[("A", "mine"), ("B", "b2"), ("C", "c"), ("D", "d")]));
        assert_eq!(sides(P, &older, &game, &bytes).unwrap(), (3, 0));
        // a copy already made from the newer game is used as it is
        let bytes = z(&file(&[("A", "mine"), ("B", "b2"), ("C", "c"), ("D", "d")]));
        let m = merge(P, Some(&game), &[Copy { name: "New", bytes: &bytes, older: Some(&older) }], None, NO).unwrap();
        assert!(m.updated.is_empty() && m.bytes.is_none());
    }

    #[test]
    fn styles_alone_tell_the_version_and_are_translated_by_name() {
        let styled = |t: &[(&str, i32)]| {
            let mut f = file(&t.iter().map(|x| (x.0, "same")).collect::<Vec<_>>());
            f.messages.iter_mut().zip(t).for_each(|(m, x)| m.style = Some(x.1));
            z(&f)
        };
        let (older, game) = (styled(&[("A", 1), ("B", 2)]), styled(&[("A", 2), ("B", 3)]));
        // the update put a style between 0 and 1, and has none for 7
        let styles = Styles(BTreeMap::from([(0, 0), (1, 2), (2, 3), (7, -1)]));
        let bytes = styled(&[("A", 1), ("B", 1), ("NEW", 2), ("ODD", 7)]);
        let m = merge(P, Some(&game), &[Copy { name: "Old", bytes: &bytes, older: Some(&older) }], Some(&styles), NO).unwrap();
        assert_eq!(m.updated, ["Old"]);
        let f = Msbt::read(&zstd::unpack(&m.bytes.unwrap()).unwrap()).unwrap();
        assert_eq!(f.messages.iter().map(|m| m.style).collect::<Vec<_>>(), [Some(2), Some(2), Some(3), Some(7)]);
        assert!(m.missing_styles);
        assert_eq!(m.changes.len(), 3);
    }

    #[test]
    fn a_blank_for_later_content_is_a_missing_text_and_a_lost_setting_is_refused() {
        let game = file(&[("A", "a"), ("B", "words")]);
        let mut old = file(&[("A", "mine"), ("B", "")]);
        old.messages[1].mark = Some(254);
        let m = merge(P, Some(&z(&game)), &[Copy { name: "One", bytes: &z(&old), older: None }], None, NO).unwrap();
        assert_eq!(words(m.bytes.as_ref().unwrap()), pairs(&[("A", "mine"), ("B", "words")]));
        assert_eq!(m.lacking, BTreeMap::from([("One".to_owned(), 1)]));
        // the game's file has no place for what the mod set
        let mut odd = file(&[("A", "a"), ("B", "words")]);
        odd.places = vec![0, 4, 5];
        odd.row = 6;
        for m in &mut odd.messages { m.settings.insert(1, Setting::Raw(vec![0])); }
        assert!(merge(P, Some(&z(&game)), &[Copy { name: "One", bytes: &z(&odd), older: None }], None, NO).is_ok());
        odd.messages[0].settings.insert(1, Setting::Raw(vec![1]));
        assert!(merge(P, Some(&z(&game)), &[Copy { name: "One", bytes: &z(&odd), older: None }], None, NO).is_err());
        let mut second = odd.clone();
        second.messages[0].settings.insert(1, Setting::Raw(vec![2]));
        let mods = [("One", z(&odd)), ("Two", z(&second))];
        // A question about settings cannot make a missing field representable.
        assert!(merge(P, Some(&z(&game)), &copies(&mods), None, &|_,_,_| Some(GAME_VALUE.into())).is_err());
    }

    #[test]
    fn texts_the_game_never_had_are_merged_too() {
        let mods = [("One", z(&file(&[("A", "a")]))), ("Two", z(&file(&[("B", "b"), ("A", "other")])))];
        let m = merge(P, None, &copies(&mods), None, NO).unwrap();
        assert_eq!(words(&m.bytes.unwrap()), pairs(&[("A", "a"), ("B", "b")]));
        assert_eq!(m.conflicts[0].options, ["One", "Two"]);
    }

    #[test]
    fn screens_of_two_mods_are_all_kept_and_one_screen_is_a_choice() {
        let p = "Layout/Hub.arc";
        let game = archive(&[("blyt/A.bflyt", b"a"), ("blyt/B.bflyt", b"b"), ("timg/T.bntx", b"t")]).write().unwrap();
        let mods = [
            ("One", archive(&[("blyt/A.bflyt", b"one"), ("blyt/B.bflyt", b"b"), ("timg/T.bntx", b"t")]).write().unwrap()),
            ("Two", archive(&[("blyt/A.bflyt", b"two"), ("blyt/B.bflyt", b"longer than before"), ("timg/T.bntx", b"t"), ("blyt/N.bflyt", b"n")]).write().unwrap()),
        ];
        // the older game's screen, which the update changed: the mod's wins, and is counted
        let older = archive(&[("blyt/A.bflyt", b"old"), ("blyt/B.bflyt", b"old"), ("timg/T.bntx", b"old")]).write().unwrap();
        let bytes = archive(&[("blyt/A.bflyt", b"mine"), ("blyt/B.bflyt", b"old"), ("timg/T.bntx", b"old")]).write().unwrap();
        let m = merge(p, Some(&game), &[Copy { name: "Old", bytes: &bytes, older: Some(&older) }], None, NO).unwrap();
        let out = Sarc::read(&m.bytes.unwrap()).unwrap();
        assert_eq!((out.files["blyt/A.bflyt"].as_slice(), out.files["blyt/B.bflyt"].as_slice()), (&b"mine"[..], &b"b"[..]));
        assert_eq!(m.stale, [("blyt/A.bflyt".to_owned(), vec!["Old".to_owned()], "Old".to_owned())]);
        for (wanted, a) in [(None, &b"one"[..]), (Some("Two"), b"two"), (Some(GAME_VALUE), b"a")] {
            let m = merge(p, Some(&game), &copies(&mods), None, &|_, _, _| wanted.map(str::to_owned)).unwrap();
            let out = Sarc::read(&m.bytes.unwrap()).unwrap();
            assert_eq!(out.files["blyt/A.bflyt"], a);
            assert_eq!(out.files["blyt/B.bflyt"], b"longer than before");
            assert_eq!((out.files["blyt/N.bflyt"].as_slice(), out.files["timg/T.bntx"].as_slice()), (&b"n"[..], &b"t"[..]));
            assert_eq!(m.conflicts.len(), 1);
        }
    }

    #[test]
    fn kinds_and_families() {
        assert_eq!((kind("GameData/Item.bin"), kind("Old/GameData/Item.bin")), (None, None));
        assert_eq!(kind("Sound/SE_Boot.fsid.bin"), Some(Kind::Other));
        assert_eq!(family("Sound/SE_Boot.fsid.bin"), family("Sound/SE_Boot.bfsar"));
        assert_eq!(family("Sound/stream/V_EN/V/EN/AV/X.opus"), family("Sound/lipsync/V/EN/AV/X.lips"));
        assert!(same_place("C/X.bfres", "c/x.matb", FILES) && !same_place("C/X.bfres", "C/X.matb", TEXT));
        assert_eq!(kind("Script/bmap/SC00.bin.zst"), Some(Kind::Other));
        assert_eq!(kind("Msg/USen/Item.MSBT.zst"), Some(Kind::Text));
        assert_eq!(kind("Layout/Hub.arc.zst"), Some(Kind::Archive));
        assert_eq!(family("Character/CD/287g/CD_287g.bfres.zst"), family("Character/CD/287g/CD_287g.matb.zst"));
        assert_ne!(family("Sound/a.opus"), family("Sound/b.opus"));
    }
}
