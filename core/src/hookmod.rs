//! The hook helper: a mod folder of Fateloom's own with `fateloom_hooks.dll` (the `hooks/` crate) in it, which lets several DLL mods
//! hook the same place in a recomp. This side adds and removes the folder, reads what the helper saw while the game ran, and writes
//! the player's choices. No mod's own folder is touched.
use std::fs;
use std::path::{Path, PathBuf};

pub const FOLDER: &str = "00-Fateloom hooks";
pub const DLL: &str = "fateloom_hooks.dll";
pub const MARK: &str = "made_by_fateloom_hooks.txt";
/// Written by the helper while the game runs (hooks/src/chain.rs `learned_text`).
const SEEN: &str = "hooks_seen.tsv";
/// The player's choices, read by the helper at start (hooks/src/chain.rs `read_first`).
const FIRST: &str = "hooks_first.tsv";

pub fn is_ours(dir: &Path) -> bool {
    dir.join(MARK).is_file()
}

/// The helper's folder in this mods folder, also when a launcher gave it another number (`03-Fateloom hooks`).
pub fn find(mods: &Path) -> Option<PathBuf> {
    let mut all: Vec<_> = fs::read_dir(mods).ok()?.flatten().map(|e| e.path()).filter(|p| is_ours(p)).collect();
    all.sort();
    all.into_iter().next()
}

/// The player switched the helper itself off (a `-`/`_` name, or `exefs = off` in its mod.ini).
pub fn is_off(dir: &Path) -> bool {
    dir.file_name().is_some_and(|n| n.to_string_lossy().starts_with(['-', '_', '.'])) || !crate::folder::part_on(dir, "exefs")
}

/// A mod's name without the number a launcher put before its folder to order it; hooks/src/chain.rs has the same.
pub fn stable(name: &str) -> &str {
    match name.as_bytes() {
        [a, b, b'-', _, ..] if a.is_ascii_digit() && b.is_ascii_digit() => &name[3..],
        _ => name,
    }
}

/// Mods with a DLL that load before the helper, which it can't help: it only sees the ones after it.
pub fn before_it(mods: &Path) -> Vec<String> {
    let name = find(mods).and_then(|d| Some(d.file_name()?.to_string_lossy().into_owned())).unwrap_or_else(|| FOLDER.into());
    // every recomp loads code mods in name order ignoring case (_stricmp; common.cpp installed_mods)
    let key = |s: &str| s.bytes().map(|b| b.to_ascii_lowercase()).collect::<Vec<u8>>();
    crate::code::find_mods(mods)
        .into_iter()
        .filter(|(n, d)| key(n) < key(&name) && crate::folder::part_on(d, "exefs") && has_dll(d))
        .map(|(n, _)| n)
        .collect()
}

fn has_dll(d: &Path) -> bool {
    fs::read_dir(d.join("exefs")).is_ok_and(|rd| rd.flatten().any(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("dll"))))
}

/// The helper that came with this Fateloom: beside the program.
pub fn shipped() -> Result<PathBuf, String> {
    let p = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name(DLL);
    if p.is_file() { Ok(p) } else { Err(format!("{} is missing: unpack the whole Fateloom zip again", p.display())) }
}

/// Adds the helper, or puts this version's DLL into the folder that is there. What it learned and the choices stay.
pub fn install(mods: &Path, dll: &Path) -> Result<PathBuf, String> {
    let dir = find(mods).unwrap_or_else(|| mods.join(FOLDER));
    if dir.exists() && !is_ours(&dir) {
        return Err(format!("{} is not a folder Fateloom made; nothing changed", dir.display()));
    }
    let e = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let ex = dir.join("exefs");
    fs::create_dir_all(&dir).map_err(|x| e(&dir, x))?;
    let mark = dir.join(MARK);
    fs::write(&mark, "Made by Fateloom. This mod lets several code mods hook the same place in the game.\nRemove it in Fateloom (Code and hooks), or delete this folder.\n").map_err(|x| e(&mark, x))?;
    fs::create_dir_all(&ex).map_err(|x| e(&ex, x))?;
    let to = ex.join(DLL);
    fs::copy(dll, &to).map_err(|x| format!("{} (is the game running?)", e(&to, x)))?;
    Ok(dir)
}

