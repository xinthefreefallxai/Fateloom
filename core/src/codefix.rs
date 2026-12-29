//! Two code mods on one spot: a mod's patch writes an instruction another mod hooks. ObeliskChamber's Set up then leaves the whole
//! patching mod out (game-build/release/fefw_build.py, `apply_exefs_patches`). This writes a copy of that mod's patches without the
//! change at the hooked instruction, as a mod of its own. Set up still leaves the original's patches out, and uses the copy. So both
//! mods run, and at that one spot the hook's version counts. The mods themselves are not touched.
//!
//! The copy sorts first by name, which matters for two things: of a whole code file the first mod's counts (`layered_picks`), so the
//! copy's does; of two patches on the same bytes the last mod's count, so a mod that overlaps a third one is not handled here.

use crate::code::{same_build, Scan, MAIN_BASE};
use crate::movehook::covers;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The folder in the mods folder that holds the copies, one mod below it for each.
pub const FOLDER: &str = "00-Fateloom code";
/// Marks it as ours: only a folder with this file is ever replaced or removed.
pub const MARKER: &str = "fateloom_code.txt";

/// A mod whose patches Set up leaves out because of other mods' hooks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub mod_name: String,
    /// The hooked instructions it patches, with the mods that hook them.
    pub spots: BTreeMap<u64, BTreeSet<String>>,
    /// Why it can't be fixed; None when it can.
    pub blocked: Option<String>,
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

/// The .pchtxt without the lines that write into these instructions. A line that writes more than that is not cut.
fn cut_pchtxt(t: &str, emulator: bool, words: &[u64]) -> Result<String, String> {
    let mut lines: Vec<&str> = t.split_inclusive('\n').collect();
    for (i, o, n) in crate::code::pchtxt_lines(t, emulator).1 {
        if !words.iter().any(|w| o < w + 4 && o + n > *w) {
            continue;
        }
        if !(o..o + n).all(|x| words.iter().any(|w| (*w..w + 4).contains(&x))) {
            return Err("one line of its .pchtxt writes more than the hooked instruction".into());
        }
        lines[i] = if lines[i].ends_with('\n') { "\n" } else { "" };
    }
    Ok(lines.concat())
}

/// Every mod Set up leaves out because its patches write a hooked instruction. `ours`: the port's own hook places in the `main` with
/// build `main_build`. ObeliskChamber only: the other programs' Set up stops as long as the original is there.
pub fn plan(s: &Scan, mods_root: &Path, ours: &[(u64, String, String)], main_build: Option<&str>) -> Vec<Fix> {
    if crate::host::kind() != crate::host::Kind::ObeliskChamber {
        return Vec::new();
    }
    let mut fixes: BTreeMap<&str, Fix> = BTreeMap::new();
    for p in &s.patches {
        for t in hooks(s).filter(|t| same_build(&t.build, &p.build)) {
            if !covers(&p.ranges, t.addr - MAIN_BASE + 0x100) {
                continue;
            }
            let f = fixes.entry(&p.mod_name).or_insert_with(|| Fix { mod_name: p.mod_name.clone(), spots: BTreeMap::new(), blocked: None });
            f.spots.entry(t.addr).or_default().insert(t.mod_name.clone());
        }
    }
    let mut out: Vec<Fix> = fixes.into_values().collect();
    let mut names = BTreeSet::new();
    for f in &mut out {
        f.blocked = blocked(s, f)
            .or_else(|| {
                let hit = s.patches.iter().filter(|p| p.mod_name == f.mod_name && main_build.is_some_and(|b| same_build(b, &p.build))).any(|p| ours.iter().any(|(a, _, _)| *a >= MAIN_BASE && covers(&p.ranges, a - MAIN_BASE + 0x100)));
                hit.then(|| "it also changes a spot ObeliskChamber itself hooks, which Set up never allows".into())
            })
            .or_else(|| files(s, mods_root, f).err())
            .or_else(|| (!names.insert(copy_name(&f.mod_name).to_lowercase())).then(|| "another mod's copy would have the same folder name".into()));
    }
    out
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
    // A change of several instructions in a row is one piece of code: without one of them the rest could crash the game. The game's
    // own `main` can't tell which of them only repeat its code, since Set up may have written this very patch into it.
    for p in s.patches.iter().filter(|p| mine(&p.mod_name)) {
        for t in hooks(s).filter(|t| same_build(&t.build, &p.build)) {
            let o = t.addr - MAIN_BASE + 0x100;
            if covers(&p.ranges, o) && [o.wrapping_sub(4), o + 4].iter().any(|n| covers(&p.ranges, *n)) {
                return Some(format!("it changes several instructions in a row around 0x{:x}, and leaving one out could crash the game", t.addr));
            }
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
    for p in s.patches.iter().filter(|p| p.mod_name == f.mod_name) {
        let words: Vec<u64> = hooks(s).filter(|t| same_build(&t.build, &p.build)).map(|t| t.addr - MAIN_BASE + 0x100).filter(|o| covers(&p.ranges, *o)).collect();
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
    if !writes {
        return Err("that spot is all its code patch changes, so only one of the two can work there".into());
    }
    if let Some(recomp) = crate::code::mod_ini_rules(&root) {
        out.push((PathBuf::from("mod.ini"), format!("patch_rules = {}\n", if recomp { "recomp" } else { "emulator" }).into_bytes()));
    }
    Ok(out)
}

/// Everything the folder should hold, by path below it. Empty when nothing can be fixed.
fn wanted(s: &Scan, mods_root: &Path, fixes: &[Fix]) -> Result<BTreeMap<PathBuf, Vec<u8>>, String> {
    let mut all = BTreeMap::new();
    let mut note = String::from("Made by Fateloom: copies of code patches without the changes that sit on another mod's hook.\nDon't edit. Fateloom replaces or removes this folder.\n");
    for f in fixes.iter().filter(|f| f.blocked.is_none()) {
        for (p, b) in files(s, mods_root, f)? {
            all.insert(Path::new(&copy_name(&f.mod_name)).join(p), b);
        }
        for (a, by) in &f.spots {
            note += &format!("{}\t0x{a:x}\t{}\n", f.mod_name, by.iter().cloned().collect::<Vec<_>>().join(", "));
        }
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

pub fn state(s: &Scan, mods_root: &Path, fixes: &[Fix]) -> Result<State, String> {
    let dir = mods_root.join(FOLDER);
    let want = wanted(s, mods_root, fixes)?;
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
        let f = plan(&s, root, &[], None);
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
        assert_eq!((f.len(), &f[0].blocked, f[0].spots[&0x7100001000].contains("Hook")), (1, &None, true));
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
        why("all its code patch changes");
        fs::write(&p, ips(&[(0x1100, &[1; 4]), (0x4000, &[1; 4])])).unwrap();
        fs::write(root.join("Patch/exefs/bad.ips"), b"PATCH").unwrap();
        why("can't read one of its files");
        fs::remove_file(root.join("Patch/exefs/bad.ips")).unwrap();
        // a place the port hooks itself, for this version only
        let s = crate::code::scan(&root);
        let ours = [(0x7100003f00u64, String::new(), String::new())];
        assert!(plan(&s, &root, &ours, Some(&crate::code::norm_build(ID).unwrap()))[0].blocked.as_ref().unwrap().contains("itself hooks"));
        assert_eq!(plan(&s, &root, &ours, Some(&"cd".repeat(32)))[0].blocked, None);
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
        assert!(cut_pchtxt(&t.replace("05060708", "0506070809"), true, &[0x1100]).is_err());
    }
}
