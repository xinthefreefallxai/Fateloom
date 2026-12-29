//! The game's code (`main`), and where a place in one version of it is in another.
//!
//! Nothing here comes from the game: both versions are read from the player's own files.
use crate::code::Scan;
use std::path::{Path, PathBuf};

/// The code part of a code file (an NSO), as the game runs it.
pub struct Code {
    /// Build ID, 64 lower-case hex digits.
    pub build: String,
    pub words: Vec<u32>,
    /// `words` with what a rebuild moves blanked out (`plain`).
    plain: Vec<u32>,
}

/// An LZ4 block, `size` bytes when unpacked.
fn lz4(b: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::with_capacity(size);
    let mut i = 0;
    let more = |i: &mut usize, mut n: usize| {
        if n == 15 {
            loop {
                let c = *b.get(*i)?;
                *i += 1;
                n += c as usize;
                if n > size {
                    return None;
                }
                if c != 255 {
                    break;
                }
            }
        }
        Some(n)
    };
    while i < b.len() {
        let t = b[i];
        i += 1;
        let n = more(&mut i, (t >> 4) as usize)?;
        out.extend_from_slice(b.get(i..i.checked_add(n)?)?);
        i += n;
        if i == b.len() {
            break;
        }
        let back = u16::from_le_bytes([*b.get(i)?, *b.get(i + 1)?]) as usize;
        i += 2;
        let n = more(&mut i, (t & 15) as usize)? + 4;
        let from = out.len().checked_sub(back).filter(|_| back > 0)?;
        if out.len() + n > size {
            return None;
        }
        for k in from..from + n {
            out.push(out[k]);
        }
    }
    (out.len() == size).then_some(out)
}

/// An instruction without the parts that change when code or data around it moves: branch and page targets, and the low part of an
/// address added or loaded from. Jumps inside a function (`b.cond`, `cbz`, `tbz`) stay: they move with it.
fn plain(i: u32) -> u32 {
    match i {
        _ if i & 0x7c00_0000 == 0x1400_0000 => i & 0xfc00_0000,         // b, bl
        _ if i & 0x1f00_0000 == 0x1000_0000 => i & 0x9f00_001f,         // adr, adrp
        _ if i & 0x7f80_0000 == 0x1100_0000 => i & 0xffc0_03ff,         // add with a number
        _ if i & 0x3b00_0000 == 0x3900_0000 => i & 0xffc0_03ff,         // ldr, str with an offset
        _ => i,
    }
}

impl Code {
    pub fn new(build: String, words: Vec<u32>) -> Code {
        let plain = words.iter().map(|i| plain(*i)).collect();
        Code { build, words, plain }
    }

    /// Reads `main`, stored plainly or with LZ4. A dump's own main can be packed another way (ZBIC): the recomps' Set up unpacks it.
    pub fn read(p: &Path) -> Result<Code, String> {
        let e = |t: &str| format!("{}: {t}", p.display());
        let b = std::fs::read(p).map_err(|x| e(&x.to_string()))?;
        if b.len() < 0x100 || &b[..4] != b"NSO0" {
            return Err(e("not a game code file"));
        }
        let at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as usize;
        let (flags, from, size, stored) = (at(0xc), at(0x10), at(0x18), at(0x60));
        if flags & 1 != 0 && flags & 0x80 != 0 {
            return Err(e("packed as in the game dump; use the copy the game program's Set up made"));
        }
        let part = |n: usize| from.checked_add(n).and_then(|to| b.get(from..to)).ok_or_else(|| e("cut short"));
        let text = if flags & 1 != 0 {
            if size > 1 << 30 {
                return Err(e("not a game code file"));
            }
            lz4(part(stored)?, size).ok_or_else(|| e("damaged"))?
        } else {
            part(size)?.to_vec()
        };
        let build = b[0x40..0x60].iter().map(|c| format!("{c:02x}")).collect();
        Ok(Code::new(build, text.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()))
    }

    pub fn index(&self, addr: u64) -> Option<usize> {
        let o = addr.checked_sub(crate::code::MAIN_BASE).filter(|o| o % 4 == 0)? / 4;
        (o < self.words.len() as u64).then_some(o as usize)
    }
}

/// How far around a place the two versions are compared, in instructions each way.
const REACH: usize = 64;
/// How many instructions in a row, the place included, must agree.
const ENOUGH: usize = 12;

/// How many instructions around `a` in `old` and `b` in `new` agree without a break.
fn run(old: &[u32], a: usize, new: &[u32], b: usize) -> usize {
    let back = old[..a].iter().rev().zip(new[..b].iter().rev()).take(REACH).take_while(|(x, y)| x == y).count();
    back + old[a..].iter().zip(&new[b..]).take(REACH).take_while(|(x, y)| x == y).count()
}

