//! Two code mods on one spot. What Set up makes of them is in game-build/release/fefw_build.py, `apply_exefs_patches`.
//!
//! A patch on a hook: a mod's patch writes an instruction another mod hooks. ObeliskChamber's Set up then leaves the whole
//! patching mod out. The player picks which of the two counts at that spot,
//! and this writes a copy of the patching mod's patches that Set up accepts, as a mod of its own. Set up still leaves the original's
//! patches out, and uses the copy. So everything else both mods do is in. The mods themselves are not touched.
//!
//! - The hook wins: the copy leaves the hooked instruction as the game has it.
//! - The patch wins: the copy leaves that instruction alone too, but the game no longer comes by it. The instruction before it
//!   becomes a branch to free space behind the code, where that instruction, the patched one and a branch back stand (a detour, as
//!   code patches add code of their own). The hook is still set, and never runs.
//!
//! The copy sorts first by name, which matters for two things: of a whole code file the first mod's counts (`layered_picks`), so the
//! copy's does; of two patches on the same bytes the last mod's count.
//!
//! A patch on a patch (`clash`): Set up applies both, the last mod by name over the others. Where the player picks a mod, its piece is
//! written once more in a folder that sorts last (`LAST`), so it counts whatever the order.
//!
//! Two mods that put code of their own in the same free space: Set up leaves the second one out. Its copy has that code moved.
//!
//! That is ObeliskChamber. The other programs don't leave a clashing mod out by themselves (`host::switches_files_off`): there the
//! corrected patches of all such mods go into one file in `FOLDER`, and the mods' own patch files are switched off by adding `OFF` to
//! their names, which is taken off again when the fix goes. On EmblemWeave no two mods may write different bytes at all, so where one
//! mod wins, the others' patches are corrected to leave the place alone, and there is no `LAST` folder.

// Read-only access to the same original, function boundaries and patch decoders as the planner.
#[path = "explain.rs"]
pub mod explain;
mod padding;
mod gaps;
mod flags;
mod verify;
pub(crate) use verify::{comparison_lost, lost_comparison};
mod audit;
mod emblem;
mod data;
mod partial;
pub use partial::{omission_choices, smallest_omission, Omissions};
use crate::arm;
use crate::clash::{self, Bytes, Clash, Layer};
use crate::code::{patch_matches as same_build, PatchFile, Scan, MAIN_BASE};
use crate::movehook::{covers, Code};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The folder in the mods folder that holds the copies, one mod below it for each.
pub const FOLDER: &str = "00-Fateloom code";
/// The folder with the pieces of picked mods. Set up applies it last.
pub const LAST: &str = "zz-Fateloom code";
/// Marks both as ours: only a folder with this file is ever replaced or removed.
pub const MARKER: &str = "fateloom_code.txt";
/// The end of the name of a mod's patch file that is switched off because `FOLDER` has a corrected version of it.
pub const OFF: &str = ".fateloom-off";
/// The page the game's code ends in is mapped whole, so its rest is free for code a patch adds (`segment_limit`).
const PAGE: u64 = 0x1000;

/// The path a patch file has when it is switched on.
pub(crate) fn switched_on(p: &Path) -> PathBuf {
    match p.to_str().and_then(|t| t.strip_suffix(OFF)) {
        Some(t) => PathBuf::from(t),
        None => p.to_path_buf(),
    }
}

#[cfg(test)]
fn switched_off(p: &Path) -> PathBuf {
    let mut t = switched_on(p).into_os_string();
    t.push(OFF);
    PathBuf::from(t)
}

fn is_pchtxt(p: &Path) -> bool {
    switched_on(p).extension().is_some_and(|e| e.eq_ignore_ascii_case("pchtxt"))
}

/// Which of the two mods counts at a spot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Winner {
    Hook,
    Patch,
}

/// The player's choices.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Picks {
    /// Leave out all patch files of this mod. False clears a saved choice.
    pub omit: BTreeMap<String, bool>,
    /// New leave-out choices take priority over saved alternatives.
    pub prefer: BTreeSet<String>,
    /// A patch on a hook: (patching mod, hooked address).
    pub spots: BTreeMap<(String, u64), Winner>,
    /// Two patches on one piece of code: where it starts and ends, and the mod; "" for as Set up does it.
    pub clashes: BTreeMap<u64, (u64, String)>,
}

impl Picks {
    /// `newer` over these.
    pub fn extend(&mut self, newer: &Picks) {
        self.omit.extend(newer.omit.clone());
        if !newer.omit.is_empty() {
            self.prefer = newer.omit.iter().filter(|(_, v)| **v).map(|(m, _)| m.clone()).collect();
        }
        self.spots.extend(newer.spots.iter().map(|(k, v)| (k.clone(), *v)));
        self.clashes.extend(newer.clashes.iter().map(|(k, v)| (*k, v.clone())));
    }

    pub fn clear(&mut self) {
        *self = Picks::default();
    }
}

/// One hooked instruction a mod patches.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Spot {
    /// The mods that hook it.
    pub hooks: BTreeSet<String>,
    /// Who counts here: the player's pick, else the hook, else whichever can; None when neither can.
    pub winner: Option<Winner>,
    /// What the player picked; when that can't win now, nothing is written until they pick again.
    pub pick: Option<Winner>,
    /// Why the hook, or the patch, can't win.
    pub no_hook: Option<String>,
    pub no_patch: Option<String>,
    detour: Option<Detour>,
}

impl Spot {
    pub fn can(&self, w: Winner) -> bool {
        if w == Winner::Hook { self.no_hook.is_none() } else { self.no_patch.is_none() }
    }
    /// What to do when the patch turns out not to work here.
    fn instead(&self) -> String {
        match &self.no_hook {
            None => "Keep the hook instead".into(),
            Some(why) => format!("The hook can't win there because {why}"),
        }
    }
}

/// The way around a hooked instruction: `at` (the one before it) branches to `to`, where `code` does both and goes on behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Detour {
    build: String,
    at: u64,
    /// The game's own instruction at `at`, where known.
    was: Option<u32>,
    to: u64,
    code: Vec<u32>,
}

/// Code a mod adds, moved out of another mod's way, or left out where the other mod adds the very same bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    /// A losing edit's private helpers were removed, even if other pieces moved.
    pub dropped: bool,
    /// The mod that has the space.
    pub with: String,
    pub from: u64,
    pub to: u64,
    /// Nothing moves: what both add there is the same, and the copy leaves it to the other mod.
    pub same: bool,
    /// The mods the copy leaves bytes to: it only works beside them.
    needs: BTreeSet<String>,
    build: String,
    bytes: Bytes,
}

/// What Fateloom does about the mods' code patches.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    /// Empty on a complete solution. An unresolved group never has its files rewritten.
    pub unresolved: Vec<String>,
    pub unresolved_mods: BTreeSet<String>,
    pub omitted: BTreeSet<String>,
    guard: Bytes,
    pub fixes: Vec<Fix>,
    pub clashes: Vec<Clash>,
    /// Why patches that overlap were not compared.
    pub unseen: Option<String>,
    /// Mods that Fateloom can't compare with others, and why.
    pub odd: BTreeMap<String, String>,
    /// Mods that Set up itself leaves out. No patch of theirs is copied.
    pub skipped: BTreeMap<String, String>,
    /// No files may change if we cannot prove that the final image works.
    pub refusal: Option<String>,
    blocks: BTreeMap<String,data::Block>,
    segments: Vec<(u64,u64)>,
    corrections: Bytes,
    checked: Bytes,
    /// The game version looked at, and the mods whose patches count in it.
    build: String,
    looked: BTreeSet<String>,
}

impl Plan {
    /// Compare an independent host re-read with the image whose instructions,
    /// references, and fallthroughs passed verification during planning.
    pub fn verify_result(&self, actual: &BTreeMap<u64, u8>) -> Result<(), String> {
        if let Some(e) = &self.refusal {
            return Err(e.clone());
        }
        if let Some(a) = self.checked.keys().chain(actual.keys()).find(|a| self.checked.get(a) != actual.get(a)) {
            return Err(format!("The installed patches differ from the checked instructions at 0x{a:x}"));
        }
        Ok(())
    }

    /// Whether `clashes` has all there is to say about these two mods in this game version.
    pub fn compared(&self, build: &str, a: &str, b: &str) -> bool {
        !self.build.is_empty() && same_build(&self.build, build) && self.looked.contains(a) && self.looked.contains(b)
    }
}

/// A mod whose patches Set up leaves out because of other mods' hooks, or because another mod has the space its code wants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub mod_name: String,
    pub spots: BTreeMap<u64, Spot>,
    /// Why it can't be fixed; None when it can.
    pub blocked: Option<String>,
    /// Its code patch changes nothing else, so with the hooks winning there is nothing to copy: Set up leaving it out is right.
    pub nothing_left: bool,
    pub moved: Option<Moved>,
    /// Where another mod wins and the program accepts only one mod's bytes (EmblemWeave): what this one must not write.
    pub lost: BTreeSet<u64>,
    /// It has two patch files that both add code, which stops the program's Set up (fefw-recomp): the copy has them in one.
    pub joined: bool,
    /// Patch files that stay out of the copy: for another game version, where another mod patches the same places.
    leave: BTreeSet<PathBuf>,
}

impl Fix {
    fn new(mod_name: &str) -> Fix {
        Fix { mod_name: mod_name.into(), spots: BTreeMap::new(), blocked: None, nothing_left: false, moved: None, lost: BTreeSet::new(), joined: false, leave: BTreeSet::new() }
    }
}

/// The game's own `main`, as it is without any mod.
pub struct Original {
    code: Code,
    padding: std::sync::OnceLock<padding::Padding>,
    ground: std::sync::OnceLock<audit::Ground>,
    entries: std::sync::OnceLock<Vec<u64>>,
    relr: std::sync::OnceLock<BTreeSet<u64>>,
    /// Instructions a copy of ours has replaced in `code` (None: not known what was there), and where its added code stands.
    replaced: BTreeMap<u64, Option<u32>>,
    added: Vec<(u64, u64)>,
    /// What mods' patches have written in `code`, as offsets in the file: the game's own code is not known there.
    written: Vec<(u64, u64)>,
}

impl Original {
    pub fn new(code: Code) -> Original {
        Original { code, padding: Default::default(), ground: Default::default(), entries: Default::default(), relr: Default::default(), replaced: BTreeMap::new(), added: Vec::new(), written: Vec::new() }
    }

    fn padding(&self) -> &padding::Padding {
        self.padding.get_or_init(|| padding::Padding::read(&self.code))
    }

    /// Where the game's functions jump into the middle of one another.
    fn entries(&self) -> &[u64] {
        self.entries.get_or_init(|| {
            let jumps = self.code.words.iter().enumerate().filter(|(_, w)| !arm::calls(**w));
            let mut all: Vec<u64> = jumps
                .filter_map(|(i, w)| {
                    let a = MAIN_BASE + 4 * i as u64;
                    let t = arm::target(*w, a)?;
                    self.padding().function(t).filter(|f| f.0 != t && !(f.0..f.1).contains(&a)).map(|_| t)
                })
                .collect();
            all.sort_unstable();
            all.dedup();
            all
        })
    }

    pub(crate) fn addition(&self, a: u64) -> bool {
        if a >= self.text_end() {
            return a < self.text_limit();
        }
        self.word(a) == Some(0) && self.padding().function(a).is_none()
    }

    /// Whether no mod's patches are in it.
    fn clean(&self) -> bool {
        self.written.is_empty() && self.added.is_empty() && self.replaced.is_empty()
    }

    /// Where the game's code ends. Behind it, up to `text_limit`, is free space, which mods' patches may have grown the code into.
    pub(crate) fn text_end(&self) -> u64 {
        let all = self.code.parts.first().map_or(4 * self.code.words.len() as u64, |p| p.1);
        if self.clean() {
            return MAIN_BASE + all;
        }
        let theirs = |a: u64| covers(&self.written, a - MAIN_BASE + 0x100) || self.added.iter().any(|(f, t)| (*f..*t).contains(&a));
        let last = (0..self.code.words.len()).rev().find(|i| self.code.words[*i] != 0 && !theirs(MAIN_BASE + 4 * *i as u64));
        MAIN_BASE + last.map_or(0, |i| 4 * i as u64 + 4)
    }

    /// The end of the last page of the code (`segment_limit`).
    pub(crate) fn text_limit(&self) -> u64 {
        let end = self.text_end().div_ceil(PAGE) * PAGE;
        self.code.parts.get(1).map_or(end, |p| end.min(MAIN_BASE + p.0))
    }

    /// EmblemWeave nso_unpack.py:149-159 packs segments back to back.
    /// patches.rs:1045-1084,1464-1515 writes at the file offset.
    pub fn file_offset(&self, addr: u64) -> Option<u64> {
        let v = addr.checked_sub(MAIN_BASE)?;
        let mut file = 0x100;
        for &(start, size) in &self.code.parts {
            if (start..start + size).contains(&v) {
                return Some(file + v - start);
            }
            file += size;
        }
        None
    }

    /// The free space behind the fixed data.
    fn data_gap(&self) -> (u64, u64) {
        let [_, ro, rw] = self.code.parts[..] else { return (0, 0) };
        let end = MAIN_BASE + ro.0 + ro.1;
        (end, (end.div_ceil(PAGE) * PAGE).min(MAIN_BASE + rw.0))
    }

    /// The fixed data, and the data with the empty memory behind it, which a patch can give a first value. Not known in a `main` that mods' patches are in: they may have made them longer.
    pub(crate) fn data(&self) -> Vec<(u64, u64)> {
        self.code.parts.iter().skip(1).filter(|_| self.clean()).enumerate().map(|(i, (o, n))| (MAIN_BASE + o, MAIN_BASE + if i == 1 { self.code.image_end.max(o + n) } else { o + n })).collect()
    }

    /// Stored data is followed by zero-filled memory.
    pub(crate) fn data_byte(&self, addr: u64) -> u8 {
        self.code.parts.iter().skip(1).zip(&self.code.data_parts).find_map(|(&(start, _), data)| {
            data.get(addr.checked_sub(MAIN_BASE + start)? as usize).copied()
        }).unwrap_or(0)
    }

    pub(crate) fn word(&self, addr: u64) -> Option<u32> {
        let now = self.code.words[self.code.index(addr)?];
        match self.replaced.get(&addr) {
            Some(was) => *was,
            None => (!covers(&self.written, addr - MAIN_BASE + 0x100)).then_some(now),
        }
    }

    /// The first of these files that shows the game's own code, one without any mod's patches before one with them.
    /// `build`: the version the game is set up with; a file for another one is no use. Set up writes the mods' patches into the copy it makes, and lists those
    /// mods beside it (`write_exefs_record`). Such a copy still does when it holds just what those mods' files say now: then all
    /// that is not theirs is the game's.
    pub fn find(places: &[PathBuf], build: Option<&str>, s: &Scan, mods_root: &Path) -> Option<Original> {
        let mut patched = None;
        for p in places.iter().filter(|p| p.is_file() && build.is_none_or(|b| Code::build_of(p).is_some_and(|x| same_build(&x, b)))) {
            match Original::read(p, s, mods_root, build) {
                Some(o) if o.clean() => return Some(o),
                o => patched = patched.or(o),
            }
        }
        patched
    }

    fn read(p: &Path, s: &Scan, mods_root: &Path, build: Option<&str>) -> Option<Original> {
        let list = fs::read(p.with_file_name("exefs_mods.txt")).unwrap_or_default();
        let list = String::from_utf8_lossy(&list).into_owned();
        let applied: Vec<&str> = list.lines().filter_map(|l| l.strip_prefix("applied\t")).map(|l| l.split('\t').next().unwrap_or("")).collect();
        let mut o = Original::new(Code::read(p).ok()?);
        // A selected build can be known even if every patch is for a
        // different version. Without it, require a matching patch or hook.
        let matches = |b: &str| same_build(b, &o.code.build);
        if !build.is_some_and(matches) && !s.sites.iter().any(|t| matches(&t.build)) && !s.patches.iter().any(|p| matches(&p.build)) {
            return None;
        }
        if applied.is_empty() {
            return Some(o);
        }
        let mut wrote = Vec::new();
        let ours = format!("{FOLDER}/");
        if applied.iter().any(|m| m.starts_with(&ours)) {
            let r = record(mods_root)?;
            // the marker also keeps detours of copies written before; one is in this file when its branch is
            for (at, was, from, to) in r.detours {
                if o.code.index(at).is_some_and(|i| arm::b(at, from) == Some(o.code.words[i])) {
                    o.replaced.insert(at, was);
                    o.added.push((from, to));
                }
            }
        }
        for m in &applied {
            if m.starts_with(&ours) || *m == LAST {
                let dir = mods_root.join(m);
                let mut files = Vec::new();
                crate::code::files_below(&dir.join("exefs"), &mut files);
                for f in files.iter().filter(|f| f.parent().is_some_and(|d| d.file_name().is_none_or(|n| n != "fateloom"))) {
                    let b = fs::read(f).ok()?;
                    let name = f.file_name()?.to_string_lossy().to_lowercase();
                    if name.ends_with(".pchtxt") {
                        let id = crate::code::pchtxt_lines(&String::from_utf8_lossy(&b), true).0?;
                        if same_build(&crate::code::norm_build(&id)?, &o.code.build) {
                            wrote.push(pchtxt_bytes(&b, !crate::code::mod_rules_recomp(&dir))?);
                        }
                    } else if let Some(id) = name.split('.').next().filter(|_| name.contains(".ips")).and_then(crate::code::norm_build) {
                        if same_build(&id, &o.code.build) {
                            wrote.push(records(&b).ok()?.0);
                        }
                    }
                }
            } else {
                // a mod that is gone or switched off, and a whole `main`: no telling what it wrote
                let main = |f: &Path| f.file_name().is_some_and(|n| n.eq_ignore_ascii_case("main"));
                if !s.mods.iter().any(|x| x == m) || s.no_hooks.contains(*m) || s.whole.iter().any(|(x, f)| x == m && main(f)) {
                    return None;
                }
                for p in s.patches.iter().filter(|p| p.mod_name == *m && same_build(&p.build, &o.code.build)) {
                    wrote.push(bytes(p)?);
                }
            }
        }
        // in the order Set up applied them: a later mod's bytes stand over an earlier one's
        for (a, b) in flat(wrote.iter().flatten()) {
            let Some(i) = o.code.index(a & !3) else { continue };
            let ours = o.replaced.contains_key(&(a & !3)) || o.added.iter().any(|(f, t)| (*f..*t).contains(&a));
            if !ours && o.code.words[i].to_le_bytes()[(a & 3) as usize] != b {
                return None;
            }
        }
        o.written = wrote.iter().flatten().map(|(at, d)| (*at, d.len() as u64)).collect();
        Some(o)
    }
}

/// Records as single bytes by address, a later one over an earlier one.
fn flat<'a>(recs: impl Iterator<Item = &'a (u64, Vec<u8>)>) -> Bytes {
    recs.flat_map(|(at, d)| (*at..).zip(d)).filter_map(|(o, b)| Some((o.checked_sub(0x100)? + MAIN_BASE, *b))).collect()
}

/// What the marker files say about the copies on disk.
#[derive(Default)]
struct Record {
    sources: BTreeSet<String>,
    picks: Picks,
    /// (branch, what it replaced, start and end of the added code)
    detours: BTreeSet<(u64, Option<u32>, u64, u64)>,
    /// Something in our folders needs the game's code without mods to be made again: a winner's piece, or moved code.
    needs_clean: bool,
    /// Mods with their patch files put into one, which only the game's code shows to be needed.
    joined: BTreeSet<String>,
}

