//! Two code mods on one spot: a mod's patch writes an instruction another mod hooks. ObeliskChamber's Set up then leaves the whole
//! patching mod out (game-build/release/fefw_build.py, `apply_exefs_patches`). The player picks which of the two counts at that spot,
//! and this writes a copy of the patching mod's patches that Set up accepts, as a mod of its own. Set up still leaves the original's
//! patches out, and uses the copy. So everything else both mods do is in. The mods themselves are not touched.
//!
//! - The hook wins: the copy leaves the hooked instruction as the game has it.
//! - The patch wins: the copy leaves that instruction alone too, but the game no longer comes by it. The instruction before it
//!   becomes a branch to free space behind the code, where that instruction, the patched one and a branch back stand (a detour, as
//!   code patches add code of their own). The hook is still set, and never runs.
//!
//! The copy sorts first by name, which matters for two things: of a whole code file the first mod's counts (`layered_picks`), so the
//! copy's does; of two patches on the same bytes the last mod's count, so a mod that overlaps a third one is not handled here.

use crate::arm;
use crate::code::{same_build, PatchFile, Scan, MAIN_BASE};
use crate::movehook::{covers, Code};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The folder in the mods folder that holds the copies, one mod below it for each.
pub const FOLDER: &str = "00-Fateloom code";
/// Marks it as ours: only a folder with this file is ever replaced or removed.
pub const MARKER: &str = "fateloom_code.txt";
/// The page the game's code ends in is mapped whole, so its rest is free for code a patch adds (`segment_limit`).
const PAGE: u64 = 0x1000;

/// Which of the two mods counts at a spot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Winner {
    Hook,
    Patch,
}

/// The player's choices: (patching mod, hooked address).
pub type Picks = BTreeMap<(String, u64), Winner>;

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

