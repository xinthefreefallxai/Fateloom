//! A complete sibling directory is renamed into place. The pending journal
//! is published only when every new file and both receipts are ready. Resume
//! moves in order, including the interval between a move and its checkpoint.
use super::staging::{clean_staging, finish_work, put};
use super::*;
use std::collections::BTreeMap;
use std::io::Error;

pub(super) const RECEIPT: &str = "fateloom_files.json";
pub(crate) type Hashes = BTreeMap<String, String>;
// Format version, generated trees by canonical name, original patches by
// enabled path. The outside copy survives deletion of a generated folder.
pub(super) type Receipt = (String, BTreeMap<String, Hashes>, Hashes);
const VERSION: &str = "Fateloom files 1";
type Step = (String, String, String);
pub(super) type Journal = (String, String, Vec<Step>);

fn invalid(p: &Path) -> Error {
    Error::other(format!(
        "Check {}. Fateloom cannot safely move these files.",
        record::shown(p)
    ))
}

fn damaged(p: &Path) -> Error {
    Error::other(format!(
        "The merge record {} is damaged or from another version of Fateloom. Move this file out of the way and try again. Fateloom keeps a second copy.",
        record::shown(p)
    ))
}

pub(crate) fn safe(name: &str) -> bool {
    !name.split(['\\', '/']).any(|p| {
        p.is_empty()
            || p == "."
            || p == ".."
            || p.ends_with([' ', '.'])
            || p.contains([':', '\0'])
            || p.chars().any(char::is_control)
    })
}

/// Reject links at every component, including the leaf and broken links.
/// Only the final component can be absent.
pub(crate) fn checked(root: &Path, rel: &str) -> io::Result<PathBuf> {
    if !safe(rel) {
        return Err(invalid(Path::new(rel)));
    }
    let mut path = root.to_path_buf();
    let mut parts = rel.split(['\\', '/']).peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        if parts.peek().is_some() || path.try_exists()? || fs::symlink_metadata(&path).is_ok() {
            record::plain(&path)?;
        }
    }
    Ok(path)
}

pub(crate) fn relative(root: &Path, p: &Path) -> io::Result<String> {
    let s = p
        .strip_prefix(root)
        .ok()
        .and_then(Path::to_str)
        .ok_or_else(|| invalid(p))?;
    if !safe(s) {
        return Err(invalid(p));
    }
    Ok(s.replace('\\', "/"))
}

pub(crate) fn tree(dir: &Path) -> io::Result<Hashes> {
    fn visit(root: &Path, dir: &Path, out: &mut Hashes) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let p = entry?.path();
            let name = relative(root, &p)?;
            if record::plain(&p)?.is_dir() {
                out.insert(name, "directory".into());
                visit(root, &p, out)?;
            } else {
                out.insert(name, dllmerge::digest(&fs::read(&p)?));
            }
        }
        Ok(())
    }
    record::plain(dir)?;
    let mut out = Hashes::new();
    visit(dir, dir, &mut out)?;
    Ok(out)
}

fn fingerprint(p: &Path) -> io::Result<String> {
    if record::plain(p)?.is_dir() {
        Ok(dllmerge::digest(&serde_json::to_vec(&tree(p)?)?))
    } else {
        Ok(dllmerge::digest(&fs::read(p)?))
    }
}

pub(super) fn read(p: &Path) -> io::Result<Option<Receipt>> {
    if !checked_file(p)? {
        return Ok(None);
    }
    let r: Receipt = serde_json::from_slice(&fs::read(p)?).map_err(|_| damaged(p))?;
    if r.0 != VERSION {
        return Err(damaged(p));
    }
    Ok(Some(r))
}

pub(crate) type Originals = std::collections::BTreeSet<(String, String)>;

// One digest per path stays byte-compatible with the original format.
// An away record can remember several versions under the same name.
pub(crate) fn encode_away(files: &Originals) -> Hashes {
    let mut paths = Hashes::new();
    for (name, hash) in files {
        paths
            .entry(name.clone())
            .and_modify(|s| {
                s.push(' ');
                s.push_str(hash);
            })
            .or_insert_with(|| hash.clone());
    }
    paths
}

pub(crate) fn absent(root: &Path, group: &str) -> io::Result<Originals> {
    let path = record::path(root, &format!("{group}-away"))?;
    if !checked_file(&path)? {
        return Ok(Originals::new());
    }
    let damaged = || {
        Error::new(io::ErrorKind::InvalidData, format!(
        "The recovery record at {} is damaged. Undo or merge again to keep it separately. Check any files still ending in .fateloom-off.", path.display()))
    };
    let (version, outputs, files): Receipt =
        serde_json::from_slice(&fs::read(&path)?).map_err(|_| damaged())?;
    if version != VERSION || !outputs.is_empty() {
        return Err(damaged());
    }
    let mut result = Originals::new();
    for (name, hashes) in files {
        let valid = match group {
            "patches" => patches::patch(&name),
            "dlls" => {
                safe(&name)
                    && name.contains("/exefs/")
                    && name.to_ascii_lowercase().ends_with(".dll")
            }
            _ => false,
        };
        for hash in hashes.split(' ') {
            if !valid || hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(damaged());
            }
            result.insert((name.clone(), hash.to_ascii_lowercase()));
        }
    }
    Ok(result)
}

