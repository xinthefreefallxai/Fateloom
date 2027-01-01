//! A version check before either merge. A build ID belongs to a particular part of a mod.
//! Two patch files can be alternatives. A loose table, on the other hand, loads on both
//! games even when its columns belong to just one of them.

pub mod originals;
pub mod output;
mod overlap;

use crate::code::{self, Scan};
use crate::copies::{same_shape, sides};
use crate::folder::{self, Dump, SavedPick};
use crate::host::{self, Kind};
use crate::movehook::Code;
use crate::sheet::Sheets;
use crate::table::Table;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

// ObeliskChamber abade846 recomp/games/fefw/config.py:19-22 (BUILDS).
const BASE: &str = "db93b0125f4850601d61c3edde012f8eb2ecfe77";
pub(crate) const UPDATE: &str = "bde67cf40e0fe77113188f3aa9d01dd545c6b536";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    Base,
    Update,
    Both,
    Independent,
    Unknown,
}

use Version::*;

impl Version {
    pub fn label(self) -> &'static str {
        match self {
            Base => "131072",
            Update => "1.2.0",
            Both => "both",
            Independent => "version doesn't matter",
            Unknown => "can't tell",
        }
    }

    fn opposite(self, other: Version) -> bool {
        matches!((self, other), (Base, Update) | (Update, Base))
    }

    fn plus(self, other: Version) -> Version {
        match (self, other) {
            (Unknown | Independent, v) => v,
            (v, Unknown | Independent) => v,
            (a, b) if a == b => a,
            _ => Both,
        }
    }
}

/// Declarations can be shortened. A main file, unlike a declaration, always has a full ID.
fn build(id: &str) -> Version {
    let Some(id) = code::norm_build(id) else { return Unknown };
    for (known, v) in [(BASE, Base), (UPDATE, Update)] {
        if id[..16] == known[..16] && code::same_build(&id, known) {
            return v;
        }
    }
    Unknown
}

fn main_version(id: &str) -> Version {
    match id.get(..40) {
        Some(BASE) => Base,
        Some(UPDATE) => Update,
        _ => Unknown,
    }
}

// Observed in the two dumps. No names or values from inside a table are needed.
// (file, sheet count, zero-based sheet, column, old and new column count / row size / type)
const LAYOUTS: &[(&str, usize, usize, usize, (usize, u32, &str), (usize, u32, &str))] = &[
    ("GameData/AssetTable.bin", 5, 3, 2, (11, 80, "u8"), (12, 88, "string")),
    ("GameData/Costume.bin", 1, 0, 1, (4, 96, "data"), (5, 112, "data[]")),
    ("GameData/Skill.bin", 4, 2, 2, (15, 176, "string"), (16, 192, "data")),
];

fn layout(path: &str, sheets: &Sheets) -> Version {
    for &(name, count, index, col, old, new) in LAYOUTS {
        if name.eq_ignore_ascii_case(path) && sheets.sheets.len() == count {
            let s = &sheets.sheets[index];
            let shape = (s.cols.len(), s.row_size, s.cols.get(col).and_then(|c| c.type_name.as_deref()).unwrap_or(""));
            if shape == old {
                return Base;
            }
            if shape == new {
                return Update;
            }
        }
    }
    Unknown
}

fn sheets(p: &Path) -> Option<Sheets> {
    Sheets::read(&Table::read(&fs::read(p).ok()?).ok()?).ok()
}

fn tables(dump: &Dump) -> Version {
    LAYOUTS.iter().filter_map(|&(name, ..)| Some(layout(name, &sheets(&dump.find(name)?)?))).fold(Unknown, Version::plus)
}

#[derive(Debug)]
pub struct Game {
    pub tables: Version,
    pub build_id: Option<String>,
    pub code: Version,
    pub version: Version,
    pub supported: Option<bool>,
    /// Both originals are available, in either order.
    pub compare: bool,
    /// Updating is only possible when playing 1.2.0.
    pub both_dumps: bool,
    pub blocked: Option<String>,
}

impl Game {
    /// Pass the running build when known. A patch dump need not contain unchanged files.
    pub fn read(dump: Option<&Dump>, main: Option<&str>) -> Game {
        let mut blocked = None;
        let mut data = Unknown;
        let mut companion = Unknown;
        let mut id = None;
        if let Some(d) = dump {
            for root in d.roots.iter().chain(&d.older) {
                if !root.is_dir() {
                    blocked = Some(format!("Can't find the game files in {}. Choose the right folder.", root.display()));
                } else if !root.join("GameData").is_dir() {
                    blocked = Some(format!("No game tables found in {}. Choose the romfs folder containing GameData.", root.display()));
                }
            }
            // An empty or mis-selected overlay must never inherit the base
            // version and silently discard an existing merge.
            data = if d.roots.len() > 1 {
                let patch = &d.roots[0];
                if tables(&Dump::one(patch)) == Unknown { Unknown } else { tables(d) }
            } else {
                tables(d)
            };
            id = d.roots.first().and_then(|p| Code::build_of(&p.parent()?.join("exefs/main")));
            let old = d.older.as_ref().or_else(|| d.roots.get(1));
            if let Some(old) = old {
                let before = tables(&Dump::one(old));
                let before_code = old.parent().and_then(|p| Code::build_of(&p.join("exefs/main")));
                let other = before_code.as_deref().map(main_version);
                if before != Both && !before.opposite(other.unwrap_or(Unknown)) {
                    companion = other.unwrap_or(before);
                }
            }
        }
        let mut code = id.as_deref().map(main_version).unwrap_or(Unknown);
        if let Some(b) = main {
            let named = build(b);
            if code.opposite(named) {
                blocked = Some(format!(
                    "The game folder has code for {} but the selected game uses {}. Choose matching files.",
                    code.label(),
                    named.label()
                ));
            }
            code = named;
            id = Some(b.to_owned());
        }
        if data == Both {
            blocked = Some("Your game folder mixes tables from 131072 and 1.2.0. Dump the game again or choose another folder.".into());
        } else if data.opposite(code) {
            blocked = Some(format!(
                "Your game tables are for {} and your game code is for {}. Choose files from the same version.",
                data.label(),
                code.label()
            ));
        }
        let version = if id.is_some() { code } else { data };
        let supported = host::supports(host::kind(), version);
        if supported == Some(false) {
            let program = if host::kind() == Kind::EmblemWeave { "EmblemWeave" } else { "fefw-recomp" };
            blocked = Some(format!(
                "{program} can't build game version {}. Choose game files for 131072 or a program that supports your version.",
                version.label()
            ));
        }
        let compare = version.opposite(companion) && blocked.is_none();
        Game { tables: data, build_id: id, code, version, supported, compare, both_dumps: compare && version == Update, blocked }
    }

    pub fn check(&self) -> Result<(), String> {
        self.blocked.clone().map_or(Ok(()), Err)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    Certain,
    Likely,
    Unsure,
}

#[derive(Debug)]
pub struct Mod {
    pub name: String,
    pub version: Version,
    pub confidence: Confidence,
    pub evidence: Vec<String>,
    pub skipped: bool,
    pub can_update: bool,
    pub updating: bool,
    pub can_keep: bool,
    pub keeping: bool,
    pub warning: Option<String>,
    unchecked: bool,
    missing: Option<String>,
}

#[derive(Debug)]
pub struct Report {
    pub game: Game,
    pub mods: BTreeMap<String, Mod>,
    /// Use this scan for the code report, hook checks, planning and writing.
    pub code: Scan,
    pub notes: Vec<String>,
    /// Index of the optional second-dump reminder, never a validation error.
    pub comparison_hint: Option<usize>,
    /// An active saved update needs its originals before either merge.
    pub unchecked_updates: Vec<String>,
}

impl Report {
    /// Check before changing a folder, starting a capture or presenting a plan.
    pub fn check(&self) -> Result<(), String> {
        self.game.check()?;
        if self.unchecked_updates.is_empty() {
            Ok(())
        } else {
            Err(unchecked(&self.unchecked_updates.join(", ")))
        }
    }