/// The places in `new` that look most like `a` in `old`, with how long the match is.
fn alike(old: &Code, a: usize, new: &Code) -> (usize, Vec<usize>) {
    let want = old.plain[a];
    let (mut best, mut at) = (0, Vec::new());
    for (b, _) in new.plain.iter().enumerate().filter(|(_, w)| **w == want) {
        let n = run(&old.plain, a, &new.plain, b);
        if n > best {
            (best, at) = (n, vec![b]);
        } else if n == best {
            at.push(b);
        }
    }
    (best, at)
}

/// Where the instruction at `addr` of `old` is in `new`. None when nothing there is alike enough, or several places are.
pub fn locate(old: &Code, addr: u64, new: &Code) -> Option<u64> {
    let a = old.index(addr)?;
    let (n, at) = alike(old, a, new);
    let guest = |b: usize| crate::code::MAIN_BASE + 4 * b as u64;
    // and the other way round, so a place that is gone is not taken for one that only looks like it
    let back = |b: usize| alike(new, b, old).1.contains(&a);
    if n < ENOUGH {
        return None;
    }
    if let [one] = at[..] {
        return back(one).then(|| guest(one));
    }
    // several are the same: the one that stands where the code around it went
    let mut shifts = Vec::new();
    for far in [256usize, 512, 1024, 2048] {
        for x in [a.checked_sub(far), Some(a + far)].into_iter().flatten().filter(|x| *x < old.words.len()) {
            let (n, y) = alike(old, x, new);
            if y.len() == 1 && n >= 2 * ENOUGH {
                shifts.push(y[0] as i64 - x as i64);
            }
        }
    }
    let fits: Vec<usize> = at.into_iter().filter(|b| shifts.contains(&(*b as i64 - a as i64))).collect();
    match fits[..] {
        [one] if back(one) => Some(guest(one)),
        _ => None,
    }
}

/// How one hook of a mod stands with the code the game will run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The instruction it hooks is the game's own, at the same address.
    Fine,
    /// These mods change the very instruction it hooks.
    Changed(Vec<String>),
    /// The same place is at this address in the code the game will run.
    Moved(u64),
    /// That code has no place that is clearly the same.
    Gone,
    /// The hook is for another version of the game, whose code is not at hand.
    OtherVersion,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub mod_name: String,
    /// `<mod>/exefs/<file>:<line>`
    pub at: String,
    pub kind: String,
    pub addr: u64,
    /// The hook is for another version of the game than `game`.
    pub other_version: bool,
    pub verdict: Verdict,
}

