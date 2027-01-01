//! The game's code (`main`), and where a place in one version of it is in another.
//!
//! Nothing here comes from the game: both versions are read from the player's own files.
use crate::code::Scan;
use std::sync::OnceLock;
use std::path::{Path, PathBuf};

/// The code part of a code file (an NSO), as the game runs it.
pub struct Code {
    /// Build ID, 64 lower-case hex digits.
    pub build: String,
    pub words: Vec<u32>,
    /// (address below the start of `main`, size) of the code, the fixed data and the data; empty when not known.
    pub parts: Vec<(u64, u64)>,
    /// Where the game's empty memory behind the data ends, below the start of `main`; 0 when not known.
    pub image_end: u64,
    /// `words` with what a rebuild moves blanked out (`plain`).
    plain: Vec<u32>,
    /// Original rodata and data, for unwind boundaries and references into padding.
    pub(crate) data_parts: Vec<Vec<u8>>,
    /// Where each four instructions in a row stand, made when first looked for.
    fours: OnceLock<Vec<(u32, u32)>>,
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
        Code { build, words, parts: Vec::new(), image_end: 0, plain, data_parts: Vec::new(), fours: OnceLock::new() }
    }

    /// Reads `main`, stored plainly, with LZ4, or with ZBIC as in the player's own dump.
    pub fn read(p: &Path) -> Result<Code, String> {
        let e = |t: &str| format!("{}: {t}", p.display());
        let b = std::fs::read(p).map_err(|x| e(&x.to_string()))?;
        if b.len() < 0x100 || &b[..4] != b"NSO0" {
            return Err(e("not a game code file"));
        }
        let at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as usize;
        let flags = at(0xc);
        let segment = |i: usize| -> Result<Vec<u8>, String> {
            let (from, size, stored) = (at(0x10 + 16 * i), at(0x18 + 16 * i), at(0x60 + 4 * i));
            let part = |n: usize| from.checked_add(n).and_then(|to| b.get(from..to)).ok_or_else(|| e("cut short"));
            let data = if flags & (1 << i) != 0 {
                if size > stored.saturating_mul(256) || size > 1 << 30 {
                    return Err(e("not a game code file"));
                }
                if flags & 0x80 != 0 { crate::zbic::unpack(part(stored)?, size) } else { lz4(part(stored)?, size) }.ok_or_else(|| e("damaged"))?
            } else {
                part(size)?.to_vec()
            };
            if flags & 0x80 != 0 && flags & (8 << i) != 0 && crate::zbic::sha256(&data) != b[0xa0 + i * 32..0xc0 + i * 32] {
                return Err(e("damaged"));
            }
            Ok(data)
        };
        let text = segment(0)?;
        let build = b[0x40..0x60].iter().map(|c| format!("{c:02x}")).collect();
        let mut c = Code::new(build, text.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect());
        let parts: Vec<(u64, u64)> = (0..3).map(|i| (at(0x14 + 0x10 * i) as u64, at(0x18 + 0x10 * i) as u64)).collect();
        // one after the other, each on pages of its own; anything else is no layout to go by
        if parts[0].0 == 0 && parts.windows(2).all(|p| p[0].0 + p[0].1 <= p[1].0 && p[1].0 % 0x1000 == 0) {
            // yuzu nso.cpp LoadModule, fefw_build.py `nso_image_end`
            c.image_end = (parts[2].0 + parts[2].1 + at(0x3c) as u64).div_ceil(0x1000) * 0x1000;
            c.parts = parts;
            if c.parts[1].1 != 0 {
                c.data_parts = vec![segment(1)?, segment(2)?];
            }
        }
        Ok(c)
    }

    /// The build ID alone.
    pub fn build_of(p: &Path) -> Option<String> {
        let mut b = [0; 0x100];
        std::io::Read::read_exact(&mut std::fs::File::open(p).ok()?, &mut b).ok()?;
        b.starts_with(b"NSO0").then(|| b[0x40..0x60].iter().map(|c| format!("{c:02x}")).collect())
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

/// Four instructions in a row as one number.
fn four(w: &[u32]) -> u32 {
    w[..4].iter().fold(0, |h: u32, x| (h ^ x).wrapping_mul(0x9e37_79b1).rotate_left(13))
}

/// The places in `new` that look most like `a` in `old` (at least `ENOUGH` in a row), with how long the match is.
fn alike(old: &Code, a: usize, new: &Code) -> (usize, Vec<usize>) {
    let index = new.fours.get_or_init(|| {
        let mut v: Vec<(u32, u32)> = new.plain.windows(4).enumerate().map(|(i, w)| (four(w), i as u32)).collect();
        v.sort_unstable();
        v
    });
    // of ENOUGH in a row, four stand from the place on, or four end just before it
    let mut maybe = Vec::new();
    for from in [Some(a), a.checked_sub(4)].into_iter().flatten().filter(|f| f + 4 <= old.plain.len()) {
        let key = four(&old.plain[from..]);
        let first = index.partition_point(|x| x.0 < key);
        maybe.extend(index[first..].iter().take_while(|x| x.0 == key).map(|x| x.1 as usize + (a - from)));
    }
    maybe.sort_unstable();
    maybe.dedup();
    let (mut best, mut at) = (ENOUGH, Vec::new());
    for b in maybe.into_iter().filter(|b| new.plain.get(*b) == Some(&old.plain[a])) {
        let n = run(&old.plain, a, &new.plain, b);
        if n > best {
            (best, at) = (n, vec![b]);
        } else if n == best {
            at.push(b);
        }
    }
    (best, at)
}

/// Where the instruction at `addr` of `old` is in `new`. None when nothing there is alike enough, or it can't be told which place it is.
pub fn locate(old: &Code, addr: u64, new: &Code) -> Option<u64> {
    let a = old.index(addr)?;
    let guest = |b: usize| crate::code::MAIN_BASE + 4 * b as u64;
    let (_, at) = alike(old, a, new);
    // seen from the other side too: a place that is gone must not be taken for its twin
    let back = |b: usize| alike(new, b, old).1;
    if let [one] = at[..] {
        if back(one) == [a] {
            return Some(guest(one));
        }
    }
    // several are the same, there or here: the one that stands where the code around it went
    let mut shifts = Vec::new();
    for far in [256usize, 512, 1024, 2048] {
        for x in [a.checked_sub(far), Some(a + far)].into_iter().flatten().filter(|x| *x < old.words.len()) {
            let (n, y) = alike(old, x, new);
            if y.len() == 1 && n >= 2 * ENOUGH && alike(new, y[0], old).1 == [x] {
                shifts.push(y[0] as i64 - x as i64);
            }
        }
    }
    let fits: Vec<usize> = at.into_iter().filter(|b| shifts.contains(&(*b as i64 - a as i64))).collect();
    match fits[..] {
        [one] if back(one).contains(&a) => Some(guest(one)),
        _ => None,
    }
}

/// How one hook of a mod stands with the code the game will run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The instruction it hooks is the game's own, at the same address.
    Fine,
    /// These mods change the very instruction it hooks; the programs' Set up refuses that (`host::on_patched_hook`).
    Changed(Vec<String>),
    /// The hook is for another version of the game; the same place is at this address in the one played.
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
    pub verdict: Verdict,
}