/// A mod whose patches Set up leaves out because of other mods' hooks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub mod_name: String,
    pub spots: BTreeMap<u64, Spot>,
    /// Why it can't be fixed; None when it can.
    pub blocked: Option<String>,
    /// Its code patch changes nothing else, so with the hooks winning there is nothing to copy: Set up leaving it out is right.
    pub nothing_left: bool,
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

    fn word(&self, addr: u64) -> Option<u32> {
        let now = self.code.words[self.code.index(addr)?];
        match self.replaced.get(&addr) {
            Some(was) => *was,
            None => (!covers(&self.written, addr - MAIN_BASE + 0x100)).then_some(now),
        }
    }

    /// The first of these files that shows the game's own code. Set up writes the mods' patches into the copy it makes, and lists those
    /// mods beside it (`write_exefs_record`). Such a copy still does when it holds just what those mods' files say now: then all
    /// that is not theirs is the game's.
    pub fn find(places: &[PathBuf], s: &Scan, mods_root: &Path) -> Option<Original> {
        places.iter().filter(|p| p.is_file()).find_map(|p| Original::read(p, s, mods_root))
    }

    fn read(p: &Path, s: &Scan, mods_root: &Path) -> Option<Original> {
        let list = fs::read(p.with_file_name("exefs_mods.txt")).unwrap_or_default();
        let list = String::from_utf8_lossy(&list).into_owned();
        let applied: BTreeSet<&str> = list.lines().filter_map(|l| l.strip_prefix("applied\t")).map(|l| l.split('\t').next().unwrap_or("")).collect();
        let mut o = Original::new(Code::read(p).ok()?);
        // the base game's file beside an update is for another version
        if !s.sites.iter().any(|t| same_build(&t.build, &o.code.build)) {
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
            if let Some(copy) = m.strip_prefix(&ours) {
                let dir = mods_root.join(FOLDER).join(copy);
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
        for (at, d) in wrote.iter().flatten() {
            for (k, b) in d.iter().enumerate() {
                let Some(a) = (at + k as u64).checked_sub(0x100).map(|a| a + MAIN_BASE) else { continue };
                let Some(i) = o.code.index(a & !3) else { continue };
                let ours = o.replaced.contains_key(&(a & !3)) || o.added.iter().any(|(f, t)| (*f..*t).contains(&a));
                if !ours && o.code.words[i].to_le_bytes()[(a & 3) as usize] != *b {
                    return None;
                }
            }
            o.written.push((*at, d.len() as u64));
        }
        Some(o)
    }
}

/// What the marker file says about the copies on disk.
#[derive(Default)]
struct Record {
    picks: Picks,
    /// (branch, what it replaced, start and end of the added code)
    detours: BTreeSet<(u64, Option<u32>, u64, u64)>,
}

fn record(mods_root: &Path) -> Option<Record> {
    let t = fs::read_to_string(mods_root.join(FOLDER).join(MARKER)).ok()?;
    let hex = |t: &str| u64::from_str_radix(t.strip_prefix("0x")?, 16).ok();
    let mut r = Record::default();
    for l in t.lines() {
        let v: Vec<&str> = l.split('\t').collect();
        match v[..] {
            [m, a, _, w @ ("hook" | "patch")] => {
                hex(a).map(|a| r.picks.insert((m.into(), a), if w == "hook" { Winner::Hook } else { Winner::Patch }));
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

/// Every mod Set up leaves out because its patches write a hooked instruction. `ours`: the port's own hook places in the `main` with
/// build `main_build`. `game`: needed for a patch to win. ObeliskChamber only: the other programs' Set up stops as long as the
/// original is there.
pub fn plan(s: &Scan, mods_root: &Path, ours: &[(u64, String, String)], main_build: Option<&str>, game: Option<&Original>, picks: &Picks) -> Vec<Fix> {
    if crate::host::kind() != crate::host::Kind::ObeliskChamber {
        return Vec::new();
    }
    let mut fixes: BTreeMap<&str, Fix> = BTreeMap::new();
    for p in &s.patches {
        for t in hooks(s).filter(|t| same_build(&t.build, &p.build)) {
            if !covers(&p.ranges, t.addr - MAIN_BASE + 0x100) {
                continue;
            }
            let f = fixes.entry(&p.mod_name).or_insert_with(|| Fix { mod_name: p.mod_name.clone(), spots: BTreeMap::new(), blocked: None, nothing_left: false });
            f.spots.entry(t.addr).or_default().hooks.insert(t.mod_name.clone());
        }
    }
    let mut out: Vec<Fix> = fixes.into_values().collect();
    let (mut names, mut used) = (BTreeSet::new(), Vec::new());
    for f in &mut out {
        f.blocked = blocked(s, f)
            .or_else(|| {
                let hit = s.patches.iter().filter(|p| p.mod_name == f.mod_name && main_build.is_some_and(|b| same_build(b, &p.build))).any(|p| ours.iter().any(|(a, _, _)| *a >= MAIN_BASE && covers(&p.ranges, a - MAIN_BASE + 0x100)));
                hit.then(|| "it also changes a spot ObeliskChamber itself hooks, which Set up never allows".into())
            })
            .or_else(|| (!names.insert(copy_name(&f.mod_name).to_lowercase())).then(|| "another mod's copy would have the same folder name".into()));
        for (a, spot) in &mut f.spots {
            spot.no_hook = in_a_row(s, &f.mod_name, *a).then(|| "its patch changes several instructions in a row here, and leaving one out could crash the game".into());
            match detour(s, &f.mod_name, *a, ours, game, &used) {
                Ok(d) => {
                    used.push((d.to, d.to + 4 * d.code.len() as u64));
                    spot.detour = Some(d);
                }
                Err(e) => spot.no_patch = Some(e),
            }
            spot.pick = picks.get(&(f.mod_name.clone(), *a)).copied();
            let pick = spot.pick.unwrap_or(Winner::Hook);
            let other = if pick == Winner::Hook { Winner::Patch } else { Winner::Hook };
            spot.winner = [pick, other].into_iter().find(|w| spot.can(*w));
        }
        if f.blocked.is_none() {
            // where nobody can win in another version of the game, the copy is as good as the original there: Set up leaves it out
            let other = |a: u64| game.is_some_and(|g| !hooked_patches(s, &f.mod_name, a).any(|p| same_build(&p.build, &g.code.build)));
            f.blocked = f.spots.iter().find(|(a, x)| x.winner.is_none() && !other(**a)).map(|(a, x)| format!("at 0x{a:x}, {}", x.no_hook.clone().unwrap_or_default()));
        }
        if f.blocked.is_none() {
            match files(s, mods_root, f) {
                Ok(v) => f.nothing_left = v.is_empty(),
                Err(e) => f.blocked = Some(e),
            }
        }
    }
    out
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
    if p.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pchtxt")) {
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

/// What a .pchtxt writes. None with a text value, which is no instruction.
fn pchtxt_bytes(b: &[u8], emulator: bool) -> Option<Records> {
    let t = String::from_utf8_lossy(b);
    let t = t.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = t.lines().collect();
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
    let game = game.ok_or("Fateloom can't see the game's own code. Set the game's exe on the Overview; if it is set, run its Set up once and read your mods again")?;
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
    let parts: Vec<&str> = mod_name.split('/').collect();
    let from = parts.iter().rposition(|p| p.len() == 16 && p.bytes().all(|c| c.is_ascii_hexdigit())).map_or(0, |i| i + 1);
    let short = parts[from..].join("/");
    let name = if short.is_empty() { mod_name } else { &short };
    name < FOLDER || name.to_lowercase() < FOLDER.to_lowercase()
}

fn blocked(s: &Scan, f: &Fix) -> Option<String> {
    let mine = |m: &str| m == f.mod_name;
    // a file Set up reads and Fateloom doesn't would be missing from the copy
    if let Some(p) = s.problems.iter().find(|p| p.starts_with(&format!("{}/exefs/", f.mod_name))) {
        return Some(format!("Fateloom can't read one of its files ({p})"));
    }
    for p in s.patches.iter().filter(|p| mine(&p.mod_name)) {
        // the copy comes first by name, so another mod's bytes would win over it where they lost before
        if let Some(o) = s.patches.iter().find(|q| !mine(&q.mod_name) && same_build(&q.build, &p.build) && overlap(&p.ranges, &q.ranges)) {
            return Some(format!("{} patches some of the same places", o.mod_name));
        }
    }
    for (_, w) in s.whole.iter().filter(|(m, _)| mine(m)) {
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
        let words: Vec<u64> = hooks(s).filter(|t| same_build(&t.build, &p.build) && f.spots.get(&t.addr).is_some_and(|x| x.winner.is_some())).map(|t| t.addr).chain(detours.iter().filter(|d| same_build(&d.build, &p.build)).map(|d| d.at)).map(|a| a - MAIN_BASE + 0x100).filter(|o| covers(&p.ranges, *o)).collect();
        let mut b = read(&p.path)?;
        if words.is_empty() {
            writes |= p.ranges.iter().any(|r| r.1 > 0);
        } else {
            let (cut, left) = if p.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pchtxt")) {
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
        out.push((below(&p.path)?, b));
    }
    for (_, w) in s.whole.iter().filter(|(m, _)| *m == f.mod_name) {
        writes = true;
        out.push((below(w)?, read(w)?));
    }
    if let Some(d) = detours.first() {
        let mut b = b"IPS32".to_vec();
        for d in &detours {
            for (a, w) in [(d.at, vec![arm::b(d.at, d.to).ok_or("too far")?]), (d.to, d.code.clone())] {
                b.extend(((a - MAIN_BASE + 0x100) as u32).to_be_bytes());
                b.extend((4 * w.len() as u16).to_be_bytes());
                b.extend(w.iter().flat_map(|w| w.to_le_bytes()));
            }
        }
        b.extend(b"EEOF");
        writes = true;
        // a folder of its own: the mod can have a file of that name
        out.push((PathBuf::from("exefs/fateloom").join(format!("{}.ips", d.build)), b));
    }
    if !writes {
        return Ok(Vec::new());
    }
    if let Some(recomp) = crate::code::mod_ini_rules(&root) {
        out.push((PathBuf::from("mod.ini"), format!("patch_rules = {}\n", if recomp { "recomp" } else { "emulator" }).into_bytes()));
    }
    Ok(out)
}

/// Everything the folder should hold, by path below it. Empty when nothing can be fixed.
fn wanted(s: &Scan, mods_root: &Path, fixes: &[Fix]) -> Result<BTreeMap<PathBuf, Vec<u8>>, String> {
    let mut all = BTreeMap::new();
    // the game may still be set up with an older copy, so what that one replaced stays on record
    let mut detours = record(mods_root).unwrap_or_default().detours;
    let mut note = String::from("Made by Fateloom: copies of code patches, changed where they sit on another mod's hook.\nDon't edit. Fateloom replaces or removes this folder.\n");
    for f in fixes.iter().filter(|f| f.blocked.is_none()) {
        for (p, b) in files(s, mods_root, f)? {
            all.insert(Path::new(&copy_name(&f.mod_name)).join(p), b);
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
    if !all.is_empty() {
        all.insert(MARKER.into(), note.into_bytes());
    }
    Ok(all)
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

/// A pick that can't win right now: the copies are not written over with something the player didn't choose.
fn unmet(fixes: &[Fix]) -> Option<String> {
    fixes.iter().filter(|f| f.blocked.is_none()).find_map(|f| {
        let (a, x) = f.spots.iter().find(|(_, x)| x.pick.is_some_and(|p| !x.can(p)) && x.winner.is_some())?;
        let (who, why) = if x.pick == Some(Winner::Patch) { (f.mod_name.clone(), &x.no_patch) } else { (x.hooks.iter().cloned().collect::<Vec<_>>().join(", "), &x.no_hook) };
        Some(format!("{who} was picked to win at 0x{a:x}, but can't right now: {}. Nothing was changed; put that right or pick the other mod", why.clone().unwrap_or_default()))
    })
}

pub fn state(s: &Scan, mods_root: &Path, fixes: &[Fix]) -> Result<State, String> {
    let dir = mods_root.join(FOLDER);
    let want = wanted(s, mods_root, fixes)?;
    if unmet(fixes).is_some() && dir.join(MARKER).is_file() {
        return Ok(State::Outdated);
    }
    if !dir.join(MARKER).is_file() {
        return Ok(if want.is_empty() { State::None } else { State::Needed });
    }
    let mut have = Vec::new();
    crate::code::files_below(&dir, &mut have);
    let same = have.len() == want.len() && have.iter().all(|p| p.strip_prefix(&dir).ok().and_then(|r| want.get(r)).is_some_and(|w| fs::read(p).is_ok_and(|b| b == *w)));
    Ok(if same { State::Current } else { State::Outdated })
}

/// Removes a folder of ours, its marker last: if a file can't be removed, what is left still counts as ours.
pub fn remove(dir: &Path) -> Result<(), String> {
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

/// Writes the folder, or removes ours when nothing needs it. Set up has to run afterwards.
pub fn write(s: &Scan, mods_root: &Path, fixes: &[Fix]) -> Result<State, String> {
    let (dir, new, old) = (mods_root.join(FOLDER), mods_root.join(".fateloom-code.new"), mods_root.join(".fateloom-code.old"));
    let e = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    if dir.exists() && !dir.join(MARKER).is_file() {
        return Err(format!("{} is not a folder Fateloom made; move it away first", dir.display()));
    }
    if let Some(why) = unmet(fixes) {
        return Err(why);
    }
    let want = wanted(s, mods_root, fixes)?;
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
        for (p, b) in &want {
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
    Ok(if want.is_empty() { State::None } else { State::Current })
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
    fn look(root: &Path) -> (Scan, Vec<Fix>) {
        let s = crate::code::scan(root);
        let f = plan(&s, root, &[], None, None, &Picks::new());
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
        assert_eq!((f.len(), &f[0].blocked, f[0].spots[&0x7100001000].hooks.contains("Hook")), (1, &None, true));
        assert_eq!(state(&s, &root, &f), Ok(State::Needed));
        assert_eq!(write(&s, &root, &f), Ok(State::Current));
        let copy = root.join(FOLDER).join("Patch/exefs");
        assert_eq!(fs::read(copy.join(format!("{ID}.ips"))).unwrap(), ips(&[(0x200, &[1, 2, 3, 4]), (0x3000, &[9; 40])]));
        assert_eq!(fs::read(copy.join("sdk")).unwrap(), b"whole");
        assert!(!copy.join("own.dll").exists());
        assert_eq!(fs::read(root.join(format!("Patch/exefs/{ID}.ips"))).unwrap(), patch);
        // the copies are not mods of the player's
        let (s, f) = look(&root);
        assert_eq!((s.mods.len(), f.len(), state(&s, &root, &f)), (2, 1, Ok(State::Current)));
        // the patch changes, then the hook goes: written again, then removed
        fs::write(root.join(format!("Patch/exefs/{ID}.ips")), ips(&[(0x1100, &[5, 6, 7, 8]), (0x3000, &[8; 4])])).unwrap();
        let (s, f) = look(&root);
        assert_eq!(state(&s, &root, &f), Ok(State::Outdated));
        assert_eq!(write(&s, &root, &f), Ok(State::Current));
        fs::remove_dir_all(root.join("Hook")).unwrap();
        let (s, f) = look(&root);
        assert_eq!((f.len(), state(&s, &root, &f)), (0, Ok(State::Outdated)));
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
        assert!(look(&root).1[0].blocked.as_ref().unwrap().contains("in a row"));
        let why = |want: &str| {
            let w = look(&root).1[0].blocked.clone().unwrap_or_default();
            assert!(w.contains(want), "{want}: {w}");
        };
        // nothing else would be left; then a file Fateloom can't read
        fs::write(&p, ips(&[(0x1100, &[1; 4])])).unwrap();
        assert!(look(&root).1[0].nothing_left);
        fs::write(&p, ips(&[(0x1100, &[1; 4]), (0x4000, &[1; 4])])).unwrap();
        fs::write(root.join("Patch/exefs/bad.ips"), b"PATCH").unwrap();
        why("can't read one of its files");
        fs::remove_file(root.join("Patch/exefs/bad.ips")).unwrap();
        // a place the port hooks itself, for this version only
        let s = crate::code::scan(&root);
        let ours = [(0x7100003f00u64, String::new(), String::new())];
        assert!(plan(&s, &root, &ours, Some(&crate::code::norm_build(ID).unwrap()), None, &Picks::new())[0].blocked.as_ref().unwrap().contains("itself hooks"));
        assert_eq!(plan(&s, &root, &ours, Some(&"cd".repeat(32)), None, &Picks::new())[0].blocked, None);
        // hooks that give way at Set up: the mod is switched off, or its hook list has a bad line
        fs::write(root.join("Hook/mod.ini"), "exefs = off\n").unwrap();
        assert!(look(&root).1.is_empty());
        fs::remove_file(root.join("Hook/mod.ini")).unwrap();
        assert_eq!(look(&root).1.len(), 1);
        fs::write(root.join("Hook/exefs/h.sites"), format!("@nsobid {ID}\ninline 0x7100001000\ninline what\n")).unwrap();
        assert!(look(&root).1.is_empty());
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
        assert!(look(&root).1[0].blocked.as_ref().unwrap().starts_with("Third patches"));
        fs::remove_file(root.join(format!("Third/exefs/{ID}.ips"))).unwrap();
        for m in ["Third", "Patch"] {
            fs::write(root.join(m).join("exefs/sdk"), b"x").unwrap();
        }
        assert!(look(&root).1[0].blocked.as_ref().unwrap().starts_with("Third replaces"));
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
        assert_eq!((f.len(), &f[0].blocked), (1, &None));
        let c = files(&s, &root, &f[0]).unwrap();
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
        assert_eq!(f.len(), 2);
        assert!(f.iter().any(|f| f.blocked.is_some()));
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
        let picks = Picks::from([(("Patch".to_string(), 0x7100001000), Winner::Patch)]);
        let go = |w: &[u32]| {
            let s = crate::code::scan(&root);
            let f = plan(&s, &root, &[], None, Some(&own(w)), &picks);
            (s, f)
        };
        let (s, f) = go(&words);
        assert_eq!((f[0].spots[&0x7100001000].winner, &f[0].blocked), (Some(Winner::Patch), &None));
        let v = view(&s, &f[0], 0x7100001000, Some(&own(&words)));
        assert!(v.lines.iter().any(|(a, o, n)| *a == 0x7100001000 && o.as_deref() == Some("cmp x8, #0x1") && n.as_deref() == Some("cmp x8, #0x3")));
        // the end of the page: the instruction before, the patched one, back
        let c = files(&s, &root, &f[0]).unwrap();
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
        let find = |s: &Scan| Original::find(std::slice::from_ref(&main), s, &root);
        let s = crate::code::scan(&root);
        let game = find(&s).unwrap();
        assert_eq!((game.word(0x7100000ffc), game.word(0x7100001000), game.word(0x7100002f00)), (Some(0xcb16_0348), Some(0xf100_051f), None));
        assert_eq!(plan(&s, &root, &[], None, Some(&game), &picks), f);
        // the other pick is written, but not set up yet: the patch can still win again
        let hook = Picks::from([(("Patch".to_string(), 0x7100001000), Winner::Hook)]);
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
        let v = view(&s, &f[0], 0x7100001000, Some(&game));
        assert!(v.lines.contains(&(0x7100001000, None, Some("cmp x8, #0x3".into()))));
        let _ = fs::remove_dir_all(main.parent().unwrap());
        // changes in a row: only the patch can win, and it brings both along
        fs::write(&p, ips(&[(0x10fc, &[0x1f, 0x09, 0, 0xf1, 0x1f, 0x0d, 0, 0xf1])])).unwrap();
        let (s, f) = go(&words);
        assert!(f[0].spots[&0x7100001000].no_hook.is_some() && f[0].blocked.is_none());
        let c = files(&s, &root, &f[0]).unwrap();
        assert!(records(&c[1].1).unwrap().0[1].1.starts_with(&[0x1f, 0x09, 0, 0xf1, 0x1f, 0x0d, 0, 0xf1]));
        // no way around: the game jumps to the spot, or doesn't reach it from the instruction before; no room; an entry hook
        fs::write(&p, ips(&[(0x1100, &0xf100_0d1fu32.to_le_bytes()), (0x3000, &[9; 4])])).unwrap();
        let why = |w: &[u32]| go(w).1[0].spots[&0x7100001000].no_patch.clone().unwrap_or_default();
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
        let f = plan(&s, &root, &[], None, Some(&game(words.clone())), &Picks::new());
        assert_eq!((&f[0].blocked, f[0].spots[&0x7100001000].winner, f[0].spots[&0x7100002000].winner), (&None, Some(Winner::Patch), None));
        let c = files(&s, &root, &f[0]).unwrap();
        assert!(c.iter().any(|(p, b)| p.to_string_lossy().contains(&two) && *b == ips(&[(0x2100, &row)])));
        // a patch that jumps to an endless loop still shows
        let to = arm::b(0x7100001000, 0x7100003000).unwrap().to_le_bytes();
        fs::write(root.join(format!("Patch/exefs/{ID}.ips")), ips(&[(0x1100, &to), (0x3100, &0x1400_0000u32.to_le_bytes())])).unwrap();
        let s = crate::code::scan(&root);
        let g = game(words);
        let f = plan(&s, &root, &[], None, Some(&g), &Picks::new());
        assert!(view(&s, &f[0], 0x7100001000, Some(&g)).added.len() <= 12);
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
}