/// Only a writer holding the mods lock may quarantine a damaged record.
/// A locked file or a link is an I/O error, never evidence of corruption.
pub(crate) fn read_away(
    root: &Path,
    group: &str,
    write: bool,
    notes: &mut Vec<String>,
) -> io::Result<Originals> {
    match absent(root, group) {
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            let from = record::path(root, &format!("{group}-away"))?;
            let mut index = 1;
            let to = loop {
                let path = record::path(root, &format!("{group}-away-damaged-{index}"))?;
                match fs::symlink_metadata(&path) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => break path,
                    Err(e) => return Err(e),
                    Ok(_) => index += 1,
                }
            };
            if write {
                record::move_new(&from, &to)?;
                notes.push(format!("Kept the damaged recovery record at {}. Check the original mods before removing .fateloom-off from any file name.", to.display()));
            } else {
                notes.push(format!(
                    "{e} Fateloom will keep the damaged record at {}.",
                    to.display()
                ));
            }
            Ok(Originals::new())
        }
        result => result,
    }
}

fn lock(root: &Path) -> io::Result<fs::File> {
    let resolved = root.canonicalize()?;
    let root = resolved.as_path();
    record::plain(root)?;
    let busy = || {
        Error::other(format!(
            "Another merge may be writing in {}. Close the game and try again when it finishes.",
            record::shown(root)
        ))
    };
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        let path = record::path(root, "lock")?;
        // Exclusive open plus FILE_FLAG_DELETE_ON_CLOSE. Closing the last
        // handle (also on termination) releases and removes a newly created
        // lock together. Never unlink a pre-existing file by name.
        match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(0)
            .custom_flags(0x04000000)
            .open(&path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if let Err(e) = record::plain(&path) {
                    return Err(if e.kind() == io::ErrorKind::NotFound { busy() } else { e });
                }
                fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .share_mode(0)
                    .open(&path)
                    .map_err(|_| busy())?
            }
            Err(e) => {
                return Err(Error::other(format!(
                    "Cannot lock {} ({e}). {}",
                    path.display(),
                    busy()
                )))
            }
        }
    };
    // Lock the directory inode itself, avoiding the unlock/unlink race.
    #[cfg(not(windows))]
    let file = fs::File::open(root)?;
    file.try_lock().map_err(|_| busy())?;
    Ok(file)
}

/// Another Fateloom is writing here. Its work folder is alive, not a leftover.
pub fn busy(root: &Path) -> bool {
    lock(root).is_err()
}

pub(crate) fn begin(root: &Path) -> io::Result<fs::File> {
    let guard = lock(root)?;
    resume(root)?;
    Ok(guard)
}

fn pending(root: &Path) -> io::Result<PathBuf> {
    record::path(root, "pending")
}

pub fn recover(root: &Path) -> Result<Vec<String>, String> {
    let run = || -> io::Result<Vec<String>> {
        let _lock = lock(root)?;
        let mut notes = vec![];

        if let Some(recovery) = resume(root)? {
            let action = match recovery {
                Recovery::Finished => "finished",
                Recovery::Reversed(missing) => {
                    notes.extend(missing.iter().map(|(name, _)| record::absent_notice(name)));
                    "reversed"
                }
            };
            notes.push(format!("Fateloom {action} an interrupted merge or Undo. Check your mods and run Set up again on PC before playing."));
        }
        crate::version::output::restore_name(root, &mut notes);
        super::discover(root, &mut notes).map_err(Error::other)?;
        clean_staging(root, &mut notes)?;
        Ok(notes)
    };
    run().map_err(|e| format!("Can't finish the previous merge in {}. {e}", root.display()))
}

fn completed(path: &Path) -> io::Result<bool> {
    if !checked_file(path)? {
        return Ok(false);
    }
    match fs::read(path)?.as_slice() {
        b"" | b"done" => Ok(true),
        _ => Err(invalid(path)),
    }
}

pub(super) fn clear_checkpoints(work: &Path, steps: &[Step]) {
    for (i, (from, to, hash)) in steps.iter().enumerate() {
        for prefix in ["done", "reversed"] {
            let file = work.join(format!("{prefix}-{i}"));
            if completed(&file).unwrap_or(false) {
                let _ = fs::remove_file(file);
            }
        }
        if from == "receipt" && to == "work/prior" || from == "absent" && to == "work/prior-absent"
        {
            let prior = work.join(&to[5..]);
            if read(&prior).is_ok_and(|r| r.is_some())
                && fingerprint(&prior).is_ok_and(|h| &h == hash)
            {
                let _ = fs::remove_file(prior);
            }
        }
    }
}

// Only a recorded switch of an original can become an away entry. A
// missing generated folder, receipt or archive must still be accounted for.
fn patch_switch(a: &str, b: &str) -> Option<String> {
    let a = a.strip_prefix("mods/")?;
    let b = b.strip_prefix("mods/")?;
    let name = if a.strip_suffix(codefix::OFF) == Some(b) {
        b
    } else if b.strip_suffix(codefix::OFF) == Some(a) {
        a
    } else {
        return None;
    };
    patches::patch(name).then(|| name.to_owned())
}

// Called after reversing every move, while the pending journal and lock
// still exist. Repeating the union after a second stop is harmless.
fn remember_missing(root: &Path, work: &Path, missing: &Originals) -> io::Result<()> {
    let mut files = absent(root, "patches")?;
    if missing.is_subset(&files) {
        return Ok(());
    }
    files.extend(missing.iter().cloned());
    let receipt = (
        VERSION,
        BTreeMap::<String, Hashes>::new(),
        encode_away(&files),
    );
    let text = serde_json::to_string(&receipt)?;
    let staged = work.join("remember");
    if !checked_file(&staged)? {
        record::publish(&staged, &text)?;
    } else if fs::read_to_string(&staged)? != text {
        return Err(invalid(&staged));
    }
    checkpoint()?;
    fs::rename(staged, record::path(root, "patches-away")?)?;
    checkpoint()
}

enum Recovery {
    Finished,
    Reversed(Originals),
}