/// The whole `main` a mod brings, if the game program uses it: its mod and what it holds. Notes say why one is not used.
///
/// Only ObeliskChamber uses one (game-build/release/fefw_build.py, `layered_picks` and `collect_layered`): the first by name of the mods
/// read by the emulator's rules, whatever it is for; it is left out when it is for another build. Its changed bytes are written as
/// patches, so no code moves. fefw-recomp and EmblemWeave patch main by IPS and pchtxt only.
fn whole_main<'a>(s: &'a Scan, game: &Code, used: bool, notes: &mut Vec<String>) -> Option<(&'a str, Code)> {
    let mut found = s.whole.iter().filter(|(_, f)| f.file_name().is_some_and(|n| n.eq_ignore_ascii_case("main")));
    if !used {
        notes.extend(found.map(|(m, _)| format!("{m} brings a whole main file, which this program does not use")));
        return None;
    }
    let (m, f) = found.next()?;
    notes.extend(found.map(|(o, _)| format!("{o} brings a whole main file too; only {m}'s counts, as it comes first")));
    let c = match Code::read(f) {
        Ok(c) if c.build == game.build && c.words.len() >= game.words.len() => c,
        Ok(c) if c.build == game.build => {
            notes.push(format!("{m}'s whole main file is shorter than the game's, so {m} is left out"));
            return None;
        }
        Ok(_) => {
            notes.push(format!("{m}'s whole main file is for another version of the game, so {m} is left out"));
            return None;
        }
        Err(e) => {
            notes.push(e);
            return None;
        }
    };
    // Set up writes such a file, and patches, into the main on disk
    let patched = |i: usize| {
        let o = 4 * i as u64 + 0x100;
        s.patches.iter().any(|p| crate::code::same_build(&p.build, &game.build) && covers(&p.ranges, o))
    };
    if game.words.iter().zip(&c.words).enumerate().all(|(i, (x, y))| x == y || patched(i)) {
        notes.push(format!("Set up already put {m}'s whole main file into the game's code. A hook added since then can't be checked against it"));
    }
    Some((m, c))
}

