//! Patch recovery. A suffix alone never identifies an original. Prefer the
//! outside receipt, or the identical copy in a surviving generated folder.
use super::transaction::{self, Hashes, Transaction, RECEIPT};
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Error;

pub(crate) type Files = BTreeMap<PathBuf, Vec<u8>>;

pub(crate) struct Installed {
    pub dirs: Vec<Found>,
    // Enabled paths of originals, including old files superseded by updates.
    off: BTreeMap<PathBuf, String>,
    pending: Hashes,
    away: transaction::Originals,
    pub(crate) damaged: Option<String>,
    pub(crate) warnings: Vec<String>,
    pub(crate) notes: Vec<String>,
    issues: Vec<String>,
}

fn suffix(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(codefix::OFF);
    s.into()
}

pub(super) fn patch(name: &str) -> bool {
    transaction::safe(name)
        && name
            .split('/')
            .skip(1)
            .any(|s| s.eq_ignore_ascii_case("exefs") || s.eq_ignore_ascii_case("exefs_patches"))
        && Path::new(name).extension().is_some_and(|ext| {
            ["ips", "ips32", "pchtxt"]
                .iter()
                .any(|x| ext.eq_ignore_ascii_case(x))
        })
}

fn candidates(root: &Path, dir: &Path, all: &mut Vec<String>) -> io::Result<()> {
    for e in fs::read_dir(dir)? {
        let p = e?.path();
        if p.file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with([' ', '.']))
        {
            continue;
        }
        let m = fs::symlink_metadata(&p)?;
        if record::linked(&m) {
            continue;
        }
        if m.is_dir() {
            if !["romfs", "romfs_ext", "romfslite"]
                .iter()
                .any(|s| p.file_name().unwrap().eq_ignore_ascii_case(s))
                && !generated_code(&p)
            {
                candidates(root, &p, all)?;
            }
        } else {
            let on = codefix::switched_on(&p);
            if on != p {
                let rel = transaction::relative(root, &on)?;
                if patch(&rel) {
                    all.push(rel)
                }
            }
        }
    }
    Ok(())
}

fn expected(root: &Path, dirs: &[Found]) -> io::Result<Hashes> {
    let outside = transaction::read(&record::path(root, "patches")?)?;
    let mut saved = None;
    for f in dirs {
        if let Some(inner) = transaction::read(&f.dir.join(RECEIPT))? {
            if saved.as_ref().is_some_and(|r| *r != inner)
                || outside.as_ref().is_some_and(|r| *r != inner)
                    && status::verify_contents(f, &inner).is_err()
            {
                return Err(Error::other(format!("The records for {} disagree. Restore this folder and its matching recovery record from the same backup.",f.dir.display())));
            }
            saved = Some(inner);
        }
    }
    if let Some(inner) = saved {
        // A backup of the mods folder brings back its own matching
        // receipt. A partial restore can also leave switched-off originals
        // from the newer installation. Keep those claims, too.
        let mut expected = inner.2;
        if let Some(outer) = outside.filter(|r| r.2 != expected) {
            // The restored record may predate a launcher rename. A newer
            // exact path for the same bytes accounts for one absent older
            // path, not a second copy. Never replace a still-present claim.
            let identity = |name: &str, hash: &str| {
                (
                    name.rsplit('/').next().unwrap().to_ascii_lowercase(),
                    hash.to_owned(),
                )
            };
            let mut absent = BTreeMap::<_, Vec<String>>::new();
            for (name, hash) in &expected {
                let missing = |path: &str| match transaction::checked(root, path) {
                    Ok(p) => p.try_exists().is_ok_and(|exists| !exists),
                    Err(e) => e.kind() == io::ErrorKind::NotFound,
                };
                if patch(name) && missing(name) && missing(&format!("{name}{}", codefix::OFF)) {
                    absent
                        .entry(identity(name, hash))
                        .or_default()
                        .push(name.clone());
                }
            }
            for (name, hash) in outer.2 {
                if expected.contains_key(&name) || !patch(&name) {
                    continue;
                }
                let Ok(path) = transaction::checked(root, &format!("{name}{}", codefix::OFF))
                else {
                    continue;
                };
                if !path.is_file() {
                    continue;
                }
                if fs::read(&path).is_ok_and(|b| dllmerge::digest(&b) == hash) {
                    if let Some(old) = absent.get_mut(&identity(&name, &hash)).and_then(Vec::pop) {
                        expected.remove(&old);
                    }
                }
                expected.insert(name, hash);
            }
        }
        return Ok(expected);
    }
    if let Some(r) = outside {
        return Ok(r.2);
    }
    let mut manual = Vec::new();
    for f in dirs.iter().filter(|f| f.kind == Kind::First) {
        let note = fs::read_to_string(f.dir.join(codefix::MARKER))?;
        // Legacy off lines can be copied into any downloaded mod. They
        // identify a file to check manually, never permission to enable it.
        for p in note.lines().filter_map(|l| l.strip_prefix("off\t")) {
            let name = p.replace('\\', "/");
            if !patch(&name)
                || !transaction::checked(root, &name)
                    .is_ok_and(|p| p.is_file() && !suffix(&p).exists())
            {
                if patch(&name) {
                    manual.push(format!("No verified record for {name}.fateloom-off. After checking the original mod, rename {name}.fateloom-off to {name}. If missing, restore {name} from the original mod. Never overwrite an update."));
                } else {
                    manual.push(format!("Invalid patch name in {}. Check the original mod and move these old copies somewhere safe.", f.dir.display()));
                }
            }
        }
    }
    if !manual.is_empty() {
        manual.push("Then run folders --undo-code before merging again.".into());
        return Err(Error::other(manual.join("\n")));
    }
    Ok(Hashes::new())
}