/// Checks every hook in the mods' `.sites` files. `game`: the main the game program was set up with; `others`: mains of other
/// versions. A mod with hooks for the game's version is checked by those alone. A mod's own patches are its maker's business.
/// The second list says what could not be read.
pub fn check(s: &Scan, game: &Code, others: &[Code]) -> (Vec<Checked>, Vec<String>) {
    let mut notes = Vec::new();
    // a mod can bring a whole main: the first one that is for this version counts, as on Eden (patch_manager.cpp PatchExeFSMods)
    let same = |a: &str| crate::code::same_build(a, &game.build);
    let mut whole: Option<(&str, Code)> = None;
    for (m, f) in s.whole.iter().filter(|(_, f)| f.file_name().is_some_and(|n| n.eq_ignore_ascii_case("main"))) {
        match Code::read(f) {
            Ok(c) if c.build != game.build => notes.push(format!("{m} brings a whole main for another version of the game")),
            Ok(c) if whole.is_none() => {
                // ObeliskChamber's Set up writes such a file, and patches, into the main on disk
                let patched = |i: usize| s.patches.iter().any(|p| same(&p.build) && p.ranges.iter().any(|(at, n)| *at < 4 * i as u64 + 0x104 && at + n > 4 * i as u64 + 0x100));
                if (0..game.words.len().max(c.words.len())).all(|i| game.words.get(i) == c.words.get(i) || patched(i)) {
                    notes.push(format!("the game was set up with {m}'s whole main already in it, so what {m} changes can't be told apart here"));
                }
                whole = Some((m, c));
            }
            Ok(_) => notes.push(format!("{m} brings a whole main too; the one of {} counts", whole.as_ref().unwrap().0)),
            Err(e) => notes.push(e),
        }
    }
    let mut out = Vec::new();
    for st in &s.sites {
        let here = same(&st.build);
        if !here && s.sites.iter().any(|o| o.mod_name == st.mod_name && same(&o.build)) {
            continue;
        }
        let played = whole.as_ref().filter(|(m, _)| *m != st.mod_name);
        let moved = |from: &Code, to: &Code, addr: u64| match locate(from, addr, to) {
            Some(b) => Verdict::Moved(b),
            None => Verdict::Gone,
        };
        let mut verdict = if here {
            match game.index(st.addr) {
                Some(_) => Verdict::Fine,
                None => Verdict::Gone,
            }
        } else {
            match others.iter().find(|c| crate::code::same_build(&st.build, &c.build)) {
                Some(old) => moved(old, game, st.addr),
                None => Verdict::OtherVersion,
            }
        };
        let in_game = match verdict {
            Verdict::Fine => Some(st.addr),
            Verdict::Moved(b) => Some(b),
            _ => None,
        };
        if let Some(a) = in_game {
            let mut by: Vec<String> = Vec::new();
            if let Some((m, c)) = played {
                let i = game.index(a).unwrap();
                if !c.words.get(i).is_some_and(|_| run(&game.plain, i, &c.plain, i) >= ENOUGH && c.words[i] == game.words[i]) {
                    match locate(game, a, c) {
                        Some(b) if b != a => verdict = Verdict::Moved(b),
                        _ => by.push(m.to_string()),
                    }
                }
            }
            // patches count from the start of the file with its 0x100-byte header
            let o = a - crate::code::MAIN_BASE + 0x100;
            for p in s.patches.iter().filter(|p| p.mod_name != st.mod_name && same(&p.build)) {
                if p.ranges.iter().any(|(at, n)| *at < o + 4 && at + n > o) && !by.contains(&p.mod_name) {
                    by.push(p.mod_name.clone());
                }
            }
            if !by.is_empty() {
                verdict = Verdict::Changed(by);
            }
        }
        out.push(Checked { mod_name: st.mod_name.clone(), at: st.at.clone(), kind: st.kind.clone(), addr: st.addr, other_version: !here, verdict });
    }
    (out, notes)
}

/// The game's `main` that a recomp runs, from the folder of its exe: the one its settings file names ([fs] main, else [fs] exefs), else
/// where Set up unpacks it. The first that can be read; None when there is none at all.
pub fn game_code(game_dir: &Path) -> Result<Option<(PathBuf, Code)>, String> {
    let (mut main, mut exefs) = (None, None);
    for ini in ["ObeliskChamber.ini", "fefw.ini"] {
        let Ok(t) = std::fs::read(game_dir.join(ini)) else { continue };
        let mut fs = false;
        for l in String::from_utf8_lossy(&t).trim_start_matches('\u{feff}').lines() {
            let l = l.split([';', '#']).next().unwrap_or("").trim();
            if l.starts_with('[') {
                fs = l.eq_ignore_ascii_case("[fs]");
            } else if let Some((k, v)) = l.split_once('=').filter(|_| fs) {
                let v = v.trim().trim_matches('"');
                let to = match k.trim().to_ascii_lowercase().as_str() {
                    "main" => &mut main,
                    "exefs" => &mut exefs,
                    _ => continue,
                };
                if !v.is_empty() {
                    *to = Some(game_dir.join(v));
                }
            }
        }
        break; // the program has one settings file
    }
    let places = [main, exefs.map(|e| e.join("main")), Some(game_dir.join("exefs/main")), Some(game_dir.join("game/dump/exefs/main"))];
    let mut why = None;
    for p in places.into_iter().flatten().filter(|p| p.is_file()) {
        match Code::read(&p) {
            Ok(c) => return Ok(Some((p, c))),
            Err(e) => why = why.or(Some(e)),
        }
    }
    why.map_or(Ok(None), Err)
}