/// Whether one of a patch's (offset, length) records writes into the instruction at file offset `o`.
pub(crate) fn covers(ranges: &[(u64, u64)], o: u64) -> bool {
    ranges.iter().any(|(at, n)| *at < o + 4 && at.saturating_add(*n) > o)
}

/// Checks every hook in the mods' `.sites` files. `game`: the main the game program was set up with; `others`: mains of other
/// versions; `whole`: the program uses a mod's whole `main` (`uses_whole_files`). A mod with hooks for the game's version is
/// checked by those alone. The second list says what the player should know besides.
pub fn check(s: &Scan, game: &Code, others: &[Code], whole: bool) -> (Vec<Checked>, Vec<String>) {
    let mut notes = Vec::new();
    let whole = whole_main(s, game, whole, &mut notes);
    let same = |a: &str| crate::code::same_build(a, &game.build);
    let mut out = Vec::new();
    for st in &s.sites {
        let here = same(&st.build);
        if !here && s.sites.iter().any(|o| o.mod_name == st.mod_name && same(&o.build)) {
            continue;
        }
        // the place in the game's code
        let at = if here {
            game.index(st.addr).map(|_| st.addr).ok_or(Verdict::Gone)
        } else {
            match others.iter().find(|c| crate::code::same_build(&st.build, &c.build)) {
                Some(old) => locate(old, st.addr, game).ok_or(Verdict::Gone),
                None => Err(Verdict::OtherVersion),
            }
        };
        let verdict = at.map_or_else(|v| v, |a| {
            let i = game.index(a).unwrap();
            let mut by: Vec<String> = Vec::new();
            if let Some((m, _)) = whole.as_ref().filter(|(_, c)| c.words[i] != game.words[i]) {
                by.push(m.to_string());
            }
            // patches count from the start of the file with its 0x100-byte header; a mod's own patch gets in its hook's way too
            for p in s.patches.iter().filter(|p| same(&p.build) && covers(&p.ranges, 4 * i as u64 + 0x100)) {
                if !by.contains(&p.mod_name) {
                    by.push(p.mod_name.clone());
                }
            }
            match (by.is_empty() || s.no_hooks.contains(&st.mod_name), here) {
                (false, _) => Verdict::Changed(by),
                (true, true) => Verdict::Fine,
                (true, false) => Verdict::Moved(a),
            }
        });
        out.push(Checked { mod_name: st.mod_name.clone(), at: st.at.clone(), kind: st.kind.clone(), addr: st.addr, verdict });
    }
    if out.len() > 1 && s.sites.iter().all(|t| !same(&t.build)) {
        notes.push("Every hook here is for another game version than the one that is set up: is this the mods folder you play with?".into());
    }
    (out, notes)
}