pub fn remove(mods: &Path) -> Result<PathBuf, String> {
    let dir = find(mods).ok_or("The hook helper is not in this mods folder")?;
    // the DLL first: Windows refuses it while the game runs, and then the folder stays whole
    let dll = dir.join("exefs").join(DLL);
    if dll.is_file() {
        fs::remove_file(&dll).map_err(|e| format!("{}: {e} (is the game running?)", dll.display()))?;
    }
    fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Does {
    /// Runs its own code around the game's.
    Wraps,
    /// Has only let the game carry on so far.
    Watches,
    /// Not called yet.
    NotReached,
    /// Replaces what the game does there.
    TakesOver,
    /// An inline hook: always runs.
    Inline,
}

/// A place two or more mods hooked while the game ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub kind: String,
    pub addr: u64,
    /// (`<mod folder>/<DLL>`, what it did), in the order they run.
    pub who: Vec<(String, Does)>,
    /// How two mods that replace what the game does here get on. None: the game has not been here with both yet.
    pub together: Option<Together>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Together {
    /// All of them count: no two have changed the same answer so far.
    Merged,
    /// Two gave different changes of one answer; the first counts for that call.
    Differ,
    /// Only the first runs.
    One,
    /// All of them run, by the player's choice, where the game may change something.
    All,
}

impl Place {
    /// Two mods replace the same thing and can't both have their way every time, so the player chooses.
    pub fn needs_choice(&self) -> bool {
        !matches!(self.together, Some(Together::Merged | Together::All)) && self.two_replace()
    }

    pub fn two_replace(&self) -> bool {
        self.who.iter().filter(|(_, d)| *d == Does::TakesOver).count() > 1
    }
}

fn line(l: &str) -> Option<(&str, u64, &str)> {
    let mut p = l.splitn(3, '\t');
    let k = p.next().filter(|k| !k.starts_with('#'))?;
    let a = u64::from_str_radix(p.next()?.strip_prefix("0x")?, 16).ok()?;
    Some((k, a, p.next()?))
}

pub fn read_seen(dir: &Path) -> Vec<Place> {
    let mut out: Vec<Place> = Vec::new();
    for l in fs::read_to_string(dir.join(SEEN)).unwrap_or_default().lines() {
        if let Some((kind, addr, how)) = l.strip_prefix("together\t").and_then(line) {
            if let Some(p) = out.iter_mut().find(|p| p.kind == kind && p.addr == addr) {
                p.together = match how {
                    "merged" => Some(Together::Merged),
                    "differ" => Some(Together::Differ),
                    "one" => Some(Together::One),
                    "all" => Some(Together::All),
                    _ => None,
                };
            }
            continue;
        }
        let Some((kind, addr, rest)) = line(l) else { continue };
        let Some((what, name)) = rest.split_once('\t') else { continue };
        let does = match what {
            "wraps" => Does::Wraps,
            "watches" => Does::Watches,
            "takes over" => Does::TakesOver,
            "not reached" => Does::NotReached,
            _ => Does::Inline,
        };
        match out.last_mut().filter(|p| p.kind == kind && p.addr == addr) {
            Some(p) => p.who.push((name.into(), does)),
            None => out.push(Place { kind: kind.into(), addr, who: vec![(name.into(), does)], together: None }),
        }
    }
    out
}

/// The player's choice at one place.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    /// Goes first of the mods that replace what the game does (`stable` name).
    pub first: Option<String>,
    /// Every one of them runs, also where the function changes the game.
    pub both: bool,
}
pub type First = std::collections::BTreeMap<(String, u64), Choice>;

pub fn read_first(dir: &Path) -> First {
    let mut out = First::new();
    for l in fs::read_to_string(dir.join(FIRST)).unwrap_or_default().lines() {
        let (both, l) = l.strip_prefix("both\t").map_or((false, l), |r| (true, r));
        if let Some((k, a, m)) = line(l) {
            let first = (!m.is_empty()).then(|| stable(m).to_string());
            out.insert((k.to_string(), a), Choice { first, both });
        }
    }
    out
}

/// `who` goes first of the mods that replace what the game does at this place, from the next start of the game.
pub fn choose(dir: &Path, place: &Place, who: &str) -> Result<(), String> {
    change(dir, place, |c| c.first = Some(stable(who).to_string()))
}

