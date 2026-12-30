//! A whole mods folder: every RomFS file two or more mods replace, merged where it is a data table, and the result written as one
//! more mod (`00-Merged` by default) that wins over the others because its name sorts first. The mods themselves are never changed.
//!
//! Order follows the program the player plays on (host.rs): the mod that would win a data file there is the winner of each
//! conflict unless the player picks another. All mods' copies of a table are merged at once (merge.rs).
//! A file that is not a table, or has no original in the dump, can't be merged: the report names the mod whose copy the game uses.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::code::find_mods;
use crate::copies::{copy_of, Ext, NO_CHANGE};
use crate::merge::{merge_tables, Conflict};
use crate::sheet::{Body, Sheets};
use crate::table::Table;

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
    /// Path inside romfs/, as the winning mod spells it.
    pub path: String,
    /// The mods with a copy, winner first.
    pub mods: Vec<String>,
    pub outcome: Outcome,
}

#[derive(Debug, Default)]
pub struct FolderReport {
    pub mods: Vec<String>,
    pub files: Vec<FileClash>,
    /// Files written into the output mod.
    pub written: Vec<PathBuf>,
    /// Code mods' captured file edits that were left out of the merge, so the game runs them itself at each start on top of the
    /// merged file: (mod folder, file, why). Why: its mod.ini says `merge_tables = off`; the edit gave a different file on a second
    /// run; or the code mods' edits of the file build on each other.
    pub kept_live: Vec<(String, String, String)>,
    /// (mod, file) for each copy made for the game version before the update: only the mod's own changes went into the merge.
    pub older: Vec<(String, String)>,
    /// What the player should know about a mod's part in the merge, in words.
    pub notes: Vec<String>,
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
            .find_map(|r| find_ci(r, rel).and_then(|q| q.strip_prefix(r).ok().map(|x| x.to_string_lossy().replace('\\', "/"))))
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
    let Ok(b) = fs::read(dir.join("mod.ini")) else { return true };
    let mut on = true;
    for line in String::from_utf8_lossy(&b).trim_start_matches('\u{feff}').lines() {
        let line = line.split(['#', ';']).next().unwrap_or("");
        let Some((k, v)) = line.split_once('=') else { continue };
        if k.trim().eq_ignore_ascii_case(part) {
            on = !matches!(v.trim().to_ascii_lowercase().as_str(), "off" | "0" | "false" | "no");
        }
    }
    on
}

/// True when two copies of a table hold the same rows in each sheet, whatever their order (row numbers and source lines left
/// out). Tables that don't read as sheets are compared as written.
fn same_rows(a: &Table, b: &Table) -> bool {
    let (Ok(sa), Ok(sb)) = (Sheets::read(a), Sheets::read(b)) else { return a.write() == b.write() };
    if sa.sheets.len() != sb.sheets.len() {
        return false;
    }
    let rows = |s: &crate::sheet::Sheet| -> Vec<String> {
        let mut v: Vec<String> = match &s.body {
            Body::Rows(r) => r.iter().map(|r| format!("{:?}", (&r.key, r.f12, r.f14, &r.cells, &r.gaps))).collect(),
            Body::Groups(g) => g.iter().flat_map(|g| g.rows.iter().map(move |r| format!("{:?}", (&g.key, g.f14, g.w28, &r.key, r.f12, r.f14, &r.cells, &r.gaps)))).collect(),
        };
        v.sort();
        v
    };
    sa.sheets.iter().zip(&sb.sheets).all(|(x, y)| x.same_layout(y) && rows(x) == rows(y))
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
    dir.join("romfs").is_dir() || (crate::host::reads_romfs_ext() && dir.join("romfs_ext").is_dir())
}

fn romfs_on(dir: &Path) -> bool {
    part_on(dir, "romfs")
}

