//! A whole mods folder: every changed data table, including one-mod changes, and the texts, menu layouts and other files mods
//! share (assets.rs), written as one more mod (`00-Merged` by default) that wins over the others because its name sorts first. The mods themselves are never changed.
//!
//! Order follows the program the player plays on (host.rs): the mod that would win a data file there is the winner of each
//! conflict unless the player picks another. All mods' copies of a table are merged at once (merge.rs).
//! A table without an original in the dump can't be merged: the report names the mod whose copy the game uses.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::{assets, families};
use crate::code::find_mods;
use crate::copies::{copy_with_reader, Ext, NO_CHANGE};
use crate::merge::{merge_tables, Conflict};
use crate::sheet::{Body, Sheets};
use crate::table::Table;

#[path = "order/scan.rs"]
mod scan;
pub use scan::{merge_one, scan_looks};

/// Written into the output folder so a later run knows the folder is the merger's own and may replace what is in it.
// the name ObeliskChamber's runtime looks for (runtime/src/services/mods_dll.cpp); kept as it was when Fateloom lived there
pub const MARKER: &str = "merged_by_obelisk_modmerge.txt";

/// The list the game reads in a merged mod (runtime services_api.h): DLL edits already in its files, which the game then skips.
pub const DLL_EDITS: &str = "dll_edits.tsv";

/// One code mod's edit of one file from a capture run (`ObeliskChamber.exe --capture-edits <folder>`, `<folder>/dll_edits.tsv`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DllEdit {
    /// Position in the order the game runs the edits.
    pub order: usize,
    pub folder: String,
    pub dll: String,
    pub fingerprint: String,
    /// Image path in lower case ("/gamedata/assettable.bin").
    pub key: String,
    /// The capture ran the edit twice and got the same file (false: the list says "changes", a random or counting edit, or says
    /// nothing, a list from a game build that did not check).
    pub steady: bool,
}

impl DllEdit {
    /// This edit's copy of the file in the capture folder, if it is there.
    pub fn copy(&self, capture: &Path) -> Option<PathBuf> {
        find_ci(&capture.join(&self.folder).join(&self.dll).join("romfs"), self.key.trim_start_matches('/'))
    }
}

/// Why the mod's DLL is no longer the one that was recorded.
fn dll_changed(mods_root: &Path, e: &DllEdit) -> Option<&'static str> {
    let gone = Some("its DLL is gone since the recording, so record it again");
    let Some(dir) = mod_dir_named(mods_root, &e.folder) else { return gone };
    let on = dir.join("exefs").join(&e.dll);
    let off = on.with_file_name(format!("{}{}", e.dll, crate::codefix::OFF));
    match [on, off].iter().find_map(|p| fs::read(p).ok()) {
        None => gone,
        Some(b) if dll_fingerprint(&b).eq_ignore_ascii_case(&e.fingerprint) => None,
        Some(_) => Some("its DLL changed since the recording, so record it again"),
    }
}

/// Reads a capture run's list.
pub fn read_dll_edits(dir: &Path) -> Result<Vec<DllEdit>, String> {
    let p = dir.join(DLL_EDITS);
    let t = fs::read_to_string(&p).map_err(|e| format!("{}: {e} (run ObeliskChamber.exe --capture-edits first)", p.display()))?;
    let mut out = Vec::new();
    for line in t.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let c: Vec<&str> = line.trim_end_matches('\r').split('\t').collect();
        if c.len() < 5 {
            return Err(format!("{}: a line is not \"order, mod folder, DLL, fingerprint, path\": {line}", p.display()));
        }
        let order = c[0].parse().map_err(|_| format!("{}: bad order in {line}", p.display()))?;
        out.push(DllEdit { order, folder: c[1].into(), dll: c[2].into(), fingerprint: c[3].into(), key: c[4].to_ascii_lowercase(), steady: c.get(5) == Some(&"steady") });
    }
    Ok(out)
}

/// The fingerprint the game compares (runtime mods_dll.cpp dll_fingerprint): FNV-1a 64 over the DLL's bytes, 16 hex digits.
pub fn dll_fingerprint(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

#[derive(Debug)]
pub enum Outcome {
    /// Merged: where mods disagree, and what was used.
    Merged { conflicts: Vec<Conflict> },
    /// Not merged: why, and the mod whose copy the game uses.
    WholeFile { why: String, used: String },
    /// These mods take the file out of the game (romfs_ext .stub), so no mod's copy counts.
    Removed { by: Vec<String> },
}

#[derive(Debug)]
pub struct FileClash {
    /// Path inside romfs/, using the game's spelling when available.
    pub path: String,
    /// Sources, winner first. Identical tables count as one source.
    pub mods: Vec<String>,
    pub outcome: Outcome,
}

#[derive(Debug, Default)]
pub struct FolderReport {
    /// False when an incompatible capture was ignored during a preview.
    pub capture_used: bool,
    pub mods: Vec<String>,
    pub files: Vec<FileClash>,
    /// Files written into the output mod.
    pub written: Vec<PathBuf>,
    /// Checked changes per file, including columns with no conflict.
    pub changes: BTreeMap<String, Vec<crate::check::Change>>,
    /// Code mods' captured file edits that were left out of the merge, so the game runs them itself at each start on top of the
    /// merged file: (mod folder, file, why). Why: its mod.ini says `merge_tables = off`; the edit gave a different file on a second
    /// run; or the code mods' edits of the file build on each other.
    pub kept_live: Vec<(String, String, String)>,
    /// (mod, file) for each copy made for the game version before the update: only the mod's own changes went into the merge.
    pub older: Vec<(String, String)>,
    /// What the player should know about a mod's part in the merge, in words.
    pub notes: Vec<String>,
    pub look_warnings: Vec<crate::order::looks::Reach>,
    /// Enabled folders which would beat the output. One preview warning per mod.
    pub order_blockers: BTreeMap<String, String>,
    pub trials: crate::order::trials::Trials,
    pub look_notes: Vec<crate::order::looks::Note>,
    pub look_details: Vec<crate::order::looks::Note>,
    pub(crate) look_original_warnings: Vec<crate::order::looks::Reach>,
}

/// The game's own RomFS from the dump: the update's folder first when the dump holds only its changed files ([fs] romfs_patch),
/// then the base ([fs] romfs). A file's original is the first copy found.
#[derive(Debug, Clone)]
pub struct Dump {
    pub roots: Vec<PathBuf>,
    /// The RomFS of the game version before the update, when the player gave one.
    pub older: Option<PathBuf>,
}

impl Dump {
    pub fn new(romfs: &Path, patch: Option<&Path>) -> Dump {
        Dump { roots: patch.into_iter().map(Path::to_path_buf).chain(std::iter::once(romfs.to_path_buf())).collect(), older: None }
    }
    /// The file as it was before the update, for mods made for that version: from the folder the player gave, else, where the
    /// update holds only its changed files, the base's copy.
    pub fn older_copy(&self, rel: &str) -> Option<PathBuf> {
        if let Some(o) = &self.older {
            return find_ci(o, rel);
        }
        let (base, update) = self.roots.split_last()?;
        update.iter().find_map(|r| find_ci(r, rel)).and_then(|_| find_ci(base, rel))
    }
    pub fn one(romfs: &Path) -> Dump {
        Dump::new(romfs, None)
    }
    pub fn find(&self, rel: &str) -> Option<PathBuf> {
        self.roots.iter().find_map(|r| find_ci(r, rel))
    }
    /// The path as the dump spells it, or as given.
    pub fn spell(&self, rel: &str) -> String {
        self.roots
            .iter()
            .find_map(|root| {
                // On Windows even a wrong-case join exists. Read the directory entries.
                let mut at = root.clone();
                for part in rel.split('/') {
                    let mut matches: Vec<_> =
                        fs::read_dir(&at).ok()?.flatten().filter(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part)).collect();
                    matches.sort_by_key(|e| e.file_name() != part);
                    at = matches.first()?.path();
                }
                Some(at.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/"))
            })
            .unwrap_or_else(|| rel.to_string())
    }
}

/// A part's switch in the mod's mod.ini (`romfs = on|off`, `exefs = on|off`), as the runtime reads it: missing means on.
/// An emulator never reads mod.ini; its own list of switched-off mods turns the whole mod off (`host`).
pub fn part_on(dir: &Path, part: &str) -> bool {
    if crate::host::is_off(dir) && !part.eq_ignore_ascii_case("merge_tables") {
        return false;
    }
    if !crate::host::reads_mod_ini() {
        return true;
    }
    // ObeliskChamber common.cpp:482-536. Missing means on. An unreadable
    // file turns both parts off. Strip ASCII whitespace and one quote pair.
    let b = match fs::read(dir.join("mod.ini")) {
        Ok(b) => b,
        Err(e) => return e.kind() == std::io::ErrorKind::NotFound,
    };
    let mut on = true;
    for line in String::from_utf8_lossy(&b).trim_start_matches('\u{feff}').lines() {
        let line = line.split(['#', ';']).next().unwrap_or("");
        let line: String = line.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        let Some((k, v)) = line.split_once('=') else { continue };
        if k.eq_ignore_ascii_case(part) {
            let v = v.strip_prefix('"').and_then(|v| v.strip_suffix('"')).or_else(|| v.strip_prefix('\'').and_then(|v| v.strip_suffix('\''))).unwrap_or(v);
            on = !matches!(v.to_ascii_lowercase().as_str(), "off" | "0" | "false" | "no");
        }
    }
    on
}

/// Source lines are annotations. The order, labels and even empty groups count.
fn same_rows(a: &Table, b: &Table) -> bool {
    fn normalized(t: &Table) -> Option<Sheets> {
        let mut s = Sheets::read(t).ok()?;
        for sheet in &mut s.sheets {
            match &mut sheet.body {
                Body::Rows(rs) => rs.iter_mut().for_each(|r| r.line = 0),
                Body::Groups(gs) => {
                    for g in gs {
                        g.line = 0;
                        g.rows.iter_mut().for_each(|r| r.line = 0);
                    }
                }
            }
        }
        Some(s)
    }
    match (normalized(a), normalized(b)) {
        (Some(a), Some(b)) => a == b,
        _ => a.write() == b.write(),
    }
}

/// A code mod's `merge_tables = off` in its mod.ini: its table edits are never put into the merged mod, the game runs them at each
/// start as without a merge (for a mod whose edits differ from start to start, or depend on other mods' rows). Its hooks and
/// patches are still part of the code report. Missing means on.
pub fn merge_tables_on(dir: &Path) -> bool {
    part_on(dir, "merge_tables")
}

/// The folder of the mod a capture list names (the runtime writes the mod folder's own name).
fn mod_dir_named(mods_root: &Path, folder: &str) -> Option<PathBuf> {
    find_mods(mods_root).into_iter().find(|(n, d)| n.eq_ignore_ascii_case(folder) || d.file_name().is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case(folder))).map(|(_, d)| d)
}

/// The mod holds data files the merge looks at.
pub fn has_data(dir: &Path) -> bool {
    dir.join("romfs").is_dir() || (crate::host::reads_romfs_ext() && (dir.join("romfs_ext").is_dir() || dir.join("romfslite").is_dir()))
}

fn romfs_on(dir: &Path) -> bool {
    part_on(dir, "romfs")
}

fn manifest_overlay(kind: crate::host::Kind, dir: &Path) -> bool {
    kind == crate::host::Kind::EmblemWeave && ["emblemweave.json", "plugin.json"].iter().any(|p| dir.join(p).is_file())
}

/// What goes into a file of the merged mod. Models and sound are copied from where they are.
enum Content {
    Bytes(Vec<u8>),
    File(PathBuf),
}

impl Content {
    fn read(&self) -> Result<std::borrow::Cow<'_, [u8]>, String> {
        Ok(match self {
            Content::Bytes(b) => b.into(),
            Content::File(p) => fs::read(p).map_err(|e| format!("Can't read {}. {e}", p.display()))?.into(),
        })
    }
}

/// One file of the merged mod and the mods behind it, for the checks every written file needs.
struct Place {
    lower: String,
    path: String,
    /// Mods with a copy, in winning order.
    part: Vec<usize>,
    /// Mods left out for their version that still have a copy or a patch of it.
    outside_file: Option<usize>,
    outside_patch: Option<usize>,
    /// The left-out mod whose copy the game would use.
    replaced: Option<usize>,
    every: Vec<String>,
}

/// Snapshot first, use only matching bytes, then check again after staging.
#[derive(Default)]
struct Snapshot {
    lines: Vec<String>,
    hashes: BTreeMap<PathBuf, String>,
}

impl Snapshot {
    fn read(&self, p: &Path) -> Result<Vec<u8>, String> {
        let bytes = fs::read(p).map_err(|e| format!("Can't read {}. {e}", p.display()))?;
        if self.hashes.get(p).is_none_or(|h| *h != dll_fingerprint(&bytes)) {
            return Err(format!("{} changed during the merge. Finish installing your mods and try again.", p.display()));
        }
        Ok(bytes)
    }
}

fn style_list(path: &str) -> Option<String> {
    if assets::kind(path) != Some(assets::Kind::Text) { return None; }
    let (msg, rest) = path.split_once('/')?;
    let (language, _) = rest.split_once('/')?;
    msg.eq_ignore_ascii_case("Msg").then(|| format!("{msg}/{language}/Msg.msbp"))
}

const GAME_FOLDERS: &[&str] = &["Animation", "Character", "Effect", "Font", "Graphics", "Layout", "Map", "Movie", "Msg", "Path", "Script", "Shaders", "Sound", "UI"];

/// Files Fateloom merges by what is in them.
fn merged_kind(path: &str) -> bool {
    assets::kind(path).is_none() || assets::mergeable(path)
}

/// Lines in merge_inputs.txt. Hash every table, text and layout (even unchanged ones),
/// data patch and original. Large unrelated assets use size and time.
pub fn merge_state(dump_romfs: &Dump, mods_root: &Path, out_name: &str, merged: &[String], first_wins: bool) -> Vec<String> {
    snapshot(dump_romfs, mods_root, out_name, merged, first_wins).lines
}

fn snapshot(dump_romfs: &Dump, mods_root: &Path, out_name: &str, merged: &[String], first_wins: bool) -> Snapshot {
    snapshot_with_game(dump_romfs, mods_root, out_name, merged, first_wins, &crate::version::Game::read(Some(dump_romfs), None))
}

fn snapshot_with_game(dump_romfs: &Dump, mods_root: &Path, out_name: &str, merged: &[String], first_wins: bool, game: &crate::version::Game) -> Snapshot {
    let mut hashes = BTreeMap::new();
    let mut content =
        |p: PathBuf| hashes.entry(p.clone()).or_insert_with(|| fs::read(p).map(|b| dll_fingerprint(&b)).unwrap_or_else(|_| "missing".into())).clone();
    // which program's rules and which mod wins: a change of either changes every default
    let mut out = vec!["table-rules\t6".to_owned(), format!("program\t{:?}", crate::host::kind()), format!("order\t{}", if first_wins { "first" } else { "last" })];
    out.push(format!("version\t{}\t{}\t{}\t{}", game.tables.label(), game.build_id.as_deref().unwrap_or("-"), game.both_dumps, game.compare));
    let meta = |p: &Path| -> String {
        fs::metadata(p)
            .map(|m| {
                let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
                format!("{} {}", m.len(), t)
            })
            .unwrap_or_else(|_| "missing".into())
    };
    for (name, d) in find_mods(mods_root) {
        // (a merged mod under another name is never an input: it holds the other mods' rows already)
        if name == out_name || d.join(MARKER).is_file() {
            continue;
        }
        let (r, e) = (part_on(&d, "romfs"), part_on(&d, "exefs"));
        out.push(format!("mod\t{name}\tromfs={}\texefs={}", if r { "on" } else { "off" }, if e { "on" } else { "off" }));
        if r && d.join("romfs").is_dir() {
            let mut files = Vec::new();
            files_below(&d.join("romfs"), "", &mut files);
            for f in files {
                // every table, text and layout is compared by what it holds (a copy tool can keep size and time); the rest,
                // which can be gigabytes of models and sound, by size and time
                let p = d.join("romfs").join(&f);
                let what = if merged_kind(&f) { format!("content {}", content(p)) } else { meta(&p) };
                out.push(format!("file\t{name}\t{f}\t{what}"));
            }
        }
        if r && crate::host::kind() == crate::host::Kind::EmblemWeave {
            for file in ["emblemweave.json", "plugin.json"] {
                let p = d.join(file);
                if p.is_file() { out.push(format!("manifest\t{name}\t{file}\t{}", content(p))); }
            }
        }
        if r && crate::host::reads_romfs_ext() {
            let lite = d.join("romfslite");
            let mut files = Vec::new();
            files_below(&lite, "", &mut files);
            for f in files {
                let p = lite.join(&f);
                let what = if merged_kind(&f) { content(p) } else { meta(&p) };
                out.push(format!("lite\t{name}\t{f}\t{what}"));
            }
            let ext = d.join("romfs_ext");
            let mut files = Vec::new();
            files_below(&ext, "", &mut files);
            for f in files {
                let low = f.to_ascii_lowercase();
                if low.ends_with(".stub") {
                    out.push(format!("ext\t{name}\t{f}\tremoved"));
                } else if low.ends_with(".ips") {
                    out.push(format!("ext\t{name}\t{f}\t{}", content(ext.join(&f))));
                }
            }
        }
        let ex = d.join("exefs");
        if e && ex.is_dir() {
            let mut files = Vec::new();
            files_below(&ex, "", &mut files);
            crate::version::record_code(&mut out, &name, &ex, &files);
            // Fateloom's own switches change a name, never the mod. The
            // merged DLL mod must not make the tables look out of date.
            let mut named: BTreeMap<String, &String> = BTreeMap::new();
            for f in &files {
                let on = f.strip_suffix(crate::codefix::OFF);
                if on.is_none() || !files.iter().any(|o| Some(o.as_str()) == on) {
                    named.insert(on.unwrap_or(f).to_owned(), f);
                }
            }
            if named.keys().any(|f| f.to_ascii_lowercase().ends_with(".dll")) {
                let mut all = Vec::new();
                for (on, f) in &named {
                    all.extend_from_slice(on.as_bytes());
                    all.extend(fs::read(ex.join(f)).unwrap_or_default());
                }
                if let Ok(rd) = fs::read_dir(&d) {
                    // the settings files beside mod.ini, whatever they are called (ini, json, txt, cfg...): any small file but a log
                    let mut inis: Vec<PathBuf> = rd
                        .flatten()
                        .map(|x| x.path())
                        .filter(|p| p.is_file() && !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("log")) && fs::metadata(p).map(|m| m.len() <= 1 << 20).unwrap_or(false))
                        .collect();
                    inis.sort();
                    for p in inis {
                        all.extend(fs::read(&p).unwrap_or_default());
                    }
                }
                out.push(format!("code\t{name}\t{}", dll_fingerprint(&all)));
            }
        }
    }
    if let Some(d) = &dump_romfs.older {
        out.push(format!("older-romfs\t{}", d.display()));
    }
    let inputs: std::collections::BTreeSet<String> = out
        .iter()
        .filter_map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            let f = c.get(2)?.to_ascii_lowercase();
            match c[0] {
                "file" | "lite" => Some(f),
                "ext" => f.strip_suffix(".ips").map(String::from),
                _ => None,
            }
        })
        .collect();
    let mut tables = Vec::new();
    for folder in GAME_FOLDERS {
        if inputs.iter().any(|f| f.split_once('/').is_some_and(|(top, _)| top.eq_ignore_ascii_case(folder))) && dump_romfs.find(folder).is_none() {
            out.push(format!("missing-folder\t{folder}"));
        }
    }
    for f in inputs {
        if merged_kind(&f) {
            if let Some(list) = style_list(&f) { tables.push(list.to_ascii_lowercase()); }
            tables.push(f);
        } else {
            let stamp = dump_romfs.find(&f).map(|p| meta(&p)).unwrap_or_else(|| "missing".into());
            out.push(format!("asset\t{f}\t{stamp}"));
        }
    }
    tables.extend(merged.iter().map(|p| p.to_ascii_lowercase()));
    // A sibling can change the order of a sheet without any mod editing it.
    let siblings: Vec<_> = tables.iter().filter(|p| assets::kind(p).is_none()).flat_map(|p| crate::order::siblings(p).map(|(_,p)|p))
        .filter(|p| dump_romfs.find(p).is_some()).collect();
    tables.extend(siblings);
    tables.sort();
    tables.dedup();
    for f in tables {
        let path = dump_romfs.spell(&f);
        out.push(format!("dump\t{path}\t{}", dump_romfs.find(&path).map(&mut content).unwrap_or_else(|| "missing".into())));
        if let Some(p) = dump_romfs.older_copy(&path) {
            out.push(format!("older\t{path}\t{}", content(p)));
        }
    }
    out.sort();
    Snapshot { lines: out, hashes }
}