fn resume(root: &Path) -> io::Result<Option<Recovery>> {
    let journal = pending(root)?;
    if !checked_file(&journal)? {
        return Ok(None);
    }
    let (group, id, steps): Journal =
        serde_json::from_slice(&fs::read(&journal)?).map_err(|_| invalid(&journal))?;
    if !matches!(group.as_str(), "tables" | "hooks" | "patches" | "dlls-away")
        || !id.starts_with("work-")
    {
        return Err(invalid(&journal));
    }
    let work = record::path(root, &id)?;
    record::plain(&work).map_err(|e| {
        Error::other(format!(
            "Put {} back beside the mods folder and start Fateloom again. {e}",
            work.display()
        ))
    })?;
    let outer = record::path(root, &group)?;
    let resolve = |s: &str| -> io::Result<PathBuf> {
        if let Some(name) = s.strip_prefix("mods/") {
            return checked(root, name);
        }
        if let Some(name) = s.strip_prefix("work/") {
            return checked(&work, name);
        }
        if s == "absent" && group == "patches" {
            let file = record::path(root, "patches-away")?;
            checked_file(&file)?;
            return Ok(file);
        }
        if s == "receipt" {
            checked_file(&outer)?;
            return Ok(outer.clone());
        }
        Err(invalid(&journal))
    };
    let check = |name: &str, hash: &str| -> io::Result<PathBuf> {
        let path = resolve(name)?;
        if fingerprint(&path)? != hash {
            return Err(invalid(&path));
        }
        Ok(path)
    };
    let restore = |name: &str, e: Error| {
        let path = name
            .strip_prefix("mods/")
            .map(|n| root.join(n))
            .or_else(|| name.strip_prefix("work/").map(|n| work.join(n)))
            .unwrap_or_else(|| outer.clone());
        Error::other(format!(
            "Put {} back with its original name and contents, then start Fateloom again. {e}",
            path.display()
        ))
    };
    // An interrupted process resumes forward. A reported I/O failure instead
    // reverses completed moves. Persist that decision before reversing any
    // move, so a second interruption cannot accidentally finish the install.
    let rollback = work.join("rollback");
    let gone = |name: &str| -> io::Result<bool> {
        match resolve(name).and_then(|p| p.try_exists()) {
            Ok(exists) => Ok(!exists),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
            Err(e) => Err(restore(name, e)),
        }
    };
    let reverse = |count: usize| -> io::Result<Originals> {
        if count > steps.len() {
            return Err(invalid(&rollback));
        }
        let mut missing = Originals::new();
        // Once all reversals finish, replacing the away record changes
        // its fingerprint. Persist the final step before doing so.
        let reversed = work.join("reversed-all");
        if checked_file(&reversed)? {
            missing =
                serde_json::from_slice(&fs::read(&reversed)?).map_err(|_| invalid(&reversed))?;
            if group != "patches"
                || missing.is_empty()
                || !missing.iter().all(|(name, h)| {
                    steps[..count]
                        .iter()
                        .any(|(a, b, hash)| hash == h && patch_switch(a, b).as_ref() == Some(name))
                })
            {
                return Err(invalid(&reversed));
            }
        } else {
            for i in (0..count).rev() {
                let done = work.join(format!("reversed-{i}"));
                let (a, b, hash) = &steps[i];
                if group == "patches" {
                    if let Some(name) = patch_switch(a, b) {
                        if gone(a)? && gone(b)? {
                            missing.insert((name, hash.clone()));
                            continue;
                        }
                    }
                }
                if completed(&done)? {
                    check(a, hash).map_err(|e| restore(a, e))?;
                    continue;
                }
                let original = resolve(a).map_err(|e| restore(b, e))?;
                let moved = resolve(b).map_err(|e| restore(b, e))?;
                if moved.try_exists()? {
                    if fingerprint(&moved)? != *hash {
                        return Err(invalid(&moved));
                    }
                    record::move_new(&moved, &original).map_err(|e| restore(b, e))?;
                }
                checkpoint()?;
                check(a, hash).map_err(|e| restore(b, e))?;
                fs::File::create_new(&done)?.sync_all()?;
                checkpoint()?;
            }
            if !missing.is_empty() {
                record::publish(&reversed, &serde_json::to_string(&missing)?)?;
                checkpoint()?;
            }
        }
        if !missing.is_empty() {
            remember_missing(root, &work, &missing)?;
        }
        fs::remove_file(&journal)?;
        if !missing.is_empty() {
            let _ = fs::remove_file(&reversed);
        }
        // The previous outputs and receipt are live again. Discard only
        // untouched staged copies, never a changed item left in the work area.
        clear_checkpoints(&work, &steps);
        for (source, _, hash) in &steps {
            if source == "work/next"
                || source
                    .strip_prefix("work/new-")
                    .is_some_and(|n| n.parse::<usize>().is_ok())
            {
                let Ok(p) = resolve(source) else { continue };
                if fingerprint(&p).is_ok_and(|actual| actual == *hash) {
                    if source == "work/next" {
                        let _ = fs::remove_file(p);
                    } else {
                        let _ = fs::remove_dir_all(p);
                    }
                }
            }
        }
        let _ = fs::remove_file(&rollback);
        finish_work(&work);
        Ok(missing)
    };
    let undo = |count| reverse(count).map(|missing| Some(Recovery::Reversed(missing)));
    if checked_file(&rollback)? {
        let count = fs::read_to_string(&rollback)?
            .parse()
            .map_err(|_| invalid(&rollback))?;
        return undo(count);
    }
    let cancel = |count: usize, cause: Error| -> Error {
        let restored = record::publish(&rollback, &count.to_string()).and_then(|_| reverse(count));
        match restored {
            Ok(missing) => {
                let notes = missing.iter().map(|(name, _)| record::absent_notice(name)).collect::<Vec<_>>().join(" ");
                Error::other(format!("{cause} The previous files are back in place. {notes}"))
            }
            Err(e) => Error::other(format!("{cause} Could not finish restoring the previous files ({e}). Close the game and run Fateloom again.")),
        }
    };
    if group == "patches" {
        // Find the completed prefix, including a move that never reached
        // its checkpoint. If the next original is gone, do not publish
        // copies for a mod that may no longer be installed.
        let mut count = 0;
        let mut missing = false;
        for (i, (a, b, hash)) in steps.iter().enumerate() {
            let done = completed(&work.join(format!("done-{i}")))?;
            let absent = patch_switch(a, b).is_some() && gone(a)? && gone(b)?;
            missing |= absent;
            if done || absent || gone(a)? && check(b, hash).is_ok() {
                count = i + 1;
            }
            if !done {
                break;
            }
        }
        if missing {
            record::publish(&rollback, &count.to_string())?;
            return undo(count);
        }
    }
    for (i, (a, b, hash)) in steps.iter().enumerate() {
        let done = work.join(format!("done-{i}"));
        if completed(&done)? {
            check(b, hash).map_err(|e| restore(b, e))?;
            continue;
        }
        // If neither end exists, name the folder the player knew, not
        // a staging destination that might never have existed.
        if gone(a)? && gone(b)? {
            if group == "patches" && patch_switch(a, b).is_some() {
                record::publish(&rollback, &(i + 1).to_string())?;
                return undo(i + 1);
            }
            return Err(restore(a, Error::other("The original is missing.")));
        }
        let from = resolve(a).map_err(|e| restore(a, e))?;
        if from.try_exists().map_err(|e| restore(a, e))? {
            // The update can restore the enabled name in the short window
            // after the move. Never roll back over it or lose the off file.
            if a.starts_with("mods/") && b.starts_with("mods/") && check(b, hash).is_ok() {
                return Err(Error::other(format!("Both {} and {} exist. Move the new {} somewhere safe and start Fateloom again.",from.display(),root.join(&b[5..]).display(),from.display())));
            }
            let to = resolve(b).map_err(|e| cancel(i, restore(b, e)))?;
            check(a, hash).map_err(|e| cancel(i, restore(a, e)))?;
            record::move_new(&from, &to).map_err(|e| {
                cancel(
                    i,
                    Error::other(format!(
                        "Could not move {} to {}. {e}",
                        from.display(),
                        to.display()
                    )),
                )
            })?;
        }
        checkpoint()?;
        check(b, hash).map_err(|e| restore(b, e))?;
        fs::File::create_new(&done)
            .and_then(|f| f.sync_all())
            .map_err(|e| cancel(i + 1, e))?;
        checkpoint()?;
    }
    fs::remove_file(&journal).map_err(|e| cancel(steps.len(), e))?;
    // A moved folder or restored backup can have a stale outside record.
    // Preserve unverified files even when the inner receipt looks genuine.
    for (i, (_, b, _)) in steps.iter().enumerate() {
        if b == &format!("work/old-{i}") {
            let dir = work.join(format!("old-{i}"));
            if let Ok(Some(r)) = read(&work.join("prior")) {
                if matches_receipt(&dir, &r).unwrap_or(false) {
                    let _ = fs::remove_dir_all(dir);
                }
            }
        }
    }
    clear_checkpoints(&work, &steps);
    finish_work(&work);
    Ok(Some(Recovery::Finished))
}