/// What a merge was made from, written into the merged mod as `merge_inputs.txt`; `refresh` makes the merge again when it differs.
/// One line per fact, sorted: each mod's romfs / exefs switches; each RomFS file of each mod that is on (size and time, not the
/// bytes: a pack can hold gigabytes); for each code mod that is on, a fingerprint over every file of its exefs/ (the DLL and its
/// settings files) and the small files beside its mod.ini (settings, whatever their type; not logs), so switching a DLL off,
/// updating it or changing its settings all count; a merged file's copies by content;
/// the dump's copy of each file that was merged.
pub fn merge_state(dump_romfs: &Dump, mods_root: &Path, out_name: &str, merged: &[String], first_wins: bool) -> Vec<String> {
    // which program's rules and which mod wins: a change of either changes every default
    let mut out = vec![format!("program\t{:?}", crate::host::kind()), format!("order\t{}", if first_wins { "first" } else { "last" })];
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
                // a clashing table is compared by what it holds (a copy tool can keep size and time); the rest, which can be
                // gigabytes of models and sound, by size and time
                let p = d.join("romfs").join(&f);
                let what = if f.to_ascii_lowercase().ends_with(".bin") && merged.iter().any(|m| m.eq_ignore_ascii_case(&f)) { fs::read(&p).map(|b| format!("content {}", dll_fingerprint(&b))).unwrap_or_else(|_| "missing".into()) } else { meta(&p) };
                out.push(format!("file\t{name}\t{f}\t{what}"));
            }
        }
        if r && crate::host::reads_romfs_ext() {
            let ext = d.join("romfs_ext");
            let mut files = Vec::new();
            files_below(&ext, "", &mut files);
            for f in files {
                let low = f.to_ascii_lowercase();
                if low.ends_with(".stub") {
                    out.push(format!("ext\t{name}\t{f}\tremoved"));
                } else if low.ends_with(".ips") {
                    out.push(format!("ext\t{name}\t{f}\t{}", fs::read(ext.join(&f)).map(|b| dll_fingerprint(&b)).unwrap_or_else(|_| "missing".into())));
                }
            }
        }
        let ex = d.join("exefs");
        if e && ex.is_dir() {
            let mut files = Vec::new();
            files_below(&ex, "", &mut files);
            if files.iter().any(|f| f.to_ascii_lowercase().ends_with(".dll")) {
                files.sort();
                let mut all = Vec::new();
                for f in &files {
                    all.extend_from_slice(f.as_bytes());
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
    for f in merged {
        out.push(format!("dump\t{f}\t{}", dump_romfs.find(f).map(|p| meta(&p)).unwrap_or_else(|| "missing".into())));
    }
    // tables an update may have changed: one mod's older copy is enough to weave them
    if let Some(d) = &dump_romfs.older {
        out.push(format!("older-romfs\t{}", d.display()));
    }
    let mut tables: Vec<String> = out
        .iter()
        .filter_map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            let f = c.get(2)?.to_ascii_lowercase();
            match c[0] {
                "file" => Some(f),
                "ext" => f.strip_suffix(".ips").map(String::from),
                _ => None,
            }
        })
        .filter(|f| f.ends_with(".bin"))
        .collect();
    tables.sort();
    tables.dedup();
    for f in tables {
        if let Some(p) = dump_romfs.older_copy(&f) {
            out.push(format!("older\t{f}\t{}\t{}", meta(&p), dump_romfs.find(&f).map(|p| meta(&p)).unwrap_or_else(|| "missing".into())));
        }
    }
    out.sort();
    out
}

/// Written into the merged mod: what it was made from, and the picks it used.
pub const INPUTS: &str = "merge_inputs.txt";
pub const PICKS: &str = "picks.tsv";

