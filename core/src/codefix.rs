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

use crate::arm;
use crate::clash::{self, Bytes, Clash, Layer};
use crate::code::{same_build, PatchFile, Scan, MAIN_BASE};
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
    /// A patch on a hook: (patching mod, hooked address).
    pub spots: BTreeMap<(String, u64), Winner>,
    /// Two patches on one piece of code: where it starts and ends, and the mod; "" for as Set up does it.
    pub clashes: BTreeMap<u64, (u64, String)>,
}

impl Picks {
    /// `newer` over these.
    pub fn extend(&mut self, newer: &Picks) {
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
    pub fixes: Vec<Fix>,
    pub clashes: Vec<Clash>,
    /// Why patches that overlap were not compared.
    pub unseen: Option<String>,
    /// Mods that Fateloom can't compare with others, and why.
    pub odd: BTreeMap<String, String>,
    /// The game version looked at, and the mods whose patches count in it.
    build: String,
    looked: BTreeSet<String>,
}

impl Plan {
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
    /// Instructions a copy of ours has replaced in `code` (None: not known what was there), and where its added code stands.
    replaced: BTreeMap<u64, Option<u32>>,
    added: Vec<(u64, u64)>,
    /// What mods' patches have written in `code`, as offsets in the file: the game's own code is not known there.
    written: Vec<(u64, u64)>,
}

impl Original {
    pub fn new(code: Code) -> Original {
        Original { code, replaced: BTreeMap::new(), added: Vec::new(), written: Vec::new() }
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
            match Original::read(p, s, mods_root) {
                Some(o) if o.clean() => return Some(o),
                o => patched = patched.or(o),
            }
        }
        patched
    }