fn record(mods_root: &Path) -> Option<Record> {
    use crate::own::{unique, Kind};
    let read = |kind| unique(mods_root, kind, false).ok().flatten().and_then(|d| fs::read_to_string(d.join(MARKER)).ok());
    let (t, last) = (read(Kind::First), read(Kind::Last));
    if t.is_none() && last.is_none() { return None; }
    let (t, last) = (t.unwrap_or_default(), last.unwrap_or_default());
    let hex = |t: &str| u64::from_str_radix(t.strip_prefix("0x")?, 16).ok();
    let mut r = Record::default();
    let mods = crate::code::find_mods(mods_root);
    r.needs_clean = !last.is_empty();
    // (EmblemWeave's are in the first folder)
    for l in last.lines().chain(t.lines()) {
        match l.split('\t').collect::<Vec<_>>()[..] {
            ["source" | "joined" | "omit", m] | ["moved", m, _] | [m, _, _, "patch" | "hook"] => { r.sources.insert(m.into()); }
            ["off", path] => {
                r.sources.insert(crate::own::source(mods_root,&mods,path));
            }
            ["clash" | "unpicked", _, _, _, m] => { r.sources.insert(m.into()); }
            _ => {}
        }
        r.needs_clean |= l.starts_with("clash\t") || l.starts_with("unpicked\t");
        if let ["clash", at, end, _, who] = l.split('\t').collect::<Vec<_>>()[..] {
            hex(at).zip(hex(end)).map(|(a, e)| r.picks.clashes.insert(a, (e, who.into())));
        }
    }
    for l in t.lines() {
        let v: Vec<&str> = l.split('\t').collect();
        match v[..] {
            [m, a, _, w @ ("hook" | "patch")] => {
                hex(a).map(|a| r.picks.spots.insert((m.into(), a), if w == "hook" { Winner::Hook } else { Winner::Patch }));
            }
            ["omit", m] => { r.picks.omit.insert(m.into(), true); r.needs_clean = true; }
            ["moved", _, _] => r.needs_clean = true,
            ["joined", m] => {
                r.joined.insert(m.into());
            }
            ["detour", at, was, from, to] => {
                if let (Some(at), Some(from), Some(to)) = (hex(at), hex(from), hex(to)) {
                    r.detours.insert((at, hex(was).map(|w| w as u32), from, to));
                }
            }
            _ => {}
        }
    }
    let names = crate::own::Names::new(mods_root);
    for (_, who) in r.picks.clashes.values_mut() { names.remap(who); }
    r.picks.spots = r.picks.spots.into_iter().map(|((mut name, a), w)| {
        names.remap(&mut name);
        ((name, a), w)
    }).collect();
    r.picks.omit = r.picks.omit.into_iter().map(|(mut m, v)| { names.remap(&mut m); (m, v) }).collect();
    r.sources = r.sources.into_iter().map(|mut m| { names.remap(&mut m); m }).collect();
    r.joined = r.joined.into_iter().map(|mut m| { names.remap(&mut m); m }).collect();
    Some(r)
}

/// The choices the copies on disk were made with.
pub fn saved_picks(mods_root: &Path) -> Picks {
    record(mods_root).unwrap_or_default().picks
}

/// A missing source must not silently turn a choice into a load-order win.
/// Leave-out choices are told by `explain`, which knows if one was replaced, isn't needed or isn't enough.
pub fn unused_picks(root: &Path, plan: &Plan) -> Vec<String> {
    let saved = saved_picks(root);
    let mut notes = BTreeSet::new();
    for (at, (end, name)) in saved.clashes {
        if !plan.clashes.iter().any(|c| c.meets(at,end) && (c.mods.contains(&name) || c.pick.is_some())) {
            notes.insert(format!("The saved choice of {name} at {at:#x} no longer applies. Check the mod name and switches."));
        }
    }
    for ((name, at),_) in saved.spots {
        if !plan.fixes.iter().any(|f| f.mod_name == name && f.spots.contains_key(&at)) {
            notes.insert(format!("The saved hook choice for {name} at {at:#x} no longer applies. Check the mod and its hooks."));
        }
    }
    notes.into_iter().collect()
}

type Records = Vec<(u64, Vec<u8>)>;

/// The records of an IPS file as (offset, bytes), and where the end mark starts.
fn records(b: &[u8]) -> Result<(Records, usize), String> {
    let ranges = crate::code::parse_ips(b)?;
    let wide = if b.starts_with(b"IPS32") { 4 } else { 3 };
    let (mut p, mut out) = (5, Vec::new());
    for (o, n) in ranges {
        let run = b[p + wide..p + wide + 2] == [0, 0];
        p += wide + 2;
        if run {
            out.push((o, vec![b[p + 2]; n as usize]));
            p += 3;
        } else {
            out.push((o, b[p..p + n as usize].to_vec()));
            p += n as usize;
        }
    }
    Ok((out, p))
}

/// The IPS file without what it writes into the instructions at these file offsets.
fn cut_ips(b: &[u8], words: &[u64]) -> Result<Vec<u8>, String> {
    let (recs, end) = records(b)?;
    let wide = if b.starts_with(b"IPS32") { 4 } else { 3 };
    let mut out = b[..5].to_vec();
    for (o, d) in recs {
        let mut from = 0;
        while from < d.len() {
            let inside = |i: usize| words.iter().any(|w| (*w..w + 4).contains(&(o + i as u64)));
            if inside(from) {
                from += 1;
                continue;
            }
            let to = (from..d.len()).find(|i| inside(*i)).unwrap_or(d.len());
            out.extend(&(o as u32 + from as u32).to_be_bytes()[4 - wide..]);
            out.extend(((to - from) as u16).to_be_bytes());
            out.extend(&d[from..to]);
            from = to;
        }
    }
    out.extend(&b[end..]);
    Ok(out)
}

/// The .pchtxt without what it writes into these instructions. A line that writes more keeps the rest, as lines of its own.
fn cut_pchtxt(t: &str, emulator: bool, words: &[u64]) -> Result<String, String> {
    let mut lines: Vec<String> = t.split_inclusive('\n').map(String::from).collect();
    let inside = |x: u64| words.iter().any(|w| (*w..w + 4).contains(&x));
    for (i, o, n) in crate::code::pchtxt_lines(t, emulator).1 {
        if !(o..o + n).any(inside) {
            continue;
        }
        let end = if lines[i].ends_with('\n') { "\n" } else { "" };
        let mut left = String::new();
        if !(o..o + n).all(inside) {
            let l = crate::code::strip_comment(lines[i].trim_end(), emulator).to_string();
            let d = pchtxt_value(&l, n, emulator).ok_or("a text line of its .pchtxt writes more than this spot")?;
            let at = l.split_whitespace().next().unwrap_or("");
            let at = u64::from_str_radix(at.trim_start_matches("0x").trim_start_matches("0X"), 16).map_err(|e| e.to_string())?;
            for (k, b) in d.iter().enumerate().filter(|(k, _)| !inside(o + *k as u64)) {
                if k == 0 || inside(o + k as u64 - 1) {
                    left += &format!("{}{:08X} ", if left.is_empty() { "" } else { "\n" }, at + k as u64);
                }
                left += &format!("{b:02X}");
            }
        }
        lines[i] = left + end;
    }
    Ok(lines.concat())
}

/// Every mod Set up leaves out because its patches write a hooked instruction or add code where another mod does, and every place
/// where two mods' patches don't agree. `ours`: the port's own hook places in the `main` with
/// build `main_build`. `game`: needed for a patch to win and to compare patches. Which
/// mods need a corrected copy depends on the program (host.rs `switches_files_off`).
pub fn plan(s: &Scan, mods_root: &Path, ours: &[(u64, String, String)], main_build: Option<&str>, game: Option<&Original>, picks: &Picks) -> Plan {
    let original = complete(s, mods_root, ours, main_build, game, picks);
    let Some(game) = game.filter(|g| g.clean()) else { return original };
    partial::Request { scan: s, root: mods_root, ours, build: main_build, game, picks }.resolve(original)
}

pub(crate) fn complete(s: &Scan, mods_root: &Path, ours: &[(u64, String, String)], main_build: Option<&str>, game: Option<&Original>, picks: &Picks) -> Plan {
    if crate::host::kind() == crate::host::Kind::Ryujinx {
        return Plan::default();
    }
    if crate::host::kind() == crate::host::Kind::YuzuFamily {
        if let Some(problem) = s.problems.iter().find(|e| e.to_ascii_lowercase().contains(".pchtxt:")) {
            return Plan { refusal: Some(format!("{problem}. The emulator may still use this patch. Check it or switch off that mod before merging.")), ..Plan::default() };
        }
    }
    let mut fixes: BTreeMap<&str, Fix> = BTreeMap::new();
    for p in &s.patches {
        if game.is_some_and(|g| crate::code::same_build(&p.build, &g.code.build) && !same_build(&p.build, &g.code.build)) {
            continue;
        }
        for t in hooks(s).filter(|t| same_build(&t.build, &p.build)) {
            if !covers(&p.ranges, t.addr - MAIN_BASE + 0x100) {
                continue;
            }
            let f = fixes.entry(&p.mod_name).or_insert_with(|| Fix::new(&p.mod_name));
            f.spots.entry(t.addr).or_default().hooks.insert(t.mod_name.clone());
        }
    }
    let mut out: Vec<Fix> = fixes.into_values().collect();
    // fefw_build.py `apply_exefs_patches`: a jump into another code file stops its Set up, which names the file it is in
    let far = |m: &str| -> Option<u64> {
        let end = game.filter(|_| crate::host::kind() == crate::host::Kind::FefwRecomp)?.text_end();
        let limit = game?.text_limit();
        s.patches.iter().filter(|p| p.mod_name == m && game.is_some_and(|g| same_build(&g.code.build, &p.build))).filter_map(bytes).find_map(|r| {
            let b = flat(r.iter());
            b.keys().filter(|a| *a % 4 == 0 && (MAIN_BASE..end).contains(*a)).copied().find(|a| {
                let w: Option<Vec<u8>> = (0..4).map(|k| b.get(&(a + k)).copied()).collect();
                let w = w.map_or(0, |v| u32::from_le_bytes(v.try_into().unwrap()));
                w & 0x7c00_0000 == 0x1400_0000 && arm::target(w, *a).is_none_or(|t| !(MAIN_BASE..limit).contains(&t))
            })
        })
    };
    let far: BTreeMap<&String, u64> = s.patch_order.iter().filter_map(|m| Some((m, far(m)?))).collect();
    let on_ours = |m: &str| s.patches.iter().filter(|p| p.mod_name == m && main_build.or_else(|| game.map(|g|g.code.build.as_str())).is_some_and(|b| same_build(b, &p.build))).any(|p| ours.iter().any(|(a, _, _)| *a >= MAIN_BASE && covers(&p.ranges, a - MAIN_BASE + 0x100)));
    // ObeliskChamber fefw_build.py:1633-1668 discards every patch
    // of that mod before applying any of them. Its hooks still count.
    let mut skipped = BTreeMap::new();
    if crate::host::kind() == crate::host::Kind::ObeliskChamber {
        for m in s.patch_order.iter().filter(|m|on_ours(m)) {
            skipped.insert(m.clone(), "ObeliskChamber leaves this mod's patches out because they change a place the program itself hooks. Get a compatible version.".into());
        }
        out.retain(|f| !skipped.contains_key(&f.mod_name));
    }
    let (mut names, mut used) = (BTreeSet::new(), Vec::new());
    for f in &mut out {
        f.leave = leave(s, &f.mod_name, game);
        f.blocked = blocked(s, f, game)
            .or_else(|| on_ours(&f.mod_name).then(|| "it also changes a spot the game program itself hooks, which Set up never allows".into()))
            .or_else(|| far.get(&f.mod_name).map(|a| FAR.replace("{}", &format!("0x{a:x}"))))
            .or_else(|| (!names.insert(copy_name(&f.mod_name).to_lowercase()) && !crate::host::switches_files_off()).then(|| "another mod's copy would have the same folder name".into()));
        for (a, spot) in &mut f.spots {
            spot.no_hook = in_a_row(s, &f.mod_name, *a).then(|| "its patch changes several instructions in a row here, and leaving one out could crash the game".into());
            match detour(s, &f.mod_name, *a, ours, game, &used) {
                Ok(d) => {
                    used.push((d.to, d.to + 4 * d.code.len() as u64));
                    spot.detour = Some(d);
                }
                Err(e) => spot.no_patch = Some(e),
            }
            spot.pick = picks.spots.get(&(f.mod_name.clone(), *a)).copied();
            let pick = spot.pick.unwrap_or(Winner::Hook);
            let other = if pick == Winner::Hook { Winner::Patch } else { Winner::Hook };
            spot.winner = [pick, other].into_iter().find(|w| spot.can(*w));
        }
        if f.blocked.is_none() {
            // where nobody can win in another version of the game, the copy is as good as the original there: Set up leaves it out
            let other = |a: u64| game.is_some_and(|g| !hooked_patches(s, &f.mod_name, a).any(|p| same_build(&p.build, &g.code.build)));
            f.blocked = f.spots.iter().find(|(a, x)| x.winner.is_none() && !other(**a)).map(|(a, x)| format!("at 0x{a:x}, {}", x.no_hook.clone().unwrap_or_default()));
        }
        settle(s, mods_root, f);
    }
    // fefw_build.py `_apply_exefs_patches`: "two patches add code at the same place", whoever's files they are
    if let Some(g) = game.filter(|g| g.clean() && crate::host::kind() == crate::host::Kind::FefwRecomp) {
        let gap = [(g.text_end() - MAIN_BASE + 0x100, g.text_limit() - g.text_end())];
        for m in &s.patch_order {
            let adds: Vec<Vec<(u64, u64)>> = s.patches.iter().filter(|p| p.mod_name == *m && same_build(&p.build, &g.code.build)).map(|p| common(&spans(&p.ranges, 1), &gap)).collect();
            if (1..adds.len()).all(|k| (0..k).all(|i| common(&adds[i], &adds[k]).is_empty())) {
                continue;
            }
            let k = out.iter().position(|f| f.mod_name == *m).unwrap_or_else(|| {
                out.push(Fix::new(m));
                out.len() - 1
            });
            out[k].joined = true;
            let mine: Option<Vec<Records>> = s.patches.iter().filter(|p| p.mod_name == *m && same_build(&p.build, &g.code.build)).map(bytes).collect();
            let mut seen = Bytes::new();
            let differ = mine.is_some_and(|v| v.iter().any(|r| flat(r.iter()).range(g.text_end()..g.text_limit()).any(|(a, b)| *seen.entry(*a).or_insert(*b) != *b)));
            out[k].blocked = out[k].blocked.take().or_else(|| unreadable(s, m)).or_else(|| differ.then(|| "two of its patch files add different code in the same place, so one of the files has to go".into())).or_else(|| (on_ours(m) || far.contains_key(m)).then(|| "it can't be used with this program anyway".into()));
            settle(s, mods_root, &mut out[k]);
        }
    }
    let mut plan = Plan { fixes: out, skipped, ..Plan::default() };
    // (`kept` asks: could two files of one mod be looked at?)
    plan.build = game.filter(|g| g.clean() && crate::host::kind() == crate::host::Kind::FefwRecomp).map(|g| g.code.build.clone()).unwrap_or_default();
    let overlaps = s.patches.iter().enumerate().any(|(i, p)| {
        s.patches[i + 1..].iter().any(|q| {
            p.mod_name != q.mod_name && same_build(&p.build, &q.build) && !common(&spans(&p.ranges, 4), &spans(&q.ranges, 4)).is_empty()
        })
    });
    let emblem = crate::host::recomp_patch_rules();
    if emblem && !s.incompatible_names.is_empty() {
        plan.refusal = Some(format!("{}. Use a compatible patch or leave out this mod's code.", s.incompatible_names[0].2));
        return plan;
    }
    if emblem && !s.patches.is_empty() && game.is_none_or(|g| !g.clean()) {
        plan.refusal = Some(format!("EmblemWeave needs the original code to check the patch locations. {NO_CLEAN}"));
    }
    if !overlaps && !emblem && plan.fixes.is_empty() && game.is_none_or(|g| !g.clean()) {
        return plan;
    }
    if !overlaps && !emblem && game.is_some_and(|g| !g.clean()) {
        let g = game.unwrap();
        plan.build = g.code.build.clone();
        plan.looked = s.patches.iter().filter(|p| same_build(&p.build, &plan.build)).map(|p| p.mod_name.clone()).collect();
        match verify::apply(s, mods_root, &plan, g, ours) {
            Ok(b) => plan.checked = b,
            Err(e) => plan.refusal = Some(e),
        }
        return plan;
    }
    let no = |t: &str| Some(t.to_string());
    let Some(game) = game.filter(|g| g.clean()) else {
        if overlaps { plan.unseen = no(NO_CLEAN); }
        return plan;
    };
    if s.whole.iter().any(|(m, p)| !s.no_hooks.contains(m) && p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("main"))) {
        plan.unseen = no("one of your mods replaces the game's whole main code file, so there is no common original to compare patches with");
        return plan;
    }
    let build = game.code.build.clone();
    plan.build = build.clone();
    if emblem { plan.segments = game.code.parts.clone(); }
    let mut layers: Vec<Layer> = Vec::new();
    let mut odd: Vec<&str> = Vec::new();
    let mut why: BTreeMap<&str, String> = BTreeMap::new();
    let mut fits = vec![(MAIN_BASE, game.text_limit())];
    if crate::host::runs_added_code() {
        fits.extend(game.data());
        fits.push(game.data_gap());
    } else {
        // what a patch writes behind the code ends up elsewhere there: only patches of the game's own code can be judged
        // Only a verified relocation may leave the original text. The file
        // offset is ambiguous for ordinary data, so check it separately.
        fits.extend(game.data().into_iter().filter(|(a,_)| game.file_offset(*a)==Some(a-MAIN_BASE+0x100)));
    }
    for m in &s.patch_order {
        let files: Vec<&PatchFile> = s.patches.iter().filter(|p| p.mod_name == *m && same_build(&p.build, &build)).collect();
        // Set up leaves out a mod with a patch file for this version that is damaged
        let problem = s.problems.iter().find(|t| {
            let file = t.split(": ").next().unwrap_or("").to_lowercase();
            t.starts_with(&format!("{m}/exefs/")) && [".ips", ".ips32", ".pchtxt"].iter().any(|e| file.ends_with(e)) && !t.contains("not a build ID") && !t.contains("no usable @nsobid")
        });
        if plan.skipped.contains_key(m) { continue; }
        if on_ours(m) && !files.is_empty() {
            let reason = "it changes a place the game program itself hooks. Switch off this mod or get a compatible version";
            plan.refusal = Some(format!("{m}: {reason}"));
            odd.push(m);
            why.insert(m, reason.into());
            continue;
        }
        if let Some(problem) = problem {
            plan.refusal = Some(format!("{problem}. Check the patch name and format or switch off {m}."));
            continue;
        }
        if files.is_empty() {
            continue;
        }
        if let Some(a) = far.get(m) {
            odd.push(m);
            why.insert(m, FAR.replace("{}", &format!("0x{a:x}")));
            continue;
        }
        let Some(recs) = files.iter().map(|p| bytes(p)).collect::<Option<Vec<_>>>() else {
            odd.push(m);
            why.insert(m, "its .pchtxt has values Fateloom can't read".into());
            continue;
        };
        let mut all = flat(recs.iter().flatten());
        // what Set up does with a patch outside the code and the data depends on the file and the settings
        // the recomps' own patch rules (`segment_limit`) stop at the end of the data
        let end = game.code.parts.last().filter(|_| crate::code::mod_rules_recomp(&mods_root.join(m))).map_or(u64::MAX, |(o, n)| MAIN_BASE + o + n);
        let translate = emblem && emblem::translated(game,&all);
        let out = all.keys().find(|a| **a >= end || !fits.iter().any(|(f, t)| (*f..*t).contains(a))
            && !(translate && game.file_offset(**a).is_some()));
        if recs.iter().flatten().any(|r| r.0 < 0x100) || out.is_some() {
            odd.push(m);
            why.insert(m, match out {
                Some(a) if !crate::host::runs_added_code() && *a < game.text_limit() => "it adds code behind the game's own, which doesn't work on EmblemWeave".into(),
                Some(a) if !crate::host::runs_added_code() => format!("EmblemWeave would put the change at 0x{a:x} in the wrong place"),
                Some(a) => format!("it writes outside the game's code and data (0x{a:x})"),
                None => "it changes the start of the game's file".into(),
            });
            continue;
        }
        let padded = emblem && s.patches.iter().any(|p| p.mod_name == *m && emblem::padded(p));
        if padded {
            // A renamed copy must not hide a conflict within this mod
            // that patches.rs:848-885 would reject between its files.
            let mut seen = Bytes::new();
            if recs.iter().any(|r| flat(r.iter()).iter().any(|(&a, &v)| seen.insert(a, v).is_some_and(|x| x != v))) {
                plan.refusal = Some(format!("{m} has patch files that disagree. Keep only one version of its patches."));
                continue;
            }
        }
        if translate || padded {
            let k=plan.fixes.iter().position(|f| f.mod_name==*m).unwrap_or_else(||{
                plan.fixes.push(Fix::new(m));
                plan.fixes.len()-1
            });
            let f=&mut plan.fixes[k];
            f.joined=true;
            f.leave.extend(s.patches.iter().filter(|p|p.mod_name==*m && !same_build(&p.build,&build)).map(|p|p.path.clone()));
            settle(s,mods_root,f);
        }
        let fix = plan.fixes.iter().find(|f| f.mod_name == *m);
        if fix.is_some_and(|f| f.blocked.is_some() || f.nothing_left) {
            continue;
        }
        for (a, x) in fix.iter().flat_map(|f| &f.spots) {
            for a in [Some(*a), x.detour.as_ref().filter(|_| x.winner == Some(Winner::Patch)).map(|d| d.at)].into_iter().flatten() {
                all.retain(|x, _| !(a..a + 4).contains(x));
            }
        }
        let beyond = (crate::host::last_patch_counts() && fix.is_none() && sorts_last(m)).then(|| format!("the folder {m} loads after Fateloom's copies. Rename the folder {m}, for example to 10-{m}, and check again"));
        layers.push(Layer { name: m.clone(), bytes: all, copied: fix.is_some(), beyond });
    }
    // where they write, as addresses
    let places = |m: &str| -> Vec<(u64, u64)> {
        let r: Vec<(u64, u64)> = s.patches.iter().filter(|p| p.mod_name == m && same_build(&p.build, &build)).flat_map(|p| p.ranges.iter().map(|(o, n)| (o.saturating_add(MAIN_BASE).saturating_sub(0x100), *n))).collect();
        spans(&r, 1)
    };
    // who has the free space can't be told either where one of them is in it
    let space = [(game.text_end(), game.text_limit()), game.data_gap()];
    let in_space = |r: &[(u64, u64)]| common(r, &space.iter().filter(|g| g.0 < g.1).map(|g| (g.0, g.1 - g.0)).collect::<Vec<_>>());
    while let Some(k) = layers.iter().position(|l| !l.copied && odd.iter().any(|m| !common(&in_space(&places(&l.name)), &places(m)).is_empty())) {
        let l = layers.remove(k);
        odd.extend(s.patch_order.iter().find(|m| **m == l.name).map(|m| m.as_str()));
    }
    for f in plan.fixes.iter_mut().filter(|f| f.blocked.is_none()) {
        let meets = |m: &str| s.patches.iter().any(|p| p.mod_name == f.mod_name && !f.leave.contains(&p.path) && s.patches.iter().any(|q| q.mod_name == m && same_build(&p.build, &q.build) && !common(&spans(&p.ranges, 4), &spans(&q.ranges, 4)).is_empty()));
        if odd.contains(&f.mod_name.as_str()) && s.patch_order.iter().any(|m| *m != f.mod_name && meets(m)) {
            f.blocked = Some("another mod patches some of the same places, and it has a patch that Fateloom can't compare".into());
        } else if let Some(m) = odd.iter().find(|m| **m != f.mod_name && meets(m)) {
            f.blocked = Some(format!("{m} patches some of the same places, and has a patch that Fateloom can't compare"));
        }
    }
    plan.odd = odd.iter().map(|m| (m.to_string(), why.remove(m).unwrap_or_else(|| "it adds code where such a mod does too".into()))).collect();
    if let Some((m, e)) = plan.odd.iter().next() {
        if emblem || overlaps || !plan.fixes.is_empty() {
            plan.refusal = Some(format!("{m}: {e}. Check that the mod supports this program."));
        }
    }
    if emblem {
        if let Some(p) = s.patches.iter().find(|p| !s.patches.iter().any(|q| q.mod_name == p.mod_name && same_build(&q.build, &build))) {
            plan.refusal = Some(format!("{} has no patch for this game version. EmblemWeave will stop. Leave out its patches or get a matching version.", p.mod_name));
        }
    }
    layers.retain(|l| !l.copied || plan.fixes.iter().any(|f| f.mod_name == l.name && f.blocked.is_none()));
    if plan.odd.is_empty() && plan.fixes.is_empty() {
        plan.blocks = data::separate(game,&mut layers);
    }
    let initial = clash::find(&layers, game, &[], &picks.clashes);
    used.extend(hooks(s).map(|t| (t.addr, t.addr.saturating_add(4))));
    used.extend(ours.iter().map(|t| (t.0, t.0.saturating_add(4))));
    for p in s.patches.iter().filter(|p| same_build(&p.build, &build)) {
        used.extend(p.ranges.iter().map(|(a, n)| (MAIN_BASE + a - 0x100, MAIN_BASE + a - 0x100 + n)));
    }
    let placed = match gaps::arrange(game, &mut layers, &used, &plan.fixes, &initial, s) {
        Ok(p) => p,
        Err((m, reason)) => {
            plan.refusal = Some(format!("{m}: {reason}. Check the mods or switch one off."));
            plan.clashes = initial;
            if let Some(f) = plan.fixes.iter_mut().find(|f| f.mod_name == m) {
                f.blocked = Some(reason);
            } else if emblem {
                plan.odd.insert(m, reason);
            } else {
                plan.fixes.push(Fix { blocked: Some(reason), ..Fix::new(&m) });
            }
            return plan;
        }
    };
    // the ways around hooks were made before the code they lead to had its place
    for f in plan.fixes.iter_mut().filter(|f| f.blocked.is_none()) {
        let Some(part) = placed.get(&f.mod_name) else { continue };
        for d in f.spots.values_mut().filter(|x| x.winner == Some(Winner::Patch)).filter_map(|x| x.detour.as_mut()) {
            for (i, w) in d.code.iter_mut().enumerate() {
                let pc = d.to + 4 * i as u64;
                let moved = arm::target(*w, pc).and_then(|t| part.route.moved.get(&t));
                // too far stays as it was, and the check below refuses it
                if let Some(now) = moved.and_then(|to| arm::aim(*w, pc, *to)) {
                    *w = now;
                }
            }
        }
    }
    for l in &mut layers {
        let part = &placed[&l.name];
        let r = &part.route;
        let block=plan.blocks.get(&l.name);
        let Some(with) = r.with.as_ref().or_else(||block.map(|b|&b.owner)) else { continue };
        let from = r
            .moved
            .keys()
            .chain(&r.shared)
            .chain(&r.drop)
            .next()
            .copied()
            .or_else(|| part.graph.added.first().copied())
            .unwrap_or(game.text_end());
        let k = plan.fixes.iter().position(|f| f.mod_name == l.name).unwrap_or_else(|| {
            plan.fixes.push(Fix::new(&l.name));
            plan.fixes.len() - 1
        });
        let f = &mut plan.fixes[k];
        f.leave = leave(s, &l.name, Some(game));
        f.moved = Some(Moved {
            dropped: !r.drop.is_empty(),
            with: with.clone(),
            from: block.map_or(from,|b|b.from),
            to: block.map_or(r.at(from),|b|b.to),
            same: !r.shared.is_empty() && r.moved.is_empty(),
            needs: part.needs.clone(),
            build: build.clone(),
            bytes: l.bytes.clone(),
        });
        f.blocked = blocked(s, f, Some(game)).or_else(|| {
            (!l.copied && !crate::host::switches_files_off() && !names.insert(copy_name(&l.name).to_lowercase()))
                .then(|| "another mod's copy would have the same folder name".into())
        });
        settle(s, mods_root, f);
        if let Some(why) = &f.blocked {
            plan.refusal = Some(format!("{}: {why}", l.name));
        }
        l.copied = true;
        l.beyond = None;
    }
    // who counts where they overlap is settled by our last folder, so by the names the player knows
    layers.sort_by_key(|l| s.patch_order.iter().position(|m| *m == l.name));
    let odd: Vec<clash::Odd> = odd.iter().map(|m| (*m, places(m))).collect();
    plan.clashes = loop {
        let found = clash::find(&layers, game, &odd, &picks.clashes);
        // a copy can't come in without a word on who counts where it overlaps
        let Some((name, why)) = found.iter().filter(|c| c.winner.is_none() && c.pick.is_none()).find_map(|c| {
            let l = layers.iter().find(|l| l.copied && c.mods.contains(&l.name))?;
            Some((l.name.clone(), c.no.values().next().cloned().unwrap_or_default()))
        }) else {
            break found;
        };
        layers.retain(|l| l.name != name);
        if let Some(f) = plan.fixes.iter_mut().find(|f| f.mod_name == name) {
            f.blocked = Some(format!("another mod patches some of the same places, and {why}"));
        }
        // a copy that leaves code to a mod without one now has nothing there to call
        while let Some(f) = plan.fixes.iter_mut().find(|f| f.blocked.is_none() && f.moved.as_ref().is_some_and(|m| m.needs.iter().any(|n| !layers.iter().any(|l| l.name == *n)))) {
            f.blocked = Some("it shares added code with a mod that can't be used here".into());
            layers.retain(|l| l.name != f.mod_name);
        }
    };
    if !crate::host::last_patch_counts() {
        for (c, writes) in plan.clashes.iter().filter_map(|c| Some((c, c.wins()?))) {
            for m in c.mods.iter().filter(|m| Some(*m) != c.winner.as_ref()) {
                let k = plan.fixes.iter().position(|f| f.mod_name == *m).unwrap_or_else(|| {
                    plan.fixes.push(Fix::new(m));
                    plan.fixes.len() - 1
                });
                plan.fixes[k].lost.extend(writes.keys());
            }
        }
        for f in plan.fixes.iter_mut().filter(|f| !f.lost.is_empty()) {
            f.blocked = f.blocked.take().or_else(|| unreadable(s, &f.mod_name));
            settle(s, mods_root, f);
        }
    }
    if plan.refusal.is_none() {
        if let Err(e) = verify::check(s, mods_root, &mut plan, game, &placed, &layers, ours) {
            plan.refusal = Some(e);
        }
    }
    plan.looked = layers.into_iter().map(|l| l.name).collect();
    plan
}

