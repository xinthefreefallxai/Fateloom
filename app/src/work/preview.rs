//! Short-lived, read-only preview. Nothing here authorizes a write.
use super::*;
use std::time::SystemTime;

pub const CHANGED: &str = "Your mods changed. Check the new questions, then Weave.";

pub enum Answer {
    Tables(Vec<SavedPick>),
    Code,
}

#[derive(PartialEq)]
pub(super) struct Inputs {
    settings: Settings,
    versions: BTreeMap<String, version::Choice>,
    capture: bool,
    files: BTreeMap<PathBuf, Option<(u64, SystemTime)>>,
    running: Option<String>,
    builds: Vec<Option<String>>,
}

impl Inputs {
    pub(super) fn read(s: &Settings, picks: &Picks) -> Option<Self> {
        let root = s.mods_root();
        let dump = s.dump();
        let game = s.game_dir().or_else(|| version::originals::beside(&root));
        let running = game.and_then(movehook::running_build);
        let mut files = BTreeMap::new();
        let mut trees = vec![root.canonicalize().ok()?];
        let mut paths = movehook::own_mains(&dump.roots, game);
        for dir in dump.roots.iter().chain(&dump.older) {
            for sub in ["GameData", "Old/GameData", "Msg/USen"] {
                trees.push(dir.join(sub));
            }
            paths.push(dir.parent()?.join("exefs/main"));
        }
        let builds = paths.iter().map(|p| Code::build_of(p)).collect();
        if picks.capture {
            trees.push(s.capture_dir());
        }
        for key in [
            "patches",
            "dlls",
            "tables",
            "hooks",
            "dlls-away",
            "patches-away",
            "pending",
        ] {
            paths.push(fateloom::record::path(&root, key).ok()?);
        }
        paths.extend(host::emulator_switches(s.kind(), &root));
        for p in [&s.exe, &s.sites, &s.other_code] {
            if !clean(p).is_empty() {
                paths.push(PathBuf::from(clean(p)));
            }
        }
        if let Some(dir) = game {
            paths.extend(find_game_sites(s.kind(), dir, running.as_deref()));
            for name in ["fefw.ini", "ObeliskChamber.ini", "exefs_mods.txt", "fefw_rt.dll"] {
                paths.push(dir.join(name));
            }
        }
        // Read directory entries, including full-resolution modification times.
        // A link, missing metadata or a read error disables reuse.
        while let Some(dir) = trees.pop() {
            if !dir.try_exists().ok()? {
                continue;
            }
            fateloom::record::plain(&dir).ok()?;
            for entry in fs::read_dir(&dir).ok()? {
                let entry = entry.ok()?;
                let meta = entry.metadata().ok()?;
                if fateloom::record::linked(&meta) {
                    return None;
                }
                if meta.is_dir() {
                    // NTFS may update a directory timestamp after its children
                    // are closed. Compare directory names and file metadata.
                    trees.push(entry.path());
                    files.insert(entry.path(), None);
                } else {
                    let meta = fateloom::record::plain(&entry.path()).ok()?;
                    files.insert(entry.path(), Some((meta.len(), meta.modified().ok()?)));
                }
            }
        }
        for path in paths {
            if path.try_exists().ok()? {
                let meta = fateloom::record::plain(&path).ok()?;
                files.insert(path, Some((meta.len(), meta.modified().ok()?)));
            }
        }
        Some(Self {
            settings: s.clone(),
            versions: picks.versions.clone(),
            capture: picks.capture,
            files,
            running,
            builds,
        })
    }
}

/// Forget unsaved answers for mods that are gone, and say so once. An answer
/// for a mod that is still there stays, whatever happened to its rivals.
pub fn drop_gone(s: &Settings, picks: &mut Picks) -> Option<String> {
    let root = s.mods_root();
    // A drive that isn't connected says nothing about the mods on it.
    fs::read_dir(&root).ok()?;
    let here: BTreeSet<_> = code::find_mods(&root).into_iter().map(|m| m.0).collect();
    let mut names = BTreeSet::new();
    let mut gone = |m: &String| {
        // A recorded edit is named after the mod's own folder, then the DLL.
        let dll = m.strip_suffix(" (DLL)").is_some_and(|f| {
            let own = |n: &String| f.strip_prefix(n.rsplit('/').next().unwrap()).is_some_and(|r| r.is_empty() || r.starts_with('/'));
            here.iter().any(own)
        });
        let gone = !here.contains(m) && !dll && ![fateloom::merge::GAME_VALUE, fateloom::merge::KEEP_ALL].contains(&m.as_str());
        if gone {
            names.insert(m.clone());
        }
        gone
    };
    picks.tables.retain(|p| !gone(&p.choice));
    picks.code.clashes.retain(|_, (_, m)| !gone(m));
    picks.code.spots.retain(|(m, _), _| !gone(m));
    (!names.is_empty()).then(|| {
        format!(
            "Dropped your unsaved answers about {}, no longer in the mods folder.",
            names.into_iter().collect::<Vec<_>>().join(", ")
        )
    })
}

