//! What the window does, without the window: settings, the scan (a dry-run merge plus the code report), the merge, removing the
//! merged mod. Runs on a worker thread; the window shows the results.

use fateloom::code::{self, build_of_mods, find_game_sites, read_game_sites};
use fateloom::codefix;
use fateloom::folder::{self, Dump, FolderReport, SavedPick};
use fateloom::host::{self, Host, Kind};
use fateloom::movehook::{self, Checked, Code, Verdict};
use fateloom::{explain, own, version};
use std::collections::HashMap;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// What the player set: kept in fateloom.ini beside the program (or in %APPDATA%\Fateloom when that folder cannot be written).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub mods: String,
    pub romfs: String,
    /// An update's RomFS of only the files it changed (a patch dump), else empty.
    pub romfs_patch: String,
    /// The RomFS of the game version before the update, for mods made for that one, else empty.
    pub romfs_older: String,
    /// ObeliskChamber.exe (needed to capture code mods' table edits; empty = merge data mods only), or fefw.exe of fefw-recomp
    /// or EmblemWeave: where to look for the game's own hook list.
    pub exe: String,
    /// The game program's own hook list (a .sites file), when the player points to one; empty = look beside the exe.
    pub sites: String,
    /// Another game version's `main`, to look for the places of hooks made for that version; empty = don't.
    pub other_code: String,
    /// [fs] mod_priority = last: the mod sorted last wins, and the merged mod is zz-Merged (ObeliskChamber only).
    pub last_wins: bool,
    /// Where the player plays: the mods folder is read by that program's rules.
    pub host: Choice,
}

/// What the player picks. Fortune's Weave is a Switch 2 game: of the emulators only Eden's Switch 2 forks run it (Ryujinx and
/// the Switch 1 yuzu forks don't), and those keep yuzu's mod rules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Choice {
    #[default]
    ObeliskChamber,
    FefwRecomp,
    EmblemWeave,
    EdenFamily,
}

/// (choice, button text, hover text, settings key)
pub const RECOMPS: [(Choice, &str, &str, &str); 3] = [
    (
        Choice::ObeliskChamber,
        "ObeliskChamber",
        "the ObeliskChamber PC port",
        "obeliskchamber",
    ),
    (
        Choice::FefwRecomp,
        "fefw-recomp",
        "the fefw-recomp PC port",
        "fefw-recomp",
    ),
    (
        Choice::EmblemWeave,
        "EmblemWeave",
        "EmblemWeave (it carries its own fefw-recomp)",
        "emblemweave",
    ),
];
pub const EMULATORS: [(Choice, &str, &str, &str); 1] = [(
    Choice::EdenFamily,
    "Emulator",
    "Eden's Switch 2 forks: Eglantine, Lichii, Fortune's Eden, Orchid, Fritchii and others",
    "yuzu",
)];

impl Choice {
    pub fn kind(self) -> Kind {
        match self {
            Choice::ObeliskChamber => Kind::ObeliskChamber,
            Choice::FefwRecomp => Kind::FefwRecomp,
            Choice::EmblemWeave => Kind::EmblemWeave,
            Choice::EdenFamily => Kind::YuzuFamily,
        }
    }
    pub fn is_emulator(self) -> bool {
        self == Choice::EdenFamily
    }
    fn key(self) -> &'static str {
        RECOMPS
            .iter()
            .chain(EMULATORS.iter())
            .find(|c| c.0 == self)
            .map(|c| c.3)
            .unwrap_or("obeliskchamber")
    }
    fn from_key(v: &str) -> Choice {
        // a "ryujinx" from an older Fateloom: Ryujinx can't run the game, the Eden family is the nearest
        if v == "ryujinx" {
            return Choice::EdenFamily;
        }
        RECOMPS
            .iter()
            .chain(EMULATORS.iter())
            .find(|c| c.3 == v)
            .map(|c| c.0)
            .unwrap_or_default()
    }
}

// ObeliskChamber runtime/src/diag/config.cpp:199-234, fefw-recomp
// runtime/src/diag/config.cpp:151-186. Quotes protect spaces and comment
// marks. Unquoted, only a mark following whitespace starts a comment.
fn ini_values(text: &str, section: &str) -> HashMap<String, String> {
    let mut values = HashMap::new();
    let mut inside = section.is_empty();
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if line.starts_with([';', '#']) {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            if let Some((name, _)) = header.split_once(']') {
                inside = name.trim().eq_ignore_ascii_case(section);
            }
        } else if let Some((key, rest)) = line.split_once('=').filter(|_| inside) {
            let value = if let Some(v) = rest.trim_start().strip_prefix('"') {
                v.split_once('"').map_or_else(|| v.trim(), |(s, _)| s)
            } else {
                let end = rest
                    .match_indices([';', '#'])
                    .find(|(i, _)| rest[..*i].ends_with([' ', '\t']));
                rest[..end.map_or(rest.len(), |(i, _)| i)].trim()
            };
            values.insert(key.trim().to_ascii_lowercase(), value.to_string());
        }
    }
    values
}

impl Settings {
    #[cfg(test)]
    pub fn file() -> PathBuf {
        std::env::temp_dir().join(format!("fateloom-test-{}.ini", std::process::id()))
    }

