//! What the window does, without the window: settings, the scan (a dry-run merge plus the code report), the merge, removing the
//! merged mod. Runs on a worker thread; the window shows the results.

use fateloom::codefix;
use fateloom::code::{self, build_of_mods, find_game_sites, read_game_sites};
use fateloom::hookmod;
use fateloom::folder::{self, Dump, FolderReport, SavedPick, MARKER};
use fateloom::host::{self, Host, Kind};
use fateloom::movehook::{self, Checked, Code, Verdict};
use std::collections::HashMap;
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
    (Choice::ObeliskChamber, "ObeliskChamber", "the ObeliskChamber PC port", "obeliskchamber"),
    (Choice::FefwRecomp, "fefw-recomp", "the fefw-recomp PC port", "fefw-recomp"),
    (Choice::EmblemWeave, "EmblemWeave", "EmblemWeave (it carries its own fefw-recomp)", "emblemweave"),
];
pub const EMULATORS: [(Choice, &str, &str, &str); 1] =
    [(Choice::EdenFamily, "Emulator", "Eden's Switch 2 forks: Eglantine, Lichii, Fortune's Eden, Orchid, Fritchii and others", "yuzu")];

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
        RECOMPS.iter().chain(EMULATORS.iter()).find(|c| c.0 == self).map(|c| c.3).unwrap_or("obeliskchamber")
    }
    fn from_key(v: &str) -> Choice {
        // a "ryujinx" from an older Fateloom: Ryujinx can't run the game, the Eden family is the nearest
        if v == "ryujinx" {
            return Choice::EdenFamily;
        }
        RECOMPS.iter().chain(EMULATORS.iter()).find(|c| c.3 == v).map(|c| c.0).unwrap_or_default()
    }
}

