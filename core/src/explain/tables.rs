//! Resolve only an original row's own name field. Never treat a help
//! message, a similarly spelled label or a mod's replacement as its name.
use super::{clues::read, plain, shorten};
use crate::{
    folder::Dump,
    merge::{Conflict, GAME_VALUE, KEEP_ALL},
    sheet::{Body, Row, Sheet, Sheets, Val},
    table::Table,
};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    path::Path,
};

#[derive(Debug)]
pub struct TableChoice {
    pub sheet: String,
    pub row: String,
    pub name: Option<String>,
    pub column: String,
    pub game: Option<String>,
    /// Keep both has no single value.
    pub options: Vec<(String, Option<String>)>,
    pub chosen: String,
    pub picked: bool,
}

#[derive(Default)]
pub struct Names {
    entries: HashMap<(String, String), Entry>,
}

struct Entry {
    when: Vec<Vec<String>>,
    name: Option<String>,
    whole: String,
    group: Option<String>,
}

impl Names {
    pub(crate) fn look_column(raw: &str) -> String {
        let name = super::groups::column(raw);
        if name.starts_with("column ") || name.contains(" (column ") || !name.is_ascii() {
            "appearance".into()
        } else {
            name
        }
    }

    pub(crate) fn localize_looks(
        dump: &Dump,
        language: &str,
        notes: &mut [crate::order::looks::Note],
        warnings: &mut [crate::order::looks::Reach],
    ) {
        if notes.is_empty() && warnings.is_empty() {
            return;
        }
        Self::label_looks(&super::groups::Ids::read(dump, language), notes, warnings);
    }

    pub(crate) fn label_looks(
        ids: &super::groups::Ids,
        notes: &mut [crate::order::looks::Note],
        warnings: &mut [crate::order::looks::Reach],
    ) {
        let name = |id: &str| {
            ids.name(id).map(plain).unwrap_or_else(|| {
                let short = id.split_once('_').map_or(id, |(_, s)| s);
                if short.is_ascii() {
                    plain(short)
                } else if id.starts_with("JID_") {
                    "a class".into()
                } else {
                    "a character".into()
                }
            })
        };
        for note in notes {
            for e in &mut note.examples {
                e.name = e.subject.as_deref().map(name);
            }
        }
        for w in warnings {
            for e in &mut w.examples {
                if let Some((what, id)) = e.split_once(" for ") {
                    *e = format!("{}'s {what}", name(id));
                }
            }
        }
    }

    /// Once per table with choices. Patch files shadow the base, exactly
    /// as for the table itself. A missing translation is not a merge error.
    pub fn read(dump: &Dump, path: &str, language: &str) -> Self {
        Self::load(dump, path, language).unwrap_or_default()
    }