/// None when the merged mod `out_name` was made from the mods as they are now; else what changed, in words. A folder without a
/// record (never merged, or made before records) counts as changed.
pub fn changed_since_merge(dump_romfs: &Dump, mods_root: &Path, out_name: &str, first_wins: bool) -> Option<String> {
    let out_root = mods_root.join(out_name);
    let Ok(old) = fs::read_to_string(out_root.join(INPUTS)) else { return Some("no record of what the merge was made from".into()) };
    let old: Vec<&str> = old.lines().filter(|l| !l.starts_with('#') && !l.starts_with("capture\t")).collect();
    if !old.iter().any(|l| l.starts_with("program\t")) {
        return Some("it was made by an earlier Fateloom version".into());
    }
    let merged: Vec<String> = old.iter().filter_map(|l| l.strip_prefix("dump\t")).map(|l| l.split('\t').next().unwrap_or("").to_string()).collect();
    let now = merge_state(dump_romfs, mods_root, out_name, &merged, first_wins);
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
            ("dump", _) => format!("the game's {} changed", c[1]),
            ("order", _) => "the setting for which mod wins a file changed".to_string(),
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

impl SavedPick {
    pub fn fits(&self, path: &str, sheet: &str, row: &str, what: &str) -> bool {
        self.path.eq_ignore_ascii_case(path) && self.sheet == sheet && self.row == row && self.what == what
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
    let mut text = format!("{PICKS_HEAD}\n");
    for p in picks {
        text += &pick_line(p);
    }
    fs::write(out_root.join(PICKS), text).map_err(|e| e.to_string())
}

pub fn read_picks(out_root: &Path) -> Vec<SavedPick> {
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

fn files_below(d: &Path, rel: &str, out: &mut Vec<String>) {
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

/// Merges the RomFS clashes of the mods in `mods_root` against the dump's `romfs` folder. With `write`, the merged tables go into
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
    // a mod's own folder or the game's folder chosen by mistake: the merged mod would land where nothing loads it
    let looks_wrong = mods_root.join("romfs").is_dir()
        || mods_root.join("exefs").is_dir()
        || ["ObeliskChamber.exe", "fefw.exe", "EmblemWeave.exe"].iter().any(|n| mods_root.join(n).is_file());
    if looks_wrong {
        return Err(format!("{} looks like a single mod or the game's own folder, not the folder your mods are in", mods_root.display()));
    }
    let mut mods: Vec<(String, PathBuf)> =
        find_mods(mods_root).into_iter().filter(|(n, d)| n != out_name && !d.join(MARKER).is_file() && has_data(d) && romfs_on(d)).collect();
    // fefw-recomp and EmblemWeave sort the whole folder path (title folder included); the others the mod's own name
    let key = |n: &str| -> String { if crate::host::fefw_family() { n.to_string() } else { order_name(n).to_string() } };
    mods.sort_by(|a, b| crate::host::order_by(first_wins, &key(&a.0), &key(&b.0)));
    if !first_wins {
        mods.reverse();
    }
    let mut rep = FolderReport { mods: mods.iter().map(|(n, _)| n.clone()).collect(), ..Default::default() };
    // lower-case path -> (spelling, mods with a copy in winning order)
    let mut by_path: BTreeMap<String, (String, Vec<usize>)> = BTreeMap::new();
    let mut ext = Ext::default();
    for (i, (_, d)) in mods.iter().enumerate() {
        if crate::host::reads_romfs_ext() {
            let mut files = Vec::new();
            files_below(&d.join("romfs_ext"), "", &mut files);
            files.sort();
            ext.add(i, &d.join("romfs_ext"), &files);
        }
        let mut files = Vec::new();
        files_below(&d.join("romfs"), "", &mut files);
        for f in files {
            let e = by_path.entry(f.to_ascii_lowercase()).or_insert_with(|| (f.clone(), Vec::new()));
            if !e.1.contains(&i) {
                e.1.push(i);
            }
        }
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
    if write && out_root.exists() && !out_root.join(MARKER).is_file() {
        return Err(format!("{} exists and is not the merger's own folder; rename it or move it out of the mods folder", out_root.display()));
    }
    // the picks the last merge used: kept when they find nothing to answer this time (their mod is off), for when it is back
    let old_picks = read_picks(&out_root);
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
            let all: Vec<DllEdit> = read_dll_edits(d)?.into_iter().filter(|e| e.copy(d).is_some()).collect();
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
                    let read = |p: &Path| fs::read(p).ok().and_then(|b| Table::read(&b).ok());
                    let together = find_ci(&d.join("_together").join("romfs"), rel).and_then(|p| read(&p));
                    let base = dump_romfs.find(rel).and_then(|p| read(&p));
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
                    let why = if !wanted {
                        Some("its mod.ini says merge_tables = off")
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
    let mut pending: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    // files whose mods' patches are in the merged copy
    let mut pending_ext: Vec<String> = Vec::new();
    for (lower, (path, idx)) in by_path {
        let mut file_dlls: Vec<&DllEdit> = dlls.iter().filter(|e| e.key.trim_start_matches('/').eq_ignore_ascii_case(&lower)).collect();
        file_dlls.sort_by(|a, b| b.order.cmp(&a.order));
        // every mod with a copy or a patch of the file, in winning order
        let ips = ext.ips.get(&lower).map(Vec::as_slice).unwrap_or_default();
        let ips_of = |i: usize| ips.iter().find(|(k, _)| *k == i).map(|(_, p)| p.as_path());
        let mut part: Vec<usize> = idx.iter().copied().chain(ips.iter().map(|(k, _)| *k)).collect();
        part.sort();
        part.dedup();
        let own = |i: usize| idx.contains(&i).then(|| find_ci(&mods[i].1.join("romfs"), &path)).flatten();
        // (two DLLs of one mod are told apart by their file names, so a pick belongs to one of them)
        let mut names: Vec<String> = file_dlls
            .iter()
            .map(|e| if file_dlls.iter().filter(|x| x.folder == e.folder).count() > 1 { format!("{}/{} (DLL)", e.folder, e.dll) } else { format!("{} (DLL)", e.folder) })
            .collect();
        let gone = ext.removed_by(&lower);
        if !gone.is_empty() {
            // taken out of the game whoever has a copy, so a merged one would go too
            names.extend(part.iter().filter(|i| !gone.contains(i)).map(|&i| mods[i].0.clone()));
            if !names.is_empty() {
                let by: Vec<String> = gone.iter().map(|&i| mods[i].0.clone()).collect();
                if !lower.ends_with(".bin") {
                    *removed.entry(by.join(" and ")).or_insert(0usize) += 1;
                    continue;
                }
                rep.files.push(FileClash { path, mods: names.into_iter().chain(by.iter().cloned()).collect(), outcome: Outcome::Removed { by } });
            }
            continue;
        }
        let bytes = |p: Option<PathBuf>| p.and_then(|p| fs::read(p).ok());
        // the table as it was before the game's update, where that changed it
        let is_bin = lower.ends_with(".bin");
        let (mut game, mut old) = (None, None);
        if is_bin {
            old = bytes(dump_romfs.older_copy(&path));
            if old.is_some() || part.len() + file_dlls.len() >= 2 {
                game = bytes(dump_romfs.find(&path));
            }
            old = old.filter(|o| game.as_ref().is_some_and(|g| g != o && Table::looks_like(g)));
        }
        let lone = part.len() + file_dlls.len() < 2;
        if lone && (old.is_none() || part.is_empty()) {
            continue;
        }
        if game.is_none() {
            game = bytes(dump_romfs.find(&path));
        }
        // not merged: the winning data mod's file (or the game's), with every DLL edit run on top at start as before
        let used = idx.first().map(|&i| mods[i].0.clone()).unwrap_or_else(|| "the game".into())
            + if ips.is_empty() { "" } else { " (with a mod's patch on top, which may hit the wrong place)" }
            + if file_dlls.is_empty() { "" } else { " (code mods' edits on top)" };
        let every: Vec<String> = names.iter().cloned().chain(part.iter().map(|&i| mods[i].0.clone())).collect();
        let whole = |why: String| FileClash { path: path.clone(), mods: every.clone(), outcome: Outcome::WholeFile { why, used: used.clone() } };
        let Some((game, base)) = game.as_ref().and_then(|g| Table::read(g).ok().map(|t| (g, t))) else {
            if !lone {
                let why = if game.is_some() { "not a data table" } else { "not in the game (added by the mods)" };
                rep.files.push(whole(why.into()));
            }
            continue;
        };
        let mut tables: Vec<Table> = Vec::new();
        let mut why_not = None;
        for e in &file_dlls {
            match bytes(e.copy(dll_edits.unwrap())).and_then(|b| Table::read(&b).ok()) {
                Some(t) => tables.push(t),
                None => why_not = Some("a mod's copy is not a data table".to_string()),
            }
        }
        let (mut older, mut notes) = (Vec::new(), Vec::new());
        let first = idx.first().and_then(|&w| own(w).map(|p| (mods[w].0.as_str(), p)));
        let copy = |i: usize| copy_of(own(i).as_deref(), ips_of(i), game, old.as_deref(), first.as_ref().map(|(n, p)| (*n, p.as_path())));
        // (several at a time: bringing a big table over takes a while)
        let at_once = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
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
                    }
                    if let Some(o) = c.unsure {
                        notes.push(format!("{name}'s patch of {path} could also be made for {o}, where it changes something else. Fateloom took it as made for the game's own table. Check in game that it does what it should."));
                    }
                    names.push(name.clone());
                    tables.push(c.table);
                }
                Err(e) if !idx.contains(&i) => {
                    if !lone {
                        notes.push(format!("{name}'s patch of {path} was left out: {e}."));
                    }
                }
                Err(e) => why_not = Some(e),
            }
        }
        if let Some(why) = why_not {
            if !lone || old.is_some() {
                rep.files.push(whole(why));
            }
            continue;
        }
        if lone && older.is_empty() {
            rep.notes.extend(notes);
            continue;
        }
        let named: Vec<(String, Table)> = names.iter().cloned().zip(tables).collect();
        let (acc, conflicts) = match merge_tables(&base, &named, &|sheet: &str, row: &str, what: &str| pick(&path, sheet, row, what)) {
            Ok(r) => r,
            Err(e) => {
                rep.files.push(whole(e.to_string()));
                continue;
            }
        };
        rep.older.extend(older);
        rep.notes.extend(notes);
        if write {
            pending.push((out_root.join("romfs").join(&path), acc.write()));
            if !ips.is_empty() {
                pending_ext.push(format!("{path}.ips"));
            }
            // the game skips these DLL edits of this file from now on: the merged copy holds them
            for e in &file_dlls {
                absorbed.push(format!("{}\t{}\t{}\t{}\n", e.folder, e.dll, e.key, e.fingerprint));
            }
        }
        rep.files.push(FileClash { path, mods: names, outcome: Outcome::Merged { conflicts } });
    }
    for (by, n) in removed {
        rep.notes.push(format!("{by} takes {n} file(s) out of the game that other mods have too (models, textures, sound...), so nobody's copy of them is used."));
    }
    if write && !pending.is_empty() {
        swap_in(&out_root, pending, &pending_ext, &mut rep.written)?;
    } else if write && out_root.join(MARKER).is_file() {
        // nothing to merge any more: the old merged files go (the folder and its marker stay, so the record says why)
        let _ = fs::remove_file(out_root.join(DLL_EDITS));
        fs::write(out_root.join(INPUTS), "# merge stopped part-way\nincomplete\n").map_err(|e| e.to_string())?;
        for d in ["romfs", "romfs_ext"] {
            fs::remove_dir_all(out_root.join(d)).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }).map_err(|e| e.to_string())?;
        }
    }
    if write && !rep.written.is_empty() {
        let mut note = String::from("Made by Fateloom from these mods' RomFS clashes (winner first). Run it again after changing your mods.\n");
        for f in &rep.files {
            note += &format!("{}: {}\n", f.path, f.mods.join(", "));
        }
        fs::write(out_root.join(MARKER), note).map_err(|e| e.to_string())?;
    }
    if write && out_root.join(MARKER).is_file() {
        // every clash is recorded with the dump's copy (merged or not), so fixing the dump folder makes the merge again
        let clashes: Vec<String> = rep.files.iter().map(|f| f.path.clone()).collect();
        write_inputs(dump_romfs, mods_root, out_name, &clashes, if dll_edits.is_some() { "yes" } else { "no" }, first_wins)?;
        let mut picks = Vec::new();
        for f in &rep.files {
            if let Outcome::Merged { conflicts } = &f.outcome {
                for c in conflicts.iter().filter(|c| c.picked) {
                    picks.push(SavedPick { path: f.path.clone(), sheet: c.sheet.clone(), row: c.row.clone(), what: c.what.clone(), choice: c.chosen.clone() });
                }
            }
        }
        let answered = |p: &SavedPick| {
            rep.files.iter().any(|f| matches!(&f.outcome, Outcome::Merged { conflicts } if conflicts.iter().any(|c| p.fits(&f.path, &c.sheet, &c.row, &c.what) && c.options.contains(&p.choice))))
        };
        for p in old_picks.iter().filter(|p| !answered(p)) {
            if !picks.iter().any(|n: &SavedPick| n.fits(&p.path, &p.sheet, &p.row, &p.what)) {
                picks.push(p.clone());
            }
        }
        write_picks(&out_root, &picks)?;
        let list = out_root.join(DLL_EDITS);
        if absorbed.is_empty() {
            let _ = fs::remove_file(&list);
        } else {
            let text = format!("# Code mods' file edits this merged mod already holds: the game skips them (mod folder, DLL, file, DLL fingerprint)\n{}", absorbed.concat());
            fs::write(&list, text).map_err(|e| format!("{}: {e}", list.display()))?;
        }
    }
    Ok(rep)
}

