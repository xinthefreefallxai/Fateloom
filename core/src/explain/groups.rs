//! One question per subject and pair of mods. The words for columns and
//! conditions are ours. Names of people, classes and items come from the
//! player's own files at run time. Unknown words stay as the game has them.
use super::{plain, tables::Names};
use crate::{
    folder::Dump,
    merge::{Conflict, GAME_VALUE, KEEP_ALL},
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const COLUMNS: &[(&str, &str)] = &[
    ("体モデル", "outfit"),
    ("容姿", "appearance"),
    ("マスク０", "face mask"),
    ("全身", "full body"),
    ("頭モデル", "head"),
    ("髪モデル", "hair"),
    ("アクセサリ", "accessories"),
    ("体格", "build"),
    ("馬モデル", "mount"),
    ("馬衣装1", "mount's gear"),
    ("馬衣装2", "mount's gear 2"),
    ("右手", "right hand"),
    ("左手", "left hand"),
    ("アニメ", "animations"),
    ("表情アニメ", "facial animations"),
    ("傷マスク", "scars"),
    ("タトゥーマスク", "tattoo"),
    ("肌カラー", "skin colour"),
    ("髪カラー", "hair colour"),
    ("口紅色", "lipstick colour"),
    ("爪色", "nail colour"),
    ("武器色", "weapon colour"),
    ("条件", "when it applies"),
    ("名前", "name"),
    ("ヘルプ", "help text"),
    ("耐久", "uses"),
    ("威力", "might"),
    ("重さ", "weight"),
    ("値段", "price"),
    ("売値", "selling price"),
    ("命中", "hit"),
    ("必殺", "crit"),
    ("内射程", "shortest range"),
    ("外射程", "longest range"),
    ("販売条件", "when it is on sale"),
    ("在庫数", "stock"),
    ("比重", "chance"),
    ("必要数", "amount needed"),
    ("必要アイテム", "item needed"),
    ("種類", "kind"),
    ("引数", "details"),
    ("必要経験", "points needed"),
    ("必要フラグ", "conditions to unlock"),
    ("強制スキル", "fixed skills"),
    ("所持スキル", "skills"),
    ("専用装備", "personal gear"),
    ("力", "strength"),
    ("魔力", "magic"),
    ("技", "skill"),
    ("速さ", "speed"),
    ("幸運", "luck"),
    ("守備", "defence"),
    ("魔防", "resistance"),
    ("魅力", "charm"),
    ("移動", "movement"),
    ("視界", "sight"),
    ("whole row", "the whole entry"),
    ("whole list", "the whole list"),
    ("added row", "a new entry"),
];
const SHEETS: &[(&str, &str, &str)] = &[
    ("アイテム", "Items", "item"),
    ("個人", "Characters", "character"),
    ("兵種", "Classes", "class"),
    ("スキル", "Skills", "skill"),
    ("店", "Shops", "shop entry"),
    ("抽選", "Random finds", "entry"),
    ("スカウト", "Recruiting", "entry"),
    ("経験値", "Points per level", "level"),
    ("変数", "Unlock conditions", "condition"),
    ("配置", "Who stands where", "place"),
    ("タイムライン", "Story timeline", "list"),
];
const WHEN: &[(&str, &str)] = &[
    ("男", "male"),
    ("女", "female"),
    ("1部", "Part 1"),
    ("2部", "Part 2"),
    ("3部", "Part 3"),
    ("拠点", "at the base"),
    ("デモ", "in cutscenes"),
    ("劇場", "in the theatre"),
    ("デフォルト衣装", "in the default outfit"),
    ("ダンジョン", "in dungeons"),
    ("GMAP", "on the world map"),
    ("食堂", "in the dining hall"),
    ("JID_無職", "without a class"),
];

pub fn column(c: &str) -> String {
    let base = c.split(" (column ").next().unwrap_or(c);
    COLUMNS
        .iter()
        .find(|x| x.0 == base)
        .map_or_else(|| plain(c), |x| x.1.into())
}

/// PID_, JID_, IID_ and SID_ names, from the game's own text.
#[derive(Default)]
pub struct Ids(HashMap<String, String>);
impl Ids {
    pub fn read(dump: &Dump, language: &str) -> Self {
        let mut ids = HashMap::new();
        for t in ["Person", "Job", "Item", "Skill"] {
            for suffix in crate::order::SUFFIXES {
                let path = format!("GameData/{t}{suffix}.bin");
                if dump.find(&path).is_none() {
                    continue;
                }
                for ((_, row), name) in Names::read(dump, &path, language).named() {
                    if ["IID_", "PID_", "JID_", "SID_"]
                        .iter()
                        .any(|p| row.starts_with(p))
                    {
                        let entry = ids.entry(row.clone()).or_insert_with(|| name.to_owned());
                        if entry != name {
                            entry.clear()
                        }
                    }
                }
            }
        }
        ids.retain(|_, n| !n.is_empty());
        Self(ids)
    }
    pub fn name(&self, id: &str) -> Option<&str> {
        self.0
            .get(id)
            .or_else(|| self.0.get(&format!("PID_{}", id.strip_prefix("AID_")?)))
            .map(String::as_str)
    }
}
fn inside(row: &str) -> Option<&str> {
    row.rsplit_once(" (").and_then(|x| x.1.strip_suffix(')'))
}

use super::{OptionText, Question, State};
use crate::{
    folder::{FolderReport, Outcome, SavedPick},
    merge::Context,
};
pub struct TableQuestion {
    pub question: Question<Vec<SavedPick>>,
    /// One key for every underlying choice, including a mixed selection.
    pub picks: Vec<SavedPick>,
    /// Additional checked row options shown only when expanded.
    pub extra: Vec<OptionText<Vec<SavedPick>>>,
}

pub fn table_winners(report: &FolderReport, wanted: &[SavedPick]) -> bool {
    if wanted.is_empty() { return true; }
    let conflicts = report.conflicts();
    let donors = std::cell::OnceCell::new();
    wanted.iter().all(|key| match conflicts.get(&key.key()) {
        Some(c) => c.chosen == key.choice && c.picked,
        None => donors.get_or_init(|| report.donors()).contains(&(key.key(), key.choice.as_str())),
    })
}

fn get<'a>(c: &'a Conflict, m: &str) -> Option<&'a str> {
    c.values
        .get(c.options.iter().position(|n| n == m)?)
        .map(String::as_str)
}
fn compact(v: &str) -> String {
    match v.trim() {
        "" | "[]" | "(empty)" | "(none)" => "none".into(),
        s => super::shorten(s, 90),
    }
}
fn price(items: &[&Conflict], original: bool) -> String {
    let mut fields: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for c in items {
        let Context::Linked(row) = &c.context else {
            continue;
        };
        for (col, base, merged) in row {
            let s = if original { base } else { merged };
            fields.entry(col.clone()).or_default().insert(s.clone());
        }
    }
    let values = |col: &str| {
        fields
            .get(col)
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect::<Vec<_>>()
    };
    let numbers = range(&values("必要数"));
    let item = values("必要アイテム");
    let mut out = if !item.is_empty() && item.iter().all(|s| compact(s) == "none") {
        format!("no item, amount {numbers}")
    } else if !item.is_empty() && item.iter().all(|s| compact(s) != "none") {
        format!("{numbers} of an item")
    } else {
        format!("amount {numbers}")
    };
    for key in ["種類", "必要アイテム", "引数"] {
        if items.iter().any(|c| c.what == key) {
            out.push_str(&format!(", {} {}", column(key), range(&values(key))))
        }
    }
    out
}