    fn load(dump: &Dump, path: &str, language: &str) -> Option<Self> {
        if !language.chars().all(|c| c.is_ascii_alphanumeric())
            || !Path::new(path)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return None;
        }
        let b = read(&dump.find(path)?, 128 << 20)?;
        let mut sheets = Sheets::read(&Table::read(&b).ok()?).ok()?;
        let parts = crate::order::Parts::read(path, |other| {
            Ok(dump.find(other).and_then(|p| read(&p, 128 << 20)))
        })
        .ok()?;
        parts.read_order(&mut sheets);
        let file = Path::new(path).file_stem()?.to_str()?;
        let stem = file
            .split_once("_P")
            .filter(|(_, v)| v.parse::<u32>().is_ok())
            .map_or(file, |(f, _)| f);
        let mut labels = HashMap::new();
        for base in [stem, file].into_iter().collect::<HashSet<_>>() {
            let msg = format!("Msg/{language}/{base}.msbt");
            let bytes = if let Some(p) = dump.find(&format!("{msg}.zst")) {
                read(&p, 8 << 20).and_then(|b| {
                    let mut out = vec![];
                    ruzstd::decoding::StreamingDecoder::new(&b[..])
                        .ok()?
                        .take((16 << 20) + 1)
                        .read_to_end(&mut out)
                        .ok()?;
                    (out.len() <= 16 << 20).then_some(out)
                })
            } else {
                dump.find(&msg).and_then(|p| read(&p, 16 << 20))
            };
            if let Some(messages) = bytes.and_then(|b| messages(&b)) {
                for (k, v) in messages {
                    let s = labels.entry(k).or_insert_with(|| v.clone());
                    if *s != v {
                        s.clear()
                    }
                }
            }
        }
        Some(Self::index(&sheets, &labels))
    }

    fn index(sheets: &Sheets, labels: &HashMap<String, String>) -> Self {
        let mut names = Self::default();
        for sheet in &sheets.sheets {
            match &sheet.body {
                Body::Rows(rs) => names.rows(sheet, rs, "", labels),
                Body::Groups(gs) => {
                    for g in gs {
                        let Some(id) = g.key.as_ref().filter(|k| *k != ">") else {
                            continue;
                        };
                        let group = format!("{} {}", g.f14, g.w28);
                        names.entries.insert(
                            (sheet.name.clone(), id.clone()),
                            Entry {
                                when: vec![],
                                name: None,
                                whole: format!("{} rows, numbers {group}", g.rows.len()),
                                group: Some(group),
                            },
                        );
                        names.rows(sheet, &g.rows, &format!("{id} "), labels)
                    }
                }
            }
        }
        names
    }

    fn rows(&mut self, s: &Sheet, rs: &[Row], prefix: &str, labels: &HashMap<String, String>) {
        let mut counts = HashMap::new();
        for k in rs.iter().filter_map(|r| r.key.as_deref()) {
            *counts.entry(k).or_insert(0) += 1
        }
        let name_col = s.cols.iter().position(|c| {
            c.name
                .as_deref()
                .is_some_and(|v| v.eq_ignore_ascii_case("name") || v == "名前")
        });
        let cond = s
            .cols
            .first()
            .is_some_and(|c| c.name.as_deref() == Some("条件"));
        fn texts(v: &Val, out: &mut Vec<String>) {
            match v {
                Val::Str(Some(t)) | Val::Data(Some(t), _) if !t.is_empty() => out.push(t.clone()),
                Val::List { items, .. } => items.iter().for_each(|i| texts(i, out)),
                _ => {}
            }
        }
        for (i, r) in rs.iter().enumerate() {
            let id = match r.key.as_deref().filter(|k| *k != ">" && counts[k] == 1) {
                Some(k) => format!("{prefix}{k}"),
                None => format!(
                    "{prefix}row {}{}",
                    i + 1,
                    r.first_text().map_or(String::new(), |t| format!(" ({t})"))
                ),
            };
            let name = name_col.and_then(|j| match r.cells.get(j)? {
                Val::Str(Some(key)) | Val::Data(Some(key), _) => {
                    labels.get(key).filter(|v| !v.is_empty()).cloned()
                }
                _ => None,
            });
            self.entries.insert(
                (s.name.clone(), id),
                Entry {
                    when: match r.cells.first() {
                        Some(Val::List { items, .. }) if cond => items
                            .iter()
                            .map(|a| {
                                let mut t = vec![];
                                texts(a, &mut t);
                                t
                            })
                            .collect(),
                        _ => vec![],
                    },
                    name: name.map(|n| {
                        match r
                            .key
                            .as_deref()
                            .filter(|k| k.starts_with("IID_"))
                            .and_then(plus)
                        {
                            Some(p) => format!("{n} +{p}"),
                            None => n,
                        }
                    }),
                    whole: r.cells.iter().map(value).collect::<Vec<_>>().join(", "),
                    group: None,
                },
            );
        }
    }

    pub(super) fn named(&self) -> impl Iterator<Item = (&(String, String), &str)> {
        self.entries
            .iter()
            .filter_map(|(k, e)| Some((k, e.name.as_deref()?)))
    }

    pub(super) fn when(&self, sheet: &str, row: &str) -> Option<&[Vec<String>]> {
        self.entries
            .get(&(sheet.to_owned(), row.to_owned()))
            .map(|e| e.when.as_slice())
            .filter(|w| !w.is_empty())
    }

    /// Use the merger's exact option/value pairs, including the original
    /// when it is itself a choice. No new pick is offered here.
    pub fn choice(&self, c: &Conflict) -> TableChoice {
        let entry = self.entries.get(&(c.sheet.clone(), c.row.clone()));
        let mut game = match c.what.as_str() {
            "added row" => Some("No such row".into()),
            "whole row" => entry.map(|e| e.whole.clone()),
            "group numbers" => entry.and_then(|e| e.group.clone()),
            _ => None,
        };
        let mut options = vec![];
        for (i, m) in c.options.iter().enumerate() {
            let v = c.values.get(i).cloned();
            if m == GAME_VALUE {
                game = v
            } else {
                options.push((m.clone(), v))
            }
        }
        TableChoice {
            sheet: c.sheet.clone(),
            row: c.row.clone(),
            column: c.what.clone(),
            name: entry.and_then(|e| e.name.clone()),
            game,
            options,
            chosen: c.chosen.clone(),
            picked: c.picked,
        }
    }
}