    #[cfg(not(test))]
    pub fn file() -> PathBuf {
        let beside = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("fateloom.ini")));
        if let Some(p) = &beside {
            if p.is_file()
                || fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(p)
                    .map(|f| {
                        drop(f);
                        let _ = fs::remove_file(p);
                    })
                    .is_ok()
            {
                return p.clone();
            }
        }
        let dir = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("Fateloom");
        let _ = fs::create_dir_all(&dir);
        dir.join("fateloom.ini")
    }

    pub fn load() -> Settings {
        // a first start offers the emulators first (most players); a settings file from before this choice was ObeliskChamber's
        let mut s = Settings {
            host: Choice::EdenFamily,
            ..Default::default()
        };
        if let Ok(t) = fs::read_to_string(Self::file()) {
            s.host = Choice::ObeliskChamber;
            for (key, v) in ini_values(&t, "") {
                match key.as_str() {
                    "mods" => s.mods = v,
                    "romfs" => s.romfs = v,
                    "romfs_patch" => s.romfs_patch = v,
                    "romfs_older" => s.romfs_older = v,
                    "exe" => s.exe = v,
                    "sites" => s.sites = v,
                    "other_code" => s.other_code = v,
                    "mod_priority" => s.last_wins = v == "last",
                    "plays_on" => s.host = Choice::from_key(&v),
                    _ => {}
                }
            }
        }
        s
    }

    pub fn save(&self) {
        let quoted = |v: &str| format!("\"{}\"", clean(v));
        let t = format!(
            "# Fateloom settings\nplays_on = {}\nmods = {}\nromfs = {}\nromfs_patch = {}\nromfs_older = {}\nexe = {}\nsites = {}\nother_code = {}\nmod_priority = {}\n",
            self.host.key(),
            quoted(&self.mods),
            quoted(&self.romfs),
            quoted(&self.romfs_patch),
            quoted(&self.romfs_older),
            quoted(&self.exe),
            quoted(&self.sites),
            quoted(&self.other_code),
            if self.last_wins { "last" } else { "first" }
        );
        let _ = fs::write(Self::file(), t);
    }

    /// Fills the folders from an ObeliskChamber.ini ([fs] romfs, romfs_patch, mods, mod_priority; relative paths are from the ini's
    /// folder, where the game runs). The 1.2.0 layout keeps 131072's mods in mods-131072: the player picks that by hand.
    pub fn from_game_ini(&mut self, ini: &Path) -> Result<(), String> {
        let t = fs::read_to_string(ini).map_err(|e| format!("{}: {e}", ini.display()))?;
        let dir = ini.parent().unwrap_or(Path::new("."));
        let abs = |v: &str| {
            let p = Path::new(v);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                dir.join(p)
            }
        };
        let fs = ini_values(&t, "fs");
        let get = |k: &str| fs.get(k).map(String::as_str).filter(|v| !v.is_empty());
        self.mods = abs(get("mods").unwrap_or("mods")).display().to_string();
        self.romfs = abs(get("romfs").unwrap_or("game/romfs")).display().to_string();
        self.romfs_older.clear();
        self.other_code.clear();
        // ObeliskChamber.ini, or fefw.ini of fefw-recomp / EmblemWeave (same [fs] keys)
        let fefw = ini.file_name().is_some_and(|n| n.eq_ignore_ascii_case("fefw.ini"));
        if !fefw {
            self.host = Choice::ObeliskChamber;
        } else if self.host == Choice::ObeliskChamber || self.host.is_emulator() {
            self.host = Choice::FefwRecomp;
        }
        // Only ObeliskChamber uses the patch overlay and mod_priority.
        // fefw_main.cpp:1046-1057 clears a stale patch for 131072.
        // runtime/src/services/fs.cpp:615-632 compares "last" literally.
        let base = movehook::running_build(dir).is_some_and(|id| {
            fateloom::version::Game::read(None, Some(&id)).version == fateloom::version::Version::Base
        });
        self.romfs_patch = get("romfs_patch")
            .filter(|_| !fefw && !base)
            .map(|v| abs(v).display().to_string())
            .unwrap_or_default();
        self.last_wins = !fefw && get("mod_priority") == Some("last");
        let exe = dir.join(if fefw { "fefw.exe" } else { "ObeliskChamber.exe" });
        self.exe = if exe.is_file() {
            exe.display().to_string()
        } else {
            String::new()
        };
        self.sites.clear();
        Ok(())
    }

    /// The game program's own hook places for the code report: from the hook list the player set, else the one found beside the
    /// game's exe. The note says what was used, or why none was.
    fn game_sites(&self, build: Option<&str>) -> Result<(Vec<(u64, String, String)>, String), String> {
        if self.host.is_emulator() {
            return Ok(Default::default());
        }
        let explicit = clean(&self.sites);
        let file = if explicit.is_empty() {
            self.game_dir().and_then(|g| find_game_sites(self.kind(), g, build))
        } else {
            Some(PathBuf::from(explicit))
        };
        let Some(file) = file else {
            return Ok((
                vec![],
                format!(
                    "Set the {} program or its hook list on Overview to check the places the program itself changes.",
                    self.program_name()
                ),
            ));
        };
        let ours = read_game_sites(&file, build)?;
        let note = if ours.is_empty() {
            "The program lists no hooks for this game version.".into()
        } else {
            format!("Checked the program’s hook list in {}.", file.display())
        };
        Ok((ours, note))
    }

    pub fn game_dir(&self) -> Option<&Path> {
        if self.host.is_emulator() {
            return None;
        }
        Path::new(clean(&self.exe))
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
    }

    /// Whether each hook still stands where it should in the code the game will run.
    fn hook_check(&self, scan: &code::Scan) -> Result<(Vec<Checked>, Vec<String>), String> {
        if self.host.is_emulator() || scan.sites.is_empty() {
            return Ok(Default::default());
        }
        let program = self.program_name();
        let Some(dir) = Path::new(clean(&self.exe))
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
        else {
            return Err(format!(
                "Set {program}'s exe on the Overview to check your mods' hooks against the game's code."
            ));
        };
        let (_, game) = movehook::game_code(dir)?.ok_or_else(|| {
            format!("The hooks are not checked against the game's code: {program}'s Set up has not unpacked it yet.")
        })?;
        let mut others = Vec::new();
        let mut note = None;
        if !clean(&self.other_code).is_empty() {
            match Code::read(Path::new(clean(&self.other_code))) {
                Ok(c) => others.push(c),
                Err(e) => note = Some(e),
            }
        }
        others.extend(movehook::kept_versions(dir, scan, &game));
        let (all, mut notes) = movehook::check(scan, &game, &others, movehook::uses_whole_files(Some(dir)));
        if note.is_none()
            && !clean(&self.other_code).is_empty()
            && all.iter().any(|c| c.verdict == Verdict::OtherVersion)
        {
            note = Some(
                "The other version's code file on the Overview is not for the version some of these hooks are made for."
                    .into(),
            );
        }
        notes.extend(note);
        Ok((all, notes))
    }

    /// Whether the exe set is ObeliskChamber's (only it can capture code mods' table edits; the field may still hold fefw.exe).
    pub fn obelisk_exe(&self) -> bool {
        Path::new(clean(&self.exe))
            .file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("ObeliskChamber.exe"))
    }

    /// The program's name as players know it.
    pub fn program_name(&self) -> &'static str {
        RECOMPS
            .iter()
            .chain(EMULATORS.iter())
            .find(|c| c.0 == self.host)
            .map(|c| c.1)
            .unwrap_or("the game")
    }

    pub fn out_name(&self) -> &'static str {
        if self.last_wins() {
            "zz-Merged"
        } else {
            "00-Merged"
        }
    }

    /// Emulators always give a file to the first mod in name order.
    pub fn last_wins(&self) -> bool {
        match self.kind() {
            Kind::ObeliskChamber => self.last_wins,
            k => matches!(k, Kind::FefwRecomp | Kind::EmblemWeave),
        }
    }

    pub fn kind(&self) -> Kind {
        self.host.kind()
    }

    /// Sets the rules of the program the player plays on for this process; says what was read.
    pub fn apply_host(&self) -> String {
        host::apply(self.kind(), &self.mods_root())
    }

    /// Mods folders of emulators installed in the usual places for this game, including code-only installs.
    pub fn find_emulator_mods(kind: Kind) -> Vec<PathBuf> {
        host::set(Host {
            kind,
            ..Default::default()
        });
        let mut roots: Vec<PathBuf> = Vec::new();
        for var in ["APPDATA", "XDG_DATA_HOME"] {
            if let Some(v) = std::env::var_os(var) {
                roots.push(PathBuf::from(v));
            }
        }
        if let Some(h) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(&h).join(".local/share"));
            roots.push(PathBuf::from(&h).join(".config"));
        }
        // Flatpak installs
        if let Some(h) = std::env::var_os("HOME") {
            for app in [
                "dev.eden_emu.eden",
                "org.yuzu_emu.yuzu",
                "io.github.ryubing.Ryujinx",
                "org.ryujinx.Ryujinx",
            ] {
                roots.push(PathBuf::from(&h).join(".var/app").join(app).join("data"));
            }
        }
        let names: &[&str] = match kind {
            Kind::YuzuFamily => &[
                "eglantine",
                "lichii",
                "fritchii",
                "orchid",
                "guarana",
                "eden",
                "yuzu",
                "suyu",
                "sudachi",
                "citron",
                "torzu",
            ],
            Kind::Ryujinx => &["Ryujinx"],
            Kind::ObeliskChamber | Kind::FefwRecomp | Kind::EmblemWeave => &[],
        };
        let mut out = Vec::new();
        // a portable yuzu-family install (a "user" folder beside the emulator) when Fateloom sits beside it
        let mut bases: Vec<PathBuf> = Vec::new();
        if kind == Kind::YuzuFamily {
            if let Some(d) = std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(Path::to_path_buf))
            {
                bases.push(d.join("user").join("load"));
            }
        }
        for r in &roots {
            for n in names {
                bases.push(match kind {
                    Kind::Ryujinx => r.join(n).join("mods").join("contents"),
                    _ => r.join(n).join("load"),
                });
            }
        }
        for base in &bases {
            let Ok(rd) = fs::read_dir(base) else { continue };
            for t in rd.flatten() {
                let td = t.path();
                if host::game_mods(&td) && !out.contains(&td) {
                    out.push(td);
                }
            }
        }
        out
    }

    pub fn dump(&self) -> Dump {
        let patch = (!clean(&self.romfs_patch).is_empty()).then(|| PathBuf::from(clean(&self.romfs_patch)));
        let older = (!clean(&self.romfs_older).is_empty()).then(|| PathBuf::from(clean(&self.romfs_older)));
        Dump {
            older,
            ..Dump::new(Path::new(clean(&self.romfs)), patch.as_deref())
        }
    }

    pub fn mods_root(&self) -> PathBuf {
        PathBuf::from(clean(&self.mods))
    }

    /// Where code mods' edits are captured: beside the mods folder, never inside it.
    pub fn capture_dir(&self) -> PathBuf {
        self.mods_root()
            .parent()
            .unwrap_or(Path::new("."))
            .join("mod_edits_capture")
    }

    pub fn check(&self) -> Result<(), String> {
        if clean(&self.mods).is_empty() || !self.mods_root().is_dir() {
            return Err("Choose your mods folder first.".into());
        }
        // Match host::game_mods even when the title folder is still empty.
        let title = self
            .mods_root()
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("04007EF01F8AE000"));
        if self.kind() == Kind::YuzuFamily && !title {
            return Err("Choose the game's own folder inside the emulator's mods folder: the one named by its 16-character title id.".into());
        }
        Ok(())
    }

    fn check_game(&self) -> Result<(), String> {
        if clean(&self.romfs).is_empty() || !Path::new(clean(&self.romfs)).is_dir() {
            return Err("Choose the game's romfs folder (from your dump) first.".into());
        }
        if !clean(&self.romfs_patch).is_empty() && !Path::new(clean(&self.romfs_patch)).is_dir() {
            return Err(
                "The update romfs folder is missing. Choose it again, or leave it empty for a complete dump.".into(),
            );
        }
        if !clean(&self.romfs_older).is_empty() && !Path::new(clean(&self.romfs_older)).is_dir() {
            return Err("The other version's romfs folder is not there. Choose it again, or leave it empty.".into());
        }
        Ok(())
    }
}

