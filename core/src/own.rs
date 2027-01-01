//! Generated mods are identified by their markers, never their current names.
//! Discovery proves neither ownership of the contents nor permission to delete.
mod choices;
pub(crate) mod patches;
pub(crate) use choices::Names;
pub(crate) use status::{code_inputs, source};
pub(crate) mod staging;
mod status;
pub use choices::picks;
pub(crate) use choices::unused;
pub use patches::switched_off;
pub use staging::saved_files;
pub use status::{after_refusal, inspect, still_off, Deferred, Status};
pub(crate) mod transaction;
use crate::{codefix, dllmerge, folder, hookmod, host, record};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
pub use transaction::{busy, recover};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Tables,
    First,
    Last,
    Hooks,
    Dlls,
}

impl Kind {
    pub fn name(self, tables: &str) -> &str {
        match self {
            Self::Tables => tables,
            Self::First => codefix::FOLDER,
            Self::Last => codefix::LAST,
            Self::Hooks => hookmod::FOLDER,
            Self::Dlls => dllmerge::FOLDER,
        }
    }
    pub fn code(self) -> bool {
        matches!(self, Self::First | Self::Last)
    }
}

#[derive(Debug, Clone)]
pub struct Found {
    pub kind: Kind,
    pub dir: PathBuf,
    pub off: bool,
    pub duplicate: bool,
}