impl ScanResult {
    pub fn answer(
        mut self,
        s: &Settings,
        picks: &mut Picks,
        answer: Answer,
        progress: &dyn Fn(&str),
        cancelled: &dyn Fn() -> bool,
    ) -> Option<Self> {
        if !self.valid_game || self.inputs.is_none() || self.inputs != Inputs::read(s, picks) || cancelled() {
            return None;
        }
        s.apply_host();
        match answer {
            Answer::Tables(delta) => {
                self.tables = self
                    .tables
                    .and_then(|t| t.answer(s, picks, &self.versions, &delta, cancelled))
                    .transpose()?;
            }
            Answer::Code => {
                let mut old = self.patches.ok()?;
                let game = old.game.take();
                self.patches = match patches::plan_with(s, picks, &self.versions, Some(progress), game) {
                    Ok(now) if old.declines(&now) => {
                        picks.code = old.asked.clone();
                        old.decline(now);
                        Ok(old)
                    }
                    now => now,
                };
                self.dll.name_hooks(&self.patches);
                filter_dll_summary(&mut self.patches, &self.dll);
            }
        }
        self.after = if self.tables.is_err() || !self.patches.as_ref().is_ok_and(|p| p.state.is_ok()) {
            own::after_refusal(&s.mods_root())
        } else {
            vec![]
        };
        (self.inputs == Inputs::read(s, picks)).then_some(self)
    }

    pub(super) fn check_mods(&self, s: &Settings, v: &version::Report, f: &Folders) -> Result<(), String> {
        let mods = mod_lines(&s.mods_root(), v, f);
        if self.inputs.as_ref().is_some_and(|i| i.settings != *s)
            || self.versions.game.version != v.game.version
            || self.versions.game.build_id != v.game.build_id
            || !self.mods.iter().map(|m| &m.name).eq(mods.iter().map(|m| &m.name))
            || !self
                .versions
                .mods
                .iter()
                .map(|(n, m)| (n, m.skipped, m.updating, m.keeping))
                .eq(v.mods.iter().map(|(n, m)| (n, m.skipped, m.updating, m.keeping)))
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub(super) fn check_code(&self, checked: &patches::Patches) -> Result<(), String> {
        let old = &self.patches.as_ref().map_err(|_| CHANGED)?.plan;
        let now = &checked.plan;
        // The writer gets the plan without the window's omission search.
        // Reopen the questions on a new refusal or partial patch set.
        if (checked.state.is_err() && now != old) || now.unresolved.iter().any(|e| !old.unresolved.contains(e)) {
            return Err(CHANGED.into());
        }
        for c in &now.clashes {
            if !old
                .clashes
                .iter()
                .any(|o| (o.at, o.end, &o.mods) == (c.at, c.end, &c.mods))
            {
                return Err(CHANGED.into());
            }
        }
        for fix in &now.fixes {
            for (at, spot) in &fix.spots {
                if !old
                    .fixes
                    .iter()
                    .any(|o| o.mod_name == fix.mod_name && o.spots.get(at).is_some_and(|s| s.hooks == spot.hooks))
                {
                    return Err(CHANGED.into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn check_tables(&self, now: &FolderReport) -> Result<(), String> {
        // Compare original keys and participants. Different numbers in the
        // same mod are fine. A new rival at an answered row is a new question.
        let old = self.tables.as_ref().map_err(|_| CHANGED)?;
        let keys = old
            .rows
            .iter()
            .flatten()
            .map(|r| {
                let p = &r.pick;
                ((&p.path, &p.sheet, &p.row, &p.what), &r.options)
            })
            .collect::<HashMap<_, _>>();
        for file in &now.files {
            if let folder::Outcome::Merged { conflicts } = &file.outcome {
                for c in conflicts {
                    if keys.get(&(&file.path, &c.sheet, &c.row, &c.what)) != Some(&&c.options) {
                        return Err(CHANGED.into());
                    }
                }
            }
        }
        Ok(())
    }
}
