//! Keep the previous merge and its record together across load-order changes.
use super::{inspect_choices, Choice, Game};
use crate::folder::{self, Dump, INPUTS, MARKER};
use std::collections::BTreeMap;
use std::{fs, io};
use std::path::{Path, PathBuf};

/// Recover the comparison folder before a rename can replace the record.
pub(crate) fn refresh_dump(dump: &Dump, out: &Path) -> Result<Dump, String> {
    let mut dump = dump.clone();
    if dump.older.is_none() && dump.roots.len() == 1 {
        let text = fs::read_to_string(out.join(INPUTS)).unwrap_or_default();
        dump.older = text
            .lines()
            .find_map(|l| l.strip_prefix("older-romfs\t"))
            .map(PathBuf::from);
    }
    Game::read(Some(&dump), None).check()?;
    Ok(dump)
}

/// A refresh can start a capture, or decide it is up to date, without
/// entering the table merge. Check active saved updates before either.
pub(crate) fn check_updates(dump: &Dump, mods: &Path, name: &str) -> Result<(), String> {
    if folder::read_picks(&mods.join(name))
        .iter()
        .any(super::is_update)
    {
        inspect_choices(mods, Some(dump), None, name, &BTreeMap::new())?.check()?;
    }
    Ok(())
}

/// Use the existing name for all validation. Only a refusal before publication
/// may put the old name back. The record travels with the folder.
pub fn with_priority<T>(
    mods: &Path,
    name: &str,
    adopt: bool,
    dump: &Dump,
    choices: Option<&BTreeMap<String, Choice>>,
    run: impl FnOnce(&Dump) -> Result<T, String>,
) -> Result<T, String> {
    let target = mods.join(name);
    let previous = crate::own::table_path(mods, name, adopt)?;
    if !adopt || previous == target {
        return run(dump);
    }
    let recovered;
    let dump = if choices.is_none() {
        recovered = refresh_dump(dump, &previous)?;
        &recovered
    } else {
        dump
    };
    inspect_choices(
        mods,
        Some(dump),
        None,
        name,
        choices.unwrap_or(&BTreeMap::new()),
    )?
    .check()?;
    renamed(&previous, &target, || run(dump))
}

// The merge callback runs synchronously under a temporary folder name.
// Only the saved-file notice uses this alias, never a move or deletion.
thread_local! {
    static ADOPTED: std::cell::RefCell<Option<(PathBuf, PathBuf)>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn original_name(target: &Path) -> Option<PathBuf> {
    ADOPTED.with_borrow(|pair| {
        pair.as_ref()
            .filter(|(t, _)| t == target)
            .map(|(_, old)| old.clone())
    })
}

/// The old name while a merge runs under the new one, beside the mods
/// folder. A stop before any tables are written must not leave a downloaded
/// mod renamed.
struct Renaming(PathBuf, fs::File);
type OldName = (String, String, crate::own::transaction::Hashes);

impl Renaming {
    fn start(old: &Path, target: &Path, files: &crate::own::transaction::Hashes) -> io::Result<Self> {
        use std::io::Write;
        // The download can lie inside another folder.
        let root = target.parent().unwrap();
        let name = |p: &Path| crate::own::transaction::relative(root, p);
        let path = crate::record::path(root, "renamed")?;
        let text = serde_json::to_vec(&(name(old)?, name(target)?, files))?;
        // An unfinished note has no rename behind it. The writer renames only
        // after this file is complete.
        let mut file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)?;
        // Held while the merge runs, so a second Fateloom leaves it alone.
        file.try_lock()
            .map_err(|_| io::Error::other("Another merge may be running. Try again when it finishes."))?;
        file.set_len(0)?;
        file.write_all(&text)?;
        file.sync_all()?;
        Ok(Self(path, file))
    }

    /// Only once the folder has its final name. Otherwise the next start
    /// needs the note.
    fn done(self) {
        drop(self.1);
        let _ = fs::remove_file(&self.0);
    }
}