pub(super) fn matches_receipt(dir: &Path, receipt: &Receipt) -> io::Result<bool> {
    let mut files = tree(dir)?;
    if files.remove(RECEIPT).is_none() || read(&dir.join(RECEIPT))?.as_ref() != Some(receipt) {
        return Ok(false);
    }
    // A launcher writes switches to mod.ini. Only ignore a file made
    // entirely of recognized switches, never a player's other settings.
    let ini = dir.join("mod.ini");
    let launcher_switch = |line: &str| {
        let line = line.trim();
        line.is_empty()
            || line=="# Written by the launcher's Mods page. on = this part of the mod is used, off = it is left out."
            || line.split_once('=').is_some_and(|(k,v)|{
                matches!(k.trim(),"exefs"|"romfs"|"romfs_ext"|"enabled")
                    && matches!(v.trim(),"on"|"off"|"true"|"false"|"0"|"1")
            })
    };
    let switches = files.contains_key("mod.ini")
        && fs::read_to_string(ini).is_ok_and(|s| s.lines().all(launcher_switch));
    // The helper rewrites observations while playing. Never exempt a
    // directory with this name, or the player's choices in hooks_first.tsv.
    let hooks = files.contains_key(hookmod::MARK);
    let fixed = |(name, value): &(&String, &String)| {
        !(switches && name.as_str() == "mod.ini"
            || hooks
                && value.as_str() != "directory"
                && matches!(name.as_str(), "hooks_seen.tsv" | "hooks_seen.tmp"))
    };
    Ok(receipt
        .1
        .values()
        .any(|v| v.iter().filter(fixed).eq(files.iter().filter(fixed))))
}

pub(crate) struct Transaction<'a> {
    root: &'a Path,
    group: &'static str,
    id: String,
    work: PathBuf,
    steps: Vec<Step>,
    outputs: Vec<String>,
    _lock: fs::File,
    published: bool,
}
impl<'a> Transaction<'a> {
    pub(crate) fn new(root: &'a Path, group: &'static str) -> io::Result<Self> {
        let guard = begin(root)?;
        Self::locked(root, group, guard)
    }