impl Settings {
    pub fn file() -> PathBuf {
        let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("fateloom.ini")));
        if let Some(p) = &beside {
            if p.is_file() || fs::OpenOptions::new().create(true).append(true).open(p).map(|_| { let _ = fs::remove_file(p); }).is_ok() {
                return p.clone();
            }
        }
        let dir = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Fateloom");
        let _ = fs::create_dir_all(&dir);
        dir.join("fateloom.ini")
    }

    pub fn load() -> Settings {
        // a first start offers the emulators first (most players); a settings file from before this choice was ObeliskChamber's
        let mut s = Settings { host: Choice::EdenFamily, ..Default::default() };
        if let Ok(t) = fs::read_to_string(Self::file()) {
            s.host = Choice::ObeliskChamber;
            for line in t.lines() {
                let Some((k, v)) = line.split_once('=') else { continue };
                let v = v.trim().to_string();
                match k.trim() {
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
        let t = format!(
            "# Fateloom settings\nplays_on = {}\nmods = {}\nromfs = {}\nromfs_patch = {}\nromfs_older = {}\nexe = {}\nsites = {}\nother_code = {}\nmod_priority = {}\n",
            self.host.key(),
            self.mods,
            self.romfs,
            self.romfs_patch,
            self.romfs_older,
            self.exe,
            self.sites,
            self.other_code,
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
            if p.is_absolute() { p.to_path_buf() } else { dir.join(p) }
        };
        let (mut section, mut mods, mut romfs, mut patch, mut prio) = (String::new(), None, None, None, None);
        for line in t.trim_start_matches('\u{feff}').lines() {
            let line = line.split([';', '#']).next().unwrap_or("").trim();
            if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = s.trim().to_ascii_lowercase();
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            if section != "fs" {
                continue;
            }
            let v = v.trim().trim_matches('"').to_string();
            match k.trim().to_ascii_lowercase().as_str() {
                "mods" => mods = Some(v),
                "romfs" => romfs = Some(v),
                "romfs_patch" => patch = Some(v),
                "mod_priority" => prio = Some(v),
                _ => {}
            }
        }
        self.mods = abs(mods.as_deref().unwrap_or("mods")).display().to_string();
        self.romfs = abs(romfs.as_deref().unwrap_or("game/romfs")).display().to_string();
        self.romfs_patch = patch.filter(|p| !p.is_empty()).map(|p| abs(&p).display().to_string()).unwrap_or_default();
        self.last_wins = prio.as_deref() == Some("last");
        // ObeliskChamber.ini, or fefw.ini of fefw-recomp / EmblemWeave (same [fs] keys)
        let fefw = ini.file_name().is_some_and(|n| n.eq_ignore_ascii_case("fefw.ini"));
        if !fefw {
            self.host = Choice::ObeliskChamber;
        } else if self.host == Choice::ObeliskChamber || self.host.is_emulator() {
            self.host = Choice::FefwRecomp;
        }
        let exe = dir.join(if fefw { "fefw.exe" } else { "ObeliskChamber.exe" });
        self.exe = if exe.is_file() { exe.display().to_string() } else { String::new() };
        self.sites.clear();
        Ok(())
    }

    /// The game program's own hook places for the code report: from the hook list the player set, else the one found beside the
    /// game's exe. The note says what was used, or why none was.
    pub fn game_sites(&self, scan: &code::Scan) -> (Vec<(u64, String, String)>, String) {
        if self.host.is_emulator() {
            return (Vec::new(), String::new());
        }
        let build = build_of_mods(scan);
        let game = Some(PathBuf::from(clean(&self.exe))).filter(|e| !e.as_os_str().is_empty()).and_then(|e| e.parent().map(Path::to_path_buf));
        let file = if !clean(&self.sites).is_empty() {
            Some(PathBuf::from(clean(&self.sites)))
        } else {
            game.as_deref().and_then(|g| find_game_sites(self.kind(), g, build.as_deref()))
        };
        let program = self.program_name();
        match file {
            None if game.is_none() => (Vec::new(), format!("{program}'s own hook places are not checked: set its exe or its hook list on the Overview.")),
            None => (Vec::new(), format!("{program}'s own hook places are not checked: no hook list was found beside its exe{}. Point to it on the Overview.",
                                         if build.is_none() { " (your mods name no game version, or more than one)" } else { "" })),
            Some(f) => match read_game_sites(&f, build.as_deref()) {
                Ok(o) if o.is_empty() => (o, format!("{} has no hook places for the game version your mods are for.", f.display())),
                Ok(o) => (o, format!("The game's own hook places: {}", f.display())),
                Err(e) => (Vec::new(), e),
            },
        }
    }

    /// What two mods' code patches do to each other or to a hook, with the player's picks (`picks` over the
    /// ones the copies were made with), and what each patch does there.
    fn code_fixes(&self, scan: &code::Scan, picks: &codefix::Picks) -> (codefix::Plan, codefix::Picks, CodeViews) {
        let root = self.mods_root();
        let mut all = codefix::saved_picks(&root);
        all.extend(picks);
        if scan.patches.is_empty() {
            return (codefix::Plan::default(), all, CodeViews::new());
        }
        let (ours, build) = (self.game_sites(scan).0, build_of_mods(scan));
        // most mods folders have no such clash: only then is the game's code read
        let plan = |game| codefix::plan(scan, &root, &ours, build.as_deref(), game, &all);
        let mut found = plan(None);
        let mut views = CodeViews::new();
        // (one mod alone can stop fefw-recomp's Set up, which only shows against the game's code)
        if !found.fixes.is_empty() || found.unseen.is_some() || self.kind() == Kind::FefwRecomp && scan.patches.len() > 1 {
            let exe = PathBuf::from(clean(&self.exe));
            let dir = exe.parent().filter(|d| !d.as_os_str().is_empty());
            let game = codefix::Original::find(&movehook::own_mains(&self.dump().roots, dir), dir.and_then(movehook::running_build).as_deref(), scan, &root);
            if game.is_some() {
                found = plan(game.as_ref());
            }
            for f in &found.fixes {
                for a in f.spots.keys() {
                    views.insert((f.mod_name.clone(), *a), codefix::view(scan, f, *a, game.as_ref()));
                }
            }
        }
        (found, all, views)
    }

    /// Whether each hook still stands where it should in the code the game will run.
    fn hook_check(&self, scan: &code::Scan) -> Result<(Vec<Checked>, Vec<String>), String> {
        if self.host.is_emulator() || scan.sites.is_empty() {
            return Ok(Default::default());
        }
        let program = self.program_name();
        let Some(dir) = Path::new(clean(&self.exe)).parent().filter(|d| !d.as_os_str().is_empty()) else {
            return Err(format!("Set {program}'s exe on the Overview to check your mods' hooks against the game's code."));
        };
        let (_, game) = movehook::game_code(dir)?.ok_or_else(|| format!("The hooks are not checked against the game's code: {program}'s Set up has not unpacked it yet."))?;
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
        if note.is_none() && !clean(&self.other_code).is_empty() && all.iter().any(|c| c.verdict == Verdict::OtherVersion) {
            note = Some("The other version's code file on the Overview is not for the version some of these hooks are made for.".into());
        }
        notes.extend(note);
        Ok((all, notes))
    }

    /// Whether the exe set is ObeliskChamber's (only it can capture code mods' table edits; the field may still hold fefw.exe).
    pub fn obelisk_exe(&self) -> bool {
        Path::new(clean(&self.exe)).file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("ObeliskChamber.exe"))
    }

    /// The program's name as players know it.
    pub fn program_name(&self) -> &'static str {
        RECOMPS.iter().chain(EMULATORS.iter()).find(|c| c.0 == self.host).map(|c| c.1).unwrap_or("the game")
    }

    pub fn out_name(&self) -> &'static str {
        if self.last_wins() { "zz-Merged" } else { "00-Merged" }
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

    /// Mods folders of emulators installed in the usual places that hold a mod with game data tables (romfs/GameData).
    pub fn find_emulator_mods(kind: Kind) -> Vec<PathBuf> {
        host::set(Host { kind, ..Default::default() });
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
            for app in ["dev.eden_emu.eden", "org.yuzu_emu.yuzu", "io.github.ryubing.Ryujinx", "org.ryujinx.Ryujinx"] {
                roots.push(PathBuf::from(&h).join(".var/app").join(app).join("data"));
            }
        }
        let names: &[&str] = match kind {
            Kind::YuzuFamily => &["eglantine", "lichii", "fritchii", "orchid", "guarana", "eden", "yuzu", "suyu", "sudachi", "citron", "torzu"],
            Kind::Ryujinx => &["Ryujinx"],
            Kind::ObeliskChamber | Kind::FefwRecomp | Kind::EmblemWeave => &[],
        };
        let mut out = Vec::new();
        // a portable yuzu-family install (a "user" folder beside the emulator) when Fateloom sits beside it
        let mut bases: Vec<PathBuf> = Vec::new();
        if kind == Kind::YuzuFamily {
            if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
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
                let has_tables = code::find_mods(&td).iter().any(|(_, d)| d.join("romfs").join("GameData").is_dir());
                if has_tables && !out.contains(&td) {
                    out.push(td);
                }
            }
        }
        out
    }

    pub fn dump(&self) -> Dump {
        let patch = (!clean(&self.romfs_patch).is_empty()).then(|| PathBuf::from(clean(&self.romfs_patch)));
        let older = (!clean(&self.romfs_older).is_empty()).then(|| PathBuf::from(clean(&self.romfs_older)));
        Dump { older, ..Dump::new(Path::new(clean(&self.romfs)), patch.as_deref()) }
    }

    pub fn mods_root(&self) -> PathBuf {
        PathBuf::from(clean(&self.mods))
    }

    /// Where code mods' edits are captured: beside the mods folder, never inside it.
    pub fn capture_dir(&self) -> PathBuf {
        self.mods_root().parent().unwrap_or(Path::new(".")).join("mod_edits_capture")
    }

    pub fn check(&self) -> Result<(), String> {
        if clean(&self.mods).is_empty() || !self.mods_root().is_dir() {
            return Err("Choose your mods folder first.".into());
        }
        let title = self.mods_root().file_name().is_some_and(|n| n.len() == 16 && n.to_string_lossy().bytes().all(|c| c.is_ascii_hexdigit()));
        if self.kind() == Kind::YuzuFamily && !title {
            return Err("Choose the game's own folder inside the emulator's mods folder: the one named by its 16-character title id.".into());
        }
        if clean(&self.romfs).is_empty() || !Path::new(clean(&self.romfs)).is_dir() {
            return Err("Choose the game's romfs folder (from your dump) first.".into());
        }
        if !clean(&self.romfs_older).is_empty() && !Path::new(clean(&self.romfs_older)).is_dir() {
            return Err("The older version's romfs folder is not there. Choose it again, or leave it empty.".into());
        }
        Ok(())
    }
}