/// After a stop during a merge. The tables are untouched if the folder still
/// holds exactly what it held under its old name. Nothing here may keep the
/// player from using Fateloom, so a problem is only reported.
pub(crate) fn restore_name(root: &Path, notes: &mut Vec<String>) {
    let Ok(path) = crate::record::path(root, "renamed") else { return };
    let stuck = |e: io::Error| {
        format!("Can't use {}. {e} Move this file out of the way.", crate::record::shown(&path))
    };
    match crate::record::plain(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return,
        Err(e) => return notes.push(stuck(e)),
        Ok(m) if !m.is_file() => return notes.push(stuck(io::Error::other("It is a folder."))),
        Ok(_) => (),
    }
    let mut text = Vec::new();
    let mut file = match crate::dllmerge::retry(|| fs::File::open(&path)) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return, // That merge just ended.
        Err(e) => return notes.push(stuck(e)),
    };
    if file.try_lock().is_err() {
        return; // That merge is still running.
    }
    if let Err(e) = io::Read::read_to_end(&mut file, &mut text) {
        return notes.push(stuck(e));
    }
    if let Ok((old, new, files)) = serde_json::from_slice::<OldName>(&text) {
        use crate::own::transaction::{checked, safe, tree};
        let from = root.join(&new);
        if safe(&new) && !new.contains(['/', '\\']) && crate::record::plain(&from).is_ok_and(|m| m.is_dir()) {
            let moved = tree(&from).and_then(|now| {
                if now != files {
                    return Ok(false);
                }
                let to = checked(root, &old)?;
                crate::dllmerge::retry(|| crate::record::move_new(&from, &to))?;
                Ok(true)
            });
            match moved {
                Ok(true) => notes.push(format!("The last merge stopped early. {old} has its name back.")),
                Ok(false) => (),
                // Another program holds a file. Keep the note for the next start.
                Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) => {
                    return notes.push(format!("The last merge stopped early. {new} should be called {old} again, but another program may be using it. {e} Close that program and start Fateloom again. To keep the new name, delete {}.", crate::record::shown(&path)))
                }
                Err(e) => notes.push(format!("The last merge stopped early. {new} was called {old} before and keeps its new name. {e}")),
            }
        }
    }
    drop(file);
    match fs::remove_file(&path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => notes.push(stuck(e)),
        _ => (),
    }
}

