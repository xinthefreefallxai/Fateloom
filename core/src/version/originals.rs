//! Checks that do not need a mod or a merge. A dump is never repaired or
//! substituted here. In particular, "Old" is evidence, never a source.
use super::{tables, Game};
use crate::folder::{self, Dump};
use crate::host::{self, Kind};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Compare a player's own backup only when it is not from another game
/// version. A good updated dump can still have the pre-update backup.
pub fn check_romfs(root: &Path) -> Result<Vec<String>, String> {
    let backup = root.join("Old");
    if !root.join("GameData").is_dir() {
        return Err(format!("No game tables found in {}. Choose the romfs folder containing GameData.", root.display()));
    }
    let current = Dump::one(root);
    let game = Game::read(Some(&current), None);
    if game.tables == super::Both || game.tables.opposite(game.code) {
        let conflicting = super::LAYOUTS.iter().filter_map(|&(path, ..)| {
            let v = super::layout(path, &super::sheets(&current.find(path)?)?);
            (v != super::Unknown && v != game.code).then_some(path)
        }).collect::<Vec<_>>();
        return Ok(vec![format!("Check {} in {}. The game files mix versions. Dump the game again or choose the untouched copy.", conflicting.join(", "), root.display())]);
    }
    if !backup.join("GameData").is_dir() {
        return Ok(Vec::new());
    }
    let before = Dump::one(&backup);
    let backup_version = tables(&before);
    if game.version.opposite(backup_version) {
        return Ok(Vec::new());
    }
    let mut different = Vec::new();
    for (name, original) in files(&before)? {
        let active = root.join(&name);
        if active.is_file() && !folder::same_file(&active, &original).map_err(|e| format!("{}: {e}", active.display()))? {
            different.push(name);
        }
    }
    if different.is_empty() {
        return Ok(Vec::new());
    }
    if game.version == super::Update && backup_version == super::Unknown {
        return Ok(vec![format!(
            "These tables in {} differ from the copies in Old: {}. The copies may be from before the update. If they are from the same version, check your game files.",
            root.display(), different.join(", ")
        )]);
    }
    Ok(vec![format!(
        "The game files in {} may have been edited. These tables differ from the copies in Old: {}. Dump the game again or choose the untouched copy before merging.",
        root.display(), different.join(", ")
    )])
}

/// The order is the runtime's. ObeliskChamber common.cpp:461-462,
/// fs.cpp:635-644, diag/config.cpp:119-123. fefw-recomp common.cpp:378,
/// fs.cpp:492-515 reads only the main folder.
fn runtime(run: &Path) -> Dump {
    let named = |key: &str| {
        std::env::var(format!("NXRT_FS_{}", key.to_ascii_uppercase())).ok().filter(|s| !s.is_empty())
            .or_else(|| crate::movehook::setting(run, "fs", key)).map(|s| run.join(s))
    };
    let base = named("romfs").unwrap_or_else(|| run.join("game/romfs"));
    // ObeliskChamber game-build/fefw/src/fefw_main.cpp:358-363,1046-1057
    // clears a leftover patch for 131072. Without a main keep checking it.
    let patch = if host::kind() == Kind::ObeliskChamber {
        named("romfs_patch").filter(|_| crate::movehook::running_build(run).as_deref().map(super::main_version) != Some(super::Base))
    } else { None };
    Dump::new(&base, patch.as_deref())
}

pub fn beside(mods: &Path) -> Option<&Path> {
    let run = mods.parent()?;
    let ini = match host::kind() {
        Kind::ObeliskChamber => "ObeliskChamber.ini",
        Kind::FefwRecomp | Kind::EmblemWeave => "fefw.ini",
        _ => return None,
    };
    run.join(ini).is_file().then_some(run)
}

fn files(dump: &Dump) -> Result<BTreeMap<String, PathBuf>, String> {
    fn walk(root: &Path, dir: &Path, all: &mut BTreeMap<String, PathBuf>) -> std::io::Result<()> {
        for e in fs::read_dir(dir)? {
            let path = e?.path();
            if path.is_dir() {
                if path.is_symlink() || path.file_name().is_some_and(|s| s.eq_ignore_ascii_case("Old")) {
                    continue;
                }
                walk(root, &path, all)?;
            } else if path.extension().is_some_and(|s| s.eq_ignore_ascii_case("bin")) {
                let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                all.entry(name).or_insert(path);
            }
        }
        Ok(())
    }
    let mut result = BTreeMap::new();
    for root in &dump.roots {
        let dir = root.join("GameData");
        walk(root, &dir, &mut result).map_err(|e| format!("Can't check the game tables in {}. {e}", dir.display()))?;
    }
    Ok(result)
}