/// A path as typed or pasted: spaces and the quotes Explorer's "Copy as path" adds taken off.
pub fn clean(p: &str) -> &str {
    p.trim().trim_matches('"').trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_ini_fills_the_folders() {
        let dir = std::env::temp_dir().join(format!("fateloom_ini_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("ObeliskChamber.ini"),
            "\u{feff}[gfx]\nmods = no\n[fs]\nromfs = C:/dump/romfs ; base\nmod_priority = last\n",
        )
        .unwrap();
        let mut s = Settings::default();
        s.from_game_ini(&dir.join("ObeliskChamber.ini")).unwrap();
        assert_eq!(PathBuf::from(&s.mods), dir.join("mods"));
        assert!(s.romfs.ends_with("romfs") && s.last_wins && s.romfs_patch.is_empty());
        assert_eq!(s.out_name(), "zz-Merged");
        fs::write(dir.join("ObeliskChamber.ini"), "[FS] # game\nmods = wrong\nMODS = \"files #2; mods\"# yes\nromfs = a;b#c\t; comment\nromfs_patch = \"patch #1\" anything\n").unwrap();
        s.from_game_ini(&dir.join("ObeliskChamber.ini")).unwrap();
        assert_eq!(PathBuf::from(&s.mods), dir.join("files #2; mods"));
        assert_eq!(PathBuf::from(&s.romfs), dir.join("a;b#c"));
        assert_eq!(PathBuf::from(&s.romfs_patch), dir.join("patch #1"));
        fs::write(dir.join("fefw.ini"), "[fs]\nromfs_patch=ignored\nmods= \t# comment\n").unwrap();
        s.from_game_ini(&dir.join("fefw.ini")).unwrap();
        assert!(s.romfs_patch.is_empty());
        assert_eq!(PathBuf::from(&s.mods), dir.join("mods"));
        assert_eq!(
            ini_values("\u{feff}romfs = \"my #1 ; dump\" ; base", "")["romfs"],
            "my #1 ; dump"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

pub mod dll;
mod patches;
mod preview;
pub use preview::{drop_gone, Answer};
mod tables;
pub use patches::Patches;
pub use tables::{RowChoice, Tables};

/// Only changes made since the last write. Saved choices are read again under
/// the actual folder names on every job, even after a launcher renumbers them.
#[derive(Default, Clone)]
pub struct Picks {
    pub tables: Vec<SavedPick>,
    pub versions: BTreeMap<String, version::Choice>,
    pub code: codefix::Picks,
    pub alternatives: Vec<Vec<String>>,
    pub dlls: fateloom::dllmerge::Choices,
    pub dlls_cleared: bool,
    pub reviewed: Option<fateloom::dllmerge::Plan>,
    pub capture: bool,
}

impl Picks {
    /// Each answer is a complete set. False also cancels a previous choice
    /// saved in the code folder. Keep the alternatives during the next read.
    pub fn omit(&mut self, previous: &[String], options: &[Vec<String>], index: usize) {
        let Some(choice) = options.get(index).filter(|v| !v.is_empty()) else {
            return;
        };
        let mut delta = codefix::Picks::default();
        for old in previous.iter().chain(self.code.omit.keys()) {
            delta.omit.insert(old.clone(), false);
        }
        for name in choice {
            delta.omit.insert(name.clone(), true);
        }
        self.code.extend(&delta);
        self.alternatives = options.to_vec();
    }

    pub fn include(&mut self, name: &str) {
        self.code.extend(&codefix::Picks {
            omit: [(name.to_owned(), false)].into(),
            ..Default::default()
        });
        self.alternatives.clear();
    }

    pub fn clear_code(&mut self) {
        self.code.clear();
        self.alternatives.clear();
    }

    pub fn choose(&mut self, changes: &[SavedPick]) {
        let keys: std::collections::HashSet<_> = changes.iter().map(SavedPick::key).collect();
        self.tables.retain(|old| !keys.contains(&old.key()));
        self.tables.extend_from_slice(changes);
    }
}

pub struct ModLine {
    pub name: String,
    pub parts: String,
}

#[derive(Default)]
pub struct Folders {
    pub recovered: Vec<String>,
    pub made: Vec<(&'static str, std::time::SystemTime)>,
    pub items: Vec<own::Status>,
    pub tables: bool,
    pub code: bool,
    pub helper: bool,
    pub dlls: bool,
    pub deferred: Vec<own::Deferred>,
}

fn has_files(dir: &Path) -> bool {
    ["romfs", "romfs_ext"].iter().any(|d| fs::read_dir(dir.join(d)).is_ok_and(|mut files| files.next().is_some()))
}

fn folders(s: &Settings) -> Result<Folders, String> {
    s.check()?;
    let root = s.mods_root();
    let mut recovered = own::recover(&root)?;
    let deferred = own::still_off(&root, &mut recovered)?;
    let dump = s.check_game().ok().map(|_| s.dump());
    let items = own::inspect(&root, s.out_name(), !s.last_wins(), dump.as_ref())?;
    let has = |kind| items.iter().any(|i| i.folder.kind == kind);
    let record = |k| fateloom::record::path(&root, k).is_ok_and(|p| p.is_file());
    Ok(Folders {
        tables: has(own::Kind::Tables),
        code: items.iter().any(|i| i.folder.kind.code()) || record("patches") || record("patches-away"),
        made: items
            .iter()
            .filter_map(|item| {
                let (name, marker) = match item.folder.kind {
                    own::Kind::Tables => (if has_files(&item.folder.dir) { "Merged files" } else { "Choices" }, folder::MARKER),
                    own::Kind::First | own::Kind::Last => ("Code copies", codefix::MARKER),
                    own::Kind::Dlls => ("DLL mod", fateloom::dllmerge::HOST),
                    own::Kind::Hooks => ("Hook helper", fateloom::hookmod::MARK),
                };
                let dir = &item.folder.dir;
                let path = if item.folder.kind == own::Kind::Dlls {
                    dir.join("exefs").join(marker)
                } else {
                    dir.join(marker)
                };
                Some((name, fs::metadata(path).ok()?.modified().ok()?))
            })
            .collect(),
        helper: has(own::Kind::Hooks),
        dlls: has(own::Kind::Dlls) || record("dlls"),
        deferred,
        items,
        recovered,
    })
}

fn versions(s: &Settings, picks: &Picks, cancelled: &dyn Fn() -> bool) -> Result<version::Report, String> {
    s.check_game()?;
    let root = s.mods_root();
    let dump = s.dump();
    // Check old ini paths before a mod is compared against an edited dump.
    for dir in dump.roots.iter().chain(&dump.older) {
        if dir.join("Old/GameData").is_dir() {
            let notes = version::originals::check_romfs(dir)?;
            if !notes.is_empty() {
                return Err(notes.join("\n"));
            }
        }
    }
    let dir = s.game_dir().or_else(|| version::originals::beside(&root));
    let running = dir.and_then(movehook::running_build);
    let places = movehook::own_mains(&dump.roots, dir);
    version::inspect_cancellable(
        &root,
        Some(&dump),
        running.as_deref(),
        s.out_name(),
        &picks.versions,
        &places,
        cancelled,
    )
}

/// Never use an edited dump for comparison or record edits against a
/// different game. The older complete dump also supplies original rows.
fn originals(s: &Settings, report: &version::Report) -> Result<(), String> {
    let dump = s.dump();
    report.check()?;
    let root = s.mods_root();
    if let Some(dir) = s.game_dir().or_else(|| version::originals::beside(&root)) {
        version::originals::check_runtime(&dump, dir)?;
    }
    Ok(())
}

fn deferred_note(f: &own::Deferred) -> String {
    let action = if f.dll { "Undo DLL merge" } else { "Remove code copies" };
    if let Some(path) = &f.returned {
        format!("{path} is back. Use {action} to switch it on again.")
    } else {
        format!(
            "{} is still switched off. Put {} back and use {action}, or ignore this if you removed the mod.",
            f.file, f.name
        )
    }
}

pub struct ScanResult {
    inputs: Option<preview::Inputs>,
    pub valid_game: bool,
    pub folders: Folders,
    pub versions: version::Report,
    pub mods: Vec<ModLine>,
    pub tables: Result<Tables, String>,
    pub patches: Result<Patches, String>,
    pub dll: dll::View,
    pub can_capture: bool,
    pub warnings: Vec<String>,
    pub after: Vec<String>,
}

impl ScanResult {
    pub fn load_order(&self) -> (usize, usize) {
        let tables = self
            .tables
            .as_ref()
            .map_or(0, |t| t.questions.iter().filter(|q| q.question.by_load_order).count());
        let code = self
            .patches
            .as_ref()
            .map_or(0, |p| p.summary.questions.iter().filter(|q| q.by_load_order).count());
        (tables, code)
    }

    pub fn needs_weave(&self, picks: &Picks) -> bool {
        let Ok(t) = &self.tables else { return false };
        let Ok(p) = &self.patches else { return false };
        !t.order_blocked
            && p.state.is_ok()
            && (picks.capture
                || matches!(p.state, Ok(codefix::State::Needed | codefix::State::Outdated))
                || self
                    .folders
                    .items
                    .iter()
                    .any(|i| (i.folder.kind.code() || i.folder.kind == own::Kind::Tables) && !i.issues.is_empty())
                || picks.versions.values().any(|choice| *choice != version::Choice::Automatic)
                || (t.count > 0 && !self.folders.tables)
                || ((self.folders.tables || t.count > 0) && (!picks.tables.is_empty() || !picks.versions.is_empty())))
    }

    pub fn current(&self, picks: &Picks) -> Option<String> {
        let code = self.patches.as_ref().ok()?;
        let tables = self.tables.as_ref().ok()?;
        if self.needs_weave(picks)
            || code.state.is_err()
            || code.partial()
            || !self.versions.code.problems.is_empty()
            || !self.valid_game
            || tables.order_blocked
            || self.versions.mods.values().any(|m| m.skipped || m.warning.is_some())
            || self.versions.notes.len() > usize::from(self.versions.comparison_hint.is_some())
            || self.folders.items.iter().any(|i| !i.issues.is_empty())
            || self.folders.made.len() != self.folders.items.len()
            || !self.folders.deferred.is_empty()
            || self.folders.helper
            || self.folders.dlls && !self.folders.items.iter().any(|i| i.folder.kind == own::Kind::Dlls)
            || self.folders.code && !self.folders.items.iter().any(|i| i.folder.kind.code())
            || matches!(&self.dll, dll::View::Available { questions, .. } if !questions.is_empty())
            || self.warnings.iter().any(|n| {
                Some(n) != self.versions.comparison_hint.and_then(|i| self.versions.notes.get(i))
                    && !n.starts_with("The code merge switched off ")
                    && !n.starts_with("Read the emulator's mod switches")
            })
        {
            return None;
        }
        let mut made = Vec::new();
        for &(kind, time) in &self.folders.made {
            let ago = match time.elapsed().ok()?.as_secs() {
                0..=59 => "just now".into(),
                60..=119 => "1 minute ago".into(),
                n @ 120..=3599 => format!("{} minutes ago", n / 60),
                3600..=7199 => "1 hour ago".into(),
                n @ 7200..=86399 => format!("{} hours ago", n / 3600),
                86400..=172799 => "1 day ago".into(),
                n => format!("{} days ago", n / 86400),
            };
            let entry = if kind == "Choices" { format!("Choices saved {ago}") } else { format!("{kind} made {ago}") };
            if !made.contains(&entry) {
                made.push(entry);
            }
        }
        (!made.is_empty()).then(|| format!("Up to date  ·  {}", made.join("  ·  ")))
    }
}

fn mod_lines(root: &Path, report: &version::Report, folders: &Folders) -> Vec<ModLine> {
    code::find_mods(root)
        .into_iter()
        .filter(|(_, d)| !folders.items.iter().any(|i| i.folder.dir == *d))
        .map(|(name, dir)| {
            let mut parts = Vec::new();
            if host::is_off(&dir) {
                parts.push("Switched off".into())
            }
            if folder::has_data(&dir) {
                parts.push(
                    if folder::part_on(&dir, "romfs") {
                        "Game files"
                    } else {
                        "Game files off"
                    }
                    .into(),
                );
            }
            if dir.join("exefs").is_dir() || dir.join("exefs_patches").is_dir() {
                parts.push(
                    if folder::part_on(&dir, "exefs") {
                        "Code"
                    } else {
                        "Code off"
                    }
                    .into(),
                );
            }
            parts.extend(
                report
                    .code
                    .dlls
                    .iter()
                    .filter(|(m, _)| m == &name)
                    .map(|(_, f)| f.clone()),
            );
            let hooks = report.code.sites.iter().filter(|h| h.mod_name == name).count();
            if hooks != 0 {
                parts.push(format!("{hooks} hook locations"))
            }
            ModLine {
                name,
                parts: parts.join("  ·  "),
            }
        })
        .collect()
}

fn capture_available(s: &Settings, f: &Folders, v: &version::Report) -> bool {
    !f.dlls
        && s.host == Choice::ObeliskChamber
        && s.obelisk_exe()
        && v.code
            .dlls
            .iter()
            .any(|(m, _)| !v.skipped(m) && folder::merge_tables_on(&s.mods_root().join(m)))
        && folder::exe_can_capture(Path::new(clean(&s.exe)))
}

fn filter_dll_summary(patches: &mut Result<Patches, String>, dll: &dll::View) {
    if let (Ok(patches), dll::View::Available { questions, .. }) = (patches, dll) {
        if !questions.is_empty() {
            patches.summary.questions.retain(|q| {
                q.state != explain::State::Works
                    || q.subject != "No conflicting changes found in the code checked here."
            });
        }
    }
}

#[cfg(test)]
pub fn scan(s: &Settings, picks: &Picks, progress: &dyn Fn(&str)) -> Result<ScanResult, String> {
    scan_with(s, picks, progress, dll::view, &|| false, &|_| {})
}

pub fn read(
    s: &Settings,
    picks: &Picks,
    progress: &dyn Fn(&str),
    cancelled: &dyn Fn() -> bool,
    stage: &dyn Fn(String),
) -> Result<ScanResult, String> {
    scan_with(s, picks, progress, dll::view, cancelled, stage)
}

fn scan_with(
    s: &Settings,
    picks: &Picks,
    progress: &dyn Fn(&str),
    view: fn(&Settings, &Folders, &version::Report, bool) -> dll::View,
    cancelled: &dyn Fn() -> bool,
    stage: &dyn Fn(String),
) -> Result<ScanResult, String> {
    s.check()?;
    let host_note = s.apply_host();
    let root = s.mods_root();
    let folders = folders(s)?;
    let inputs = preview::Inputs::read(s, picks);
    let count = code::find_mods(&root)
        .iter()
        .filter(|(_, d)| !folders.items.iter().any(|i| i.folder.dir == *d))
        .count();
    stage(format!("Reading {count} {}…", if count == 1 { "mod" } else { "mods" }));
    if cancelled() {
        return Err("Read cancelled.".into());
    }
    // Keep Undo and the actual folder names available even without the dump
    // or when an unsaved version choice no longer fits an updated mod.
    let (versions, valid) = match versions(s, picks, cancelled) {
        Ok(v) => {
            let valid = originals(s, &v);
            (v, valid)
        }
        Err(e) if cancelled() => return Err(e),
        Err(e) => {
            let mut v = version::inspect(&root, None, None, s.out_name(), &BTreeMap::new())?;
            if s.check_game().is_ok() {
                v.game = version::Game::read(Some(&s.dump()), None);
            }
            (v, Err(e))
        }
    };
    if cancelled() {
        return Err("Read cancelled.".into());
    }
    stage("Checking data tables…".into());
    let mods = mod_lines(&root, &versions, &folders);
    let can_capture = valid.is_ok() && capture_available(s, &folders, &versions);
    let tables = valid
        .clone()
        .and_then(|_| tables::read(s, picks, &versions, can_capture, cancelled));
    if cancelled() {
        return Err("Read cancelled.".into());
    }
    stage("Checking code and hooks…".into());
    let mut patches = valid
        .clone()
        .and_then(|_| patches::plan(s, picks, &versions, Some(progress)));
    let mut dll = view(s, &folders, &versions, valid.is_ok());
    dll.name_hooks(&patches);
    filter_dll_summary(&mut patches, &dll);
    let mut warnings = folders.recovered.clone();
    if patches.is_err() {
        if let Some(note) = explain::Context::dll_notice(s.kind()) {
            warnings.push(note.into())
        }
    }
    // Another Fateloom's work folder is not a leftover.
    if !own::busy(&root) {
        warnings.extend(own::saved_files(&root));
    }
    match own::switched_off(&root) {
        Ok(notes) => warnings.extend(notes),
        Err(e) => warnings.push(e),
    }
    if !host_note.is_empty() {
        warnings.push(host_note);
    }
    let valid_game = valid.is_ok();
    warnings.extend(folders.deferred.iter().map(deferred_note));
    if let Err(e) = valid {
        warnings.push(e)
    }
    for n in &versions.notes {
        if !warnings.contains(n) {
            warnings.push(n.clone())
        }
    }
    let refused = tables.is_err() || !patches.as_ref().is_ok_and(|p| p.state.is_ok());
    let after = if refused { own::after_refusal(&root) } else { vec![] };
    if inputs.is_some() && inputs != preview::Inputs::read(s, picks) {
        return Err("The files changed while reading. Finish installing your mods and read them again.".into());
    }
    Ok(ScanResult {
        inputs,
        valid_game,
        folders,
        versions,
        mods,
        tables,
        patches,
        dll,
        can_capture,
        warnings,
        after,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Weave,
    Remove,
    UndoCode,
    RemoveHelper,
    MakeDll,
    UndoDll,
}

#[derive(Debug)]
pub struct Outcome {
    pub complete: bool,
    /// Tables and code are both written, so the answers are on disk.
    pub saved: bool,
    pub message: String,
}

impl Outcome {
    fn with_notes(mut message: String, notes: Vec<String>, complete: bool) -> Self {
        for note in &notes {
            if !message.lines().any(|line| line == note) {
                message.push('\n');
                message.push_str(note);
            }
        }
        Self {
            saved: complete,
            complete: complete && notes.is_empty(),
            message,
        }
    }
}

#[cfg(test)]
pub fn act(s: &Settings, picks: &Picks, action: Action) -> Result<Outcome, String> {
    act_reviewed(s, picks, action, None)
}

pub fn act_reviewed(
    s: &Settings,
    picks: &Picks,
    action: Action,
    shown: Option<&ScanResult>,
) -> Result<Outcome, String> {
    s.check()?;
    s.apply_host();
    let root = s.mods_root();
    let mut recovered = Vec::new();
    let mut run = || -> Result<Outcome, String> {
        let mut f = folders(s)?;
        recovered.append(&mut f.recovered);
        let message = match action {
            Action::Weave | Action::MakeDll => {
                let inputs = preview::Inputs::read(s, picks);
                let report = versions(s, picks, &|| false)?;
                originals(s, &report)?;
                if inputs.is_some() && inputs != preview::Inputs::read(s, picks) {
                    return Err(preview::CHANGED.into());
                }
                if action == Action::Weave {
                    return weave(s, picks, &report, &f, shown);
                }
                return dll::make(s, picks, &f, &report);
            }
            // Undo needs the recorded originals, even if the game dump is gone.
            Action::Remove => {
                let code = undo_code(&root)
                    .map_err(|e| format!("Couldn’t remove the code copies. The merged tables were left alone. {e}"))?;
                let removed = folders(s)
                    .and_then(|_| own::remove_tables(&root))
                    .map_err(|e| format!("{} Couldn’t remove the merged tables. {e}", code.message))?;
                let tables = if removed {
                    "Removed the merged tables."
                } else {
                    "No merged tables found."
                };
                return Ok(Outcome {
                    message: format!("{tables} {}", code.message),
                    ..code
                });
            }
            Action::UndoCode => return undo_code(&root),
            Action::RemoveHelper => {
                fateloom::hookmod::remove(&root)?;
                "Removed the old hook helper.".into()
            }
            Action::UndoDll => {
                let notes = fateloom::dllmerge::remove(&root).map_err(|e| e.to_string())?;
                return undo_result(&root, true, "Undid the DLL merge.".into(), notes);
            }
        };
        Ok(Outcome {
            saved: true,
            complete: true,
            message,
        })
    };
    let mut result = run();
    if !own::busy(&root) {
        recovered.extend(own::saved_files(&root));
    }
    let message = match &mut result {
        Ok(outcome) => &mut outcome.message,
        Err(why) => {
            recovered.extend(own::after_refusal(&root));
            why
        }
    };
    for note in recovered {
        if !message.lines().any(|line| line == note) {
            message.push('\n');
            message.push_str(&note);
        }
    }
    result
}

fn undo_code(root: &Path) -> Result<Outcome, String> {
    let (removed, notes) = codefix::remove_with_notes(root)?;
    let message = if removed {
        format!("Removed the code copies. {}", host::after_code_change())
    } else {
        "No code copies found.".into()
    };
    undo_result(root, false, message, notes)
}

fn undo_result(root: &Path, dll: bool, message: String, mut notes: Vec<String>) -> Result<Outcome, String> {
    let away = own::still_off(root, &mut notes)?;
    let mut pending = false;
    for f in away.iter().filter(|f| f.dll == dll) {
        pending = true;
        if !notes.iter().any(|s| s.contains(&f.file)) {
            notes.push(deferred_note(f));
        }
    }
    let message = if pending {
        "Some files are still off.".into()
    } else {
        message
    };
    Ok(Outcome::with_notes(message, notes, !pending))
}

fn weave(
    s: &Settings,
    picks: &Picks,
    report: &version::Report,
    f: &Folders,
    shown: Option<&ScanResult>,
) -> Result<Outcome, String> {
    let root = s.mods_root();
    if let Some(shown) = shown {
        shown.check_mods(s, report, f)?;
    }
    let before = patches::plan(s, picks, report, None)?;
    if let Some(shown) = shown {
        shown.check_code(&before)?;
    }
    before
        .state
        .as_ref()
        .map_err(|e| format!("No tables or code written. {e}"))?;
    let cap = if picks.capture {
        if !capture_available(s, f, report) {
            return Err("This installation can't record DLL edits. Turn off recording or choose an ObeliskChamber that can record them.".into());
        }
        let preview = tables::read(s, picks, report, true, &|| false)?;
        if let Some(shown) = shown {
            shown.check_tables(&preview.report)?;
        }
        let exe = Path::new(clean(&s.exe));
        folders(s)?;
        folder::capture(
            exe,
            s.game_dir().ok_or("Choose the folder of ObeliskChamber.")?,
            &s.capture_dir(),
        )?;
        Some(s.capture_dir())
    } else {
        None
    };
    let refreshed;
    let current = if cap.is_some() {
        let folders = folders(s)?;
        refreshed = versions(s, picks, &|| false)?;
        originals(s, &refreshed)?;
        if let Some(shown) = shown {
            shown.check_mods(s, &refreshed, &folders)?;
        }
        &refreshed
    } else {
        report
    };
    let had_files = f.items.iter().any(|i| i.folder.kind == own::Kind::Tables && has_files(&i.folder.dir));
    let written = tables::write(s, picks, cap.as_deref(), &|tables| {
        if let Some(shown) = shown {
            shown.check_tables(tables)?;
        }
        Ok(())
    })?;
    let mut message = if written.written.is_empty() {
        let saved = written.conflicts().values().any(|c| c.picked) || current.mods.values().any(|m| m.keeping || m.updating);
        match (had_files, saved) {
            (true, true) => "Saved your choices. Cleared obsolete merged files.",
            (true, false) => "Cleared obsolete merged files.",
            (false, true) => "Saved your choices. No merged files needed.",
            (false, false) => "No merged files needed.",
        }.into()
    } else {
        let count = written.written.len();
        let files = if count == 1 { "file" } else { "files" };
        format!("{} · Wrote {count} merged {files}.", s.out_name())
    };
    if cap.is_some() {
        message.push_str(" Recorded DLL edits.");
    }
    let excluded: Vec<_> = current
        .mods
        .values()
        .filter(|m| m.skipped)
        .map(|m| m.name.as_str())
        .collect();
    if !excluded.is_empty() {
        message.push_str(&format!(
            " Left out for a different game version — {}. See Overview.",
            excluded.join(", ")
        ));
    }
    if !written.kept_live.is_empty() {
        message.push_str(" Some DLL edits still run in the game. See Tables and files.");
    }
    let code = || -> Result<Outcome, String> {
        folders(s)?;
        let now = versions(s, picks, &|| false)?;
        originals(s, &now)?;
        let patches = patches::plan(s, picks, &now, None)?;
        if before.plan != patches.plan {
            return Err("The code changed during Weave. Read the mods again.".into());
        }
        patches.write(&root, &now.code)
    };
    let result = match code() {
        Ok(result) => result,
        Err(e) => {
            let advice = if e.contains("os error 32") {
                "A file is in use. Close the game and other programs, then Weave again."
            } else {
                "Check the code files and try Weave again."
            };
            let who = current
                .mods
                .keys()
                .find(|m| e.contains(&format!(r"\{m}\")))
                .map(|m| format!(" for {m}"))
                .unwrap_or_default();
            return Ok(Outcome {
                saved: false,
                complete: false,
                message: format!("{message} The code merge couldn’t finish{who}. {advice}\n{e}"),
            });
        }
    };
    Ok(Outcome {
        saved: true,
        complete: result.complete && excluded.is_empty() && written.kept_live.is_empty(),
        message: format!("{message} {}", result.message),
    })
}