impl TableChoice {
    pub fn print(&self, path: &str, details: bool) {
        let row = self.name.as_ref().unwrap_or(&self.row);
        let show = |v: &str| shorten(v, if details { v.len() } else { 160 });
        println!(
            "    {} / {} / {} — game {}",
            plain(&self.sheet),
            plain(row),
            plain(&self.column),
            self.game
                .as_deref()
                .map(show)
                .unwrap_or_else(|| "not known".into())
        );
        for (m, v) in &self.options {
            if m == KEEP_ALL {
                println!("      Keep both rows")
            } else {
                println!(
                    "      {} — {}",
                    plain(m),
                    v.as_deref().map(show).unwrap_or_else(|| "not known".into())
                )
            }
        }
        println!(
            "      {} — {}",
            if self.picked {
                "Picked"
            } else {
                "By load order"
            },
            plain(&self.chosen)
        );
        if details {
            println!(
                "      {}{}|{}|{}",
                if path.is_empty() {
                    String::new()
                } else {
                    format!("{}|", plain(path))
                },
                plain(&self.sheet),
                plain(&self.row),
                plain(&self.column)
            )
        }
    }
}

fn value(v: &Val) -> String {
    match v {
        Val::Bytes(b) if b.len() <= 8 => {
            let mut n = [0; 8];
            n[..b.len()].copy_from_slice(b);
            u64::from_le_bytes(n).to_string()
        }
        Val::Bytes(b) => b.iter().map(|n| format!("{n:02x}")).collect(),
        Val::Str(Some(s)) | Val::Data(Some(s), _) | Val::Ref(Some((_, s))) => s.clone(),
        Val::List { items, .. } => format!(
            "[{}]",
            items.iter().map(value).collect::<Vec<_>>().join(", ")
        ),
        _ => "(empty)".into(),
    }
}

fn u32_at(b: &[u8], i: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize)
}

fn untagged(s: &[u8]) -> Option<Vec<u8>> {
    let (mut i, mut out) = (0, vec![]);
    while out.len() <= 160 {
        match *s.get(i)? {
            0 => return Some(out),
            0x0e => i += 7 + usize::from(u16::from_le_bytes([*s.get(i + 5)?, *s.get(i + 6)?])),
            0x0f => i += 5,
            c => {
                out.push(c);
                i += 1
            }
        }
    }
    None
}

/// "…＋６": the level at the end of a key.
fn plus(key: &str) -> Option<u32> {
    let n: String = key
        .rsplit_once('＋')?
        .1
        .chars()
        .map(|c| {
            char::from_u32(
                (c as u32)
                    .wrapping_sub('０' as u32)
                    .wrapping_add('0' as u32),
            )
            .filter(char::is_ascii_digit)
        })
        .collect::<Option<_>>()?;
    n.parse().ok()
}

