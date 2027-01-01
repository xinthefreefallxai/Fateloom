//! Files of which the game can only use one mod's (models, pictures, sound, map scripts), settled by the files that belong
//! together: a model and its materials, a picture and its parts, a sound bank and its index, a voice line and its lip movement.

use crate::assets::{self, Pick};
use crate::merge::{Conflict, GAME_VALUE};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// One mod's copy. `read`: the program finds it under this spelling.
pub struct Copy {
    pub who: usize,
    pub at: PathBuf,
    pub read: bool,
}

pub struct File {
    pub path: String,
    /// In winning order.
    pub copies: Vec<Copy>,
    pub game: Option<PathBuf>,
    /// The file of a mod left out for its version lies on top.
    pub covered: bool,
}

/// Something the merged mod has to hold. `who` is None for the game's own file.
#[derive(Debug, PartialEq, Eq)]
pub struct Give {
    pub path: String,
    pub from: PathBuf,
    pub who: Option<usize>,
}

#[derive(Debug, Default)]
pub struct Settled {
    pub give: Vec<Give>,
    /// The file the question is filed under, the mods it is about, and the question.
    pub ask: Option<(String, Vec<String>, Conflict)>,
    /// Mods that each bring a different part of one thing. Both are kept.
    pub halves: Option<(String, Vec<usize>)>,
}

/// "Bg_Gate.Red.matb.zst" is one colour of Bg_Gate, and stands by itself.
fn variant(path: &str) -> Option<&str> {
    let name = path.rsplit('/').next()?;
    let low = name.to_ascii_lowercase();
    let end = low.strip_suffix(".zst").unwrap_or(&low).strip_suffix(".matb")?.len();
    Some(&name[name.find('.').filter(|&at| at < end)? + 1..end])
}

fn same(a: &Path, b: &Path) -> Result<bool, String> {
    Ok(a == b || crate::folder::same_file(a, b).map_err(|e| format!("Can't compare {} with {}. {e}", a.display(), b.display()))?)
}

/// A file, and the mods' copies that differ from the game's. An untouched copy is no change, whatever its mod's place in the order.
struct Looked {
    file: File,
    changed: Vec<usize>,
    contested: bool,
}

pub fn settle(files: Vec<File>, name: &dyn Fn(usize) -> String, pick: &dyn Fn(&str, &str, &str, &str) -> Option<String>) -> Result<Vec<Settled>, String> {
    let mods: BTreeSet<usize> = files.iter().flat_map(|f| f.copies.iter().map(|c| c.who)).collect();
    if mods.is_empty() || (mods.len() < 2 && !files.iter().any(|f| f.covered || f.copies.iter().any(|c| !c.read))) {
        return Ok(vec![]);
    }
    let mut all = Vec::new();
    for file in files {
        let mut changed = Vec::new();
        for c in &file.copies {
            if !file.game.as_deref().map(|g| same(g, &c.at)).transpose()?.unwrap_or(false) {
                changed.push(c);
            }
        }
        let mut contested = false;
        for c in changed.iter().skip(1) {
            contested = contested || !same(&changed[0].at, &c.at)?;
        }
        all.push(Looked { changed: changed.iter().map(|c| c.who).collect(), contested, file });
    }
    // Two mods that share only colours of a thing clash in those colours alone.
    let apart = all.iter().filter(|f| f.contested).all(|f| variant(&f.file.path).is_some());
    let (colours, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|f| apart && f.contested);
    let mut out = Vec::new();
    for f in colours {
        let row = variant(&f.file.path).unwrap_or_default().to_owned();
        out.push(group(&[f], &row, name, pick)?);
    }
    out.push(group(&rest, assets::WHOLE, name, pick)?);
    Ok(out)
}

