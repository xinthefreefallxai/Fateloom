//! dev: codepairs <main> <mods folder> [part of n: k/n]
//!      codepairs <main> <mods folder> together <new folder>   (as many of the mods at once as Fateloom can settle, one version of each)
//! Settles every two code mods that clash, for each program and with either mod picked, and checks what the program would then build
//! by reading the files again the way that program does, without the code that made them. A mod folder's name starts with its
//! GameBanana number and `_`; two versions of one mod are no pair.
use fateloom::codefix::{plan, write, Original, Picks, Winner, OFF};
use fateloom::host::{set, Host, Kind};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
const BASE: u64 = 0x7100000000;
type Recs = Vec<(u64, Vec<u8>)>;

fn ips(b: &[u8]) -> Option<Recs> {
    let wide = if b.starts_with(b"IPS32") { 4 } else if b.starts_with(b"PATCH") { 3 } else { return None };
    let end: &[u8] = if wide == 4 { b"EEOF" } else { b"EOF" };
    let (mut p, mut out) = (5, Vec::new());
    while b.get(p..p + end.len())? != end {
        let o = b.get(p..p + wide)?.iter().fold(0u64, |a, x| a << 8 | *x as u64);
        let n = u16::from_be_bytes([*b.get(p + wide)?, *b.get(p + wide + 1)?]) as usize;
        p += wide + 2;
        if n == 0 {
            out.push((o, vec![*b.get(p + 2)?; u16::from_be_bytes([b[p], b[p + 1]]) as usize]));
            p += 3;
        } else {
            out.push((o, b.get(p..p + n)?.to_vec()));
            p += n;
        }
    }
    Some(out)
}
/// (build, records); plain hex lines only
fn pchtxt(t: &str, kind: Kind) -> Option<(String, Recs)> {
    let (mut id, mut on, mut shift, mut out) = (String::new(), kind == Kind::EmblemWeave, 0i64, Vec::new());
    for l in t.trim_start_matches('\u{feff}').lines() {
        let l = l.split("//").next().unwrap().split('/').next().unwrap().trim();
        let low = l.to_lowercase();
        if let Some(x) = low.strip_prefix("@nsobid-") { id = x.trim().into(); continue }
        if low == "@stop" { break }
        if low == "@enabled" { on = true; continue }
        if low == "@disabled" { on = false; continue }
        if low.starts_with("@little") { return None }
        if low.starts_with("@flag") {
            let v: Vec<&str> = low.split_whitespace().collect();
            if v.len() > 2 && v[1] == "offset_shift" { shift = v[2].strip_prefix("0x").map_or_else(|| v[2].parse().ok(), |h| i64::from_str_radix(h, 16).ok())? }
            continue;
        }
        let v: Vec<&str> = l.split_whitespace().collect();
        if !on || v.len() < 2 || v[0].len() != 8 || low.starts_with('@') { continue }
        let Ok(a) = i64::from_str_radix(v[0], 16) else { continue };
        let hex = v[1..].concat();
        if hex.len() % 2 != 0 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) { return None }
        out.push(((a + shift) as u64, (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect()));
    }
    Some((id, out))
}
fn below(d: &Path, deep: bool, out: &mut Vec<PathBuf>) {
    let mut v: Vec<PathBuf> = fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect();
    v.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    for p in v { if p.is_dir() { if deep { below(&p, deep, out) } } else { out.push(p) } }
}
/// every patch file of a mod for this build as the program reads it
fn patches(m: &Path, build: &str, kind: Kind) -> Option<Vec<(PathBuf, BTreeMap<u64, u8>)>> {
    let mut files = Vec::new();
    below(&m.join("exefs"), matches!(kind, Kind::EmblemWeave | Kind::ObeliskChamber), &mut files);
    let mut out = Vec::new();
    for f in files {
        let name = f.file_name().unwrap().to_string_lossy().to_lowercase();
        let of = |id: &str| id.len() >= 16 && id.chars().all(|c| c.is_ascii_hexdigit()) && format!("{id:0<64}") == build;
        let recs = if name.ends_with(".ips") || (name.ends_with(".ips32") && matches!(kind, Kind::EmblemWeave | Kind::ObeliskChamber)) {
            let stem = f.file_name().unwrap().to_string_lossy().split('.').next().unwrap().to_string();
            if !of(&stem.to_lowercase()) || kind == Kind::YuzuFamily && stem != stem.to_uppercase() { continue }
            ips(&fs::read(&f).ok()?)?
        } else if name.ends_with(".pchtxt") {
            let (id, r) = pchtxt(&String::from_utf8_lossy(&fs::read(&f).ok()?), kind)?;
            if !of(&id) { continue }
            r
        } else { continue };
        out.push((f, recs.iter().flat_map(|(o, d)| d.iter().enumerate().map(move |(k, b)| (BASE + o + k as u64 - 0x100, *b))).collect()));
    }
    Some(out)
}
/// what the program builds from the mods, or why it stops
fn build(root: &Path, id: &str, kind: Kind, hooks: &BTreeSet<u64>, free: &[(u64, u64)]) -> Result<BTreeMap<u64, u8>, String> {
    let mut mods: Vec<PathBuf> = Vec::new();
    fn find(d: &Path, n: u32, out: &mut Vec<PathBuf>) {
        for p in fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
            if p.join("exefs").is_dir() { out.push(p) } else if n > 1 { find(&p, n - 1, out) }
        }
    }
    find(root, if kind == Kind::YuzuFamily { 1 } else { 4 }, &mut mods);
    let key = |p: &PathBuf| { let t = p.strip_prefix(root).unwrap().to_string_lossy().into_owned(); if kind == Kind::YuzuFamily { t } else { t.to_lowercase() } };
    mods.sort_by_key(key);
    let is_free = |a: u64| free.iter().any(|(f, t)| (*f..*t).contains(&a));
    let (mut out, mut own): (BTreeMap<u64, u8>, BTreeMap<u64, PathBuf>) = Default::default();
    for m in &mods {
        let files = patches(m, id, kind).ok_or("a file can't be read")?;
        let bad = files.iter().any(|(_, b)| b.keys().any(|a| hooks.contains(&(a & !3)))) || files.iter().any(|(_, b)| b.keys().any(|a| is_free(*a) && own.get(a).is_some_and(|o| !o.starts_with(m))));
        if bad && kind == Kind::ObeliskChamber { continue } // left out whole
        for (f, b) in files {
            for (a, x) in b {
                if kind == Kind::FefwRecomp && hooks.contains(&(a & !3)) { return Err(format!("a patch on the hook at 0x{a:x}")) }
                if kind == Kind::FefwRecomp && is_free(a) && own.get(&a).is_some_and(|o| *o != f) { return Err(format!("two files add code at 0x{a:x}")) }
                if kind == Kind::EmblemWeave && (out.get(&a).is_some_and(|w| *w != x) || hooks.contains(&(a & !3))) { return Err(format!("different bytes, or a hook, at 0x{a:x}")) }
                if kind == Kind::YuzuFamily && is_free(a) && out.get(&a).is_some_and(|w| *w != x) && own.get(&a).is_some_and(|o| !o.starts_with(m)) { return Err(format!("another mod's added code at 0x{a:x} is overwritten")) }
                out.insert(a, x);
                own.insert(a, f.clone());
            }
        }
    }
    Ok(out)
}
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let main = Path::new(&a[0]);
    let (k, n) = a.get(2).and_then(|t| t.split_once('/')).map_or((0, 1), |(k, n)| (k.parse().unwrap(), n.parse::<usize>().unwrap()));
    let from = PathBuf::from(&a[1]);
    let game = Original::new(fateloom::movehook::Code::read(main).unwrap());
    let id = fateloom::code::norm_build(&fateloom::movehook::Code::build_of(main).unwrap()).unwrap();
    let raw = fateloom::movehook::Code::read(main).unwrap();
    let words = &raw.words;
    let own = |a: u64| raw.index(a).map(|i| words[i]);
    let free: Vec<(u64, u64)> = raw.parts.windows(2).map(|w| (BASE + w[0].0 + w[0].1, BASE + w[1].0)).collect();
    set(Host { kind: Kind::ObeliskChamber, ..Default::default() });
    let s = fateloom::code::scan(&from);
    struct M { name: String, bytes: BTreeMap<u64, u8>, hooks: BTreeSet<u64> }
    let mods: Vec<M> = s.mods.iter().map(|m| M {
        name: m.clone(),
        bytes: patches(&from.join(m), &id, Kind::YuzuFamily).unwrap_or_default().into_iter().flat_map(|x| x.1).collect(),
        hooks: s.sites.iter().filter(|t| t.mod_name == *m && t.build == id).map(|t| t.addr).collect(),
    }).filter(|m| !m.bytes.is_empty() || !m.hooks.is_empty()).collect();
    let group = |m: &str| m.split('_').next().unwrap().to_string();
    let copy = |m: &str, tmp: &Path| {
        let mut f = Vec::new();
        below(&from.join(m).join("exefs"), true, &mut f);
        for p in f.iter().filter(|p| ["ips", "ips32", "pchtxt", "sites"].iter().any(|e| p.extension().is_some_and(|x| x.eq_ignore_ascii_case(e)))) {
            let to = tmp.join(m).join(p.strip_prefix(from.join(m)).unwrap());
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::copy(p, to).unwrap();
        }
    };
    if a.get(2).is_some_and(|t| t == "together") {
        for kind in [Kind::ObeliskChamber, Kind::FefwRecomp, Kind::EmblemWeave, Kind::YuzuFamily] {
            set(Host { kind, ..Default::default() });
            let root = Path::new(&a[3]).join(format!("{kind:?}")).join("mods");
            // the program's own hook places: "<kind> <address> ..." lines
            let ours: Vec<(u64, String, String)> = std::env::var(format!("SITES_{kind:?}")).ok().and_then(|f| fs::read_to_string(f).ok()).map(|t| t.lines().filter_map(|l| {
                let v: Vec<&str> = l.split('#').next()?.split_whitespace().collect();
                Some((u64::from_str_radix(v.get(1)?.strip_prefix("0x").unwrap_or(v[1]), 16).ok()?, v[0].to_string(), String::new())).filter(|x| x.1 != "noinline")
            }).collect()).unwrap_or_default();
            fs::create_dir_all(&root).unwrap();
            let look = |picks: &Picks| {
                let s = fateloom::code::scan(&root);
                let p = plan(&s, &root, &ours, Some(&id), Some(&game), picks);
                (s, p)
            };
            let mut inside: Vec<&str> = Vec::new();
            for m in mods.iter().rev() {
                if inside.iter().any(|x| group(x) == group(&m.name)) { continue }
                copy(&m.name, &root);
                let (_, p) = look(&Picks::default());
                let own = ours.iter().find(|o| mods.iter().any(|x| x.name == m.name && (0..4).any(|i| x.bytes.contains_key(&(o.0 + i))))).map(|o| format!("it changes what the program itself hooks (0x{:x})", o.0));
                let own = own.or(m.bytes.keys().filter(|a| kind == Kind::FefwRecomp && **a % 4 == 0 && **a < free[0].0).find(|a| {
                    let w = (0..4).filter_map(|i| m.bytes.get(&(*a + i))).rev().fold(0u32, |w, b| w << 8 | *b as u32);
                    let to = **a as i64 + (((w & 0x3ff_ffff) << 6) as i32 >> 4) as i64;
                    w & 0x7c00_0000 == 0x1400_0000 && !(BASE as i64..free[0].1 as i64).contains(&to)
                }).map(|a| format!("it jumps into another code file at 0x{a:x}")));
                let why = own.or(p.fixes.iter().find_map(|f| f.blocked.clone())).or(p.unseen.clone()).or(p.odd.values().next().cloned()).or(p.clashes.iter().find(|c| c.mods.iter().any(|m| c.no.contains_key(m))).map(|_| "a clash without a winner".into()));
                if let Some(why) = why {
                    println!("{kind:?}: without {}: {why}", m.name);
                    fs::remove_dir_all(root.join(&m.name)).unwrap();
                } else { inside.push(&m.name) }
            }
            let mut picks = Picks::default();
            for (i, c) in look(&picks).1.clashes.iter().enumerate() { picks.clashes.insert(c.at, (c.end, c.mods[i % c.mods.len()].clone())); }
            let (s, p) = look(&picks);
            println!("{kind:?}: {} mods, {} fixes, {} clashes, {:?}", inside.len(), p.fixes.len(), p.clashes.len(), write(&s, &root, &p));
            println!("{kind:?}: again {:?}", { let (s, p) = look(&fateloom::codefix::saved_picks(&root)); fateloom::codefix::state(&s, &root, &p) });
            let hooks: BTreeSet<u64> = mods.iter().filter(|m| inside.contains(&m.name.as_str()) && kind != Kind::YuzuFamily).flat_map(|m| m.hooks.clone()).collect();
            println!("{kind:?}: builds {:?}", build(&root, &id, kind, &hooks, &free).map(|b| b.len()));
            let mut t = String::new();
            for c in &p.clashes { t += &format!("clash\t{:x}\t{:x}\t{}\n", c.at, c.end, c.winner.as_deref().unwrap_or("-")); }
            for f in &p.fixes { t += &format!("fix\t{}\t{}\t{}\n", f.mod_name, f.moved.is_some(), f.spots.keys().map(|a| format!("{a:x}")).collect::<Vec<_>>().join(" ")); }
            fs::write(root.with_file_name("plan.txt"), t).unwrap();
        }
        return;
    }
    let mut pairs = Vec::new();
    for (i, x) in mods.iter().enumerate() {
        for y in &mods[i + 1..] {
            let w = |m: &M| m.bytes.keys().map(|a| a & !3).collect::<BTreeSet<u64>>();
            let (wx, wy) = (w(x), w(y));
            if group(&x.name) != group(&y.name) && (wx.intersection(&wy).next().is_some() || wx.intersection(&y.hooks).next().is_some() || wy.intersection(&x.hooks).next().is_some()) { pairs.push((x, y)) }
        }
    }
    if k == 0 { println!("{} mods for this version, {} pairs that touch", mods.len(), pairs.len()) }
    let tmp = std::env::temp_dir().join(format!("codepairs_{}", std::process::id()));
    let mut sum: BTreeMap<String, u32> = BTreeMap::new();
    for (x, y) in pairs.iter().skip(k).step_by(n) {
        for kind in [Kind::ObeliskChamber, Kind::FefwRecomp, Kind::EmblemWeave, Kind::YuzuFamily] {
            for first in [true, false] {
                let _ = fs::remove_dir_all(&tmp);
                copy(&x.name, &tmp);
                copy(&y.name, &tmp);
                set(Host { kind, ..Default::default() });
                let hooks: BTreeSet<u64> = if kind == Kind::YuzuFamily { BTreeSet::new() } else { x.hooks.union(&y.hooks).copied().collect() };
                let before = build(&tmp, &id, kind, &hooks, &free);
                let mut picks = Picks::default();
                let s = fateloom::code::scan(&tmp);
                let p = plan(&s, &tmp, &[], Some(&id), Some(&game), &picks);
                let (w, l) = if first { (x, y) } else { (y, x) };
                for c in &p.clashes { picks.clashes.insert(c.at, (c.end, w.name.clone())); }
                for f in &p.fixes { for (at, t) in &f.spots { let want = if f.mod_name == w.name { Winner::Patch } else { Winner::Hook }; if t.can(want) { picks.spots.insert((f.mod_name.clone(), *at), want); } } }
                let p = plan(&s, &tmp, &[], Some(&id), Some(&game), &picks);
                let tag = |r: &str| format!("{kind:?}: {r}");
                let why = p.fixes.iter().find_map(|f| f.blocked.clone().map(|b| format!("{}: {b}", f.mod_name))).or(p.unseen.clone()).or(p.odd.iter().next().map(|(m, w)| format!("{m}: {w}")));
                if a.len() > 3 { for m in p.odd.keys() { let v = &mods.iter().find(|x| x.name == *m).unwrap().bytes; let out: Vec<u64> = v.keys().copied().filter(|a| *a >= free[0].0).collect(); println!("ODD {m}: {} bytes behind the code, first 0x{:x}, last 0x{:x}, free {free:x?} text {:x?}", out.len(), out.first().unwrap_or(&0), out.last().unwrap_or(&0), raw.parts) } }
                let mut fail = |t: String| { *sum.entry(tag("WRONG")).or_default() += 1; println!("WRONG {kind:?} {} + {} ({} wins): {t}", x.name, y.name, w.name) };
                if let Some(why) = why {
                    *sum.entry(tag(&format!("can't: {}", why.split_once(": ").map_or("", |x| x.1).split("adds code in the same free space, and ").last().unwrap_or("").chars().take(110).collect::<String>()))).or_default() += 1;
                    if first { println!("CANT {kind:?} {} + {}: {why}", x.name, y.name) }
                    continue;
                }
                if let Err(e) = write(&s, &tmp, &p) {
                    *sum.entry(tag(&format!("not written: {}", e.chars().take(90).collect::<String>()))).or_default() += 1;
                    println!("NOT {kind:?} {} + {}: {e}", x.name, y.name);
                    continue;
                }
                let got = match build(&tmp, &id, kind, &hooks, &free) { Ok(b) => b, Err(e) => { fail(format!("still stops: {e}")); continue } };
                let now = |b: &BTreeMap<u64, u8>, a: u64| -> Option<u32> { let o = own(a); let v: Vec<u8> = (0..4).map(|i| b.get(&(a + i)).copied().or(o.map(|w| w.to_le_bytes()[i as usize]))).collect::<Option<_>>()?; Some(u32::from_le_bytes(v.try_into().unwrap())) };
                let clash = |a: u64| p.clashes.iter().any(|c| (c.at..c.end).contains(&a));
                let spot = |a: u64| p.fixes.iter().any(|f| f.spots.keys().any(|s| (s - 4..s + 4).contains(&a)));
                let text = BASE + 4 * words.len() as u64;
                let mut wrong = Vec::new();
                for (m, other) in [(w, l), (l, w)] {
                    let moved = p.fixes.iter().any(|f| f.mod_name == m.name && f.moved.is_some());
                    for (a, b) in &m.bytes {
                        let hook = other.hooks.contains(&(a & !3)) || m.hooks.contains(&(a & !3));
                        if clash(*a) || spot(*a) || hook && kind != Kind::YuzuFamily || moved { continue }
                        if got.get(a) != Some(b) { wrong.push(format!("0x{a:x} of {} is missing", m.name)) }
                    }
                    if moved {
                        // the same instructions, only with other distances
                        for a in m.bytes.keys().map(|a| a & !3).filter(|a| *a < free[0].0 && !clash(*a) && !spot(*a)).collect::<BTreeSet<_>>() {
                            let (o, g) = (now(&m.bytes, a), now(&got, a));
                            let kind_of = |w: u32| if w >> 26 & 0x1f == 5 { w >> 26 } else if w >> 24 & 0x1f == 0x10 { w & 0x9f00_001f } else if w & 0x3b00_0000 == 0x1800_0000 || w & 0xff00_0000 == 0x5400_0000 || w & 0x7e00_0000 == 0x3400_0000 { w & 0xff00_001f } else { w };
                            if o.map(kind_of) != g.map(kind_of) { wrong.push(format!("0x{a:x} of {} (moved) differs", m.name)) }
                        }
                    }
                }
                for c in &p.clashes {
                    for a in (c.at..c.end).step_by(4).filter(|a| *a < text && !spot(*a)) {
                        let moved = p.fixes.iter().any(|f| f.mod_name == w.name && f.moved.is_some());
                        if !moved && now(&got, a) != now(&w.bytes, a) { wrong.push(format!("0x{a:x} is not {}'s", w.name)) }
                    }
                }
                let touched: BTreeSet<u64> = x.bytes.keys().chain(y.bytes.keys()).copied().collect();
                let extra = got.iter().filter(|(a, b)| !touched.contains(a) && **a < free[0].0 && !spot(**a) && !clash(**a) && own(**a & !3).is_none_or(|o| o.to_le_bytes()[(**a & 3) as usize] != **b)).count();
                if extra > 0 { wrong.push(format!("{extra} bytes nobody wrote")) }
                if wrong.is_empty() {
                    *sum.entry(tag(match (&before, p.clashes.is_empty() && p.fixes.is_empty()) { (_, true) => "nothing to do", (Err(_), _) => "right (it stopped before)", _ => "right" })).or_default() += 1;
                    let t = p.fixes.iter().map(|f| if f.moved.is_some() { "moved code" } else if !f.spots.is_empty() { "patch on hook" } else { "gives way" }).chain(p.clashes.iter().map(|_| "same code")).collect::<BTreeSet<_>>();
                    for t in t { *sum.entry(tag(&format!("  with {t}"))).or_default() += 1; }
                } else { fail(format!("{} places, {}", wrong.len(), wrong[0])) }
                // and back: the mods' files as they were
                fateloom::codefix::remove_all(&tmp).unwrap();
                let mut f = Vec::new();
                below(&tmp, true, &mut f);
                if f.iter().any(|p| p.to_string_lossy().ends_with(OFF)) { println!("WRONG a file stayed off") }
            }
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    for (k, n) in sum { println!("SUM {n} {k}") }
}