/// Writes the merged files into `romfs.new` inside the merged mod (no program loads that name), then swaps it for `romfs`. A write
/// that fails (a full disk, a file the game or a virus scanner holds) leaves the last merge as it was. `patched`: files that get a
/// patch that changes nothing beside them (copies.rs `NO_CHANGE`).
fn swap_in(out_root: &Path, pending: Vec<(PathBuf, Vec<u8>)>, patched: &[String], written: &mut Vec<PathBuf>) -> Result<(), String> {
    let (live, new, old) = (out_root.join("romfs"), out_root.join("romfs.new"), out_root.join("romfs.old"));
    if !out_root.join(MARKER).is_file() {
        // a first merge that stops part-way must still be known as ours (cleared next time) and as not finished (the game leaves
        // it out), never laid as a plain mod with rows the code mods add again
        fs::create_dir_all(out_root).map_err(|e| format!("{}: {e}", out_root.display()))?;
        fs::write(out_root.join(INPUTS), "# merge stopped part-way\nincomplete\n").map_err(|e| e.to_string())?;
        fs::write(out_root.join(MARKER), "Made by Fateloom (not finished).\n").map_err(|e| e.to_string())?;
    }
    let gone = |p: &Path| fs::remove_dir_all(p).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) });
    gone(&new).map_err(|e| format!("{}: {e}", new.display()))?;
    let _ = gone(&old);
    let mut finals = Vec::new();
    for (dst, bytes) in pending {
        let Ok(rel) = dst.strip_prefix(&live) else {
            let _ = gone(&new);
            return Err(format!("{} is outside the merged mod (the last merged mod is left as it was)", dst.display()));
        };
        let tmp = new.join(rel);
        let r = fs::create_dir_all(tmp.parent().unwrap()).and_then(|_| fs::write(&tmp, bytes));
        if let Err(e) = r {
            let _ = gone(&new);
            return Err(format!("{}: {e} (the last merged mod is left as it was)", dst.display()));
        }
        finals.push(dst);
    }
    // the mods' patches must not run on a merged file, so these are there before the files are, and those of the last merge go after
    let ext = out_root.join("romfs_ext");
    for f in patched {
        let p = ext.join(f);
        if let Err(e) = fs::create_dir_all(p.parent().unwrap()).and_then(|_| fs::write(&p, NO_CHANGE)) {
            let _ = gone(&new);
            return Err(format!("{}: {e} (the last merged mod is left as it was)", p.display()));
        }
    }
    // from here the record changes: if this stops part-way, the game must run every DLL edit itself again (no list), and the next
    // refresh must see a changed record (not a missing one, which is taken as an older merge and only recorded)
    let _ = fs::remove_file(out_root.join(DLL_EDITS));
    fs::write(out_root.join(INPUTS), "# merge stopped part-way\nincomplete\n").map_err(|e| e.to_string())?;
    if live.exists() {
        if let Err(e) = fs::rename(&live, &old) {
            let _ = gone(&new);
            return Err(format!("{}: {e} (is the game running? The last merged mod is left as it was; weave again)", live.display()));
        }
    }
    if let Err(e) = fs::rename(&new, &live) {
        let _ = fs::rename(&old, &live);
        let _ = gone(&new);
        return Err(format!("{}: {e} (the last merged mod is left as it was; weave again)", live.display()));
    }
    let mut had = Vec::new();
    files_below(&ext, "", &mut had);
    if patched.is_empty() {
        gone(&ext).map_err(|e| format!("{}: {e} (some mods' data patches may not run; weave again)", ext.display()))?;
    }
    for f in had.iter().filter(|f| !patched.is_empty() && !patched.iter().any(|p| p.eq_ignore_ascii_case(f))) {
        fs::remove_file(ext.join(f)).map_err(|e| format!("{}: {e} (a mod's data patch may not run; weave again)", ext.join(f).display()))?;
    }
    let _ = gone(&old);
    written.extend(finals);
    Ok(())
}