/// One installed mod as the window lists it.
#[derive(Clone, Debug)]
pub struct ModLine {
    pub name: String,
    pub romfs_on: bool,
    pub exefs_on: bool,
    pub has_romfs: bool,
    pub dlls: Vec<String>,
    pub hooks: usize,
    pub merged_mod: bool,
}

/// A pick the player made in the window: (file, sheet, row, column) -> the chosen option (a mod's name, or "Keep both").
/// A path as typed or pasted: spaces and the quotes Explorer's "Copy as path" adds taken off.
pub fn clean(p: &str) -> &str {
    p.trim().trim_matches('"').trim()
}

pub type Picks = HashMap<(String, String, String, String), String>;

/// What each patch on a hook does: (patching mod, hooked address).
pub type CodeViews = std::collections::BTreeMap<(String, u64), codefix::View>;

pub struct ScanResult {
    pub mods: Vec<ModLine>,
    pub tables: FolderReport,
    pub code_scan: code::Scan,
    pub code: code::Report,
    pub built_in_checked: bool,
    /// Mods whose patches sit on another mod's hook, and how Fateloom's merged copies of them stand.
    /// Two mods' patches on the same code are here too.
    pub plan: codefix::Plan,
    pub code_picks: codefix::Picks,
    pub code_views: CodeViews,
    pub fix_state: Result<codefix::State, String>,
    /// The hooks against the game's code; None with why it was not looked at.
    pub hook_check: Result<(Vec<Checked>, Vec<String>), String>,
    /// Which hook list the game's own hook places came from, or why none was read.
    pub sites_note: String,
    /// None: no merged mod. Some(None): up to date. Some(Some(why)): out of date.
    pub merged: Option<Option<String>>,
    pub saved_picks: Vec<SavedPick>,
    /// Code mods' edits from an earlier capture (used in the preview when present).
    pub capture_used: bool,
    /// A code mod wants its table edits woven in and the ObeliskChamber.exe set can record them when weaving.
    pub code_wants_tables: bool,
    /// What was read of the emulator's own mod switches.
    pub host_note: String,
    /// Fateloom's hook helper in the mods folder.
    pub helper: Option<Helper>,
    /// Code mods that load before the hook helper, or would: it can't help those.
    pub before_helper: Vec<String>,
    /// Mods whose names sort ahead of the merged mod: their copies of a merged file would beat it.
    pub ahead: Vec<String>,
}