pub(crate) fn output_state(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for dir in ["romfs", "romfs_ext"] {
        let mut files = Vec::new();
        files_below(&root.join(dir), "", &mut files);
        for f in files {
            let hash = fs::read(root.join(dir).join(&f)).map(|b| dll_fingerprint(&b)).unwrap_or_else(|_| "missing".into());
            out.push(format!("output\t{dir}/{f}\t{hash}"));
        }
    }
    out.sort();
    out
}

fn sidecars(dir: &Path) -> Vec<String> {
    [PICKS, DLL_EDITS]
        .into_iter()
        .map(|name| {
            let hash = fs::read(dir.join(name)).map(|b| dll_fingerprint(&b)).unwrap_or_else(|_| "absent".into());
            format!("output\t{name}\t{hash}")
        })
        .collect()
}

fn output_off(dir: &Path) -> bool {
    !romfs_on(dir) || (crate::host::skips_prefixed() && dir.file_name().is_some_and(|n| n.to_string_lossy().starts_with(['-', '_', '.'])))
}

/// Written into the merged mod: what it was made from, and the picks it used.
pub const INPUTS: &str = "merge_inputs.txt";
pub const PICKS: &str = "picks.tsv";

/// None when the merged mod `out_name` was made from the mods as they are now; else what changed, in words. A folder without a
/// record (never merged, or made before records) counts as changed.
pub fn changed_since_merge(dump_romfs: &Dump, mods_root: &Path, out_name: &str, first_wins: bool) -> Option<String> {
    let out_root = mods_root.join(out_name);
    if output_off(&out_root) {
        return Some(format!("{out_name} is switched off. Switch it on before merging."));
    }
    if !out_root.join(MARKER).is_file() {
        return Some(format!("{out_name} is missing its marker"));
    }
    let Ok(old) = fs::read_to_string(out_root.join(INPUTS)) else { return Some("no record of what the merge was made from".into()) };
    let old: Vec<&str> = old.lines().filter(|l| !l.starts_with('#') && !l.starts_with("capture\t")).collect();
    if !old.iter().any(|l| l.starts_with("program\t")) {
        return Some("it was made by an earlier Fateloom version".into());
    }
    let merged: Vec<String> = old.iter().filter_map(|l| l.strip_prefix("dump\t")).map(|l| l.split('\t').next().unwrap_or("").to_string()).collect();
    let mut now = merge_state(dump_romfs, mods_root, out_name, &merged, first_wins);
    now.extend(output_state(&out_root));
    now.extend(sidecars(&out_root));
    let now_set: std::collections::BTreeSet<&str> = now.iter().map(String::as_str).collect();
    let old_set: std::collections::BTreeSet<&str> = old.iter().copied().collect();
    let say = |l: &str, gone: bool| -> String {
        // a line cut short (a hand edit, a write that stopped) still reads: the missing name is empty
        let mut c: Vec<&str> = l.split('\t').collect();
        c.resize(c.len().max(2), "");
        match (c[0], gone) {
            ("mod", true) => format!("{} was switched or removed", c[1]),
            ("mod", false) => format!("{} was added or switched ({}, {})", c[1], c.get(2).unwrap_or(&""), c.get(3).unwrap_or(&"")),
            ("code", _) => format!("{}'s code mod or its settings changed", c[1]),
            ("file", _) => format!("{}'s file {} changed", c[1], c.get(2).unwrap_or(&"")),
            ("ext", _) => format!("{}'s romfs_ext file {} changed", c[1], c.get(2).unwrap_or(&"")),
            ("older", _) => format!("the game's {} or its older version changed", c[1]),
            ("older-romfs", _) => "the folder set for the older game version changed".to_string(),
            ("output", _) => format!("the merged file {} changed or is missing", c[1]),
            ("dump" | "asset", _) => format!("the game's {} changed", c[1]),
            ("missing-folder", _) => format!("the game’s {} folder changed", c[1]),
            ("order", _) => "the setting for which mod wins a file changed".to_string(),
            ("table-rules", _) => "the merge rules changed".into(),
            ("manifest", _) | ("lite", _) => format!("{}'s {} changed", c[1], c.get(2).unwrap_or(&"")),
            ("version", _) => "the game version or the files available to check it changed".into(),
            ("mod-version", _) => format!("{}'s code files changed", c[1]),
            ("program", _) => "the program you play on changed".to_string(),
            _ => l.to_string(),
        }
    };
    if let Some(l) = old_set.difference(&now_set).next() {
        return Some(say(l, true));
    }
    now_set.difference(&old_set).next().map(|l| say(l, false))
}

/// A pick a merged mod was made with: in file `path`, sheet `sheet`, the conflict on `row` / `what` goes to `choice` (a mod's
/// name, or merge::KEEP_ALL). A pick whose choice is not among a conflict's mods (that mod is off now) is not used, and kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedPick {
    pub path: String,
    pub sheet: String,
    pub row: String,
    pub what: String,
    pub choice: String,
}

/// The first disputed member can change when a mod is updated or switched off.
/// Keep the row distinct for independently disputed colours.
pub type PickKey<'a> = (String, &'a str, &'a str, &'a str);

pub fn pick_key<'a>(path: &str, sheet: &'a str, row: &'a str, what: &'a str) -> PickKey<'a> {
    let path = if sheet == assets::FILES { assets::family(path) } else { path.to_ascii_lowercase() };
    (path, sheet, row, what)
}

pub fn pick_lookup<'a>(picks: impl IntoIterator<Item = &'a SavedPick>) -> impl Fn(&str, &str, &str, &str) -> Option<String> + 'a {
    let index: std::collections::HashMap<_, _> = picks.into_iter().map(|p| (p.key(), &p.choice)).collect();
    move |path, sheet, row, what| index.get(&pick_key(path, sheet, row, what)).cloned().cloned()
}

impl FolderReport {
    pub fn conflicts(&self) -> std::collections::HashMap<PickKey<'_>, &Conflict> {
        let mut all = std::collections::HashMap::new();
        for f in &self.files {
            if let Outcome::Merged { conflicts } = &f.outcome {
                for c in conflicts {
                    all.insert(pick_key(&f.path, &c.sheet, &c.row, &c.what), c);
                }
            }
        }
        all
    }

    pub fn donors(&self) -> std::collections::HashSet<(PickKey<'_>, &str)> {
        self.changes.iter().flat_map(|(path, edits)| edits.iter().map(move |e| {
            (pick_key(path, &e.sheet, &e.row, &e.what), e.by.as_str())
        })).collect()
    }
}

impl SavedPick {
    pub fn key(&self) -> PickKey<'_> {
        pick_key(&self.path, &self.sheet, &self.row, &self.what)
    }

    pub fn fits(&self, path: &str, sheet: &str, row: &str, what: &str) -> bool {
        self.sheet == sheet && self.row == row && self.what == what && assets::same_place(&self.path, path, sheet)
    }
}

/// The first line of a picks file this version writes; files without it (made by Fateloom 0.1 test builds, A/B picks) are
/// not read.
const PICKS_HEAD: &str = "# Fateloom picks 2: file, sheet, row, column, chosen (kept when the merge is made again)";

/// A field of picks.tsv: tabs, line breaks and backslashes in names written as \t, \n, \\.
fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "\\r")
}

fn unesc(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(o) => out.push(o),
            None => out.push('\\'),
        }
    }
    out
}

pub fn pick_line(p: &SavedPick) -> String {
    format!("{}\t{}\t{}\t{}\t{}\n", esc(&p.path), esc(&p.sheet), esc(&p.row), esc(&p.what), esc(&p.choice))
}

pub fn write_picks(out_root: &Path, picks: &[SavedPick]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    let last: Vec<_> = picks.iter().rev().filter(|p| seen.insert(p.key())).collect();
    let mut text = format!("{PICKS_HEAD}\n");
    for p in last.into_iter().rev() {
        text += &pick_line(p);
    }
    fs::write(out_root.join(PICKS), text).map_err(|e| format!("Cannot save choices to {}. {e}", out_root.join(PICKS).display()))
}

pub fn read_picks(out_root: &Path) -> Vec<SavedPick> {
    // The app can ask for the standard name before it adopts a launcher rename.
    if let (Some(root), Some(name @ ("00-Merged" | "zz-Merged"))) =
        (out_root.parent(), out_root.file_name().and_then(|s| s.to_str())) {
        return crate::own::picks(root, &previous_output(root, name));
    }
    read_picks_file(out_root)
}

pub(crate) fn read_picks_file(out_root: &Path) -> Vec<SavedPick> {
    let Ok(t) = fs::read_to_string(out_root.join(PICKS)) else { return Vec::new() };
    if t.lines().next() != Some(PICKS_HEAD) {
        return Vec::new();
    }
    t.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let c: Vec<String> = l.trim_end_matches('\r').split('\t').map(unesc).collect();
            if c.len() != 5 {
                return None;
            }
            Some(SavedPick { path: c[0].clone(), sheet: c[1].clone(), row: c[2].clone(), what: c[3].clone(), choice: c[4].clone() })
        })
        .collect()
}

/// Mods in a folder named by a DLC's ID or another game's (`find_mods` leaves them out).
fn other_titles(mods_root: &Path) -> Vec<String> {
    fn walk(d: &Path, name: &str, depth: u32, below: bool, out: &mut Vec<String>) {
        if depth > 0 && ["romfs", "romfslite", "romfs_ext", "exefs"].iter().any(|k| d.join(k).is_dir()) {
            if below {
                out.push(name.to_string());
            }
            return;
        }
        if depth >= crate::host::mod_depth() {
            return;
        }
        let Ok(rd) = fs::read_dir(d) else { return };
        for e in rd.flatten().filter(|e| e.path().is_dir()) {
            let s = e.file_name().to_string_lossy().into_owned();
            if s.starts_with(['-', '_', '.']) {
                continue;
            }
            let n = if name.is_empty() { s.clone() } else { format!("{name}/{s}") };
            walk(&e.path(), &n, depth + 1, below || crate::host::other_title(&s), out);
        }
    }
    let mut out = Vec::new();
    if crate::host::loads_code_mods() {
        walk(mods_root, "", 0, false, &mut out);
    }
    out.sort();
    out
}

/// A mod's name as the load order sorts it: inside a title ID folder, its own name.
fn order_name(name: &str) -> &str {
    let parts: Vec<&str> = name.split('/').collect();
    match parts.iter().rposition(|p| p.len() == 16 && p.bytes().all(|c| c.is_ascii_hexdigit())) {
        Some(i) if i + 1 < parts.len() => &name[name.len() - parts[i + 1..].join("/").len()..],
        _ => name,
    }
}

pub(crate) fn files_below(d: &Path, rel: &str, out: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(d) else { return };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() { n.clone() } else { format!("{rel}/{n}") };
        if e.path().is_dir() {
            files_below(&e.path(), &r, out);
        } else {
            out.push(r);
        }
    }
}

/// Compare large shared assets without retaining them in memory.
pub(crate) fn same_file(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let (mut x, mut y) = (fs::File::open(a)?, fs::File::open(b)?);
    let mut remaining = x.metadata()?.len();
    if remaining != y.metadata()?.len() {
        return Ok(false);
    }
    let (mut left, mut right) = (vec![0; 65536], vec![0; 65536]);
    while remaining != 0 {
        let n = remaining.min(left.len() as u64) as usize;
        x.read_exact(&mut left[..n])?;
        y.read_exact(&mut right[..n])?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
        remaining -= n as u64;
    }
    Ok(true)
}

/// The path with links and `..` resolved as far as it exists, and the rest (folders not made yet) added as written.
fn canon(p: &Path) -> Option<PathBuf> {
    let mut tail = Vec::new();
    let mut at = p.to_path_buf();
    loop {
        if let Ok(c) = at.canonicalize() {
            return Some(tail.iter().rev().fold(c, |acc: PathBuf, t: &std::ffi::OsString| acc.join(t)));
        }
        tail.push(at.file_name()?.to_os_string());
        at = at.parent()?.to_path_buf();
        if at.as_os_str().is_empty() {
            at = PathBuf::from(".");
        }
    }
}

/// `d` is the mods folder or inside it (also when `d` does not exist yet).
fn inside_mods(d: &Path, mods_root: &Path) -> bool {
    matches!((canon(d), canon(mods_root)), (Some(c), Some(m)) if c.starts_with(&m))
}

/// Finds a path inside `root` ignoring ASCII case (the game's rule), or None.
fn find_ci(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut at = root.to_path_buf();
    for part in rel.split('/') {
        let exact = at.join(part);
        if exact.exists() {
            at = exact;
            continue;
        }
        let rd = fs::read_dir(&at).ok()?;
        at = rd.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part))?.path();
    }
    Some(at)
}

/// Combines all changed tables of the mods in `mods_root` against the dump's `romfs` folder. With `write`, the merged tables go into
/// `mods_root/<out_name>/romfs/`, which is cleared first when it carries the marker (and refused when it exists without it).
/// `pick(path, sheet, row, what)` answers a conflict with one of its options (a mod's name as the report names it, or
/// merge::KEEP_ALL); None, or a name that is not an option, keeps the winner's version.
pub fn merge_folder(
    dump_romfs: &Dump,
    mods_root: &Path,
    out_name: &str,
    first_wins: bool,
    write: bool,
    dll_edits: Option<&Path>,
    pick: &dyn Fn(&str, &str, &str, &str) -> Option<String>,
) -> Result<FolderReport, String> {
    merge_folder_with_updates(dump_romfs, mods_root, out_name, first_wins, write, dll_edits, pick, &BTreeMap::new())
}

/// As merge_folder, overriding saved per-mod choices to bring older tables to 1.2.0.
pub fn merge_folder_with_updates(
    dump_romfs: &Dump,
    mods_root: &Path,
    out_name: &str,
    first_wins: bool,
    write: bool,
    dll_edits: Option<&Path>,
    pick: &dyn Fn(&str, &str, &str, &str) -> Option<String>,
    updates: &BTreeMap<String, bool>,
) -> Result<FolderReport, String> {
    use crate::version::Choice;
    let choices = updates.iter().map(|(n, yes)| (n.clone(), if *yes { Choice::Update } else { Choice::Automatic })).collect();
    merge_folder_with_choices(dump_romfs, mods_root, out_name, first_wins, write, dll_edits, pick, &choices)
}

pub fn merge_folder_with_choices(
    dump_romfs: &Dump,
    mods_root: &Path,
    out_name: &str,
    first_wins: bool,
    write: bool,
    dll_edits: Option<&Path>,
    pick: &dyn Fn(&str, &str, &str, &str) -> Option<String>,
    choices: &BTreeMap<String, crate::version::Choice>,
) -> Result<FolderReport, String> {
    merge_checked(dump_romfs, mods_root, out_name, first_wins, write, dll_edits, pick, choices, false, None, None)
}

/// Read only. The window already checked the versions for these inputs.
/// Retain the indices used to explain the next answer, never for writing.
pub fn preview_folder(
    dump: &Dump, mods: &Path, name: &str, first: bool, capture: Option<&Path>,
    pick: &dyn Fn(&str, &str, &str, &str) -> Option<String>,
    versions: &crate::version::Report, preview: &mut crate::order::trials::Preview,
    cancelled: &dyn Fn() -> bool,
) -> Result<FolderReport, String> {
    merge_checked(dump, mods, name, first, false, capture, pick, &BTreeMap::new(), false, Some((versions, preview, cancelled)), None)
}

/// Check the actual table decisions before staging any output.
pub fn write_reviewed(
    dump: &Dump, mods: &Path, name: &str, first: bool, capture: Option<&Path>,
    pick: &dyn Fn(&str, &str, &str, &str) -> Option<String>,
    choices: &BTreeMap<String, crate::version::Choice>,
    review: &dyn Fn(&FolderReport) -> Result<(), String>,
) -> Result<FolderReport, String> {
    merge_checked(dump, mods, name, first, true, capture, pick, choices, false, None, Some(review))
}