pub(crate) fn renamed<T>(
    old: &Path,
    target: &Path,
    run: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    use crate::own::transaction::tree;
    let before = tree(old).map_err(|e| e.to_string())?;
    if !old.join(MARKER).is_file() || target.exists() {
        return Err(format!(
            "Can't safely rename {}. Check the merged folder.",
            old.display()
        ));
    }
    let note = Renaming::start(old, target, &before)
        .map_err(|e| format!("Can't safely rename {}. {e}", old.display()))?;
    if let Err(e) = crate::record::move_new(old, target) {
        note.done();
        return Err(format!("{}: {e}", old.display()));
    }
    struct RestoreName(Option<(PathBuf, PathBuf)>);
    impl Drop for RestoreName {
        fn drop(&mut self) {
            ADOPTED.set(self.0.take());
        }
    }
    let _scope = RestoreName(ADOPTED.replace(Some((target.to_owned(), old.to_owned()))));
    let result = run();
    if let Err(why) = &result {
        let pending =
            crate::record::path(target.parent().unwrap(), "pending").map_err(|e| e.to_string())?;
        if !pending.exists() && tree(target).is_ok_and(|files| files == before) {
            crate::dllmerge::retry(|| crate::record::move_new(target, old))
                .map_err(|e| format!("{why}\nCouldn't restore {}: {e}", old.display()))?;
            note.done();
            return Err(why.replace(&target.display().to_string(), &old.display().to_string()));
        }
        return result; // The next start compares again, with the note.
    }
    note.done();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::tests::row_table;
    use crate::version::tests::{main_file, put, scratch};

    #[test]
    fn adopted_download_is_named_on_refusal_and_when_kept() {
        let dir = scratch("download");
        let root = dir.join("mods");
        let old = root.join("Great Compilation");
        let target = root.join("zz-Merged");
        put(old.join(MARKER), b"tables");
        put(old.join("logo"), b"mine");
        let undo = || renamed(&old, &target, || crate::own::remove_tables(&root));
        let why = undo().unwrap_err();
        assert!(
            why.contains("Great Compilation") && !why.contains("zz-Merged"),
            "{why}"
        );
        fs::remove_file(old.join("logo")).unwrap();
        assert!(undo().unwrap());
        let notes = crate::own::saved_files(&root);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("Great Compilation") && notes[0].contains("old-0"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_stop_during_the_merge_gives_a_downloaded_mod_its_name_back() {
        let dir = scratch("stopped");
        let root = dir.join("mods");
        let (old, target) = (root.join("Great Compilation"), root.join("zz-Merged"));
        put(old.join(MARKER), b"tables");
        let note = crate::record::path(&root, "renamed").unwrap();
        // What a killed merge leaves behind: the note and the new name.
        let stop = || {
            let kept = Renaming::start(&old, &target, &crate::own::transaction::tree(&old).unwrap()).unwrap();
            fs::rename(&old, &target).unwrap();
            // Another Fateloom waits for a merge that is still running.
            assert!(crate::own::recover(&root).unwrap().is_empty() && target.is_dir());
            let text = serde_json::to_vec(&(
                "Great Compilation",
                "zz-Merged",
                crate::own::transaction::tree(&target).unwrap(),
            ))
            .unwrap();
            drop(kept);
            fs::write(&note, text).unwrap();
        };
        stop();
        let said = crate::own::recover(&root).unwrap().join(" ");
        assert!(said.contains("Great Compilation has its name back"), "{said}");
        assert!(old.is_dir() && !target.exists() && !note.exists());
        // Once the merge changed the tables, the new name stays.
        stop();
        put(target.join("new"), b"merged");
        assert!(!crate::own::recover(&root).unwrap().join(" ").contains("name back"));
        assert!(target.is_dir() && !old.exists() && !note.exists());
        // A half-written note was never followed by a rename.
        fs::write(&note, b"[\"Great").unwrap();
        crate::own::recover(&root).unwrap();
        assert!(target.is_dir() && !note.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refused_merge_and_refresh_restore_the_name_record_and_tables() {
        let dir = scratch("adopt");
        let mods = dir.join("mods");
        let old = mods.join("00-Merged");
        let out = "zz-Merged";
        let dump = Dump::one(&dir.join("game"));
        let path = "GameData/T.bin";
        put(
            dir.join("game").join(path),
            &row_table(&[(0, "A", 1)]).write(),
        );
        put(old.join(MARKER), b"keep");
        put(old.join(INPUTS), b"previous record\r\n");
        put(old.join("romfs").join(path), b"previous table");
        let unchanged = || {
            assert!(!mods.join(out).exists());
            assert_eq!(fs::read(old.join(INPUTS)).unwrap(), b"previous record\r\n");
            assert_eq!(
                fs::read(old.join("romfs").join(path)).unwrap(),
                b"previous table"
            );
        };
        let merge = |capture| {
            with_priority(&mods, out, true, &dump, Some(&BTreeMap::new()), |d| {
                folder::merge_folder(d, &mods, out, false, true, capture, &|_, _, _, _| None)
            })
        };
        let missing = dir.join("missing capture");
        assert!(merge(Some(&missing)).is_err());
        unchanged();
        put(
            mods.join("zzz late/romfs").join(path),
            &row_table(&[(0, "A", 2)]).write(),
        );
        assert!(merge(None).unwrap_err().contains("zzz late"));
        unchanged();
        let error = with_priority(&mods, out, true, &dump, None, |d| {
            folder::refresh(d, &mods, out, false, None, &dir.join("cap"))
        })
        .unwrap_err();
        assert!(error.contains("zzz late"));
        unchanged();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saved_update_is_checked_under_the_previous_name_before_renaming() {
        let dir = scratch("saved_rename");
        let mods = dir.join("mods");
        let old = mods.join("00-Merged");
        let out = "zz-Merged";
        let game = dir.join("new/romfs");
        let before = dir.join("old/romfs");
        let path = "GameData/T.bin";
        let t = |x| row_table(&[(0, "A", x), (0, "B", x), (0, "C", x)]).write();
        put(game.join(path), &t(2));
        put(before.join(path), &t(1));
        put(dir.join("new/exefs/main"), &main_file(true));
        put(dir.join("old/exefs/main"), &main_file(false));
        put(mods.join("A/romfs").join(path), &t(1));
        put(old.join(MARKER), b"saved");
        let record = format!("older-romfs\t{}\n", before.display());
        put(old.join(INPUTS), record.as_bytes());
        folder::write_picks(&old, &[crate::version::update_pick("A")]).unwrap();
        let d = Dump::one(&game);
        for dump in [
            &d,
            &Dump {
                older: Some(game.clone()),
                ..d.clone()
            },
        ] {
            let run = |_: &Dump| -> Result<(), String> { panic!("called before checking") };
            assert!(
                with_priority(&mods, out, true, dump, Some(&BTreeMap::new()), run)
                    .unwrap_err()
                    .contains("for A")
            );
            assert!(folder::merge_folder(
                dump,
                &mods,
                "00-Merged",
                true,
                true,
                None,
                &|_, _, _, _| None
            )
            .is_err());
            assert_eq!(fs::read(old.join(INPUTS)).unwrap(), record.as_bytes());
            assert!(!mods.join(out).exists());
        }
        with_priority(&mods, out, true, &d, None, |recovered| {
            assert_eq!(recovered.older.as_ref(), Some(&before));
            assert!(mods.join(out).is_dir());
            Ok(())
        })
        .unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;
    use crate::own::{recover, transaction::tree};
    use crate::version::tests::{put, scratch};

    fn note(root: &Path, old: &str, files: &crate::own::transaction::Hashes) -> PathBuf {
        let path = crate::record::path(root, "renamed").unwrap();
        fs::write(&path, serde_json::to_vec(&(old, "zz-Merged", files)).unwrap()).unwrap();
        path
    }

    #[test]
    fn a_nested_download_returns_to_its_own_folder() {
        let dir = scratch("nested_name");
        let root = dir.join("mods");
        let (old, target) = (root.join("Pack/Sub/Great"), root.join("zz-Merged"));
        put(old.join(MARKER), b"tables");
        put(root.join("Great/mine"), b"other");
        let kept = Renaming::start(&old, &target, &tree(&old).unwrap()).unwrap();
        fs::rename(&old, &target).unwrap();
        drop(kept); // A stop: nobody called done().
        recover(&root).unwrap();
        assert!(old.join(MARKER).is_file() && !target.exists() && root.join("Great/mine").is_file());
        assert!(!crate::record::path(&root, "renamed").unwrap().exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_note_that_cannot_work_stops_nothing() {
        let dir = scratch("stuck_note");
        let root = dir.join("mods");
        let target = root.join("zz-Merged");
        put(target.join(MARKER), b"tables");
        let files = tree(&target).unwrap();
        for old in ["../stolen", "Pack/../../stolen", "no such folder/x", &"x".repeat(300)] {
            let path = note(&root, old, &files);
            assert!(recover(&root).unwrap().join(" ").contains("keeps its new name"));
            assert!(target.is_dir() && !path.exists() && !dir.join("stolen").exists());
        }
        let path = crate::record::path(&root, "renamed").unwrap();
        fs::create_dir(&path).unwrap();
        assert!(recover(&root).unwrap().join(" ").contains("fateloom-renamed"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_held_file_keeps_the_note_until_the_name_is_back() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = scratch("held_name");
        let root = dir.join("mods");
        let (old, target) = (root.join("Great"), root.join("zz-Merged"));
        put(old.join(MARKER), b"tables");
        put(old.join("romfs/T.bin"), b"t");
        for share in [3, 0] {
            let mut held = None;
            let why = renamed(&old, &target, || {
                held = Some(fs::OpenOptions::new().read(true).share_mode(share).open(target.join("romfs/T.bin")).unwrap());
                Err::<(), _>("refused".into())
            });
            assert!(why.is_err() && target.is_dir());
            assert!(recover(&root).unwrap().join(" ").contains("should be called Great again"));
            drop(held);
            assert!(recover(&root).unwrap().join(" ").contains("name back"));
            assert!(old.is_dir() && !target.exists());
            assert!(!crate::record::path(&root, "renamed").unwrap().exists());
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