    pub(crate) fn locked(root: &'a Path, group: &'static str, guard: fs::File) -> io::Result<Self> {
        let id = format!(
            "work-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let work = record::path(root, &id)?;
        fs::create_dir(&work)?;
        fs::write(work.join("staging"), format!("Fateloom {id}\n"))?;
        Ok(Self {
            root,
            group,
            id,
            work,
            steps: Vec::new(),
            outputs: vec![],
            _lock: guard,
            published: false,
        })
    }

    /// No publication or deletion is authorized by a directory name.
    pub(crate) fn retire(&mut self, dir: &Path) -> io::Result<()> {
        let rel = relative(self.root, dir)?;
        checked(self.root, &rel)?;
        let kind = marker(dir)?.ok_or_else(|| invalid(dir))?;
        let files = tree(dir)?;
        let prior = read(&dir.join(RECEIPT))?.or(read(&record::path(self.root, self.group)?)?);
        if kind == Kind::Tables && prior.is_none() {
            let text = fs::read_to_string(dir.join(folder::INPUTS)).unwrap_or_default();
            let mut expected: Vec<_> = text
                .lines()
                .filter(|l| l.starts_with("output\tromfs"))
                .map(str::to_owned)
                .collect();
            expected.sort();
            if !expected.is_empty() && folder::output_state(dir) != expected {
                return Err(Error::other(format!("The tables in {} differ from the old merge record. Move this folder somewhere safe before merging or undoing.",dir.display())));
            }
        }
        let recorded = prior.as_ref().and_then(|r| {
            r.1.values().find(|v| {
                let mark = match kind {
                    Kind::Tables => folder::MARKER,
                    Kind::Hooks => hookmod::MARK,
                    _ => codefix::MARKER,
                };
                v.get(mark).is_some() && (r.1.len() == 1 || files.get(mark) == v.get(mark))
            })
        });
        for (name, digest) in &files {
            if name == RECEIPT
                || name == "mod.ini"
                || recorded.is_some_and(|r| r.contains_key(name))
            {
                continue;
            }
            // Launchers and the helper write these after installation.
            if kind == Kind::Hooks
                && (matches!(
                    name.as_str(),
                    "hooks_seen.tsv" | "hooks_first.tsv" | "hooks_seen.tmp" | "hooks_first.tmp"
                ) || name
                    .strip_prefix("hooks_first.")
                    .and_then(|s| s.strip_suffix(".tmp"))
                    .is_some_and(|n| n.parse::<usize>().is_ok()))
            {
                continue;
            }
            if kind == Kind::First && name.ends_with("/mod.ini") {
                continue;
            }
            // Legacy releases did not have a second record. Keep the
            // complete tree in a backup and refuse unrelated contents.
            let known = recorded.is_none()
                && match kind {
                    Kind::Tables => {
                        matches!(
                            name.as_str(),
                            folder::MARKER | folder::PICKS | folder::INPUTS | folder::DLL_EDITS
                        ) || ["romfs", "romfs_ext"]
                            .iter()
                            .any(|n| name == n || name.starts_with(&format!("{n}/")))
                    }
                    Kind::Hooks => matches!(
                        name.as_str(),
                        hookmod::MARK | "exefs" | "exefs/fateloom_hooks.dll"
                    ),
                    Kind::First | Kind::Last => {
                        name == codefix::MARKER
                            || digest == "directory"
                            || name.split('/').any(|s| s == "exefs")
                    }
                    _ => false,
                };
            if !known {
                return Err(Error::other(format!(
                    "Fateloom did not write {}. Move it somewhere safe first.",
                    dir.join(name).display()
                )));
            }
        }
        let hash = dllmerge::digest(&serde_json::to_vec(&files)?);
        self.steps.push((
            format!("mods/{rel}"),
            format!("work/old-{}", self.steps.len()),
            hash,
        ));
        Ok(())
    }

    pub(crate) fn stage(&mut self, name: &str) -> io::Result<PathBuf> {
        if !safe(name) || name.contains(['/', '\\']) {
            return Err(invalid(Path::new(name)));
        }
        let to = checked(self.root, name)?;
        if to.exists()
            && !self
                .steps
                .iter()
                .any(|(s, _, _)| s == &format!("mods/{name}"))
        {
            return Err(invalid(&to));
        }
        let d = self.work.join(format!("new-{}", self.outputs.len()));
        fs::create_dir(&d)?;
        self.outputs.push(name.to_owned());
        Ok(d)
    }

    pub(crate) fn archive(&mut self, from: &Path, hash: &str) -> io::Result<()> {
        let name = relative(self.root, from)?;
        if fingerprint(&checked(self.root, &name)?)? != hash {
            return Err(invalid(from));
        }
        self.steps.push((
            format!("mods/{name}"),
            format!("work/earlier-{}", self.steps.len()),
            hash.to_owned(),
        ));
        Ok(())
    }

    pub(super) fn switch(&mut self, from: &Path, to: &Path, hash: &str) -> io::Result<()> {
        let a = relative(self.root, from)?;
        let b = relative(self.root, to)?;
        let source = checked(self.root, &a)?;
        let dest = checked(self.root, &b)?;
        if fingerprint(&source)? != hash
            || dest.try_exists()? && !self.steps.iter().any(|(p, _, _)| p == &format!("mods/{b}"))
        {
            return Err(invalid(&dest));
        }
        self.steps
            .push((format!("mods/{a}"), format!("mods/{b}"), hash.to_owned()));
        Ok(())
    }

    // The temporary record is itself a checked staging file. A kill
    // cannot leave a .writing file in the player's mods folder.
    pub(crate) fn publish_record(&self, to: &Path, text: &str) -> io::Result<()> {
        let tmp = self.work.join("publishing");
        staging::write(&self.work, &tmp, text.as_bytes())?;
        record::move_new(&tmp, to)
    }

    pub(crate) fn guard(&self) -> io::Result<fs::File> {
        self._lock.try_clone()
    }

    pub(super) fn defer_patches(&mut self, missing: &Hashes) -> io::Result<()> {
        let path = record::path(self.root, "patches-away")?;
        if let Some(old) = read(&path)? {
            if &old.2 == missing {
                return Ok(());
            }
            self.steps.push((
                "absent".into(),
                "work/prior-absent".into(),
                fingerprint(&path)?,
            ));
        }
        if !missing.is_empty() {
            let data = serde_json::to_vec(&(VERSION, BTreeMap::<String, Hashes>::new(), missing))?;
            let staged = self.work.join("absent");
            staging::write(&self.work, &staged, &data)?;
            self.steps.push((
                "work/absent".into(),
                "absent".into(),
                dllmerge::digest(&data),
            ));
        }
        Ok(())
    }

    pub(crate) fn commit(mut self, off: Hashes) -> io::Result<()> {
        let mut receipt = (VERSION.to_owned(), BTreeMap::new(), off);
        let mut dirs = Vec::new();
        for (n, name) in self.outputs.iter().enumerate() {
            let dir = self.work.join(format!("new-{n}"));
            if marker(&dir)?.is_none() {
                return Err(invalid(&dir));
            }
            receipt.1.insert(name.clone(), tree(&dir)?);
            dirs.push(dir);
        }
        let text = serde_json::to_string(&receipt)?;
        for (n, dir) in dirs.iter().enumerate() {
            put(dir, &dir.join(RECEIPT), &text)?;
            self.steps.push((
                format!("work/new-{n}"),
                format!("mods/{}", self.outputs[n]),
                fingerprint(dir)?,
            ));
        }
        let outer = record::path(self.root, self.group)?;
        if checked_file(&outer)? {
            read(&outer)?;
            self.steps
                .push(("receipt".into(), "work/prior".into(), fingerprint(&outer)?));
        }
        if !dirs.is_empty() || !receipt.2.is_empty() {
            let next = self.work.join("next");
            staging::write(&self.work, &next, text.as_bytes())?;
            self.steps
                .push(("work/next".into(), "receipt".into(), fingerprint(&next)?));
        }
        let plan = serde_json::to_string(&(self.group, &self.id, &self.steps))?;
        // Recovery uses the real paths in plan. The copy retained for
        // notices names the mod as it was before priority adoption.
        if self.group == "tables" {
            for (from, to, _) in &mut self.steps {
                if let Some(name) = from
                    .strip_prefix("mods/")
                    .filter(|_| to.starts_with("work/old-"))
                {
                    if let Some(old) = crate::version::output::original_name(&self.root.join(name))
                    {
                        *from = format!("mods/{}", relative(self.root, &old)?);
                    }
                }
            }
        }
        let moves = serde_json::to_vec(&(self.group, &self.id, &self.steps))?;
        staging::write(&self.work, &self.work.join("moves"), &moves)?;
        self.publish_record(&pending(self.root)?, &plan)?;
        self.published = true;
        checkpoint()?;
        match resume(self.root)? {
            Some(Recovery::Reversed(missing)) => {
                let notes = missing
                    .iter()
                    .map(|(name, _)| record::absent_notice(name))
                    .collect::<Vec<_>>()
                    .join(" ");
                Err(Error::other(format!(
                    "Fateloom reversed the changes. {notes}"
                )))
            }
            _ => Ok(()),
        }
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.published {
            finish_work(&self.work);
        }
    }
}

#[cfg(test)]
thread_local! { static STOP:std::cell::Cell<usize>=const{std::cell::Cell::new(0)}; }
fn checkpoint() -> io::Result<()> {
    #[cfg(test)]
    if STOP.with(|n| {
        let was = n.get();
        n.set(was.saturating_sub(1));
        was == 1
    }) {
        return Err(Error::other("interrupted"));
    }
    Ok(())
}

#[cfg(windows)]
#[test]
fn long_paths_and_locked_moves_preserve_the_whole_previous_merge() {
    use std::os::windows::fs::OpenOptionsExt;
    let base = std::env::temp_dir().join(format!("long-{}", std::process::id()));
    let root = base
        .join("a".repeat(90))
        .join("b".repeat(90))
        .join("c".repeat(90))
        .join("mods");
    assert!(root.as_os_str().len() > 260);
    let a = root.join("A/exefs/first.ips");
    let b = root.join("B/exefs/second.ips");
    for p in [&a, &b] {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, p.file_name().unwrap().to_str().unwrap()).unwrap();
    }
    let original = tree(&root).unwrap();
    let publish = || {
        let installed = patches::Installed::load(&root, false).unwrap();
        let files = patches::Files::from([(
            codefix::MARKER.into(),
            b"Made by Fateloom: copies of code patches,\n".to_vec(),
        )]);
        installed.publish(
            &root,
            Transaction::new(&root, "patches").unwrap(),
            &[(codefix::FOLDER, files)],
            &[a.clone(), b.clone()].into(),
            &[],
        )
    };
    // Allow hashing but deny a rename of the second original. The first
    // must be back under its original name before the call returns.
    let lock = |p: &Path| {
        fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(p)
            .unwrap()
    };
    let held = lock(&b);
    assert!(publish().unwrap_err().contains("back in place"));
    assert_eq!(tree(&root).unwrap(), original);
    assert!(!pending(&root).unwrap().exists());
    drop(held);
    publish().unwrap();
    record::move_new(&root.join(codefix::FOLDER), &root.join("100-Old")).unwrap();
    publish().unwrap();
    let merged = tree(&root).unwrap();
    let receipt = record::path(&root, "patches").unwrap();
    let before = fs::read(&receipt).unwrap();
    let held = lock(&root.join("B/exefs/second.ips.fateloom-off"));
    for stop in [0, 6, 7, 8, 9] {
        STOP.with(|n| n.set(stop));
        assert!(patches::remove(&root).is_err());
        STOP.with(|n| n.set(0));
        assert_eq!(pending(&root).unwrap().exists(), stop != 0);
        recover(&root).unwrap();
        assert_eq!(tree(&root).unwrap(), merged);
        assert_eq!(fs::read(&receipt).unwrap(), before);
    }
    drop(held);
    assert!(patches::remove(&root).unwrap());
    assert_eq!(tree(&root).unwrap(), original);
    assert!(!receipt.exists());
    assert!(!fs::read_dir(root.parent().unwrap())
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().contains("fateloom-work-")));
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn interrupted_patch_moves_survive_lost_records_and_numbering() {
    for stop in 1..=8 {
        let base =
            std::env::temp_dir().join(format!("interrupted-patch-{}-{stop}", std::process::id()));
        let root = base.join("mods");
        let path = root.join("A/exefs/patch.ips");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"original").unwrap();
        let unrelated = root.join("A/exefs/other.ips.fateloom-off");
        fs::write(&unrelated, b"unrelated").unwrap();
        let installed = patches::Installed::load(&root, false).unwrap();
        let files = patches::Files::from([(
            codefix::MARKER.into(),
            b"Made by Fateloom: copies of code patches,\n".to_vec(),
        )]);
        STOP.with(|n| n.set(stop));
        let result = installed.publish(
            &root,
            Transaction::new(&root, "patches").unwrap(),
            &[(codefix::FOLDER, files)],
            &[path].into(),
            &[],
        );
        assert_eq!(result.is_err(), stop <= 7);
        STOP.with(|n| n.set(0));
        recover(&root).unwrap();
        let outside = record::path(&root, "patches").unwrap();
        if stop % 2 == 0 {
            fs::remove_file(outside).unwrap()
        } else {
            fs::remove_dir_all(root.join(codefix::FOLDER)).unwrap()
        }
        fs::rename(root.join("A"), root.join("_100-A")).unwrap();
        let off = root.join("_100-A/exefs/patch.ips.fateloom-off");
        fs::write(&off, b"changed").unwrap();
        assert!(patches::remove(&root).is_err());
        assert_eq!(fs::read(&off).unwrap(), b"changed");
        fs::write(&off, b"original").unwrap();
        assert!(patches::remove(&root).unwrap());
        assert_eq!(
            fs::read(root.join("_100-A/exefs/patch.ips")).unwrap(),
            b"original"
        );
        assert_eq!(
            fs::read(root.join("_100-A/exefs/other.ips.fateloom-off")).unwrap(),
            b"unrelated"
        );
        fs::remove_dir_all(base).unwrap();
    }
}