    fn read(p: &Path, s: &Scan, mods_root: &Path) -> Option<Original> {
        let list = fs::read(p.with_file_name("exefs_mods.txt")).unwrap_or_default();
        let list = String::from_utf8_lossy(&list).into_owned();
        let applied: Vec<&str> = list.lines().filter_map(|l| l.strip_prefix("applied\t")).map(|l| l.split('\t').next().unwrap_or("")).collect();
        let mut o = Original::new(Code::read(p).ok()?);
        // the base game's file beside an update is for another version
        if !s.sites.iter().map(|t| &t.build).chain(s.patches.iter().map(|p| &p.build)).any(|b| same_build(b, &o.code.build)) {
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
    picks: Picks,
    /// (branch, what it replaced, start and end of the added code)
    detours: BTreeSet<(u64, Option<u32>, u64, u64)>,
    /// Something in our folders needs the game's code without mods to be made again: a winner's piece, or moved code.
    needs_clean: bool,
    /// Mods with their patch files put into one, which only the game's code shows to be needed.
    joined: BTreeSet<String>,
}

fn record(mods_root: &Path) -> Option<Record> {
    let t = fs::read_to_string(mods_root.join(FOLDER).join(MARKER));
    if t.is_err() && !mods_root.join(LAST).join(MARKER).is_file() {
        return None;
    }
    let t = t.unwrap_or_default();
    let hex = |t: &str| u64::from_str_radix(t.strip_prefix("0x")?, 16).ok();
    let mut r = Record::default();
    let last = fs::read_to_string(mods_root.join(LAST).join(MARKER)).unwrap_or_default();
    r.needs_clean = !last.is_empty();
    // (EmblemWeave's are in the first folder)
    for l in last.lines().chain(t.lines()) {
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
    Some(r)
}

/// The choices the copies on disk were made with.
pub fn saved_picks(mods_root: &Path) -> Picks {
    record(mods_root).unwrap_or_default().picks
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
    if crate::host::kind() == crate::host::Kind::Ryujinx {
        return Plan::default();
    }
    let mut fixes: BTreeMap<&str, Fix> = BTreeMap::new();
    for p in &s.patches {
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
    let on_ours = |m: &str| s.patches.iter().filter(|p| p.mod_name == m && main_build.is_some_and(|b| same_build(b, &p.build))).any(|p| ours.iter().any(|(a, _, _)| *a >= MAIN_BASE && covers(&p.ranges, a - MAIN_BASE + 0x100)));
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
    let mut plan = Plan { fixes: out, ..Plan::default() };
    // (`kept` asks: could two files of one mod be looked at?)
    plan.build = game.filter(|g| g.clean() && crate::host::kind() == crate::host::Kind::FefwRecomp).map(|g| g.code.build.clone()).unwrap_or_default();
    // whole instructions: two mods can each change other bytes of one
    let whole: Vec<Vec<(u64, u64)>> = s.patches.iter().map(|p| spans(&p.ranges, 4)).collect();
    if !s.patches.iter().enumerate().any(|(i, p)| (i + 1..s.patches.len()).any(|k| p.mod_name != s.patches[k].mod_name && same_build(&p.build, &s.patches[k].build) && !common(&whole[i], &whole[k]).is_empty())) {
        return plan;
    }
    let no = |t: &str| Some(t.to_string());
    let Some(game) = game.filter(|g| g.clean()) else {
        plan.unseen = no(NO_CLEAN);
        return plan;
    };
    if s.whole.iter().any(|(m, p)| !s.no_hooks.contains(m) && p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("main"))) {
        plan.unseen = no("one of your mods replaces the game's whole main code file, so there is no common original to compare patches with");
        return plan;
    }
    let build = game.code.build.clone();
    plan.build = build.clone();
    let mut layers: Vec<Layer> = Vec::new();
    let mut odd: Vec<&str> = Vec::new();
    let mut why: BTreeMap<&str, String> = BTreeMap::new();
    let mut fits = vec![(MAIN_BASE, game.text_limit())];
    if crate::host::runs_added_code() {
        fits.extend(game.data());
        fits.push(game.data_gap());
    } else {
        // what a patch writes behind the code ends up elsewhere there: only patches of the game's own code can be judged
        fits[0].1 = game.text_end();
    }
    for m in &s.patch_order {
        let files: Vec<&PatchFile> = s.patches.iter().filter(|p| p.mod_name == *m && same_build(&p.build, &build)).collect();
        // Set up leaves out a mod with a patch file for this version that is damaged
        let damaged = s.problems.iter().any(|t| {
            let file = t.split(": ").next().unwrap_or("").to_lowercase();
            t.starts_with(&format!("{m}/exefs/")) && [".ips", ".ips32", ".pchtxt"].iter().any(|e| file.ends_with(e)) && !t.contains("not a build ID") && !t.contains("no usable @nsobid")
        });
        if files.is_empty() || on_ours(m) || damaged {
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
        let out = all.keys().find(|a| **a >= end || !fits.iter().any(|(f, t)| (*f..*t).contains(a)));
        if recs.iter().flatten().any(|r| r.0 < 0x100) || out.is_some() {
            odd.push(m);
            why.insert(m, match out {
                Some(a) if !crate::host::runs_added_code() && *a < game.text_limit() => "it adds code behind the game's own, which doesn't work on EmblemWeave".into(),
                Some(a) if !crate::host::runs_added_code() => format!("it changes more than the game's own code (0x{a:x})"),
                Some(a) => format!("it writes outside the game's code and data (0x{a:x})"),
                None => "it changes the start of the game's file".into(),
            });
            continue;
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
        let beyond = (fix.is_none() && sorts_last(m)).then(|| format!("the folder name of {m} sorts after \"{LAST}\", so Set up would apply it over any pick; rename the mod's folder"));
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
    layers.retain(|l| !l.copied || plan.fixes.iter().any(|f| f.mod_name == l.name && f.blocked.is_none()));
    // stable: the rest stays in Set up's order
    layers.sort_by_cached_key(|l| if l.copied { (0, copy_name(&l.name).to_lowercase()) } else { (1, String::new()) });
    // the space behind the code, and behind the fixed data: the first mod to write there has it, and Set up leaves the next one out
    let (gap, data_gap) = ((game.text_end(), game.text_limit()), game.data_gap());
    let mut owner: BTreeMap<u64, (String, u8)> = BTreeMap::new();
    let mut stays: BTreeMap<String, String> = BTreeMap::new();
    let mut twice: BTreeSet<String> = BTreeSet::new();
    let mut k = 0;
    while k < layers.len() {
        let l = &layers[k];
        let adds = |g: (u64, u64)| l.bytes.range(g.0..g.1).map(|(a, b)| (*a, *b));
        let both: Vec<(u64, u8, &(String, u8))> = adds(gap).chain(adds(data_gap)).filter_map(|(a, b)| Some((a, b, owner.get(&a)?))).collect();
        let Some((from, _, (with, _))) = both.first().cloned() else {
            owner.extend(adds(gap).chain(adds(data_gap)).map(|(a, b)| (a, (l.name.clone(), b))));
            if let Some(with) = stays.remove(&l.name).filter(|_| !l.copied) {
                // ObeliskChamber still has the moved mod's own files: a copy of this one before them keeps them out
                let from = adds(gap).next().map_or(gap.0, |(a, _)| a);
                let mut f = Fix::new(&l.name);
                f.leave = leave(s, &l.name, Some(game));
                f.moved = Some(Moved { with, from, to: from, same: false, needs: BTreeSet::new(), build: build.clone(), bytes: l.bytes.clone() });
                f.blocked = blocked(s, &f, Some(game)).or_else(|| (!names.insert(copy_name(&f.mod_name).to_lowercase())).then(|| "another mod's copy would have the same folder name".into()));
                settle(s, mods_root, &mut f);
                if f.blocked.is_none() {
                    layers[k].copied = true;
                    layers[k].beyond = None;
                }
                plan.fixes.push(f);
            }
            k += 1;
            continue;
        };
        let (with, equal) = (with.clone(), both.iter().all(|(_, b, o)| *b == o.1));
        if equal && crate::host::kind() == crate::host::Kind::YuzuFamily {
            // the same bytes twice do no harm there; the first mod keeps them
            for (a, b) in adds(gap).chain(adds(data_gap)) {
                owner.entry(a).or_insert((l.name.clone(), b));
            }
            twice.insert(l.name.clone());
            twice.insert(with);
            k += 1;
            continue;
        }
        let owners: BTreeSet<String> = both.iter().map(|x| x.2 .0.clone()).collect();
        let shared: BTreeSet<u64> = both.iter().map(|x| x.0).collect();
        // where all mods but this one write
        let taken = |m: &str| -> Vec<(u64, u64)> {
            let theirs = s.patches.iter().filter(|p| p.mod_name != m && same_build(&p.build, &build)).flat_map(|p| p.ranges.iter().filter(|r| r.0 >= 0x100).map(|(o, n)| (o - 0x100 + MAIN_BASE, o + n - 0x100 + MAIN_BASE)));
            used.iter().copied().chain(theirs).collect()
        };
        let in_data = l.bytes.range(data_gap.0..data_gap.1).any(|(a, _)| owner.contains_key(a));
        let (mut goes, mut with) = (k, with);
        if !in_data && !equal && owners.len() == 1 && clash::relocate(&l.bytes, game, &taken(&l.name)).is_err() {
            // the one that has the space may be able to go instead
            let other = layers[..k].iter().position(|o| o.name == with && !o.copied && !twice.contains(&with) && !plan.fixes.iter().any(|f| f.moved.as_ref().is_some_and(|m| m.needs.contains(&o.name))));
            if let Some(o) = other.filter(|o| clash::relocate(&layers[*o].bytes, game, &taken(&with)).is_ok()) {
                with = l.name.clone();
                if !crate::host::switches_files_off() {
                    stays.insert(l.name.clone(), layers[o].name.clone());
                }
                owner.retain(|_, w| w.0 != layers[o].name);
                goes = o;
            }
        }
        let taken = taken(&layers[goes].name);
        let mut l = layers.remove(goes);
        // it can be corrected at a hook already, or for its two files
        let before = plan.fixes.iter().position(|f| f.mod_name == l.name).map(|i| plan.fixes.remove(i));
        let known = before.is_some();
        let mut f = before.unwrap_or_else(|| Fix::new(&l.name));
        f.leave = leave(s, &l.name, Some(game));
        let mut needs = BTreeSet::new();
        let moved = if in_data {
            Err("both add data in the same free space, and Fateloom can only move code".into())
        } else {
            // moved first: that copy works on its own
            clash::relocate(&l.bytes, game, &taken).or_else(|e| {
                if !equal {
                    return Err(e);
                }
                // the same helper code, as mods of one author often carry
                needs = owners;
                let mut b = l.bytes.clone();
                b.retain(|a, _| !shared.contains(a));
                Ok((b, from, from))
            })
        };
        match moved {
            Ok((bytes, from, to)) => {
                used.extend(bytes.range(gap.0..gap.1).map(|(a, _)| (*a, a + 1)));
                l.bytes = bytes.clone();
                f.moved = Some(Moved { with, from, to, same: !needs.is_empty(), needs, build: build.clone(), bytes });
                f.blocked = blocked(s, &f, Some(game)).or_else(|| (!known && !names.insert(copy_name(&f.mod_name).to_lowercase()) && !crate::host::switches_files_off()).then(|| "another mod's copy would have the same folder name".into()));
                settle(s, mods_root, &mut f);
            }
            Err(e) => f.blocked = Some(format!("{with} adds code in the same free space, and {e}")),
        }
        if f.blocked.is_none() {
            // it now comes first; what it writes there is nobody else's
            owner.extend(l.bytes.range(gap.0..gap.1).chain(l.bytes.range(data_gap.0..data_gap.1)).map(|(a, b)| (*a, (l.name.clone(), *b))));
            let name = copy_name(&l.name).to_lowercase();
            let at = layers.iter().take_while(|x| x.copied && copy_name(&x.name).to_lowercase() < name).count();
            layers.insert(at, Layer { copied: true, beyond: None, ..l });
            // the one it made way for is looked at again
            k += (goes == k) as usize;
        } else if goes < k {
            k -= 1;
        }
        plan.fixes.push(f);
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
    if lines.iter().any(|l| l.trim_start().to_ascii_lowercase().starts_with("@little-endian")) {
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
    let free = (to..top).step_by(4).all(|a| own(a) || game.code.index(a).is_none_or(|i| game.code.words[i] == 0));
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
    let p = s.problems.iter().find(|p| p.starts_with(&format!("{mod_name}/exefs/")) && matters(p))?;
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
            !near && (a < end || f.moved.is_some() && a < limit || g.data().iter().any(|(from, to)| (*from..*to).contains(&a)))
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
    let mut all = Bytes::new();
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

fn wanted(s: &Scan, mods_root: &Path, plan: &Plan) -> Result<Want, String> {
    let (first, off) = copies(s, mods_root, plan)?;
    Ok(Want { folders: [(FOLDER, first), (LAST, last(plan))], off })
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
    for f in order {
        if one_file {
            let (made, files) = pieces(s, f)?;
            made.into_iter().for_each(|(build, b)| joined.entry(full(s, &build)).or_default().extend(b));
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
        all.insert(PathBuf::from("exefs").join(ips_name(build)), ips32(b));
    }
    if !all.is_empty() || !off.is_empty() {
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
    let is_off = |f: &Fix| s.patches.iter().any(|p| p.mod_name == f.mod_name && switched_on(&p.path) != p.path);
    let copy = |f: &&Fix| f.blocked.is_some() && (is_off(f) || mods_root.join(FOLDER).join(copy_name(&f.mod_name)).is_dir());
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
        Some(format!("{p} was picked to win at 0x{:x}, but can't right now: {}. Nothing was changed; put that right or pick the other mod", c.at, c.no.get(p)?))
    });
    clash.or_else(|| plan.fixes.iter().filter(|f| f.blocked.is_none()).find_map(|f| {
        let (a, x) = f.spots.iter().find(|(_, x)| x.pick.is_some_and(|p| !x.can(p)) && x.winner.is_some())?;
        let (who, why) = if x.pick == Some(Winner::Patch) { (f.mod_name.clone(), &x.no_patch) } else { (x.hooks.iter().cloned().collect::<Vec<_>>().join(", "), &x.no_hook) };
        Some(format!("{who} was picked to win at 0x{a:x}, but can't right now: {}. Nothing was changed; put that right or pick the other mod", why.clone().unwrap_or_default()))
    }))
}

pub fn state(s: &Scan, mods_root: &Path, plan: &Plan) -> Result<State, String> {
    if let Some(why) = kept(s, mods_root, plan) {
        return Err(why);
    }
    if let Some(d) = [FOLDER, LAST].iter().map(|n| mods_root.join(n)).find(|d| crate::host::switches_files_off() && d.join(MARKER).is_file() && crate::host::is_off(d)) {
        return Err(format!("The mod folder \"{}\" is switched off, but it stands in for code patches of your mods. Switch it on again, or take the copies away here", d.file_name().unwrap_or_default().to_string_lossy()));
    }
    let want = wanted(s, mods_root, plan)?;
    let off = off_files(mods_root);
    let (mut on_disk, mut fits, mut any) = (!off.is_empty(), off == want.off, false);
    for (name, want) in want.folders {
        let dir = mods_root.join(name);
        any |= !want.is_empty();
        let mut have = Vec::new();
        if dir.join(MARKER).is_file() {
            on_disk = true;
            crate::code::files_below(&dir, &mut have);
        }
        fits &= have.len() == want.len() && have.iter().all(|p| p.strip_prefix(&dir).ok().and_then(|r| want.get(r)).is_some_and(|w| fs::read(p).is_ok_and(|b| b == *w)));
    }
    Ok(match (on_disk, fits && unmet(plan).is_none()) {
        (true, true) => State::Current,
        (true, false) => State::Outdated,
        // a pick that can't win is told on writing
        (false, _) => if any || unmet(plan).is_some() { State::Needed } else { State::None },
    })
}

/// Every patch file that is switched off, by the path it has when on; also in mods that are off themselves. One whose mod has a new
/// file by that name since is only a leftover.
fn off_files(mods_root: &Path) -> BTreeSet<PathBuf> {
    // links are followed, as the programs do, but not round in circles
    fn walk(d: &Path, above: &mut Vec<PathBuf>, out: &mut BTreeSet<PathBuf>) {
        let Ok(real) = fs::canonicalize(d) else { return };
        if above.len() > 8 || above.contains(&real) {
            return;
        }
        above.push(real);
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                // spelled as `code::scan` does where both name the same folder
                let p = Some(d.join("exefs")).filter(|x| e.file_name().eq_ignore_ascii_case("exefs") && x.is_dir()).unwrap_or(p);
                if !["romfs", "romfslite", "romfs_ext"].iter().any(|n| e.file_name().eq_ignore_ascii_case(n)) {
                    walk(&p, above, out);
                }
            } else {
                let on = switched_on(&p);
                if on != p && !on.exists() {
                    out.insert(on);
                }
            }
        }
        above.pop();
    }
    let mut out = BTreeSet::new();
    walk(mods_root, &mut Vec::new(), &mut out);
    out
}

fn switch(from: &Path, to: &Path) -> Result<(), String> {
    fs::rename(from, to).map_err(|x| format!("{}: {x}", from.display()))
}

/// Takes our folders away and switches the mods' own patch files on again. False when there was nothing to do.
pub fn remove_all(mods_root: &Path) -> Result<bool, String> {
    let off = off_files(mods_root);
    for p in &off {
        switch(&switched_off(p), p)?;
    }
    let ours: Vec<PathBuf> = [FOLDER, LAST].iter().map(|n| mods_root.join(n)).filter(|d| d.join(MARKER).is_file()).collect();
    for d in &ours {
        remove(d)?;
    }
    Ok(!ours.is_empty() || !off.is_empty())
}

/// Removes a folder of ours, its marker last: if a file can't be removed, what is left still counts as ours.
fn remove(dir: &Path) -> Result<(), String> {
    let e = |x: std::io::Error| format!("{}: {x}", dir.display());
    for f in fs::read_dir(dir).map_err(e)? {
        let p = f.map_err(e)?.path();
        if p.is_dir() {
            fs::remove_dir_all(&p).map_err(e)?;
        } else if p.file_name().is_some_and(|n| n != MARKER) {
            fs::remove_file(&p).map_err(e)?;
        }
    }
    fs::remove_dir_all(dir).map_err(e)
}

/// Writes the folders, or removes ours when nothing needs them. Set up has to run afterwards.
pub fn write(s: &Scan, mods_root: &Path, plan: &Plan) -> Result<State, String> {
    if let Some(why) = kept(s, mods_root, plan).or_else(|| unmet(plan)) {
        return Err(why);
    }
    let Want { folders: all, off } = wanted(s, mods_root, plan)?;
    for dir in all.iter().map(|(name, _)| mods_root.join(name)) {
        if dir.exists() && !dir.join(MARKER).is_file() {
            return Err(format!("{} is not a folder Fateloom made; move it away first", dir.display()));
        }
    }
    // a file is switched on before its copy goes, and off once the copy is there: at no time is the mod's patch in neither
    let was = off_files(mods_root);
    for p in was.difference(&off) {
        switch(&switched_off(p), p)?;
    }
    for (name, want) in &all {
        write_folder(mods_root, name, want)?;
    }
    for p in off.difference(&was) {
        let to = switched_off(p);
        // from before the mod was updated: kept under another name
        if to.exists() {
            let old = (1..).map(|n| PathBuf::from(format!("{}.old{n}", to.display()))).find(|o| !o.exists());
            switch(&to, &old.unwrap())?;
        }
        switch(p, &to)?;
    }
    Ok(if all.iter().all(|(_, w)| w.is_empty()) { State::None } else { State::Current })
}

fn write_folder(mods_root: &Path, name: &str, want: &Folder) -> Result<(), String> {
    let (dir, new, old) = (mods_root.join(name), mods_root.join(".fateloom-code.new"), mods_root.join(".fateloom-code.old"));
    let e = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    for d in [&new, &old] {
        // the marker is written first, so a folder left by a stopped run has it
        if d.exists() {
            if !d.join(MARKER).is_file() {
                return Err(format!("{} is not a folder Fateloom made; move it away first", d.display()));
            }
            remove(d)?;
        }
    }
    if !want.is_empty() {
        fs::create_dir(&new).map_err(|x| e(&new, x))?;
        fs::write(new.join(MARKER), &want[Path::new(MARKER)]).map_err(|x| e(&new, x))?;
        for (p, b) in want {
            let to = new.join(p);
            fs::create_dir_all(to.parent().unwrap()).and_then(|_| fs::write(&to, b)).map_err(|x| e(&to, x))?;
        }
    }
    if dir.exists() {
        fs::rename(&dir, &old).map_err(|x| e(&dir, x))?;
    }
    if !want.is_empty() {
        if let Err(x) = fs::rename(&new, &dir) {
            let _ = fs::rename(&old, &dir);
            return Err(e(&dir, x));
        }
    }
    if old.exists() {
        remove(&old)?;
    }
    Ok(())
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
        assert!(plan(&s, &root, &ours, Some(&crate::code::norm_build(ID).unwrap()), None, &Picks::default()).fixes[0].blocked.as_ref().unwrap().contains("itself hooks"));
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
        assert!(write(&s, &root, &p).unwrap_err().contains("sorts after"));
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
        // data: only the bytes both write
        let root = patches("data", &[("A", &[(0x4100, &[1; 16])]), ("B", &[(0x4104, &[2; 4])])]);
        let s = crate::code::scan(&root);
        let picks = Picks { clashes: [(0x7100004004, (0x7100004008, "A".to_string()))].into(), ..Picks::default() };
        let p = plan(&s, &root, &[], None, Some(&game), &picks);
        assert_eq!((p.clashes.len(), p.clashes[0].code, p.clashes[0].end - p.clashes[0].at), (1, false, 4));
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
        assert_eq!(arm::reach(at(&got, m.to + 4), m.to + 4), Some(m.to + 12));
        assert_eq!((at(&got, m.to + 12), got.contains_key(&(base + 0x2f00))), (0x3f80_0000, false));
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
        assert_eq!(to, [("A", None, 0x2f10), ("B", None, 0x2f00)]);
        let mut a = a.to_vec();
        a.push(lost[2].clone());
        let root = patches("lost2", &[("A", &refs(&a)), ("B", &refs(&lost))]);
        let s = crate::code::scan(&root);
        let p = plan(&s, &root, &[], None, Some(&game), &Picks::default());
        assert!(p.fixes[0].blocked.as_ref().unwrap().contains("can't follow"));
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
        let b = [call(0x1200, free), (0x30f0, [help.clone(), more[..4].to_vec()].concat())];
        let c = [call(0x1300, free + 8), (0x30f0, [help, more].concat())];
        let z = [(0x1200, code(&[0x5280_0020]))];
        let (_, _, p) = look("shared3", &[("A", &a), ("B", &b), ("C", &c)], &game);
        assert!(p.fixes.len() == 2 && p.fixes.iter().all(|f| f.blocked.is_none()));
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