const FAR: &str = "it jumps into another of the game's code files at {}, which fefw-recomp can't run";

const NO_CLEAN: &str = "Fateloom needs the game's code as it was before any mod: the file named main in your game dump's exefs folder, for the game version you play. Keep that folder beside the romfs folder set on the Overview";

const NO_GAME: &str = "Fateloom can't see the game's own code. Set the game's exe on the Overview; if it is set, run its Set up once and read your mods again";

/// Whether the copy can be made, and whether it holds anything.
fn settle(s: &Scan, mods_root: &Path, f: &mut Fix) {
    if f.blocked.is_none() && crate::host::switches_files_off() {
        match pieces(s, f) {
            Ok((v, _)) => f.nothing_left = v.iter().all(|(_, b)| b.is_empty()),
            Err(e) => f.blocked = Some(e),
        }
    } else if f.blocked.is_none() {
        match files(s, mods_root, f) {
            Ok(v) => f.nothing_left = v.is_empty(),
            Err(e) => f.blocked = Some(e),
        }
    }
}

/// The mod's patch files for other game versions than this one that overlap another mod's: in the copy, which comes first, they would
/// change who counts there. Without them the mod is left out in that version, as it is without Fateloom.
fn leave(s: &Scan, mod_name: &str, game: Option<&Original>) -> BTreeSet<PathBuf> {
    let Some(game) = game else { return BTreeSet::new() };
    s.patches.iter().filter(|p| p.mod_name == mod_name && !same_build(&p.build, &game.code.build)).filter(|p| s.patches.iter().any(|q| q.mod_name != mod_name && same_build(&q.build, &p.build) && overlap(&p.ranges, &q.ranges))).map(|p| p.path.clone()).collect()
}

/// Whether the mod also changes an instruction right beside this one: one piece of code, which would be cut in two. The game's own
/// `main` can't tell whether such a neighbour only repeats the game's code, since Set up may have written this very patch into it.
fn in_a_row(s: &Scan, mod_name: &str, addr: u64) -> bool {
    let o = addr - MAIN_BASE + 0x100;
    hooked_patches(s, mod_name, addr).any(|p| covers(&p.ranges, o) && [o.wrapping_sub(4), o + 4].iter().any(|n| covers(&p.ranges, *n)))
}

/// The mod's patch files for a game version in which this address is hooked.
fn hooked_patches<'a>(s: &'a Scan, mod_name: &'a str, addr: u64) -> impl Iterator<Item = &'a PatchFile> {
    s.patches.iter().filter(move |p| p.mod_name == mod_name && hooks(s).any(|t| t.addr == addr && same_build(&t.build, &p.build)))
}

/// The instruction at `addr` with the mod's patches on `own`. None when a patch there can't be read or needs an unknown `own`.
fn patched(s: &Scan, mod_name: &str, build: &str, addr: u64, own: Option<u32>) -> Option<u32> {
    let o = addr - MAIN_BASE + 0x100;
    let mut now = own.map_or([None; 4], |w| w.to_le_bytes().map(Some));
    for p in s.patches.iter().filter(|p| p.mod_name == mod_name && same_build(&p.build, build) && covers(&p.ranges, o)) {
        let recs = bytes(p)?;
        for (at, d) in recs {
            for (k, b) in d.iter().enumerate() {
                if let Some(j) = (at + k as u64).checked_sub(o).filter(|j| *j < 4) {
                    now[j as usize] = Some(*b);
                }
            }
        }
    }
    Some(u32::from_le_bytes([now[0]?, now[1]?, now[2]?, now[3]?]))
}

/// What a patch file writes.
fn bytes(p: &PatchFile) -> Option<Records> {
    let b = fs::read(&p.path).ok()?;
    if is_pchtxt(&p.path) {
        pchtxt_bytes(&b, !crate::code::mod_rules_recomp(&mod_dir(p)))
    } else {
        Some(records(&b).ok()?.0)
    }
}

/// The mod's folder: the one that holds the exefs/ this file is in.
fn mod_dir(p: &PatchFile) -> PathBuf {
    let deep = p.file[p.mod_name.len()..].matches('/').count();
    p.path.ancestors().nth(deep).unwrap_or(Path::new("")).to_path_buf()
}

/// What a .pchtxt writes. None with a text value, which is no instruction, or values written backwards.
fn pchtxt_bytes(b: &[u8], emulator: bool) -> Option<Records> {
    let t = String::from_utf8_lossy(b);
    let t = t.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = t.lines().collect();
    if crate::host::kind() != crate::host::Kind::YuzuFamily && lines.iter().any(|l| l.trim_start().to_ascii_lowercase().starts_with("@little-endian")) {
        return None;
    }
    crate::code::pchtxt_lines(t, emulator).1.into_iter().map(|(i, o, n)| Some((o, pchtxt_value(crate::code::strip_comment(lines[i], emulator), n, emulator)?))).collect()
}

/// The `n` bytes a .pchtxt line writes; None for a text value.
fn pchtxt_value(l: &str, n: u64, emulator: bool) -> Option<Vec<u8>> {
    let mut v = l.split_whitespace().skip(1);
    let v: String = if emulator { v.last()?.into() } else { v.by_ref().collect() };
    if !v.bytes().all(|c| c.is_ascii_hexdigit()) || v.len() as u64 != 2 * n {
        return None;
    }
    (0..v.len()).step_by(2).map(|k| u8::from_str_radix(&v[k..k + 2], 16).ok()).collect()
}

/// The way around the hooked instruction at `addr` that runs the mod's patched one, or why there is none. `used`: added code of others.
fn detour(s: &Scan, mod_name: &str, addr: u64, ours: &[(u64, String, String)], game: Option<&Original>, used: &[(u64, u64)]) -> Result<Detour, String> {
    if !crate::host::runs_added_code() {
        return Err("EmblemWeave can't run the added code this takes".into());
    }
    let game = game.ok_or(if crate::host::kind() == crate::host::Kind::ObeliskChamber { NO_GAME } else { NO_CLEAN })?;
    let build = &game.code.build;
    if !hooked_patches(s, mod_name, addr).any(|p| same_build(&p.build, build)) {
        return Err("it is for another game version than the one set up".into());
    }
    let here = || hooks(s).filter(|t| same_build(&t.build, build));
    if here().any(|t| t.addr == addr && t.kind == "entryhook") {
        return Err("the hook is at the start of one of the game's functions, and there is no way around it".into());
    }
    if addr < MAIN_BASE + 4 {
        return Err("the game doesn't reach this spot in a straight line".into());
    }
    if game.addition(addr) {
        return Err("the game has no code of its own at this spot".into());
    }
    // the way around cuts the game's function in two, and the lifter may then no longer call such a hook elsewhere in it. How far the
    // function goes is not known here.
    let near = |a: u64| a != addr && a.abs_diff(addr) < 0x4000;
    if here().any(|t| t.kind == "midhook" && near(t.addr)) || ours.iter().any(|(a, kind, _)| kind == "midhook" && near(*a)) {
        return Err("another hook close by could stop running".into());
    }
    let at = addr - 4;
    let hooked = |a: u64| here().any(|t| t.addr == a) || ours.iter().any(|(o, _, _)| *o == a);
    if hooked(at) {
        return Err("the instruction before it is hooked too".into());
    }
    let others = |from: u64, to: u64| s.patches.iter().any(|p| p.mod_name != mod_name && same_build(&p.build, build) && overlap(&p.ranges, &[(from - MAIN_BASE + 0x100, to - from)]));
    if others(at, addr) {
        return Err("another mod changes the instruction before it".into());
    }
    let unread = || String::from("the patch there could not be read");
    let was = game.word(at);
    let first = patched(s, mod_name, build, at, was).ok_or_else(unread)?;
    let new = patched(s, mod_name, build, addr, game.word(addr)).ok_or_else(unread)?;
    // the game must come to the spot from the instruction before it, and only from there
    if ![was.unwrap_or(first), first].iter().all(|w| arm::goes_on(*w) && *w != 0xd503_201f) {
        return Err("the game doesn't reach this spot in a straight line".into());
    }
    // an error thrown in the called function would find its way back into code the game knows nothing of
    if [was.unwrap_or(first), first].iter().any(|w| arm::calls(*w)) {
        return Err("the game calls another function right before it".into());
    }
    // the lifter reads how many cases a jump table has from the comparison at the spot, where the game's own still stands
    let table = |a: u64| game.code.index(a).is_some_and(|i| game.code.words[i] & 0xffff_fc1f == 0xd61f_0000);
    if new & 0x7f80_001f == 0x7100_001f && (1..16).any(|k| table(addr + 4 * k)) {
        return Err("it decides which of the game's cases runs".into());
    }
    let own = |a: u64| game.added.iter().any(|(f, t)| (*f..*t).contains(&a));
    let direct = game.code.words.iter().enumerate().any(|(i, w)| {
        let a = MAIN_BASE + 4 * i as u64;
        arm::target(*w, a) == Some(addr) && !own(a)
    });
    if direct || jumps_there(s, build, addr) {
        return Err("the game also jumps straight to this spot".into());
    }
    // the end of the last page of the code; from there down, behind what other mods add
    let end = MAIN_BASE + (4 * game.code.words.len() as u64).div_ceil(PAGE) * PAGE;
    let no_room = "there is no free space left behind the game's code";
    let top = used.iter().filter(|(_, t)| *t <= end && *t > end - PAGE).map(|(f, _)| *f).min().unwrap_or(end);
    let make = |to: u64| -> Option<Vec<u32>> {
        let mut c = arm::moved(first, at, to)?;
        c.extend(arm::moved(new, addr, to + 4 * c.len() as u64)?);
        c.push(arm::b(to + 4 * c.len() as u64, addr + 4)?);
        Some(c)
    };
    let len = 4 * make(top - 64).ok_or("one of the instructions there can't be moved")?.len() as u64;
    let to = top - len;
    let code = make(to).ok_or("one of the instructions there can't be moved")?;
    let free = (to..top).step_by(4).all(|a| own(a) || (a >= game.text_end() && a < game.text_limit()
        && !game.padding().pinned.contains(&a) && game.code.index(a).is_none_or(|i| game.code.words[i] == 0)));
    let mine = s.patches.iter().any(|p| same_build(&p.build, build) && overlap(&p.ranges, &[(to - MAIN_BASE + 0x100, len)]));
    if !free || mine || others(to, top) {
        return Err(no_room.into());
    }
    arm::b(at, to).ok_or(no_room)?;
    Ok(Detour { build: build.clone(), at, was, to, code })
}