#[test]
fn stop_at_every_move_and_checkpoint() {
    for stop in 1..=10 {
        let root = std::env::temp_dir().join(format!("resume-{}-{stop}", std::process::id()));
        let mods = root.join("mods");
        fs::create_dir_all(&mods).unwrap();
        let live = mods.join(hookmod::FOLDER);
        let install = |data: &str| -> io::Result<()> {
            let mut tx = Transaction::new(&mods, "hooks")?;
            if live.exists() {
                tx.retire(&live)?
            }
            fs::write(tx.stage(hookmod::FOLDER)?.join(hookmod::MARK), data)?;
            tx.commit(Hashes::new())
        };
        install("first").unwrap();
        STOP.with(|n| n.set(stop));
        assert_eq!(install("second").is_err(), stop <= 9);
        STOP.with(|n| n.set(0));
        recover(&mods).unwrap();
        recover(&mods).unwrap();
        assert_eq!(fs::read(live.join(hookmod::MARK)).unwrap(), b"second");
        assert!(matches_receipt(
            &live,
            &read(&record::path(&mods, "hooks").unwrap())
                .unwrap()
                .unwrap()
        )
        .unwrap());
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn missing_after_stop_reverses_and_remembers_even_across_a_second_stop() {
    for stop in 1..=7 {
        let base = std::env::temp_dir().join(format!("missing-{}-{stop}", std::process::id()));
        let root = base.join("mods");
        let patch = root.join("B/exefs/test.ips");
        fs::create_dir_all(patch.parent().unwrap()).unwrap();
        fs::write(&patch, b"original").unwrap();
        let tx = Transaction::new(&root, "patches").unwrap();
        let installed = patches::Installed::load(&root, false).unwrap();
        let files = patches::Files::from([(
            codefix::MARKER.into(),
            b"Made by Fateloom: copies\n".to_vec(),
        )]);
        STOP.with(|n| n.set(stop));
        installed
            .publish(
                &root,
                tx,
                &[(codefix::FOLDER, files)],
                &[patch.clone()].into(),
                &[],
            )
            .unwrap_err();
        STOP.with(|n| n.set(0));
        fs::rename(root.join("B"), base.join("moved")).unwrap();
        STOP.with(|n| n.set(stop.min(3)));
        assert!(recover(&root).is_err());
        STOP.with(|n| n.set(0));
        let note = recover(&root).unwrap().join(" ");
        assert!(
            note.contains("test.ips") && note.contains("reversed") && note.contains("Set up"),
            "{note}"
        );
        assert!(!pending(&root).unwrap().exists());
        assert!(!root.join(codefix::FOLDER).exists());
        assert_eq!(absent(&root, "patches").unwrap().len(), 1);
        assert!(!patches::remove(&root).unwrap());
        fs::rename(base.join("moved"), root.join("B")).unwrap();
        patches::remove(&root).unwrap();
        assert_eq!(fs::read(patch).unwrap(), b"original");
        fs::remove_dir_all(base).unwrap();
    }
}

#[test]
fn missing_generated_folder_before_a_move_names_the_original() {
    let base = std::env::temp_dir().join(format!("missing-folder-{}", std::process::id()));
    let root = base.join("mods");
    let old = root.join("Great Compilation");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join(folder::MARKER), "tables").unwrap();
    STOP.with(|n| n.set(1));
    remove_tables(&root).unwrap_err();
    fs::rename(&old, root.join("renamed")).unwrap();
    let why = recover(&root).unwrap_err();
    assert!(
        why.contains("Great Compilation") && !why.contains("old-0"),
        "{why}"
    );
    fs::rename(root.join("renamed"), old).unwrap();
    recover(&root).unwrap();
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn one_lock_for_all_writers_and_only_verified_staging_is_cleaned() {
    let base = std::env::temp_dir().join(format!("locked-{}", std::process::id()));
    let root = base.join("mods");
    fs::create_dir_all(&root).unwrap();
    let lock_path = record::path(&root, "lock").unwrap();
    let mut tx = Transaction::new(&root, "tables").unwrap();
    assert!(patches::remove(&root).is_err());
    assert!(remove_tables(&root).is_err());
    assert!(dllmerge::remove(&root).is_err());
    assert!(hookmod::install(&root, &base.join("absent"))
        .unwrap_err()
        .contains("merge"));
    let stage = tx.stage("00-Merged").unwrap();
    put(&stage, &stage.join(folder::MARKER), b"tables").unwrap();
    // Simulate death before publishing a journal.
    tx.published = true;
    drop(tx);
    assert!(!lock_path.exists());
    assert!(recover(&root).unwrap().join(" ").contains("staging"));
    assert!(!stage.exists());
    let mut tx = Transaction::new(&root, "tables").unwrap();
    let stage = tx.stage("00-Merged").unwrap();
    put(&stage, &stage.join(folder::MARKER), b"tables").unwrap();
    fs::write(stage.join("notes"), "keep").unwrap();
    drop(tx);
    recover(&root).unwrap();
    assert_eq!(fs::read(stage.join("notes")).unwrap(), b"keep");
    assert!(saved_files(&root).join(" ").contains("fateloom-work"));
    fs::write(&lock_path, b"player").unwrap();
    recover(&root).unwrap();
    assert_eq!(fs::read(lock_path).unwrap(), b"player");
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn orphaned_checkpoints_need_the_recorded_moves_and_matching_bytes() {
    let base = std::env::temp_dir().join(format!("checkpoints-{}", std::process::id()));
    let root = base.join("mods");
    fs::create_dir_all(&root).unwrap();
    for changed in [false, true] {
        let mut tx = Transaction::new(&root, "tables").unwrap();
        let work = tx.work.clone();
        let prior =
            serde_json::to_vec(&(VERSION, BTreeMap::<String, Hashes>::new(), Hashes::new()))
                .unwrap();
        let plan = serde_json::to_vec(&(
            "tables",
            &tx.id,
            [("receipt", "work/prior", dllmerge::digest(&prior))],
        ))
        .unwrap();
        staging::write(&work, &work.join("moves"), &plan).unwrap();
        fs::write(work.join("prior"), prior).unwrap();
        fs::write(work.join("done-0"), if changed { "notes" } else { "" }).unwrap();
        tx.published = true;
        drop(tx);
        recover(&root).unwrap();
        assert_eq!(work.exists(), changed);
        if changed {
            assert_eq!(fs::read(work.join("done-0")).unwrap(), b"notes");
        }
    }
    let other = base.join("mods.fateloom-work-1-2.txt");
    fs::create_dir(&other).unwrap();
    let mut tx = Transaction::new(&other, "tables").unwrap();
    let work = tx.work.clone();
    let id = tx.id.clone();
    tx.published = true;
    drop(tx);
    recover(&root).unwrap();
    assert!(work.exists());
    fs::write(work.join("staging"), format!("Fateloom {id}\nplayer notes")).unwrap();
    recover(&other).unwrap();
    assert!(work.exists());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn restored_table_can_have_files_absent_from_the_newer_receipt() {
    let base = std::env::temp_dir().join(format!("backup-tables-{}", std::process::id()));
    let root = base.join("mods");
    fs::create_dir_all(&root).unwrap();
    let publish = |extra: bool| {
        let mut tx = Transaction::new(&root, "tables").unwrap();
        let old = root.join("00-Merged");
        if old.exists() {
            tx.retire(&old).unwrap();
        }
        let stage = tx.stage("00-Merged").unwrap();
        put(&stage, &stage.join(folder::MARKER), b"tables").unwrap();
        if extra {
            put(
                &stage,
                &stage.join("romfs/GameData/Variable.bin"),
                b"backup",
            )
            .unwrap();
        }
        tx.commit(Hashes::new()).unwrap();
    };
    for undo in [false, true] {
        publish(true);
        let live = root.join("00-Merged");
        let backup = base.join("copy");
        fs::rename(&live, &backup).unwrap();
        publish(false);
        fs::remove_dir_all(&live).unwrap();
        fs::rename(&backup, &live).unwrap();
        fs::write(live.join("mod.ini"),"# Written by the launcher's Mods page. on = this part of the mod is used, off = it is left out.\nromfs = on\nexefs = on\n").unwrap();
        if !undo {
            publish(false);
        }
        assert!(remove_tables(&root).unwrap());
        let notes = saved_files(&root);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("00-Merged"));
        let kept = fs::read_dir(&base)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.join("old-0").is_dir())
            .unwrap();
        assert!(notes[0].contains(kept.file_name().unwrap().to_str().unwrap()));
        assert_eq!(
            fs::read(kept.join("old-0/romfs/GameData/Variable.bin")).unwrap(),
            b"backup"
        );
        fs::remove_dir_all(kept).unwrap();
    }
    fs::remove_dir_all(base).unwrap();
}