fn group(files: &[Looked], row: &str, name: &dyn Fn(usize) -> String, pick: &dyn Fn(&str, &str, &str, &str) -> Option<String>) -> Result<Settled, String> {
    let mut out = Settled::default();
    let of = |f: &File, who: usize| f.copies.iter().find(|c| c.who == who).map(|c| c.at.clone());
    let mut give = |f: &File, want: Option<(PathBuf, Option<usize>)>| -> Result<(), String> {
        let Some((from, who)) = want else { return Ok(()) };
        // what the program shows without the merged mod
        let now = f.copies.iter().find(|c| c.read).map(|c| &c.at).or(f.game.as_ref());
        if f.covered || !now.map(|n| same(n, &from)).transpose()?.unwrap_or(false) {
            out.give.push(Give { path: f.path.clone(), from, who });
        }
        Ok(())
    };
    let game = |f: &File| f.game.clone().map(|g| (g, None));
    let Some(lead) = files.iter().find(|f| f.contested) else {
        let touched = files.iter().any(|f| !f.changed.is_empty());
        for f in files {
            let want = match f.changed.first() {
                Some(&who) => of(&f.file, who).map(|p| (p, Some(who))),
                None if f.file.copies.is_empty() && !touched => None,
                None => f.file.copies.first().map(|c| (c.at.clone(), Some(c.who))).or_else(|| game(&f.file)),
            };
            give(&f.file, want)?;
        }
        let parts: Vec<&Looked> = files.iter().filter(|f| !f.changed.is_empty() && variant(&f.file.path).is_none()).collect();
        let who: BTreeSet<usize> = parts.iter().flat_map(|f| f.changed.iter().copied()).collect();
        if who.len() > 1 && !who.iter().any(|w| parts.iter().all(|f| f.changed.contains(w))) {
            out.halves = Some((parts[0].file.path.clone(), who.into_iter().collect()));
        }
        return Ok(out);
    };
    let rivals: BTreeSet<usize> = files.iter().filter(|f| f.contested).flat_map(|f| f.changed.iter().copied()).collect();
    let names: Vec<String> = rivals.iter().map(|&i| name(i)).collect();
    let counts: Vec<usize> = rivals.iter().map(|&i| files.iter().filter(|f| f.changed.contains(&i)).count()).collect();
    let choose: Pick = &|sheet, row, what| pick(&lead.file.path, sheet, row, what);
    let c = assets::whose(&names, &counts, row, choose);
    let winner = *rivals.iter().zip(&names).find(|(_, n)| **n == c.chosen).unwrap().0;
    let mut donors = BTreeSet::from([winner]);
    for f in files {
        let file = &f.file;
        let other = f.changed.iter().copied().find(|i| !rivals.contains(i));
        if let Some(p) = of(file, winner).filter(|_| f.changed.contains(&winner)) {
            give(file, Some((p, Some(winner))))?;
        } else if let Some((p, i)) = other.and_then(|i| Some((of(file, i)?, i))) {
            donors.insert(i);
            give(file, Some((p, Some(i))))?;
        } else {
            // Only a loser has it: back to the game's. Where the game has none, nothing uses it and it can't be taken out.
            give(file, game(file))?;
        }
    }
    if donors.len() > 1 {
        out.halves = Some((lead.file.path.clone(), donors.into_iter().collect()));
    }
    out.ask = Some((lead.file.path.clone(), names, c));
    Ok(out)
}