    pub fn skipped(&self, name: &str) -> bool {
        self.mods.get(name).is_some_and(|m| m.skipped)
    }

    pub fn skip_capture(&self, name: &str) -> bool {
        let name = name.replace('\\', "/");
        self.mods.values().any(|m| {
            m.skipped && (m.name.eq_ignore_ascii_case(&name) || m.name.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case(&name)))
        })
    }

    pub fn warnings(&self) -> impl Iterator<Item = &str> {
        self.notes.iter().map(String::as_str).chain(self.mods.values().filter_map(|m| m.warning.as_deref()))
    }
}

fn unchecked(name: &str) -> String {
    format!("Can't check the saved update for {name}. Give both versions' game files with --romfs and --patch or --older, or clear the choice with --auto-version.")
}

#[derive(Default)]
struct Data {
    other_assets: bool,
    layouts: Vec<Version>,
    rows: Vec<Version>,
    patches: Vec<Version>,
    different: bool,
    candidate: bool,
    missing: Option<String>,
    unchecked: bool,
    uncertain: Vec<String>,
}

impl Data {
    fn check(&mut self, dir: &Path, dump: Option<&Dump>, game: &Game, evidence: &mut Vec<String>) {
        let root = dir.join("romfs");
        let mut files = Vec::new();
        code::files_below(&root, &mut files);
        let mut tables = BTreeMap::new();
        for file in files {
            let Ok(rel) = file.strip_prefix(&root) else { continue };
            let path = rel.to_string_lossy().replace('\\', "/");
            if crate::assets::kind(&path).is_none() {
                tables.insert(path.to_ascii_lowercase(), (path, file, false));
            } else if game.compare && !self.other_assets && crate::assets::mergeable(&path) {
                let compare = || {
                    let d = dump?;
                    let old = fs::read(d.older_copy(&path)?).ok()?;
                    let new = fs::read(d.find(&path)?).ok()?;
                    if old == new { return None; }
                    crate::assets::sides(&path, &old, &new, &fs::read(file).ok()?).ok()
                };
                if compare().is_some_and(|(a, b)| a > b) {
                    self.other_assets = true;
                    evidence.push(format!("{path} looks like the other version's file"));
                }
            }
        }
        if host::reads_romfs_ext() {
            let ext = dir.join("romfs_ext");
            let mut files = Vec::new();
            code::files_below(&ext, &mut files);
            for file in files {
                let Ok(rel) = file.strip_prefix(&ext) else { continue };
                let path = rel.to_string_lossy().replace('\\', "/");
                if path.to_ascii_lowercase().ends_with(".ips") && crate::assets::kind(&path[..path.len()-4]).is_none() {
                    let name = &path[..path.len() - 4];
                    // A patch beside its own table is applied to that table.
                    tables.entry(name.to_ascii_lowercase()).or_insert_with(|| (name.to_owned(), file, true));
                }
            }
        }
        let (mut old_rows, mut new_rows, mut old_fields, mut new_fields) = (0, 0, 0, 0);
        for (_, (path, file, patch)) in tables {
            let current = dump.and_then(|d| d.find(&path));
            let other = dump.filter(|_| game.compare).and_then(|d| d.older_copy(&path));
            if game.compare && !patch && current.is_none() && other.is_none() {
                // An extra table supplied by the mod has no game rows to update.
                continue;
            }
            let known = !patch && LAYOUTS.iter().any(|&(f, ..)| path.eq_ignore_ascii_case(f));
            if !known && other.is_none() {
                if game.compare && !patch && current.as_deref().and_then(sheets).zip(sheets(&file))
                    .is_some_and(|(a, b)| same_shape(&a, &b)) {
                    // It fits the selected version. The other folder may be
                    // incomplete, so this cannot establish a version.
                    continue;
                }
                // A patch dump omits unchanged files. An absent original tells us nothing.
                if !game.compare || current.is_none() || dump.is_none_or(|d| d.older.is_some()) {
                    self.unchecked = true;
                    self.missing = Some(path);
                }
                continue;
            }
            let (old, new) = if game.version == Base { (current, other) } else { (other, current) };
            if patch {
                let read = |p: &std::path::PathBuf| fs::read(p).ok();
                let Some((a, b)) = old.as_ref().and_then(read).zip(new.as_ref().and_then(read)) else {
                    self.missing = Some(path);
                    self.unchecked = true;
                    continue;
                };
                if a == b {
                    continue;
                }
                self.different = true;
                let Ok(ips) = fs::read(file) else { self.missing = Some(path); continue };
                let version = match (crate::copies::score(&ips, &a), crate::copies::score(&ips, &b)) {
                    (Some(x), Some(y)) if x == y => {
                        self.candidate = true;
                        self.uncertain.push(format!("the patch of {path} fits both versions and may change a different row"));
                        Unknown
                    }
                    (Some(x), Some(y)) if x < y => Base,
                    (Some(_), None) => Base,
                    (_, Some(_)) => Update,
                    _ => Unknown, // Possibly an add-on for a mod's own copy.
                };
                if version != Unknown {
                    self.candidate |= version == Base;
                    evidence.push(format!("the patch of {path} fits {} better", version.label()));
                    self.patches.push(version);
                } else {
                    evidence.push(format!("the patch of {path} does not identify a version"));
                }
                continue;
            }
            let Some(m) = sheets(&file) else {
                self.missing = Some(path);
                continue;
            };
            let v = layout(&path, &m);
            if v != Unknown {
                evidence.push(format!("{path} has the columns from {}", v.label()));
                self.layouts.push(v);
                if v == Base && game.both_dumps && old.as_deref().and_then(sheets).is_none() {
                    self.missing = Some(path);
                }
                continue;
            }
            let Some((a, b)) = old.as_deref().and_then(sheets).zip(new.as_deref().and_then(sheets)) else {
                self.missing = Some(path);
                self.unchecked = true;
                continue;
            };
            match (same_shape(&m, &a), same_shape(&m, &b)) {
                (true, true) => {
                    if a == b {
                        continue;
                    }
                    self.different = true;
                    let (o, n) = sides(&a, &b, &m, true);
                    if o + n > 0 {
                        evidence.push(format!("{path} agrees with 131072 in {o} changed rows and 1.2.0 in {n}"));
                        let (of, nf) = crate::copies::matching_fields(&a, &b, &m);
                        let rows = row_version(o, n, of, nf);
                        self.rows.push(rows);
                        old_rows += o;
                        new_rows += n;
                        old_fields += of;
                        new_fields += nf;
                        self.candidate |= o > n && of > nf;
                        if rows == Unknown && ((o > n && game.version == Update) || (n > o && game.version == Base)) {
                            let likely = if o > n { Base } else { Update };
                            self.uncertain.push(format!("{path} has more rows matching {} but too little evidence to tell", likely.label()));
                        }
                    } else {
                        let (older, newer, clue) = crate::copies::clues(&a, &b, &m);
                        if older != newer {
                            let likely = if older > newer { Base } else { Update };
                            self.candidate |= likely == Base;
                            let hint = format!("{path}'s {clue} suggest {}", likely.label());
                            evidence.push(hint.clone());
                            if likely.opposite(game.version) {
                                self.uncertain.push(format!("{hint} and may undo game changes"));
                            }
                        }
                    }
                }
                (false, false) => self.missing = Some(path),
                (old, _) => {
                    let v = if old { Base } else { Update };
                    self.layouts.push(v);
                    evidence.push(format!("{path} has the columns from {}", v.label()));
                }
            }
        }
        // Several small tables can still give enough evidence together.
        if self.rows.iter().all(|v| *v == Unknown) {
            self.rows.push(row_version(old_rows, new_rows, old_fields, new_fields));
        }
    }
}

// Judge each table separately. A large matching file cannot cancel
// out the evidence from a smaller, incompatible one.
fn row_version(old: usize, new: usize, old_fields: usize, new_fields: usize) -> Version {
    if old.min(new) > 0 && old.max(new) < 32 {
        return Unknown;
    }
    if old >= 3 && old >= 4 * new && old_fields > new_fields {
        Base
    } else if new >= 3 && new >= 4 * old && new_fields > old_fields {
        Update
    } else {
        Unknown
    }
}

