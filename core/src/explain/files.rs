//! Questions about texts, menu layouts and files only one mod can supply. Every answer stands by itself, so none needs a trial.
use super::{plain, shorten, OptionText, Question, State, TableQuestion};
use crate::{
    assets::{self, Kind},
    folder::{FolderReport, Outcome, SavedPick},
    merge::{Conflict, GAME_VALUE},
};
use std::collections::{BTreeMap, BTreeSet};

type Rows<'a> = Vec<(&'a str, &'a Conflict)>;

/// What a file is to a player, by the game's folders and file types: one of them, and several.
fn sort(path: &str) -> (&'static str, &'static str) {
    let p = path.to_ascii_lowercase();
    let end = |e: &[&str]| e.iter().any(|e| p.ends_with(e) || p.ends_with(&format!("{e}.zst")));
    if end(&[".opus", ".lips"]) || p.starts_with("sound/") {
        ("voice line or sound", "voice lines and sounds")
    } else if p.starts_with("animation/") {
        ("animation", "animations")
    } else if p.starts_with("script/") {
        ("map script", "map scripts")
    } else if p.starts_with("map/") {
        ("part of a map", "parts of maps")
    } else if p.starts_with("effect/") {
        ("effect", "effects")
    } else if p.starts_with("movie/") {
        ("movie", "movies")
    } else if p.starts_with("font/") {
        ("font", "fonts")
    } else if end(&[".bfres", ".matb"]) {
        ("model", "models")
    } else if end(&[".bntx", ".atlas", ".skel", ".spdb"]) {
        ("picture", "pictures")
    } else {
        ("file", "files")
    }
}

/// "Msg/USen/Item.msbt.zst" → "Item".
fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.split('.').next().unwrap_or(name)
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub(super) fn questions(report: &FolderReport, language: &str) -> Vec<TableQuestion> {
    let mut grouped = BTreeMap::<_, Rows>::new();
    for f in &report.files {
        let (Some(kind), Outcome::Merged { conflicts }) = (assets::kind(&f.path), &f.outcome) else { continue };
        for c in conflicts {
            // one question for a text in every language, for a layout, and for one sort of files
            let what = match (c.sheet.as_str(), kind) {
                (assets::FILES, _) => sort(&f.path).1.to_owned(),
                (_, Kind::Text) => stem(&f.path).to_lowercase(),
                _ => f.path.to_lowercase(),
            };
            let mods: BTreeSet<&String> = c.options.iter().filter(|m| *m != GAME_VALUE).collect();
            grouped.entry((c.sheet.as_str(), c.what.as_str(), what, mods)).or_default().push((&f.path, c));
        }
    }
    // A translation pack can overlap hundreds of files. Keep separate questions for small sets.
    let mut sizes = BTreeMap::new();
    for (sheet, what, _, mods) in grouped.keys() {
        if *sheet == assets::TEXT {
            *sizes.entry((*what, mods.clone())).or_insert(0usize) += 1;
        }
    }
    let mut cards = BTreeMap::<_, Rows>::new();
    for ((sheet, what, mut title, mods), rows) in grouped {
        if sheet == assets::TEXT && sizes[&(what, mods.clone())] > 12 {
            title.clear();
        }
        cards.entry((sheet, what, title, mods)).or_default().extend(rows);
    }
    cards.into_iter().map(|((sheet, what, ..), rows)| question(sheet, what, rows, language)).collect()
}