pub struct Helper {
    pub dir: PathBuf,
    /// Places two or more mods hooked while the game ran.
    pub seen: Vec<hookmod::Place>,
    pub first: hookmod::First,
    /// This Fateloom comes with another version of it.
    pub outdated: bool,
}

/// The hook helper as it is in the mods folder now.
pub fn helper(root: &Path) -> Option<Helper> {
    let dir = hookmod::find(root)?;
    let outdated = hookmod::shipped().is_ok_and(|p| fs::read(p).ok() != fs::read(dir.join("exefs").join(hookmod::DLL)).ok());
    Some(Helper { seen: hookmod::read_seen(&dir), first: hookmod::read_first(&dir), outdated, dir })
}

fn pick_fn<'a>(picks: &'a Picks, saved: &'a [SavedPick]) -> impl Fn(&str, &str, &str, &str) -> Option<String> + 'a {
    move |path: &str, sheet: &str, row: &str, what: &str| {
        picks
            .iter()
            .find(|((p, sh, r, w), _)| p.eq_ignore_ascii_case(path) && sh == sheet && r == row && w == what)
            .map(|(_, c)| c.clone())
            .or_else(|| saved.iter().rev().find(|p| p.fits(path, sheet, row, what)).map(|p| p.choice.clone()))
    }
}

fn capture_ready(s: &Settings) -> Option<PathBuf> {
    let c = s.capture_dir();
    c.join(folder::DLL_EDITS).is_file().then_some(c)
}