/// Compare the effective overlays including files no mod touches. A mismatch
/// is a warning for loose tables and a hard stop for captured DLL inputs.
pub fn check_runtime(selected: &Dump, run: &Path) -> Result<(), String> {
    let live = runtime(run);
    // EmblemWeave engine.rs:4489-4496 and fefw-recomp launcher
    // dump.rs:190-206 can read a package in place. No tree to compare.
    if live.roots.iter().any(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("nup"))) {
        return Ok(());
    }
    if selected.roots == live.roots && live.roots.iter().all(|p| p.join("GameData").is_dir()) {
        return Ok(());
    }
    let (a, b) = (files(selected)?, files(&live)?);
    let mut different = Vec::new();
    for name in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
        match (a.get(name), b.get(name)) {
            (Some(x), Some(y)) if x == y || folder::same_file(x, y).map_err(|e| format!("{name}: {e}"))? => {}
            _ => different.push(name.as_str()),
        }
    }
    if different.is_empty() {
        return Ok(());
    }
    let (chosen, running) = (tables(selected), tables(&live));
    if chosen.opposite(running) {
        return Err(format!("Your game runs {}, but Fateloom has the files of {}. Choose the same version in both.", running.label(), chosen.label()));
    }
    let mut names = different[..different.len().min(5)].join(", ");
    if different.len() > 5 { names.push_str(&format!(" and {} more", different.len() - 5)); }
    let capture = if host::kind() == Kind::ObeliskChamber { " Capture DLL edits again if you use them." } else { "" };
    Err(format!(
        "The game in {} uses different tables from Fateloom: {names}. Files outside the merge still come from the game's folder. Choose the same untouched game files in both programs.{capture}",
        run.display()
    ))
}

// The runtime's edit list identifies the DLL, not the game it edited.
// Record the entire original set on this PC, never in the distribution.
pub(crate) const CAPTURE_BASE: &str = "fateloom_capture_base.tsv";

fn manifest(dump: &Dump) -> Result<String, String> {
    let mut out = String::new();
    for (name, path) in files(dump)? {
        let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        out.push_str(&format!("{name}\t{}\n", folder::dll_fingerprint(&bytes)));
    }
    Ok(out)
}

pub(crate) fn capture_base(run: &Path) -> Result<String, String> {
    manifest(&runtime(run))
}