/// `capture`: "yes" when code mods' edits were captured for this merge, "no" when it was made without a capture run (refresh
/// with the game's exe then captures once), "failed" when the capture run failed (not tried again until something changes).
fn write_inputs(dump_romfs: &Dump, mods_root: &Path, out_name: &str, merged: &[String], capture: &str, first_wins: bool) -> Result<(), String> {
    let state = merge_state(dump_romfs, mods_root, out_name, merged, first_wins);
    let p = mods_root.join(out_name).join(INPUTS);
    fs::write(&p, format!("# What this merge was made from (Fateloom's refresh compares it)\n{}\ncapture\t{capture}\n", state.join("\n"))).map_err(|e| format!("{}: {e}", p.display()))
}

/// [fs] mod_priority was changed: a merged mod made under the other standard name would now lose every clash instead of winning
/// it. Renames it to `out_name` (its picks go with it) and marks it to be made again, since the winner of each default changed
/// too. Call it only when the priority is known (the game's ini, or the player said so), before `refresh`. True when renamed.
pub fn adopt_other_name(mods_root: &Path, out_name: &str) -> Result<bool, String> {
    const NAMES: [&str; 2] = ["00-Merged", "zz-Merged"];
    let out_root = mods_root.join(out_name);
    // fefw-recomp's launcher sets the load order by renaming top-level mods to NN-<name> (or NNN-, `_` kept in front of a switched
    // off one: launcher/src-tauri/src/mods.rs reorder_top_level_mapped, fefw-recomp d1c7ce4). Our merged mod renamed that way is
    // still ours, and goes back to its own name, which sorts after every NN- mod so it wins again. A switched-off one stays off.
    // The launcher renames only when the player reorders, so this does not fight it.
    if crate::host::fefw_family() && NAMES.contains(&out_name) && !out_root.exists() {
        if let Ok(rd) = fs::read_dir(mods_root) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                let renamed = n.split_once('-').is_some_and(|(num, rest)| !num.is_empty() && num.bytes().all(|c| c.is_ascii_digit()) && rest.eq_ignore_ascii_case(out_name));
                if renamed && e.path().join(MARKER).is_file() {
                    fs::write(e.path().join(INPUTS), "# renamed by the game's launcher\nincomplete\n").map_err(|e| e.to_string())?;
                    fs::rename(e.path(), &out_root).map_err(|err| format!("{}: {err}", e.path().display()))?;
                    return Ok(true);
                }
            }
        }
    }
    for other in NAMES {
        let old = mods_root.join(other);
        if other != out_name && NAMES.contains(&out_name) && old.join(MARKER).is_file() && !out_root.exists() {
            // marked first: a stop between the two steps leaves a merge the game does not use and refresh makes again
            fs::write(old.join(INPUTS), "# made under the other mod priority\nincomplete\n").map_err(|e| e.to_string())?;
            fs::rename(&old, &out_root).map_err(|e| format!("{}: {e}", old.display()))?;
            return Ok(true);
        }
    }
    Ok(false)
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
    /// A merged mod made before merges kept a record: its record is written from the mods as they are now and it is not made again
    /// (it has no saved picks, so making it again would lose the picks it was made with).
    Recorded,
}