/// Who a given file is from, in words.
pub fn by(who: Option<usize>, name: &dyn Fn(usize) -> String) -> String {
    who.map_or_else(|| GAME_VALUE.to_owned(), name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Files as (path, game's content, copies by mod number, a left-out mod's on top), and what the program would show after.
    struct Case {
        dir: PathBuf,
        files: Vec<File>,
    }

    impl Case {
        fn new(name: &str, files: &[(&str, &str, &[(usize, &str)], bool)]) -> Case {
            let dir = std::env::temp_dir().join(format!("fateloom_family_{name}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let put = |who: &str, path: &str, text: &str| {
                let p = dir.join(who).join(path);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, text).unwrap();
                p
            };
            let files = files
                .iter()
                .map(|(path, game, copies, covered)| File {
                    path: path.to_string(),
                    copies: copies.iter().map(|(who, text)| Copy { who: *who, at: put(&who.to_string(), path, text), read: true }).collect(),
                    game: (!game.is_empty()).then(|| put("game", path, game)),
                    covered: *covered,
                })
                .collect();
            Case { dir, files }
        }
        fn run(self, answer: Option<usize>) -> (Vec<(String, String)>, Vec<Settled>) {
            let s = settle(self.files, &|i| format!("M{i}"), &|_, _, _, _| answer.map(|i| format!("M{i}"))).unwrap();
            let give = s.iter().flat_map(|s| &s.give).map(|g| (g.path.clone(), std::fs::read_to_string(&g.from).unwrap())).collect();
            std::fs::remove_dir_all(&self.dir).unwrap();
            (give, s)
        }
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn an_untouched_copy_never_beats_a_change() {
        let (give, s) = Case::new("untouched", &[("C/X.bfres", "g", &[(2, "b")], false), ("C/X.matb", "g", &[(1, "g"), (2, "bm")], false)]).run(None);
        assert_eq!(give, pairs(&[("C/X.matb", "bm")]));
        assert!(s.iter().all(|s| s.ask.is_none() && s.halves.is_none()));
    }

    #[test]
    fn the_winner_brings_the_whole_family() {
        let files: &[(&str, &str, &[(usize, &str)], bool)] =
            &[("C/X.bfres", "g", &[(1, "a"), (2, "b")], false), ("C/X.matb", "g", &[(2, "bm")], false), ("C/X.spdb", "g", &[(3, "c")], false), ("C/X.new", "", &[(2, "n")], false)];
        let (give, s) = Case::new("first", files).run(None);
        assert_eq!(give, pairs(&[("C/X.matb", "g")]));
        assert_eq!(s.last().unwrap().ask.as_ref().unwrap().1, ["M1", "M2"]);
        let (give, _) = Case::new("second", files).run(Some(2));
        assert_eq!(give, pairs(&[("C/X.bfres", "b")]));
    }

    #[test]
    fn an_unchanged_companion_never_hides_an_independent_donor() {
        let (give, groups) = Case::new("third", &[
            ("C/X.bfres", "game", &[(1,"a"),(2,"b")], false),
            ("C/X.matb", "game", &[(1,"game"),(3,"c")], false),
        ]).run(None);
        assert_eq!(give, pairs(&[("C/X.matb", "c")]));
        assert_eq!(groups[0].halves, Some(("C/X.bfres".into(), vec![1,3])));
        assert_eq!(groups[0].ask.as_ref().unwrap().2.values, ["its file", "its file"]);
    }

    #[test]
    fn colours_clash_one_by_one_unless_the_model_does() {
        let (give, s) = Case::new("colours", &[("M/B.Blue.matb", "g", &[(2, "blue")], false), ("M/B.Red.matb", "g", &[(1, "r1"), (2, "r2")], false)]).run(Some(2));
        assert_eq!(give, pairs(&[("M/B.Red.matb", "r2")]));
        assert_eq!(s[0].ask.as_ref().unwrap().2.row, "Red");
        let (give, _) = Case::new("model", &[("M/B.Blue.matb", "g", &[(2, "blue")], false), ("M/B.bfres", "g", &[(1, "1"), (2, "2")], false)]).run(None);
        assert_eq!(give, pairs(&[("M/B.Blue.matb", "g")]));
        assert_eq!((variant("a/B.Color_1.matb.zst"), variant("a/B.matb.zst"), variant("a/B.fsid.bin")), (Some("Color_1"), None, None));
    }

    #[test]
    fn a_left_out_mods_file_does_not_stay_beside_another_mods() {
        let (give, _) = Case::new("covered", &[("C/X.bfres", "g", &[(1, "a")], true), ("C/X.matb", "g", &[], true)]).run(None);
        assert_eq!(give, pairs(&[("C/X.bfres", "a"), ("C/X.matb", "g")]));
    }

    #[test]
    fn two_halves_are_both_kept_and_named() {
        let (give, s) = Case::new("halves", &[("C/X.bfres", "g", &[(1, "a")], false), ("C/X.matb", "g", &[(2, "b")], false)]).run(None);
        assert!(give.is_empty());
        assert_eq!(s[0].halves, Some(("C/X.bfres".into(), vec![1, 2])));
    }

    #[test]
    fn a_copy_the_program_cant_find_is_given_under_the_games_name() {
        let mut case = Case::new("spelling", &[("C/X.bfres", "g", &[(1, "a"), (2, "b")], false)]);
        case.files[0].copies[0].read = false;
        assert_eq!(case.run(None).0, pairs(&[("C/X.bfres", "a")]));
        let mut case = Case::new("lite", &[("C/X.bfres", "g", &[(1, "a"), (2, "b")], false), ("C/X.matb", "g", &[(2, "bm")], false)]);
        let p = case.dir.join("lite");
        std::fs::write(&p, "mine").unwrap();
        case.files[1].copies.insert(0, Copy { who: 1, at: p, read: true });
        assert!(case.run(None).0.is_empty());
    }
}