fn declared(id: &str, what: &str, evidence: &mut Vec<String>) -> Version {
    let v = build(id);
    evidence.push(format!("{what} for {} ({})", v.label(), id.get(..16).unwrap_or(id)));
    v
}

fn verdict(name: &str, dir: &Path, scan: &Scan, game: &Game, dump: Option<&Dump>, choice: Choice) -> Mod {
    let mut evidence = Vec::new();
    let patches =
        scan.patches.iter().filter(|p| p.mod_name == name).map(|p| declared(&p.build, "patch", &mut evidence)).fold(Unknown, Version::plus);
    let hooks =
        scan.hook_builds.iter().filter(|(m, _)| m == name).map(|(_, b)| declared(b, "hook list", &mut evidence)).fold(Unknown, Version::plus);
    let whole = scan
        .whole
        .iter()
        .filter(|(m, p)| m == name && p.file_name().is_some_and(|f| f.eq_ignore_ascii_case("main")))
        .filter_map(|(_, p)| Code::build_of(p))
        .map(|id| {
            let v = main_version(&id);
            evidence.push(format!("whole code file for {} ({})", v.label(), &id[..16]));
            v
        })
        .fold(Unknown, Version::plus);
    let dll = scan.dlls.iter().any(|(m, _)| m == name);
    let code = patches.plus(hooks).plus(whole);
    let has_code = dll
        || !evidence.is_empty()
        || scan.whole.iter().any(|(m, _)| m == name)
        || (folder::part_on(dir, "exefs") && scan.problems.iter().any(|s| s.strip_prefix(name).is_some_and(|p| p.starts_with('/'))));
    let data_on = folder::part_on(dir, "romfs") && folder::has_data(dir);
    let mut data = Data::default();
    if data_on {
        data.check(dir, dump, game, &mut evidence);
    }
    let columns = data.layouts.iter().copied().fold(Unknown, Version::plus);
    let direct = code.plus(columns);
    let rows = data.rows.iter().chain(&data.patches).copied().fold(Unknown, Version::plus);
    // The selected files are the right ones to compare with once the version is known. The columns
    // or compared rows say it for the tables. Code for 1.2.0 doesn't: it can stand beside older tables.
    let settled = game.version != Unknown && (columns == game.version || columns == Unknown && rows == game.version)
        || game.version == Base && direct == Base;
    if data.unchecked && !settled {
        evidence.push("some tables could not be compared with the other game version".into());
    }
    let other_code = [patches, hooks, whole].into_iter().find(|v| v.opposite(game.version));
    let certain = other_code.or_else(|| data.layouts.iter().copied().find(|v| v.opposite(game.version)));
    let patch_guess = data.patches.iter().copied().find(|v| v.opposite(game.version));
    let guess = patch_guess.or_else(|| data.rows.iter().copied().find(|v| v.opposite(game.version)));
    let (version, confidence) = if let Some(v) = guess.filter(|_| certain.is_none()) {
        (v, Confidence::Likely)
    } else if direct != Unknown {
        (direct, Confidence::Certain)
    } else if rows != Unknown {
        (rows, Confidence::Likely)
    } else if !has_code && data_on && data.missing.is_none() && !data.different && !data.other_assets {
        evidence.push("no version-specific changes found".into());
        (Independent, Confidence::Likely)
    } else {
        if dll && hooks == Unknown {
            evidence.push("the DLL has no hook list for a known version".into())
        }
        if evidence.is_empty() {
            evidence.push("no matching build ID, columns or changed rows".into())
        }
        (Unknown, Confidence::Unsure)
    };
    // Alternatives of one kind are fine. A 131072 hook beside a 1.2.0 patch is not a
    // complete pair of versions, nor does a matching patch make an old table usable.
    let can_update = game.both_dumps && other_code.is_none() && data.missing.is_none()
        && (data.layouts.contains(&Base) || data.candidate);
    let can_keep = certain.is_none() && patch_guess.is_none() && (guess.is_some() || data.other_assets);
    let updating = choice == Choice::Update && can_update;
    let keeping = choice == Choice::Keep && can_keep;
    let other = certain.or(guess).filter(|_| !updating && !keeping);
    let warning = other.map(|v| {
        let mut w = format!("{name} {} for {}. Your game is {}. Fateloom left this mod out of the merge. Get the version for yours from the mod's page, or switch it off.",
            if confidence == Confidence::Likely { "looks like it was made" } else { "has files" }, v.label(), game.version.label());
        // The original folder stays on. Overlay rules: ObeliskChamber runtime/src/services/fs.cpp:615-644,
        // fefw-recomp fs.cpp:493-515, EmblemWeave fs.cpp:528-566, Eden vfs_layered.cpp:31-37.
        if data_on {
            w.push_str(" While it is on, its own files can still win in the game's load order.");
        }
        // ObeliskChamber fefw_build.py:1235-1248, fefw-recomp fefw_build.py:512-539 and
        // Eden patch_manager.cpp:429-452 select patches by build. EmblemWeave patches.rs:836-846
        // skips another build only if a valid sibling is present.
        let on = |fits: fn(Version, Version) -> bool| {
            scan.patches.iter().any(|p| {
                p.mod_name == name
                    && fits(build(&p.build), game.version)
                    && crate::codefix::switched_on(&p.path) == p.path
            })
        };
        if host::kind() == Kind::EmblemWeave && on(Version::opposite) && !on(|a, b| a == b) {
            w.push_str(" Its patch can still stop EmblemWeave from building the game.");
        }
        let mut active = false;
        for p in scan.patches.iter().filter(|p| p.mod_name == name) {
            if crate::codefix::switched_on(&p.path) != p.path {
                w.push_str(&format!(" {} is still switched off. Take Fateloom's code copies away to restore it.", p.path.display()));
            } else if build(&p.build) == game.version {
                active = true;
            }
        }
        if host::loads_code_mods() {
            if active || [hooks, whole].iter().any(|v| *v == Both || *v == game.version) {
                w.push_str(" Set up can still build its matching code into the game.");
            }
        } else {
            // Eden patch_manager.cpp:331-357 layers whole files independently
            // of the build. CollectPatches:372-405,441 checks patch IDs.
            let files: Vec<_> = scan.whole.iter().filter(|(m, _)| m == name)
                .filter_map(|(_, p)| p.file_name()?.to_str()).collect();
            if !files.is_empty() {
                w.push_str(&format!(" The emulator can still load its whole code files ({}).", files.join(", ")));
            }
            if active {
                w.push_str(" The emulator can still apply its matching code patch.");
            }
        }
        if dll { w.push_str(" The game can still load its DLL.") }
        w
    });
    let warning = warning.or_else(|| {
        if keeping {
            Some(format!("You marked {name} as made for {}. Fateloom used its files without updating them.", game.version.label()))
        } else if !updating && !data.uncertain.is_empty() {
            Some(format!("Check {name} before playing. {}. Fateloom kept it in the merge for {}.", data.uncertain.join(". "), game.version.label()))
        } else {
            None
        }
    });
    Mod { name: name.to_string(), version, confidence, evidence, skipped: other.is_some(), can_update, updating, can_keep, keeping, warning, unchecked: data.unchecked && !settled, missing: data.missing }
}

/// A patch or hook list can now change whether the mod's tables take part.
pub(crate) fn record_code(out: &mut Vec<String>, name: &str, ex: &Path, files: &[String]) {
    for f in files {
        let p = ex.join(f);
        let on = crate::codefix::switched_on(&p);
        if on != p && on.exists() {
            continue;
        }
        let rel = on.strip_prefix(ex).unwrap_or(&on).to_string_lossy().replace('\\', "/");
        let low = rel.to_ascii_lowercase();
        if low == "main" || [".sites", ".pchtxt", ".ips", ".ips32"].iter().any(|ext| low.ends_with(ext)) {
            let id = if low == "main" { crate::movehook::Code::build_of(&p) } else { fs::read(&p).ok().map(|b| folder::dll_fingerprint(&b)) };
            out.push(format!("mod-version\t{name}\t{rel}\t{}", id.unwrap_or_default()));
        }
    }
}