/// Before Play: makes the merged mod again when the mods changed since it was made (a mod or a DLL switched off in mod.ini, a DLL
/// or its settings updated, a file changed). With `exe` (ObeliskChamber.exe) and code mods that are on, their edits are captured
/// first into `capture_dir` (`--capture-edits`, which must be outside the mods folder; it is emptied first), running the exe in
/// `run_dir` (the folder the game runs in: its ObeliskChamber.ini says which mods and RomFS). The picks the last merge used are
/// used again.
pub fn refresh(dump_romfs: &Dump, mods_root: &Path, out_name: &str, first_wins: bool, exe: Option<(&Path, &Path)>, capture_dir: &Path) -> Result<Refresh, String> {
    let out_root = mods_root.join(out_name);
    if !out_root.join(MARKER).is_file() {
        return Ok(Refresh::NoMerge);
    }
    if !out_root.join(INPUTS).is_file() {
        let mut merged = Vec::new();
        files_below(&out_root.join("romfs"), "", &mut merged);
        write_inputs(dump_romfs, mods_root, out_name, &merged, "yes", first_wins)?;
        return Ok(Refresh::Recorded);
    }
    // the older game version's folder the merge was made with, when this call names none: without it the update would be undone again
    let mut dump = dump_romfs.clone();
    if dump.older.is_none() {
        let text = fs::read_to_string(out_root.join(INPUTS)).unwrap_or_default();
        if let Some(p) = text.lines().find_map(|l| l.strip_prefix("older-romfs\t")).map(PathBuf::from) {
            if !p.is_dir() {
                return Err(format!("the merge was made with the older game version's files in {}, which are not there now: say where they are", p.display()));
            }
            dump.older = Some(p);
        }
    }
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
    let picks = read_picks(&out_root);
    let pick = |path: &str, sheet: &str, row: &str, what: &str| picks.iter().rev().find(|p| p.fits(path, sheet, row, what)).map(|p| p.choice.clone());
    let report = merge_folder(dump_romfs, mods_root, out_name, first_wins, true, if captured { Some(capture_dir) } else { None }, &pick)?;
    if out_root.join(INPUTS).is_file() {
        if capture_failed.is_some() {
            let t = fs::read_to_string(out_root.join(INPUTS)).unwrap_or_default().replace("capture\tno\n", "capture\tfailed\n");
            fs::write(out_root.join(INPUTS), t).map_err(|e| e.to_string())?;
        }
    }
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
    Ok(())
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
        assert!(matches!(&pic.outcome, Outcome::WholeFile { used, .. } if used == "Mod 1"));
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

    fn values(p: &Path) -> Vec<(String, u32)> {
        let t = Table::read(&fs::read(p).unwrap()).unwrap();
        row_keys(&t).into_iter().enumerate().map(|(i, k)| (k, row_value(&t, i))).collect()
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
    fn mods_made_before_the_update_keep_the_updates_changes() {
        let dir = std::env::temp_dir().join(format!("fateloom_older_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (base, update, mods) = (dir.join("romfs"), dir.join("update"), dir.join("mods"));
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
        // no other mod changes U and V: U is woven to keep the update's changes, V needs nothing
        put(mods.join("Old/romfs/GameData/U.bin"), &row_table(&[(1, "A", 71), old[1], old[2], old[3]]).write());
        put(mods.join("Old/romfs/GameData/V.bin"), &row_table(&[(1, "A", 72), old[1], old[2], old[3]]).write());
        put(mods.join("New/romfs/GameData/V.txt"), b"x");
        let dump = Dump::new(&base, Some(&update));
        let rep = merge_folder(&dump, &mods, "00-Merged", true, true, None, &|_, _, _, _| None).unwrap();
        assert_eq!(rep.older, [("Old".to_string(), "GameData/T.bin".to_string()), ("Old".to_string(), "GameData/U.bin".to_string())]);
        let v = |f: &str| values(&mods.join("00-Merged/romfs/GameData").join(f)).into_iter().map(|x| x.1).collect::<Vec<_>>();
        assert_eq!(rep.written.len(), 2);
        assert_eq!(v("T.bin"), [70, 4, 90, 2]);
        assert_eq!(v("U.bin"), [71, 4, 9, 2]);
        assert!(rep.files.iter().all(|f| matches!(&f.outcome, Outcome::Merged { conflicts } if conflicts.is_empty())));
        assert_eq!(changed_since_merge(&dump, &mods, "00-Merged", true), None);
        // a table only one mod has, changed by an update after the weave, is out of date too
        put(update.join("GameData/V.bin"), &row_table(&new).write());
        assert!(changed_since_merge(&dump, &mods, "00-Merged", true).is_some());
        fs::remove_file(update.join("GameData/V.bin")).unwrap();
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
        // a patch of a file nobody else has needs no merge; one of a picture another mod replaces is only named
        put(mods.join("Patch/romfs_ext/GameData/U.bin.ips"), &ips(&game, &row_table(&[v[0], v[1], v[2], (4, "D", 11)]).write()));
        put(mods.join("Patch/romfs_ext/GameData/Pic.dat.ips"), b"PATCHEOF");
        put(mods.join("Adds/romfs/GameData/Pic.dat"), b"new");
        let d = Dump::one(&dump);
        let run = || merge_folder(&d, &mods, "00-Merged", true, true, None, &|_, _, _, _| None).unwrap();
        let rep = run();
        assert_eq!(rep.files.len(), 2);
        assert_eq!(rep.files.iter().find(|f| f.path.ends_with("T.bin")).unwrap().mods, ["Adds", "Other", "Patch"]);
        assert!(matches!(&rep.files.iter().find(|f| f.path.ends_with("Pic.dat")).unwrap().outcome, Outcome::WholeFile { used, .. } if used.contains("Adds (with a mod's patch on top")));
        let t = mods.join("00-Merged/romfs/GameData/T.bin");
        assert_eq!(values(&t).iter().map(|x| x.1).collect::<Vec<_>>(), [5, 7, 3, 99, 11]);
        // the merged mod's own patch of the file wins over the mods' and changes nothing
        assert_eq!(fs::read(mods.join("00-Merged/romfs_ext/GameData/T.bin.ips")).unwrap(), NO_CHANGE);
        assert!(!mods.join("00-Merged/romfs_ext/GameData/U.bin.ips").exists());
        assert_eq!(changed_since_merge(&d, &mods, "00-Merged", true), None);
        // a patch that can't be read is left out, and still kept off the merged file
        put(mods.join("Patch/romfs_ext/gamedata/t.bin.ips"), b"junk");
        assert!(changed_since_merge(&d, &mods, "00-Merged", true).unwrap().contains("Patch"));
        let rep = run();
        assert!(rep.notes.iter().any(|n| n.contains("Patch") && n.contains("left out")));
        assert_eq!(values(&t)[4].1, 1);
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
        let live = dir.join("romfs");
        let mut w = Vec::new();
        swap_in(&dir, vec![(live.join("GameData/a.bin"), b"one".to_vec()), (live.join("GameData/b.bin"), b"b".to_vec())], &[], &mut w).unwrap();
        assert!(dir.join(MARKER).is_file());
        swap_in(&dir, vec![(live.join("GameData/a.bin"), b"two".to_vec())], &[], &mut w).unwrap();
        assert_eq!(fs::read(live.join("GameData/a.bin")).unwrap(), b"two");
        assert!(!live.join("GameData/b.bin").exists());
        assert!(!dir.join("romfs.new").exists() && !dir.join("romfs.old").exists());
        // a file that can't be written leaves the last merge as it was
        let e = swap_in(&dir, vec![(live.join("GameData/a.bin"), b"three".to_vec()), (dir.join("elsewhere.bin"), b"x".to_vec())], &[], &mut w).unwrap_err();
        assert!(e.contains("left as it was"));
        assert_eq!(fs::read(live.join("GameData/a.bin")).unwrap(), b"two");
        assert!(!dir.join("romfs.new").exists());
        let _ = fs::remove_dir_all(&dir);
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
        put(cap.join(DLL_EDITS), b"# list\n0\tPegasus\tPegasus.dll\t0011223344556677\t/gamedata/t.bin\tsteady\n1\tClasses\tClasses.dll\t8899aabbccddeeff\t/gamedata/t.bin\tsteady\n".to_vec());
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
        assert_eq!(conflicts[0].options, ["Classes (DLL)", "Data mod"]);
        let merged = Table::read(&fs::read(&rep.written[0]).unwrap()).unwrap();
        let names = row_keys(&merged);
        assert_eq!(names, vec!["A", "N1", "B", "C", "P1", "D", "K1", "E"]);
        let list = fs::read_to_string(mods.join("00-Merged").join(DLL_EDITS)).unwrap();
        // a capture folder inside the mods folder is refused
        assert!(merge_folder(&Dump::one(&dump), &mods, "00-Merged", true, false, Some(&mods), &|_, _, _, _| None).is_err());
        assert!(list.contains("Classes\tClasses.dll\t/gamedata/t.bin\t8899aabbccddeeff"));
        assert!(list.contains("Pegasus\tPegasus.dll\t/gamedata/t.bin\t0011223344556677"));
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
        // a merge made before records: recorded as it is, not made again (it has no saved picks to make it with)
        fs::remove_file(mods.join("00-Merged").join(INPUTS)).unwrap();
        let before = fs::read(&report.written[0]).unwrap();
        assert!(matches!(refresh(&Dump::one(&dump), &mods, "00-Merged", true, None, none).unwrap(), Refresh::Recorded));
        assert_eq!(fs::read(&report.written[0]).unwrap(), before);
        assert!(matches!(refresh(&Dump::one(&dump), &mods, "00-Merged", true, None, none).unwrap(), Refresh::UpToDate));
        // a capture folder inside the mods folder is refused before anything is emptied
        put(mods.join("M1/mod.ini"), b"romfs = on\n".to_vec());
        put(mods.join("Code/mod.ini"), b"exefs = on\n".to_vec());
        // an "exe" that knows the option but can't be started (not a program), so the capture gets as far as starting it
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
        put(
            cap.join(DLL_EDITS),
            b"0\tDice\tDice.dll\t00\t/gamedata/t.bin\tchanges\n1\tSteady\tSteady.dll\t11\t/gamedata/t.bin\tsteady\n2\tX\tX.dll\t22\t/gamedata/u.bin\tsteady\n3\tY\tY.dll\t33\t/gamedata/u.bin\tsteady\n".to_vec(),
        );
        let rep = merge_folder(&Dump::one(&dump), &mods, "00-Merged", true, true, Some(&cap), &|_, _, _, _| None).unwrap();
        // T: with Dice in the file, Steady's edit cannot be checked against the two run together, so both stay with the game.
        // U: the edits build on each other. Only the data mod's copy of each file is left, so nothing is merged
        assert!(rep.files.is_empty());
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
        assert!(changed_since_merge(&Dump::one(&dump), &mods, "00-Merged", true).is_none());
        // the mod order setting changing counts as a change
        assert!(changed_since_merge(&Dump::one(&dump), &mods, "00-Merged", false).unwrap().contains("which mod wins"));
        let _ = fs::remove_dir_all(&dir);
    }
}