fn range(v: &[&str]) -> String {
    let nums: Option<Vec<i64>> = v.iter().map(|n| n.parse().ok()).collect();
    if let Some((a, b)) = nums
        .as_ref()
        .and_then(|v| Some((v.iter().min()?, v.iter().max()?)))
    {
        return if a == b {
            a.to_string()
        } else {
            format!("{a} to {b}")
        };
    }
    let set = v.iter().map(|s| compact(s)).collect::<BTreeSet<_>>();
    if set.is_empty() {
        return "not specified".into();
    }
    let mut text = set.iter().take(3).cloned().collect::<Vec<_>>().join(" or ");
    if set.len() > 3 {
        text.push_str(&format!(" and {} more", set.len() - 3))
    }
    text
}

fn meaning(c: &Conflict, m: &str, ids: &Ids) -> (String, String) {
    let Some(i) = c.options.iter().position(|n| n == m) else {
        return (String::new(), String::new());
    };
    let v = get(c, m).unwrap_or("");
    if matches!(c.what.as_str(), "条件" | "販売条件" | "必要フラグ") {
        let words = v
            .split(", ")
            .map(|s| {
                let s = s.trim_matches(['[', ']']);
                let (prefix, s) = s.strip_prefix('!').map_or(("", s), |s| ("not ", s));
                let text = WHEN
                    .iter()
                    .find(|p| p.0 == s)
                    .map(|p| p.1)
                    .or_else(|| ids.name(s))
                    .unwrap_or(s);
                format!("{prefix}{text}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        return (compact(&words), String::new());
    }
    match &c.context {
        Context::Lists(lists) => {
            let (n, lost) = &lists[i];
            return (
                format!(
                    "{} list of {n} rows.",
                    if m == GAME_VALUE { "The game's" } else { "Its" }
                ),
                format!(
                    "The changes of {} to this list are lost.",
                    lost.iter()
                        .map(|m| plain(m))
                        .collect::<Vec<_>>()
                        .join(" and ")
                ),
            );
        }
        Context::Rows(cols) if !cols.is_empty() && v != "removes the row" => {
            let s = cols
                .iter()
                .filter_map(|(col, base, vs)| {
                    let val = vs.get(i)?.as_ref()?;
                    if base.as_ref() == Some(val) && !c.options.iter().any(|n| n == GAME_VALUE) {
                        return None;
                    }
                    let change = if let Some(b) = base {
                        format!("{} to {}", compact(b), compact(val))
                    } else {
                        compact(val)
                    };
                    Some(format!("{} {change}", column(col)))
                })
                .collect::<Vec<_>>()
                .join(", ");
            if !s.is_empty() {
                return (s, String::new());
            }
        }
        _ => (),
    }
    (
        ids.name(v).map_or_else(|| compact(v), str::to_owned),
        String::new(),
    )
}

// If a long value or two identical ranges hide the difference, show
// the first differing row and the words around the difference.
fn distinct(items: &[&Conflict], options: &mut [OptionText<Vec<SavedPick>>]) {
    for i in 0..options.len() {
        if let Some(j) = (i + 1..options.len())
            .find(|&j| options[j].effect == options[i].effect && options[j].cost == options[i].cost)
        {
            if let Some((c, a, b)) = items.iter().find_map(|c| {
                let a = get(c, &options[i].name)?;
                let b = get(c, &options[j].name)?;
                (a != b).then_some((c, a, b))
            }) {
                let skip = a
                    .chars()
                    .zip(b.chars())
                    .take_while(|(x, y)| x == y)
                    .count()
                    .saturating_sub(12);
                for (k, s) in [(i, a), (j, b)] {
                    let part = compact(&s.chars().skip(skip).take(65).collect::<String>());
                    options[k]
                        .effect
                        .push_str(&format!(" For {} — {part}", plain(&c.row)));
                }
            }
        }
    }
}

// The loader tests alternatives in order, with all the terms in each
// alternative required (main 131072, 0x7f7160–0x7f74b0). Never flatten
// these into one list of conditions. A negative term is not the subject.
fn condition(ids: &Ids, t: &str) -> String {
    let (prefix, s) = t.strip_prefix('!').map_or(("", t), |s| ("not ", s));
    let label = WHEN
        .iter()
        .find(|p| p.0 == s)
        .map(|p| p.1)
        .or_else(|| ids.name(s))
        .unwrap_or(s);
    format!("{prefix}{}", plain(label))
}
fn audience(ids: &Ids, t: &Names, c: &Conflict) -> String {
    let first = inside(&c.row).unwrap_or(&c.row);
    let who = t
        .when(&c.sheet, &c.row)
        .into_iter()
        .flatten()
        .flatten()
        .find(|s| s.starts_with("AID_") || s.starts_with("PID_"))
        .map(String::as_str)
        .unwrap_or(first);
    ids.name(who)
        .or_else(|| ids.name(&format!("PID_{who}")))
        .unwrap_or(who)
        .to_owned()
}

type Rows<'a> = Vec<(&'a String, &'a Conflict)>;
// A character can appear in costume, event and other rows. Group a
// shared model across those rows, but don't tie unrelated looks together
// merely because the two same mods supplied them.
fn looks<'a>(rows: Rows<'a>, tables: &HashMap<String, Names>, ids: &Ids) -> Vec<Rows<'a>> {
    let mut by = BTreeMap::<String, Rows>::new();
    for (p, c) in rows {
        by.entry(audience(ids, &tables[p], c))
            .or_default()
            .push((p, c));
    }
    let mut groups: Vec<(BTreeSet<(&str, &str, &str)>, Rows)> = vec![];
    for (_, mut rows) in by {
        let mut models: BTreeSet<_> = rows
            .iter()
            .flat_map(|(_, c)| {
                c.options
                    .iter()
                    .zip(&c.values)
                    .filter(|(m, v)| {
                        m.as_str() != GAME_VALUE
                            && v.chars().filter(char::is_ascii_digit).count() >= 2
                            && matches!(
                                c.what.as_str(),
                                "頭モデル" | "体モデル" | "髪モデル" | "アクセサリ"
                            )
                    })
                    .map(|(m, v)| (m.as_str(), c.what.as_str(), v.as_str()))
            })
            .collect();
        let mut i = 0;
        while i < groups.len() {
            if !models.is_disjoint(&groups[i].0) {
                let (keys, other) = groups.remove(i);
                models.extend(keys);
                rows.extend(other);
            } else {
                i += 1
            }
        }
        groups.push((models, rows));
    }
    groups.into_iter().map(|(_, v)| v).collect()
}

pub struct TableReport {
    pub questions: Vec<TableQuestion>,
    pub look_warnings: Vec<crate::order::looks::Reach>,
    /// Localized pair data for the expanded view, even when summarized.
    pub look_details: Vec<crate::order::looks::Note>,
    /// Includes order decisions for overlapping additions, once each.
    pub notes: Vec<String>,
}

/// Names depend on the original dump and language, never on a player's answer.
/// Use a new cache for each read.
#[derive(Default)]
pub struct TableLabels {
    tables: HashMap<String, Names>,
    ids: Option<Ids>,
    checked: HashMap<Vec<String>, bool>,
}

impl TableLabels {
    pub(crate) fn localize(
        &mut self,
        dump: &Dump,
        notes: &mut [crate::order::looks::Note],
        warnings: &mut [crate::order::looks::Reach],
    ) {
        if !notes.is_empty() || !warnings.is_empty() {
            let ids = self.ids.get_or_insert_with(|| Ids::read(dump, "USen"));
            Names::label_looks(ids, notes, warnings);
        }
    }
}

pub fn table_report(
    dump: &Dump,
    report: &FolderReport,
    language: &str,
    again: &dyn Fn(&[SavedPick]) -> Result<FolderReport, String>,
) -> TableReport {
    table_page(
        dump,
        report,
        language,
        again,
        &mut TableLabels::default(),
        None,
        &|| false,
    )
}

/// Refresh the questions for one family and the notes for the whole preview.
pub fn table_page(
    dump: &Dump,
    report: &FolderReport,
    language: &str,
    again: &dyn Fn(&[SavedPick]) -> Result<FolderReport, String>,
    labels: &mut TableLabels,
    family: Option<&str>,
    cancelled: &dyn Fn() -> bool,
) -> TableReport {
    let mut seen: BTreeSet<_> = report
        .look_warnings
        .iter()
        .map(ToString::to_string)
        .chain(report.look_notes.iter().map(ToString::to_string))
        .collect();
    let mut notes: Vec<_> = report
        .notes
        .iter()
        .filter(|s| seen.insert((*s).clone()))
        .cloned()
        .collect();
    let mut look_details = report.look_details.clone();
    let mut look_warnings = report.look_warnings.clone();
    if language != "USen" {
        look_warnings.clone_from(&report.look_original_warnings);
        Names::localize_looks(dump, language, &mut look_details, &mut look_warnings);
    }
    if look_details.is_empty() {
        look_details.clone_from(&report.look_notes);
    }
    if look_details.len() <= 10 {
        notes.extend(look_details.iter().map(ToString::to_string));
    }
    let mut questions = questions_in(dump, report, language, again, labels, family, cancelled);
    questions.append(&mut super::files::questions(report, language));
    TableReport {
        questions,
        look_warnings,
        look_details,
        notes,
    }
}

/// Re-run the real merge with this group's changes over the current
/// choices. A callback error or a missing winner removes just that option.
pub fn table_questions(
    dump: &Dump,
    report: &FolderReport,
    language: &str,
    again: &dyn Fn(&[SavedPick]) -> Result<FolderReport, String>,
) -> Vec<TableQuestion> {
    let mut questions = questions_in(
        dump,
        report,
        language,
        again,
        &mut TableLabels::default(),
        None,
        &|| false,
    );
    questions.append(&mut super::files::questions(report, language));
    questions
}

fn questions_in(
    dump: &Dump,
    report: &FolderReport,
    language: &str,
    again: &dyn Fn(&[SavedPick]) -> Result<FolderReport, String>,
    labels: &mut TableLabels,
    family: Option<&str>,
    cancelled: &dyn Fn() -> bool,
) -> Vec<TableQuestion> {
    let mut grouped = BTreeMap::new();
    for f in &report.files {
        // texts, layouts and whole files have questions of their own (files.rs)
        if crate::assets::kind(&f.path).is_some() {
            continue;
        }
        if family.is_some_and(|p| !crate::order::trials::same_family(&f.path, p)) {
            continue;
        }
        let Outcome::Merged { conflicts } = &f.outcome else {
            continue;
        };
        if conflicts.is_empty() {
            continue;
        }
        labels
            .tables
            .entry(f.path.clone())
            .or_insert_with(|| Names::read(dump, &f.path, language));
        for c in conflicts {
            let family = crate::order::family(&f.path).0.to_lowercase();
            let key = if c.sheet == "スカウト"
                && matches!(c.what.as_str(), "種類" | "必要アイテム" | "必要数" | "引数")
            {
                "the price".to_string()
            } else if c.sheet == "アセットテーブル" {
                "look".into()
            } else if c.what == "whole list" {
                format!("{} / {}", c.row, c.what)
            } else {
                c.what.clone()
            };
            let mods = c
                .options
                .iter()
                .filter(|m| m.as_str() != KEEP_ALL && m.as_str() != GAME_VALUE)
                .cloned()
                .collect::<BTreeSet<_>>();
            grouped
                .entry((family, &c.sheet, key, mods))
                .or_insert_with(Vec::new)
                .push((&f.path, c));
        }
    }
    if grouped.is_empty() {
        return vec![];
    }
    let tables = &labels.tables;
    let ids = labels.ids.get_or_insert_with(|| Ids::read(dump, language));
    let mut out = vec![];
    for ((_, sheet, key, mods), rows) in grouped {
        let sets = if key == "look" {
            looks(rows, tables, ids)
        } else {
            vec![rows]
        };
        for rows in sets {
            let cs: Vec<_> = rows.iter().map(|r| r.1).collect();
            let row_count = rows
                .iter()
                .map(|(path, c)| (path, &c.row))
                .collect::<BTreeSet<_>>()
                .len();
            let mut examples = vec![];
            let mut seen = BTreeMap::<_, BTreeSet<_>>::new();
            for &(path, c) in &rows {
                if let Some(n) = tables[path].choice(c).name {
                    seen.entry(n).or_default().insert(&c.row);
                }
            }
            let mut cols = BTreeMap::new();
            for &(path, c) in &rows {
                let mut label = if key == "look" {
                    audience(&ids, &tables[path], c)
                } else {
                    row(&tables[path], &ids, c)
                };
                if seen.get(&label).is_some_and(|rs| rs.len() > 1) {
                    label.push_str(&format!(" ({})", plain(&c.row)))
                }
                if !examples.contains(&label) {
                    examples.push(label)
                }
                *cols.entry(&c.what).or_insert(0usize) += 1;
            }
            if key == "look" || key == "the price" {
                examples.sort_by_key(|n| !ids.0.values().any(|v| n == v));
                let named = examples
                    .iter()
                    .filter(|n| ids.0.values().any(|v| n == &v))
                    .count();
                if named > 0 {
                    examples.truncate(named);
                }
            }
            let sample = examples
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(if key == "look" { " and " } else { ", " });
            let mut parts = cols.into_iter().collect::<Vec<_>>();
            parts.sort_by_key(|p| std::cmp::Reverse(p.1));
            let title = SHEETS
                .iter()
                .find(|s| s.0 == sheet)
                .map_or(sheet.as_str(), |s| s.1);
            let subject = if key == "look" {
                let parts = parts
                    .iter()
                    .map(|(k, n)| format!("{} ({n})", column(k)))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "The look of {sample} — {} values in {row_count} rows. They differ in {parts}.",
                    rows.len()
                )
            } else if cs[0].what == "whole list" {
                format!(
                "{title} / {} — Fateloom can't match these rows safely, so one whole list is used.",
                plain(&cs[0].row)
            )
            } else {
                format!(
                    "{title} / {} — {}{}",
                    column(&key),
                    if row_count > 1 {
                        format!("{row_count} entries, including ")
                    } else {
                        String::new()
                    },
                    sample
                )
            };
            let mut q = Question::new(State::Choice, subject);
            let picks = rows
                .iter()
                .map(|(path, c)| SavedPick {
                    path: (*path).clone(),
                    sheet: c.sheet.clone(),
                    row: c.row.clone(),
                    what: c.what.clone(),
                    choice: c.chosen.clone(),
                })
                .collect::<Vec<_>>();
            q.by_load_order = cs.iter().all(|c| !c.picked);
            q.current = Some(if picks.iter().all(|p| p.choice == picks[0].choice) {
                picks[0].choice.clone()
            } else {
                "mixed choices".into()
            });
            let mut extra = vec![];
            for m in mods
                .iter()
                .map(String::as_str)
                .chain([GAME_VALUE, KEEP_ALL])
            {
                if !cs.iter().all(|c| c.options.iter().any(|o| o == m)) {
                    continue;
                }
                let mut delta = picks.clone();
                for p in &mut delta {
                    p.choice = m.into()
                }
                if cancelled() {
                    return vec![];
                }
                let trial = || report.trials.check(&delta).unwrap_or_else(|| again(&delta));
                // Prices need the actual resulting linked values. Other options
                // only need the prior pass/fail result for these exact inputs.
                let test = if key == "the price" {
                    let Ok(test) = trial() else { continue };
                    if !table_winners(&test, &delta) {
                        continue;
                    }
                    Some(test)
                } else {
                    if labels.checked.len() >= 256 {
                        labels.checked.clear();
                    }
                    let id = report.trials.option_key(&delta);
                    if !*labels
                        .checked
                        .entry(id)
                        .or_insert_with(|| trial().is_ok_and(|t| table_winners(&t, &delta)))
                    {
                        continue;
                    }
                    None
                };
                let (effect, cost) = if m == KEEP_ALL {
                    let versions = cs
                        .iter()
                        .map(|c| {
                            c.options
                                .iter()
                                .zip(&c.values)
                                .filter(|(m, _)| m.as_str() != GAME_VALUE)
                                .map(|(_, v)| v)
                                .collect::<BTreeSet<_>>()
                                .len()
                        })
                        .collect::<BTreeSet<_>>();
                    let how = if rows.len() == 1 && versions.len() == 1 {
                        let n = versions.first().unwrap();
                        if *n == 2 {
                            "Keep both versions, as 2 rows".into()
                        } else {
                            format!("Keep all {n} versions, as {n} rows")
                        }
                    } else {
                        "Keep distinct versions as additional rows".into()
                    };
                    (how, String::new())
                } else if let Some(test) = test {
                    // Read the actual outcome, including every undisputed edit.
                    // Identical row keys in other parts can have different prices.
                    let actual = test
                        .files
                        .iter()
                        .filter_map(|f| match &f.outcome {
                            Outcome::Merged { conflicts } => Some((&f.path, conflicts)),
                            _ => None,
                        })
                        .flat_map(|(path, conflicts)| {
                            conflicts
                                .iter()
                                .filter(|c| {
                                    delta
                                        .iter()
                                        .any(|k| k.fits(path, &c.sheet, &c.row, &c.what))
                                })
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>();
                    (price(&actual, false), String::new())
                } else if cs.len() == 1 {
                    meaning(cs[0], m, &ids)
                } else {
                    let effect = parts
                        .iter()
                        .map(|(k, _)| {
                            let vs = cs
                                .iter()
                                .filter(|c| &c.what == *k)
                                .map(|c| meaning(c, m, &ids).0)
                                .collect::<Vec<_>>();
                            let text = range(&vs.iter().map(String::as_str).collect::<Vec<_>>());
                            if parts.len() > 1 {
                                format!("{} {text}", column(k))
                            } else {
                                text
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    (effect, String::new())
                };
                let o = OptionText {
                    name: m.into(),
                    effect,
                    cost,
                    apply: delta,
                };
                if m == KEEP_ALL || m == GAME_VALUE && key == "the price" {
                    extra.push(o)
                } else {
                    q.options.push(o)
                }
            }
            if key == "the price" {
                q.subject
                    .push_str(&format!(". The game asks for {}.", price(&cs, true)))
            }
            if key == "look" {
                q.reason="When several looks match, the last one to set each part wins. Other parts stay as they were.".into();
            }
            distinct(&cs, &mut q.options);
            for &(path, c) in &rows {
                if let Some(alts) = tables[path].when(&c.sheet, &c.row) {
                    let text = alts
                        .iter()
                        .map(|ts| {
                            ts.iter()
                                .map(|t| condition(&ids, t))
                                .collect::<Vec<_>>()
                                .join(" and ")
                        })
                        .collect::<Vec<_>>()
                        .join(" or ");
                    if !text.is_empty() {
                        q.details.push(format!("Applies for {text}"))
                    }
                }
                let name = tables[path]
                    .choice(c)
                    .name
                    .map(|n| format!("{} ({})", plain(&n), plain(&c.row)))
                    .unwrap_or_else(|| plain(&c.row));
                let text = c
                    .options
                    .iter()
                    .zip(&c.values)
                    .map(|(m, v)| format!("{} = {}", plain(m), super::shorten(v, v.len())))
                    .collect::<Vec<_>>()
                    .join(" / ");
                q.details
                    .push(format!("{name} — {} — {text}", column(&c.what)));
                q.details.push(format!(
                    "--pick \"{}|{}|{}|{}={}\"",
                    path, c.sheet, c.row, c.what, c.chosen
                ));
            }
            if q.options.len() < 2 {
                q.state = if q.options.is_empty() {
                    State::Unchecked
                } else {
                    State::Fixed
                };
                q.reason="No other group choice passed the merge check. See --details for individual changes.".into();
            }
            out.push(TableQuestion {
                question: q,
                picks,
                extra,
            });
        }
    }
    out
}

fn row(names: &Names, ids: &Ids, c: &Conflict) -> String {
    if let Some(n) = names.choice(c).name {
        return plain(&n);
    }
    if let Some(n) = c.row.strip_prefix("EID_支援レベル row ") {
        return format!("support level {n}");
    }
    if let Some(n) = c.row.strip_prefix("EID_ユニットレベル row ") {
        return format!("level {n}");
    }
    let t = inside(&c.row).unwrap_or(&c.row);
    ids.name(t).map(str::to_owned).unwrap_or_else(|| plain(t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder::FileClash;
    fn conflict(sheet: &str, row: &str, what: &str) -> Conflict {
        Conflict {
            sheet: sheet.into(),
            row: row.into(),
            what: what.into(),
            chosen: "Blue".into(),
            picked: false,
            options: vec![
                "Blue".into(),
                "Gold".into(),
                GAME_VALUE.into(),
                KEEP_ALL.into(),
            ],
            values: vec!["1".into(), "30".into(), "5".into()],
            context: Context::Cell,
        }
    }
    fn questions(cs: &[(&str, Conflict)]) -> Vec<TableQuestion> {
        let preview = |p: &[SavedPick]| {
            let mut r = FolderReport::default();
            for (path, c) in cs {
                let mut c = c.clone();
                if let Some(key) = p.iter().find(|k| k.fits(path, &c.sheet, &c.row, &c.what)) {
                    c.chosen = key.choice.clone();
                    c.picked = true;
                    if let Context::Linked(fields) = &mut c.context {
                        for (col, base, v) in fields {
                            if *col == c.what {
                                *v = if key.choice == GAME_VALUE {
                                    base.clone()
                                } else if key.choice == "Gold" {
                                    "30".into()
                                } else {
                                    "1".into()
                                };
                            }
                        }
                    }
                }
                r.files.push(FileClash {
                    path: path.to_string(),
                    mods: vec!["Blue".into(), "Gold".into()],
                    outcome: Outcome::Merged { conflicts: vec![c] },
                });
            }
            Ok(r)
        };
        table_questions(
            &Dump::one(std::path::Path::new(".")),
            &preview(&[]).unwrap(),
            "USen",
            &preview,
        )
    }
    #[test]
    fn appearance_notes_use_the_questions_column_names() {
        for (code, label) in [
            ("容姿", "appearance"),
            ("マスク０", "face mask"),
            ("全身", "full body"),
            ("口紅色", "lipstick colour"),
        ] {
            assert_eq!(Names::look_column(code), label);
            assert_eq!(column(code), label);
        }
        assert_eq!(Names::look_column("column 56"), "appearance");
    }

    #[test]
    fn outfit_columns_stay_together() {
        let q = questions(&[
            (
                "GameData/Toy.bin",
                conflict("アセットテーブル", "row 1 (AID_Toy)", "髪モデル"),
            ),
            (
                "GameData/Toy.bin",
                conflict("アセットテーブル", "row 2 (AID_Toy)", "頭モデル"),
            ),
        ]);
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].picks.len(), 2);
        assert!(q[0].question.subject.contains("hair"));
        assert_eq!(q[0].extra[0].name, KEEP_ALL);
    }
    #[test]
    fn separate_characters_and_late_looks() {
        let q = questions(&[
            (
                "GameData/Toy.bin",
                conflict("アセットテーブル", "row 1 (AID_Toy)", "髪モデル"),
            ),
            (
                "GameData/Toy.bin",
                conflict("アセットテーブル", "row 2 (AID_Hat)", "頭モデル"),
            ),
        ]);
        assert_eq!(q.len(), 2);
        let mut r = FolderReport::default();
        let w = crate::order::looks::Reach {
            name: "Toy".into(),
            count: 1,
            examples: vec!["hair".into()],
            overridden_mods: BTreeSet::from(["Hat".into()]),
        };
        r.notes = vec![
            w.to_string(),
            "Hat applies last.".into(),
            "Hat applies last.".into(),
        ];
        r.look_warnings.push(w);
        let result = table_report(
            &Dump::one(std::path::Path::new(".")),
            &r,
            "USen",
            &|_| unreachable!(),
        );
        assert_eq!(result.notes, ["Hat applies last."]);
        assert_eq!(result.look_warnings.len(), 1);
        assert_eq!(condition(&Ids::default(), "!女"), "not female");
    }
    #[test]
    fn uses_span_parts_and_preserve_the_keys() {
        let q = questions(&[
            ("GameData/Toy.bin", conflict("アイテム", "K", "耐久")),
            ("GameData/Toy_P1.bin", conflict("アイテム", "K|", "耐久")),
        ]);
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].question.options[0].apply.len(), 2);
        assert!(q[0].question.subject.contains("uses"));
        assert!(q[0].question.details.iter().any(|t| t.contains("K||")));
    }
    #[test]
    fn recruiting_includes_the_undisputed_removed_item() {
        let mut c = conflict("スカウト", "Toy", "必要数");
        c.context = Context::Linked(vec![
            ("必要数".into(), "5".into(), "1".into()),
            ("必要アイテム".into(), "Apple".into(), "(empty)".into()),
        ]);
        let q = questions(&[("GameData/Toy.bin", c)]);
        assert!(q[0].question.subject.contains("5 of an item"));
        assert_eq!(q[0].question.options[1].effect, "no item, amount 30");
        assert_eq!(q[0].extra[0].effect, "no item, amount 5");
        assert!(q[0]
            .question
            .options
            .iter()
            .all(|o| o.effect.contains("no item")));
    }
    #[test]
    fn support_levels_are_one_range() {
        let a = conflict("経験値", "EID_支援レベル row 2", "必要経験");
        let mut b = conflict("経験値", "EID_支援レベル row 3", "必要経験");
        b.values[1] = "60".into();
        let q = questions(&[("GameData/Toy.bin", a), ("GameData/Toy.bin", b)]);
        assert!(q[0].question.subject.contains("support level 2"));
        assert_eq!(q[0].question.options[1].effect, "30 to 60");
    }
    #[test]
    fn same_summary_needs_a_difference_and_keep_all_counts_distinct_values() {
        let mut a = conflict("Toy", "K", "cost");
        a.values[0] = format!("{} red", "x".repeat(300));
        a.values[1] = format!("{} blue", "x".repeat(300));
        a.options.insert(2, "Green".into());
        a.values.insert(2, "green".into());
        let q = questions(&[("GameData/Toy.bin", a)]);
        assert!(q[0].extra[0].effect.contains("3 rows"));
        assert_ne!(
            q[0].question.options[0].effect,
            q[0].question.options[1].effect
        );
    }
}