fn merge_checked(
    dump_romfs: &Dump,
    mods_root: &Path,
    out_name: &str,
    first_wins: bool,
    write: bool,
    dll_edits: Option<&Path>,
    pick: &dyn Fn(&str, &str, &str, &str) -> Option<String>,
    choices: &BTreeMap<String, crate::version::Choice>,
    capture_failed: bool,
    mut preview: Option<(&crate::version::Report, &mut crate::order::trials::Preview, &dyn Fn() -> bool)>,
    review: Option<&dyn Fn(&FolderReport) -> Result<(), String>>,
) -> Result<FolderReport, String> {
    let guard = write.then(|| crate::own::transaction::begin(mods_root)).transpose().map_err(|e|e.to_string())?;
    let previous = crate::own::checked_table_path(mods_root, out_name, write)?;
    use crate::version::{self, originals, Choice};
    // a mod's own folder or the game's folder chosen by mistake: the merged mod would land where nothing loads it
    let looks_wrong = mods_root.join("romfs").is_dir()
        || mods_root.join("exefs").is_dir()
        || ["ObeliskChamber.exe", "fefw.exe", "EmblemWeave.exe"].iter().any(|n| mods_root.join(n).is_file());
    if looks_wrong {
        return Err(format!("{} looks like a single mod or the game's own folder, not the folder your mods are in", mods_root.display()));
    }
    let check = |dir: &Path| {
        if let Some(run) = originals::beside(mods_root) {
            originals::check_runtime(dump_romfs, run)?;
        }
        originals::check_capture(dump_romfs, dir)
    };
    let (dll_edits, verified_capture, ignored) = match dll_edits.map(check).transpose() {
        Ok(verified) => (dll_edits, verified.unwrap_or(false), None),
        Err(e) if write => return Err(e),
        Err(e) => (None, false, Some(e)),
    };
    let captured = dll_edits.map(read_dll_edits).transpose()?.unwrap_or_default();
    // Captures are temporary. Keep the actual bytes for this run, including
    // the combined copy used to decide whether to absorb a DLL edit.
    let mut capture_bytes = BTreeMap::new();
    if let Some(dir) = dll_edits {
        for e in &captured {
            let rel = e.key.trim_start_matches('/');
            if rel.is_empty() || rel.split(['/', '\\']).any(|s| s.is_empty() || matches!(s, "." | "..") || s.contains(':')) {
                return Err(format!("{} has an invalid captured file name. Capture its edits again.", e.folder));
            }
            for p in e.copy(dir).into_iter().chain(find_ci(&dir.join("_together/romfs"), rel)) {
                capture_bytes.insert(p.clone(), fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?);
            }
        }
    }
    let capture_files: Vec<_> = captured.iter().map(|e| e.key.trim_start_matches('/').to_string()).collect();
    let fresh;
    let (source, versions) = if let Some((v, _, _)) = &preview {
        (snapshot_with_game(dump_romfs, mods_root, out_name, &capture_files, first_wins, &v.game), *v)
    } else {
        let source = snapshot(dump_romfs, mods_root, out_name, &capture_files, first_wins);
        fresh = version::inspect_choices(mods_root, Some(dump_romfs), None, out_name, choices)?;
        (source, &fresh)
    };
    versions.check()?;
    let excluded: std::collections::BTreeSet<_> = versions.mods.values().filter(|m| m.skipped).map(|m| m.name.as_str()).collect();
    let updating = |name: &str| versions.mods.get(name).is_some_and(|m| m.updating);
    let mut mods: Vec<(String, PathBuf)> = find_mods(mods_root)
        .into_iter()
        .filter(|(n, d)| n != out_name && !d.join(MARKER).is_file() && has_data(d) && romfs_on(d))
        .collect();
    // fefw-recomp and EmblemWeave sort the whole folder path (title folder included); the others the mod's own name
    let key = |n: &str| -> String { if crate::host::fefw_family() { n.to_string() } else { order_name(n).to_string() } };
    mods.sort_by(|a, b| crate::host::order_by(first_wins, &key(&a.0), &key(&b.0)));
    if !first_wins {
        mods.reverse();
    }
    // All enabled folders still participate in the host's load order. Only
    // fitting mods may contribute bytes or be offered as picks.
    let skipped = |i: usize| excluded.contains(mods[i].0.as_str());
    let mut rep = FolderReport { mods: mods.iter().filter(|(n, _)| !excluded.contains(n.as_str())).map(|(n, _)| n.clone()).collect(), ..Default::default() };
    rep.notes.extend(versions.warnings().map(str::to_owned));
    let absent: Vec<_> = source.lines.iter().filter_map(|l| l.strip_prefix("missing-folder\t")).collect();
    if !absent.is_empty() {
        rep.notes.push(format!("Your game files lack {}. Give the complete romfs so Fateloom can tell what the mods changed.", absent.join(", ")));
    }
    rep.capture_used = dll_edits.is_some();
    if let Some(why) = ignored {
        rep.notes.push(format!("Preview left out recorded DLL edits. {why} Weave to record them again."));
    }
    if !captured.is_empty() && !verified_capture {
        rep.notes.push("This capture has no record of its game files. Capture again with the same untouched game files before playing.".into());
    }
    // lower-case path -> (spelling, mods with a copy in winning order)
    // ObeliskChamber fs.cpp:563-571, 608-613 and Eden
    // patch_manager.cpp:559-562 put romfslite beneath a mod's own romfs.
    let mut lite = BTreeMap::<String, Vec<String>>::new();
    if crate::host::reads_romfs_ext() {
        for (name, dir) in find_mods(mods_root) {
            if name == out_name || dir.join(MARKER).is_file() || !romfs_on(&dir) { continue; }
            let mut files = Vec::new();
            files_below(&dir.join("romfslite"), "", &mut files);
            for f in files.into_iter().filter(|f| !dir.join("romfs").join(f).is_file()) {
                lite.entry(f.to_ascii_lowercase()).or_default().push(name.clone());
            }
        }
    }
    let mut by_path: BTreeMap<String, (String, Vec<usize>)> = BTreeMap::new();
    let mut ext = Ext::default();
    let mut outside = Ext::default();
    let mut outside_files: BTreeMap<String, usize> = BTreeMap::new();
    let mut copies_at = BTreeMap::new();
    let mut lite_paths = std::collections::BTreeSet::new();
    for (i, (_, d)) in mods.iter().enumerate() {
        if crate::host::reads_romfs_ext() {
            let mut files = Vec::new();
            files_below(&d.join("romfs_ext"), "", &mut files);
            files.sort();
            let target = if skipped(i) { &mut outside } else { &mut ext };
            target.add(i, &d.join("romfs_ext"), &files);
        }
        let mut files = Vec::new();
        files_below(&d.join("romfs"), "", &mut files);
        // For whole-file choices romfslite is the same mod's fallback.
        if crate::host::reads_romfs_ext() {
            let mut extra = Vec::new();
            files_below(&d.join("romfslite"), "", &mut extra);
            let regular: std::collections::BTreeSet<_> = files.iter().map(|f| f.to_ascii_lowercase()).collect();
            for f in extra {
                let lower = f.to_ascii_lowercase();
                if !merged_kind(&f) && !regular.contains(&lower) {
                    lite_paths.insert((i, lower));
                    files.push(f);
                }
            }
        }
        for f in files {
            let lower = f.to_ascii_lowercase();
            if skipped(i) {
                outside_files.entry(lower).or_insert(i);
                continue;
            }
            if let Some(first) = copies_at.insert((i, lower.clone()), f.clone()) {
                return Err(format!("{} has both {first} and {f}. Keep just the one with the game's spelling.", mods[i].0));
            }
            let e = by_path.entry(lower).or_insert_with(|| (f.clone(), Vec::new()));
            if !e.1.contains(&i) {
                e.1.push(i);
            }
        }
    }
    // A left-out mod may still provide another member of an active family.
    for lower in outside_files.keys().filter(|p| !merged_kind(p)) {
        by_path.entry(lower.clone()).or_insert_with(|| (lower.clone(), Vec::new()));
    }
    // files a mod only patches
    for lower in ext.ips.keys() {
        by_path.entry(lower.clone()).or_insert_with(|| (dump_romfs.spell(lower), Vec::new()));
    }
    let others = other_titles(mods_root);
    if !others.is_empty() {
        rep.notes.push(format!("Not part of the merge, as they are for a DLC or another game: {}", others.join(", ")));
    }
    let out_root = mods_root.join(out_name);
    if out_root.join(MARKER).is_file() {
        for record in [INPUTS, PICKS, MARKER, DLL_EDITS] {
            let p = out_root.join(record);
            if fs::metadata(&p).is_ok_and(|m| m.permissions().readonly()) {
                return Err(format!("{} is read-only. Make it writable and merge again. Nothing was written.", p.display()));
            }
        }
    }
    if output_off(&out_root) {
        let issue = format!("{out_name} is switched off. Switch it on before merging.");
        if write {
            return Err(issue);
        }
        rep.notes.push(issue);
    }
    if write && out_root.exists() && !out_root.join(MARKER).is_file() {
        return Err(format!("{} exists and is not the merger's own folder; rename it or move it out of the mods folder", out_root.display()));
    }
    // the picks the last merge used: kept when they find nothing to answer this time (their mod is off), for when it is back
    let old_picks = crate::own::picks(mods_root, &previous);
    // code mods' edits from a capture run: each is one more copy of its file, ahead of the data mods (the game runs them on top), the
    // last edit first (each edit sees the one before it)
    let dlls = match dll_edits {
        Some(d) => {
            // a capture folder inside the mods folder would be laid by the game as a mod too, and its rows added twice
            {
                if inside_mods(d, mods_root) {
                    return Err(format!("{} is inside the mods folder: capture code mods' edits somewhere else", d.display()));
                }
            }
            // each row needs its copy (<folder>/<mod folder>/<DLL>/romfs/<path>)
            let all: Vec<DllEdit> = captured.iter().filter(|e| e.copy(d).is_some()).cloned().collect();
            // Per file: the edits go into the merge only when they were checked. Each edit must have given the same file twice,
            // and where two or more code mods edit the file, running them one after the other as the game does
            // (<capture>/_together) must give the rows that our own merge of the single copies gives: otherwise the edits build on
            // each other (one mod looks for a row another adds) and all stay with the game. A mod that says merge_tables = off
            // is part of that check (the game ran it too) and is then left out.
            let mut wants: BTreeMap<String, bool> = BTreeMap::new();
            let mut keep = Vec::new();
            let mut files: Vec<String> = all.iter().map(|e| e.key.clone()).collect();
            files.sort();
            files.dedup();
            for key in files {
                let mut of: Vec<&DllEdit> = all.iter().filter(|e| e.key == key).collect();
                of.sort_by(|a, b| b.order.cmp(&a.order));
                let mut live_all: Option<&str> = None;
                if of.iter().any(|e| !e.steady) {
                    if of.len() > 1 {
                        live_all = Some("another code mod's edit of this file changes from run to run, so they could not be checked together");
                    }
                } else if of.len() > 1 {
                    let rel = key.trim_start_matches('/');
                    let read = |p: &Path| capture_bytes.get(p).and_then(|b| Table::read(b).ok());
                    let together = find_ci(&d.join("_together").join("romfs"), rel).and_then(|p| read(&p));
                    let base = dump_romfs.find(&dump_romfs.spell(rel)).and_then(|p| source.read(&p).ok()).and_then(|b| Table::read(&b).ok());
                    let copies: Option<Vec<Table>> = of.iter().map(|e| e.copy(d).and_then(|p| read(&p))).collect();
                    live_all = match (base, together, copies) {
                        (Some(base), Some(tg), Some(copies)) => {
                            let named: Vec<(String, Table)> = copies.into_iter().enumerate().map(|(i, t)| (i.to_string(), t)).collect();
                            match merge_tables(&base, &named, &|_, _, _| None) {
                                Ok((a, c)) if c.is_empty() && same_rows(&a, &tg) => None,
                                _ => Some("the code mods' edits of this file build on each other"),
                            }
                        }
                        // not a table, or no copy of the edits run together (a capture by an older game build)
                        _ => Some("the code mods' edits of this file could not be checked together"),
                    };
                }
                for e in all.iter().filter(|e| e.key == key) {
                    let wanted = *wants.entry(e.folder.to_ascii_lowercase()).or_insert_with(|| mod_dir_named(mods_root, &e.folder).map_or(true, |m| merge_tables_on(&m)));
                    // _together includes even a left-out DLL's edit.
                    let why = if versions.skip_capture(&e.folder) {
                        Some("its mod was left out for another game version")
                    } else if !wanted {
                        Some("its mod.ini says merge_tables = off")
                    } else if let Some(why) = dll_changed(mods_root, e) {
                        Some(why)
                    } else if !e.steady {
                        Some("its edit gave a different file on a second run (random or changing values), or was not checked")
                    } else {
                        live_all
                    };
                    match why {
                        Some(w) => rep.kept_live.push((e.folder.clone(), e.key.clone(), w.into())),
                        None => keep.push(e.clone()),
                    }
                }
            }
            keep
        }
        None => Vec::new(),
    };
    for e in &dlls {
        let rel = e.key.trim_start_matches('/');
        {
            let lower = rel.to_ascii_lowercase();
            if !by_path.contains_key(&lower) {
                // spell the path as the game does when the dump has it
                let spelled = dump_romfs.spell(rel);
                by_path.insert(lower.clone(), (spelled, Vec::new()));
            }
        }
    }
    let mut absorbed: Vec<String> = Vec::new();
    let mut removed: BTreeMap<String, usize> = BTreeMap::new();
    // merged files, written once every file is merged (a failure part-way leaves the last merge as it was)
    let mut pending: Vec<(PathBuf, Content)> = Vec::new();
    // files whose mods' patches are in the merged copy
    let mut pending_ext: Vec<String> = Vec::new();
    let mut looks = crate::order::looks::Review::default();
    let mut links = crate::references::Links::default();
    let mut shared = Vec::new();
    let mut refused = Vec::new();
    let mut warned_dll = std::collections::BTreeSet::new();
    // Resolve parts before the main file. Retain their checked bytes in
    // previews too, including files that have no original in the dump.
    let mut resolved = BTreeMap::<String, Vec<u8>>::new();
    let mut check_output = |rep: &mut FolderReport, at: &Place| -> Result<(), String> {
        let Place { lower, path, part, outside_file, outside_patch, replaced, every } = at;
        if let Some(owners) = lite.get(lower).filter(|_| merged_kind(lower)) {
            rep.notes.push(format!("The merged {path} can hide the copy in {}'s romfslite folder. Its changes aren't included. Ask for a romfs version and merge again.", owners.join(", ")));
        }
        // ObeliskChamber fs.cpp:615-644, fefw-recomp fs.cpp:493-515,
        // EmblemWeave fs.cpp:549-564, Eden vfs_layered.cpp:31-37.
        for i in part.iter().copied().chain(*outside_file).chain(*outside_patch) {
            let name = &mods[i].0;
            let cmp = crate::host::order_by(first_wins, &key(name), out_name);
            if (first_wins && cmp.is_lt()) || (!first_wins && cmp.is_gt()) {
                if !rep.order_blockers.contains_key(name) {
                    let sort_key = key(name);
                    let folder = sort_key.split('/').next().unwrap_or(&sort_key);
                    let side = if first_wins { "after" } else { "before" };
                    let rest = folder.split_once('-').map_or(folder, |(_, s)| s);
                    let why = format!("{name} wins over {out_name}. Rename the folder {folder} so it sorts {side} {out_name}, for example 01-{rest}. Read mods again.");
                    if write {
                        return Err(why);
                    }
                    rep.order_blockers.insert(name.clone(), why.clone());
                    rep.notes.push(why);
                }
            }
            // EmblemWeave fs.cpp:554-558 checks the original mod name. It
            // cannot condition a different folder's overlay on that DLL.
            // EmblemWeave mod_info.cpp:415-425, 522-534 also rejects
            // data-only folders. fs.cpp:554-558 skips their own overlay.
            if manifest_overlay(crate::host::kind(), &mods[i].1) && warned_dll.insert(name.clone()) {
                rep.notes.push(format!("{name}'s merged rows stay active even if EmblemWeave leaves this mod out. If it does, switch off {name} and merge again before playing."));
            } else if crate::host::loads_code_mods() && versions.code.dlls.iter().any(|(n, _)| n == name) && warned_dll.insert(name.clone()) {
                rep.notes.push(format!("{name} supplies tables and a DLL. Its merged rows stay active even if its DLL fails to start. If that happens, switch off {name} and merge again before playing."));
            }
        }
        if let Some(i) = replaced.filter(|_| !every.is_empty()) {
            rep.notes.push(format!("{out_name} includes {path} from {} so it wins over {}'s copy, left out for its version.", every.join(", "), mods[i].0));
        }
        if let Some(i) = outside_patch.filter(|_| assets::kind(lower).is_none()) {
            rep.notes.push(format!("{out_name} blocks {}'s patch of {path}, left out for its version.", mods[i].0));
        }
        Ok(())
    };
    // Files of a kind that one mod supplies as a whole, by the files that belong together.
    let mut families = BTreeMap::<String, Vec<Place>>::new();
    let mut styles = BTreeMap::<String, Option<assets::Styles>>::new();
    let mut style_warnings = std::collections::BTreeSet::new();
    let exact = crate::host::kind() == crate::host::Kind::YuzuFamily;
    let mut lacking = BTreeMap::<String, usize>::new();
    let mut renewed = BTreeMap::<String, (usize, usize)>::new();
    let mut stale = BTreeMap::<String, usize>::new();
    let mut looked_at = std::collections::BTreeSet::new();
    let mut paths: Vec<_> = by_path.into_iter().collect();
    paths.sort_by_key(|(p,_)| crate::order::family(p).1 == 0);
    for (lower, (spelling, idx)) in paths {
        if preview.as_ref().is_some_and(|(_, _, stop)| stop()) { return Err("Read cancelled.".into()); }
        let is_bin = assets::kind(&lower).is_none();
        let path = dump_romfs.spell(&spelling);
        // Eden vfs_layered.cpp:71,87 compares exact names. ObeliskChamber
        // fs_romfs.cpp:625-646 defaults to folded names but supports exact.
        // fefw-recomp fs_romfs.cpp:403-405 and EmblemWeave:525-527 fold case.
        for &i in &idx {
            let f = &copies_at[&(i, lower.clone())];
            if f != &path {
                let why = match crate::host::kind() {
                    crate::host::Kind::YuzuFamily => "Eden won't match the original file.",
                    crate::host::Kind::ObeliskChamber => "With exact names on, the original file won't match.",
                    _ => continue,
                };
                rep.notes.push(format!("{} uses {f}. The game uses {path}. {why} Ask the author to match the spelling.", mods[i].0));
            }
        }
        let outside_file = outside_files.get(&lower).copied();
        let outside_patch = outside.ips.get(&lower).and_then(|v| v.first()).map(|x| x.0);
        let replaced = outside_file.filter(|&i| idx.first().is_none_or(|&j| i < j));
        // A patch of a text or a model has no meaning Fateloom could check.
        let asset = assets::kind(&lower);
        let mut file_dlls: Vec<&DllEdit> = dlls.iter().filter(|e| e.key.trim_start_matches('/').eq_ignore_ascii_case(&lower)).collect();
        file_dlls.sort_by(|a, b| b.order.cmp(&a.order));
        // every mod with a copy or a patch of the file, in winning order
        let ips = ext.ips.get(&lower).map(Vec::as_slice).unwrap_or_default();
        let ips_of = |i: usize| ips.iter().find(|(k, _)| *k == i).map(|(_, p)| p.as_path());
        let mut part: Vec<usize> = idx.iter().copied().chain(ips.iter().map(|(k, _)| *k)).collect();
        part.sort();
        part.dedup();
        let own = |i: usize| copies_at.get(&(i, lower.clone())).map(|f| mods[i].1.join("romfs").join(f));
        // (two DLLs of one mod are told apart by their file names, so a pick belongs to one of them)
        let mut names: Vec<String> = file_dlls
            .iter()
            .map(|e| if file_dlls.iter().filter(|x| x.folder == e.folder).count() > 1 { format!("{}/{} (DLL)", e.folder, e.dll) } else { format!("{} (DLL)", e.folder) })
            .collect();
        // Stubs prune even the final overlay. ObeliskChamber fs_romfs.cpp:826-827,
        // Eden fsmitm_romfsbuild.cpp:125,155. A winning no-op can mask an IPS,
        // never a stub (fs_romfs.cpp:1313-1339,1346-1358).
        let mut gone = ext.removed_by(&lower);
        gone.extend(outside.removed_by(&lower));
        gone.sort();
        if !gone.is_empty() {
            // taken out of the game whoever has a copy, so a merged one would go too
            names.extend(part.iter().filter(|i| !gone.contains(i)).map(|&i| mods[i].0.clone()));
            if !names.is_empty() {
                let by: Vec<String> = gone.iter().map(|&i| mods[i].0.clone()).collect();
                if !is_bin {
                    *removed.entry(by.join(" and ")).or_insert(0usize) += 1;
                    continue;
                }
                rep.files.push(FileClash { path, mods: names.into_iter().chain(by.iter().cloned()).collect(), outcome: Outcome::Removed { by } });
            }
            continue;
        }
        if let Some(kind) = asset {
            let patched = !ips.is_empty() || outside_patch.is_some();
            if patched {
                let patchers: Vec<_> = ips.iter().map(|p| p.0).chain(outside_patch).map(|i| mods[i].0.as_str()).collect();
                rep.notes.push(format!("A patch from {} still applies to {path} and may hit the wrong place. Only a whole file can be used.", patchers.join(", ")));
            }
            for e in &file_dlls {
                rep.kept_live.push((e.folder.clone(), path.clone(), "Fateloom can only merge code mods' changes to tables".into()));
            }
            if idx.is_empty() && outside_file.is_none() { continue; }
            let part = idx;
            let misspelled = exact && part.first().is_some_and(|&i| copies_at[&(i, lower.clone())] != path);
            let every = part.iter().map(|&i| mods[i].0.clone()).collect();
            let place = Place { lower: lower.clone(), path: path.clone(), part, outside_file, outside_patch, replaced, every };
            if kind == assets::Kind::Other || patched {
                families.entry(crate::assets::family(&lower)).or_default().push(place);
                continue;
            }
            let bytes: Vec<_> = place.part.iter().map(|&i| source.read(&own(i).unwrap())).collect::<Result<_, _>>()?;
            let game = dump_romfs.find(&path).map(|p| source.read(&p)).transpose()?;
            if bytes.iter().all(|b| game.as_ref() == Some(b)) && replaced.is_none() {
                continue;
            }
            // A copy that was made from the other version's file brings only its own changes, whether or not the player asked to
            // update the mod's tables: its other texts would undo the update. Not when they said the mod is for their version.
            let old = if versions.game.compare { dump_romfs.older_copy(&path).map(|p| source.read(&p)).transpose()?.filter(|o| game.as_ref() != Some(o)) } else { None };
            let copies: Vec<_> = place.part.iter().zip(&bytes).map(|(&i, bytes)| crate::assets::Copy {
                name: &mods[i].0,
                bytes,
                older: old.as_deref().filter(|_| !versions.mods.get(&mods[i].0).is_some_and(|m| m.keeping)),
            }).collect();
            let choose = |sheet: &str, row: &str, what: &str| pick(&path, sheet, row, what);
            let list = style_list(&path);
            let translation = if let Some(list) = list.as_ref().filter(|_| old.is_some()) {
                if !styles.contains_key(list) {
                    let pair = dump_romfs.older_copy(list).zip(dump_romfs.find(list));
                    let map = match pair {
                        Some((a,b)) => assets::Styles::read(&source.read(&a)?, &source.read(&b)?).ok(),
                        None => None,
                    };
                    styles.insert(list.clone(), map);
                }
                styles[list].as_ref()
            } else { None };
            let made = match assets::merge(&path, game.as_deref(), &copies, translation, &choose) {
                Ok(m) => m,
                Err(e) => {
                    rep.notes.push(format!("{path}: {e}. Only one mod's file can be used."));
                    families.entry(assets::family(&lower)).or_default().push(place);
                    continue;
                }
            };
            if made.missing_styles && style_warnings.insert(list.clone()) {
                rep.notes.push(format!("Couldn't match every text style in {}. Unmatched numbers were kept. Check how the text looks.", list.as_deref().unwrap_or(&path)));
            }
            for m in &made.updated {
                rep.older.push((m.clone(), path.clone()));
                let counts = renewed.entry(m.clone()).or_default();
                counts.0 += 1;
                if copies.iter().any(|c| c.name == m && c.older == Some(c.bytes)) { counts.1 += 1; }
            }
            for (_, older, chosen) in &made.stale {
                if older.contains(chosen) { *stale.entry(chosen.clone()).or_default() += 1; }
            }
            for (m, n) in &made.lacking {
                *lacking.entry(m.clone()).or_default() += n;
            }
            looked_at.extend(place.part.iter().map(|&i| (i, lower.clone())));
            if made.bytes.is_none() && made.conflicts.is_empty() && replaced.is_none() && !misspelled {
                // the first mod's file already holds everything
                continue;
            }
            check_output(&mut rep, &place)?;
            rep.changes.insert(path.clone(), made.changes);
            if write {
                pending.push((out_root.join("romfs").join(&path), Content::Bytes(made.bytes.unwrap_or_else(|| bytes[0].clone()))));
            }
            rep.files.push(FileClash { path, mods: place.every, outcome: Outcome::Merged { conflicts: made.conflicts } });
            continue;
        }
        let lone = part.len() + file_dlls.len() < 2;
        let game = if is_bin { dump_romfs.find(&path).map(|p| source.read(&p)).transpose()? } else { None };
        let old = if is_bin && part.iter().any(|&i| updating(&mods[i].0)) {
            dump_romfs.older_copy(&path).map(|p| source.read(&p)).transpose()?.filter(|o| game.as_ref().is_some_and(|g| g != o && Table::looks_like(g)))
        } else {
            None
        };
        // not merged: the winning data mod's file (or the game's), with every DLL edit run on top at start as before
        let used = replaced.or_else(|| idx.first().copied()).map(|i| mods[i].0.clone()).unwrap_or_else(|| "the game".into())
            + if ips.is_empty() && outside_patch.is_none() { "" } else { " (with a mod's patch on top, which may hit the wrong place)" }
            + if file_dlls.is_empty() { "" } else { " (code mods' edits on top)" };
        let every: Vec<String> = names.iter().cloned().chain(part.iter().map(|&i| mods[i].0.clone())).collect();
        let whole = |mut why: String| {
            if let Some(i) = replaced.or(outside_patch) {
                why += &format!(". {} was left out for its version but still affects this file. Switch it off", mods[i].0);
            }
            FileClash { path: path.clone(), mods: every.clone(), outcome: Outcome::WholeFile { why, used: used.clone() } }
        };
        let place = Place { lower: lower.clone(), path: path.clone(), part: part.clone(), outside_file, outside_patch, replaced, every: every.clone() };
        let Some((game, base)) = game.as_ref().and_then(|g| Table::read(g).ok().map(|t| (g, t))) else {
            let same = if ips.is_empty() && file_dlls.is_empty() && !idx.is_empty() {
                let first = own(idx[0]).unwrap();
                idx.iter().skip(1).all(|&i| same_file(&first, &own(i).unwrap()).unwrap_or(false))
            } else {
                false
            };
            if game.is_none() && is_bin && !idx.is_empty() {
                let bytes = source.read(&own(idx[0]).unwrap())?;
                if let Ok(sheets) = Table::read(&bytes).map_err(|e| e.to_string()).and_then(|t| Sheets::read(&t)) {
                    if !same {
                        return Err(format!("{} add different copies of {path}. There is no game table to compare. Choose one copy.", every.join(", ")));
                    }
                    // With no original we can prove only a verbatim copy, never a combination.
                    let mut empty = sheets.clone();
                    for sheet in &mut empty.sheets {
                        match &mut sheet.body {
                            Body::Rows(v) => v.clear(),
                            Body::Groups(v) => v.clear(),
                        }
                    }
                    let proof = crate::check::audit(&empty, std::slice::from_ref(&sheets), &[every[0].clone()], &sheets, &|_, _, _| None, None)?;
                    resolved.insert(lower.clone(),bytes.clone());
                    rep.changes.insert(path.clone(), proof);
                    check_output(&mut rep, &place)?;
                    if write {
                        pending.push((out_root.join("romfs").join(&path), Content::Bytes(bytes)));
                        if outside_patch.is_some() {
                            pending_ext.push(format!("{path}.ips"));
                        }
                    }
                    rep.files.push(FileClash { path, mods: vec![every[0].clone()], outcome: Outcome::Merged { conflicts: vec![] } });
                    continue;
                }
            }
            if (!lone && !same) || replaced.is_some() || outside_patch.is_some() {
                let why = if !is_bin || game.is_some() { "not a data table" } else { "not in the game (added by the mods)" };
                rep.files.push(whole(why.into()));
            }
            continue;
        };
        let parts = crate::order::Parts::read(&lower, |other| {
            if !ext.removed_by(other).is_empty() || !outside.removed_by(other).is_empty() { return Ok(None); }
            if let Some(bytes) = resolved.get(other) { return Ok(Some(bytes.clone())); }
            if dump_romfs.find(other).is_some() {
                return dump_romfs.find(&dump_romfs.spell(other)).map(|p| source.read(&p)).transpose();
            }
            // A later sibling may be a new file. Its providers must agree
            // byte-for-byte before anything can be published.
            let new = copies_at.iter().filter(|((_,k),_)|k==other).min_by_key(|((i,_),_)|i);
            new.map(|((i,_),rel)|source.read(&mods[*i].1.join("romfs").join(rel))).transpose()
        })?;
        let mut tables: Vec<Table> = Vec::new();
        let mut why_not = None;
        for e in &file_dlls {
            match e.copy(dll_edits.unwrap()).and_then(|p| capture_bytes.get(&p)).and_then(|b| Table::read(b).ok()) {
                Some(t) => tables.push(t),
                None => why_not = Some("a mod's copy is not a data table".to_string()),
            }
        }
        let (mut older, mut notes) = (Vec::new(), Vec::new());
        let first = idx.first().and_then(|&w| own(w).map(|p| (mods[w].0.as_str(), p)));
        let copy = |i: usize| {
            let update_winner = !idx.contains(&i) && idx.first().is_some_and(|&w| updating(&mods[w].0));
            copy_with_reader(
                own(i).as_deref(),
                ips_of(i),
                game,
                old.as_deref().filter(|_| updating(&mods[i].0) || update_winner),
                first.as_ref().map(|(n, p)| (*n, p.as_path())),
                updating(&mods[i].0),
                update_winner,
                &parts,
                &|p| source.read(p),
            )
        };
        // (several at a time: bringing a big table over takes a while)
        let at_once = std::thread::available_parallelism().map_or(1, |n| n.get()).min(4);
        let mut copies = Vec::new();
        for some in part.chunks(at_once) {
            std::thread::scope(|s| {
                let runs: Vec<_> = some.iter().map(|&i| s.spawn({ let copy = &copy; move || copy(i) })).collect();
                copies.extend(runs.into_iter().map(|r| r.join().unwrap_or_else(|p| std::panic::resume_unwind(p))));
            });
        }
        for (&i, c) in part.iter().zip(copies) {
            let name = &mods[i].0;
            match c {
                Ok(c) => {
                    if c.older {
                        older.push((name.clone(), path.clone()));
                    } else if updating(name) && old.is_some() {
                        notes.push(format!("{name}'s {path} was used as supplied. It did not look like the older table. Check it before playing."));
                    }
                    if let Some(o) = c.unsure {
                        notes.push(format!("{name}'s patch of {path} could also be made for {o}, where it changes something else. Check in game that it does what it should."));
                    }
                    names.push(name.clone());
                    tables.push(c.table);
                }
                Err(e) if updating(name) => {
                    return Err(format!("Couldn't update {name}'s {path}. {e}. Get the version for your game or switch this mod off."));
                }
                Err(e) => return Err(format!("Couldn't include {name}'s {path}. {e}. Check the file or switch this mod off.")),
            }
        }
        if let Some(why) = why_not {
            return Err(format!("Couldn't include {path} from {}. {why}.", every.join(", ")));
        }
        // Even an unchanged result must win over a left-out file, or
        // over an original whose old values disappeared during conversion.
        rep.notes.extend(notes);
        let must_win = replaced.is_some() || outside_patch.is_some() || !older.is_empty();
        if !must_win && tables.iter().all(|t| t.write() == *game) {
            continue;
        }
        // One changed table still belongs in the folder when every copy is
        // identical. Report a single source, never an artificial clash.
        let identical = tables.len() > 1 && tables.iter().skip(1).all(|t| t == &tables[0]);
        let named: Vec<(String, Table)> = names.iter().cloned().zip(tables).collect();
        let choose = |sheet: &str, row: &str, what: &str| pick(&path, sheet, row, what);
        let note_start = rep.notes.len();
        let (acc, conflicts, proof) =
            match crate::merge::audited_for_report(&base, &named, &choose, &parts, &mut |base, mods| {
                if versions.notes.is_empty() && crate::check::shared_cells(base, mods) > 0 {
                    shared.push(path.clone());
                }
            }, &mut |base, mods, names, out, sources| {
                parts.replacement_notes(&path,base,mods,names,out,&mut rep.notes);
                looks.record(&path,&parts,base,mods,names);
                looks.merged(&path, names, out, sources);
                links.record(&path, base, mods, names, out);
            }, Some((&path,&mut rep.trials))) {
                Ok(r) => r,
                Err(e) => {
                    let why = format!("Can't merge {path} from {}. {e}.", every.join(", "));
                    // A preview must not claim a fallback copy or check
                    // references against an output we cannot publish.
                    refused.push(why);
                    continue;
                }
            };
        rep.notes.extend(proof.notes.into_iter().map(|s| format!("In {path}, {s}")));
        if let Some((_, state, _)) = &mut preview {
            state.file_notes.insert(path.clone(), note_start..rep.notes.len());
        }
        let proof = proof.changes;
        rep.older.extend(older);
        // An unchanged sheet can still need a winning file to mask a
        // renumbered original mod, including a part it shipped to match.
        if !must_win && conflicts.is_empty() && proof.is_empty() && named.iter().all(|(_,t)|*t==acc) {
            continue;
        }
        if parts.file != 0 { resolved.insert(lower.clone(),acc.write()); }
        rep.changes.insert(path.clone(), proof);
        check_output(&mut rep, &place)?;
        if write {
            pending.push((out_root.join("romfs").join(&path), Content::Bytes(acc.write())));
            if !ips.is_empty() || outside_patch.is_some() {
                pending_ext.push(format!("{path}.ips"));
            }
            // the game skips these DLL edits of this file from now on: the merged copy holds them
            for e in &file_dlls {
                absorbed.push(format!("{}\t{}\t{}\t{}\n", e.folder, e.dll, e.key, e.fingerprint));
            }
        }
        if identical {
            names.truncate(1);
        }
        rep.files.push(FileClash { path, mods: names, outcome: Outcome::Merged { conflicts } });
    }
    for (_, members) in families {
        if preview.as_ref().is_some_and(|(_, _, stop)| stop()) { return Err("Read cancelled.".into()); }
        let name = |i: usize| mods[i].0.clone();
        let files = members.iter().map(|m| {
            let copies = m.part.iter().map(|&who| {
                let key = (who, m.lower.clone());
                let spelling = &copies_at[&key];
                let root = if lite_paths.contains(&key) { "romfslite" } else { "romfs" };
                families::Copy { who, at: mods[who].1.join(root).join(spelling), read: !exact || spelling == &m.path }
            }).collect();
            families::File { path: m.path.clone(), copies, game: dump_romfs.find(&m.path), covered: m.replaced.is_some() }
        }).collect();
        for settled in families::settle(files, &name, pick)? {
            if let Some((path, halves)) = settled.halves {
                let names = halves.into_iter().map(name).collect::<Vec<_>>().join(" and ");
                rep.notes.push(format!("{names} supply different parts of {path}. Those parts are kept. Check them together in the game."));
            }
            for give in settled.give {
                let m = members.iter().find(|m| m.path == give.path).unwrap();
                check_output(&mut rep, m)?;
                let by = families::by(give.who, &name);
                if let Some(i) = m.replaced.filter(|_| m.every.is_empty()) {
                    rep.notes.push(format!("The game's {0} replaces {1}'s copy, left out for its version.", m.path, mods[i].0));
                }
                rep.changes.insert(m.path.clone(), vec![assets::change(assets::FILES, assets::WHOLE, assets::COPY, &by)]);
                if write {
                    pending.push((out_root.join("romfs").join(&m.path), Content::File(give.from)));
                }
                if settled.ask.as_ref().is_none_or(|(lead, ..)| lead != &m.path) {
                    rep.files.push(FileClash { path: m.path.clone(), mods: vec![by], outcome: Outcome::Merged { conflicts: vec![] } });
                }
            }
            if let Some((path, mods, c)) = settled.ask {
                if c.picked { rep.changes.entry(path.clone()).or_default(); }
                rep.files.push(FileClash { path, mods, outcome: Outcome::Merged { conflicts: vec![c] } });
            }
        }
    }
    for (m, (n, untouched)) in renewed {
        let files = if n == 1 { "file" } else { "files" };
        let same = match untouched {
            0 => String::new(),
            1 => " One matches the other version exactly and adds no changes.".into(),
            _ => format!(" {untouched} match the other version exactly and add no changes."),
        };
        let keep = if versions.mods.get(&m).is_some_and(|v| v.can_keep) {
            " To keep the other version on purpose, choose “It is for my version”."
        } else { "" };
        rep.notes.push(format!("{m} has {n} text or layout {files} from the other game version. Only the mod's changes are used.{same}{keep}"));
    }
    for (m, n) in stale {
        rep.notes.push(format!("{m}'s version of {n} {} is used, which the other game version has differently. Check {} in the game.", if n == 1 { "screen or picture" } else { "screens and pictures" }, if n == 1 { "it" } else { "them" }));
    }
    for (m, n) in lacking {
        rep.notes.push(format!("{m}'s files lack {n} {} your game has, so they may be made for another game version. Your game's {} kept. Other texts may be out of date. Give both versions' game files to check them.", if n == 1 { "text" } else { "texts" }, if n == 1 { "is" } else { "are" }));
    }
    // The backup/runtime check already gives a more specific warning.
    // Without that evidence, require agreement in multiple tables.
    let warning = (shared.len() > 1).then(|| format!(
        "Different mods agree on changes in {}. These mods may be for another game version, or your game files may have been edited. Check both before playing.",
        shared.join(", ")));
    if !refused.is_empty() {
        let mut messages = versions.notes.clone();
        messages.extend(warning);
        messages.extend(refused);
        messages.push("Nothing was written. Check the game files and switch off the affected mod before trying again.".into());
        return Err(messages.join("\n"));
    }
    rep.notes.extend(warning);
    looks.read_people(dump_romfs);
    rep.look_details = looks.notes();
    rep.look_original_warnings = looks.warnings();
    rep.look_warnings.clone_from(&rep.look_original_warnings);
    if let Some((_, state, _)) = &mut preview {
        state.labels.localize(dump_romfs, &mut rep.look_details, &mut rep.look_warnings);
    } else {
        crate::explain::Names::localize_looks(dump_romfs, "USen", &mut rep.look_details, &mut rep.look_warnings);
    }
    if rep.look_details.len() <= 10 { rep.look_notes.clone_from(&rep.look_details); }
    let derived = rep.notes.len();
    rep.notes.extend(crate::order::looks::summarize(&rep.look_details));
    rep.notes.extend(rep.look_warnings.iter().map(ToString::to_string));
    rep.notes.extend(links.warnings(dump_romfs));
    if let Some((_, state, _)) = preview {
        state.derived = derived..rep.notes.len();
        state.links = links;
        state.looks = looks;
    }
    for (by, n) in removed {
        rep.notes.push(format!("{by} takes {n} file(s) out of the game that other mods have too (models, textures, sound...), so nobody's copy of them is used."));
    }
    for (i, (name, _)) in mods.iter().enumerate().filter(|(_, (n, _))| updating(n)) {
        let mut others = 0;
        for ((owner, path), spelling) in &copies_at {
            if *owner != i || assets::kind(path).is_none() || looked_at.contains(&(i, path.clone())) { continue; }
            if let Some((a, b)) = dump_romfs.older_copy(spelling).zip(dump_romfs.find(spelling)) {
                if !same_file(&a, &b).unwrap_or(false) { others += 1; }
            }
        }
        if others > 0 {
            rep.notes.push(format!("Only {name}'s tables, texts and layouts were updated. It has {others} other file(s) that 1.2.0 changed. Check with the author before using them."));
        }
    }
    for m in versions.mods.values().filter(|m| m.updating) {
        if !rep.older.iter().any(|(n, path)| n == &m.name && assets::kind(path).is_none()) {
            return Err(format!("Couldn't update any tables for {}. Get the version for your game or switch this mod off.", m.name));
        }
    }
    rep.notes.extend(crate::own::unused(&old_picks, &rep, versions));
    if let Some(review) = review { review(&rep)?; }
    let mut expected: Vec<_> = pending
        .iter()
        .map(|(p, b)| Ok(format!("output\t{}\t{}", p.strip_prefix(&out_root).unwrap().to_string_lossy().replace('\\', "/"), dll_fingerprint(&b.read()?))))
        .collect::<Result<_, String>>()?;
    expected.extend(pending_ext.iter().map(|f| format!("output\tromfs_ext/{f}\t{}", dll_fingerprint(NO_CHANGE))));
    expected.sort();
    let recheck = || {
        if let Some(dir) = dll_edits {
            if verified_capture && !originals::check_capture(dump_romfs, dir)? {
                return Err("The record of the captured game files disappeared. Capture again.".into());
            }
            if read_dll_edits(dir)? != captured || capture_bytes.iter().any(|(p, b)| fs::read(p).ok().as_ref() != Some(b)) {
                return Err("Captured edits changed during the merge. Capture them again.".to_string());
            }
        }
        let now = merge_state(dump_romfs, mods_root, out_name, &capture_files, first_wins);
        if now != source.lines || output_off(&out_root) || crate::own::picks(mods_root, &previous) != old_picks {
            return Err("A mod, game file or choice changed during the merge. Finish installing your mods and merge again.".to_owned());
        }
        Ok(())
    };
    // An answer that agrees with the load order needs no file, but must be remembered.
    let answered = rep.files.iter().any(|f| matches!(&f.outcome, Outcome::Merged { conflicts } if conflicts.iter().any(|c| c.picked)));
    if write && (!pending.is_empty() || answered || choices.values().any(|c| *c != Choice::Automatic) || previous.join(MARKER).is_file()) {
        use crate::own::staging::put;
        let mut tx = crate::own::transaction::Transaction::locked(mods_root, "tables", guard.unwrap()).map_err(|e| e.to_string())?;
        if previous.exists() {
            tx.retire(&previous).map_err(|e| e.to_string())?;
        }
        let stage = tx.stage(out_name).map_err(|e| e.to_string())?;
        stage_tables(&stage, &out_root, pending, &pending_ext, &mut rep.written)?;
        if previous.join("mod.ini").is_file() {
            fs::read(previous.join("mod.ini")).and_then(|b| put(&stage, &stage.join("mod.ini"),b)).map_err(|e| e.to_string())?;
        }
        let mut note = String::from("Made by Fateloom from these mods' files (winner first). Run it again after changing your mods.\n");
        for f in &rep.files {
            note += &format!("{}: {}\n", f.path, f.mods.join(", "));
        }
        put(&stage, &stage.join(MARKER), note).map_err(|e| e.to_string())?;
        let mut picks = Vec::new();
        for f in &rep.files {
            if let Outcome::Merged { conflicts } = &f.outcome {
                for c in conflicts.iter().filter(|c| c.picked) {
                    picks.push(SavedPick { path: f.path.clone(), sheet: c.sheet.clone(), row: c.row.clone(), what: c.what.clone(), choice: c.chosen.clone() });
                }
            }
        }
        let conflicts = rep.conflicts();
        let mut used: std::collections::HashSet<_> = conflicts.iter().filter(|(_, c)| c.picked).map(|(k, _)| k.clone()).collect();
        let donors = old_picks.iter().any(|p| p.choice == crate::merge::GAME_VALUE).then(|| rep.donors());
        for p in old_picks.iter().rev() {
            if !used.insert(p.key()) || conflicts.get(&p.key()).is_some_and(|c| c.options.contains(&p.choice)) { continue; }
            // An explicit choice of the sole donor retires a saved reset.
            if p.choice == crate::merge::GAME_VALUE && pick(&p.path, &p.sheet, &p.row, &p.what).is_some_and(|now|
                donors.as_ref().is_some_and(|d| d.contains(&(p.key(), now.as_str())))) {
                continue;
            }
            picks.push(p.clone());
        }
        picks.retain(|p| !(version::is_update(p) || version::is_keep(p)) || !choices.contains_key(&p.row));
        picks.extend(choices.iter().filter_map(|(name, choice)| match choice {
            Choice::Update => Some(version::update_pick(name)),
            Choice::Keep => Some(version::keep_pick(name, versions.game.version)),
            Choice::Automatic => None,
        }));
        let mut text = format!("{PICKS_HEAD}\n");
        for p in &picks { text += &pick_line(p); }
        put(&stage,&stage.join(PICKS),text).map_err(|e|e.to_string())?;
        let list = stage.join(DLL_EDITS);
        if !absorbed.is_empty() {
            let text = format!("# Code mods' file edits this merged mod already holds: the game skips them (mod folder, DLL, file, DLL fingerprint)\n{}", absorbed.concat());
            put(&stage, &list, text).map_err(|e| format!("{}: {e}", list.display()))?;
        }
        if expected != output_state(&stage) {
            return Err("The files changed while Fateloom was writing. Merge again before playing.".into());
        }
        let mut record = source.lines.clone();
        record.extend(expected);
        record.extend(sidecars(&stage));
        write_inputs(&stage, &record, if capture_failed { "failed" } else if dll_edits.is_some() { "yes" } else { "no" })?;
        recheck()?;
        tx.commit(Default::default()).map_err(|e| format!("Can't finish {}. {e} Run Fateloom again before playing.", out_root.display()))?;
    }
    Ok(rep)
}