/// The settings file of the game program in its folder.
pub(crate) fn setting(game_dir: &Path, section: &str, key: &str) -> Option<String> {
    let t = ["ObeliskChamber.ini", "fefw.ini"].iter().find_map(|f| std::fs::read(game_dir.join(f)).ok())?;
    let (mut inside, mut found) = (false, None);
    for l in String::from_utf8_lossy(&t).trim_start_matches('\u{feff}').lines() {
        // ObeliskChamber runtime/src/diag/config.cpp:199-234 and
        // fefw-recomp config.cpp:151-186. A path may contain ; or #.
        let l = l.trim();
        if l.starts_with([';', '#']) { continue }
        if let Some((s, _)) = l.strip_prefix('[').and_then(|l| l.split_once(']')) {
            inside = s.trim().eq_ignore_ascii_case(section);
        } else if let Some((_, v)) = l.split_once('=').filter(|(k, _)| inside && k.trim().eq_ignore_ascii_case(key)) {
            let value = if let Some(s) = v.trim_start().strip_prefix('"') {
                s.split_once('"').map_or_else(|| s.trim(), |(quoted, _)| quoted)
            } else {
                let cut = v.match_indices([';', '#']).find(|(i, _)| v[..*i].ends_with([' ', '\t']));
                v[..cut.map_or(v.len(), |(i, _)| i)].trim()
            };
            found = Some(value.to_string());
        }
    }
    found.filter(|v| !v.is_empty())
}

/// Whether the program puts a mod's whole code files into the game: ObeliskChamber, unless its settings say no
/// (fefw_build.py `layered_exefs`, and `layered_picks` for `[mods] patch_rules = recomp`).
pub fn uses_whole_files(game_dir: Option<&Path>) -> bool {
    let says = |k: &str| game_dir.and_then(|d| setting(d, "mods", k)).unwrap_or_default().to_lowercase();
    crate::host::kind() == crate::host::Kind::ObeliskChamber && !["0", "false", "off", "no"].contains(&says("layered_exefs").as_str()) && says("patch_rules") != "recomp"
}

/// Where `game_code` looks.
fn game_mains(game_dir: &Path) -> Vec<PathBuf> {
    let named = |k: &str| setting(game_dir, "fs", k).map(|v| game_dir.join(v));
    let (main, exefs) = (named("main"), named("exefs"));
    [main, exefs.map(|e| e.join("main")), Some(game_dir.join("exefs/main")), Some(game_dir.join("game/dump/exefs/main"))].into_iter().flatten().collect()
}

/// Where the game's own `main` may be, for `codefix::Original::find`: beside the player's own game files (an update's first), then a copy without mods
/// that Set up made (`build/exefs_base`; it takes it away when it is done), then the one the recomp runs.
pub fn own_mains(romfs: &[PathBuf], game_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = romfs.iter().filter_map(|r| Some(r.parent()?.join("exefs/main"))).collect();
    // (the other recomps patch the file they run and keep no list of it)
    if let Some(d) = game_dir.filter(|_| crate::host::kind() == crate::host::Kind::ObeliskChamber) {
        v.push(d.join("build/exefs_base/main"));
        v.extend(game_mains(d));
    }
    v
}

/// The game version a recomp is set up with.
pub fn running_build(game_dir: &Path) -> Option<String> {
    game_mains(game_dir).iter().find_map(|p| Code::build_of(p))
}