/// Little-endian UTF-8 MSBT, LBL1 bucket offsets and TXT2 string offsets
/// relative to their section bodies. Strip formatting only for names.
fn messages(b: &[u8]) -> Option<HashMap<String, String>> {
    if b.get(..10)? != b"MsgStdBn\xff\xfe" || b.get(12) != Some(&0) {
        return None;
    }
    let mut p = 32;
    let (mut lbl, mut txt) = (None, None);
    while p < b.len() {
        let n = u32_at(b, p + 4)?;
        let section = b.get(p + 16..p + 16 + n)?;
        match &b[p..p + 4] {
            b"LBL1" => lbl = Some(section),
            b"TXT2" => txt = Some(section),
            _ => {}
        }
        p = (p + 16 + n).next_multiple_of(16);
    }
    let (l, t) = (lbl?, txt?);
    let (groups, count) = (u32_at(l, 0)?, u32_at(t, 0)?);
    if 4 + groups * 8 > l.len() || 4 + count * 4 > t.len() {
        return None;
    }
    let mut names = HashMap::new();
    let mut budget = l.len() / 5;
    for j in 0..groups {
        let n = u32_at(l, 4 + 8 * j)?;
        budget = budget.checked_sub(n)?;
        let mut a = u32_at(l, 8 + 8 * j)?;
        for _ in 0..n {
            let len = *l.get(a)? as usize;
            let key = std::str::from_utf8(l.get(a + 1..a + 1 + len)?).ok()?;
            let index = u32_at(l, a + 1 + len)?;
            a += len + 5;
            if index >= count {
                return None;
            }
            let offset = u32_at(t, 4 + index * 4)?;
            if offset < 4 + count * 4 {
                return None;
            }
            // Don't let a corrupt tag length consume the next message.
            let end = if index + 1 < count {
                u32_at(t, 4 + (index + 1) * 4)?
            } else {
                t.len()
            };
            let Some(text) = t.get(offset..end).and_then(untagged) else {
                continue;
            };
            let Ok(name) = std::str::from_utf8(&text) else {
                continue;
            };
            if name.is_empty() || name.chars().any(char::is_control) {
                continue;
            }
            if names.insert(key.to_owned(), plain(name)).is_some() {
                return None;
            }
        }
    }
    Some(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formatting_is_not_a_terminator() {
        assert_eq!(
            untagged(b"Toy\x0e\x01\0\0\0\x02\0\0\0 axe\x0f\0\0\0\0\0").unwrap(),
            b"Toy axe"
        );
        assert_eq!(untagged(b"Toy\x0e\x01\0\0\0\x09\0\0"), None);
        assert_eq!(plus("IID_Toy＋６"), Some(6));
        assert_eq!(plus("IID_Toy＋Ｊ"), None);
    }
    #[test]
    fn local_message_and_truncated_index() {
        let mut b = vec![0; 32];
        b[..10].copy_from_slice(b"MsgStdBn\xff\xfe");
        for (tag, data) in [
            (
                b"LBL1",
                &b"\x01\0\0\0\x01\0\0\0\x0c\0\0\0\x03toy\0\0\0\0"[..],
            ),
            (b"TXT2", &b"\x01\0\0\0\x08\0\0\0Helm\0"[..]),
        ] {
            b.extend(tag);
            b.extend((data.len() as u32).to_le_bytes());
            b.extend([0; 8]);
            b.extend(data);
            b.resize(b.len().next_multiple_of(16), 0);
        }
        assert_eq!(messages(&b).unwrap()["toy"], "Helm");
        b[64] = 1;
        assert!(messages(&b).is_none());
    }
    #[test]
    fn name_follows_the_original_name_field_only() {
        use crate::sheet::tests::{r3, sheet};
        let sheets = Sheets {
            extra: [0; 16],
            sheets: vec![sheet("Toy", vec![r3(Some("R"), "title", 2, &["help"])])],
        };
        let c = Conflict {
            context: Default::default(),
            sheet: "Toy".into(),
            row: "R".into(),
            what: "column".into(),
            options: vec![],
            values: vec![],
            chosen: String::new(),
            picked: false,
        };
        let mut labels = HashMap::from([("help".into(), "Unrelated".into())]);
        assert!(Names::index(&sheets, &labels).choice(&c).name.is_none());
        labels.insert("title".into(), "Copper Hat".into());
        assert_eq!(
            Names::index(&sheets, &labels).choice(&c).name.as_deref(),
            Some("Copper Hat")
        );
    }
    #[test]
    fn keep_both_is_not_a_third_value() {
        let c = Conflict {
            context: Default::default(),
            sheet: "Toy".into(),
            row: "Thing".into(),
            what: "Size".into(),
            options: vec!["A".into(), "B".into(), GAME_VALUE.into(), KEEP_ALL.into()],
            values: vec!["6".into(), "7".into(), "5".into()],
            chosen: "B".into(),
            picked: true,
        };
        let x = Names::default().choice(&c);
        assert_eq!(x.game.as_deref(), Some("5"));
        assert_eq!(x.options[1].1.as_deref(), Some("7"));
        assert_eq!(x.options[2].1, None);
    }
}