/// Whether any mod's patches jump to this address.
fn jumps_there(s: &Scan, build: &str, addr: u64) -> bool {
    s.patches.iter().filter(|p| same_build(&p.build, build)).any(|p| {
        // unread: a text value is no jump, and a file that can't be read is reported elsewhere
        bytes(p).unwrap_or_default().iter().any(|(o, d)| {
            let skip = (4 - o % 4) as usize % 4;
            d.get(skip..).unwrap_or_default().chunks_exact(4).enumerate().any(|(i, c)| {
                let a = (o + skip as u64 + 4 * i as u64).wrapping_sub(0x100).wrapping_add(MAIN_BASE);
                arm::target(u32::from_le_bytes(c.try_into().unwrap()), a) == Some(addr)
            })
        })
    })
}

/// What a mod's patch does at a spot, to show the player: the game's code around it, and the same with the patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// (address, the game's own instruction where known, the patched one where it differs)
    pub lines: Vec<(u64, Option<String>, Option<String>)>,
    /// Code the mod added that the patched instruction calls or jumps to, up to its end or a dozen instructions.
    pub added: Vec<(u64, String)>,
}

pub fn view(s: &Scan, f: &Fix, addr: u64, game: Option<&Original>) -> View {
    let build = hooks(s).filter(|t| t.addr == addr && hooked_patches(s, &f.mod_name, addr).any(|p| same_build(&p.build, &t.build))).map(|t| t.build.clone()).next().unwrap_or_default();
    let game = game.filter(|g| same_build(&g.code.build, &build));
    let new = |a: u64| {
        let own = game.and_then(|g| g.word(a));
        (own, patched(s, &f.mod_name, &build, a, own))
    };
    let mut lines = Vec::new();
    for a in (addr.saturating_sub(12).max(MAIN_BASE)..=addr + 12).step_by(4) {
        let (own, now) = new(a);
        if own.is_some() || now.is_some() {
            lines.push((a, own.map(|w| arm::text(w, a)), now.filter(|w| Some(*w) != own).map(|w| arm::text(w, a))));
        }
    }
    let mut added = Vec::new();
    if let Some(mut a) = new(addr).1.and_then(|w| arm::target(w, addr)).filter(|t| *t >= MAIN_BASE) {
        for _ in 0..64 {
            let (own, Some(w)) = new(a) else { break };
            if own == Some(w) || added.len() == 12 {
                break;
            }
            // a plain jump on to more of the mod's code is no step of its own
            match arm::target(w, a).filter(|t| w >> 26 == 5 && *t > MAIN_BASE && !added.iter().any(|(x, _)| x == t)) {
                Some(t) if new(t).0 != new(t).1 => a = t,
                _ => {
                    added.push((a, arm::text(w, a)));
                    if !arm::goes_on(w) {
                        break;
                    }
                    a += 4;
                }
            }
        }
    }
    View { lines, added }
}

/// The hooks that count at Set up when a patch is on them.
fn hooks(s: &Scan) -> impl Iterator<Item = &crate::code::Site> {
    s.sites.iter().filter(|t| t.addr >= MAIN_BASE && !s.no_hooks.contains(&t.mod_name))
}

/// The copy's folder: one level deep, whatever folder the mod is in, because the programs look only so far down.
fn copy_name(mod_name: &str) -> String {
    mod_name.replace('/', " - ")
}

/// Whether Set up sorts the mod before the copies: by its name inside a title's folder (`mod_sort_key`), with or without case.
fn sorts_first(mod_name: &str) -> bool {
    let name = crate::code::in_title(mod_name);
    name < FOLDER || name.to_lowercase() < FOLDER.to_lowercase()
}

/// Whether Set up can sort the mod after `LAST`.
fn sorts_last(mod_name: &str) -> bool {
    let short = crate::code::in_title(mod_name);
    short > LAST || short.to_lowercase() > LAST.to_lowercase()
}

/// A file the program reads and Fateloom doesn't would be missing from the copy.
fn unreadable(s: &Scan, mod_name: &str) -> Option<String> {
    // (where the mod's other files stay in use, one that isn't named for any game version doesn't matter)
    let matters = |p: &str| !crate::host::switches_files_off() || !p.contains("not a build ID");
    let p = s.problems.iter().find(|p| p.starts_with(&format!("{mod_name}/")) && matters(p))?;
    Some(format!("Fateloom can't read one of its files ({p})"))
}

fn blocked(s: &Scan, f: &Fix, game: Option<&Original>) -> Option<String> {
    let mine = |m: &str| m == f.mod_name;
    if let Some(why) = unreadable(s, &f.mod_name) {
        return Some(why);
    }
    for p in s.patches.iter().filter(|p| mine(&p.mod_name)) {
        if f.leave.contains(&p.path) {
            continue;
        }
        // the copy comes first by name, so another mod's bytes would win over it where they lost before: only where `clash` settles it
        let settled = |o: u64| {
            let (Some(g), Some(a)) = (game.filter(|g| g.clean()), o.checked_sub(0x100).map(|a| a + MAIN_BASE)) else { return false };
            let (end, limit) = (g.text_end(), g.text_limit());
            let near = f.spots.keys().any(|x| x.abs_diff(a) < 0x40);
            !near && (a < end || f.moved.is_some() && a < limit
                || f.moved.as_ref().is_some_and(|m| {
                    let (lo,hi)=g.data_gap();
                    (lo..hi).contains(&m.from) && (lo..hi).contains(&a) && !m.bytes.contains_key(&a)
                }) || g.data().iter().any(|(from, to)| (*from..*to).contains(&a)))
        };
        let own = spans(&p.ranges, 1);
        let meets = |q: &PatchFile| common(&own, &spans(&q.ranges, 1)).iter().any(|(o, n)| (*o..o + n).any(|x| !settled(x)));
        if let Some(o) = s.patches.iter().find(|q| !mine(&q.mod_name) && same_build(&q.build, &p.build) && meets(q)) {
            return Some(format!("{} patches some of the same places", o.mod_name));
        }
    }
    // (where the mod itself stays in use, its whole code files do too)
    for (_, w) in s.whole.iter().filter(|(m, _)| mine(m) && !crate::host::switches_files_off()) {
        let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        if let Some((o, _)) = s.whole.iter().find(|(m, x)| !mine(m) && name(x) == name(w)) {
            return Some(format!("{o} replaces the same code file"));
        }
        if name(w) == "main" {
            return Some("it replaces the game's whole main code file".into());
        }
        if sorts_first(&f.mod_name) {
            return Some(format!("its folder name sorts before \"{FOLDER}\", so Set up would take its code files from the wrong folder; rename the mod's folder"));
        }
    }
    None
}

/// The ranges (start, length) in order, joined where they touch, widened to whole steps of `to`.
fn spans(r: &[(u64, u64)], to: u64) -> Vec<(u64, u64)> {
    let mut v: Vec<(u64, u64)> = r.iter().filter(|r| r.1 > 0).map(|(o, n)| (o / to * to, o.saturating_add(*n).div_ceil(to) * to)).collect();
    v.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (a, b) in v {
        match out.last_mut().filter(|l| a <= l.0 + l.1) {
            Some(l) => l.1 = l.1.max(b - l.0),
            None => out.push((a, b - a)),
        }
    }
    out
}

/// What is in both, as (start, length); both as `spans` gives them.
fn common(a: &[(u64, u64)], b: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let (mut i, mut k, mut out) = (0, 0, Vec::new());
    while i < a.len() && k < b.len() {
        let (x, y) = (a[i], b[k]);
        let (from, to) = (x.0.max(y.0), (x.0 + x.1).min(y.0 + y.1));
        if from < to {
            out.push((from, to - from));
        }
        if x.0 + x.1 < y.0 + y.1 { i += 1 } else { k += 1 }
    }
    out
}

fn overlap(a: &[(u64, u64)], b: &[(u64, u64)]) -> bool {
    let mut b = b.to_vec();
    b.sort_unstable();
    let longest = b.iter().map(|r| r.1).max().unwrap_or(0);
    a.iter().any(|(o, n)| {
        let from = b.partition_point(|r| r.0 + longest <= *o);
        b[from..].iter().take_while(|r| r.0 < o + n).any(|r| r.0 + r.1 > *o)
    })
}

/// The files of one mod's copy: path below its folder, and what is in it.
fn files(s: &Scan, mods_root: &Path, f: &Fix) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    let root = mods_root.join(&f.mod_name);
    let below = |p: &Path| p.strip_prefix(&root).map(Path::to_path_buf).map_err(|_| format!("{}: not in {}", p.display(), root.display()));
    let read = |p: &Path| fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let recomp = crate::code::mod_rules_recomp(&root);
    let (mut out, mut writes) = (Vec::new(), false);
    let detours: Vec<&Detour> = f.spots.values().filter(|x| x.winner == Some(Winner::Patch)).filter_map(|x| x.detour.as_ref()).collect();
    for p in s.patches.iter().filter(|p| p.mod_name == f.mod_name) {
        if f.leave.contains(&p.path) || f.moved.as_ref().is_some_and(|m| same_build(&m.build, &p.build)) {
            continue;
        }
        let words: Vec<u64> = hooks(s).filter(|t| same_build(&t.build, &p.build) && f.spots.get(&t.addr).is_some_and(|x| x.winner.is_some())).map(|t| t.addr).chain(detours.iter().filter(|d| same_build(&d.build, &p.build)).map(|d| d.at)).map(|a| a - MAIN_BASE + 0x100).filter(|o| covers(&p.ranges, *o)).collect();
        let mut b = read(&p.path)?;
        if words.is_empty() {
            writes |= p.ranges.iter().any(|r| r.1 > 0);
        } else {
            let (cut, left) = if is_pchtxt(&p.path) {
                let t = String::from_utf8(b).map_err(|_| "its .pchtxt is not plain text")?;
                let c = cut_pchtxt(t.trim_start_matches('\u{feff}'), !recomp, &words)?;
                // the game's settings can change how Set up reads it ([mods] patch_rules), so neither way may touch the hook
                let mut left = crate::code::parse_pchtxt(&c, !recomp).1;
                writes |= !left.is_empty();
                left.extend(crate::code::parse_pchtxt(&c, recomp).1);
                (c.into_bytes(), left)
            } else {
                let c = cut_ips(&b, &words)?;
                let left = crate::code::parse_ips(&c)?;
                writes |= left.iter().any(|r| r.1 > 0);
                (c, left)
            };
            if words.iter().any(|w| covers(&left, *w)) {
                return Err("its patch file could not be cut".into());
            }
            b = cut;
        }
        out.push((below(&switched_on(&p.path))?, b));
    }
    for (_, w) in s.whole.iter().filter(|(m, _)| *m == f.mod_name) {
        writes = true;
        out.push((below(w)?, read(w)?));
    }
    if let Some(d) = detours.first() {
        let mut b = Bytes::new();
        for d in &detours {
            b.extend((d.at..).zip(arm::b(d.at, d.to).ok_or("too far")?.to_le_bytes()));
            b.extend((d.to..).zip(d.code.iter().flat_map(|w| w.to_le_bytes())));
        }
        writes = true;
        // a folder of its own: the mod can have a file of that name
        out.push((PathBuf::from("exefs/fateloom").join(format!("{}.ips", d.build)), ips32(&b)));
    }
    if let Some(m) = &f.moved {
        writes = true;
        out.push((PathBuf::from("exefs").join(format!("{}.ips", m.build)), ips32(&m.bytes)));
    }
    if !writes {
        if !f.leave.is_empty() {
            return Err("another mod patches some of the same places".into());
        }
        return Ok(Vec::new());
    }
    if let Some(recomp) = crate::code::mod_ini_rules(&root) {
        out.push((PathBuf::from("mod.ini"), format!("patch_rules = {}\n", if recomp { "recomp" } else { "emulator" }).into_bytes()));
    }
    Ok(out)
}

/// What one mod's patches come down to where the program doesn't leave the mod out by itself: per game version its corrected bytes,
/// and the files they stand for.
fn pieces(s: &Scan, f: &Fix) -> Result<(Vec<(String, Bytes)>, BTreeSet<PathBuf>), String> {
    let (mut out, mut off) = (Vec::new(), BTreeSet::new());
    let mine = || s.patches.iter().filter(|p| p.mod_name == f.mod_name && !f.leave.contains(&p.path));
    for build in mine().map(|p| &p.build).collect::<BTreeSet<_>>() {
        let files: Vec<&PatchFile> = mine().filter(|p| p.build == *build).collect();
        let spots: Vec<u64> = hooks(s).filter(|t| same_build(&t.build, build) && f.spots.get(&t.addr).is_some_and(|x| x.winner.is_some()) && files.iter().any(|p| covers(&p.ranges, t.addr - MAIN_BASE + 0x100))).map(|t| t.addr).collect();
        let moved = f.moved.as_ref().filter(|m| same_build(&m.build, build));
        let recs = files.iter().map(|p| bytes(p)).collect::<Option<Vec<_>>>();
        if spots.is_empty() && moved.is_none() && f.lost.is_empty() && !f.joined {
            continue;
        }
        let recs = recs.ok_or("one of its patches has values Fateloom can't read as code")?;
        if recs.iter().flatten().any(|r| r.0 < 0x100) {
            return Err("its patch writes outside the game's code".into());
        }
        let mut b = moved.map_or_else(|| flat(recs.iter().flatten()), |m| m.bytes.clone());
        let before = b.len();
        b.retain(|a, _| !f.lost.contains(a) && !spots.contains(&(a & !3)));
        if spots.is_empty() && moved.is_none() && b.len() == before && !f.joined {
            continue;
        }
        for d in f.spots.values().filter(|x| x.winner == Some(Winner::Patch)).filter_map(|x| x.detour.as_ref()).filter(|d| same_build(&d.build, build)) {
            b.extend((d.at..).zip(arm::b(d.at, d.to).ok_or("too far")?.to_le_bytes()));
            b.extend((d.to..).zip(d.code.iter().flat_map(|w| w.to_le_bytes())));
        }
        off.extend(files.iter().map(|p| switched_on(&p.path)));
        out.push((build.clone(), b));
    }
    Ok((out, off))
}

/// These bytes as an IPS file.
fn ips32(all: &Bytes) -> Vec<u8> {
    let mut runs: Vec<(u64, Vec<u8>)> = Vec::new();
    for (a, b) in all {
        match runs.last_mut().filter(|(at, d)| at + d.len() as u64 == *a && d.len() < 0xfffc) {
            Some((_, d)) => d.push(*b),
            None => runs.push((*a, vec![*b])),
        }
    }
    let mut out = b"IPS32".to_vec();
    for (a, d) in runs {
        out.extend(((a - MAIN_BASE + 0x100) as u32).to_be_bytes());
        out.extend((d.len() as u16).to_be_bytes());
        out.extend(d);
    }
    out.extend(b"EEOF");
    out
}

type Folder = BTreeMap<PathBuf, Vec<u8>>;

/// The winners, for a marker file.
fn clash_lines(plan: &Plan) -> String {
    // a winner nobody picked is not remembered as a pick
    plan.clashes.iter().filter_map(|c| Some(format!("{}\t0x{:x}\t0x{:x}\t{}\t{}\n", if c.pick.is_some() { "clash" } else { "unpicked" }, c.at, c.end, c.mods.join(", "), c.winner.as_ref()?))).collect()
}

/// What the folder that sorts last should hold: the picked mods' pieces.
fn last(plan: &Plan) -> Folder {
    let mut all = plan.corrections.clone();
    let mut note = String::from("Made by Fateloom: code of the mods picked to win where two mods' patches change the same place.\nDon't edit. Fateloom replaces or removes this folder.\n");
    plan.clashes.iter().filter_map(|c| c.wins()).for_each(|b| all.extend(b));
    note += &clash_lines(plan);
    if all.is_empty() || !crate::host::last_patch_counts() {
        return Folder::new();
    }
    Folder::from([(MARKER.into(), note.into_bytes()), (PathBuf::from("exefs").join(if crate::host::switches_files_off() { ips_name(&plan.build) } else { format!("{}.ips", plan.build) }), ips32(&all))])
}