/// Build a complete tree outside every loader's search path, with the exact
/// spelling of the game files (including no-op patches).
fn stage_tables(
    stage: &Path,
    out_root: &Path,
    pending: Vec<(PathBuf, Content)>,
    patched: &[String],
    written: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let put = |rel: &Path, data: &[u8]| {
        if !rel.to_str().is_some_and(crate::own::transaction::safe) {
            return Err(format!("Invalid file name {}. The last merged mod is left as it was.", rel.display()));
        }
        let p = stage.join(rel);
        crate::own::staging::put(stage, &p, data).map_err(|e| format!("{}: {e}", p.display()))
    };
    for (dst, bytes) in pending {
        let rel = dst.strip_prefix(out_root.join("romfs")).map_err(|_| format!("{} is outside the merged mod (the last merged mod is left as it was)", dst.display()))?;
        put(&Path::new("romfs").join(rel), &bytes.read()?)?;
        written.push(dst);
    }
    for f in patched {
        if !crate::own::transaction::safe(f) { return Err(format!("Invalid patch name {f}.")); }
        put(&Path::new("romfs_ext").join(f), NO_CHANGE)?;
    }
    Ok(())
}

/// `capture`: "yes" when code mods' edits were captured for this merge, "no" when it was made without a capture run (refresh
/// with the game's exe then captures once), "failed" when the capture run failed (not tried again until something changes).
fn write_inputs(root: &Path, state: &[String], capture: &str) -> Result<(), String> {
    let p = root.join(INPUTS);
    crate::own::staging::put(root, &p, format!("# What this merge was made from (Fateloom's refresh compares it)\n{}\ncapture\t{capture}\n", state.join("\n"))).map_err(|e| format!("{}: {e}", p.display()))
}