/// The game's `main` that a recomp runs, from the folder of its exe: the one its settings file names ([fs] main, else [fs] exefs), else
/// where Set up unpacks it. The first that can be read; None when there is none at all.
pub fn game_code(game_dir: &Path) -> Result<Option<(PathBuf, Code)>, String> {
    let mut why = None;
    for p in game_mains(game_dir).into_iter().filter(|p| p.is_file()) {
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
        // the first copy is taken out, or changed a little: never the other copy
        let mut gone = old.words.clone();
        gone.splice(3000..3200, []);
        assert_eq!(locate(&old, addr(3100), &Code::new("b".repeat(64), gone)), None);
        let mut bit = old.words.clone();
        bit[3110] ^= 1;
        assert_ne!(locate(&old, addr(3100), &Code::new("b".repeat(64), bit)), Some(addr(6100)));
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
        let patch = |m: &str, i: u64| PatchFile { mod_name: m.into(), file: String::new(), path: PathBuf::new(), build: a.clone(), ranges: vec![(0x100 + 4 * i + 2, 1)] };
        s.patches = vec![patch("patcher", 2000), patch("one", 1000)];
        let (r, notes) = check(&s, &game, &[old], true);
        assert!(notes.is_empty());
        let by = Verdict::Changed(vec!["patcher".into()]);
        let own = Verdict::Changed(vec!["one".into()]);
        let want = [own.clone(), by.clone(), Verdict::Gone, own.clone(), own, by, Verdict::Gone, Verdict::OtherVersion];
        assert_eq!(r.iter().map(|c| c.verdict.clone()).collect::<Vec<_>>(), want);
        s.patches.clear();
        assert_eq!(check(&s, &game, &[code('d', 9)], true).0[4].verdict, Verdict::OtherVersion);
        s.sites.retain(|x| x.mod_name.starts_with("old"));
        let mut w = game.words.clone();
        w.splice(50..50, vec![0xd503_201f; 8]);
        let (r, notes) = check(&s, &game, &[Code::new(b, w)], true);
        assert_eq!(r[0].verdict, Verdict::Moved(addr(1000)));
        assert!(notes[0].contains("another game version"));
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
        for m in ["big", "later", "hook"] {
            std::fs::create_dir_all(root.join(m).join("exefs")).unwrap();
        }
        let game = Code::new("aa".repeat(32), code('a', 4000).words);
        let mut w = game.words.clone();
        w[3000] = 0xd503_201f;
        std::fs::write(root.join("big/exefs/main"), file(0xaa, &w, true)).unwrap();
        std::fs::write(root.join("later/exefs/Main"), file(0xaa, &[7; 4000], false)).unwrap();
        std::fs::write(root.join("later/exefs/sdk"), file(0xcc, &w, false)).unwrap();
        std::fs::write(root.join("hook/exefs/x.sites"), format!("@nsobid {}\ninline {:#x}\ninline {:#x}\n", "AA".repeat(20), addr(1000), addr(3000))).unwrap();
        let s = crate::code::scan(&root);
        assert_eq!(s.whole.len(), 3);
        let verdicts = |s: &Scan, g: &Code, used: bool| {
            let (r, notes) = check(s, g, &[], used);
            (r.into_iter().map(|c| c.verdict).collect::<Vec<_>>(), notes)
        };
        let (v, notes) = verdicts(&s, &game, true);
        assert_eq!(v, [Verdict::Fine, Verdict::Changed(vec!["big".into()])]);
        assert!(notes.len() == 1 && notes[0].starts_with("later "), "{notes:?}");
        // a program that takes no whole files
        let (v, notes) = verdicts(&s, &game, false);
        assert_eq!((v, notes.len()), (vec![Verdict::Fine; 2], 2));
        // Set up already wrote it into the game's main
        assert!(verdicts(&s, &Code::new(game.build.clone(), w.clone()), true).1.iter().any(|n| n.contains("already put")));
        // the first one counts even when it is for another version: then none is used
        std::fs::write(root.join("big/exefs/main"), file(0xbb, &w, true)).unwrap();
        let (v, notes) = verdicts(&s, &game, true);
        assert_eq!((v, notes.len()), (vec![Verdict::Fine; 2], 2));
        // switched off in mod.ini: its files are out, the hooks of a mod stay
        std::fs::write(root.join("big/mod.ini"), "exefs = off\n").unwrap();
        std::fs::write(root.join("hook/mod.ini"), "exefs = off\n").unwrap();
        let off = crate::code::scan(&root);
        assert_eq!((off.whole.len(), off.sites.len()), (2, 2));

        let mut bad = file(0xaa, &w, true);
        bad.truncate(5000);
        std::fs::write(root.join("big/exefs/main"), &bad).unwrap();
        assert_eq!(verdicts(&s, &game, true).1.len(), 2);
        bad[0xc] = 0x81;
        std::fs::write(root.join("big/exefs/main"), &bad).unwrap();
        assert!(Code::read(&root.join("big/exefs/main")).err().unwrap().contains("cut short"));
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
        assert!(uses_whole_files(Some(&root)));
        std::fs::write(root.join("ObeliskChamber.ini"), "[mods]\nlayered_exefs = Off\n").unwrap();
        assert!(!uses_whole_files(Some(&root)));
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