pub fn scan(s: &Settings, picks: &Picks, code_picks: &codefix::Picks) -> Result<ScanResult, String> {
    s.check()?;
    let host_note = s.apply_host();
    let root = s.mods_root();
    let out = s.out_name();
    let saved = folder::read_picks(&root.join(out));
    let cap = if s.kind() == Kind::ObeliskChamber { capture_ready(s) } else { None };
    let tables = folder::merge_folder(&s.dump(), &root, out, !s.last_wins(), false, cap.as_deref(), &pick_fn(picks, &saved))?;
    let code_scan = code::scan(&root);
    let (ours, sites_note) = s.game_sites(&code_scan);
    let code = code::report(&code_scan, build_of_mods(&code_scan).as_deref(), &Default::default(), &ours);
    let hook_check = s.hook_check(&code_scan);
    let (plan, code_picks, code_views) = s.code_fixes(&code_scan, code_picks);
    let fix_state = codefix::state(&code_scan, &root, &plan);
    let mut mods = Vec::new();
    for (name, d) in code::find_mods(&root) {
        let dlls = code_scan.dlls.iter().filter(|(m, _)| *m == name).map(|(_, f)| f.clone()).collect();
        let hooks = code.code_mods.iter().find(|m| m.name == name).map(|m| m.hooks.len()).unwrap_or(0);
        mods.push(ModLine {
            romfs_on: folder::part_on(&d, "romfs"),
            exefs_on: folder::part_on(&d, "exefs"),
            has_romfs: folder::has_data(&d),
            merged_mod: d.join(MARKER).is_file(),
            name,
            dlls,
            hooks,
        });
    }
    // mods that would beat the merged mod: sorting ahead of it (first wins) or after it (last wins)
    let beats = if s.last_wins() { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Less };
    let ahead: Vec<String> = mods.iter().filter(|m| !m.merged_mod && m.romfs_on && m.has_romfs && host::order_by(!s.last_wins(), if host::fefw_family() { &m.name } else { m.name.rsplit('/').next().unwrap_or(&m.name) }, out) == beats).map(|m| m.name.clone()).collect();
    let merged = root.join(out).join(MARKER).is_file().then(|| folder::changed_since_merge(&s.dump(), &root, out, !s.last_wins()));
    Ok(ScanResult { mods, tables, code_scan, code, built_in_checked: !ours.is_empty(), hook_check, plan, code_picks, code_views, fix_state, sites_note, merged, saved_picks: saved, capture_used: cap.is_some(), code_wants_tables: s.kind() == Kind::ObeliskChamber && s.obelisk_exe() && code_wants_tables(&root, out) && folder::exe_can_capture(Path::new(clean(&s.exe))), host_note, helper: helper(&root), before_helper: hookmod::before_it(&root), ahead })
}

impl ScanResult {
    /// Clashes that are still open.
    pub fn code_clashes(&self) -> usize {
        let picked = self.fix_state == Ok(codefix::State::Current);
        let open = self.plan.clashes.iter().filter(|c| c.winner.is_none() || !picked).count();
        self.code.shared_sites.len() + open + self.byte_clashes().count() + self.code.patches_over_sites.iter().filter(|x| self.code_fix(&x.patch.0, x.addr).is_none()).count()
    }

    /// Two mods on the same bytes, where Fateloom didn't compare what they write.
    pub fn byte_clashes(&self) -> impl Iterator<Item = &code::ByteClash> {
        self.code.byte_clashes.iter().filter(|c| !self.plan.compared(&c.build, &c.first.0, &c.later.0))
    }

    /// The fix in place for a mod's patch on this hook.
    pub fn code_fix(&self, patcher: &str, addr: u64) -> Option<&codefix::Fix> {
        self.plan.fixes.iter().find(|f| (f.nothing_left && !host::switches_files_off() || self.fix_state == Ok(codefix::State::Current)) && f.blocked.is_none() && f.mod_name == patcher && f.spots.contains_key(&addr))
    }
}

pub struct MergeResult {
    /// What was done about patches on other mods' hooks.
    pub code_fix: Result<Option<String>, String>,
    pub report: FolderReport,
    pub captured: bool,
    pub capture_error: Option<String>,
}

/// True when a switched-on code mod with a DLL wants its table edits woven in (they are only known after a capture).
pub fn code_wants_tables(root: &Path, out: &str) -> bool {
    code::find_mods(root).iter().any(|(n, d)| {
        n != out && folder::part_on(d, "exefs") && folder::merge_tables_on(d) && fs::read_dir(d.join("exefs")).map(|rd| rd.flatten().any(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("dll")))).unwrap_or(false)
    })
}