/// [fs] mod_priority was changed: a merged mod made under the other standard name would now lose every clash instead of winning
/// it. Renames it to `out_name` (its picks go with it) and marks it to be made again, since the winner of each default changed
/// too. Call it only when the priority is known (the game's ini, or the player said so), before `refresh`. True when renamed.
pub fn adopt_other_name(mods_root: &Path, out_name: &str) -> Result<bool, String> {
    let _guard = crate::own::transaction::begin(mods_root).map_err(|e|e.to_string())?;
    let old = crate::own::checked_table_path(mods_root, out_name, true)?;
    let target = mods_root.join(out_name);
    if old == target { return Ok(false) }
    crate::version::output::renamed(&old, &target, || Ok(true))
}

/// Where to read the record and picks before adopting a different name.
pub fn previous_output(mods_root: &Path, out_name: &str) -> PathBuf {
    // A caller can inspect a separate, explicitly named output without
    // inheriting the standard merge's version overrides.
    if !matches!(out_name, "00-Merged" | "zz-Merged") {
        return mods_root.join(out_name);
    }
    crate::own::unique(mods_root, crate::own::Kind::Tables, false).ok().flatten().unwrap_or_else(|| mods_root.join(out_name))
}

/// Put in a capture folder before the capture run: proof that it is ours, so a later refresh may empty it even when that run
/// stopped part-way (killed, crashed) and left copies but no list.
pub const CAPTURE_MARKER: &str = ".obelisk_capture";

/// What `refresh` did.
#[derive(Debug)]
pub enum Refresh {
    /// No merged mod in the mods folder: merging is the player's choice, so nothing is made.
    NoMerge,
    UpToDate,
    /// Made again: why, whether code mods' edits were captured for it, and the report.
    /// `capture_failed`: capturing code mods' edits failed, so the merge was made from the data mods alone and the game runs the code
    /// mods' edits itself, as without a merge.
    Remade { why: String, captured: bool, capture_failed: Option<String>, report: FolderReport },
}

/// Before Play: makes the merged mod again when the mods changed since it was made (a mod or a DLL switched off in mod.ini, a DLL
/// or its settings updated, a file changed). With `exe` (ObeliskChamber.exe) and code mods that are on, their edits are captured
/// first into `capture_dir` (`--capture-edits`, which must be outside the mods folder; it is emptied first), running the exe in
/// `run_dir` (the folder the game runs in: its ObeliskChamber.ini says which mods and RomFS). The picks the last merge used are
/// used again.
pub fn refresh(dump_romfs: &Dump, mods_root: &Path, out_name: &str, first_wins: bool, exe: Option<(&Path, &Path)>, capture_dir: &Path) -> Result<Refresh, String> {
    let out_root = mods_root.join(out_name);
    crate::version::Game::read(Some(dump_romfs), None).check()?;
    // Even an otherwise up-to-date merge can still contain edits from
    // the wrong base. Do not start a capture, mark or reuse it.
    if let Some(run) = exe.map(|(_, d)| d).or_else(|| crate::version::originals::beside(mods_root)) {
        crate::version::originals::check_runtime(dump_romfs, run)?;
    }
    if !out_root.join(MARKER).is_file() {
        return Ok(Refresh::NoMerge);
    }
    // the older game version's folder the merge was made with, when this call names none: without it the update would be undone again
    let dump = crate::version::output::refresh_dump(dump_romfs, &out_root)?;
    crate::version::output::check_updates(&dump, mods_root, out_name)?;
    let dump_romfs = &dump;
    // never empty a folder inside the mods folder (a mod's own folder could pass the checks below)
    if inside_mods(capture_dir, mods_root) {
        return Err(format!("{} is inside the mods folder: capture code mods' edits somewhere else", capture_dir.display()));
    }
    let never_captured = fs::read_to_string(out_root.join(INPUTS)).is_ok_and(|t| t.lines().any(|l| l == "capture\tno"));
    // capture only when a code mod that is on wants its table edits merged (merge_tables is not off in its mod.ini)
    let code_on = merge_state(dump_romfs, mods_root, out_name, &[], first_wins)
        .iter()
        .filter_map(|l| l.strip_prefix("code\t"))
        .any(|l| mod_dir_named(mods_root, l.split('\t').next().unwrap_or("")).map_or(true, |d| merge_tables_on(&d)));
    let why = match changed_since_merge(dump_romfs, mods_root, out_name, first_wins) {
        Some(w) => w,
        // a merge made by hand without a capture run: the code mods' edits are captured for it once the game's exe is known
        None if never_captured && code_on && exe.is_some() => "code mods' edits were not captured for it yet".to_string(),
        None => return Ok(Refresh::UpToDate),
    };
    let mut captured = false;
    let mut capture_failed = None;
    if let (true, Some((exe, run_dir))) = (code_on, exe) {
        match capture(exe, run_dir, capture_dir) {
            Ok(()) => captured = true,
            Err(e) => capture_failed = Some(e),
        }
    }
    let picks = crate::own::picks(mods_root, &out_root);
    let pick = pick_lookup(&picks);
    let report = merge_checked(dump_romfs, mods_root, out_name, first_wins, true, if captured { Some(capture_dir) } else { None },
        &pick, &BTreeMap::new(), capture_failed.is_some(), None, None)?;
    Ok(Refresh::Remade { why, captured, capture_failed, report })
}

/// Whether this ObeliskChamber install knows `--capture-edits`. ObeliskChamber reads the option in fefw_main.cpp, which a
/// release builds into fefw_rt.dll beside the exe (game-build/fefw/CMakeLists.txt, FEFW_RT_DLL) and a dev build links into
/// the exe itself, so the option's name is looked for in fefw_rt.dll when there is one, else in the exe. Without it the
/// game would start normally instead of capturing.
pub fn exe_can_capture(exe: &Path) -> bool {
    let dll = exe.with_file_name("fefw_rt.dll");
    file_has(if dll.is_file() { &dll } else { exe }, b"--capture-edits")
}

fn file_has(path: &Path, needle: &[u8]) -> bool {
    use std::io::{ErrorKind, Read};
    let Ok(mut f) = fs::File::open(path) else { return false };
    let mut buf = vec![0u8; 1 << 20];
    let mut keep = 0usize;
    loop {
        let n = match f.read(&mut buf[keep..]) {
            Ok(0) => return false,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return false,
        };
        let end = keep + n;
        if buf[..end].windows(needle.len()).any(|w| w == needle) {
            return true;
        }
        keep = (needle.len() - 1).min(end);
        buf.copy_within(end - keep..end, 0);
    }
}