/// Per-mod overrides. Keep only overrides a weak row verdict for this game.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    #[default]
    Automatic,
    Update,
    Keep,
}

pub(crate) fn keep_pick(name: &str, version: Version) -> SavedPick {
    SavedPick { path: String::new(), sheet: String::new(), row: name.into(), what: "for my version".into(), choice: version.label().into() }
}

pub(crate) fn is_keep(p: &SavedPick) -> bool {
    p.path.is_empty() && p.sheet.is_empty() && p.what == "for my version"
}

/// A reserved pick for a mod, with no file path (a real table always has a path).
pub(crate) fn update_pick(name: &str) -> SavedPick {
    SavedPick { path: String::new(), sheet: String::new(), row: name.into(), what: "update tables".into(), choice: "1.2.0".into() }
}

pub(crate) fn is_update(p: &SavedPick) -> bool {
    p.path.is_empty() && p.sheet.is_empty() && p.what == "update tables" && p.choice == "1.2.0"
}

/// One read-only check for both merges. Call Report::check before adopting or writing
/// anything. Changes from the player override saved picks, including a choice to turn one off.
pub fn inspect(root: &Path, dump: Option<&Dump>, main: Option<&str>, out: &str, choices: &BTreeMap<String, bool>) -> Result<Report, String> {
    let choices = choices.iter().map(|(n, yes)| (n.clone(), if *yes { Choice::Update } else { Choice::Automatic })).collect();
    inspect_choices(root, dump, main, out, &choices)
}

pub fn inspect_choices(root: &Path, dump: Option<&Dump>, main: Option<&str>, out: &str, choices: &BTreeMap<String, Choice>) -> Result<Report, String> {
    let places = crate::movehook::own_mains(dump.map_or(&[], |d| d.roots.as_slice()), None);
    inspect_with_code(root, dump, main, out, choices, &places)
}

/// Use the same game code candidates as the planner, including --game-code.
pub fn inspect_with_code(root: &Path, dump: Option<&Dump>, main: Option<&str>, out: &str, choices: &BTreeMap<String, Choice>, places: &[std::path::PathBuf]) -> Result<Report, String> {
    inspect_cancellable(root, dump, main, out, choices, places, &|| false)
}