fn question(sheet: &str, what: &str, mut rows: Rows, language: &str) -> TableQuestion {
    // the player's language first, for the examples
    let mine = format!("/{}/", language.to_ascii_lowercase());
    rows.sort_by_key(|(p, _)| !p.to_ascii_lowercase().contains(&mine));
    let (path, first) = rows[0];
    let places: BTreeSet<_> = rows.iter().map(|(p, c)| (stem(p).to_ascii_lowercase(), c.row.as_str())).collect();
    let files: BTreeSet<&str> = rows.iter().map(|(p, _)| *p).collect();
    let folders: BTreeSet<_> = files.iter().filter_map(|p| p.split('/').nth(1)).collect();
    let languages = if sheet == assets::TEXT && !folders.iter().any(|l| l.eq_ignore_ascii_case(language)) && !folders.is_empty() {
        format!(" in {}", folders.iter().copied().collect::<Vec<_>>().join(", "))
    } else if folders.len() > 1 { format!(" in {} languages", folders.len()) } else { String::new() };
    let stems: BTreeSet<_> = files.iter().map(|p| stem(p).to_ascii_lowercase()).collect();
    let title = if stems.len() > 1 { format!("{} files", stems.len()) } else { stem(path).to_owned() };
    let several = places.len() > 1;
    let texts = count(places.len(), "text", "texts");
    let subject = match (sheet, what) {
        (assets::TEXT, assets::TEXT) => format!("Texts / {title} — {texts}{languages}"),
        (assets::TEXT, _) => format!("Texts / {title} — voice and display settings of {texts}{languages}"),
        (assets::ARCHIVE, _) => format!("Menu layout / {} — {}", stem(path), count(places.len(), "screen or picture", "screens and pictures")),
        _ => {
            let (one, many) = sort(path);
            let which = if files.len() == 1 {
                if first.row == assets::WHOLE { format!(" ({})", stem(path)) } else { format!(" ({}.{})", stem(path), first.row) }
            } else { String::new() };
            format!("{}{which} — only one mod’s can be used", count(files.len(), one, many))
        }
    };
    let mut q = Question::new(State::Choice, subject);
    let picks: Vec<SavedPick> = rows
        .iter()
        .map(|(p, c)| SavedPick { path: (*p).into(), sheet: c.sheet.clone(), row: c.row.clone(), what: c.what.clone(), choice: c.chosen.clone() })
        .collect();
    q.by_load_order = rows.iter().any(|(_, c)| !c.picked);
    q.current = Some(if picks.iter().all(|p| p.choice == picks[0].choice) { picks[0].choice.clone() } else { "mixed choices".into() });
    for (i, m) in first.options.iter().enumerate() {
        // a text the game doesn't have offers no way back to it
        if !rows.iter().all(|(_, c)| c.options.contains(m)) {
            continue;
        }
        let game = m == GAME_VALUE;
        let effect = match (sheet, what) {
            (assets::TEXT, assets::TEXT) => {
                let words = shorten(&first.values[i], 90);
                let words = if words.is_empty() { "no text".into() } else { format!("“{words}”") };
                if several { format!("For one of them: {words}") } else { words }
            }
            (assets::FILES, _) if files.len() == 1 => format!("Use {}.", first.values[i]),
            _ if game => "As in the game.".into(),
            _ => if several || files.len() > 1 { "Use its versions." } else { "Use its version." }.into(),
        };
        let mut apply = picks.clone();
        apply.iter_mut().for_each(|p| p.choice.clone_from(m));
        q.options.push(OptionText { name: m.clone(), effect, cost: String::new(), apply });
    }
    for (p, c) in &rows {
        let values = c.options.iter().zip(&c.values).map(|(m, v)| format!("{} = {}", plain(m), plain(v))).collect::<Vec<_>>().join(" / ");
        let place = if sheet == assets::FILES { String::new() } else { format!(" — {}", plain(&c.row)) };
        q.details.push(format!("{p}{place} — {values}"));
        q.details.push(format!("--pick \"{p}|{}|{}|{}={}\"", c.sheet, c.row, c.what, c.chosen));
    }
    TableQuestion { question: q, picks, extra: vec![] }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{folder::FileClash, merge::Context};

    fn clash(path: &str, sheet: &str, row: &str, what: &str, values: [&str; 3]) -> FileClash {
        let options = ["Mist", "Rain", GAME_VALUE].map(str::to_owned).to_vec();
        let c = Conflict { sheet: sheet.into(), row: row.into(), what: what.into(), chosen: "Mist".into(), options, values: values.map(str::to_owned).to_vec(), context: Context::Cell, picked: false };
        FileClash { path: path.into(), mods: vec![], outcome: Outcome::Merged { conflicts: vec![c] } }
    }

    #[test]
    fn a_text_in_all_languages_is_one_question_and_shows_the_words() {
        let t = |l: &str, v| clash(&format!("Msg/{l}/Item.msbt.zst"), assets::TEXT, "MIID_1", assets::TEXT, v);
        let files = vec![
            t("EUfr", ["un", "deux", "trois"]),
            t("USen", ["one", "two", ""]),
            clash("Character/CD/CD_1.bfres.zst", assets::FILES, assets::WHOLE, assets::COPY, ["its file", "its 2 files", ""]),
            clash("Layout/Hub.arc.zst", assets::ARCHIVE, "blyt/A.bflyt", assets::COPY, ["its own", "its own", "as in the game"]),
        ];
        let q = questions(&FolderReport { files, ..Default::default() }, "USen");
        let subjects: Vec<_> = q.iter().map(|q| q.question.subject.as_str()).collect();
        assert_eq!(subjects, ["Menu layout / Hub — 1 screen or picture", "1 model (CD_1) — only one mod’s can be used", "Texts / Item — 1 text in 2 languages"]);
        let o = &q[2].question.options;
        assert_eq!(o.iter().map(|o| o.effect.as_str()).collect::<Vec<_>>(), ["“one”", "“two”", "no text"]);
        assert!(o[1].apply.len() == 2 && o[1].apply.iter().all(|p| p.choice == "Rain"));
        assert_eq!(q[2].question.current.as_deref(), Some("Mist"));
    }

    #[test]
    fn many_files_share_a_card_and_name_the_missing_language() {
        let files = (0..13).map(|i| clash(&format!("Msg/EUfr/Book_{i}.msbt"), assets::TEXT, "A", assets::TEXT, ["a_b", "b", "c"])).collect();
        let cards = questions(&FolderReport { files, ..Default::default() }, "USen");
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].question.subject, "Texts / 13 files — 13 texts in EUfr");
        assert_eq!(cards[0].question.options[0].apply.len(), 13);
    }
}