/// Runs `exe --capture-edits capture_dir` in `run_dir`, emptying the folder first when it is ours (marker, list, or empty).
pub fn capture(exe: &Path, run_dir: &Path, capture_dir: &Path) -> Result<(), String> {
    // checked first, so an earlier capture is kept
    if !exe_can_capture(exe) {
        return Err("this ObeliskChamber can't record code mods' table edits yet (a newer version can)".into());
    }
    use crate::version::originals::{capture_base, CAPTURE_BASE};
    let originals = capture_base(run_dir)?;
    if capture_dir.exists() {
        let ours = capture_dir.join(CAPTURE_MARKER).is_file()
            || capture_dir.join(DLL_EDITS).is_file()
            || fs::read_dir(capture_dir).map(|mut d| d.next().is_none()).unwrap_or(false);
        if !ours {
            return Err(format!("{} is not empty and holds no capture: choose another folder", capture_dir.display()));
        }
        fs::remove_dir_all(capture_dir).map_err(|e| format!("{}: {e}", capture_dir.display()))?;
    }
    fs::create_dir_all(capture_dir).map_err(|e| format!("{}: {e}", capture_dir.display()))?;
    fs::write(capture_dir.join(CAPTURE_MARKER), "Code mods' file edits captured by ObeliskChamber --capture-edits for Fateloom; emptied before each capture.\n")
        .map_err(|e| format!("{}: {e}", capture_dir.display()))?;
    // An interrupted capture must not look like a legacy one.
    let record = capture_dir.join(CAPTURE_BASE);
    fs::write(&record, "incomplete").map_err(|e| e.to_string())?;
    let mut child = std::process::Command::new(exe)
        .arg("--capture-edits")
        .arg(capture_dir)
        .current_dir(run_dir)
        .spawn()
        .map_err(|e| format!("{}: {e}", exe.display()))?;
    let t0 = std::time::Instant::now();
    let status = loop {
        if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
            break st;
        }
        if t0.elapsed() > std::time::Duration::from_secs(120) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the game did not finish capturing code mods' edits within 2 minutes (see capture_edits.log)".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    if !status.success() {
        return Err(format!("capturing code mods' edits failed ({status}; see capture_edits.log)"));
    }
    if !capture_dir.join(DLL_EDITS).is_file() {
        return Err("the capture run wrote no list of edits (see capture_edits.log)".into());
    }
    if originals != capture_base(run_dir)? {
        return Err("The game files changed during capture. Capture again.".into());
    }
    fs::write(record, originals).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::tests::{row_keys, row_table, row_value};

    #[test]
    fn three_mods_merge_in_load_order_and_other_files_are_reported() {
        let dir = std::env::temp_dir().join(format!("obmm_folder_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let dump = dir.join("romfs");
        let mods = dir.join("mods");
        let v = [(1, "A", 7), (2, "B", 3), (3, "C", 9), (4, "D", 1), (5, "E", 4)];
        let put = |p: PathBuf, b: Vec<u8>| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b).unwrap();
        };
        put(dump.join("GameData/T.bin"), row_table(&v).write());
        put(dump.join("GameData/Pic.dat"), b"x".to_vec());
        put(mods.join("Mod 1/romfs/gamedata/t.bin"), row_table(&[v[0], (9, "N1", 5), v[1], v[2], v[3], v[4]]).write());
        put(mods.join("Mod 2/romfs/GameData/T.bin"), row_table(&[v[0], v[1], v[2], (8, "N2", 6), v[3], v[4]]).write());
        put(mods.join("Mod 3/romfs/GameData/T.bin"), row_table(&[v[0], v[1], (2, "C", 10), v[3], v[4]]).write());
        put(mods.join("Mod 1/romfs/GameData/Pic.dat"), b"1".to_vec());
        put(mods.join("Mod 3/romfs/GameData/Pic.dat"), b"3".to_vec());
        put(mods.join("Mod 2/mod.ini"), b"romfs = on\n".to_vec());
        let rep = merge_folder(&Dump::one(&dump), &mods, "00-Merged", true, true, None, &|_, _, _, _| None).unwrap();
        assert_eq!(rep.mods, vec!["Mod 1", "Mod 2", "Mod 3"]);
        assert_eq!(rep.files.len(), 2);
        let pic = rep.files.iter().find(|f| f.path.ends_with("Pic.dat")).unwrap();
        assert!(matches!(&pic.outcome, Outcome::Merged { conflicts } if conflicts.len() == 1 && conflicts[0].options == ["Mod 1", "Mod 3"] && conflicts[0].chosen == "Mod 1"));
        let t = rep.files.iter().find(|f| f.path.to_ascii_lowercase().ends_with("t.bin")).unwrap();
        assert!(matches!(&t.outcome, Outcome::Merged { conflicts } if conflicts.is_empty()));
        assert_eq!(rep.written.len(), 1);
        let merged = Table::read(&fs::read(&rep.written[0]).unwrap()).unwrap();
        let names = row_keys(&merged);
        assert_eq!(names, vec!["A", "N1", "B", "C", "N2", "D", "E"]);
        assert!(mods.join("00-Merged").join(MARKER).is_file());
        // a second run replaces its own folder; a folder that is not the merger's is refused
        merge_folder(&Dump::one(&dump), &mods, "00-Merged", true, true, None, &|_, _, _, _| None).unwrap();
        fs::create_dir_all(mods.join("Mine/romfs")).unwrap();
        assert!(merge_folder(&Dump::one(&dump), &mods, "Mine", true, true, None, &|_, _, _, _| None).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    fn put(p: PathBuf, b: &[u8]) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b).unwrap();
    }

    use crate::msbt::{plain, tests::file as text_file, Msbt};

    fn texts(p: &Path) -> Vec<(String, String)> {
        Msbt::read(&fs::read(p).unwrap()).unwrap().messages.iter().map(|m| (String::from_utf8(m.label.clone()).unwrap(), plain(&m.text))).collect()
    }

    #[test]
    fn texts_layouts_and_shared_files_are_merged_or_chosen() {
        let dir = std::env::temp_dir().join(format!("fateloom_assets_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (dump, mods) = (Dump::one(&dir.join("game")), dir.join("mods"));
        let text = |t: &[(&str, &str)]| text_file(t).write().unwrap();
        let game = |f: &str, b: &[u8]| put(dir.join("game").join(f), b);
        let of = |m: &str, f: &str, b: &[u8]| put(mods.join(m).join("romfs").join(f), b);
        game("GameData/T.bin", &row_table(&[(1, "A", 7)]).write());
        game("Msg/USen/Item.msbt", &text(&[("A", "a"), ("B", "b"), ("C", "c")]));
        of("One", "msg/usen/item.msbt", &text(&[("A", "one"), ("B", "b"), ("C", "c")]));
        of("Two", "Msg/USen/Item.msbt", &text(&[("A", "two"), ("B", "b"), ("C", "both")]));
        // a lone copy without a text the game has
        game("Msg/USen/Shop.msbt", &text(&[("A", "a"), ("NEW", "new")]));
        of("Two", "Msg/USen/Shop.msbt", &text(&[("A", "two")]));
        // a lone complete copy needs nothing
        game("Msg/USen/Die.msbt", &text(&[("A", "a")]));
        of("Two", "Msg/USen/Die.msbt", &text(&[("A", "two")]));
        // files that belong together: both change the model, only Two its materials and a file the game lacks
        for (f, b) in [("X.bfres", b"g"), ("X.matb", b"g"), ("Y.bfres", b"g")] { game(&format!("Character/{f}"), b); }
        for f in ["X.bfres", "Y.bfres"] { of("One", &format!("Character/{f}"), b"1"); }
        for f in ["X.bfres", "X.matb", "X.extra"] { of("Two", &format!("Character/{f}"), b"2"); }
        // only the same file twice
        for m in ["One", "Two"] { of(m, "Sound/a.opus", b"s"); }

        let merged = mods.join("00-Merged/romfs");
        let run = |picks: &[(&str, &str, &str)]| {
            let rep = merge_folder(&dump, &mods, "00-Merged", true, true, None, &|p, _, r, _| picks.iter().find(|x| x.0 == p && x.1 == r).map(|x| x.2.to_owned())).unwrap();
            let mut files = Vec::new();
            files_below(&merged, "", &mut files);
            files.sort();
            (rep, files)
        };
        let words = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        let (rep, files) = run(&[]);
        assert_eq!(files, ["Character/X.matb", "Msg/USen/Item.msbt", "Msg/USen/Shop.msbt"]);
        assert_eq!(texts(&merged.join("Msg/USen/Item.msbt")), words(&[("A", "one"), ("B", "b"), ("C", "both")]));
        assert_eq!(texts(&merged.join("Msg/USen/Shop.msbt")), words(&[("A", "two"), ("NEW", "new")]));
        // One's model wins, so Two's materials for it must not stay
        assert_eq!(fs::read(merged.join("Character/X.matb")).unwrap(), b"g");
        assert!(rep.notes.iter().any(|n| n.contains("Two's files lack 1 text your game has")), "{:?}", rep.notes);
        assert!(changed_since_merge(&dump, &mods, "00-Merged", true).is_none());

        let lead = "Character/X.bfres";
        let (rep, files) = run(&[(lead, crate::assets::WHOLE, "Two"), ("Msg/USen/Item.msbt", "A", "Two")]);
        assert_eq!(files, [lead, "Character/X.extra", "Character/X.matb", "Msg/USen/Item.msbt", "Msg/USen/Shop.msbt"][..].iter().filter(|f| !f.ends_with("extra") && !f.ends_with("matb")).copied().collect::<Vec<_>>());
        assert_eq!(fs::read(merged.join(lead)).unwrap(), b"2");
        assert_eq!(texts(&merged.join("Msg/USen/Item.msbt"))[0].1, "two");
        let picked = read_picks(&mods.join("00-Merged"));
        assert_eq!(picked.iter().map(|p| (p.path.as_str(), p.choice.as_str())).collect::<Vec<_>>(), [("Msg/USen/Item.msbt", "Two"), (lead, "Two")]);
        // the window's questions cover every place, and an answer there is the same as a pick here
        let qs = crate::explain::table_questions(&dump, &rep, "USen", &|_| unreachable!());
        assert_eq!(qs.iter().map(|q| q.picks.len()).sum::<usize>(), 2);
        let mut rep = rep;
        for q in &qs {
            let one = &q.question.options.iter().find(|o| o.name == "One").unwrap().apply;
            crate::order::trials::Preview::default().answer(&dump, &mut rep, one).unwrap();
            assert!(crate::explain::table_winners(&rep, one));
        }

        // an answer that needs no file is remembered too
        fs::remove_dir_all(mods.join("00-Merged")).unwrap();
        fs::remove_dir_all(mods.join("Two")).unwrap();
        fs::remove_dir_all(mods.join("One/romfs/msg")).unwrap();
        of("Two", "Character/Y.bfres", b"2");
        let (_, files) = run(&[("Character/Y.bfres", crate::assets::WHOLE, "One")]);
        assert!(files.is_empty());
        assert_eq!(read_picks(&mods.join("00-Merged")).len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_sound_index_follows_its_bank_even_with_a_patch() {
        let dir = std::env::temp_dir().join(format!("fateloom_banks_{}", std::process::id()));
        let (dump, mods) = (Dump::one(&dir.join("game")), dir.join("mods"));
        put(dir.join("game/GameData/T.bin"), &row_table(&[(1, "A", 7)]).write());
        for f in ["Sound/FX.bfsar", "Sound/FX.fsid.bin"] {
            for name in ["Cloud", "Rain"] {
                put(mods.join(name).join("romfs").join(f), name.as_bytes());
            }
        }
        put(mods.join("Add/romfs_ext/Sound/FX.fsid.bin.ips"), b"PATCHEOF");
        let out = mods.join("00-Merged");
        let report = merge_folder(&dump, &mods, "00-Merged", true, true, None, &|_, _, _, _| Some("Rain".into())).unwrap();
        assert_eq!(report.conflicts().len(), 1);
        assert_eq!(report.conflicts().values().next().unwrap().options, ["Cloud", "Rain"]);
        assert!(report.notes.iter().any(|n| n.contains("wrong place")));
        assert!(report.notes.iter().any(|n| n.contains("lack Sound")));
        for f in ["Sound/FX.bfsar", "Sound/FX.fsid.bin"] {
            assert_eq!(fs::read(out.join("romfs").join(f)).unwrap(), b"Rain");
        }
        assert!(changed_since_merge(&dump, &mods, "00-Merged", true).is_none());
        put(dir.join("game/Sound/FX.bfsar"), b"Cloud");
        assert!(changed_since_merge(&dump, &mods, "00-Merged", true).is_some());
        let report = merge_folder(&dump, &mods, "00-Merged", true, true, None, &|_, _, _, _| None).unwrap();
        assert!(!report.notes.iter().any(|n| n.contains("lack Sound")));
        assert_eq!(assets::family("Sound/stream/V_EN/V/EN/D_1.opus"), assets::family("Sound/lipsync/V/EN/D_1.lips"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn family_picks_survive_a_moved_question_and_replace_the_old_answer() {
        let dir = std::env::temp_dir().join(format!("fateloom_repick_{}", std::process::id()));
        let (dump, mods) = (Dump::one(&dir.join("game")), dir.join("mods"));
        put(dir.join("game/GameData/T.bin"), &row_table(&[(1, "A", 7)]).write());
        for name in ["Cloud", "Mist", "Rain"] {
            if name != "Cloud" { put(mods.join(name).join("romfs/Character/X.bfres"), name.as_bytes()); }
            put(mods.join(name).join("romfs/Character/X.matb"), name.as_bytes());
        }
        let out = mods.join("00-Merged");
        let run = |answer: Option<&str>| {
            let saved = read_picks(&out);
            let lookup = pick_lookup(&saved);
            let r = merge_folder(&dump, &mods, "00-Merged", true, true, None, &|p,s,r,w|
                answer.map(str::to_owned).or_else(|| lookup(p,s,r,w))).unwrap();
            assert!(!r.notes.iter().any(|n| n.contains("no longer applies")));
            assert_eq!(read_picks(&out).len(), 1);
            let c = r.conflicts().into_values().next().unwrap();
            assert!(c.picked);
            c.chosen.clone()
        };
        assert_eq!(run(Some("Rain")), "Rain");
        fs::rename(mods.join("Mist"), mods.join("-Mist")).unwrap();
        assert_eq!(run(None), "Rain");
        assert_eq!(run(Some("Cloud")), "Cloud");
        fs::rename(mods.join("-Mist"), mods.join("Mist")).unwrap();
        assert_eq!(run(None), "Cloud");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_winning_models_lite_material_is_preserved_in_either_order() {
        let dir = std::env::temp_dir().join(format!("fateloom_lite_{}", std::process::id()));
        let (dump, mods) = (Dump::one(&dir.join("game")), dir.join("mods"));
        put(dir.join("game/GameData/T.bin"), &row_table(&[(1, "A", 7)]).write());
        put(dir.join("game/Character/X.matb"), b"original");
        for name in ["A", "B"] { put(mods.join(name).join("romfs/Character/X.bfres"), name.as_bytes()); }
        put(mods.join("A/romfslite/Character/X.matb"), b"lite");
        put(mods.join("B/romfs/Character/X.matb"), b"other");
        let run = |first| merge_folder(&dump, &mods, "00-Merged", first, true, None, &|_,_,_,_| Some("A".into())).unwrap();
        assert!(run(true).written.is_empty());
        fs::rename(mods.join("A"), mods.join("Z")).unwrap();
        merge_folder(&dump, &mods, "00-Merged", true, true, None, &|_,_,_,_| Some("Z".into())).unwrap();
        assert_eq!(fs::read(mods.join("00-Merged/romfs/Character/X.matb")).unwrap(), b"lite");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_text_made_from_the_other_version_keeps_this_games_texts() {
        let dir = std::env::temp_dir().join(format!("fateloom_othertext_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let text = |t: &[(&str, &str)]| text_file(t).write().unwrap();
        // the tables tell which folder is which version
        let (base, update) = (crate::version::tests::table(false), crate::version::tests::table(true));
        put(dir.join("old").join(crate::version::tests::TABLE), &base);
        put(dir.join("new").join(crate::version::tests::TABLE), &update);
        put(dir.join("old/Msg/USen/Item.msbt"), &text(&[("A", "a"), ("B", "b"), ("C", "c")]));
        put(dir.join("new/Msg/USen/Item.msbt"), &text(&[("A", "a"), ("B", "b2"), ("C", "c2"), ("D", "d")]));
        put(dir.join("mods/Mod/romfs/Msg/USen/Item.msbt"), &text(&[("A", "mine"), ("B", "b"), ("C", "c")]));
        for (game, other, expected) in [
            ("new", "old", vec![("A", "mine"), ("B", "b2"), ("C", "c2"), ("D", "d")]),
            ("old", "new", vec![("A", "mine"), ("B", "b"), ("C", "c")]),
        ] {
            let mut dump = Dump::one(&dir.join(game));
            dump.older = Some(dir.join(other));
            let rep = merge_folder(&dump, &dir.join("mods"), "00-Merged", true, true, None, &|_, _, _, _| None).unwrap();
            let out = dir.join("mods/00-Merged/romfs/Msg/USen/Item.msbt");
            if game == "new" {
                assert_eq!(rep.older, [("Mod".to_owned(), "Msg/USen/Item.msbt".to_owned())]);
                assert_eq!(texts(&out), expected.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>());
                let choices = BTreeMap::from([("Mod".to_owned(), crate::version::Choice::Keep)]);
                let kept = merge_folder_with_choices(&dump, &dir.join("mods"), "00-Merged", true, true, None, &|_,_,_,_| None, &choices).unwrap();
                assert!(kept.older.is_empty());
                assert_eq!(texts(&out)[1].1, "b");
                assert!(read_picks(&dir.join("mods/00-Merged")).iter().any(crate::version::is_keep));
            } else {
                assert!(rep.older.is_empty() && !out.exists());
            }
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    fn values(p: &Path) -> Vec<(String, u32)> {
        let t = Table::read(&fs::read(p).unwrap()).unwrap();
        row_keys(&t).into_iter().enumerate().map(|(i, k)| (k, row_value(&t, i))).collect()
    }

    #[test]
    fn report_hidden_inputs_and_name_read_only_records_before_publishing() {
        let root = std::env::temp_dir().join(format!("table_notes_{}", std::process::id()));
        let (game, mods) = (root.join("game"), root.join("mods"));
        let data = |v| row_table(&[(1, "A", v)]).write();
        put(game.join("GameData/X.bin"), &data(1));
        put(mods.join("A/romfslite/GameData/X.bin"), &data(2));
        put(mods.join("B/romfs/GameData/X.bin"), &data(3));
        let run = || merge_folder(&Dump::one(&game), &mods, "00-Merged", true, true, None, &|_,_,_,_| None);
        let report = run().unwrap();
        assert!(report.notes.iter().any(|n| n.contains("A's romfslite") && n.contains("X.bin")));
        for file in ["plugin.json", "emblemweave.json"] {
            let p = mods.join("B").join(file);
            put(p.clone(), b"broken");
            assert!(manifest_overlay(crate::host::Kind::EmblemWeave, &mods.join("B")));
            assert!(!manifest_overlay(crate::host::Kind::ObeliskChamber, &mods.join("B")));
            fs::remove_file(p).unwrap();
        }
        for file in [PICKS, INPUTS] {
            let p = mods.join("00-Merged").join(file);
            let original = fs::metadata(&p).unwrap().permissions();
            let mut ro = original.clone();
            ro.set_readonly(true);
            fs::set_permissions(&p, ro).unwrap();
            let err = run().unwrap_err();
            assert!(err.contains(file) && err.contains("writable"));
            fs::set_permissions(&p, original).unwrap();
            assert_eq!(values(&report.written[0])[0].1, 3);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn warn_once_across_tables_even_on_refusal_and_never_claim_a_partial_result() {
        let root = std::env::temp_dir().join(format!("table_originals_{}", std::process::id()));
        let (game, mods) = (root.join("game"), root.join("mods"));
        let run = |write| merge_folder(&Dump::one(&game), &mods, "00-Merged", true, write, None, &|_,_,_,_| None);
        for path in ["GameData/Reliance.bin", "GameData/Y.bin"] {
            put(game.join(path), &row_table(&[(1,"a",1), (2,"b",2)]).write());
            for (m, v) in [("First",3), ("Second",4)] {
                put(mods.join(m).join("romfs").join(path), &row_table(&[(1,"a",9),(2,"b",v)]).write());
            }
            if path.contains("Reliance") {
                put(mods.join("Third/romfs").join(path), &row_table(&[(1,"a",9),(2,"b",5)]).write());
                assert!(run(false).unwrap().notes.iter().all(|n| !n.contains("edited")));
            }
        }
        assert_eq!(run(false).unwrap().notes.iter().filter(|n| n.contains("edited") && n.contains("another game version")).count(), 1);
        let mut dup = vec![(1,"a",9), (2,"b",4)];
        dup.extend([(3,"c",1),(4,"c",2)]);
        put(mods.join("Second/romfs/GameData/Y.bin"), &row_table(&dup).write());
        for write in [false,true] {
            let err = run(write).unwrap_err();
            assert!(err.contains("Nothing was written") && err.contains("Y.bin") && err.contains("edited"), "{err}");
            assert!(!err.contains("may need") && !mods.join("00-Merged").exists());
        }
        put(game.join("Old/GameData/Y.bin"), &row_table(&[(1,"a",2)]).write());
        assert_eq!(run(false).unwrap_err().matches("edited").count(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn one_mod_output_is_complete_canonical_and_checked_for_changes() {
        let dir = std::env::temp_dir().join(format!("tables_complete_{}", std::process::id()));
        let (game, mods) = (dir.join("romfs"), dir.join("mods"));
        let dump = Dump::one(&game);
        let data = |v| row_table(&[(1, "A", v)]).write();
        for path in ["GameData/One.bin", "GameData/Base.bin"] {
            put(game.join(path), &data(1));
        }
        put(game.join("Art/Model.dat"), b"original");
        put(mods.join("One/romfs/art/MODEL.dat"), b"changed");
        put(mods.join("One/romfs/gamedata/ONE.BIN"), &data(2));
        put(mods.join("One/romfs/gamedata/Base.bin"), &data(1));
        for m in ["One", "Two"] {
            put(mods.join(m).join("romfs/anim.dat"), b"same");
            put(mods.join(m).join("romfs/Icon.bin"), b"same");
        }
        let out = mods.join("00-Merged");
        let live = out.join("romfs/GameData/One.bin");
        let run = || merge_folder(&dump, &mods, "00-Merged", true, true, None, &|_, _, _, _| None);
        let stale = || changed_since_merge(&dump, &mods, "00-Merged", true);
        let report = run().unwrap();
        assert_eq!(report.files.len(), 1);
        assert_eq!(report.files[0].path, "GameData/One.bin");
        assert!(report.notes.iter().any(|n| n.contains("ONE.BIN")));
        assert!(report.notes.iter().any(|n| n.contains("MODEL.dat")));
        assert_eq!(report.written, [live.clone()]);
        assert_eq!(values(&live)[0].1, 2);
        assert_eq!(stale(), None);
        put(live.clone(), &data(3));
        assert!(stale().unwrap().contains("One.bin"));
        fs::remove_file(&live).unwrap();
        assert!(stale().is_some());
        run().unwrap();
        put(out.join("mod.ini"), b"romfs = \"off\"");
        assert!(stale().unwrap().contains("switched off"));
        assert!(run().unwrap_err().contains("switched off"));
        fs::remove_file(out.join("mod.ini")).unwrap();
        put(mods.join("One/romfs/gamedata/Base.bin"), &data(5));
        assert!(stale().is_some());
        assert_eq!(run().unwrap().written.len(), 2);
        put(game.join("GameData/One.bin"), &data(2));
        assert!(stale().is_some());
        fs::remove_file(out.join(INPUTS)).unwrap();
        put(mods.join("One/mod.ini"), b"romfs=off");
        assert!(matches!(refresh(&dump, &mods, "00-Merged", true, None, &dir.join("cap")).unwrap(), Refresh::Remade { .. }));
        assert!(!live.exists());
        assert_eq!(stale(), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn identical_tables_are_single_sources_and_new_tables_must_agree() {
        let dir = std::env::temp_dir().join(format!("tables_same_{}", std::process::id()));
        let (game, mods) = (dir.join("romfs"), dir.join("mods"));
        let dump = Dump::one(&game);
        let data = |v| row_table(&[(1, "A", v)]).write();
        put(game.join("GameData/Original.bin"), &data(1));
        for m in ["One","Two"] {
            put(mods.join(m).join("romfs/GameData/Original.bin"), &data(2));
            put(mods.join(m).join("romfs/GameData/New.bin"), &data(3));
        }
        let run = || merge_folder(&dump, &mods, "00-Merged", true, true, None, &|_, _, _, _| None);
        let report = run().unwrap();
        assert_eq!(report.written.len(), 2);
        assert!(report.files.iter().all(|f| f.mods == ["One"]));
        put(mods.join("Two/romfs/GameData/New.bin"), &data(4));
        assert!(run().unwrap_err().contains("different copies"));
        put(mods.join("Two/romfs/GameData/New.bin"), &data(3));
        put(mods.join("Two/romfs_ext/GameData/Original.bin.ips"), b"broken");
        assert!(run().unwrap_err().contains("Two"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn changes_during_merge_never_certify_old_bytes_or_replace_live_files() {
        let dir = std::env::temp_dir().join(format!("tables_race_{}", std::process::id()));
        let (game, mods) = (dir.join("romfs"), dir.join("mods"));
        let dump = Dump::one(&game);
        let data = |v| row_table(&[(1, "A", v)]).write();
        let input = mods.join("First/romfs/GameData/T.bin");
        put(game.join("GameData/T.bin"), &data(1));
        put(input.clone(), &data(2));
        put(mods.join("Second/romfs/GameData/T.bin"), &data(3));
        let merge = |pick: &dyn Fn(&str, &str, &str, &str) -> Option<String>| merge_folder(&dump, &mods, "00-Merged", true, true, None, pick);
        let live = merge(&|_, _, _, _| None).unwrap().written.remove(0);
        let snapshot = snapshot(&dump, &mods, "00-Merged", &[], true);
        let err = merge(&|_, _, _, _| {
            put(input.clone(), &data(4));
            Some("Second".into())
        })
        .unwrap_err();
        assert!(err.contains("changed during"));
        assert!(snapshot.read(&input).is_err());
        assert_eq!(values(&live)[0].1, 2);
        assert!(changed_since_merge(&dump, &mods, "00-Merged", true).is_some());
        assert_eq!(values(&merge(&|_, _, _, _| None).unwrap().written[0])[0].1, 4);
        put(mods.join("!Ahead/romfs/GameData/T.bin"), &data(5));
        assert!(merge(&|_, _, _, _| None).unwrap_err().contains("!Ahead"));
        assert_eq!(values(&live)[0].1, 4);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn resetting_the_only_change_still_writes_a_winning_game_copy() {
        let dir = std::env::temp_dir().join(format!("tables_reset_{}", std::process::id()));
        let (game, mods) = (dir.join("romfs"), dir.join("mods"));
        let dump = Dump::one(&game);
        put(game.join("GameData/T.bin"), &row_table(&[(1, "A", 1)]).write());
        put(mods.join("First/romfs/GameData/T.bin"), &row_table(&[(1, "A", 2)]).write());
        let r = merge_folder(&dump, &mods, "00-Merged", true, true, None, &|_, _, _, _| Some(crate::merge::GAME_VALUE.into())).unwrap();
        assert_eq!(values(&r.written[0])[0].1, 1);
        assert_eq!(read_picks(&mods.join("00-Merged"))[0].choice, crate::merge::GAME_VALUE);
        let run = merge_folder(&dump, &mods, "00-Merged", true, true, None, &|_, _, _, _| Some("First".into())).unwrap();
        assert_eq!(values(&run.written[0])[0].1, 2);
        assert!(read_picks(&mods.join("00-Merged")).is_empty());
        fs::remove_file(mods.join("00-Merged").join(INPUTS)).unwrap();
        refresh(&dump, &mods, "00-Merged", true, None, &dir.join("capture")).unwrap();
        assert_eq!(values(&run.written[0])[0].1, 2);
        fs::remove_dir_all(dir).unwrap();
    }

    /// The patch that makes `to` of `from` (same length).
    fn ips(from: &[u8], to: &[u8]) -> Vec<u8> {
        let mut b = b"PATCH".to_vec();
        for i in (0..from.len()).filter(|&i| from[i] != to[i]) {
            b.extend_from_slice(&(i as u32).to_be_bytes()[1..]);
            b.extend_from_slice(&[0, 1, to[i]]);
        }
        b.extend_from_slice(b"EOF");
        b
    }

    #[test]
    fn a_patch_alone_needs_a_version_and_an_explicit_update_on_a_tie() {
        let dir = std::env::temp_dir().join(format!("fateloom_patch_versions_{}", std::process::id()));
        let (old, new, mods) = (dir.join("old/romfs"), dir.join("new/romfs"), dir.join("mods"));
        let path = "GameData/T.bin";
        let v = [(1, "A", 1), (2, "B", 2), (3, "C", 3)];
        let before = row_table(&v).write();
        put(old.join(path), &before);
        put(new.join(path), &row_table(&[v[1], v[0], v[2]]).write());
        put(dir.join("old/exefs/main"), &crate::version::tests::main_file(false));
        put(dir.join("new/exefs/main"), &crate::version::tests::main_file(true));
        let dump = Dump::new(&old, Some(&new));
        let patch = mods.join("Patch/romfs_ext/GameData/T.bin.ips");
        let change = |x| ips(&before, &row_table(&[(1, "A", x), v[1], v[2]]).write());
        put(patch.clone(), &change(9));
        let scan = || crate::version::inspect(&mods, Some(&dump), None, "00-Merged", &BTreeMap::new()).unwrap();
        let r = scan();
        assert_eq!(r.mods["Patch"].version, crate::version::Version::Unknown);
        assert!(r.mods["Patch"].can_update && r.warnings().any(|s| s.contains("different row")));
        let run = |updates| merge_folder_with_updates(&dump, &mods, "00-Merged", true, true, None, &|_, _, _, _| None, &updates).unwrap();
        assert!(run(BTreeMap::new()).older.is_empty());
        assert_eq!(values(&mods.join("00-Merged/romfs").join(path))[0].1, 9);
        let r = run(BTreeMap::from([("Patch".to_owned(), true)]));
        assert_eq!(values(&r.written[0]), [("B".into(), 2), ("A".into(), 9), ("C".into(), 3)]);
        put(patch, &change(2));
        let r = crate::version::inspect(&mods, Some(&dump), None, "Unused", &BTreeMap::new()).unwrap();
        assert!(r.skipped("Patch") && r.mods["Patch"].can_update && !r.mods["Patch"].can_keep);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_add_on_keeps_the_winners_update_and_reports_unconverted_files() {
        let dir = std::env::temp_dir().join(format!("fateloom_addon_update_{}", std::process::id()));
        let (old, new, mods) = (dir.join("old/romfs"), dir.join("new/romfs"), dir.join("mods"));
        let v = [(1, "A", 1), (2, "B", 2), (3, "C", 3)];
        let u = [(1, "A", 11), (2, "B", 22), (3, "C", 33)];
        let table = |x| row_table(&[v[0], v[1], v[2], (4, "D", x)]).write();
        let moved = [v[1], v[0], v[2]];
        for p in ["T.bin", "U.bin", "V.bin"] {
            put(old.join("GameData").join(p), &row_table(&v).write());
            put(new.join("GameData").join(p), &row_table(if p == "U.bin" { &moved } else { &u }).write());
        }
        put(mods.join("Old/romfs/GameData/T.bin"), &table(4));
        put(mods.join("Old/romfs/GameData/U.bin"), &row_table(&v).write());
        put(mods.join("Old/romfs/GameData/V.bin"), &row_table(&u).write());
        put(old.join("other.txt"), b"a");
        put(new.join("other.txt"), b"b");
        put(mods.join("Old/romfs/other.txt"), b"c");
        put(mods.join("Patch/romfs_ext/GameData/T.bin.ips"), &ips(&table(4), &table(8)));
        put(dir.join("old/exefs/main"), &crate::version::tests::main_file(false));
        put(dir.join("new/exefs/main"), &crate::version::tests::main_file(true));
        let dump = Dump::new(&old, Some(&new));
        let run = |choices| merge_folder_with_updates(&dump, &mods, "00-Merged", true, true, None, &|_, _, _, _| Some("Patch".into()), &choices).unwrap();
        let r = run(BTreeMap::from([("Old".to_owned(), true)]));
        assert!(r.notes.iter().any(|s| s.contains("1 other file")));
        assert!(r.notes.iter().any(|s| s.contains("V.bin") && s.contains("supplied")));
        assert_eq!(values(&r.written[0]).iter().map(|x| x.1).collect::<Vec<_>>(), [11, 22, 33, 8]);
        assert_eq!(values(&r.written[1])[0].0, "B");
        assert!(run(BTreeMap::new()).notes.iter().any(|s| s.contains("saved choice")));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn updating_is_opt_in_per_mod_and_remembered_on_refresh() {
        let dir = std::env::temp_dir().join(format!("fateloom_older_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (base, update, mods) = (dir.join("base/romfs"), dir.join("update/romfs"), dir.join("mods"));
        let old = [(1, "A", 7), (2, "B", 3), (3, "C", 9), (4, "D", 1)];
        put(base.join("GameData/T.bin"), &row_table(&old).write());
        put(base.join("GameData/U.bin"), &row_table(&old).write());
        put(base.join("GameData/V.bin"), &row_table(&old).write());
        // the update changes B and D of T and U; V is as before
        let new = [(1, "A", 7), (2, "B", 4), (3, "C", 9), (4, "D", 2)];
        put(update.join("GameData/T.bin"), &row_table(&new).write());
        put(update.join("GameData/U.bin"), &row_table(&new).write());
        put(mods.join("Old/romfs/GameData/T.bin"), &row_table(&[(1, "A", 70), old[1], old[2], old[3]]).write());
        put(mods.join("New/romfs/GameData/T.bin"), &row_table(&[new[0], new[1], (3, "C", 90), new[3]]).write());
        // U needs the update, V is already compatible. Both belong in the output.
        put(mods.join("Old/romfs/GameData/U.bin"), &row_table(&[(1, "A", 71), old[1], old[2], old[3]]).write());
        put(mods.join("Old/romfs/GameData/V.bin"), &row_table(&[(1, "A", 72), old[1], old[2], old[3]]).write());
        put(mods.join("New/romfs/GameData/V.txt"), b"x");
        let dump = Dump::new(&base, Some(&update));
        put(base.parent().unwrap().join("exefs/main"), &crate::version::tests::main_file(false));
        put(update.parent().unwrap().join("exefs/main"), &crate::version::tests::main_file(true));
        let before = merge_folder(&dump, &mods, "00-Merged", true, true, None, &|_, _, _, _| None).unwrap();
        assert!(before.older.is_empty() && before.written.len() == 1);
        assert!(before.notes.iter().any(|n| n.contains("Old") && n.contains("131072") && n.contains("1.2.0")));
        let updates = BTreeMap::from([("Old".to_string(), true)]);
        let rep = merge_folder_with_updates(&dump, &mods, "00-Merged", true, true, None, &|_, _, _, _| None, &updates).unwrap();
        assert_eq!(rep.older, [("Old".to_string(), "GameData/T.bin".to_string()), ("Old".to_string(), "GameData/U.bin".to_string())]);
        let v = |f: &str| values(&mods.join("00-Merged/romfs/GameData").join(f)).into_iter().map(|x| x.1).collect::<Vec<_>>();
        assert_eq!(rep.written.len(), 3);
        assert_eq!(v("T.bin"), [70, 4, 90, 2]);
        assert_eq!(v("U.bin"), [71, 4, 9, 2]);
        assert!(rep.files.iter().all(|f| matches!(&f.outcome, Outcome::Merged { conflicts } if conflicts.is_empty())));
        assert_eq!(changed_since_merge(&dump, &mods, "00-Merged", true), None);
        // a table only one mod has, changed by an update after the weave, is out of date too
        put(update.join("GameData/V.bin"), &row_table(&new).write());
        assert!(changed_since_merge(&dump, &mods, "00-Merged", true).is_some());
        put(update.join("GameData/V.bin"), &row_table(&old).write());
        // a full dump of the update and the older version's folder given by hand do the same
        let full = Dump { older: Some(base.clone()), ..Dump::one(&update) };
        let rep = merge_folder(&full, &mods, "00-Merged", true, true, None, &|_, _, _, _| None).unwrap();
        assert_eq!(rep.older.len(), 2);
        assert_eq!(v("T.bin"), [70, 4, 90, 2]);
        // refresh finds the older folder in the record
        put(mods.join("Extra/romfs/GameData/T.bin"), &row_table(&[new[0], new[1], new[2], new[3], (8, "X", 8)]).write());
        assert!(matches!(refresh(&Dump::one(&update), &mods, "00-Merged", true, None, Path::new("/nonexistent-capture")).unwrap(), Refresh::Remade { .. }));
        assert_eq!(v("T.bin"), [70, 4, 90, 2, 8]);
        // a change of the older folder's table makes the merge out of date
        put(base.join("GameData/T.bin"), &row_table(&[old[0], old[1], old[2], old[3], (9, "Z", 1)]).write());
        assert!(changed_since_merge(&full, &mods, "00-Merged", true).unwrap().contains("older version"));
        let stop = BTreeMap::from([("Old".to_string(), false)]);
        let off = merge_folder_with_updates(&full, &mods, "00-Merged", true, true, None, &|_, _, _, _| None, &stop).unwrap();
        assert!(off.older.is_empty());
        assert!(!read_picks(&mods.join("00-Merged")).iter().any(crate::version::is_update));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_data_patch_is_woven_in_and_not_run_again() {
        let dir = std::env::temp_dir().join(format!("fateloom_ext_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (dump, mods) = (dir.join("romfs"), dir.join("mods"));
        let v = [(1, "A", 7), (2, "B", 3), (3, "C", 9), (4, "D", 1)];
        let game = row_table(&v).write();
        put(dump.join("GameData/T.bin"), &game);
        put(dump.join("GameData/U.bin"), &game);
        put(dump.join("GameData/Pic.dat"), b"abc");
        // Adds puts a row in front; Patch sets D by its place in the game's file; Other sets C the same way
        put(mods.join("Adds/romfs/GameData/T.bin"), &row_table(&[(9, "N", 5), v[0], v[1], v[2], v[3]]).write());
        put(mods.join("Patch/romfs_ext/gamedata/t.bin.ips"), &ips(&game, &row_table(&[v[0], v[1], v[2], (4, "D", 11)]).write()));
        put(mods.join("Other/romfs_ext/GameData/T.bin.ips"), &ips(&game, &row_table(&[v[0], v[1], (3, "C", 99), v[3]]).write()));
        // a patch of a file nobody else has also goes in the merge; one of a picture another mod replaces is only named
        put(mods.join("Patch/romfs_ext/GameData/U.bin.ips"), &ips(&game, &row_table(&[v[0], v[1], v[2], (4, "D", 11)]).write()));
        put(mods.join("Patch/romfs_ext/GameData/Pic.dat.ips"), b"PATCHEOF");
        put(mods.join("Adds/romfs/GameData/Pic.dat"), b"new");
        let d = Dump::one(&dump);
        let run = || merge_folder(&d, &mods, "00-Merged", true, true, None, &|_, _, _, _| None).unwrap();
        put(mods.join("00-Merged").join(MARKER), b"older merge");
        put(mods.join("00-Merged/romfs_ext/gamedata/t.bin.ips"), NO_CHANGE);
        let rep = run();
        let mut patches = Vec::new();
        files_below(&mods.join("00-Merged/romfs_ext"), "", &mut patches);
        assert!(patches.contains(&"GameData/T.bin.ips".into()));
        assert_eq!(rep.files.len(), 2);
        assert_eq!(rep.files.iter().find(|f| f.path.ends_with("T.bin")).unwrap().mods, ["Adds", "Other", "Patch"]);
        assert!(rep.notes.iter().any(|n| n.contains("Pic.dat") && n.contains("Patch") && n.contains("wrong place")));
        assert!(!mods.join("00-Merged/romfs/GameData/Pic.dat").exists());
        let t = mods.join("00-Merged/romfs/GameData/T.bin");
        assert_eq!(values(&t).iter().map(|x| x.1).collect::<Vec<_>>(), [5, 7, 3, 99, 11]);
        // the merged mod's own patch of the file wins over the mods' and changes nothing
        assert_eq!(fs::read(mods.join("00-Merged/romfs_ext/GameData/T.bin.ips")).unwrap(), NO_CHANGE);
        assert!(mods.join("00-Merged/romfs_ext/GameData/U.bin.ips").exists());
        assert_eq!(changed_since_merge(&d, &mods, "00-Merged", true), None);
        // Never silently shield a broken patch with an empty patch.
        put(mods.join("Patch/romfs_ext/gamedata/t.bin.ips"), b"junk");
        assert!(changed_since_merge(&d, &mods, "00-Merged", true).unwrap().contains("Patch"));
        let err = merge_folder(&d, &mods, "00-Merged", true, true, None, &|_, _, _, _| None).unwrap_err();
        assert!(err.contains("Patch"));
        assert_eq!(values(&t)[4].1, 11);
        // with the patches gone, so is ours
        fs::remove_dir_all(mods.join("Patch/romfs_ext")).unwrap();
        fs::remove_dir_all(mods.join("Other/romfs_ext")).unwrap();
        put(mods.join("Other/romfs/GameData/T.bin"), &row_table(&[(1, "A", 8), v[1], v[2], v[3]]).write());
        run();
        assert!(!mods.join("00-Merged/romfs_ext").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_removed_file_and_other_titles_are_not_merged() {
        let dir = std::env::temp_dir().join(format!("fateloom_stub_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (dump, mods) = (dir.join("romfs"), dir.join("mods"));
        let v = [(1, "A", 7), (2, "B", 3)];
        for f in ["T", "U", "W"] {
            put(dump.join(format!("GameData/{f}.bin")), &row_table(&v).write());
            put(mods.join(format!("M1/romfs/GameData/{f}.bin")), &row_table(&[(1, "A", 8), v[1]]).write());
        }
        put(mods.join("M2/romfs/GameData/T.bin"), &row_table(&[v[0], (2, "B", 4)]).write());
        put(mods.join("Takes/romfs_ext/GameData/T.bin.stub"), b"");
        put(mods.join("Takes/romfs_ext/GameData/U.bin.stub"), b"");
        // a DLC's folder and another game's: the game lays neither over its own files; its own title folder counts
        put(mods.join("04007EF01F8AF001/Dlc/romfs/GameData/W.bin"), &row_table(&[v[0], (2, "B", 5)]).write());
        put(mods.join("contents/0123456789abcdef/Else/romfs/GameData/W.bin"), &row_table(&[v[0], (2, "B", 6)]).write());
        put(mods.join("contents/04007ef01f8ae000/M3/romfs/GameData/W.bin"), &row_table(&[v[0], (2, "B", 7)]).write());
        let rep = merge_folder(&Dump::one(&dump), &mods, "00-Merged", true, true, None, &|_, _, _, _| None).unwrap();
        for (f, m) in [("GameData/T.bin", vec!["M1", "M2", "Takes"]), ("GameData/U.bin", vec!["M1", "Takes"])] {
            let x = rep.files.iter().find(|x| x.path == f).unwrap();
            assert_eq!(x.mods, m);
            assert!(matches!(&x.outcome, Outcome::Removed { by } if by == &["Takes"]));
        }
        assert_eq!(rep.written.len(), 1);
        assert_eq!(rep.files.iter().find(|x| x.path == "GameData/W.bin").unwrap().mods, ["M1", "contents/04007ef01f8ae000/M3"]);
        assert_eq!(values(&rep.written[0])[1].1, 7);
        assert_eq!(rep.notes.len(), 1);
        assert!(rep.notes[0].contains("Dlc") && rep.notes[0].contains("Else"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn picks_keep_names_with_tabs_and_line_breaks() {
        let dir = std::env::temp_dir().join(format!("fateloom_picks_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p = SavedPick { path: "GameData/T.bin".into(), sheet: "a\tb".into(), row: "row 2 (x\ny)".into(), what: "c\\d".into(), choice: "Mod\t1".into() };
        write_picks(&dir, std::slice::from_ref(&p)).unwrap();
        assert_eq!(read_picks(&dir), vec![p]);
        // a picks file from before (no first line) is not read
        fs::write(dir.join(PICKS), "GameData/T.bin\tB\tb\tM2\t1\n").unwrap();
        assert!(read_picks(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_game_folder_is_not_a_mods_folder_and_new_folders_count_as_inside() {
        let dir = std::env::temp_dir().join(format!("fateloom_wrong_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("game/mods")).unwrap();
        fs::write(dir.join("game/ObeliskChamber.exe"), b"MZ").unwrap();
        let e = merge_folder(&Dump::one(&dir), &dir.join("game"), "00-Merged", true, false, None, &|_, _, _, _| None).unwrap_err();
        assert!(e.contains("game's own folder"));
        assert!(inside_mods(&dir.join("game/mods/not/made/yet"), &dir.join("game/mods")));
        assert!(!inside_mods(&dir.join("game/capture"), &dir.join("game/mods")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn swapping_in_a_merge_replaces_the_files_and_leaves_no_spare_folders() {
        let dir = std::env::temp_dir().join(format!("fateloom_swap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mods = dir.join("mods");
        fs::create_dir_all(&mods).unwrap();
        let dir = mods.join("00-Merged");
        let live = dir.join("romfs");
        let mut w = Vec::new();
        let swap_in = |out: &Path, pending, patches: &[String], written: &mut Vec<PathBuf>, recheck: &dyn Fn() -> Result<(), String>| {
            let mut tx = crate::own::transaction::Transaction::new(&mods, "tables").unwrap();
            if out.exists() { tx.retire(out).unwrap(); }
            let stage = tx.stage("00-Merged").unwrap();
            stage_tables(&stage, out, pending, patches, written)?;
            fs::write(stage.join(MARKER), "tables").unwrap();
            recheck()?;
            tx.commit(Default::default()).map_err(|e| e.to_string())
        };
        swap_in(&dir, vec![(live.join("GameData/a.bin"), Content::Bytes(b"one".to_vec())), (live.join("GameData/b.bin"), Content::Bytes(b"b".to_vec()))], &[], &mut w, &|| Ok(()))
            .unwrap();
        assert!(dir.join(MARKER).is_file());
        swap_in(&dir, vec![(live.join("GameData/a.bin"), Content::Bytes(b"two".to_vec()))], &[], &mut w, &|| Ok(())).unwrap();
        assert_eq!(fs::read(live.join("GameData/a.bin")).unwrap(), b"two");
        assert!(!live.join("GameData/b.bin").exists());
        assert!(!dir.join("romfs.new").exists() && !dir.join("romfs.old").exists());
        // a file that can't be written leaves the last merge as it was
        let e = swap_in(&dir, vec![(live.join("GameData/a.bin"), Content::Bytes(b"three".to_vec())), (dir.join("elsewhere.bin"), Content::Bytes(b"x".to_vec()))], &[], &mut w, &|| Ok(()))
            .unwrap_err();
        assert!(e.contains("left as it was"));
        assert_eq!(fs::read(live.join("GameData/a.bin")).unwrap(), b"two");
        assert!(!dir.join("romfs.new").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn switching_a_dll_off_for_the_merge_is_no_change_but_an_update_is() {
        let dir = std::env::temp_dir().join(format!("fateloom_dllname_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let ex = dir.join("mods/Rain/exefs");
        fs::create_dir_all(&ex).unwrap();
        let (on, off) = (ex.join("Rain.dll"), ex.join("Rain.dll.fateloom-off"));
        fs::write(&on, b"one").unwrap();
        let now = || snapshot(&Dump::one(&dir.join("game")), &dir.join("mods"), "00-Merged", &[], true).lines;
        let before = now();
        assert!(before.iter().any(|l| l.starts_with("code\tRain\t")));
        let edit = |bytes: &[u8]| DllEdit {
            order: 0,
            folder: "Rain".into(),
            dll: "Rain.dll".into(),
            fingerprint: dll_fingerprint(bytes),
            key: "/gamedata/shop.bin".into(),
            steady: true,
        };
        for _ in 0..2 {
            assert!(dll_changed(&dir.join("mods"), &edit(b"one")).is_none());
            assert!(dll_changed(&dir.join("mods"), &edit(b"two")).is_some_and(|w| w.contains("changed")));
            if on.exists() {
                fs::rename(&on, &off).unwrap();
                assert_eq!(now(), before);
            }
        }
        fs::write(&off, b"two").unwrap();
        assert_ne!(now(), before);
        for gone in [off, dir.join("mods/Rain")] {
            let _ = fs::remove_file(&gone).or_else(|_| fs::remove_dir_all(&gone));
            assert!(dll_changed(&dir.join("mods"), &edit(b"two")).is_some_and(|w| w.contains("gone")));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn capture_needs_an_exe_that_knows_the_option() {
        let dir = std::env::temp_dir().join(format!("fateloom_capopt_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // the option's name split across the 1 MiB read boundary is still found
        let mut bytes = vec![0u8; (1 << 20) - 5];
        bytes.extend_from_slice(b"--capture-edits");
        bytes.extend_from_slice(&[0u8; 100]);
        fs::write(dir.join("new.exe"), &bytes).unwrap();
        fs::write(dir.join("old.exe"), vec![7u8; (1 << 20) + 300]).unwrap();
        assert!(exe_can_capture(&dir.join("new.exe")));
        assert!(!exe_can_capture(&dir.join("old.exe")));
        assert!(!exe_can_capture(&dir.join("missing.exe")));
        // an old exe is never started, and an earlier capture is kept
        fs::create_dir_all(dir.join("cap")).unwrap();
        fs::write(dir.join("cap").join(DLL_EDITS), "x").unwrap();
        assert!(capture(&dir.join("old.exe"), &dir, &dir.join("cap")).unwrap_err().contains("newer version"));
        assert!(dir.join("cap").join(DLL_EDITS).is_file());
        // a release install: the option is in fefw_rt.dll beside the exe, and that file decides
        let rel = dir.join("release");
        fs::create_dir_all(&rel).unwrap();
        fs::write(rel.join("ObeliskChamber.exe"), b"no option here").unwrap();
        fs::write(rel.join("fefw_rt.dll"), &bytes).unwrap();
        assert!(exe_can_capture(&rel.join("ObeliskChamber.exe")));
        fs::write(rel.join("fefw_rt.dll"), b"old runtime").unwrap();
        fs::write(rel.join("ObeliskChamber.exe"), &bytes).unwrap();
        assert!(!exe_can_capture(&rel.join("ObeliskChamber.exe")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dll_edits_merge_ahead_of_data_mods_and_are_listed_for_the_game() {
        assert_eq!(dll_fingerprint(b"a"), "af63dc4c8601ec8c");
        let dir = std::env::temp_dir().join(format!("obmm_dll_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (dump, mods, cap) = (dir.join("romfs"), dir.join("mods"), dir.join("capture"));
        let v = [(1, "A", 7), (2, "B", 3), (3, "C", 9), (4, "D", 1), (5, "E", 4)];
        let put = |p: PathBuf, b: Vec<u8>| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b).unwrap();
        };
        put(dump.join("GameData/T.bin"), row_table(&v).write());
        // a data mod adds N1 after A and sets D to 2; two DLLs (run in this order) add rows, the second also sets D to 5
        put(mods.join("Data mod/romfs/GameData/T.bin"), row_table(&[v[0], (9, "N1", 5), v[1], v[2], (4, "D", 2), v[4]]).write());
        put(cap.join("Pegasus/Pegasus.dll/romfs/gamedata/t.bin"), row_table(&[v[0], v[1], v[2], (8, "P1", 6), v[3], v[4]]).write());
        put(cap.join("Classes/Classes.dll/romfs/gamedata/t.bin"), row_table(&[v[0], v[1], v[2], (4, "D", 5), (7, "K1", 1), v[4]]).write());
        // The recordings count only for the same DLLs.
        let pegasus = dll_fingerprint(b"pegasus");
        let classes = dll_fingerprint(b"classes");
        put(mods.join("Pegasus/exefs/Pegasus.dll"), b"pegasus".to_vec());
        put(mods.join("Classes/exefs/Classes.dll"), b"classes".to_vec());
        put(cap.join(DLL_EDITS), format!("# list\n0\tPegasus\tPegasus.dll\t{pegasus}\t/gamedata/t.bin\tsteady\n1\tClasses\tClasses.dll\t{classes}\t/gamedata/t.bin\tsteady\n").into_bytes());
        // run one after the other the two edits give what each gives alone, put together
        put(cap.join("_together/romfs/gamedata/t.bin"), row_table(&[v[0], v[1], v[2], (8, "P1", 6), (4, "D", 5), (7, "K1", 1), v[4]]).write());
        let rep = merge_folder(&Dump::one(&dump), &mods, "00-Merged", true, true, Some(&cap), &|_, _, _, _| None).unwrap();
        assert_eq!(rep.files.len(), 1);
        let f = &rep.files[0];
        // the last DLL edit first, then the earlier one, then the data mods
        assert_eq!(f.mods, vec!["Classes (DLL)", "Pegasus (DLL)", "Data mod"]);
        let Outcome::Merged { conflicts } = &f.outcome else { panic!("{:?}", f.outcome) };
        // D changed by Classes (5) and the data mod (2): Classes wins by default
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].options, ["Classes (DLL)", "Data mod", crate::merge::GAME_VALUE]);
        let merged = Table::read(&fs::read(&rep.written[0]).unwrap()).unwrap();
        let names = row_keys(&merged);
        assert_eq!(names, vec!["A", "N1", "B", "C", "P1", "D", "K1", "E"]);
        let list = fs::read_to_string(mods.join("00-Merged").join(DLL_EDITS)).unwrap();
        // a capture folder inside the mods folder is refused
        assert!(merge_folder(&Dump::one(&dump), &mods, "00-Merged", true, false, Some(&mods), &|_, _, _, _| None).is_err());
        assert!(list.contains(&format!("Classes\tClasses.dll\t/gamedata/t.bin\t{classes}")));
        assert!(list.contains(&format!("Pegasus\tPegasus.dll\t/gamedata/t.bin\t{pegasus}")));
        // A left-out DLL still ran during capture. Its edit must be
        // included in the comparison but absent from the merged table.
        put(dir.join("exefs/main"), crate::version::tests::main_file(false));
        let hook = mods.join("Classes/exefs/x.sites");
        put(hook.clone(), format!("@nsobid {}\n", crate::version::UPDATE).into_bytes());
        let rep = merge_folder(&Dump::one(&dump), &mods, "00-Merged", true, true, Some(&cap), &|_, _, _, _| None).unwrap();
        assert_eq!(rep.files[0].mods, ["Pegasus (DLL)", "Data mod"]);
        assert!(rep.kept_live[0].2.contains("another game version"));
        fs::remove_file(hook).unwrap();
        // a code mod that says merge_tables = off is left out: its rows are not in the merged file and the game is not told to skip it
        put(mods.join("Classes/exefs/Classes.dll"), b"MZ".to_vec());
        put(mods.join("Classes/mod.ini"), b"merge_tables = off\n".to_vec());
        let rep = merge_folder(&Dump::one(&dump), &mods, "00-Merged", true, true, Some(&cap), &|_, _, _, _| None).unwrap();
        assert_eq!(rep.files[0].mods, vec!["Pegasus (DLL)", "Data mod"]);
        assert_eq!(rep.kept_live, vec![("Classes".to_string(), "/gamedata/t.bin".to_string(), "its mod.ini says merge_tables = off".to_string())]);
        let list = fs::read_to_string(mods.join("00-Merged").join(DLL_EDITS)).unwrap();
        assert!(list.contains("Pegasus") && !list.contains("Classes"));
        let _ = fs::remove_dir_all(&dir);
    }


    #[test]
    fn switching_a_mod_off_is_seen_and_refresh_keeps_the_picks() {
        let dir = std::env::temp_dir().join(format!("obmm_refresh_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (dump, mods) = (dir.join("romfs"), dir.join("mods"));
        let v = [(1, "A", 7), (2, "B", 3), (3, "C", 9), (4, "D", 1), (5, "E", 4)];
        let put = |p: PathBuf, b: Vec<u8>| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b).unwrap();
        };
        put(dump.join("GameData/T.bin"), row_table(&v).write());
        put(mods.join("M1/romfs/GameData/T.bin"), row_table(&[v[0], (2, "B", 5), v[2], v[3], v[4]]).write());
        put(mods.join("M2/romfs/GameData/T.bin"), row_table(&[v[0], (2, "B", 6), v[2], v[3], (6, "N2", 1), v[4]]).write());
        put(mods.join("M3/romfs/GameData/T.bin"), row_table(&[v[0], v[1], v[2], (7, "N3", 2), v[3], v[4]]).write());
        // a DLL-only mod: its exefs (DLL + settings) is part of the record
        put(mods.join("Code/exefs/Code.dll"), b"MZ1".to_vec());
        put(mods.join("Code/exefs/Code.ini"), b"feature = on".to_vec());
        let rep = merge_folder(&Dump::one(&dump), &mods, "00-Merged", true, true, None, &|_, _, _, _| Some("M2".to_string())).unwrap();
        assert_eq!(rep.written.len(), 1);
        assert_eq!(changed_since_merge(&Dump::one(&dump), &mods, "00-Merged", true), None);
        let none = Path::new("/nonexistent-capture");
        assert!(matches!(refresh(&Dump::one(&dump), &mods, "00-Merged", true, None, none).unwrap(), Refresh::UpToDate));
        // the DLL's own settings change
        put(mods.join("Code/exefs/Code.ini"), b"feature = off".to_vec());
        assert!(changed_since_merge(&Dump::one(&dump), &mods, "00-Merged", true).unwrap().contains("Code"));
        assert!(matches!(refresh(&Dump::one(&dump), &mods, "00-Merged", true, None, none).unwrap(), Refresh::Remade { .. }));
        // the DLL mod switched off in mod.ini
        put(mods.join("Code/mod.ini"), b"exefs = off\n".to_vec());
        assert!(changed_since_merge(&Dump::one(&dump), &mods, "00-Merged", true).unwrap().contains("Code"));
        // a data mod switched off: made again without it, the B pick still applied where it still means something
        put(mods.join("M3/mod.ini"), b"romfs = off\n".to_vec());
        let Refresh::Remade { report, .. } = refresh(&Dump::one(&dump), &mods, "00-Merged", true, None, none).unwrap() else { panic!() };
        assert_eq!(report.files[0].mods, vec!["M1", "M2"]);
        let Outcome::Merged { conflicts } = &report.files[0].outcome else { panic!() };
        assert!(conflicts[0].picked && conflicts[0].chosen == "M2");
        assert!(matches!(refresh(&Dump::one(&dump), &mods, "00-Merged", true, None, none).unwrap(), Refresh::UpToDate));
        // Missing records can never certify old output. Rebuild from the sources and saved picks.
        fs::remove_file(mods.join("00-Merged").join(INPUTS)).unwrap();
        let before = fs::read(&report.written[0]).unwrap();
        assert!(matches!(refresh(&Dump::one(&dump), &mods, "00-Merged", true, None, none).unwrap(), Refresh::Remade { .. }));
        assert_eq!(fs::read(&report.written[0]).unwrap(), before);
        assert!(matches!(refresh(&Dump::one(&dump), &mods, "00-Merged", true, None, none).unwrap(), Refresh::UpToDate));
        // a capture folder inside the mods folder is refused before anything is emptied
        put(mods.join("M1/mod.ini"), b"romfs = on\n".to_vec());
        put(mods.join("Code/mod.ini"), b"exefs = on\n".to_vec());
        // an "exe" that knows the option but can't be started (not a program), so the capture gets as far as starting it
        // The runtime must point at the same originals before capture.
        put(dir.join("ObeliskChamber.ini"), b"[fs]\nromfs = romfs\n".to_vec());
        let fake_exe = dir.join("fake.exe");
        put(fake_exe.clone(), b"--capture-edits".to_vec());
        assert!(refresh(&Dump::one(&dump), &mods, "00-Merged", true, Some((&fake_exe, &dir)), &mods.join("M1")).is_err());
        assert!(mods.join("M1/romfs/GameData/T.bin").is_file());
        // a capture that fails (the exe can't start) still makes the merge again, from the data mods alone
        let Refresh::Remade { captured, capture_failed, .. } = refresh(&Dump::one(&dump), &mods, "00-Merged", true, Some((&fake_exe, &dir)), &dir.join("cap")).unwrap() else { panic!() };
        assert!(!captured && capture_failed.is_some());
        assert!(dir.join("cap").join(CAPTURE_MARKER).is_file());
        // a folder left part-way by a stopped capture (copies, no list) is ours by its marker and emptied next time
        put(dir.join("cap/Code/Code.dll/romfs/x.bin"), b"half".to_vec());
        put(mods.join("Code/exefs/Code.ini"), b"feature = again".to_vec());
        let Refresh::Remade { capture_failed, .. } = refresh(&Dump::one(&dump), &mods, "00-Merged", true, Some((&fake_exe, &dir)), &dir.join("cap")).unwrap() else { panic!() };
        assert!(!capture_failed.unwrap().contains("choose another folder"));
        assert!(!dir.join("cap/Code").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsteady_and_dependent_dll_edits_stay_with_the_game() {
        let dir = std::env::temp_dir().join(format!("obmm_live_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (dump, mods, cap) = (dir.join("romfs"), dir.join("mods"), dir.join("capture"));
        let v = [(1, "A", 7), (2, "B", 3), (3, "C", 9), (4, "D", 1), (5, "E", 4)];
        let put = |p: PathBuf, b: Vec<u8>| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b).unwrap();
        };
        put(dump.join("GameData/T.bin"), row_table(&v).write());
        put(dump.join("GameData/U.bin"), row_table(&v).write());
        put(mods.join("Data mod/romfs/GameData/T.bin"), row_table(&[v[0], (9, "N1", 5), v[1], v[2], v[3], v[4]]).write());
        put(mods.join("Data mod/romfs/GameData/U.bin"), row_table(&[v[0], (9, "N1", 5), v[1], v[2], v[3], v[4]]).write());
        // T: Dice's edit changes from run to run; Steady's does not. U: X adds a row, Y alone adds nothing, but run after X it
        // changes X's row (it looks for it), so run together they give a row neither copy has
        put(cap.join("Dice/Dice.dll/romfs/gamedata/t.bin"), row_table(&[v[0], v[1], (3, "C", 77), v[3], v[4]]).write());
        put(cap.join("Steady/Steady.dll/romfs/gamedata/t.bin"), row_table(&[v[0], v[1], v[2], v[3], (5, "E", 8)]).write());
        put(cap.join("X/X.dll/romfs/gamedata/u.bin"), row_table(&[v[0], v[1], v[2], (8, "X1", 6), v[3], v[4]]).write());
        put(cap.join("Y/Y.dll/romfs/gamedata/u.bin"), row_table(&[v[0], v[1], v[2], v[3], (5, "E", 2)]).write());
        put(cap.join("_together/romfs/gamedata/u.bin"), row_table(&[v[0], v[1], v[2], (8, "X1", 99), v[3], (5, "E", 2)]).write());
        for m in ["Dice", "Steady", "X", "Y"] {
            put(mods.join(format!("{m}/exefs/{m}.dll")), m.as_bytes().to_vec());
        }
        put(
            cap.join(DLL_EDITS),
            format!(
                "0\tDice\tDice.dll\t{}\t/gamedata/t.bin\tchanges\n1\tSteady\tSteady.dll\t{}\t/gamedata/t.bin\tsteady\n2\tX\tX.dll\t{}\t/gamedata/u.bin\tsteady\n3\tY\tY.dll\t{}\t/gamedata/u.bin\tsteady\n",
                dll_fingerprint(b"Dice"), dll_fingerprint(b"Steady"), dll_fingerprint(b"X"), dll_fingerprint(b"Y")
            ).into_bytes(),
        );
        let rep = merge_folder(&Dump::one(&dump), &mods, "00-Merged", true, true, Some(&cap), &|_, _, _, _| None).unwrap();
        // T: with Dice in the file, Steady's edit cannot be checked against the two run together, so both stay with the game.
        // U: the edits build on each other. The two static tables still belong in the output.
        assert_eq!(rep.files.len(), 2);
        assert!(rep.files.iter().all(|f| f.mods == ["Data mod"]));
        let live: Vec<(&str, &str)> = rep.kept_live.iter().map(|(m, f, _)| (m.as_str(), f.as_str())).collect();
        assert_eq!(live, vec![("Dice", "/gamedata/t.bin"), ("Steady", "/gamedata/t.bin"), ("X", "/gamedata/u.bin"), ("Y", "/gamedata/u.bin")]);
        assert!(rep.kept_live[1].2.contains("changes from run to run") && rep.kept_live[2].2.contains("build on each other"));
        assert!(!mods.join("00-Merged").join(DLL_EDITS).exists());
        // edits that do not build on each other pass the same check
        put(cap.join("_together/romfs/gamedata/u.bin"), row_table(&[v[0], v[1], v[2], (8, "X1", 6), v[3], (5, "E", 2)]).write());
        let rep = merge_folder(&Dump::one(&dump), &mods, "00-Merged", true, true, Some(&cap), &|_, _, _, _| None).unwrap();
        assert_eq!(rep.files.iter().find(|f| f.path.ends_with("U.bin")).unwrap().mods, vec!["Y (DLL)", "X (DLL)", "Data mod"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pick_belongs_to_its_mod_and_a_priority_change_renames_the_merge() {
        let dir = std::env::temp_dir().join(format!("obmm_pickmod_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (dump, mods) = (dir.join("romfs"), dir.join("mods"));
        let v = [(1, "A", 7), (2, "B", 3), (3, "C", 9), (4, "D", 1), (5, "E", 4)];
        let put = |p: PathBuf, b: Vec<u8>| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b).unwrap();
        };
        put(dump.join("GameData/T.bin"), row_table(&v).write());
        // all three change B; the player picks M2's version over M1's, and nothing for M3
        put(mods.join("M1/romfs/GameData/T.bin"), row_table(&[v[0], (2, "B", 5), v[2], v[3], v[4]]).write());
        put(mods.join("M2/romfs/GameData/T.bin"), row_table(&[v[0], (2, "B", 6), v[2], v[3], v[4]]).write());
        put(mods.join("M3/romfs/GameData/T.bin"), row_table(&[v[0], (2, "B", 8), v[2], v[3], v[4]]).write());
        let rep = merge_folder(&Dump::one(&dump), &mods, "00-Merged", true, true, None, &|_, _, row, _| (row == "B").then(|| "M2".to_string())).unwrap();
        let value = |p: &Path| row_value(&Table::read(&fs::read(p).unwrap()).unwrap(), 1);
        assert_eq!(value(&rep.written[0]), 6);
        let saved = read_picks(&mods.join("00-Merged"));
        assert_eq!(saved.len(), 1);
        assert_eq!((saved[0].row.as_str(), saved[0].what.as_str(), saved[0].choice.as_str()), ("B", "値", "M2"));
        // M2 switched off: its pick is not handed to M3 (M1, the winner, keeps the row)
        put(mods.join("M2/mod.ini"), b"romfs = off\n".to_vec());
        let none = Path::new("/nonexistent-capture");
        let Refresh::Remade { report, .. } = refresh(&Dump::one(&dump), &mods, "00-Merged", true, None, none).unwrap() else { panic!() };
        assert_eq!(report.files[0].mods, vec!["M1", "M3"]);
        assert_eq!(value(&report.written[0]), 5);
        // the priority setting changed: the merged mod is found under its other name, renamed and made again (M3 now wins)
        assert!(matches!(refresh(&Dump::one(&dump), &mods, "zz-Merged", false, None, none).unwrap(), Refresh::NoMerge));
        assert!(adopt_other_name(&mods, "zz-Merged").unwrap());
        let Refresh::Remade { report, .. } = refresh(&Dump::one(&dump), &mods, "zz-Merged", false, None, none).unwrap() else { panic!() };
        // M2's pick found nothing to answer while M2 was off, and is still there for when it is back
        assert!(read_picks(&mods.join("zz-Merged")).iter().any(|p| p.choice == "M2"));
        assert!(!mods.join("00-Merged").exists() && mods.join("zz-Merged").join(MARKER).is_file());
        assert_eq!(report.files[0].mods, vec!["M3", "M1"]);
        assert_eq!(value(&report.written[0]), 8);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_merge_that_fails_early_leaves_the_last_merge_and_settings_count() {
        let dir = std::env::temp_dir().join(format!("obmm_stop_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (dump, mods) = (dir.join("romfs"), dir.join("mods"));
        let v = [(1, "A", 7), (2, "B", 3), (3, "C", 9)];
        let put = |p: PathBuf, b: Vec<u8>| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b).unwrap();
        };
        put(dump.join("GameData/T.bin"), row_table(&v).write());
        put(mods.join("M1/romfs/GameData/T.bin"), row_table(&[v[0], (2, "B", 5), v[2]]).write());
        put(mods.join("M2/romfs/GameData/T.bin"), row_table(&[v[0], v[1], (3, "C", 1)]).write());
        merge_folder(&Dump::one(&dump), &mods, "00-Merged", true, true, None, &|_, _, _, _| None).unwrap();
        put(mods.join("00-Merged").join(DLL_EDITS), b"Code\tCode.dll\t/gamedata/t.bin\t0\n".to_vec());
        let before = fs::read(mods.join("00-Merged/romfs/GameData/T.bin")).unwrap();
        // a capture folder that does not read stops the merge before anything is cleared: the last merge stays as it was
        assert!(merge_folder(&Dump::one(&dump), &mods, "00-Merged", true, true, Some(&dir.join("missing")), &|_, _, _, _| None).is_err());
        assert!(mods.join("00-Merged").join(DLL_EDITS).exists());
        assert_eq!(fs::read(mods.join("00-Merged/romfs/GameData/T.bin")).unwrap(), before);
        // The hand-added DLL list is still there. It was never part of the
        // published result, so removing it restores the original state.
        assert!(changed_since_merge(&Dump::one(&dump), &mods, "00-Merged", true).unwrap().contains(DLL_EDITS));
        fs::remove_file(mods.join("00-Merged").join(DLL_EDITS)).unwrap();
        assert!(changed_since_merge(&Dump::one(&dump), &mods, "00-Merged", true).is_none());
        // the mod order setting changing counts as a change
        assert!(changed_since_merge(&Dump::one(&dump), &mods, "00-Merged", false).unwrap().contains("which mod wins"));
        let _ = fs::remove_dir_all(&dir);
    }
}