fn checked_file(p: &Path) -> io::Result<bool> {
    match record::plain(p) {
        Ok(m) => Ok(m.is_file()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub(crate) fn generated_code(dir: &Path) -> bool {
    dir.file_name()
        .is_some_and(|n| n.to_string_lossy().ends_with([' ', '.']))
        || [codefix::MARKER, hookmod::MARK, dllmerge::MARK]
            .iter()
            .any(|s| dir.join(s).is_file())
}

fn marker(dir: &Path) -> io::Result<Option<Kind>> {
    let mut found = None;
    for (name, mut kind) in [
        (folder::MARKER, Kind::Tables),
        (codefix::MARKER, Kind::First),
        (hookmod::MARK, Kind::Hooks),
        (dllmerge::MARK, Kind::Dlls),
    ] {
        let p = dir.join(name);
        if !checked_file(&p)? {
            continue;
        }
        if found.is_some() {
            return Err(io::Error::other(format!(
                "{} contains markers from different merges. Separate them first.",
                dir.display()
            )));
        }
        // Both code markers on main use the same name but different headers.
        if kind == Kind::First {
            let note = fs::read_to_string(p)?;
            if note.starts_with("Made by Fateloom: code of the mods picked")
                || !note.starts_with("Made by Fateloom: copies")
                    && dir.file_name().is_some_and(|n| n == codefix::LAST)
            {
                kind = Kind::Last;
            }
        }
        found = Some(kind);
    }
    Ok(found)
}

// ObeliskChamber common.cpp:544-581,681-701 and fefw common.cpp:398-438.
// EmblemWeave mods.rs:576-631 can still collect patches below a disabled
// child. Don't promote that child to an enabled top-level folder.
fn walk(
    root: &Path,
    dir: &Path,
    level: u32,
    out: &mut Vec<Found>,
    notes: &mut Vec<String>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let d = entry.path();
        if entry.file_name().to_string_lossy().ends_with([' ', '.']) {
            notes.push(format!(
                "Skipped '{}'. Rename it without the final space or dot.",
                d.display()
            ));
            continue;
        }
        let meta = fs::symlink_metadata(&d)
            .map_err(|e| io::Error::other(format!("Check {}. {e}", d.display())))?;
        if record::linked(&meta) || !meta.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if host::other_title(&name) {
            continue;
        }
        if let Some(kind) = marker(&d)? {
            let part = if kind == Kind::Tables {
                "romfs"
            } else {
                "exefs"
            };
            let mut off = !folder::part_on(&d, part)
                || (host::skips_prefixed()
                    && d.strip_prefix(root)
                        .unwrap()
                        .iter()
                        .any(|s| s.to_string_lossy().starts_with(['-', '_', '.'])));
            // ObeliskChamber / fefw-recomp runtime/src/services/mods_dll.cpp:913 / 708.
            if matches!(kind, Kind::Hooks | Kind::Dlls) {
                off |= !host::loads_code_mods()
                    || root
                        .parent()
                        .and_then(|d| crate::movehook::setting(d, "fs", "dll_mods"))
                        .is_some_and(|s| {
                            matches!(
                                s.to_ascii_lowercase().as_str(),
                                "false" | "off" | "0" | "no"
                            )
                        });
            }
            if kind == Kind::First && host::reads_mod_ini() {
                // ObeliskChamber sees each child copy as its own mod.
                for child in fs::read_dir(&d)? {
                    let sub = child?.path();
                    if record::plain(&sub)?.is_dir() && sub.join("exefs").is_dir() {
                        off |= !folder::part_on(&sub, "exefs")
                            || sub
                                .file_name()
                                .unwrap()
                                .to_string_lossy()
                                .starts_with(['-', '_', '.']);
                    }
                }
            }
            out.push(Found {
                kind,
                dir: d,
                off,
                duplicate: false,
            });
        } else if level < 4
            && !["romfs", "romfslite", "romfs_ext", "exefs", "exefs_patches"]
                .iter()
                .any(|s| name.eq_ignore_ascii_case(s))
        {
            walk(root, &d, level + 1, out, notes)?;
        }
    }
    Ok(())
}

/// Also look inside disabled wrappers and one level below emulator mods.
/// A misplaced folder can be found even when the host cannot load it.
pub fn find(root: &Path) -> Result<Vec<Found>, String> {
    discover(root, &mut vec![])
}

fn discover(root: &Path, notes: &mut Vec<String>) -> Result<Vec<Found>, String> {
    let mut all = Vec::new();
    // The selected root itself may be a junction. Keep the caller's
    // spelling for all relative paths, but never descend through child links.
    root.canonicalize()
        .and_then(|p| record::plain(&p))
        .and_then(|_| walk(root, root, 1, &mut all, notes))
        .map_err(|e| format!("Can't check {}. {e}", root.display()))?;
    all.sort_by(|a, b| a.dir.cmp(&b.dir));
    for i in 0..all.len() {
        all[i].duplicate = all
            .iter()
            .enumerate()
            .any(|(j, f)| j != i && f.kind == all[i].kind);
    }
    Ok(all)
}

pub fn unique(root: &Path, kind: Kind, writing: bool) -> Result<Option<PathBuf>, String> {
    let matches: Vec<_> = find(root)?.into_iter().filter(|f| f.kind == kind).collect();
    if matches.len() > 1 {
        return Err(format!("Found several copies. Move all but one out of the mods folder before merging. Check {}.",matches.iter().map(|f|f.dir.display().to_string()).collect::<Vec<_>>().join(", ")));
    }
    let Some(f) = matches.into_iter().next() else {
        return Ok(None);
    };
    if writing && f.off {
        return Err(format!(
            "{} is switched off. Switch it on before merging.",
            f.dir.display()
        ));
    }
    Ok(Some(f.dir))
}

pub(crate) fn table_path(root: &Path, name: &str, write: bool) -> Result<PathBuf, String> {
    if write {
        recover(root)?;
    }
    checked_table_path(root, name, write)
}

pub(crate) fn checked_table_path(root: &Path, name: &str, write: bool) -> Result<PathBuf, String> {
    if !transaction::safe(name) || name.contains(['/', '\\']) || host::other_title(name) {
        return Err(format!(
            "Choose one folder name for the merged tables inside {}.",
            root.display()
        ));
    }
    let target = root.join(name);
    if write
        && (host::is_off(&target) || host::skips_prefixed() && name.starts_with(['-', '_', '.']))
    {
        return Err(format!(
            "{name} is switched off. Switch it on before merging."
        ));
    }
    Ok(unique(root, Kind::Tables, write)?.unwrap_or(target))
}

/// Undo the marked table merge, keeping any unverified contents outside the mods folder.
pub fn remove_tables(root: &Path) -> Result<bool, String> {
    let mut tx = transaction::Transaction::new(root, "tables").map_err(|e| e.to_string())?;
    let Some(dir) = unique(root, Kind::Tables, false)? else {
        return Ok(false);
    };
    tx.retire(&dir)
        .and_then(|_| tx.commit(Default::default()))
        .map_err(|e| e.to_string())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuse_links_including_junctions_under_generated_folders() {
        let root = std::env::temp_dir().join(format!("links-{}", std::process::id()));
        let mods = root.join("mods");
        let out = mods.join("00-Merged");
        let outside = root.join("elsewhere");
        fs::create_dir_all(&out).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(out.join(folder::MARKER), "tables").unwrap();
        fs::write(outside.join("keep"), "data").unwrap();
        let link = out.join("romfs");
        #[cfg(windows)]
        assert!(std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", "New-Item -ItemType Junction -Path $env:TEST_LINK -Target $env:TEST_OUTSIDE -ErrorAction Stop | Out-Null"])
            .env("TEST_LINK",&link)
            .env("TEST_OUTSIDE",&outside)
            .status()
            .unwrap()
            .success());
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert!(remove_tables(&mods).is_err());
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"data");
        assert!(out.join(folder::MARKER).exists());
        #[cfg(windows)]
        fs::remove_dir(link).unwrap();
        #[cfg(unix)]
        fs::remove_file(link).unwrap();
        fs::rename(&out, root.join("moved")).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", "New-Item -ItemType Junction -Path $env:TEST_LINK -Target $env:TEST_OUTSIDE -ErrorAction Stop | Out-Null"])
            .env("TEST_LINK",&out)
            .env("TEST_OUTSIDE",root.join("moved"))
            .status().unwrap().success());
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("moved"), &out).unwrap();
        assert!(find(&mods).unwrap().is_empty());
        assert!(!remove_tables(&mods).unwrap());
        assert!(out.join(folder::MARKER).exists());
        #[cfg(windows)]
        fs::remove_dir(out).unwrap();
        #[cfg(unix)]
        fs::remove_file(out).unwrap();
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn legacy_and_unexpected_files_are_never_deleted() {
        let root = std::env::temp_dir().join(format!("legacy-{}", std::process::id()));
        let mods = root.join("mods");
        let old = mods.join("pack/03-Merged");
        fs::create_dir_all(&old).unwrap();
        fs::write(
            old.join(folder::MARKER),
            "Made by Fateloom from these mods' RomFS clashes",
        )
        .unwrap();
        fs::write(old.join("notes"), "keep").unwrap();
        assert!(remove_tables(&mods).unwrap_err().contains("notes"));
        assert_eq!(fs::read(old.join("notes")).unwrap(), b"keep");
        fs::remove_file(old.join("notes")).unwrap();
        assert!(table_path(&mods, "../elsewhere", true).is_err());
        assert!(remove_tables(&mods).unwrap());
        assert!(fs::read_dir(&root).unwrap().flatten().any(|e| e
            .path()
            .join("old-0")
            .join(folder::MARKER)
            .exists()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn markers_survive_renames_and_duplicates() {
        let root = std::env::temp_dir().join(format!("markers-{}", std::process::id()));
        for (name, file, note) in [
            (
                "_wrapper/100-Merged",
                folder::MARKER,
                "Made by Fateloom from these mods' RomFS clashes",
            ),
            ("01-any", folder::MARKER, "tables"),
            (
                "pack/other",
                codefix::MARKER,
                "Made by Fateloom: code of the mods picked to win",
            ),
            (
                "02-Fateloom code",
                codefix::MARKER,
                "Made by Fateloom: copies",
            ),
            ("-helper", hookmod::MARK, "hooks"),
            ("dll host", dllmerge::MARK, ""),
        ] {
            fs::create_dir_all(root.join(name)).unwrap();
            fs::write(root.join(name).join(file), note).unwrap();
        }
        let all = find(&root).unwrap();
        assert_eq!(all.len(), 6);
        assert_eq!(all.iter().filter(|f| f.duplicate).count(), 2);
        assert!(unique(&root, Kind::Tables, true).is_err());
        assert!(unique(&root, Kind::Hooks, true)
            .unwrap_err()
            .contains("off"));
        assert!(unique(&root, Kind::Last, false)
            .unwrap()
            .unwrap()
            .ends_with("other"));
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn marked_legacy_content_is_refused_or_named() {
    let base = std::env::temp_dir().join(format!("legacy-content-{}", std::process::id()));
    let root = base.join("mods");
    let t = root.join("Great Compilation");
    fs::create_dir_all(t.join("romfs/UI")).unwrap();
    fs::write(t.join(folder::MARKER), "tables").unwrap();
    fs::write(
        t.join(folder::INPUTS),
        "output\tromfs/GameData/T.bin\told\n",
    )
    .unwrap();
    fs::write(t.join("romfs/UI/mine"), "keep").unwrap();
    assert!(remove_tables(&root)
        .unwrap_err()
        .contains("Great Compilation"));
    assert_eq!(fs::read(t.join("romfs/UI/mine")).unwrap(), b"keep");
    let d = root.join("Other");
    fs::create_dir_all(d.join("exefs")).unwrap();
    fs::write(d.join(codefix::MARKER), "Made by Fateloom: copies").unwrap();
    fs::write(d.join("exefs/mine.dll"), "keep").unwrap();
    patches::remove(&root).unwrap();
    let notes = saved_files(&root).join(" ");
    assert!(notes.contains("Other") && notes.contains("old-0"));
    assert!(fs::read_dir(&base)
        .unwrap()
        .flatten()
        .any(|e| fs::read(e.path().join("old-0/exefs/mine.dll")).is_ok_and(|b| b == b"keep")));
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn linked_mods_root_and_unsupported_child_names() {
    let base = std::env::temp_dir().join(format!("linked-root-{}", std::process::id()));
    let target = base.join("actual");
    let link = base.join("mods");
    fs::create_dir_all(&target).unwrap();
    #[cfg(windows)]
    assert!(std::process::Command::new("powershell.exe")
        .args(["-NoProfile","-NonInteractive","-Command","New-Item -ItemType Junction -Path $env:TEST_LINK -Target $env:TEST_OUTSIDE -ErrorAction Stop | Out-Null"])
        .env("TEST_LINK",&link).env("TEST_OUTSIDE",&target).status().unwrap().success());
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let real = target.canonicalize().unwrap();
    for name in ["Odd.", "Other "] {
        fs::create_dir(real.join(name)).unwrap();
    }
    let notes = recover(&link).unwrap().join(" ");
    assert!(
        notes.contains("Odd.") && notes.contains("Other "),
        "{notes}"
    );
    let mut tx = transaction::Transaction::new(&link, "tables").unwrap();
    let stage = tx.stage("00-Merged").unwrap();
    staging::put(&stage, &stage.join(folder::MARKER), "tables").unwrap();
    tx.commit(Default::default()).unwrap();
    assert_eq!(find(&link).unwrap().len(), 1);
    assert!(remove_tables(&link).unwrap());
    assert!(real.join("Odd.").is_dir());
    #[cfg(windows)]
    fs::remove_dir(link).unwrap();
    #[cfg(unix)]
    fs::remove_file(link).unwrap();
    fs::remove_dir_all(real).unwrap();
    fs::remove_dir_all(base).unwrap();
}