/// Captures code mods' table edits first when the game's exe is set and a code mod wants its tables merged, then writes the
/// merged mod.
pub fn merge(s: &Settings, picks: &Picks, code_picks: &codefix::Picks) -> Result<MergeResult, String> {
    s.check()?;
    s.apply_host();
    let root = s.mods_root();
    let out = s.out_name();
    folder::adopt_other_name(&root, out)?;
    let saved = folder::read_picks(&root.join(out));
    let code_wanted = code_wants_tables(&root, out);
    let (mut captured, mut capture_error) = (false, None);
    if code_wanted && s.kind() == Kind::ObeliskChamber && s.obelisk_exe() {
        let exe = PathBuf::from(clean(&s.exe));
        let run_dir = exe.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        match folder::capture(&exe, &run_dir, &s.capture_dir()) {
            Ok(()) => captured = true,
            Err(e) => capture_error = Some(e),
        }
    }
    let cap = if captured { Some(s.capture_dir()) } else { None };
    let report = folder::merge_folder(&s.dump(), &root, out, !s.last_wins(), true, cap.as_deref(), &pick_fn(picks, &saved))?;
    Ok(MergeResult { report, captured, capture_error, code_fix: fix_code(s, code_picks) })
}

/// Writes (or takes away) the merged copies of mods whose patches sit on another mod's hook. What was done, or None for nothing.
pub fn fix_code(s: &Settings, picks: &codefix::Picks) -> Result<Option<String>, String> {
    s.apply_host();
    let root = s.mods_root();
    let scan = code::scan(&root);
    let plan = s.code_fixes(&scan, picks).0;
    match codefix::state(&scan, &root, &plan)? {
        codefix::State::None | codefix::State::Current => return Ok(None),
        codefix::State::Needed | codefix::State::Outdated => {}
    }
    Ok(Some(match codefix::write(&scan, &root, &plan)? {
        codefix::State::Current => {
            let names: Vec<&str> = plan.fixes.iter().filter(|f| f.blocked.is_none() && (!f.nothing_left || host::switches_files_off())).map(|f| f.mod_name.as_str()).collect();
            let mut did = Vec::new();
            if !names.is_empty() {
                did.push(format!("a merged copy of the code patches of {}{}", names.join(", "), if host::switches_files_off() { " (their own patch files are switched off)" } else { "" }));
            }
            let won = plan.clashes.iter().filter(|c| c.winner.is_some()).count();
            if won > 0 {
                did.push(format!("the winner's code at {won} place{}", if won == 1 { "" } else { "s" }));
            }
            format!("Wrote {}. {}", did.join(" and "), host::after_code_change())
        }
        _ => format!("Took away the merged copies of code patches: nothing needs them any more. {}", host::after_code_change()),
    }))
}

/// Deletes the merged copies of code patches, only when a folder carries Fateloom's marker. False when there is none.
pub fn remove_copies(s: &Settings) -> Result<bool, String> {
    codefix::remove_all(&s.mods_root())
}

/// Deletes the merged mod, only when it carries Fateloom's marker. Your own mods are never touched.
pub fn remove(s: &Settings) -> Result<String, String> {
    let dir = s.mods_root().join(s.out_name());
    if !dir.join(MARKER).is_file() {
        return Err(format!("{} is not a merged mod made by Fateloom; nothing removed", dir.display()));
    }
    fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let had_copies = remove_copies(s)?;
    Ok(format!("Removed {}{}", dir.display(), if had_copies { format!(" and the merged copies of code patches. {}", host::after_code_change()) } else { String::new() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_ini_fills_the_folders() {
        let dir = std::env::temp_dir().join(format!("fateloom_ini_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("ObeliskChamber.ini"), "\u{feff}[gfx]\nmods = no\n[fs]\nromfs = C:/dump/romfs ; base\nmod_priority = last\n").unwrap();
        let mut s = Settings::default();
        s.from_game_ini(&dir.join("ObeliskChamber.ini")).unwrap();
        assert_eq!(PathBuf::from(&s.mods), dir.join("mods"));
        assert!(s.romfs.ends_with("romfs") && s.last_wins && s.romfs_patch.is_empty());
        assert_eq!(s.out_name(), "zz-Merged");
        let _ = fs::remove_dir_all(&dir);
    }
}