/// What should be on disk.
struct Want {
    /// Everything our two folders should hold, by path below them. Empty when nothing can be fixed.
    folders: [(&'static str, Folder); 2],
    /// The mods' own patch files that should be switched off, by the path they have when on.
    off: BTreeSet<PathBuf>,
}

fn earlier(s: &Scan, root: &Path, reason: String) -> String {
    let Some(r) = record(root) else { return reason };
    let missing = r.sources.into_iter().filter(|m| !s.mods.contains(m)).collect::<Vec<_>>();
    let names = if missing.is_empty() { String::new() } else {
        format!(" They may still include changes from missing mods ({}).", missing.join(", "))
    };
    format!("{reason} Earlier copies are still active.{names} Take the copies away or fix the problem and merge again.")
}

fn wanted(s: &Scan, mods_root: &Path, plan: &Plan) -> Result<Want, String> {
    if let Some(e) = &plan.refusal {
        return Err(earlier(s, mods_root, e.clone()));
    }
    if crate::host::recomp_patch_rules() {
        if let Some(e) = s.problems.iter().find(|e| [".ips:", ".ips32:", ".pchtxt:"].iter().any(|ext| e.to_lowercase().contains(ext))
            && !s.incompatible_names.iter().any(|(m, _, why)| plan.omitted.contains(m) && why == *e)) {
            return Err(earlier(s, mods_root, format!("{e}. Check the mod's patch files before merging.")));
        }
    }
    let (first, off) = copies(s, mods_root, plan)?;
    let mut folders = [(FOLDER, first), (LAST, last(plan))];
    let inputs = crate::own::code_inputs(mods_root)?;
    if let Some(before) = &s.inputs {
        if before.as_ref().map_err(Clone::clone)? != &inputs {
            return Err("A mod changed during the merge. Nothing was written. Finish installing your mods and merge again.".into());
        }
    }
    if folders.iter().any(|(_, files)| !files.is_empty()) {
        for (_, files) in &mut folders {
            if let Some(note) = files.get_mut(Path::new(MARKER)) {
                note.extend_from_slice(format!("inputs\t{inputs}\n").as_bytes());
            }
        }
    }
    Ok(Want { folders, off })
}

/// The name of a patch file for this version. EmblemWeave wants 32 or 40 digits of the build ID (`build_matches`); the zeros behind them
/// don't count. The yuzu family compares the name with the ID in capital letters (`CollectPatches`, `HexToString`).
fn ips_name(build: &str) -> String {
    let short = [32, 40].into_iter().filter_map(|n| build.get(..n)).find(|t| build[t.len()..].bytes().all(|c| c == b'0'));
    format!("{}.ips", short.unwrap_or(build).to_uppercase())
}

/// This version as the mod that names it most fully does.
fn full(s: &Scan, build: &str) -> String {
    let all = s.patches.iter().map(|p| &p.build).chain(s.sites.iter().map(|t| &t.build));
    all.filter(|b| same_build(b, build)).max_by_key(|b| (b.trim_end_matches('0').len(), *b)).map_or(build, |b| b).to_string()
}

fn copies(s: &Scan, mods_root: &Path, plan: &Plan) -> Result<(Folder, BTreeSet<PathBuf>), String> {
    let fixes = &plan.fixes;
    let mut all = BTreeMap::new();
    let (mut off, mut joined) = (BTreeSet::new(), BTreeMap::<String, Bytes>::new());
    let one_file = crate::host::switches_files_off();
    let mut order: Vec<&Fix> = fixes.iter().filter(|f| f.blocked.is_none()).collect();
    order.sort_by_key(|f| copy_name(&f.mod_name).to_lowercase());
    // the game may still be set up with an older copy, so what that one replaced stays on record
    let mut detours = record(mods_root).unwrap_or_default().detours;
    let mut note = String::from("Made by Fateloom: copies of code patches, changed where they sit on another mod's hook or added code.\nDon't edit. Fateloom replaces or removes this folder.\n");
    for f in order.iter() { note += &format!("source\t{}\n", f.mod_name); }
    for m in &plan.omitted {
        note += &format!("omit\t{m}\n");
        if one_file {
            let active = s.patches.iter().filter(|p| p.mod_name == *m).map(|p| &p.path);
            let incompatible = s.incompatible_names.iter().filter(|(name, _, _)| name == m).map(|(_, path, _)| path);
            for p in active.chain(incompatible) {
                let path = switched_on(p);
                note += &format!("off\t{}\n", path.strip_prefix(mods_root).unwrap_or(&path).display());
                off.insert(path);
            }
        }
    }
    if !plan.guard.is_empty() {
        all.insert(PathBuf::from("00-Reserved/exefs").join(format!("{}.ips", plan.build)), ips32(&plan.guard));
    }
    for f in order {
        if one_file {
            let (made, mut files) = pieces(s, f)?;
            // EmblemWeave patches.rs:836-846 tolerates other builds only
            // beside a valid patch in the *same* mod. Don't publish those
            // alternatives in our folder, or leave them orphaned in theirs.
            if crate::host::recomp_patch_rules() {
                let mine = || s.patches.iter().filter(|p| p.mod_name == f.mod_name);
                if mine().any(|p| same_build(&p.build, &plan.build))
                    && mine().filter(|p| same_build(&p.build, &plan.build)).all(|p| files.contains(&switched_on(&p.path)))
                {
                    files.extend(mine().map(|p| switched_on(&p.path)));
                }
            }
            for (build, b) in made {
                if !crate::host::recomp_patch_rules() || same_build(&build, &plan.build) {
                    joined.entry(full(s, &build)).or_default().extend(b);
                }
            }
            for p in files {
                note += &format!("off\t{}\n", p.strip_prefix(mods_root).unwrap_or(&p).display());
                off.insert(p);
            }
        } else {
            for (p, b) in files(s, mods_root, f)? {
                all.insert(Path::new(&copy_name(&f.mod_name)).join(p), b);
            }
        }
        if f.joined {
            note += &format!("joined\t{}\n", f.mod_name);
        }
        if let Some(m) = &f.moved {
            note += &format!("moved\t{}\t0x{:x}\n", f.mod_name, m.to);
        }
        for (a, x) in &f.spots {
            let Some(who) = x.winner.map(|w| if w == Winner::Patch { "patch" } else { "hook" }) else { continue };
            note += &format!("{}\t0x{a:x}\t{}\t{who}\n", f.mod_name, x.hooks.iter().cloned().collect::<Vec<_>>().join(", "));
            if let Some(d) = x.detour.as_ref().filter(|_| who == "patch") {
                detours.insert((d.at, d.was, d.to, d.to + 4 * d.code.len() as u64));
            }
        }
    }
    for (at, was, from, to) in detours {
        note += &format!("detour\t0x{at:x}\t{}\t0x{from:x}\t0x{to:x}\n", was.map_or("?".into(), |w| format!("0x{w:x}")));
    }
    if !crate::host::last_patch_counts() {
        note += &clash_lines(plan);
    }
    for (build, b) in joined.iter().filter(|(_, b)| !b.is_empty()) {
        let data = if crate::host::recomp_patch_rules() { emblem::pack(&plan.segments,b)? } else {ips32(b)};
        all.insert(PathBuf::from("exefs").join(ips_name(build)), data);
    }
    if !all.is_empty() || !off.is_empty() || !plan.omitted.is_empty() {
        all.insert(MARKER.into(), note.into_bytes());
    }
    Ok((all, off))
}

/// How the folder on disk stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    /// Nothing to fix and no folder.
    #[default]
    None,
    /// There is something to fix, and no folder yet.
    Needed,
    /// The folder fits the mods.
    Current,
    /// The mods changed since it was written, or nothing needs it any more.
    Outdated,
}

/// Our folders hold something that Fateloom can't check or make again now, so they stay as they are.
fn kept(s: &Scan, mods_root: &Path, plan: &Plan) -> Option<String> {
    let r = record(mods_root)?;
    for (&at, (end, name)) in &r.picks.clashes {
        if plan.clashes.iter().any(|c| c.meets(at,*end) && c.pick.is_none() && !c.mods.contains(name)) {
            return Some(format!("The saved choice of {name} at {at:#x} no longer matches a mod. Choose a winner again or undo the old code merge first."));
        }
    }
    let is_off = |f: &Fix| s.patches.iter().any(|p| p.mod_name == f.mod_name && switched_on(&p.path) != p.path);
    let first = crate::own::unique(mods_root, crate::own::Kind::First, false).ok().flatten();
    let copy = |f: &&Fix| f.blocked.is_some() && (is_off(f) || first.as_ref().is_some_and(|dir| dir.join(copy_name(&f.mod_name)).is_dir()));
    let why = match &plan.unseen {
        Some(why) if r.needs_clean || plan.fixes.iter().any(|f| copy(&f)) => why.clone(),
        Some(_) => return None,
        None if plan.build.is_empty() && s.patches.iter().any(|p| r.joined.contains(&p.mod_name)) => NO_CLEAN.into(),
        None => {
            // a mod picked before that can't be compared since
            let lost = |(at, (end, m)): (&u64, &(u64, String))| plan.odd.contains_key(m) && !plan.clashes.iter().any(|c| c.meets(*at, *end) && c.mods.contains(m));
            let (_, (_, m)) = r.picks.clashes.iter().find(|x| lost(*x))?;
            format!("{m} was picked to win, and now has a patch that Fateloom can't compare")
        }
    };
    Some(format!("Fateloom left its copies of code patches as they are, because it can't check them: {why}. To start over, take the copies away"))
}

/// A pick that can't win right now: the copies are not written over with something the player didn't choose.
fn unmet(plan: &Plan) -> Option<String> {
    let clash = plan.clashes.iter().find_map(|c| {
        let p = c.pick.as_ref()?;
        Some(format!("{p} was picked to win at 0x{:x}, but can't right now: {}. Nothing was changed. Clear this choice or fix the problem before merging again.", c.at, c.no.get(p)?))
    });
    clash.or_else(|| plan.fixes.iter().filter(|f| f.blocked.is_none()).find_map(|f| {
        let (a, x) = f.spots.iter().find(|(_, x)| x.pick.is_some_and(|p| !x.can(p)) && x.winner.is_some())?;
        let (who, why) = if x.pick == Some(Winner::Patch) { (f.mod_name.clone(), &x.no_patch) } else { (x.hooks.iter().cloned().collect::<Vec<_>>().join(", "), &x.no_hook) };
        Some(format!("{who} was picked to win at 0x{a:x}, but can't right now: {}. Nothing was changed. Clear this choice or fix the problem before merging again.", why.clone().unwrap_or_default()))
    }))
}

pub fn state(s: &Scan, mods_root: &Path, plan: &Plan) -> Result<State, String> {
    if let Some(why) = kept(s, mods_root, plan) {
        return Err(why);
    }
    let installed = crate::own::patches::Installed::load(mods_root, false)?;
    let want = wanted(s, mods_root, plan)?;
    let mut off = installed.active();
    if installed.damaged.is_some() {
        return Ok(State::Outdated);
    }
    let on_disk = !off.is_empty() || !installed.dirs.is_empty()
        || s.excluded.iter().any(|d| {
            let mut paths = Vec::new();
            crate::code::files_below(&d.join("exefs"), &mut paths);
            paths.iter().any(|p| switched_on(p) != *p)
        });
    off.retain(|p| !s.excluded.iter().any(|d| p.starts_with(d)));
    let any = want.folders.iter().any(|(_, files)| !files.is_empty());
    let fits = off == want.off && want.folders.iter().all(|(name, files)| installed.fits(mods_root, name, files));
    Ok(match (on_disk, fits && unmet(plan).is_none()) {
        (true, true) => State::Current,
        (true, false) => State::Outdated,
        // a pick that can't win is told on writing
        (false, _) => if any || unmet(plan).is_some() { State::Needed } else { State::None },
    })
}

/// Undo only known patch renames. A deleted copy can still have a recovery record.
pub fn remove_all(mods_root: &Path) -> Result<bool, String> {
    crate::own::patches::remove(mods_root)
}

/// Undo with one notice for each newly absent source or unclaimed copy.
pub fn remove_with_notes(mods_root:&Path)->Result<(bool,Vec<String>),String>{
    crate::own::patches::remove_with_notes(mods_root)
}

/// Writes the folders, or removes ours when nothing needs them. Set up has to run afterwards.
pub fn write(s: &Scan, mods_root: &Path, plan: &Plan) -> Result<State, String> {
    write_with_notes(s,mods_root,plan).map(|(state,_)|state)
}

pub fn write_with_notes(s:&Scan, mods_root:&Path, plan:&Plan)->Result<(State,Vec<String>),String> {
    let tx = crate::own::transaction::Transaction::new(mods_root,"patches").map_err(|e|e.to_string())?;
    if !s.keep_copies.is_empty() {
        return Err(s.keep_copies.join(" "));
    }
    if let Some(why) = kept(s, mods_root, plan).or_else(|| unmet(plan)) {
        return Err(why);
    }
    let mut installed = crate::own::patches::Installed::load(mods_root, false)?;
    let Want { folders: all, off } = wanted(s, mods_root, plan)?;
    installed.keep_damaged(mods_root)?;
    installed.publish(mods_root, tx, &all, &off, &s.excluded)?;
    Ok((if all.iter().all(|(_, w)| w.is_empty()) { State::None } else { State::Current },installed.notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "abababababababababababababababababababab";

    fn ips(recs: &[(u32, &[u8])]) -> Vec<u8> {
        let mut b = b"PATCH".to_vec();
        for (o, d) in recs {
            b.extend(&o.to_be_bytes()[1..]);
            b.extend((d.len() as u16).to_be_bytes());
            b.extend(*d);
        }
        b.extend(b"EOF");
        b
    }
    fn mods(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("fateloom_codefix_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for m in ["Hook", "Patch"] {
            fs::create_dir_all(root.join(m).join("exefs")).unwrap();
        }
        fs::write(root.join("Hook/exefs/h.sites"), format!("@nsobid {ID}\ninline 0x7100001000\n")).unwrap();
        root
    }
    fn look(root: &Path) -> (Scan, Plan) {
        let s = crate::code::scan(root);
        let f = plan(&s, root, &[], None, None, &Picks::default());
        (s, f)
    }

    #[test]
    fn code_merge_only_restores_patches() {
        let root = mods("dll_off");
        let dll = root.join("Patch/exefs/mod.dll.fateloom-off");
        fs::write(&dll, b"untouched").unwrap();
        let (s, f) = look(&root);
        assert_eq!(state(&s, &root, &f), Ok(State::None));
        assert_eq!(write(&s, &root, &f), Ok(State::None));
        assert_eq!(remove_all(&root), Ok(false));
        for ext in ["IPS", "ips32", "pchtxt"] {
            let patch = root.join(format!("Patch/exefs/a.{ext}"));
            fs::write(switched_off(&patch), b"patch").unwrap();
            assert_eq!(remove_all(&root), Ok(false));
            assert!(!patch.exists() && switched_off(&patch).is_file());
        }
        assert_eq!(fs::read(dll).unwrap(), b"untouched");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn changed_patch_after_scan_cannot_publish_old_copies() {
        let root = mods("stale");
        let file = root.join(format!("Patch/exefs/{ID}.ips"));
        fs::write(&file, ips(&[(0x200, &[1; 4]), (0x1100, &[2; 4])])).unwrap();
        let (scan, plan) = look(&root);
        let updated = ips(&[(0x200, &[9; 4]), (0x1100, &[2; 4])]);
        fs::write(&file, &updated).unwrap();
        assert!(write(&scan, &root, &plan).unwrap_err().contains("changed during"));
        assert_eq!(fs::read(file).unwrap(), updated);
        assert!(!root.join(FOLDER).exists() && !root.join(LAST).exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn writes_a_copy_without_the_hooked_spot() {
        let root = mods("copy");
        // the hooked spot is at file offset 0x1100; a long run, a record beside it, and another code file
        let patch = ips(&[(0x200, &[1, 2, 3, 4]), (0x1100, &[5, 6, 7, 8]), (0x3000, &[9; 40])]);
        fs::write(root.join(format!("Patch/exefs/{ID}.ips")), &patch).unwrap();
        fs::write(root.join("Patch/exefs/sdk"), b"whole").unwrap();
        fs::write(root.join("Patch/exefs/own.dll"), b"MZ").unwrap();
        let (s, f) = look(&root);
        assert_eq!((f.fixes.len(), &f.fixes[0].blocked, f.fixes[0].spots[&0x7100001000].hooks.contains("Hook")), (1, &None, true));
        assert_eq!(state(&s, &root, &f), Ok(State::Needed));
        assert_eq!(write(&s, &root, &f), Ok(State::Current));
        let copy = root.join(FOLDER).join("Patch/exefs");
        assert_eq!(fs::read(copy.join(format!("{ID}.ips"))).unwrap(), ips(&[(0x200, &[1, 2, 3, 4]), (0x3000, &[9; 40])]));
        assert_eq!(fs::read(copy.join("sdk")).unwrap(), b"whole");
        assert!(!copy.join("own.dll").exists());
        assert_eq!(fs::read(root.join(format!("Patch/exefs/{ID}.ips"))).unwrap(), patch);
        // the copies are not mods of the player's
        let (s, f) = look(&root);
        assert_eq!((s.mods.len(), f.fixes.len(), state(&s, &root, &f)), (2, 1, Ok(State::Current)));
        // the patch changes, then the hook goes: written again, then removed
        fs::write(root.join(format!("Patch/exefs/{ID}.ips")), ips(&[(0x1100, &[5, 6, 7, 8]), (0x3000, &[8; 4])])).unwrap();
        let (s, f) = look(&root);
        assert_eq!(state(&s, &root, &f), Ok(State::Outdated));
        assert_eq!(write(&s, &root, &f), Ok(State::Current));
        fs::remove_dir_all(root.join("Hook")).unwrap();
        let (s, f) = look(&root);
        assert_eq!((f.fixes.len(), state(&s, &root, &f)), (0, Ok(State::Outdated)));
        assert_eq!(write(&s, &root, &f), Ok(State::None));
        assert!(!root.join(FOLDER).exists());
        // a folder of that name that is not ours stays
        fs::create_dir_all(root.join(FOLDER)).unwrap();
        assert!(write(&s, &root, &f).is_err() && root.join(FOLDER).exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn leaves_what_it_cannot_fix() {
        let root = mods("blocked");
        let p = root.join(format!("Patch/exefs/{ID}.ips"));
        fs::write(&p, ips(&[(0x10fc, &[1; 12])])).unwrap();
        assert!(look(&root).1.fixes[0].blocked.as_ref().unwrap().contains("in a row"));
        let why = |want: &str| {
            let w = look(&root).1.fixes[0].blocked.clone().unwrap_or_default();
            assert!(w.contains(want), "{want}: {w}");
        };
        // nothing else would be left; then a file Fateloom can't read
        fs::write(&p, ips(&[(0x1100, &[1; 4])])).unwrap();
        assert!(look(&root).1.fixes[0].nothing_left);
        fs::write(&p, ips(&[(0x1100, &[1; 4]), (0x4000, &[1; 4])])).unwrap();
        fs::write(root.join("Patch/exefs/bad.ips"), b"PATCH").unwrap();
        why("can't read one of its files");
        fs::remove_file(root.join("Patch/exefs/bad.ips")).unwrap();
        // a place the port hooks itself, for this version only
        let s = crate::code::scan(&root);
        let ours = [(0x7100003f00u64, String::new(), String::new())];
        let skipped = plan(&s, &root, &ours, Some(&crate::code::norm_build(ID).unwrap()), None, &Picks::default());
        assert!(skipped.fixes.is_empty() && skipped.skipped["Patch"].contains("itself hooks"));
        assert_eq!(plan(&s, &root, &ours, Some(&"cd".repeat(32)), None, &Picks::default()).fixes[0].blocked, None);
        // hooks that give way at Set up: the mod is switched off, or its hook list has a bad line
        fs::write(root.join("Hook/mod.ini"), "exefs = off\n").unwrap();
        assert!(look(&root).1.fixes.is_empty());
        fs::remove_file(root.join("Hook/mod.ini")).unwrap();
        assert_eq!(look(&root).1.fixes.len(), 1);
        fs::write(root.join("Hook/exefs/h.sites"), format!("@nsobid {ID}\ninline 0x7100001000\ninline what\n")).unwrap();
        assert!(look(&root).1.fixes.is_empty());
        fs::write(root.join("Hook/exefs/h.sites"), format!("@nsobid {ID}\ninline 0x7100001000\n")).unwrap();
        // a whole code file in a folder that sorts before the copies
        fs::write(root.join("Patch/exefs/sdk"), b"x").unwrap();
        fs::rename(root.join("Patch"), root.join("!Patch")).unwrap();
        why("sorts before");
        fs::rename(root.join("!Patch"), root.join("Patch")).unwrap();
        fs::remove_file(root.join("Patch/exefs/sdk")).unwrap();
        // a third mod on the same bytes, or with the same code file
        fs::write(&p, ips(&[(0x200, &[1; 4]), (0x1100, &[1; 4])])).unwrap();
        fs::create_dir_all(root.join("Third/exefs")).unwrap();
        fs::write(root.join(format!("Third/exefs/{ID}.ips")), ips(&[(0x202, &[1; 8])])).unwrap();
        assert!(look(&root).1.fixes[0].blocked.as_ref().unwrap().starts_with("Third patches"));
        fs::remove_file(root.join(format!("Third/exefs/{ID}.ips"))).unwrap();
        for m in ["Third", "Patch"] {
            fs::write(root.join(m).join("exefs/sdk"), b"x").unwrap();
        }
        assert!(look(&root).1.fixes[0].blocked.as_ref().unwrap().starts_with("Third replaces"));
        assert_eq!(write(&crate::code::scan(&root), &root, &look(&root).1), Ok(State::None));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn keeps_rules_and_names() {
        let root = mods("rules");
        // file offsets: the hook at 0x7100001000 is 0x1100
        let t = format!("\u{feff}@nsobid-{ID}\n@enabled\n00001100 01020304\n00003000 01020304\n");
        fs::write(root.join("Patch/mod.ini"), "patch_rules = \"recomp\"\n").unwrap();
        fs::write(root.join("Patch/exefs/a.pchtxt"), &t).unwrap();
        let (s, f) = look(&root);
        assert_eq!((f.fixes.len(), &f.fixes[0].blocked), (1, &None));
        let c = files(&s, &root, &f.fixes[0]).unwrap();
        assert!(c.iter().any(|(p, b)| p == Path::new("mod.ini") && b == b"patch_rules = recomp\n"));
        assert!(c.iter().any(|(_, b)| String::from_utf8_lossy(b).contains("00003000") && !String::from_utf8_lossy(b).contains("00001100")));
        // two mods whose copies would share a folder: only the first gets one
        fs::remove_dir_all(root.join("Patch")).unwrap();
        for m in ["A/B", "A - B"] {
            fs::create_dir_all(root.join(m).join("exefs")).unwrap();
        }
        fs::write(root.join(format!("A/B/exefs/{ID}.ips")), ips(&[(0x1100, &[1; 4]), (0x4000, &[1; 4])])).unwrap();
        fs::write(root.join(format!("A - B/exefs/{ID}.ips")), ips(&[(0x1102, &[1; 2]), (0x5000, &[1; 4])])).unwrap();
        let (_, f) = look(&root);
        assert_eq!(f.fixes.len(), 2);
        assert!(f.fixes.iter().any(|f| f.blocked.is_some()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lets_the_patch_win() {
        let root = mods("wins");
        let id = crate::code::norm_build(ID).unwrap();
        let p = root.join(format!("Patch/exefs/{ID}.ips"));
        // the hooked instruction, one beside it, and one elsewhere: with the patch winning, the row stays whole
        fs::write(&p, ips(&[(0x1100, &0xf100_0d1fu32.to_le_bytes()), (0x3000, &[9; 4])])).unwrap();
        let mut words = vec![0xf100_051fu32; 0x1100 - 8];
        words[0x3ff] = 0xcb16_0348;
        let own = |w: &[u32]| Original::new(Code::new(id.clone(), w.to_vec()));
        let picks = Picks { spots: [(("Patch".to_string(), 0x7100001000), Winner::Patch)].into(), ..Picks::default() };
        let go = |w: &[u32]| {
            let s = crate::code::scan(&root);
            let f = plan(&s, &root, &[], None, Some(&own(w)), &picks);
            (s, f)
        };
        let (s, f) = go(&words);
        assert_eq!((f.fixes[0].spots[&0x7100001000].winner, &f.fixes[0].blocked), (Some(Winner::Patch), &None));
        let v = view(&s, &f.fixes[0], 0x7100001000, Some(&own(&words)));
        assert!(v.lines.iter().any(|(a, o, n)| *a == 0x7100001000 && o.as_deref() == Some("cmp x8, #0x1") && n.as_deref() == Some("cmp x8, #0x3")));
        // the end of the page: the instruction before, the patched one, back
        let c = files(&s, &root, &f.fixes[0]).unwrap();
        let (_, d) = c.iter().find(|(p, _)| p.starts_with("exefs/fateloom")).unwrap();
        let r = records(d).unwrap().0;
        let w: Vec<u32> = r[1].1.chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        let to = MAIN_BASE + 0x5000 - 12;
        assert_eq!((r[0].0, arm::target(u32::from_le_bytes(r[0].1[..].try_into().unwrap()), 0x7100000ffc)), (0x10fc, Some(to)));
        assert_eq!((r[1].0, &w[..2], arm::target(w[2], to + 8)), (0x50f4, &[0xcb16_0348, 0xf100_0d1f][..], Some(0x7100001004)));
        assert_eq!(records(&c[0].1).unwrap().0, [(0x3000, vec![9; 4])]);
        // the choice and what was there are kept; Set up's own copy with ours in it reads the same
        assert_eq!(write(&s, &root, &f), Ok(State::Current));
        assert_eq!(saved_picks(&root), picks);
        let r = record(&root).unwrap();
        assert_eq!(r.detours, BTreeSet::from([(0x7100000ffc, Some(0xcb16_0348), to, to + 12)]));
        let mut built = words.clone();
        built.resize(0x1400, 0);
        built[0x3ff] = arm::b(0x7100000ffc, to).unwrap();
        built[0x13fd..].copy_from_slice(&w);
        built[(0x3000 - 0x100) / 4] = 0x0909_0909;
        let main = root.join("../").canonicalize().unwrap().join(format!("fateloom_codefix_game_{}", std::process::id())).join("main");
        fs::create_dir_all(main.parent().unwrap()).unwrap();
        let put = |w: &[u32], list: &str| {
            let mut b = vec![0u8; 0x100];
            b[..4].copy_from_slice(b"NSO0");
            b[0x10..0x14].copy_from_slice(&0x100u32.to_le_bytes());
            for o in [0x18, 0x60] {
                b[o..o + 4].copy_from_slice(&(4 * w.len() as u32).to_le_bytes());
            }
            b[0x40..0x54].fill(0xab);
            b.extend(w.iter().flat_map(|w| w.to_le_bytes()));
            fs::write(&main, b).unwrap();
            fs::write(main.with_file_name("exefs_mods.txt"), list).unwrap();
        };
        let list = format!("applied\t{FOLDER}/Patch\nleft out\tPatch\twhy\n");
        put(&built, &list);
        let find = |s: &Scan| Original::find(std::slice::from_ref(&main), None, s, &root);
        let s = crate::code::scan(&root);
        let game = find(&s).unwrap();
        assert_eq!((game.word(0x7100000ffc), game.word(0x7100001000), game.word(0x7100002f00)), (Some(0xcb16_0348), Some(0xf100_051f), None));
        assert_eq!(plan(&s, &root, &[], None, Some(&game), &picks), f);
        // the other pick is written, but not set up yet: the patch can still win again
        let hook = Picks { spots: [(("Patch".to_string(), 0x7100001000), Winner::Hook)].into(), ..Picks::default() };
        let g = plan(&s, &root, &[], None, Some(&game), &hook);
        assert_eq!(write(&s, &root, &g), Ok(State::Current));
        assert_eq!(state(&s, &root, &g), Ok(State::Current));
        assert_eq!(plan(&s, &root, &[], None, find(&s).as_ref(), &picks), f);
        assert_eq!(write(&s, &root, &f), Ok(State::Current));
        // without the game's code the pick can't be kept: the copies stay as they are
        let g = plan(&s, &root, &[], None, None, &picks);
        assert_eq!(state(&s, &root, &g), Ok(State::Outdated));
        assert!(write(&s, &root, &g).unwrap_err().contains("Patch was picked"));
        assert_eq!(saved_picks(&root), picks);
        // a main that holds something else than the mods' files say, or a mod that is gone, shows nothing
        built[(0x3000 - 0x100) / 4] = 1;
        put(&built, &list);
        assert!(find(&s).is_none());
        put(&words, "applied\tGone\n");
        assert!(find(&s).is_none());
        // set up with the patch before the hook mod came: what the game had there is not known, and the patch still is
        let mut had = words.clone();
        had[0x400] = 0xf100_0d1f;
        had[(0x3000 - 0x100) / 4] = 0x0909_0909;
        put(&had, "applied\tPatch\n");
        let game = find(&s).unwrap();
        let v = view(&s, &f.fixes[0], 0x7100001000, Some(&game));
        assert!(v.lines.contains(&(0x7100001000, None, Some("cmp x8, #0x3".into()))));
        let _ = fs::remove_dir_all(main.parent().unwrap());
        // changes in a row: only the patch can win, and it brings both along
        fs::write(&p, ips(&[(0x10fc, &[0x1f, 0x09, 0, 0xf1, 0x1f, 0x0d, 0, 0xf1])])).unwrap();
        let (s, f) = go(&words);
        assert!(f.fixes[0].spots[&0x7100001000].no_hook.is_some() && f.fixes[0].blocked.is_none());
        let c = files(&s, &root, &f.fixes[0]).unwrap();
        assert!(records(&c[1].1).unwrap().0[1].1.starts_with(&[0x1f, 0x09, 0, 0xf1, 0x1f, 0x0d, 0, 0xf1]));
        // no way around: the game jumps to the spot, or doesn't reach it from the instruction before; no room; an entry hook
        fs::write(&p, ips(&[(0x1100, &0xf100_0d1fu32.to_le_bytes()), (0x3000, &[9; 4])])).unwrap();
        let why = |w: &[u32]| go(w).1.fixes[0].spots[&0x7100001000].no_patch.clone().unwrap_or_default();
        let mut x = words.clone();
        x[0x500] = arm::b(MAIN_BASE + 0x1400, 0x7100001000).unwrap();
        assert!(why(&x).contains("jumps straight"));
        x = words.clone();
        x[0x3ff] = 0xd65f_03c0;
        assert!(why(&x).contains("straight line"));
        x = words.clone();
        x.resize(0x1400, 0xf100_051f);
        assert!(why(&x).contains("no free space"));
        x = words.clone();
        x[0x3ff] = 0x9400_0010;
        assert!(why(&x).contains("calls another"));
        x = words.clone();
        x[0x404] = 0xd61f_0200;
        assert!(why(&x).contains("cases"));
        fs::write(root.join("Hook/exefs/h.sites"), format!("@nsobid {ID}\ninline 0x7100001000\nmidhook 0x7100001010\n")).unwrap();
        assert!(why(&words).contains("another hook close by"));
        fs::write(root.join("Hook/exefs/h.sites"), format!("@nsobid {ID}\nentryhook 0x7100001000\n")).unwrap();
        assert!(why(&words).contains("start of one"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn other_versions_and_endless_jumps() {
        let root = mods("versions");
        let two = "cd".repeat(20);
        fs::write(root.join("Hook/exefs/2.sites"), format!("@nsobid {two}\ninline 0x7100002000\n")).unwrap();
        let row = 0xf100_0d1fu32.to_le_bytes().repeat(2);
        fs::write(root.join(format!("Patch/exefs/{ID}.ips")), ips(&[(0x1100, &row), (0x3000, &[9; 4])])).unwrap();
        fs::write(root.join(format!("Patch/exefs/{two}.ips")), ips(&[(0x2100, &row)])).unwrap();
        let s = crate::code::scan(&root);
        let game = |w: Vec<u32>| Original::new(Code::new(crate::code::norm_build(ID).unwrap(), w));
        let words = vec![0xf100_051fu32; 0x1100];
        // in the version set up, the patch wins; the other one is copied as it is
        let f = plan(&s, &root, &[], None, Some(&game(words.clone())), &Picks::default());
        assert_eq!((&f.fixes[0].blocked, f.fixes[0].spots[&0x7100001000].winner, f.fixes[0].spots[&0x7100002000].winner), (&None, Some(Winner::Patch), None));
        let c = files(&s, &root, &f.fixes[0]).unwrap();
        assert!(c.iter().any(|(p, b)| p.to_string_lossy().contains(&two) && *b == ips(&[(0x2100, &row)])));
        // a patch that jumps to an endless loop still shows
        let to = arm::b(0x7100001000, 0x7100003000).unwrap().to_le_bytes();
        fs::write(root.join(format!("Patch/exefs/{ID}.ips")), ips(&[(0x1100, &to), (0x3100, &0x1400_0000u32.to_le_bytes())])).unwrap();
        let s = crate::code::scan(&root);
        let g = game(words);
        let f = plan(&s, &root, &[], None, Some(&g), &Picks::default());
        assert!(view(&s, &f.fixes[0], 0x7100001000, Some(&g)).added.len() <= 12);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_text_patches() {
        let t = b"@nsobid-abab\n@enabled\n00001100 1F0D 00F1 // x\n00002000 0102\n";
        assert_eq!(pchtxt_bytes(t, false).unwrap(), [(0x1100, vec![0x1f, 0x0d, 0, 0xf1]), (0x2000, vec![1, 2])]);
        assert_eq!(pchtxt_bytes(t, true).unwrap()[0], (0x1100, vec![0, 0xf1]));
    }

    #[test]
    fn cuts_runs_and_text_patches() {
        // a run of 0x20 equal bytes over the spot, IPS32
        let mut b = b"IPS32".to_vec();
        b.extend([0, 0, 0x10, 0xf0, 0, 0, 0, 0x20, 7]);
        b.extend(b"EEOF");
        let c = cut_ips(&b, &[0x1100]).unwrap();
        assert_eq!(records(&c).unwrap().0, [(0x10f0, vec![7; 16]), (0x1104, vec![7; 12])]);

        let t = format!("@nsobid-{ID}\n@flag offset_shift 0x100\n@enabled\n// keep\n00000200 01020304\n00001000 05060708\n00001000 0A0B0C0D // again\n00003000 01\n@stop\n");
        let c = cut_pchtxt(&t, true, &[0x1100]).unwrap();
        assert_eq!(crate::code::parse_pchtxt(&c, true).1, [(0x300, 4), (0x3100, 1)]);
        assert!(c.contains("// keep") && c.contains("@stop"));
        let c = cut_pchtxt(&t.replace("05060708", "0506070809AA").replace("00001000", "00000FFE"), true, &[0x1100]).unwrap();
        assert_eq!(pchtxt_bytes(c.as_bytes(), true).unwrap()[1..3], [(0x10fe, vec![5, 6]), (0x10fe, vec![0x0a, 0x0b])]);
        let c = cut_pchtxt(&t.replace("05060708", "0506070809AA"), true, &[0x1100]).unwrap();
        assert_eq!(pchtxt_bytes(c.as_bytes(), true).unwrap()[1], (0x1104, vec![9, 0xaa]));
    }

    /// Mods with these patches (file offsets), and a made-up game of 0x3000 bytes of code, all `nop` but for `words`.
    fn patches(name: &str, list: &[(&str, &[(u32, &[u8])])]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("fateloom_clash_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (m, recs) in list {
            fs::create_dir_all(root.join(m).join("exefs")).unwrap();
            fs::write(root.join(m).join(format!("exefs/{ID}.ips")), ips(recs)).unwrap();
        }
        root
    }
    fn nops(n: usize) -> Original {
        let mut c = Code::new(crate::code::norm_build(ID).unwrap(), vec![0xd503_201f; n]);
        c.parts = vec![(0, 4 * n as u64), (0x4000, 0x100), (0x5000, 0x100)];
        Original::new(c)
    }
    fn code(w: &[u32]) -> Vec<u8> {
        w.iter().flat_map(|w| w.to_le_bytes()).collect()
    }
    /// What Set up makes of the mods folder: every patch in order, ours included.
    fn applied(root: &Path, list: &[&str]) -> Bytes {
        let recs: Vec<Records> = list.iter().flat_map(|m| {
            let mut v = Vec::new();
            crate::code::files_below(&root.join(m).join("exefs"), &mut v);
            v.into_iter().map(|f| records(&fs::read(f).unwrap()).unwrap().0)
        }).collect();
        flat(recs.iter().flatten())
    }
    fn at(b: &Bytes, a: u64) -> u32 {
        u32::from_le_bytes([0, 1, 2, 3].map(|k| b[&(a + k)]))
    }

    #[test]
    fn complete_data_values_come_from_one_mod_and_the_game() {
        let a = MAIN_BASE + 0x4000;
        let mut g = nops(3072);
        g.code.data_parts = vec![vec![0; 256], vec![0; 256]];
        g.code.data_parts[0][..4].copy_from_slice(&1f32.to_le_bytes());
        for (i, (off, first, other, second)) in [
            (0, &1.5f32.to_le_bytes()[..3], 0, &2f32.to_le_bytes()[..]),
            (0, &[7][..], 1, &[6][..]),
            (0, &[5, 7, 3, 1][..], 4, &[9, 2, 1, 3][..]),
            (0, &2.6f64.to_le_bytes()[..5], 4, &3.5f64.to_le_bytes()[4..]),
            (5, &[8, 3, 2, 1][..], 9, &[0x71][..]),
            (0, &[1; 4][..], 8, &123.456f64.to_le_bytes()[..]),
            (12, &[1; 4][..], 0, &123.456f64.to_le_bytes()[..]),
        ].into_iter().enumerate() {
            let root = patches(&format!("values{i}"), &[("A", &[(0x4100 + off, first)]), ("B", &[(0x4100 + other, second)])]);
            let scan = crate::code::scan(&root);
            let mut picks = Picks::default();
            let p = plan(&scan, &root, &[], Some(ID), Some(&g), &picks);
            assert_eq!(p.clashes.len(), 1);
            if i == 1 || i == 2 { assert!(p.refusal.is_some()); }
            for (m, at, b) in [("A", off, first), ("B", other, second)] {
                picks.clashes.insert(a, (a + 8, m.to_string()));
                let p = plan(&scan, &root, &[], Some(ID), Some(&g), &picks);
                let out = p.checked_image().unwrap_or_else(|| panic!("{i} {:?}", p.refusal));
                let mut expected = g.code.data_parts[0][..16].to_vec();
                expected[at as usize..at as usize + b.len()].copy_from_slice(b);
                for (k, v) in expected.into_iter().enumerate() {
                    let addr = a + k as u64;
                    assert_eq!(out.get(&addr).copied().unwrap_or_else(|| g.data_byte(addr)), v);
                }
            }
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_pick_does_not_consume_the_rest_of_a_table_write() {
        let g = nops(3072);
        let root = patches("table-edge", &[("A", &[(0x4100, &[1; 4])]), ("B", &[(0x4108, &[2; 24])])]);
        let s = crate::code::scan(&root);
        let a = MAIN_BASE + 0x4000;
        let mut picks = Picks::default();
        picks.clashes.insert(a, (a + 8, "A".into()));
        let p = plan(&s, &root, &[], Some(ID), Some(&g), &picks);
        assert_eq!(p.clashes[0].end, a + 16);
        let image = p.checked_image().unwrap();
        assert!((a + 8..a + 16).all(|x| image[&x] == 0));
        assert!((a + 16..a + 32).all(|x| image[&x] == 2));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn neighbouring_relocated_pointers_are_separate_values() {
        let mut g = nops(3072);
        g.code.data_parts = vec![vec![0; 256], vec![0; 256]];
        // MOD0, dynamic table, then a RELR base and a bitmap marking its neighbour.
        g.code.words[1] = 0x4000;
        let ro = &mut g.code.data_parts[0];
        ro[..4].copy_from_slice(b"MOD0");
        ro[4..8].copy_from_slice(&16i32.to_le_bytes());
        for (i, w) in [35u64, 16, 36, 0x4040, 0, 0, 0x5000, 3].into_iter().enumerate() {
            ro[16 + i * 8..24 + i * 8].copy_from_slice(&w.to_le_bytes());
        }
        g.code.image_end = 0x5100;
        let root = patches("slots", &[("A", &[(0x5100, &32u64.to_le_bytes())]), ("B", &[(0x5108, &64u64.to_le_bytes())])]);
        let s = crate::code::scan(&root);
        let p = plan(&s, &root, &[], Some(ID), Some(&g), &Picks::default());
        assert!(p.clashes.is_empty());
        let image = p.checked_image().unwrap();
        assert_eq!(at(image, MAIN_BASE + 0x5000), 32);
        assert_eq!(at(image, MAIN_BASE + 0x5008), 64);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn picks_between_two_patches() {
        let (one, two) = (0x5280_0020u32, 0x5280_0040u32);
        // A changes 0x1000..0x100c, B the middle one, and each something of its own
        let root = patches("pick", &[("A", &[(0x1100, &code(&[one; 3])), (0x1200, &code(&[one]))]), ("B", &[(0x1104, &code(&[two])), (0x1300, &code(&[two]))])]);
        let s = crate::code::scan(&root);
        let game = nops(0xc00);
        let look = |who: &str| {
            let picks = Picks { clashes: [(0x7100001000, (0x7100001004, who.to_string()))].into(), ..Picks::default() };
            plan(&s, &root, &[], None, Some(&game), &picks)
        };
        let p = look("");
        assert_eq!((p.fixes.len(), p.clashes.len()), (0, 1));
        let c = &p.clashes[0];
        assert_eq!((c.at, c.end, c.mods.join(","), c.mixed, c.winner.clone()), (0x7100001000, 0x710000100c, "A,B".into(), true, None));
        assert_eq!(state(&s, &root, &p), Ok(State::None));
        assert!(p.compared(&s.patches[0].build, "A", "B"));
        for (who, want) in [("A", [one; 3]), ("B", [0xd503_201f, two, 0xd503_201f])] {
            let p = look(who);
            assert_eq!(write(&s, &root, &p), Ok(State::Current));
            assert_eq!(state(&s, &root, &p), Ok(State::Current));
            assert_eq!(saved_picks(&root).clashes[&0x7100001000], (0x710000100c, who.to_string()));
            let b = applied(&root, &["A", "B", LAST]);
            assert_eq!([0, 4, 8].map(|k| at(&b, 0x7100001000 + k)), want);
            assert_eq!((at(&b, 0x7100001100), at(&b, 0x7100001200)), (one, two));
        }
        assert_eq!(crate::code::scan(&root).mods.len(), 2);
        // taken back: our folder goes
        assert_eq!(write(&s, &root, &look("")), Ok(State::None));
        assert!(!root.join(LAST).exists());
        // the code is not known, and a mod that sorts after our folder
        assert!(plan(&s, &root, &[], None, None, &Picks::default()).unseen.is_some());
        fs::rename(root.join("B"), root.join("zzz")).unwrap();
        let s = crate::code::scan(&root);
        let picks = Picks { clashes: [(0x7100001000, (0x7100001004, "A".to_string()))].into(), ..Picks::default() };
        let p = plan(&s, &root, &[], None, Some(&game), &picks);
        assert_eq!((p.clashes[0].winner.clone(), p.clashes[0].no.len()), (None, 2));
        assert!(write(&s, &root, &p).unwrap_err().contains("loads after Fateloom's copies"));
    }

    #[test]
    fn unmatched_saved_choice_does_not_fall_back_to_load_order() {
        let root = patches("renamed-choice", &[("A", &[(0x1100, &code(&[0x52800020]))]), ("B", &[(0x1100, &code(&[0x52800040]))])]);
        let game = nops(0xc00);
        let picks = Picks { clashes: [(0x7100001000, (0x7100001004, "A".to_string()))].into(), ..Picks::default() };
        let s = crate::code::scan(&root);
        let p = plan(&s,&root,&[],None,Some(&game),&picks);
        write(&s,&root,&p).unwrap();
        fs::rename(root.join("A"),root.join("C")).unwrap();
        let s = crate::code::scan(&root);
        let p = plan(&s,&root,&[],None,Some(&game),&saved_picks(&root));
        assert!(unused_picks(&root,&p).join(" ").contains("choice of A"));
        assert!(write(&s,&root,&p).unwrap_err().contains("choice of A"));
        assert_eq!(saved_picks(&root),picks);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn no_clash_where_mods_agree_or_only_repeat_the_game() {
        let (nop, one) = (0xd503_201fu32, 0x5280_0020u32);
        let game = nops(0xc00);
        let look = |name: &str, a: &[u32], b: &[u32]| {
            let root = patches(name, &[("A", &[(0x1100, &code(a))]), ("B", &[(0x1100, &code(b))])]);
            plan(&crate::code::scan(&root), &root, &[], None, Some(&game), &Picks::default()).clashes
        };
        assert!(look("same", &[one, one], &[one, one]).is_empty());
        // both write the game's own code between their changes: that joins nothing
        assert!(look("apart", &[one, nop, nop], &[one, nop, nop]).is_empty());
        // but writing it over another mod's change does undo that
        let c = look("undo", &[one, nop, nop], &[nop, nop, nop]);
        assert_eq!((c.len(), c[0].end - c[0].at), (1, 4));
        // Data may be an eight-byte field. An older four-byte pick still applies.
        let root = patches("data", &[("A", &[(0x4100, &[1; 16])]), ("B", &[(0x4104, &[2; 4])])]);
        let s = crate::code::scan(&root);
        let picks = Picks { clashes: [(0x7100004004, (0x7100004008, "A".to_string()))].into(), ..Picks::default() };
        let p = plan(&s, &root, &[], None, Some(&game), &picks);
        assert_eq!((p.clashes.len(), p.clashes[0].code, p.clashes[0].end - p.clashes[0].at), (1, false, 16));
        write(&s, &root, &p).unwrap();
        assert!(applied(&root, &["A", "B", LAST]).values().all(|b| *b == 1));
    }

    #[test]
    fn moves_added_code_out_of_the_way() {
        let base = 0x7100000000u64;
        // 0x2f00 bytes of code: 0x100 free behind it. Both call their own code there from a place of their own; B's calls the game,
        // reads a number beside it and comes back
        let game = nops(0xbc0);
        let bl = |from: u64, to: u64| arm::b(from, to).unwrap() | 0x8000_0000;
        let cave = [bl(base + 0x2f00, base + 0x500), arm::aim(0x1800_0000, base + 0x2f04, base + 0x2f0c).unwrap(), 0xd65f_03c0, 0x3f80_0000];
        let a = [(0x1100, code(&[bl(base + 0x1000, base + 0x2f00)])), (0x3000, code(&[0xd65f_03c0; 5]))];
        let b = [(0x1200, code(&[bl(base + 0x1100, base + 0x2f00)])), (0x3000, code(&cave))];
        fn refs(v: &[(u32, Vec<u8>)]) -> Vec<(u32, &[u8])> {
            v.iter().map(|(o, d)| (*o, d.as_slice())).collect()
        }
        let root = patches("move", &[("A", &refs(&a)), ("B", &refs(&b))]);
        let s = crate::code::scan(&root);
        let look = |g: &Original| plan(&s, &root, &[], None, Some(g), &Picks::default());
        let p = look(&game);
        let f = &p.fixes[0];
        let m = f.moved.as_ref().unwrap();
        assert_eq!((f.mod_name.as_str(), f.blocked.clone(), m.with.as_str(), m.from, m.to), ("B", None, "A", base + 0x2f00, base + 0x2f20));
        assert!(p.clashes.is_empty());
        write(&s, &root, &p).unwrap();
        assert_eq!(state(&s, &root, &look(&game)), Ok(State::Current));
        let got = applied(&root, &[&format!("{FOLDER}/B")]);
        assert_eq!(arm::target(at(&got, base + 0x1100), base + 0x1100), Some(m.to));
        assert_eq!(arm::target(at(&got, m.to), m.to), Some(base + 0x500));
        // The literal can occupy an independent aligned slot after a return.
        let literal = arm::reach(at(&got, m.to + 4), m.to + 4).unwrap();
        assert_eq!(literal % 16, 12);
        assert!((base + 0x2f14..base + 0x3000).contains(&literal));
        assert_eq!((at(&got, literal), got.contains_key(&(base + 0x2f00))), (0x3f80_0000, false));
        // no room, and a way into the added code that is not followed
        let p = look(&nops(0xbf8));
        assert!(p.fixes.is_empty() || p.fixes[0].blocked.is_some());
        let mut lost = b.to_vec();
        lost.push((0x4100, 0x2f00u64.to_le_bytes().to_vec()));
        // A's can move instead, and B's copy keeps the place from A's own files
        let root = patches("lost", &[("A", &refs(&a)), ("B", &refs(&lost))]);
        let s = crate::code::scan(&root);
        let p = plan(&s, &root, &[], None, Some(&game), &Picks::default());
        let to: Vec<_> = p.fixes.iter().map(|f| (f.mod_name.as_str(), f.blocked.clone(), f.moved.as_ref().unwrap().to - base)).collect();
        // The remaining four returns stay put. A's entry must clear them.
        assert_eq!(to, [("A", None, 0x2f20), ("B", None, 0x2f00)]);
        let mut a = a.to_vec();
        a.push(lost[2].clone());
        let root = patches("lost2", &[("A", &refs(&a)), ("B", &refs(&lost))]);
        let s = crate::code::scan(&root);
        let p = plan(&s, &root, &[], None, Some(&game), &Picks::default());
        assert!(p.fixes[0].blocked.as_ref().unwrap().contains("can't follow"));
    }

    #[test]
    fn callers_can_enter_the_first_word_but_not_the_middle_of_another_edit() {
        let g=nops(0xc00);
        let call=code(&[arm::b(MAIN_BASE+0x1000,MAIN_BASE+0x1100).unwrap()|0x80000000]);
        for n in 1..=2 {
            let change=code(&vec![0x91000400;n]);
            let root=patches("caller",&[("A",&[(0x1100,&call)]),("B",&[(0x1204-n as u32*4,&change)])]);
            let p=plan(&crate::code::scan(&root),&root,&[],None,Some(&g),&Picks::default());
            assert_eq!(p.refusal.is_none(),n==1,"{:?}",p.refusal);
        }
    }

    #[test]
    fn interior_padding_is_not_a_pick_and_both_callers_survive() {
        let base = MAIN_BASE;
        let mut g = nops(0xc00);
        let shared = base + 0x204;
        for a in [0x204, 0x404, 0x604, 0x804, 0xa04] {
            g.code.words[a / 4 - 1] = 0xd65f03c0;
            g.code.words[a / 4..a / 4 + 3].fill(0);
        }
        let map = g.padding.get_or_init(Default::default);
        assert!(map.free.is_empty());
        let map = g.padding.get_mut().unwrap();
        map.free = [0x204, 0x404, 0x604, 0x804, 0xa04].map(|x| (base + x, base + x + 12)).into();
        // This made-up dump has no unwind section. Supply the fixture
        // separately to the checker as well as the planner.
        let fixture = audit::Ground { free: (1..=5).flat_map(|i| (1..=3).map(move |j| base + 512*i + 4*j)).collect(), ..Default::default() };
        assert!(g.ground.set(fixture).is_ok());
        let call = |a| code(&[arm::b(base + a, shared).unwrap()]);
        let one = code(&[0x91000400, 0xd65f03c0]);
        let two = code(&[0x91000800, 0x91000800, 0xd65f03c0]);
        let root = patches(
            "interior",
            &[
                ("A", &[(0x1100, &call(0x1000)), (0x304, &one)]),
                ("B", &[(0x1200, &call(0x1100)), (0x304, &two)]),
                ("C", &[(0x1300, &call(0x1200)), (0x304, &code(&[0x91000c00, 0xd65f03c0]))]),
            ],
        );
        let s = crate::code::scan(&root);
        let here = || plan(&s, &root, &[(base + 0x404, "inline".into(), String::new())], None, Some(&g), &Picks::default());
        let p = here();
        assert_eq!(p.refusal, None);
        assert_eq!(p, here());
        assert!(p.clashes.is_empty());
        assert_eq!(p.fixes.len(), 2);
        write(&s, &root, &p).unwrap();
        let mut got = applied(&root, &[&format!("{FOLDER}/B"), &format!("{FOLDER}/C"), "A", "B", "C", LAST]);
        p.verify_result(&got).unwrap();
        for (a, expected) in [(0x1000, one), (0x1100, two), (0x1200, code(&[0x91000c00, 0xd65f03c0]))] {
            let to = arm::target(at(&got, base + a), base + a).unwrap();
            assert_ne!(to, base + 0x404);
            for (k, b) in expected.iter().enumerate() {
                assert_eq!(got[&(to + k as u64)], *b);
            }
        }
        *got.get_mut(&(base + 0x1100)).unwrap() ^= 1;
        assert!(p.verify_result(&got).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pick_withdraws_private_helper_and_refuses_another_jump_to_the_lost_word() {
        let mut g = nops(0xc00);
        g.code.words[0x800 / 4..0x800 / 4 + 2].fill(0);
        let b = |x, y| code(&[arm::b(MAIN_BASE + x, MAIN_BASE + y).unwrap()]);
        let helper = code(&[0x91000400, 0xd65f03c0]);
        let alt = code(&[0x52800020]);
        let call = b(0x1000, 0x800);
        let root = patches("private", &[("A", &[(0x1100, &call), (0x900, &helper)]), ("B", &[(0x1100, &alt)])]);
        let picks = Picks { clashes: BTreeMap::from([(MAIN_BASE + 0x1000, (MAIN_BASE + 0x1004, "B".into()))]), ..Default::default() };
        let look = || plan(&crate::code::scan(&root), &root, &[], None, Some(&g), &picks);
        let p = look();
        assert_eq!(p.refusal, None);
        assert!(p.fixes.iter().any(|f| f.mod_name == "A" && f.moved.as_ref().is_some_and(|m| m.dropped)));
        assert!(!p.checked.range(MAIN_BASE + 0x800..MAIN_BASE + 0x808).any(|(_, v)| *v != 0));
        fs::write(root.join(format!("A/exefs/{ID}.ips")), ips(&[(0x1100, &call), (0x900, &helper), (0x2100, &b(0x2000, 0x1000))])).unwrap();
        let p = look();
        let message = p.refusal.unwrap();
        assert!(message.contains("still needs") && message.contains("replaced by B") && message.contains("Choose A"), "{message}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refuse_when_another_mod_changes_a_jump_destination() {
        let game = nops(0xc00);
        let go = code(&[arm::b(MAIN_BASE + 0x100, MAIN_BASE + 0x800).unwrap()]);
        let root = patches("destination", &[("A", &[(0x200, &go)]), ("B", &[(0x8fc, &code(&[0x91000400, 0xd65f03c0]))])]);
        let s = crate::code::scan(&root);
        let p = plan(&s, &root, &[], None, Some(&game), &Picks::default());
        assert!(p.refusal.as_ref().is_some_and(|e| e.contains("destination") && e.contains("A and B")), "{:?}", p.refusal);
        assert!(write(&s, &root, &p).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_hook_pick_removes_only_the_private_helper() {
        let mut g = nops(0xc00);
        g.code.words[0x800 / 4..0x800 / 4 + 2].fill(0);
        let jump = code(&[arm::b(MAIN_BASE + 0x1000, MAIN_BASE + 0x800).unwrap()]);
        let helper = code(&[0x91000400, 0xd65f03c0]);
        let root = patches("hook_helper", &[("A", &[(0x1100, &jump), (0x900, &helper)])]);
        fs::create_dir_all(root.join("B/exefs")).unwrap();
        fs::write(root.join("B/exefs/b.sites"), format!("@nsobid {ID}\ninline 0x7100001000\n")).unwrap();
        let s = crate::code::scan(&root);
        let p = plan(&s, &root, &[], None, Some(&g), &Picks::default());
        assert_eq!(p.refusal, None);
        assert_eq!(p.fixes.len(), 1);
        assert!(p.checked.values().all(|b| *b == 0));
        write(&s, &root, &p).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// Choreless 131072 beside a mod that hooks its patched instruction: after the
    /// added routine's last instruction stands a jump back into it that nothing runs.
    #[test]
    fn a_leftover_jump_in_the_helper_does_not_stop_a_hook_pick() {
        let mut g = nops(0xc00);
        g.code.words[0x800 / 4..0x840 / 4].fill(0);
        let b = |x, y| arm::b(MAIN_BASE + x, MAIN_BASE + y).unwrap();
        let call = code(&[b(0x1000, 0x800) | 0x8000_0000]);
        // 0x80c is the leftover. It keeps 0x820 in place, and nothing else of the routine.
        let helper = code(&[0x9100_0400, b(0x804, 0x820), 0xd65f_03c0, b(0x80c, 0x820)]);
        let tail = code(&[0x9100_0800, 0xd65f_03c0]);
        let other = code(&[0x5280_0020]);
        let root = patches("hook_leftover", &[("A", &[(0x1100, &call), (0x1300, &other), (0x900, &helper), (0x920, &tail)])]);
        fs::create_dir_all(root.join("B/exefs")).unwrap();
        fs::write(root.join("B/exefs/b.sites"), format!("@nsobid {ID}\ninline 0x7100001000\n")).unwrap();
        let s = crate::code::scan(&root);
        let p = plan(&s, &root, &[], None, Some(&g), &Picks::default());
        assert_eq!(p.refusal, None);
        assert!(p.omitted.is_empty());
        let word = |a: u64| p.checked.contains_key(&(MAIN_BASE + a)).then(|| at(&p.checked, MAIN_BASE + a));
        // the hooked instruction is the game's again, and A's other change stays
        assert!(word(0x1000).is_none_or(|w| w == 0xd503_201f));
        assert_eq!(word(0x1200), Some(0x5280_0020));
        // the leftover still leads to a whole routine
        assert_eq!((word(0x80c), word(0x820), word(0x824)), (Some(b(0x80c, 0x820)), Some(0x9100_0800), Some(0xd65f_03c0)));
        write(&s, &root, &p).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// Both mods add a routine at the same place, so the second one's moves. Its call on
    /// the hook goes around it, and must come to the moved routine like its other call.
    #[test]
    fn the_way_around_a_hook_follows_added_code_that_moves() {
        let bl = |x, y| (x, arm::b(MAIN_BASE + x, MAIN_BASE + y).unwrap() | 0x8000_0000);
        for (one, two) in [("A", "B"), ("B", "A")] {
            let p = beside_a_hook(&format!("around_{one}"), &[
                (one, &[bl(0x1000, 0x804), (0x804, 0x9100_0400), (0x808, 0xd65f_03c0)]),
                (two, &[bl(0x2000, 0x804), bl(0x2040, 0x804), (0x804, 0x9100_0800), (0x808, 0xd65f_03c0)]),
            ], Some((two, Winner::Patch)), None);
            assert_eq!(p.refusal, None);
            assert!(p.omitted.is_empty());
            let to = |a: u64| arm::target(at(&p.checked, a), a).unwrap();
            let around = to(MAIN_BASE + 0x1ffc);
            assert_eq!(at(&p.checked, around), 0xcb16_0348);
            // what each call runs first
            assert_eq!(at(&p.checked, to(MAIN_BASE + 0x1000)), 0x9100_0400);
            assert_eq!(at(&p.checked, to(MAIN_BASE + 0x2040)), 0x9100_0800);
            assert_eq!(at(&p.checked, to(around + 4)), 0x9100_0800);
        }
    }

    /// A mod "C" hooks 0x2000, and 0x2200 where a mod patches it (the patch wins there). Zeros between two functions stand at 0x804 and 0x844.
    fn beside_a_hook(name: &str, list: &[(&str, &[(u64, u32)])], spot: Option<(&str, Winner)>, clash: Option<(u64, &str)>) -> Plan {
        let mut g = nops(0xc00);
        g.code.words.truncate(0x2f00 / 4);
        g.code.words[1] = 0x4000;
        g.code.parts = vec![(0, 0x2f00), (0x4000, 0x200), (0x5000, 0x100)];
        for e in [0x804usize, 0x844] {
            g.code.words[e / 4 - 1] = 0xd65f_03c0;
            g.code.words[e / 4..e / 4 + 3].fill(0);
        }
        g.code.words[0x1ffc / 4] = 0xcb16_0348;
        g.code.words[0x21fc / 4] = 0xcb16_0349;
        let mut ro = vec![0u8; 0x200];
        ro[..4].copy_from_slice(b"MOD0");
        let mut put = |at: usize, v: i32| ro[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(16, 32);
        put(32, 0x3b031b01);
        put(40, 3);
        for (i, (lo, hi)) in [(0x10i32, 0x804i32), (0x810, 0x844), (0x850, 0x2f00)].into_iter().enumerate() {
            let f = 0x80 + 16 * i;
            put(44 + 8 * i, lo - 0x4020);
            put(48 + 8 * i, f as i32 - 32);
            put(f, 12);
            put(f + 8, lo - 0x4000 - f as i32 - 8);
            put(f + 12, hi - lo);
        }
        g.code.data_parts = vec![ro, vec![0; 0x100]];
        let bytes: Vec<Vec<(u32, [u8; 4])>> = list.iter().map(|(_, v)| v.iter().map(|(a, w)| (*a as u32 + 0x100, w.to_le_bytes())).collect()).collect();
        let recs: Vec<Vec<(u32, &[u8])>> = bytes.iter().map(|v| v.iter().map(|(o, b)| (*o, &b[..])).collect()).collect();
        let root = patches(name, &list.iter().zip(&recs).map(|((m, _), v)| (*m, &v[..])).collect::<Vec<_>>());
        let more: Vec<&str> = list.iter().filter(|(_, v)| v.iter().any(|(a, _)| *a == 0x2200)).map(|(m, _)| *m).collect();
        fs::create_dir_all(root.join("C/exefs")).unwrap();
        fs::write(root.join("C/exefs/c.sites"), format!("@nsobid {ID}\ninline 0x7100002000\n{}", if more.is_empty() { "" } else { "inline 0x7100002200\n" })).unwrap();
        let s = crate::code::scan(&root);
        let picks = Picks {
            spots: spot.iter().map(|(m, w)| ((m.to_string(), MAIN_BASE + 0x2000), *w)).chain(more.iter().map(|m| ((m.to_string(), MAIN_BASE + 0x2200), Winner::Patch))).collect(),
            clashes: clash.iter().map(|(a, m)| (MAIN_BASE + a, (MAIN_BASE + a + 4, m.to_string()))).collect(),
            ..Picks::default()
        };
        let p = plan(&s, &root, &[], None, Some(&g), &picks);
        if p.refusal.is_none() {
            write(&s, &root, &p).unwrap();
        }
        fs::remove_dir_all(root).unwrap();
        p
    }

    /// Choreless beside ArenaTrainingShare: one raises a limit with a routine of its own,
    /// the other with a hook on the same comparison. Either can win.
    #[test]
    fn a_patch_that_calls_its_own_routine_can_win_over_a_hook() {
        let bl = |x, y| (x, arm::b(MAIN_BASE + x, MAIN_BASE + y).unwrap() | 0x8000_0000);
        let b = |x, y| (x, arm::b(MAIN_BASE + x, MAIN_BASE + y).unwrap());
        // in two pieces, with a jump nothing runs behind the first
        let a = [bl(0x2000, 0x804), (0x804, 0x9100_0400), b(0x808, 0x844), b(0x80c, 0x844), (0x844, 0xf100_0d1f), (0x848, 0xd65f_03c0), (0x1200, 0x5280_0020)];
        let p = beside_a_hook("own_routine_hook", &[("A", &a)], Some(("A", Winner::Hook)), None);
        assert_eq!(p.refusal, None);
        assert!(p.fixes[0].spots[&(MAIN_BASE + 0x2000)].winner == Some(Winner::Hook) && !p.checked.contains_key(&(MAIN_BASE + 0x2000)));
        let to = |p: &Plan, a: u64| arm::target(at(&p.checked, a), a).unwrap();
        for (name, other) in [("own_routine", None), ("own_routine_moved", Some([bl(0x1000, 0x804), (0x804, 0x9100_0800), (0x808, 0xd65f_03c0)]))] {
            // the second time another mod has the same free space
            let mut list: Vec<(&str, &[(u64, u32)])> = vec![("A", &a)];
            if let Some(v) = &other {
                list.insert(0, ("0", v));
            }
            let p = beside_a_hook(name, &list, Some(("A", Winner::Patch)), None);
            if other.is_some() {
                // one of the two gives up its place, or neither is written
                assert!(p.refusal.is_some() || at(&p.checked, to(&p, MAIN_BASE + 0x1000)) == 0x9100_0800);
            } else {
                assert_eq!(p.refusal, None);
            }
            if p.refusal.is_some() {
                continue;
            }
            assert!(!p.checked.contains_key(&(MAIN_BASE + 0x2000)));
            let way = to(&p, MAIN_BASE + 0x1ffc);
            assert_eq!(at(&p.checked, way), 0xcb16_0348);
            let routine = to(&p, way + 4);
            assert_eq!(at(&p.checked, routine), 0x9100_0400);
            assert_eq!(at(&p.checked, to(&p, routine + 4)), 0xf100_0d1f);
            assert_eq!(to(&p, way + 8), MAIN_BASE + 0x2004);
            assert_eq!(at(&p.checked, MAIN_BASE + 0x1200), 0x5280_0020);
        }
    }

    /// A hook list can name a place that holds only code a mod adds.
    #[test]
    fn a_hook_in_free_space_has_no_way_around() {
        let g = nops(0xc00);
        let end = g.text_end();
        let at = (end - MAIN_BASE) as u32 + 0x100;
        let (mov, ret) = (0x5280_0020u32.to_le_bytes(), 0xd65f_03c0u32.to_le_bytes());
        let root = patches("free_hook", &[("A", &[(at - 4, &mov[..]), (at, &mov[..]), (at + 4, &mov[..]), (at + 8, &ret[..])])]);
        fs::create_dir_all(root.join("C/exefs")).unwrap();
        fs::write(root.join("C/exefs/c.sites"), format!("@nsobid {ID}\ninline 0x{end:x}\n")).unwrap();
        let s = crate::code::scan(&root);
        for w in [Winner::Hook, Winner::Patch] {
            let picks = Picks { spots: [(("A".to_string(), end), w)].into(), ..Picks::default() };
            let p = plan(&s, &root, &[], None, Some(&g), &picks);
            assert!(!p.fixes[0].spots[&end].can(Winner::Patch));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_way_around_a_hook_keeps_what_it_runs() {
        let bl = |x, y| (x, arm::b(MAIN_BASE + x, MAIN_BASE + y).unwrap() | 0x8000_0000);
        let routine = [(0x804, 0x9100_0400), (0x808, 0xd65f_03c0)];
        // A's other call loses to B, which brings the same routine
        let a = [&routine[..], &[bl(0x1100, 0x804), bl(0x2000, 0x804)]].concat();
        let b = [&routine[..], &[(0x1100, 0x5280_0020), bl(0x1140, 0x804)]].concat();
        let p = beside_a_hook("around_same", &[("A", &a), ("B", &b)], Some(("A", Winner::Patch)), Some((0x1100, "B")));
        assert_eq!(p.refusal, None);
        let to = |a: u64| arm::target(at(&p.checked, a), a).unwrap();
        assert_eq!(at(&p.checked, to(to(MAIN_BASE + 0x1ffc) + 4)), 0x9100_0400);
        // the address of B's routine is worked out by the two instructions that go around the hook: A's moves instead
        let pair = [(0x1ffc, arm::moved(0x9000_0002, MAIN_BASE + 0x804, MAIN_BASE + 0x1ffc).unwrap()[0]), (0x2000, 0x9120_1042)];
        let b = [&routine[..], &pair[..], &[bl(0x1100, 0x804)]].concat();
        let a = [(0x804, 0x9100_0800), (0x808, 0xd65f_03c0), bl(0x1000, 0x804)];
        let p = beside_a_hook("around_pair", &[("A", &a), ("B", &b)], Some(("B", Winner::Patch)), None);
        assert_eq!(p.refusal, None);
        assert_eq!(at(&p.checked, MAIN_BASE + 0x804), 0x9100_0400);
        let a = arm::target(at(&p.checked, MAIN_BASE + 0x1000), MAIN_BASE + 0x1000).unwrap();
        assert_eq!(at(&p.checked, a), 0x9100_0800);
    }

    #[test]
    fn the_way_around_a_hook_does_not_enter_another_mods_change() {
        let jump = (0x2000, arm::b(MAIN_BASE + 0x2000, MAIN_BASE + 0x1804).unwrap());
        // the second instruction of B's change
        let p = beside_a_hook("around_into", &[("A", &[jump]), ("B", &[(0x1800, 0x5280_0020), (0x1804, 0x5280_0021)])], Some(("A", Winner::Patch)), None);
        assert!(p.refusal.is_some());
        // a place A changes itself, and loses to B
        let p = beside_a_hook("around_lost", &[("A", &[jump, (0x1804, 0x5280_0041)]), ("B", &[(0x1804, 0x5280_0021)])], Some(("A", Winner::Patch)), Some((0x1804, "B")));
        assert!(p.refusal.is_some());
        // the same pair before and at the hook still names a value whose load B takes
        let value = MAIN_BASE + 0x804;
        let load = 0x1800_0003 | ((value.wrapping_sub(MAIN_BASE + 0x1100) >> 2) as u32 & 0x7_ffff) << 5;
        let a = [(0x1ffc, arm::moved(0x9000_0002, value, MAIN_BASE + 0x1ffc).unwrap()[0]), (0x2000, 0x9120_1042), (0x804, 0x3f80_0000), (0x1100, load)];
        let p = beside_a_hook("around_value", &[("A", &a), ("B", &[(0x1100, 0x5280_0020)])], Some(("A", Winner::Patch)), Some((0x1100, "B")));
        assert!(p.refusal.is_some() || at(&p.checked, value) == 0x3f80_0000, "{:?}", p.refusal);
        // the start of another way around is one too: it runs the game's instruction and then the patched one
        let back = (0x2000, arm::b(MAIN_BASE + 0x2000, MAIN_BASE + 0x21fc).unwrap());
        for (name, list) in [
            ("around_own", vec![("A", vec![back, (0x2200, 0x5280_0020)])]),
            ("around_other", vec![("A", vec![back]), ("B", vec![(0x2200, 0x5280_0020)])]),
        ] {
            let list: Vec<(&str, &[(u64, u32)])> = list.iter().map(|(m, v)| (*m, &v[..])).collect();
            let p = beside_a_hook(name, &list, Some(("A", Winner::Patch)), None);
            assert_eq!(p.refusal, None, "{name}");
            let to = arm::target(at(&p.checked, MAIN_BASE + 0x21fc), MAIN_BASE + 0x21fc).unwrap();
            assert_eq!((at(&p.checked, to), at(&p.checked, to + 4)), (0xcb16_0349, 0x5280_0020), "{name}");
        }
        // the first instruction of a change is a fine place to go to
        let p = beside_a_hook("around_start", &[("A", &[jump]), ("B", &[(0x1804, 0x5280_0021)])], Some(("A", Winner::Patch)), None);
        assert_eq!(p.refusal, None);
    }

    #[test]
    fn a_value_stays_while_its_address_is_still_worked_out() {
        let at_value = MAIN_BASE + 0x804;
        let load = 0x1800_0003 | ((at_value.wrapping_sub(MAIN_BASE + 0x2000) >> 2) as u32 & 0x7_ffff) << 5;
        let a = [
            (0x804, 0x3f80_0000),
            (0x1100, arm::moved(0x9000_0002, at_value, MAIN_BASE + 0x1100).unwrap()[0]),
            (0x1104, 0x9120_1042),
            (0x2000, load),
        ];
        assert_eq!(arm::reach(load, MAIN_BASE + 0x2000), Some(at_value));
        let p = beside_a_hook("value", &[("A", &a)], Some(("A", Winner::Hook)), None);
        assert_eq!(p.refusal, None);
        assert_eq!(at(&p.checked, at_value), 0x3f80_0000);
        // nobody else reads it: it goes with the load
        let p = beside_a_hook("value_alone", &[("A", &[a[0], a[3], (0x1200, 0x5280_0020)])], Some(("A", Winner::Hook)), None);
        assert_eq!(p.refusal, None);
        assert!(p.checked.range(at_value..at_value + 4).all(|(_, b)| *b == 0));
    }

    #[test]
    fn shared_added_code_is_written_once() {
        let base = 0x7100000000u64;
        // 16 bytes free behind the code
        let (game, free) = (nops(0xbfc), base + 0x2ff0);
        let bl = |from: u64, to: u64| arm::b(from, to).unwrap() | 0x8000_0000;
        let call = |off: u32, to: u64| (off, code(&[bl(base + off as u64 - 0x100, to)]));
        // both carry the same helper; B has more behind it
        let help = code(&[0x3f80_0000, 0xd65f_03c0]);
        let more = code(&[bl(free + 8, free), 0xd65f_03c0]);
        let a = [call(0x1100, free), (0x30f0, help.clone())];
        let b = [call(0x1200, free + 8), (0x30f0, [help.clone(), more.clone()].concat())];
        fn refs(v: &[(u32, Vec<u8>)]) -> Vec<(u32, &[u8])> {
            v.iter().map(|(o, d)| (*o, d.as_slice())).collect()
        }
        let look = |name: &str, mods: &[(&str, &[(u32, Vec<u8>)])], game: &Original| {
            let mods: Vec<_> = mods.iter().map(|(n, v)| (*n, refs(v))).collect();
            let root = patches(name, &mods.iter().map(|(n, v)| (*n, v.as_slice())).collect::<Vec<_>>());
            let s = crate::code::scan(&root);
            let p = plan(&s, &root, &[], None, Some(game), &Picks::default());
            (root, s, p)
        };
        let (root, s, p) = look("shared", &[("A", &a), ("B", &b)], &game);
        let f = &p.fixes[0];
        let m = f.moved.as_ref().unwrap();
        assert_eq!((p.fixes.len(), f.mod_name.as_str(), f.blocked.clone(), m.with.as_str(), m.same), (1, "B", None, "A", true));
        assert!(p.clashes.is_empty());
        write(&s, &root, &p).unwrap();
        let got = applied(&root, &[&format!("{FOLDER}/B")]);
        assert!(!got.contains_key(&free) && !got.contains_key(&(free + 7)));
        assert_eq!(at(&got, free + 8).to_le_bytes(), more[..4]);
        assert_eq!(arm::target(at(&got, base + 0x1100), base + 0x1100), Some(free + 8));
        // one byte of it differs: nothing to share
        let mut other = b.to_vec();
        other[1].1[1] ^= 1;
        let (_, _, p) = look("shared2", &[("A", &a), ("B", &other)], &game);
        assert!(p.fixes[0].blocked.is_some());
        // C leaves code to A and B. B can't be used (a mod after our last folder changes its place): C can't either
        // B supplies only the first instruction of C's second piece.
        // It must be terminal, otherwise B and C have different return paths.
        let more = code(&[arm::b(free + 8, free).unwrap(), 0xd65f_03c0]);
        let b = [call(0x1200, free), (0x30f0, [help.clone(), more[..4].to_vec()].concat())];
        let c = [call(0x1300, free + 8), (0x30f0, [help, more].concat())];
        let z = [(0x1200, code(&[0x5280_0020]))];
        let (_, _, p) = look("shared3", &[("A", &a), ("B", &b), ("C", &c)], &game);
        assert!(p.fixes.len() == 2 && p.fixes.iter().all(|f| f.blocked.is_none()), "{:?} {:?}", p.refusal, p.fixes);
        let (_, _, p) = look("shared4", &[("A", &a), ("B", &b), ("C", &c), ("zz_Z", &z)], &game);
        assert_eq!(p.fixes.iter().map(|f| (f.mod_name.as_str(), f.blocked.is_some())).collect::<Vec<_>>(), [("B", true), ("C", true)]);
    }

    #[test]
    fn picks_stay_when_the_code_is_not_at_hand() {
        let (one, two) = (0x5280_0020u32, 0x5280_0040u32);
        let root = patches("stay", &[("A", &[(0x1100, &code(&[one; 2]))]), ("B", &[(0x1104, &code(&[two]))])]);
        let look = |g: Option<&Original>, picks: &Picks| {
            let s = crate::code::scan(&root);
            let p = plan(&s, &root, &[], None, g, picks);
            (s, p)
        };
        let game = nops(0xc00);
        let picks = Picks { clashes: [(0x7100001000, (0x7100001008, "B".to_string()))].into(), ..Picks::default() };
        let (s, p) = look(Some(&game), &picks);
        write(&s, &root, &p).unwrap();
        // no code, and code that Set up has written the mods into
        let mut patched = nops(0xc00);
        patched.written = vec![(0x1100, 8)];
        for g in [None, Some(&patched)] {
            let (s, p) = look(g, &saved_picks(&root));
            assert!(p.unseen.is_some() && p.clashes.is_empty());
            assert!(state(&s, &root, &p).is_err() && write(&s, &root, &p).unwrap_err().contains("left its copies"));
            assert_eq!(saved_picks(&root), picks);
        }
        // the piece starts earlier with a new version of a mod
        fs::write(root.join(format!("A/exefs/{ID}.ips")), ips(&[(0x10f8, &code(&[one; 4]))])).unwrap();
        let (s, p) = look(Some(&game), &saved_picks(&root));
        assert_eq!((p.clashes[0].at, p.clashes[0].winner.as_deref()), (0x7100000ff8, Some("B")));
        // the mod is gone: nothing needs our folder
        write(&s, &root, &p).unwrap();
        fs::remove_dir_all(root.join("A")).unwrap();
        let (s, p) = look(None, &saved_picks(&root));
        assert_eq!(write(&s, &root, &p), Ok(State::None));
    }

    #[test]
    fn odd_patches() {
        let (one, two) = (0x5280_0020u32, 0x5280_0040u32);
        let game = nops(0xc00);
        let look = |root: &Path| plan(&crate::code::scan(root), root, &[], None, Some(&game), &Picks::default());
        // two bytes of one instruction, one from each
        let root = patches("bytes", &[("A", &[(0x1100, &[1])]), ("B", &[(0x1102, &[2])])]);
        assert_eq!(look(&root).clashes.len(), 1);
        // a hook list Set up can't use takes away only the hooks
        fs::write(root.join("A/exefs/x.sites"), "inline 0x7100001000\n").unwrap();
        assert_eq!(look(&root).clashes.len(), 1);
        // text in one mod: the others are still compared, and that one is not said to be
        let root = patches("text", &[("A", &[(0x1100, &code(&[one]))]), ("B", &[(0x1100, &code(&[two]))]), ("C", &[])]);
        fs::write(root.join("C/exefs/c.pchtxt"), format!("@nsobid-{ID}\n@flag offset_shift 0x100\n@enabled\n00001000 \"text\"\n")).unwrap();
        let p = look(&root);
        let b = crate::code::norm_build(ID).unwrap();
        assert_eq!((p.clashes.len(), p.compared(&b, "A", "B"), p.compared(&b, "A", "C")), (1, true, false));
        // a patch outside the code and the data
        let root = patches("outside", &[("A", &[(0x1100, &code(&[one]))]), ("B", &[(0x1100, &code(&[two])), (0x9000, &[1])])]);
        let p = look(&root);
        assert_eq!((p.clashes.len(), p.compared(&b, "A", "B")), (0, false));
        // added code reached only by its address, which names another place by its distance
        let base = 0x7100000000u64;
        let adr = |a: u64, t: u64| arm::aim(0x1000_0000, a, t).unwrap();
        let bl = arm::b(base + 0x1000, base + 0x2f00).unwrap() | 0x8000_0000;
        let small = nops(0xbc0);
        let mine = [adr(base + 0x2f00, base + 0x2f08), 0xd65f_03c0, adr(base + 0x2f08, base + 0x500), 0xd65f_03c0];
        let root = patches("adr", &[("A", &[(0x1100, &code(&[bl])), (0x3000, &code(&[mine[0], 0xd65f_03c0, adr(base + 0x2f08, base + 0x600), 0xd65f_03c0]))]), ("B", &[(0x1100, &code(&[bl])), (0x3000, &code(&mine))])]);
        let p = plan(&crate::code::scan(&root), &root, &[], None, Some(&small), &Picks::default());
        assert!(p.fixes[0].blocked.as_ref().unwrap().contains("can't follow"));
    }

    #[test]
    fn nothing_is_dropped_without_a_word() {
        let (one, two) = (0x5280_0020u32, 0x5280_0040u32);
        let game = nops(0xc00);
        let look = |root: &Path, g: &Original, picks: &Picks| {
            let s = crate::code::scan(root);
            let p = plan(&s, root, &[], None, Some(g), picks);
            (s, p)
        };
        let mut patched = nops(0xc00);
        patched.written = vec![(0x1100, 4)];
        // a copy that was made with the game's code at hand, and shares equal bytes with another mod
        let root = patches("equal", &[("Hook", &[]), ("A", &[(0x1100, &code(&[one])), (0x2100, &code(&[one]))]), ("B", &[(0x2100, &code(&[one]))])]);
        fs::write(root.join("Hook/exefs/h.sites"), format!("@nsobid {ID}\ninline 0x7100001000\n")).unwrap();
        let (s, p) = look(&root, &game, &Picks::default());
        assert_eq!((write(&s, &root, &p), p.clashes.len()), (Ok(State::Current), 0));
        let (s, p) = look(&root, &patched, &Picks::default());
        assert!(write(&s, &root, &p).is_err() && root.join(FOLDER).is_dir());
        // a picked place that starts later with a new version of the mod, then one that can't be compared
        let root = patches("later", &[("A", &[(0x1100, &code(&[one; 2]))]), ("B", &[(0x1104, &code(&[two]))])]);
        let (s, p) = look(&root, &game, &Picks { clashes: [(0x7100001000, (0x7100001008, "A".to_string()))].into(), ..Picks::default() });
        write(&s, &root, &p).unwrap();
        fs::write(root.join(format!("A/exefs/{ID}.ips")), ips(&[(0x1104, &code(&[one]))])).unwrap();
        let (s, p) = look(&root, &game, &saved_picks(&root));
        assert_eq!((p.clashes[0].at, p.clashes[0].winner.as_deref()), (0x7100001004, Some("A")));
        write(&s, &root, &p).unwrap();
        let text = format!("@nsobid-{ID}\n@flag offset_shift 0x100\n@enabled\n00001800 \"text\"\n");
        fs::write(root.join("A/exefs/c.pchtxt"), &text).unwrap();
        let (s, p) = look(&root, &game, &saved_picks(&root));
        assert!(write(&s, &root, &p).unwrap_err().contains("A was picked") && root.join(LAST).is_dir());
        // a mod that can't be compared in the middle of a clash: nobody can be picked over it
        let root = patches("third", &[("A", &[(0x1100, &code(&[one; 3]))]), ("B", &[(0x1104, &code(&[two]))]), ("C", &[(0x1108, &code(&[two]))])]);
        fs::write(root.join("C/exefs/c.pchtxt"), &text).unwrap();
        let (_, p) = look(&root, &game, &Picks::default());
        assert_eq!((p.clashes.len(), p.clashes[0].no.len()), (1, 2));
        // and one in the free space: who has it is not known, so the other isn't compared either
        let mut small = nops(0xbf0);
        small.code.parts = vec![(0, 0x2fc0), (0x4000, 0x100), (0x5000, 0x100)];
        let root = patches("space", &[("A", &[(0x30d0, &[1; 4])]), ("B", &[(0x30d0, &[2; 4]), (0x1100, &code(&[one]))]), ("Z", &[(0x1100, &code(&[two]))])]);
        fs::write(root.join("A/exefs/c.pchtxt"), &text).unwrap();
        let (_, p) = look(&root, &small, &Picks::default());
        assert!(p.clashes.is_empty() && p.fixes.is_empty() && !p.compared(&p.build, "B", "Z"));
        // a file for another game version than the one set up is passed over
        let f = root.join("main");
        fs::write(&f, [b"NSO0".as_slice(), &[0; 0x3c], &[0xcd; 0x20], &[0; 0xa0]].concat()).unwrap();
        assert_eq!(Code::build_of(&f), Some("cd".repeat(32)));
        assert!(Original::find(&[f], Some(ID), &crate::code::scan(&root), &root).is_none());
    }

    /// A patch on a hook that also shares code with a third mod: the copy is made, and the pick settles the rest.
    #[test]
    fn a_copy_and_a_clash_together() {
        let (one, two) = (0x5280_0020u32, 0x5280_0040u32);
        let root = patches("both", &[("Hook", &[]), ("Patch", &[(0x1100, &code(&[one])), (0x2100, &code(&[one]))]), ("Third", &[(0x2100, &code(&[two])), (0x2200, &code(&[two]))])]);
        fs::write(root.join("Hook/exefs/h.sites"), format!("@nsobid {ID}\ninline 0x7100001000\n")).unwrap();
        let s = crate::code::scan(&root);
        let game = nops(0xc00);
        for (who, want) in [("", two), ("Patch", one), ("Third", two)] {
            let picks = Picks { clashes: [(0x7100002000, (0x7100002004, who.to_string()))].into(), ..Picks::default() };
            let p = plan(&s, &root, &[], None, Some(&game), &picks);
            assert_eq!((p.fixes[0].blocked.clone(), p.clashes.len()), (None, 1));
            assert_eq!(p.clashes[0].winner.as_deref(), Some(if who.is_empty() { "Third" } else { who }));
            write(&s, &root, &p).unwrap();
            assert_eq!(saved_picks(&root).clashes.len(), !who.is_empty() as usize);
            let b = applied(&root, &[&format!("{FOLDER}/Patch"), "Third", LAST]);
            assert_eq!((at(&b, 0x7100002000), at(&b, 0x7100002100), b.contains_key(&0x7100001000)), (want, two, false));
        }
    }
}