/// The mains of other game versions that ObeliskChamber keeps after a switch between versions, for the versions the mods' hooks
/// name (`build/versions/<build ID>/exefs/main`: fefw_build.py, build_paths).
pub fn kept_versions(game_dir: &Path, s: &Scan, game: &Code) -> Vec<Code> {
    let Ok(rd) = std::fs::read_dir(game_dir.join("build/versions")) else { return Vec::new() };
    rd.flatten()
        .filter(|e| {
            let id = e.file_name().to_string_lossy().into_owned();
            !crate::code::same_build(&id, &game.build) && s.sites.iter().any(|t| crate::code::same_build(&t.build, &id))
        })
        .filter_map(|e| Code::read(&e.path().join("exefs/main")).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::{PatchFile, Site, MAIN_BASE};

    /// Made-up code: `n` instructions that differ from each other.
    fn code(build: char, n: usize) -> Code {
        let mut x = 7u32;
        let words = (0..n).map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            0xaa00_0000 | (x >> 11 & 0x1f_ffff)
        });
        Code::new(build.to_string().repeat(64), words.collect())
    }
    fn addr(i: usize) -> u64 {
        MAIN_BASE + 4 * i as u64
    }
    fn site(m: &str, build: &str, a: u64) -> Site {
        Site { mod_name: m.into(), at: format!("{m}/exefs/x.sites:1"), kind: "inline".into(), build: build.into(), addr: a, note: String::new() }
    }

    #[test]
    fn finds_a_place_that_moved() {
        let mut old = code('a', 9000);
        // a call and an address that a new version changes, near the place
        old.words[4990] = 0x9400_1234;
        old.words[4995] = 0xb000_0048;
        let old = Code::new(old.build, old.words);
        let mut w = old.words.clone();
        w.splice(100..100, vec![0xd503_201f; 40]);
        w[5030] = 0x9400_9999;
        w[5035] = 0xd000_0048;
        w.splice(8000..8400, []);
        let new = Code::new("b".repeat(64), w);
        assert_eq!(locate(&old, addr(5000), &new), Some(addr(5040)));
        assert_eq!(locate(&old, addr(50), &new), Some(addr(50)));
        assert_eq!(locate(&old, addr(8100), &new), None); // taken out
        assert_eq!(locate(&old, addr(5000) + 2, &new), None);
        assert_eq!(locate(&old, addr(90_000), &new), None);
    }

    #[test]
    fn copies_are_told_apart_by_what_stands_around_them() {
        let mut w = code('a', 9000).words;
        let same: Vec<u32> = w[3000..3200].to_vec();
        w.splice(6000..6200, same);
        let old = Code::new("a".repeat(64), w.clone());
        w.splice(100..100, vec![0xd503_201f; 40]);
        let new = Code::new("b".repeat(64), w);
        assert_eq!(locate(&old, addr(3100), &new), Some(addr(3140)));
        assert_eq!(locate(&old, addr(6100), &new), Some(addr(6140)));
        // nothing around them to go by
        let twice: Vec<u32> = code('a', 200).words.into_iter().cycle().take(400).collect();
        let c = Code::new("c".repeat(64), twice);
        assert_eq!(locate(&c, addr(100), &c), None);
    }

    #[test]
    fn says_how_each_hook_stands() {
        let game = code('a', 4000);
        let mut w = game.words.clone();
        w.splice(50..50, vec![0xd503_201f; 8]);
        let old = Code::new("b".repeat(64), w);
        let (a, b, c) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
        let mut s = Scan::default();
        s.sites = vec![
            site("one", &a, addr(1000)), site("one", &a, addr(2000)), site("one", &a, addr(9000)),
            site("both", &a, addr(1000)), site("both", &b, addr(1008)),
            site("older", &b, addr(1008)), site("older", &b, addr(2008)), site("older", &b, addr(54)),
            site("oldest", &c, addr(1000)),
        ];
        let patch = |m: &str, i: u64| PatchFile { mod_name: m.into(), file: String::new(), build: a.clone(), ranges: vec![(0x100 + 4 * i + 2, 1)] };
        s.patches = vec![patch("patcher", 2000), patch("one", 1000)];
        let (r, notes) = check(&s, &game, &[old]);
        assert!(notes.is_empty());
        let by = Verdict::Changed(vec!["patcher".into()]);
        let want = [Verdict::Fine, by.clone(), Verdict::Gone, Verdict::Changed(vec!["one".into()]), Verdict::Changed(vec!["one".into()]), by, Verdict::Gone, Verdict::OtherVersion];
        assert_eq!(r.iter().map(|c| c.verdict.clone()).collect::<Vec<_>>(), want);
        assert_eq!(r.iter().map(|c| c.other_version).collect::<Vec<_>>(), [false, false, false, false, true, true, true, true]);
        s.patches.clear();
        assert_eq!(check(&s, &game, &[code('d', 9)]).0[4].verdict, Verdict::OtherVersion);
    }

    fn file(build: u8, words: &[u32], packed: bool) -> Vec<u8> {
        let text: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let mut body = text.clone();
        if packed {
            // one LZ4 run of plain bytes
            body = vec![0xf0];
            let mut n = text.len() - 15;
            while n >= 255 {
                body.push(255);
                n -= 255;
            }
            body.push(n as u8);
            body.extend(&text);
        }
        let mut f = vec![0u8; 0x100];
        f[..4].copy_from_slice(b"NSO0");
        f[0xc] = packed as u8;
        f[0x10..0x14].copy_from_slice(&0x100u32.to_le_bytes());
        f[0x18..0x1c].copy_from_slice(&(text.len() as u32).to_le_bytes());
        f[0x60..0x64].copy_from_slice(&(body.len() as u32).to_le_bytes());
        f[0x40..0x60].fill(build);
        f.extend(body);
        f
    }

    #[test]
    fn a_whole_main_of_a_mod() {
        let root = std::env::temp_dir().join(format!("fateloom_movehook_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for m in ["big", "other", "hook"] {
            std::fs::create_dir_all(root.join(m).join("exefs")).unwrap();
        }
        let game = Code::new("aa".repeat(32), code('a', 4000).words);
        let mut w = game.words.clone();
        w[3000] = 0xd503_201f;
        w.splice(2000..2000, vec![0xd503_201f; 16]);
        std::fs::write(root.join("big/exefs/main"), file(0xaa, &w, true)).unwrap();
        std::fs::write(root.join("other/exefs/Main"), file(0xbb, &w, false)).unwrap();
        std::fs::write(root.join("other/exefs/sdk"), file(0xcc, &w, false)).unwrap();
        std::fs::write(root.join("hook/exefs/x.sites"), format!("@nsobid {}\ninline {:#x}\ninline {:#x}\ninline {:#x}\n", "AA".repeat(20), addr(1000), addr(2500), addr(3000))).unwrap();
        let s = crate::code::scan(&root);
        assert_eq!(s.whole.len(), 3);
        let (r, notes) = check(&s, &game, &[]);
        let v: Vec<_> = r.into_iter().map(|c| c.verdict).collect();
        assert_eq!(v, [Verdict::Fine, Verdict::Moved(addr(2516)), Verdict::Changed(vec!["big".into()])]);
        assert!(notes.len() == 1 && notes[0].starts_with("other "), "{notes:?}");

        // Set up already wrote it into the game's main
        let set_up = Code::new(game.build.clone(), w.clone());
        assert!(check(&s, &set_up, &[]).1.iter().any(|n| n.contains("already in it")));

        let mut bad = file(0xaa, &w, true);
        bad.truncate(5000);
        std::fs::write(root.join("big/exefs/main"), &bad).unwrap();
        assert_eq!(check(&crate::code::scan(&root), &game, &[]).1.len(), 2);
        bad[0xc] = 0x81;
        std::fs::write(root.join("big/exefs/main"), &bad).unwrap();
        assert!(Code::read(&root.join("big/exefs/main")).err().unwrap().contains("Set up"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn finds_the_games_code() {
        let root = std::env::temp_dir().join(format!("fateloom_gamecode_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let old = root.join("build/versions").join("BB".repeat(20)).join("exefs");
        for d in [&root.join("exefs"), &root.join("mine"), &old] {
            std::fs::create_dir_all(d).unwrap();
        }
        assert!(game_code(&root).unwrap().is_none());
        std::fs::write(root.join("exefs/main"), b"NSO0").unwrap();
        assert!(game_code(&root).is_err());
        std::fs::write(root.join("exefs/main"), file(0xaa, &[1; 20], false)).unwrap();
        assert_eq!(game_code(&root).unwrap().unwrap().0, root.join("exefs/main"));
        std::fs::write(root.join("mine/main"), file(0xaa, &[1; 20], false)).unwrap();
        std::fs::write(root.join("ObeliskChamber.ini"), "[gfx]\nexefs = no\n[fs]\nexefs = mine ; here\nmain =\n").unwrap();
        let (p, game) = game_code(&root).unwrap().unwrap();
        assert_eq!(p, root.join("mine/main"));
        std::fs::write(old.join("main"), file(0xbb, &[1; 20], false)).unwrap();
        let mut s = Scan::default();
        assert!(kept_versions(&root, &s, &game).is_empty());
        s.sites = vec![site("m", &"bb".repeat(20), addr(1))];
        assert_eq!(kept_versions(&root, &s, &game).len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unpacks_repeats_and_refuses_nonsense() {
        // "ab", then 8 bytes from 2 back, then "c"
        assert_eq!(lz4(&[0x24, b'a', b'b', 2, 0, 0x10, b'c'], 11).unwrap(), b"ababababab" .iter().copied().chain([b'c']).collect::<Vec<u8>>());
        for bad in [&[0x24, b'a', b'b', 3, 0][..], &[0x24, b'a', b'b', 0, 0], &[0xf0, 255, 255], &[0x20, b'a'], &[0x2f, b'a', b'b', 1, 0, 255, 255]] {
            assert!(lz4(bad, 11).is_none());
        }
    }
}