/// Whether all of them run there, from the next start of the game.
pub fn run_both(dir: &Path, place: &Place, both: bool) -> Result<(), String> {
    change(dir, place, |c| c.both = both)
}

fn change(dir: &Path, place: &Place, f: impl FnOnce(&mut Choice)) -> Result<(), String> {
    let mut all = read_first(dir);
    f(all.entry((place.kind.clone(), place.addr)).or_default());
    let text: String = all
        .iter()
        .filter(|(_, c)| **c != Choice::default())
        .map(|((k, a), c)| format!("{}{k}\t{a:#x}\t{}\n", if c.both { "both\t" } else { "" }, c.first.as_deref().unwrap_or("")))
        .collect();
    let to = dir.join(FIRST);
    let tmp = to.with_extension("tmp");
    fs::write(&tmp, text).and_then(|_| fs::rename(&tmp, &to)).map_err(|e| format!("{}: {e}", to.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_reads_chooses_and_removes_only_its_own_folder() {
        let root = std::env::temp_dir().join(format!("fateloom_hookmod_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mods = root.join("mods");
        for m in ["!First", "A mod"] {
            fs::create_dir_all(mods.join(m).join("exefs")).unwrap();
            fs::write(mods.join(m).join("exefs/x.dll"), "x").unwrap();
        }
        let dll = root.join(DLL);
        fs::write(&dll, "one").unwrap();
        assert!(find(&mods).is_none() && remove(&mods).is_err());
        let dir = install(&mods, &dll).unwrap();
        assert_eq!(before_it(&mods), ["!First"]);
        // never one of the player's mods
        assert_eq!(crate::code::find_mods(&mods).len(), 2);

        fs::write(dir.join(SEEN), "# x\nentryhook\t0x7100001000\twatches\tW/w.dll\nentryhook\t0x7100001000\ttakes over\tA mod/x.dll\nentryhook\t0x7100001000\ttakes over\tB/b.dll\ninline\t0x7100001000\tall run\tW/w.dll\nkept\tentryhook\t0x7100002000\twraps\tGone/g.dll\n").unwrap();
        let seen = read_seen(&dir);
        assert_eq!(seen.len(), 2);
        assert!(seen[0].needs_choice() && !seen[1].needs_choice());
        assert_eq!(seen[0].who[1], ("A mod/x.dll".to_string(), Does::TakesOver));
        choose(&dir, &seen[0], "A mod/x.dll").unwrap();
        choose(&dir, &seen[0], "04-B/b.dll").unwrap();
        assert_eq!(fs::read_to_string(dir.join(FIRST)).unwrap(), "entryhook\t0x7100001000\tB/b.dll\n");
        run_both(&dir, &seen[0], true).unwrap();
        choose(&dir, &seen[0], "A mod/x.dll").unwrap();
        assert_eq!(fs::read_to_string(dir.join(FIRST)).unwrap(), "both\tentryhook\t0x7100001000\tA mod/x.dll\n");
        run_both(&dir, &seen[0], false).unwrap();
        for (how, asks) in [("merged", false), ("differ", true), ("one", true), ("all", false)] {
            fs::write(dir.join(SEEN), format!("entryhook\t0x1\ttakes over\ta\nentryhook\t0x1\ttakes over\tb\ntogether\tentryhook\t0x1\t{how}\n")).unwrap();
            let p = read_seen(&dir);
            assert!(p.len() == 1 && p[0].two_replace() && p[0].needs_choice() == asks, "{how}");
        }

        // a launcher renamed it; a new version keeps what was learned
        fs::rename(&dir, mods.join("03-Fateloom hooks")).unwrap();
        fs::write(&dll, "two").unwrap();
        let dir = install(&mods, &dll).unwrap();
        assert!(dir.ends_with("03-Fateloom hooks") && fs::read(dir.join("exefs").join(DLL)).unwrap() == b"two" && read_first(&dir).len() == 1);
        assert!(!is_off(&dir) && is_off(Path::new("m/_00-Fateloom hooks")));
        remove(&mods).unwrap();
        // someone else's folder of that name stays
        fs::create_dir_all(mods.join(FOLDER)).unwrap();
        assert!(install(&mods, &dll).is_err() && remove(&mods).is_err());
        assert!(mods.join(FOLDER).is_dir() && mods.join("A mod/exefs/x.dll").is_file());
        let _ = fs::remove_dir_all(&root);
    }
}
