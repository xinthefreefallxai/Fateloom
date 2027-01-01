//! An unpublished tree has no receipt yet. Log the intended names and
//! digests before creating files, so a later process can discard only
//! matching staged bytes. A name like new-0 by itself proves nothing.
use super::*;
use std::io::Write;
use transaction::{relative, Hashes};

pub(crate) fn put(stage: &Path, path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    let work = stage
        .parent()
        .ok_or_else(|| io::Error::other("Missing staging folder."))?;
    write(work, path, bytes.as_ref())
}

pub(super) fn write(work: &Path, path: &Path, data: &[u8]) -> io::Result<()> {
    let name = relative(work, path)?;
    let mut log = fs::OpenOptions::new()
        .append(true)
        .open(work.join("staging"))?;
    writeln!(log, "{}\t{name}", dllmerge::digest(data))?;
    fs::create_dir_all(path.parent().unwrap())?;
    let mut file = fs::File::create_new(path)?;
    file.write_all(data)?;
    file.sync_all()
}

fn work_id(work: &Path) -> Option<&str> {
    let (_, id) = work
        .file_name()?
        .to_str()?
        .strip_suffix(".txt")?
        .rsplit_once(".fateloom-")?;
    let (pid, time) = id.strip_prefix("work-")?.split_once('-')?;
    pid.parse::<u32>().ok()?;
    time.parse::<u128>().ok()?;
    Some(id)
}

fn owned(work: &Path) -> io::Result<Hashes> {
    let id = work_id(work).ok_or_else(|| io::Error::other("Unknown work folder"))?;
    let log = work.join("staging");
    record::plain(work)?;
    record::plain(&log)?;
    let text = fs::read_to_string(log)?;
    let mut lines = text.lines();
    if lines.next() != Some(&format!("Fateloom {id}")) {
        return Err(io::Error::other("Missing staging record"));
    }
    let mut expected = Hashes::new();
    for line in lines {
        let Some((hash, name)) = line.split_once('\t') else {
            return Err(io::Error::other("Incomplete staging record"));
        };
        if hash.len() != 64
            || !hash.bytes().all(|b| b.is_ascii_hexdigit())
            || !transaction::safe(name)
            || expected.insert(name.to_owned(), hash.to_owned()).is_some()
        {
            return Err(io::Error::other("Invalid staging record"));
        }
    }
    Ok(expected)
}

pub(super) fn finish_work(work: &Path) {
    let Ok(expected) = owned(work) else { return };
    // A stop may fall between clearing the pending journal and removing
    // its checkpoints. The saved move list must itself be a staged file.
    let moves = work.join("moves");
    if checked_file(&moves).unwrap_or(false) {
        let Ok(bytes) = fs::read(&moves) else { return };
        if expected.get("moves") != Some(&dllmerge::digest(&bytes)) {
            return;
        }
        let Ok((_, id, steps)) = serde_json::from_slice::<transaction::Journal>(&bytes) else {
            return;
        };
        if Some(id.as_str()) != work_id(work) {
            return;
        }
        transaction::clear_checkpoints(work, &steps);
    }
    let Ok(entries) = fs::read_dir(work) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(name) = relative(work, &path) else {
            return;
        };
        if name == "staging" || name == "moves" {
            continue;
        }
        if name
            .strip_prefix("new-")
            .is_some_and(|s| s.parse::<usize>().is_ok())
        {
            let Ok(tree) = transaction::tree(&path) else {
                return;
            };
            if tree.iter().all(|(p, h)| {
                let key = format!("{name}/{p}");
                if h == "directory" {
                    expected.keys().any(|n| n.starts_with(&format!("{key}/")))
                } else {
                    expected.get(&key) == Some(h)
                }
            }) {
                let _ = fs::remove_dir_all(&path);
            }
        } else if matches!(name.as_str(), "next" | "publishing" | "absent")
            && record::plain(&path).is_ok_and(|m| m.is_file())
            && fs::read(&path).is_ok_and(|b| expected.get(&name) == Some(&dllmerge::digest(&b)))
        {
            let _ = fs::remove_file(&path);
        }
    }
    // Keep the original names available for every saved copy.
    if !fs::read_dir(work).is_ok_and(|mut it| {
        it.all(|e| e.is_ok_and(|e| e.file_name() == "staging" || e.file_name() == "moves"))
    }) {
        return;
    }
    if moves.exists() {
        if !record::plain(&moves).is_ok_and(|m| m.is_file())
            || !fs::read(&moves).is_ok_and(|b| expected.get("moves") == Some(&dllmerge::digest(&b)))
        {
            return;
        }
        let _ = fs::remove_file(moves);
    }
    let _ = fs::remove_file(work.join("staging"));
    let _ = fs::remove_dir(work);
}

fn work_dirs(root: &Path) -> io::Result<Vec<PathBuf>> {
    let base = root.canonicalize()?;
    let prefix = format!(
        "{}.fateloom-",
        base.file_name().unwrap_or_default().to_string_lossy()
    );
    let mut dirs = vec![];
    for entry in fs::read_dir(
        base.parent()
            .ok_or_else(|| io::Error::other("Choose a mods folder below the drive root."))?,
    )? {
        let e = entry?;
        if e.file_name().to_string_lossy().starts_with(&prefix)
            && work_id(&e.path()).is_some_and(|id| {
                e.file_name() == std::ffi::OsStr::new(&format!("{prefix}{id}.txt"))
            })
            && record::plain(&e.path()).is_ok_and(|m| m.is_dir())
        {
            dirs.push(e.path());
        }
    }
    Ok(dirs)
}

pub(crate) fn clean_staging(root: &Path, notes: &mut Vec<String>) -> io::Result<()> {
    for dir in work_dirs(root)? {
        finish_work(&dir);
        if !dir.exists() {
            notes.push(format!(
                "Removed unfinished staging files in {}.",
                record::shown(&dir)
            ))
        }
    }
    Ok(())
}

/// Includes copies kept by an earlier process, even after a stop between
/// the last rename and the first chance to tell the player.
pub fn saved_files(root: &Path) -> Vec<String> {
    let mut notes = vec![];
    for work in work_dirs(root).unwrap_or_default() {
        let moves = work.join("moves");
        let mut named = false;
        if checked_file(&moves).unwrap_or(false) {
            if let Some((_, _, steps)) = fs::read(&moves)
                .ok()
                .and_then(|b| serde_json::from_slice::<transaction::Journal>(&b).ok())
            {
                for (a, b, _) in steps {
                    if let (Some(old), Some(saved)) =
                        (a.strip_prefix("mods/"), b.strip_prefix("work/"))
                    {
                        if transaction::safe(saved)
                            && !saved.contains(['/', '\\'])
                            && work.join(saved).exists()
                        {
                            named = true;
                            notes.push(format!(
                                "Kept the previous {old} at {}. Check it before deleting it.",
                                record::shown(&work.join(saved))
                            ));
                        }
                    }
                }
            }
        }
        if !named {
            notes.push(format!(
                "Kept files Fateloom could not verify at {}. Check them before deleting anything.",
                record::shown(&work)
            ));
        }
    }
    notes
}