/// Window previews can stop between batches of mods. Writers never cancel.
pub fn inspect_cancellable(root: &Path, dump: Option<&Dump>, main: Option<&str>, out: &str, choices: &BTreeMap<String, Choice>,
    places: &[std::path::PathBuf], cancelled: &dyn Fn() -> bool) -> Result<Report, String> {
    if !root.is_dir() {
        return Err(format!("Can't find the mods folder at {}.", root.display()));
    }
    let game = Game::read(dump, main);
    let saved = crate::own::picks(root, &folder::previous_output(root, out));
    let mut code = code::scan(root);
    let mut mods = BTreeMap::new();
    let mut notes = Vec::new();
    if let Some(dump) = dump {
        for dir in dump.roots.iter().chain(&dump.older) {
            if dir.join("Old/GameData").is_dir() {
                notes.extend(originals::check_romfs(dir)?);
            }
        }
        if let Some(run) = originals::beside(root) {
            if let Err(why) = originals::check_runtime(dump, run) {
                notes.push(why);
            }
        }
    }
    let mut candidates = Vec::new();
    for (name, dir) in code::find_mods(root) {
        if name == out || dir.join(folder::MARKER).is_file() || host::is_off(&dir) {
            continue;
        }
        let choice = choices.get(&name).copied().unwrap_or_else(|| {
            if saved.iter().any(|p| is_update(p) && p.row == name) {
                Choice::Update
            } else if saved.iter().any(|p| is_keep(p) && p.row == name && p.choice == game.version.label()) {
                Choice::Keep
            } else {
                Choice::Automatic
            }
        });
        candidates.push((name, dir, choice));
    }
    // One verdict reads only its own copies and the original dump. Collect
    // the results in load order before filtering any code or reporting notes.
    let width = std::thread::available_parallelism().map_or(1, |n| n.get()).min(4);
    for batch in candidates.chunks(width) {
        if cancelled() { return Err("Read cancelled.".into()); }
        let check = |(name, dir, choice): &(String, std::path::PathBuf, Choice)| verdict(name, dir, &code, &game, dump, *choice);
        let results = if batch.len() == 1 {
            vec![check(&batch[0])]
        } else {
            std::thread::scope(|scope| {
                let runs = batch.iter().map(|item| scope.spawn(|| check(item))).collect::<Vec<_>>();
                runs.into_iter().map(|r| r.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
            })
        };
        for ((name, dir, _), m) in batch.iter().zip(results) {
            if m.updating && !choices.contains_key(name) {
                notes.push(format!("Using your saved choice to update {name}'s tables. Use --no-update-mod to stop."));
            }
            if m.skipped {
                code.excluded.push(dir.clone())
            }
            mods.insert(name.clone(), m);
        }
    }
    let missing: Vec<_> = mods.values().filter(|m| !m.skipped && m.unchecked).map(|m| m.name.as_str()).collect();
    let mut comparison_hint = None;
    if !missing.is_empty() && game.version != Unknown {
        comparison_hint = (!game.compare).then_some(notes.len());
        let given = dump.is_some_and(|d| d.older.is_some() || d.roots.len() > 1);
        let help = if given && !game.compare {
            "The second game folder you gave isn't recognized as the other version. Choose its complete romfs.".to_owned()
        } else if game.compare {
            "Your two game folders don't both have a readable copy of some of them.".to_owned()
        } else {
            format!("To check, also give the {} game files.", if game.version == Base { Update } else { Base }.label())
        };
        notes.push(format!("Can't tell if the tables in {} are for 131072 or 1.2.0. {help}", missing.join(", ")));
    }
    for (name, &choice) in choices {
        if choice == Choice::Keep && !mods.get(name).is_some_and(|m| m.can_keep) {
            return Err(format!("Can't keep {name} this way. This choice is only for a version inferred from rows, texts or layouts."));
        }
        if choice == Choice::Update && !mods.get(name).is_some_and(|m| m.can_update) {
            if let Some(path) = mods.get(name).and_then(|m| m.missing.as_ref()) {
                return Err(format!("Can't update {name}. Check {path} and give both 131072 and 1.2.0 game files."));
            }
            return Err(format!(
                "Can't update {name}. Choose a mod with older tables and give both 131072 and 1.2.0 game files. Code can't be updated."
            ));
        }
    }
    // Check against live code BEFORE filtering the scan used by the writer.
    // Matching .fateloom-off files count too: removing a fix could restore them.
    if !code.excluded.is_empty() {
        let matching = |b: &str| build(b) == game.version;
        let mut live = Scan { patch_order: code.patch_order.clone(), no_hooks: code.no_hooks.clone(), ..Default::default() };
        live.patches.extend(code.patches.iter().filter(|p| matching(&p.build)).cloned());
        live.sites.extend(code.sites.iter().filter(|s| matching(&s.build)).cloned());
        // Declarations for the same known version may use different prefix lengths.
        for p in &mut live.patches { p.build = game.version.label().into(); }
        for s in &mut live.sites { s.build = game.version.label().into(); }
        let report = code::report(&live, Some(game.version.label()), &Default::default(), &[]);
        let mut clashes = Vec::new();
        let mut clash = |a: &str, b: &str, at: u64| {
            let (Some(a), Some(b)) = (mods.get(a), mods.get(b)) else { return };
            if !a.skipped && !b.skipped { return; }
            let (left, other) = if a.skipped { (&a.name, &b.name) } else { (&b.name, &a.name) };
            let effect = match host::kind() {
                Kind::ObeliskChamber => "Set up can leave out patches.",
                Kind::FefwRecomp | Kind::EmblemWeave => "The game build may stop.",
                _ => "The emulator may overwrite one change.",
            };
            clashes.push(format!("{left} was left out but its code overlaps {other} at 0x{at:x}. {effect} Switch off {left} before updating code copies."));
        };
        let original = std::cell::OnceCell::new();
        for x in report.byte_clashes {
            if ![&x.first.0, &x.later.0].iter().any(|m| mods.get(*m).is_some_and(|m| m.skipped)) {
                continue;
            }
            let game_code = || original.get_or_init(|| {
                crate::codefix::Original::find(places, game.build_id.as_deref(), &code, root)
            }).as_ref();
            if !overlap::harmless(&live, &x, host::kind(), game_code) {
                clash(&x.first.0, &x.later.0, x.at);
            }
        }
        for x in report.patches_over_sites { clash(&x.patch.0, &x.site.0, x.addr); }
        code.keep_copies.extend(clashes);
        for x in report.shared_sites {
            if let Some((m, _, _)) = x.by.iter().find(|(m, _, _)| mods.get(m).is_some_and(|m| m.skipped)) {
                for (n, _, _) in &x.by {
                    if n != m {
                        notes.push(format!("{m} was left out but can still hook the same place as {n} at 0x{:x}.", x.addr));
                    }
                }
            }
        }
    }
    let mut unchecked_updates = Vec::new();
    for p in saved.iter().filter(|p| is_update(p) && !choices.contains_key(&p.row)) {
        if mods.get(&p.row).is_some_and(|m| !game.both_dumps || m.missing.is_some()) {
            unchecked_updates.push(p.row.clone());
            code.keep_copies.push(unchecked(&p.row));
        }
    }
    notes.extend(code.keep_copies.iter().cloned());
    let keep = |name: &str| mods.get(name).is_some_and(|m| !m.skipped);
    let relevant = |id: &str| !build(id).opposite(game.version);
    code.mods.retain(|m| keep(m));
    code.patch_order.retain(|m| keep(m));
    if host::kind() == Kind::EmblemWeave {
        // patches.rs:836-846. Correcting the matching file must also
        // switch off its siblings. Without any match, retain paths for
        // explicit omission only. Never merge a skipped mod's bytes.
        let matches: std::collections::BTreeSet<_> = code.patches.iter()
            .filter(|p| game.build_id.as_deref().is_some_and(|id| code::patch_matches(&p.build, id)))
            .map(|p| p.mod_name.clone()).collect();
        code.patches.retain(|p| keep(&p.mod_name) || game.build_id.is_some() && !matches.contains(&p.mod_name));
        // These paths can be switched off but don't contribute writes or
        // overlaps to the selected game's report.
        for p in &mut code.patches {
            if game.build_id.as_deref().is_some_and(|id| !code::patch_matches(&p.build, id)) {
                p.ranges.clear();
            }
        }
        code.excluded.retain(|dir| !code.patches.iter().any(|p| !keep(&p.mod_name) && p.path.starts_with(dir)));
    } else {
        code.patches.retain(|p| keep(&p.mod_name) && relevant(&p.build));
    }
    code.sites.retain(|s| keep(&s.mod_name) && relevant(&s.build));
    code.hook_builds.retain(|(m, b)| keep(m) && relevant(b));
    code.described.retain(|d| keep(&d.mod_name) && d.build.as_deref().is_none_or(relevant));
    code.whole.retain(|(m, _)| keep(m));
    code.dlls.retain(|(m, _)| keep(m));
    code.about.retain(|(m, _)| keep(m));
    code.tables_live.retain(|m| keep(m));
    code.no_hooks.retain(|m| keep(m));
    Ok(Report { game, mods, code, notes, comparison_hint, unchecked_updates })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sheet::tests::row_table;
    use std::path::PathBuf;

    pub fn main_file(update: bool) -> Vec<u8> {
        let mut bytes = vec![0; 0x100];
        bytes[..4].copy_from_slice(b"NSO0");
        let id = if update { UPDATE } else { BASE };
        for i in (0..id.len()).step_by(2) {
            bytes[0x40 + i / 2] = u8::from_str_radix(&id[i..i + 2], 16).unwrap();
        }
        bytes
    }

    pub const TABLE: &str = "GameData/Costume.bin";

    /// An empty table with the columns of one of the two versions.
    pub fn table(update: bool) -> Vec<u8> {
        let (cols, kind, size) = if update { (5, "data[]", 112) } else { (4, "data", 96) };
        let mut s = Sheets::read(&row_table(&[])).unwrap();
        let t = &mut s.sheets[0];
        t.row_size = size;
        t.cols = (0..cols).map(|i| crate::sheet::Col {
            name: Some(format!("c{i}")), type_name: Some(if i == 1 { kind } else { "u8" }.into()),
            size: 1, off: 32 + i as u32, flags: 0,
        }).collect();
        s.write().unwrap().write()
    }

    pub(super) fn scratch(case: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fateloom_versions_{case}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    pub(super) fn put(p: PathBuf, bytes: &[u8]) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }

    #[test]
    fn distinguish_mixed_game_tables_from_an_older_backup() {
        let root = scratch("mixed");
        let dump = Dump::one(&root);
        let shape = |count, cols: usize, index: usize, kind: &str, size| {
            let mut s = Sheets::read(&row_table(&[])).unwrap();
            let t = &mut s.sheets[0];
            t.row_size = size;
            t.cols = (0..cols).map(|i| crate::sheet::Col {
                name: Some(format!("c{i}")), type_name: Some(if i == index { kind } else { "u8" }.into()),
                size: 1, off: 32 + i as u32, flags: 0,
            }).collect();
            s.sheets = vec![t.clone(); count];
            s.write().unwrap().write()
        };
        let costume = "GameData/Costume.bin";
        put(root.join(costume), &shape(1, 5, 1, "data[]", 112));
        put(root.join("Old").join(costume), &shape(1, 4, 1, "data", 96));
        assert_eq!(tables(&dump), Update);
        assert!(originals::check_romfs(&root).unwrap().is_empty());
        put(root.join("ObeliskChamber.ini"), b"[fs]\nromfs=Old\n");
        let why = originals::check_runtime(&dump, &root).unwrap_err();
        assert!(why.contains("131072") && why.contains("1.2.0") && !why.contains(".bin"));
        put(root.join("GameData/Skill.bin"), &shape(4, 15, 2, "string", 176));
        let error = Game::read(Some(&dump), None).check().unwrap_err();
        assert!(error.contains("mixes tables") && !error.contains("code"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_missing_or_empty_patch_must_not_fall_back_to_the_base() {
        let root = scratch("patch");
        let base = root.join("base/romfs");
        put(base.join("GameData/F.bin"), b"test");
        put(root.join("base/exefs/main"), &main_file(false));
        let patch = root.join("patch");
        fs::create_dir_all(patch.join("romfs")).unwrap();
        let check = |dir: &Path| Game::read(Some(&Dump::new(&base, Some(dir))), None);
        for dir in [&patch, &patch.join("romfs")] {
            assert!(check(dir).check().unwrap_err().contains("GameData"));
        }
        put(patch.join("romfs/GameData/T.bin"), b"test");
        assert_eq!(check(&patch.join("romfs")).version, Unknown);
        put(patch.join("exefs/main"), &main_file(true));
        assert!(check(&patch.join("romfs")).both_dumps);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn require_game_data_in_every_selected_folder_and_both_dumps_for_saved_updates() {
        let dir = scratch("roots");
        let mods = dir.join("mods");
        let out = mods.join("00-Merged");
        put(out.join(folder::MARKER), b"tables");
        folder::write_picks(&out, &[update_pick("A")]).unwrap();
        put(mods.join("A/romfs/GameData/T.bin"), &row_table(&[(1, "A", 1)]).write());
        let game = dir.join("new/romfs");
        put(game.join("GameData/T.bin"), &row_table(&[(1, "A", 2)]).write());
        put(dir.join("new/exefs/main"), &main_file(true));
        let check = |d: &Dump, choices| inspect_choices(&mods, Some(d), None, "00-Merged", &choices).unwrap().check();
        let d = Dump::one(&game);
        for bad in [Dump::one(&dir), Dump { older: Some(dir.clone()), ..d.clone() }, Dump::new(&dir, Some(&game))] {
            assert!(check(&bad, BTreeMap::new()).unwrap_err().contains("GameData"));
        }
        for bad in [d.clone(), Dump { older: Some(game.clone()), ..d.clone() }] {
            let why = check(&bad, BTreeMap::new()).unwrap_err();
            assert!(why.contains("for A") && why.contains("--auto-version"));
            check(&bad, BTreeMap::from([("A".into(), Choice::Automatic)])).unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn support_is_explicit_and_an_unknown_build_is_not_wrong() {
        for k in [Kind::FefwRecomp, Kind::EmblemWeave] {
            assert_eq!(host::supports(k, Base), Some(true));
            assert_eq!(host::supports(k, Update), Some(false));
            assert_eq!(host::supports(k, Unknown), None);
        }
        assert_eq!(host::supports(Kind::ObeliskChamber, Update), Some(true));
        assert_eq!(host::supports(Kind::YuzuFamily, Update), Some(true));
        assert_eq!(build("0123456789abcdef"), Unknown);
        assert_eq!(build(&BASE[..16]), Base);
        assert_eq!(build(&UPDATE.to_uppercase()), Update);
        assert_eq!(build(&UPDATE[..10]), Unknown);
        assert_eq!(Game::read(None, Some("0123456789abcdef")).supported, None);
    }

    #[test]
    fn columns_and_types_are_checked_without_an_older_dump() {
        let mut s = Sheets::read(&row_table(&[(1, "A", 1)])).unwrap();
        let path = "GameData/Costume.bin";
        let t = &mut s.sheets[0];
        t.row_size = 96;
        t.cols.push(t.cols[0].clone());
        t.cols[1].type_name = Some("data".into());
        assert_eq!(layout(path, &s), Base);
        s.sheets[0].row_size = 112;
        let extra = s.sheets[0].cols[0].clone();
        s.sheets[0].cols.push(extra);
        assert_eq!(layout(path, &s), Unknown);
        s.sheets[0].cols[1].type_name = Some("data[]".into());
        assert_eq!(layout(path, &s), Update);
        assert_eq!(layout("GameData/Other.bin", &s), Unknown);
        s.sheets[0].cols.clear();
        assert_eq!(layout(path, &s), Unknown);
    }

    #[test]
    fn one_changed_row_or_a_tie_is_not_a_verdict() {
        let rows = |old, new| row_version(old, new, old, new);
        assert_eq!(rows(1, 0), Unknown);
        assert_eq!(rows(4, 4), Unknown);
        assert_eq!(rows(0, 3), Update);
        assert_eq!(rows(1, 25), Unknown);
        assert_eq!(rows(36, 2), Base);
        let read = |x| Sheets::read(&row_table(&[(1, "A", x), (2, "B", x)])).unwrap();
        assert_eq!(sides(&read(1), &read(2), &read(3), true), (0, 0));
    }

    #[test]
    fn code_only_cannot_undo_a_saved_table_update() {
        use crate::codefix::{self, Plan};
        let root = scratch("saved_code");
        let out = root.join("00-Merged");
        let marker = root.join(codefix::LAST).join(codefix::MARKER);
        put(marker.clone(), b"saved");
        put(out.join(folder::MARKER), b"tables");
        put(root.join(format!("A/exefs/{UPDATE}.ips")), b"PATCHEOF");
        folder::write_picks(&out, &[update_pick("A")]).unwrap();
        let r = inspect(&root, None, Some(UPDATE), "00-Merged", &BTreeMap::new()).unwrap();
        assert_eq!(r.unchecked_updates, ["A"]);
        assert!(codefix::write(&r.code, &root, &Plan::default()).unwrap_err().contains("--romfs"));
        assert_eq!(fs::read(marker).unwrap(), b"saved");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sharing_a_hook_or_identical_game_bytes_does_not_block_other_copies() {
        let root = scratch("equal");
        let mods = root.join("mods");
        let dump = Dump::one(&root.join("game/romfs"));
        put(root.join("game/romfs/GameData/T.bin"), b"original");
        let mut main = main_file(false);
        for (offset, value) in [(0x10, 0x100u32), (0x18, 0x80), (0x24, 0x1000), (0x34, 0x2000)] {
            main[offset..offset+4].copy_from_slice(&value.to_le_bytes());
        }
        main.resize(0x180, 1);
        put(root.join("game/exefs/main"), &main);
        put(mods.join("A/exefs/main"), &main_file(true));
        let write = |m, offset, value| put(mods.join(format!("{m}/exefs/{BASE}.ips")),
            &crate::copies::tests::ips(&[(0x104, &[5]), (offset, &[value])]));
        for m in ["A", "B"] {
            put(mods.join(format!("{m}/exefs/list.sites")), format!("@nsobid {BASE}\nentryhook 0x7100001000\n").as_bytes());
            write(m, 0x108, 8);
        }
        let scan = || inspect(&mods, Some(&dump), None, "00-Merged", &BTreeMap::new()).unwrap();
        let r = scan();
        assert!(r.skipped("A") && r.code.keep_copies.is_empty());
        let supplied = inspect_with_code(&mods, None, Some(BASE), "00-Merged", &BTreeMap::new(), &[root.join("game/exefs/main")]).unwrap();
        assert!(supplied.code.keep_copies.is_empty());
        assert!(!inspect(&mods, None, Some(BASE), "00-Merged", &BTreeMap::new()).unwrap().code.keep_copies.is_empty());
        assert!(r.notes.iter().any(|s| s.contains("hook") && s.contains("B")));
        write("B", 0x108, 9);
        assert_eq!(scan().code.keep_copies.len(), 1);
        for offset in [0x180, 0x1104] {
            for m in ["A", "B"] { write(m, offset, 8); }
            assert_eq!(scan().code.keep_copies.len(), 1);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn excluded_code_cannot_remove_a_fix_or_hide_a_clash() {
        use crate::codefix::{self, Plan, State};
        let root = scratch("clashes");
        let ips = |m: &str| root.join(format!("{m}/exefs/{BASE}.ips"));
        let off = ips("Wrong").with_extension("ips.fateloom-off");
        let scan = || inspect(&root, None, Some(BASE), "00-Merged", &BTreeMap::new()).unwrap();
        put(off.clone(), b"PATCH\0\x11\0\0\x01\x01EOF");
        put(root.join("Wrong/exefs/main"), &main_file(true));
        let r = scan();
        let warning = r.mods["Wrong"].warning.as_ref().unwrap();
        assert!(warning.contains("still switched off") && !warning.contains("Set up"));
        let plan = Plan::default();
        assert_ne!(codefix::state(&r.code, &root, &plan).unwrap(), State::None);
        put(ips("Other"), b"PATCH\0\x11\0\0\x01\x02EOF");
        put(root.join("Wrong/exefs/a.sites"), format!("@nsobid {BASE}\nentryhook 0x7100001000\n").as_bytes());
        let marker = root.join(codefix::FOLDER).join(codefix::MARKER);
        put(marker.clone(), b"keep");
        let r = scan();
        assert_eq!(r.code.keep_copies.len(), 2);
        assert_eq!(r.code.patches.len(), 1);
        assert!(r.code.sites.is_empty());
        let why = codefix::write(&r.code, &root, &plan).unwrap_err();
        for s in ["Wrong", "Other", "0x1100", "0x7100001000"] { assert!(why.contains(s), "{why}"); }
        assert_eq!(fs::read(marker).unwrap(), b"keep");
        assert!(off.is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn disabled_exefs_cannot_exclude_tables_or_make_refresh_stale() {
        let root = scratch("disabled");
        let dump = Dump::one(&root.join("game/romfs"));
        let mods = root.join("mods");
        put(root.join("game/exefs/main"), &main_file(false));
        put(root.join("game/romfs/GameData/T.bin"), &row_table(&[(1, "A", 1)]).write());
        put(mods.join("A/romfs/GameData/T.bin"), &row_table(&[(1, "A", 2)]).write());
        put(mods.join("A/exefs/a.dll"), b"test");
        let hook = mods.join("A/exefs/a.sites");
        put(hook.clone(), format!("@nsobid {UPDATE}\n").as_bytes());
        put(mods.join("A/mod.ini"), b"exefs = off");
        let scan = || inspect(&mods, Some(&dump), None, "00-Merged", &BTreeMap::new()).unwrap();
        assert!(!scan().skipped("A") && scan().code.dlls.is_empty());
        let run = folder::merge_folder(&dump, &mods, "00-Merged", true, true, None, &|_, _, _, _| None).unwrap();
        assert_eq!(run.written.len(), 1);
        put(hook, format!("@nsobid {BASE}\n").as_bytes());
        assert!(!scan().skipped("A"));
        assert_eq!(folder::changed_since_merge(&dump, &mods, "00-Merged", true), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn filter_each_part_and_leave_skipped_originals_alone() {
        let root = scratch("code");
        let ips = |m: &str, id: &str| root.join(format!("{m}/exefs/{id}.ips"));
        for (m, id) in [("Two", BASE), ("Two", UPDATE), ("Old", BASE), ("New", UPDATE), ("Mixed", BASE)] {
            put(ips(m, id), b"PATCHEOF");
        }
        let off = ips("Off", UPDATE).with_extension("ips.fateloom-off");
        put(off.clone(), b"PATCHEOF");
        put(root.join("Hook/exefs/a.sites"), format!("@nsobid {UPDATE}\n").as_bytes());
        put(root.join("Hook/exefs/a.dll"), b"not executable");
        put(root.join("Mystery/exefs/a.dll"), b"not executable");
        put(root.join("Whole/exefs/main"), &main_file(true));
        put(root.join("Mixed/exefs/a.sites"), format!("@nsobid {UPDATE}\n").as_bytes());
        put(root.join("New/romfs/GameData/T.bin"), &row_table(&[(1, "A", 2)]).write());
        let inspect_for = |id: &str| inspect(&root, None, Some(id), "00-Merged", &BTreeMap::new()).unwrap();
        let r = inspect_for(BASE);
        assert_eq!(r.mods["Two"].version, Both);
        assert_eq!(r.mods["Mystery"].version, Unknown);
        for m in ["New", "Whole", "Hook", "Mixed", "Off"] {
            assert!(r.skipped(m), "{m}")
        }
        assert!(r.skip_capture("Hook"));
        assert!(r.mods["New"].warning.as_ref().unwrap().contains("load order"));
        assert!(r.mods["Mixed"].warning.as_ref().unwrap().contains("Set up"));
        assert!(r.mods["Hook"].warning.as_ref().unwrap().contains("DLL"));
        assert_eq!(r.code.patches.len(), 2);
        assert!(r.code.patches.iter().all(|p| build(&p.build) == Base));
        assert_eq!(r.code.dlls.len(), 1);
        let unknown = inspect_for("0123456789abcdef");
        assert!(unknown.warnings().next().is_none());
        assert!(inspect_for(UPDATE).skipped("Old"));
        let plan = crate::codefix::Plan::default();
        crate::codefix::write(&r.code, &root, &plan).unwrap();
        assert!(off.is_file());
        assert_eq!(fs::read(ips("New", UPDATE)).unwrap(), b"PATCHEOF");
        assert!(inspect(&root, None, Some(UPDATE), "00-Merged", &BTreeMap::from([("Old".into(), true)])).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn weak_clues_offer_updates_without_excluding_in_either_direction() {
        use crate::sheet::tests::{r3, sheet, table_of};
        let root = scratch("clues");
        let (mods, old, new) = (root.join("mods"), root.join("old/romfs"), root.join("new/romfs"));
        put(root.join("old/exefs/main"), &main_file(false));
        put(root.join("new/exefs/main"), &main_file(true));
        let field = |x, y| table_of(&Sheets { extra: [0;16], sheets: vec![sheet("S", vec![r3(Some("A"), x, y, &[])])] });
        let rows = |keys: &[&str]| row_table(&keys.iter().map(|k| (0, *k, 1)).collect::<Vec<_>>());
        for (name, a, b, mine) in [
            ("order", rows(&["A","B"]), rows(&["B","A"]), rows(&["A","B"])),
            ("counts", rows(&["A"]), rows(&["A","B"]), rows(&["A"])),
            ("column", field("a", 1), field("b", 1), field("a", 2)),
        ] {
            let path = format!("GameData/{name}.bin");
            put(old.join(&path), &a.write());
            put(new.join(&path), &b.write());
            put(mods.join(name).join("romfs").join(path), &mine.write());
        }
        let check = |a: &Path, b: &Path| inspect(&mods, Some(&Dump { older: Some(b.into()), ..Dump::one(a) }), None, "00-Merged", &BTreeMap::new()).unwrap();
        let r = check(&new, &old);
        for name in ["order", "counts", "column"] {
            let m = &r.mods[name];
            assert!(m.can_update && !m.skipped && m.confidence == Confidence::Unsure);
            assert!(m.warning.as_ref().unwrap().contains(name));
        }
        put(mods.join("counts/romfs/GameData/counts.bin"), &rows(&["A","B"]).write());
        put(old.join("GameData/counts.bin"), &rows(&["A","B","C"]).write());
        let r = check(&old, &new);
        assert!(!r.skipped("counts") && r.mods["counts"].warning.as_ref().unwrap().contains("1.2.0"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn extra_tables_and_fitting_one_version_tables_need_no_missing_originals_note() {
        let dir = scratch("extra");
        let mods = dir.join("mods");
        let (old, new) = (dir.join("base/romfs"), dir.join("update/romfs"));
        put(dir.join("base/exefs/main"), &main_file(false));
        put(dir.join("update/exefs/main"), &main_file(true));
        let bytes = |x| row_table(&[(0,"A",x), (1,"B",x), (2,"C",x)]).write();
        put(old.join("GameData/T.bin"), &bytes(1));
        put(new.join("GameData/T.bin"), &bytes(2));
        put(new.join("GameData/U.bin"), &bytes(2));
        put(mods.join("Older/romfs/GameData/T.bin"), &bytes(1));
        put(mods.join("Older/romfs/GameData/Extra.bin"), &bytes(3));
        put(mods.join("Fitting/romfs/GameData/U.bin"), &bytes(4));
        put(mods.join("Fitting/romfs/GameData/Extra.bin"), &bytes(3));
        let report = |d: &Dump| inspect(&mods, Some(d), None, "00-Merged", &BTreeMap::new()).unwrap();
        let r = report(&Dump { older: Some(old), ..Dump::one(&new) });
        assert!(r.mods["Older"].can_update);
        assert!(r.notes.is_empty() && !r.skipped("Fitting"));
        assert!(report(&Dump::one(&new)).notes[0].contains("Fitting"));
        fs::remove_dir_all(dir).unwrap();
    }

    /// Balor's Rage: made for 131072, played on 131072, with only those game files given.
    #[test]
    fn a_mod_known_to_fit_needs_no_second_dump() {
        let dir = scratch("known");
        let mods = dir.join("mods");
        let (old, new) = (dir.join("base/romfs"), dir.join("update/romfs"));
        for (at, update) in [(&old, false), (&new, true)] {
            put(at.parent().unwrap().join("exefs/main"), &main_file(update));
            put(at.join("GameData/T.bin"), &row_table(&[(0, "A", update as u32)]).write());
        }
        for name in ["Hooks", "Patch", "Both", "Later", "Tables"] {
            put(mods.join(name).join("romfs/GameData/T.bin"), &row_table(&[(0, "A", 7)]).write());
        }
        put(mods.join("Hooks/exefs/h.sites"), format!("@nsobid {BASE}\ninline 0x7100001000\n").as_bytes());
        for (name, id) in [("Patch", BASE), ("Both", BASE), ("Both", UPDATE), ("Later", UPDATE)] {
            put(mods.join(format!("{name}/exefs/{id}.ips")), b"PATCHEOF");
        }
        let report = |d: &Path| inspect(&mods, Some(&Dump::one(d)), None, "00-Merged", &BTreeMap::new()).unwrap();
        let r = report(&old);
        assert_eq!(r.notes, ["Can't tell if the tables in Both, Tables are for 131072 or 1.2.0. To check, also give the 1.2.0 game files."]);
        assert!(r.skipped("Later") && r.mods["Hooks"].version == Base && r.mods["Hooks"].confidence == Confidence::Certain);
        assert!(!r.mods["Hooks"].evidence.iter().any(|e| e.contains("could not be compared")));
        assert_eq!(r.mods["Tables"].evidence, ["some tables could not be compared with the other game version"]);
        // with both versions, rows that match the one played settle it, also beside a table only one version has
        let rows = |x| row_table(&[(0, "A", x), (1, "B", x), (2, "C", x)]).write();
        put(old.join("GameData/R.bin"), &rows(1));
        put(new.join("GameData/R.bin"), &rows(2));
        put(new.join("GameData/Only.bin"), &rows(2));
        put(mods.join("Newer/romfs/GameData/R.bin"), &rows(2));
        for name in ["Newer", "Odd"] {
            put(mods.join(name).join("romfs/GameData/Only.bin"), b"not a table");
        }
        let both = inspect(&mods, Some(&Dump { older: Some(old.clone()), ..Dump::one(&new) }), None, "00-Merged", &BTreeMap::new()).unwrap();
        assert_eq!(both.notes, ["Can't tell if the tables in Odd are for 131072 or 1.2.0. Your two game folders don't both have a readable copy of some of them."]);
        for name in ["Newer", "Odd"] {
            fs::remove_dir_all(mods.join(name)).unwrap();
        }
        // a code patch for the newer version can stand beside tables that were never updated
        let r = report(&new);
        assert_eq!(r.notes, ["Can't tell if the tables in Both, Later, Tables are for 131072 or 1.2.0. To check, also give the 131072 game files."]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn check_each_table_in_either_direction_and_remember_only_row_overrides() {
        let root = scratch("rows");
        let mods = root.join("mods");
        let old = root.join("old/romfs");
        let new = root.join("new/romfs");
        let data = |x| row_table(&[(1, "A", x), (2, "B", x), (3, "C", x)]).write();
        for (dir, update) in [(&old, false), (&new, true)] {
            put(dir.parent().unwrap().join("exefs/main"), &main_file(update));
            put(dir.join("GameData/T.bin"), &data(update as u32));
            let mut s = Sheets::read(&row_table(&[])).unwrap();
            if update { s.sheets[0].cols[1].name = Some("different".into()); }
            put(dir.join("GameData/C.bin"), &s.write().unwrap().write());
        }
        let current = Dump { older: Some(old.clone()), ..Dump::one(&new) };
        let reverse = Dump { older: Some(new.clone()), ..Dump::one(&old) };
        let check = |d: &Dump| inspect(&mods, Some(d), None, "00-Merged", &BTreeMap::new()).unwrap();
        put(mods.join("Rows/romfs/GameData/T.bin"), &data(0));
        put(mods.join("Other/romfs/GameData/T.bin"), &data(1));
        put(mods.join(format!("Rows/exefs/{UPDATE}.ips")), b"PATCHEOF");
        assert!(check(&current).skipped("Rows"));
        put(mods.join(format!("Rows/exefs/{BASE}.ips")), b"PATCHEOF");
        let r = check(&current);
        assert!(r.skipped("Rows") && r.mods["Rows"].can_keep);
        assert_eq!(r.mods["Rows"].confidence, Confidence::Likely);
        assert!(check(&reverse).skipped("Other"));
        assert!(!check(&reverse).game.both_dumps);
        let missing = check(&Dump::one(&new));
        assert_eq!(missing.notes.len(), 1);
        assert!(missing.notes[0].contains("Rows") && missing.notes[0].contains("Other"));
        put(mods.join("Rows/romfs/GameData/C.bin"), &fs::read(new.join("GameData/C.bin")).unwrap());
        assert!(check(&current).skipped("Rows"));
        let keep = BTreeMap::from([("Rows".into(), Choice::Keep)]);
        folder::merge_folder_with_choices(&current, &mods, "00-Merged", true, true, None, &|_, _, _, _| None, &keep).unwrap();
        assert!(check(&current).mods["Rows"].keeping);
        assert_eq!(fs::read(mods.join("00-Merged/romfs/GameData/T.bin")).unwrap(), data(0));
        put(mods.join("Rows/romfs/GameData/C.bin"), &fs::read(old.join("GameData/C.bin")).unwrap());
        assert!(check(&current).skipped("Rows"));
        assert!(inspect_choices(&mods, Some(&current), None, "00-Merged", &keep).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn excluded_overlays_are_still_live_but_never_merge_inputs() {
        let root = scratch("overlays");
        let dump = Dump::one(&root.join("game/romfs"));
        let mods = root.join("mods");
        let data = |n| row_table(&[(1, "A", n)]).write();
        put(root.join("game/exefs/main"), &main_file(false));
        put(root.join("game/romfs/GameData/T.bin"), &data(1));
        put(mods.join(format!("Bad/exefs/{UPDATE}.ips")), b"PATCHEOF");
        put(mods.join("Bad/romfs/GameData/T.bin"), &data(2));
        put(mods.join("Bad/romfs_ext/GameData/T.bin.ips"), b"never read");
        put(mods.join("Fit/romfs/GameData/T.bin"), &data(1));
        for m in ["Bad", "Fit", "Third"] {
            put(mods.join(format!("{m}/romfs/GameData/Z.bin")), m.as_bytes());
        }
        let run = |out| folder::merge_folder(&dump, &mods, out, true, true, None, &|_, _, _, _| None);
        assert!(run("C-Merged").unwrap_err().contains("Bad wins"));
        let r = run("00-Merged").unwrap();
        assert!(r.notes.iter().any(|n| ["T.bin", "Bad", "Fit"].iter().all(|s| n.contains(s))));
        assert!(matches!(&r.files[1].outcome, folder::Outcome::WholeFile { used, .. } if used == "Bad"));
        assert_eq!(fs::read(mods.join("00-Merged/romfs/GameData/T.bin")).unwrap(), data(1));
        assert_eq!(fs::read(mods.join("00-Merged/romfs_ext/GameData/T.bin.ips")).unwrap(), b"PATCHEOF");
        put(mods.join("Bad/romfs_ext/GameData/T.bin.stub"), b"");
        let r = run("00-Merged").unwrap();
        assert!(matches!(&r.files[0].outcome, folder::Outcome::Removed { by } if by == &["Bad"]));
        assert!(r.written.is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_wrong_patch_keeps_its_tables_out_but_other_mods_still_merge() {
        let root = scratch("tables");
        let dump = Dump::one(&root.join("game/romfs"));
        let mods = root.join("mods");
        let data = |n| row_table(&[(1, "A", n)]).write();
        put(root.join("game/exefs/main"), &main_file(false));
        put(root.join("game/romfs/GameData/T.bin"), &data(1));
        put(mods.join(format!("Bad/exefs/{UPDATE}.ips")), b"PATCHEOF");
        for (name, n) in [("Bad", 2), ("One", 3), ("Two", 4)] {
            put(mods.join(format!("{name}/romfs/GameData/T.bin")), &data(n));
        }
        assert!(Game::read(Some(&dump), Some(UPDATE)).check().is_err());
        let r = folder::merge_folder(&dump, &mods, "00-Merged", true, true, None, &|_, _, _, _| None).unwrap();
        assert_eq!(r.files[0].mods, ["One", "Two"]);
        assert_eq!(r.written.len(), 1);
        assert!(folder::changed_since_merge(&dump, &mods, "00-Merged", true).is_none());
        fs::remove_file(mods.join(format!("Bad/exefs/{UPDATE}.ips"))).unwrap();
        assert!(folder::changed_since_merge(&dump, &mods, "00-Merged", true).unwrap().contains("Bad"));
        assert_eq!(fs::read(mods.join("Bad/romfs/GameData/T.bin")).unwrap(), data(2));
        assert!(r.notes.iter().any(|n| ["Bad", "131072", "1.2.0", "switch it off"].iter().all(|s| n.contains(s))));
        fs::remove_dir_all(root).unwrap();
    }
}