pub fn check_capture(dump: &Dump, dir: &Path) -> Result<bool, String> {
    let saved = match fs::read_to_string(dir.join(CAPTURE_BASE)) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if dir.join(folder::CAPTURE_MARKER).is_file() {
                return Err("This Fateloom capture has no record of the game files it used. Capture again with the untouched game files.".into());
            }
            return Ok(false);
        }
        Err(e) => return Err(format!("Can't check the game files used for capture. {e}")),
    };
    if saved != manifest(dump)? {
        return Err("The captured DLL edits used different game tables. Choose the same untouched game files in both programs and capture again.".into());
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::tests::{put, scratch};

    #[test]
    fn settings_follow_runtime_paths_and_ignore_unused_overlays() {
        let dir = scratch("settings");
        let ini = dir.join("ObeliskChamber.ini");
        let base = dir.join("game");
        let selected = Dump::one(&base);
        put(base.join("GameData/T.bin"), b"original");
        for (name, value) in [("Games #1", "\"Games #1\" ; note"), ("x;y", "\"x;y\"#note"), ("G#1", "G#1\t# note"), ("a;b", "a;b ; note")] {
            put(dir.join(name).join("GameData/T.bin"), b"original");
            put(ini.clone(), format!("[fs] ; settings\nromfs = {value}\n").as_bytes());
            check_runtime(&selected, &dir).unwrap();
        }
        put(dir.join("game.nup"), b"package");
        put(ini.clone(), b"[fs]\nromfs=game.nup\n");
        check_runtime(&selected, &dir).unwrap();
        put(ini, b"[fs]\nromfs=game\nromfs_patch=patch\n");
        put(dir.join("patch/GameData/T.bin"), b"changed");
        assert!(check_runtime(&selected, &dir).is_err());
        put(dir.join("exefs/main"), &crate::version::tests::main_file(false));
        check_runtime(&selected, &dir).unwrap();
        put(dir.join("exefs/main"), &crate::version::tests::main_file(true));
        assert!(check_runtime(&selected, &dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn partial_backup_is_not_evidence_of_edits_to_an_updated_game() {
        let dir = scratch("partial");
        let root = dir.join("romfs");
        put(dir.join("exefs/main"), &crate::version::tests::main_file(true));
        put(root.join("GameData/T.bin"), b"new");
        put(root.join("Old/GameData/T.bin"), b"old");
        let notes = check_romfs(&root).unwrap();
        assert!(notes[0].contains("before the update") && !notes[0].contains("edited"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bound_the_list_of_runtime_differences() {
        let dir = scratch("runtime_list");
        for n in 0..7 {
            put(dir.join(format!("chosen/GameData/{n}.bin")), b"a");
            put(dir.join(format!("game/romfs/GameData/{n}.bin")), b"b");
        }
        let why = check_runtime(&Dump::one(&dir.join("chosen")), &dir).unwrap_err();
        assert!(why.contains("and 2 more") && !why.contains("5.bin"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn check_backups_and_effective_runtime_including_untouched_tables() {
        let dir = scratch("originals");
        let original = dir.join("original");
        let live = dir.join("live");
        let cap = dir.join("capture");
        let dump = Dump::one(&original);
        for name in ["GameData/T.bin", "GameData/sub/U.bin"] {
            put(original.join(name), b"original");
            put(live.join(name), b"original");
            put(live.join("Old").join(name), b"original");
        }
        assert!(check_romfs(&live).unwrap().is_empty());
        put(dir.join("ObeliskChamber.ini"), b"[fs]\nromfs = live\n");
        check_runtime(&dump, &dir).unwrap();
        put(live.join("GameData/sub/U.bin"), b"modified");
        assert!(check_romfs(&live).unwrap()[0].contains("sub/U.bin"));
        assert!(check_runtime(&dump, &dir).unwrap_err().contains("sub/U.bin"));
        put(cap.join(folder::CAPTURE_MARKER), b"older capture");
        assert!(check_capture(&dump, &cap).is_err());
        put(cap.join(CAPTURE_BASE), capture_base(&dir).unwrap().as_bytes());
        assert!(check_capture(&dump, &cap).is_err());
        let mods = dir.join("mods");
        put(mods.join("00-Merged").join(folder::MARKER), b"keep");
        put(cap.join(folder::DLL_EDITS), b"");
        let why = folder::merge_folder(&dump, &mods, "00-Merged", true, true, Some(&cap), &|_, _, _, _| None).unwrap_err();
        assert!(why.contains("sub/U.bin"));
        let preview = || folder::merge_folder(&dump, &mods, "00-Merged", true, false, Some(&cap), &|_, _, _, _| None).unwrap();
        let report = preview();
        assert!(!report.capture_used && report.notes.iter().any(|n| n.contains("Weave")));
        assert!(folder::refresh(&dump, &mods, "00-Merged", true, None, &cap).is_err());
        assert_eq!(fs::read(mods.join("00-Merged").join(folder::MARKER)).unwrap(), b"keep");
        put(dir.join("patch/GameData/sub/U.bin"), b"original");
        put(dir.join("ObeliskChamber.ini"), b"[fs]\nromfs=live\nromfs_patch=patch\n");
        check_runtime(&dump, &dir).unwrap();
        assert!(check_capture(&dump, &cap).is_err());
        assert!(!preview().capture_used);
        fs::remove_file(cap.join(CAPTURE_BASE)).unwrap();
        assert!(!preview().capture_used);
        put(cap.join(CAPTURE_BASE), capture_base(&dir).unwrap().as_bytes());
        assert!(check_capture(&dump, &cap).unwrap());
        assert!(preview().capture_used);
        fs::remove_dir_all(dir).unwrap();
    }
}