pub fn switched_off(root: &Path) -> Result<Vec<String>, String> {
    let installed = Installed::load(root, true)?;
    let mut notes = installed.notes;
    transaction::read_away(root, "dlls", false, &mut notes).map_err(|e| e.to_string())?;
    notes.extend(installed.issues);
    for name in installed.off.keys() {
        notes.push(format!(
            "The code merge switched off {}. Use folders --undo-code to restore it.",
            suffix(name).display()
        ));
    }
    Ok(notes)
}

impl Installed {
    pub fn load(root: &Path, undo: bool) -> Result<Self, String> {
        let dirs: Vec<_> = find(root)?.into_iter().filter(|f| f.kind.code()).collect();
        if !undo {
            for name in [codefix::FOLDER, codefix::LAST] {
                let path = root.join(name);
                if path
                    .try_exists()
                    .map_err(|e| format!("{}: {e}", path.display()))?
                    && !dirs.iter().any(|f| f.dir == path)
                {
                    return Err(format!(
                        "{} has no Fateloom code marker. Move it somewhere safe before merging.",
                        path.display()
                    ));
                }
            }
        }
        for f in &dirs {
            if f.duplicate {
                return Err(format!("Duplicate code copies including {}. Move the extra copy out of the mods folder.",f.dir.display()));
            }
            if !undo && f.off {
                return Err(format!(
                    "{} is switched off. Turn it on or undo the code merge.",
                    f.dir.display()
                ));
            }
        }
        let load = || -> io::Result<Self> {
            let mut saved: transaction::Originals = expected(root, &dirs)?.into_iter().collect();
            let mut notes = vec![];
            let previous = transaction::read_away(root, "patches", false, &mut notes)?;
            saved.extend(previous.iter().cloned());
            let mut result = Self {
                dirs,
                off: BTreeMap::new(),
                pending: Hashes::new(),
                away: transaction::Originals::new(),
                damaged: notes.first().cloned(),
                warnings: notes,
                notes: vec![],
                issues: vec![],
            };
            for (name, _) in &saved {
                if !patch(name) {
                    return Err(Error::other(format!(
                        "Invalid patch path in the recovery record: {name}"
                    )));
                }
            }
            let mut all = Vec::new();
            candidates(root, root, &mut all)?;
            let mut disabled = Hashes::new();
            for name in all {
                let path = suffix(&root.join(&name));
                let data = fs::read(&path).map_err(|e| {
                    Error::other(format!("Close the game and check {}. {e}", path.display()))
                })?;
                disabled.insert(name, dllmerge::digest(&data));
            }
            let matches = record::originals(&saved, &disabled, |n, h| {
                transaction::checked(root, n)
                    .and_then(fs::read)
                    .is_ok_and(|b| dllmerge::digest(&b) == h)
            });
            for ((name, hash), item) in matches {
                match item {
                    Ok(record::Original::Off(n)) => {
                        disabled.remove(&n);
                        result.off.insert(root.join(n), hash);
                    }
                    Ok(record::Original::Active) => (),
                    Ok(record::Original::Away) => {
                        let entry = (name, hash);
                        if !previous.contains(&entry) {
                            result.notes.push(record::absent_notice(&entry.0));
                        }
                        result.away.insert(entry);
                    }
                    Err(e) => {
                        let entry = (name, hash);
                        if previous.contains(&entry) {
                            result.away.insert(entry);
                        } else {
                            result.pending.insert(entry.0, entry.1);
                        }
                        result.issues.push(e);
                    }
                }
            }
            for name in disabled.keys() {
                result.warnings.push(format!(
                    "Left {name}.fateloom-off switched off. No matching recovery record was found. Check the original mod. To use this patch, rename {name}.fateloom-off to {name}."
                ));
            }
            result.notes.extend(result.warnings.iter().cloned());
            if !undo && !result.issues.is_empty() {
                return Err(Error::other(result.issues.join("\n")));
            }
            Ok(result)
        };
        load().map_err(|e| format!("Can't check switched-off patches. {e}"))
    }

    // Only call after taking the transaction lock. Delay moving a
    // damaged record until all read-only checks have succeeded.
    pub(crate) fn keep_damaged(&mut self, root: &Path) -> Result<(), String> {
        if let Some(preview) = &self.damaged {
            self.notes.retain(|n| n != preview);
            transaction::read_away(root, "patches", true, &mut self.notes)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn active(&self) -> BTreeSet<PathBuf> {
        self.off.keys().filter(|p| !p.exists()).cloned().collect()
    }

    pub fn fits(&self, root: &Path, name: &str, want: &Files) -> bool {
        let Some(f) = self.dirs.iter().find(|f| f.kind.name("") == name) else {
            return want.is_empty();
        };
        if f.dir != root.join(name) || status::verify(root, f).is_err() {
            return false;
        }
        let mut paths = Vec::new();
        crate::code::files_below(&f.dir, &mut paths);
        paths.retain(|p| !p.ends_with(RECEIPT) && !p.ends_with("mod.ini"));
        paths.len() == want.len()
            && want
                .iter()
                .all(|(p, b)| fs::read(f.dir.join(p)).is_ok_and(|v| v == *b))
    }

    fn switches(
        &self,
        tx: &mut Transaction<'_>,
        root: &Path,
        want: &BTreeSet<PathBuf>,
        excluded: &[PathBuf],
    ) -> io::Result<Hashes> {
        let mut next = self.pending.clone();
        for (p, hash) in &self.off {
            if excluded.iter().any(|dir| p.starts_with(dir)) || want.contains(p) && !p.exists() {
                next.insert(transaction::relative(root, p)?, hash.clone());
            } else if !p.try_exists()? {
                tx.switch(&suffix(p), p, hash)?;
            } else {
                // An update arrived. Keep the prior bytes outside the
                // loader and clear the suffix before any further rename.
                tx.archive(&suffix(p), hash)?;
            }
        }
        let mut switching = BTreeSet::new();
        for p in want {
            let name = transaction::relative(root, p)?;
            if next.contains_key(&name) {
                continue;
            }
            if !patch(&name) {
                return Err(Error::other(format!(
                    "Can't switch off {name}. Check its patch folder."
                )));
            }
            let from = transaction::checked(root, &name)?;
            let to = suffix(&from);
            if to.file_name().is_some_and(|n| n.to_string_lossy().encode_utf16().count() > 255) {
                return Err(Error::other(format!("Can't switch off {name} because its file name is too long. Shorten this file name and merge again.")));
            }
            if to.try_exists()? && !self.off.contains_key(p) {
                return Err(Error::other(format!(
                    "{} was not switched off by this merge. Move it somewhere safe first.",
                    to.display()
                )));
            }
            let hash = dllmerge::digest(&fs::read(&from)?);
            tx.switch(&from, &to, &hash)?;
            switching.insert((
                name.rsplit('/').next().unwrap().to_ascii_lowercase(),
                hash.clone(),
            ));
            next.insert(name, hash);
        }
        // Keep a pre-existing player copy out of the recovery pool. A
        // later removal of the real mod could leave just that one match.
        if !switching.is_empty() {
            let mut all = vec![];
            candidates(root, root, &mut all)?;
            for name in all {
                let p = root.join(&name);
                if self.off.contains_key(&p) {
                    continue;
                }
                let file = suffix(&p);
                let key = name.rsplit('/').next().unwrap().to_ascii_lowercase();
                let data = fs::read(&file).map_err(|e| {
                    Error::other(format!("Close the game and check {}. {e}", file.display()))
                })?;
                if switching.contains(&(key, dllmerge::digest(&data))) {
                    return Err(Error::other(format!("A switched-off copy already exists at {}. Move it somewhere safe before merging code.",file.display())));
                }
            }
        }
        Ok(next)
    }

    pub fn publish(
        &self,
        root: &Path,
        mut tx: Transaction<'_>,
        folders: &[(&str, Files)],
        off: &BTreeSet<PathBuf>,
        excluded: &[PathBuf],
    ) -> Result<(), String> {
        let run = || -> io::Result<()> {
            for f in &self.dirs {
                tx.retire(&f.dir)?
            }
            for (name, files) in folders {
                if files.is_empty() {
                    continue;
                }
                if host::is_off(&root.join(name)) {
                    return Err(Error::other(format!(
                        "{name} is switched off. Turn it on before merging."
                    )));
                }
                let stage = tx.stage(name)?;
                for (p, b) in files {
                    if !p.to_str().is_some_and(transaction::safe) {
                        return Err(Error::other("Invalid file name in the code merge."));
                    }
                    let to = stage.join(p);
                    staging::put(&stage, &to, b)?;
                }
                if let Some(old) = self.dirs.iter().find(|f| f.kind.name("") == *name) {
                    if old.dir.join("mod.ini").is_file() {
                        staging::put(
                            &stage,
                            &stage.join("mod.ini"),
                            fs::read(old.dir.join("mod.ini"))?,
                        )?;
                    }
                }
            }
            let next = self.switches(&mut tx, root, off, excluded)?;
            tx.defer_patches(&transaction::encode_away(&self.away))?;
            tx.commit(next)
        };
        run().map_err(|e| {
            let mut why =
                format!("Can't finish the code merge. {e} Run Fateloom again before playing.");
            if self.damaged.is_some() {
                why.push_str(&format!("\n{}", self.notes.join("\n")));
            }
            why
        })
    }
}

pub(crate) fn remove(root: &Path) -> Result<bool, String> {
    remove_with_notes(root).map(|r| r.0)
}

pub(crate) fn remove_with_notes(root: &Path) -> Result<(bool, Vec<String>), String> {
    let tx = Transaction::new(root, "patches").map_err(|e| e.to_string())?;
    let mut found = Installed::load(root, true)?;
    found.keep_damaged(root)?;
    if found.off.is_empty()
        && found.dirs.is_empty()
        && found.pending.is_empty()
        && !record::path(root, "patches")
            .map_err(|e| e.to_string())?
            .exists()
    {
        if found.away == transaction::absent(root, "patches").map_err(|e| e.to_string())? {
            return Ok((false, found.notes));
        }
    }
    found.publish(root, tx, &[], &BTreeSet::new(), &[])?;
    if !found.issues.is_empty() {
        found.notes.extend(found.issues);
        return Err(format!("Undo is incomplete. Fateloom kept the recovery record. {}\nRun Set up again on PC before playing.",found.notes.join("\n")));
    }
    Ok((true, found.notes))
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("own-{tag}-{}", std::process::id()))
                .join("mods");
            for name in ["01-Foo", "02-Foo"] {
                fs::create_dir_all(root.join(name).join("exefs")).unwrap();
                fs::write(root.join(name).join("exefs/a.ips"), b"same").unwrap();
            }
            let this = Self(root);
            this.merge().unwrap();
            this
        }
        fn merge(&self) -> Result<(), String> {
            let root = &self.0;
            let tx = Transaction::new(root, "patches").unwrap();
            let installed = Installed::load(root, false)?;
            let files = Files::from([(
                codefix::MARKER.into(),
                b"Made by Fateloom: copies\ninputs\tabc\n".to_vec(),
            )]);
            let off = ["01-Foo", "02-Foo"]
                .map(|n| root.join(n).join("exefs/a.ips"))
                .into();
            installed.publish(root, tx, &[(codefix::FOLDER, files)], &off, &[])
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(self.0.parent().unwrap()).unwrap();
        }
    }
    #[test]
    fn exact_then_unique_renamed_and_returned_patch() {
        let t = Fixture::new("matches");
        let root = &t.0;
        t.merge().unwrap();
        let away = root.parent().unwrap().join("away");
        fs::rename(root.join("02-Foo"), &away).unwrap();
        let (done, notes) = remove_with_notes(root).unwrap();
        assert!(done && notes.join(" ").contains("02-Foo/exefs/a.ips"));
        assert_eq!(remove_with_notes(root).unwrap(), (false, vec![]));
        assert_eq!(fs::read(root.join("01-Foo/exefs/a.ips")).unwrap(), b"same");
        assert!(switched_off(root).unwrap().is_empty());
        assert!(!record::path(root, "patches").unwrap().exists());
        assert_eq!(transaction::absent(root, "patches").unwrap().len(), 1);
        let installed = Installed::load(root, false).unwrap();
        installed
            .publish(
                root,
                Transaction::new(root, "patches").unwrap(),
                &[],
                &BTreeSet::new(),
                &[],
            )
            .unwrap();
        fs::rename(away, root.join("my mod")).unwrap();
        assert!(remove(root).unwrap());
        assert_eq!(fs::read(root.join("my mod/exefs/a.ips")).unwrap(), b"same");
        assert!(!record::path(root, "patches").unwrap().exists());
        assert!(!record::path(root, "patches-away").unwrap().exists());
    }
    #[test]
    fn downloaded_code_with_an_inner_receipt_is_kept_by_name() {
        for previous in [true, false] {
            let t = Fixture::new("download");
            let root = &t.0;
            let outside = record::path(root, "patches").unwrap();
            if previous {
                let mut other = transaction::read(&outside).unwrap().unwrap();
                other.2.clear();
                fs::write(&outside, serde_json::to_vec(&other).unwrap()).unwrap();
            } else {
                fs::remove_file(&outside).unwrap();
            }
            let downloaded = root.join("Great Compilation");
            fs::rename(root.join(codefix::FOLDER), &downloaded).unwrap();
            let files = transaction::tree(&downloaded).unwrap();
            remove(root).unwrap();
            let notes = saved_files(root);
            assert_eq!(notes.len(), 1);
            assert!(notes[0].contains("Great Compilation") && notes[0].contains("old-0"));
            let saved = fs::read_dir(root.parent().unwrap())
                .unwrap()
                .flatten()
                .map(|e| e.path().join("old-0"))
                .find(|p| p.exists())
                .unwrap();
            assert_eq!(transaction::tree(&saved).unwrap(), files);
        }
    }
    #[test]
    fn copied_patch_stays_off_and_is_named() {
        let t = Fixture::new("copied");
        let root = &t.0;
        let extra = root.join("03-Foo/exefs/a.ips.fateloom-off");
        fs::create_dir_all(extra.parent().unwrap()).unwrap();
        fs::write(&extra, b"same").unwrap();
        t.merge().unwrap();
        let (_, notes) = remove_with_notes(root).unwrap();
        assert!(notes.join(" ").contains("03-Foo"));
        assert_eq!(fs::read(&extra).unwrap(), b"same");
        assert!(root.join("01-Foo/exefs/a.ips").is_file());
    }
    #[test]
    fn ambiguous_copy_and_changed_patch_keep_receipt() {
        let t = Fixture::new("ambiguous");
        let root = &t.0;
        fs::rename(root.join("01-Foo"), root.join("moved")).unwrap();
        let twin = root.join("player/exefs/a.ips.fateloom-off");
        fs::create_dir_all(twin.parent().unwrap()).unwrap();
        fs::write(&twin, "same").unwrap();
        assert!(remove(root).unwrap_err().contains("uniquely"));
        assert_eq!(fs::read(&twin).unwrap(), b"same");
        fs::write(&twin, "different").unwrap();
        remove(root).unwrap();
        assert_eq!(fs::read(&twin).unwrap(), b"different");
        assert_eq!(fs::read(root.join("moved/exefs/a.ips")).unwrap(), b"same");
    }
    #[test]
    fn restored_backup_and_update_can_merge_and_undo() {
        let t = Fixture::new("backup");
        let root = &t.0;
        let file = root.join("01-Foo/exefs/a.ips");
        let outside = record::path(root, "patches").unwrap();
        let mut newer = transaction::read(&outside).unwrap().unwrap();
        newer.2.clear();
        fs::write(&outside, serde_json::to_vec(&newer).unwrap()).unwrap();
        fs::write(root.join(codefix::FOLDER).join("mod.ini"), "launcher").unwrap();
        fs::write(&file, "update").unwrap();
        remove(root).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"update");
        assert!(!suffix(&file).exists());
        let notes = saved_files(root).join(" ");
        assert!(notes.contains("earlier-") && notes.contains("01-Foo"));
        t.merge().unwrap();
        remove(root).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"update");
    }
    #[test]
    fn restored_numbered_backup_counts_each_patch_once() {
        let t = Fixture::new("renumbered-backup");
        let root = &t.0;
        let outside = record::path(root, "patches").unwrap();
        let mut newer = transaction::read(&outside).unwrap().unwrap();
        for (old, new) in [("01-Foo", "07-Foo"), ("02-Foo", "11-Foo")] {
            fs::rename(root.join(old), root.join(new)).unwrap();
            let h = newer.2.remove(&format!("{old}/exefs/a.ips")).unwrap();
            newer.2.insert(format!("{new}/exefs/a.ips"), h);
        }
        fs::write(outside, serde_json::to_vec(&newer).unwrap()).unwrap();
        assert_eq!(switched_off(root).unwrap().len(), 2);
        remove(root).unwrap();
        for name in ["07-Foo", "11-Foo"] {
            assert_eq!(
                fs::read(root.join(name).join("exefs/a.ips")).unwrap(),
                b"same"
            );
        }
    }
    #[test]
    fn preexisting_patch_twin_never_becomes_a_recovery_candidate() {
        let t = Fixture::new("preexisting");
        let root = &t.0;
        remove(root).unwrap();
        let twin = root.join("mine/exefs/A.ips.fateloom-off");
        fs::create_dir_all(twin.parent().unwrap()).unwrap();
        fs::write(&twin, b"same").unwrap();
        assert!(t.merge().unwrap_err().contains("mine"));
        assert!(!remove(root).unwrap());
        assert_eq!(fs::read(twin).unwrap(), b"same");
        assert!(root.join("01-Foo/exefs/a.ips").is_file());
    }
    #[test]
    fn two_renumbered_equal_patches_and_one_returning_from_a_pack() {
        let t = Fixture::new("equal");
        let root = &t.0;
        let base = root.parent().unwrap();
        for (from, to) in [("01-Foo", "05-Foo"), ("02-Foo", "07-Foo")] {
            fs::rename(root.join(from), root.join(to)).unwrap();
        }
        assert_eq!(Installed::load(root, false).unwrap().active().len(), 2);
        fs::rename(root.join("05-Foo"), base.join("one")).unwrap();
        fs::rename(root.join("07-Foo"), base.join("two")).unwrap();
        remove(root).unwrap();
        fs::create_dir(root.join("Pack")).unwrap();
        for (i, name) in ["one", "two"].into_iter().enumerate() {
            let to = root.join("Pack").join(name);
            fs::rename(base.join(name), &to).unwrap();
            assert!(remove(root).unwrap());
            assert_eq!(fs::read(to.join("exefs/a.ips")).unwrap(), b"same");
            assert_eq!(transaction::absent(root, "patches").unwrap().len(), 1 - i);
        }
    }

    #[test]
    fn both_patch_versions_survive_old_and_new_away_records() {
        let t = Fixture::new("versions");
        let root = &t.0;
        let base = root.parent().unwrap();
        let dir = root.join("01-Foo");
        fs::rename(&dir, base.join("one")).unwrap();
        remove(root).unwrap();
        let path = record::path(root, "patches-away").unwrap();
        let old = format!(
            r#"["Fateloom files 1",{{}},{{"01-Foo/exefs/a.ips":"{}"}}]"#,
            dllmerge::digest(b"same")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), old);
        fs::write(&path, old).unwrap();
        fs::create_dir_all(dir.join("exefs")).unwrap();
        fs::write(dir.join("exefs/a.ips"), b"updated").unwrap();
        t.merge().unwrap();
        t.merge().unwrap();
        fs::rename(&dir, base.join("two")).unwrap();
        remove(root).unwrap();
        assert_eq!(transaction::absent(root, "patches").unwrap().len(), 2);
        for (name, bytes) in [("two", "updated"), ("one", "same")] {
            fs::rename(base.join(name), &dir).unwrap();
            assert!(remove(root).unwrap());
            assert_eq!(fs::read_to_string(dir.join("exefs/a.ips")).unwrap(), bytes);
            fs::remove_dir_all(&dir).unwrap();
        }
        assert!(!path.exists());
    }

    #[test]
    fn damaged_or_missing_record_names_every_unverified_patch() {
        let t = Fixture::new("damaged");
        let root = &t.0;
        fs::remove_file(record::path(root, "patches").unwrap()).unwrap();
        fs::remove_dir_all(root.join(codefix::FOLDER)).unwrap();
        let path = record::path(root, "patches-away").unwrap();
        let saved = record::path(root, "patches-away-damaged-1").unwrap();
        fs::write(&path, "{").unwrap();
        fs::write(&saved, "keep").unwrap();
        let listing = switched_off(root).unwrap().join(" ");
        assert!(listing.contains("damaged") && listing.contains("02-Foo"));
        assert_eq!(fs::read(&path).unwrap(), b"{");
        let (_, notes) = remove_with_notes(root).unwrap();
        assert!(notes.join(" ").contains("patches-away-damaged-2"));
        assert_eq!(fs::read(saved).unwrap(), b"keep");
        assert_eq!(
            fs::read(record::path(root, "patches-away-damaged-2").unwrap()).unwrap(),
            b"{"
        );
        assert!(!path.exists());
        for text in [
            switched_off(root).unwrap(),
            crate::code::scan(root).problems,
            remove_with_notes(root).unwrap().1,
        ] {
            let text = text.join(" ");
            assert!(text.contains("01-Foo") && text.contains("02-Foo") && text.contains("rename"));
        }
        assert!(root.join("01-Foo/exefs/a.ips.fateloom-off").is_file());
    }

    #[test]
    fn unsigned_marker_never_enables_a_player_patch() {
        let t = Fixture::new("legacy");
        let root = &t.0;
        let dir = root.join(codefix::FOLDER);
        fs::remove_file(record::path(root, "patches").unwrap()).unwrap();
        fs::remove_file(dir.join(RECEIPT)).unwrap();
        fs::write(
            dir.join(codefix::MARKER),
            "Made by Fateloom: copies of code patches,\noff\t01-Foo/exefs/a.ips\noff\t02-Foo/exefs/a.ips\n",
        )
        .unwrap();
        let why = remove(root).unwrap_err();
        for name in ["01-Foo", "02-Foo"] {
            assert!(why.contains(&format!(
                "rename {name}/exefs/a.ips.fateloom-off to {name}/exefs/a.ips"
            )));
        }
        fs::create_dir_all(root.join(codefix::LAST)).unwrap();
        fs::write(
            root.join(codefix::LAST).join(codefix::MARKER),
            "Made by Fateloom: code of the mods picked",
        )
        .unwrap();
        let rows = inspect(root, "zz-Merged", false, None).unwrap();
        assert!(rows
            .iter()
            .all(|row| !row.issues.join(" ").contains("Merge again")));
        let issues = rows[0].issues.join(" ");
        assert!(issues.contains("--undo-code") && !issues.contains("Merge again"));
        assert!(root.join("01-Foo/exefs/a.ips.fateloom-off").exists());
    }
}
