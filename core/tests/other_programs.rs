//! Code patches that clash, on the programs that don't leave a clashing mod out by themselves. One test, in a process of its own:
//! which program it is counts for the whole process.
use fateloom::codefix::{plan, remove_all, saved_picks, state, write, Original, Picks, State, Winner, FOLDER, LAST};
use fateloom::host::{set, Host, Kind};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const ID: &str = "ABABABABABABABABABABABABABABABABABABABAB";
const BASE: u64 = 0x7100000000;
const PLAIN: u32 = 0x9100_0400;

fn ips(recs: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut b = b"PATCH".to_vec();
    for (o, d) in recs {
        b.extend(&o.to_be_bytes()[1..]);
        b.extend((d.len() as u16).to_be_bytes());
        b.extend(d);
    }
    b.extend(b"EOF");
    b
}

/// A `main` with 0xf00 instructions that only add to a register: 0x400 bytes are free behind them.
fn game(dir: &Path, words: u32) -> PathBuf {
    let text = PLAIN.to_le_bytes().repeat(words as usize);
    let mut f = vec![0u8; 0x100];
    f[..4].copy_from_slice(b"NSO0");
    f[0x10..0x14].copy_from_slice(&0x100u32.to_le_bytes());
    for at in [0x18, 0x60] {
        f[at..at + 4].copy_from_slice(&(text.len() as u32).to_le_bytes());
    }
    f[0x40..0x54].fill(0xab);
    f.extend(text);
    let p = dir.join("dump/exefs/main");
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, f).unwrap();
    p
}

/// What the program ends up with, read the way it reads the files: `strict` = different bytes are refused (EmblemWeave).
fn built(root: &Path, strict: bool, hooks: &[u64]) -> BTreeMap<u64, u8> {
    let mut mods: Vec<PathBuf> = fs::read_dir(root).unwrap().flatten().map(|e| e.path()).collect();
    mods.sort_by_key(|p| p.file_name().unwrap().to_string_lossy().to_lowercase());
    let mut out = BTreeMap::new();
    let mut gap: BTreeMap<u64, PathBuf> = BTreeMap::new();
    for m in mods {
        let mut files: Vec<PathBuf> = fs::read_dir(m.join("exefs")).into_iter().flatten().flatten().map(|e| e.path()).collect();
        files.sort();
        for f in files.iter().filter(|f| f.extension().is_some_and(|e| e == "ips")) {
            // Eden compares it with capital letters
            assert_eq!(f.file_stem().unwrap().to_string_lossy(), ID);
            let b = fs::read(f).unwrap();
            let wide = if b.starts_with(b"IPS32") { 4 } else { 3 };
            let mut p = 5;
            for (o, n) in fateloom::code::parse_ips(&b).unwrap() {
                p += wide + 2;
                for (k, x) in b[p..p + n as usize].iter().enumerate() {
                    let a = BASE + o + k as u64 - 0x100;
                    assert!(!hooks.contains(&(a & !3)), "Set up stops: 0x{a:x} is hooked");
                    let was = out.insert(a, *x);
                    assert!(!strict || was.is_none_or(|w| w == *x), "refused: two mods differ at 0x{a:x}");
                    if a >= BASE + 0x3c00 {
                        let g = gap.insert(a, f.clone());
                        assert!(g.is_none_or(|g| g == *f), "two mods add code at 0x{a:x}");
                    }
                }
                p += n as usize;
            }
        }
    }
    out
}

fn word(b: &BTreeMap<u64, u8>, a: u64) -> Option<u32> {
    Some(u32::from_le_bytes([*b.get(&a)?, *b.get(&(a + 1))?, *b.get(&(a + 2))?, *b.get(&(a + 3))?]))
}

#[test]
fn every_program() {
    let dir = std::env::temp_dir().join(format!("fateloom_programs_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let main = game(&dir, 0xf00);
    let root = dir.join("mods");
    let put = |m: &str, recs: &[(u32, Vec<u8>)]| {
        fs::create_dir_all(root.join(m).join("exefs")).unwrap();
        fs::write(root.join(m).join(format!("exefs/{ID}.ips")), ips(recs)).unwrap();
    };
    let w = |v: &[u32]| -> Vec<u8> { v.iter().flat_map(|w| w.to_le_bytes()).collect() };
    let bl = |from: u64, to: u64| 0x9400_0000 | ((to as i64 - from as i64) / 4) as u32 & 0x3ff_ffff;
    let look = |picks: &Picks| {
        let s = fateloom::code::scan(&root);
        let g = Original::find(&[main.clone()], None, &s, &root);
        let mut all = saved_picks(&root);
        all.extend(picks);
        let p = plan(&s, &root, &[], None, g.as_ref(), &all);
        (s, p)
    };
    for kind in [Kind::FefwRecomp, Kind::EmblemWeave, Kind::YuzuFamily] {
        set(Host { kind, ..Default::default() });
        let strict = kind == Kind::EmblemWeave;
        let hooked = if kind == Kind::YuzuFamily { vec![] } else { vec![BASE + 0x1000] };
        // A and B change one place in two ways and each something else; H hooks a place A patches
        put("A", &[(0x1100, w(&[1])), (0x2100, w(&[2, 3])), (0x2900, w(&[4]))]);
        put("B", &[(0x2104, w(&[5, 6])), (0x2a00, w(&[7]))]);
        put("H", &[(0x2b00, w(&[8]))]);
        fs::write(root.join("H/exefs/h.sites"), format!("@nsobid {ID}\ninline 0x7100001000\n")).unwrap();
        let own = fs::read(root.join(format!("A/exefs/{ID}.ips"))).unwrap();
        let mut picks = Picks::default();
        let (_, p) = look(&picks);
        assert_eq!(p.clashes.len(), 1, "{kind:?}");
        let c = &p.clashes[0];
        for win in ["A", "B"] {
            picks.clashes.insert(c.at, (c.end, win.into()));
            let (s, p) = look(&picks);
            assert_ne!(state(&s, &root, &p), Ok(State::Current));
            assert_eq!(write(&s, &root, &p), Ok(State::Current));
            let got = built(&root, strict, &hooked);
            let here: Vec<Option<u32>> = (0..3).map(|k| word(&got, BASE + 0x2000 + 4 * k)).collect();
            let nop = Some(PLAIN);
            match (win, strict) {
                ("A", false) => assert_eq!(here, [Some(2), Some(3), nop]),
                ("A", true) => assert_eq!(here, [Some(2), Some(3), None]),
                (_, false) => assert_eq!(here, [nop, Some(5), Some(6)]),
                (_, true) => assert_eq!(here, [None, Some(5), Some(6)]),
            }
            // everything else of both stays
            assert_eq!([0x2800, 0x2900, 0x2a00].map(|a| word(&got, BASE + a)), [Some(4), Some(7), Some(8)]);
            assert_eq!(word(&got, BASE + 0x1000), if hooked.is_empty() { Some(1) } else { None });
            // the next look finds the same mods, with their files off, and nothing to do; the picks are remembered
            let (s, p) = look(&Picks::default());
            assert_eq!(state(&s, &root, &p), Ok(State::Current), "{kind:?} {win}");
            assert_eq!(p.clashes[0].pick.as_deref(), Some(win));
        }
        assert_eq!(root.join(LAST).exists(), !strict);
        // a mod that was updated: its new file counts, the one switched off is a leftover
        if kind != Kind::YuzuFamily {
            assert!(!root.join(format!("A/exefs/{ID}.ips")).exists());
            put("A", &[(0x1100, w(&[1])), (0x2100, w(&[2, 3])), (0x2900, w(&[9]))]);
            let (s, p) = look(&Picks::default());
            assert_eq!(state(&s, &root, &p), Ok(State::Outdated));
            write(&s, &root, &p).unwrap();
            assert_eq!(word(&built(&root, strict, &hooked), BASE + 0x2800), Some(9));
            // the older file is still there
            assert_eq!(fs::read(root.join(format!("A/exefs/{ID}.ips.fateloom-off.old1"))).unwrap(), own);
        }
        // with the folder gone by hand, the mods' files come back
        fs::remove_dir_all(root.join(FOLDER)).or_else(|e| if kind == Kind::YuzuFamily { Ok(()) } else { Err(e) }).unwrap();
        assert_eq!(remove_all(&root), Ok(true));
        assert!(root.join(format!("A/exefs/{ID}.ips")).exists() && !root.join(FOLDER).exists() && !root.join(LAST).exists());
        if kind == Kind::YuzuFamily {
            assert_eq!(fs::read(root.join(format!("A/exefs/{ID}.ips"))).unwrap(), own);
        }
        fs::remove_dir_all(&root).unwrap();

        // the patch wins at the hook, by a way around it
        put("A", &[(0x1100, w(&[0x5280_0020])), (0x2900, w(&[4]))]);
        put("H", &[]);
        fs::write(root.join("H/exefs/h.sites"), format!("@nsobid {ID}\nmidhook 0x7100001000\n")).unwrap();
        let mut picks = Picks::default();
        picks.spots.insert(("A".into(), BASE + 0x1000), Winner::Patch);
        let (s, p) = look(&picks);
        match kind {
            Kind::YuzuFamily => assert!(p.fixes.is_empty()),
            Kind::EmblemWeave => assert!(p.fixes[0].spots[&(BASE + 0x1000)].no_patch.is_some() && write(&s, &root, &p).is_err()),
            _ => {
                assert_eq!(write(&s, &root, &p), Ok(State::Current));
                let got = built(&root, strict, &hooked);
                let to = BASE + 0xffc + 4 * (word(&got, BASE + 0xffc).unwrap() & 0x3ff_ffff) as u64;
                assert_eq!((word(&got, to), word(&got, to + 4), word(&got, BASE + 0x1000)), (Some(PLAIN), Some(0x5280_0020), None));
                assert_eq!(word(&got, BASE + 0x2800), Some(4));
            }
        }
        remove_all(&root).unwrap();
        fs::remove_dir_all(&root).unwrap();

        // both add code behind the game's
        let free = BASE + 0x3c00;
        put("A", &[(0x1200, w(&[bl(BASE + 0x1100, free)])), (0x3d00, w(&[0x5280_0020, 0xd65f_03c0]))]);
        put("B", &[(0x1300, w(&[bl(BASE + 0x1200, free)])), (0x3d00, w(&[0x5280_0040, 0xd65f_03c0]))]);
        let (s, p) = look(&Picks::default());
        if strict {
            assert!(p.fixes.is_empty());
        } else {
            assert!(p.fixes.len() == 1 && p.fixes[0].blocked.is_none());
            assert_eq!(write(&s, &root, &p), Ok(State::Current));
            let got = built(&root, strict, &[]);
            let to = |at: u64| at + 4 * (word(&got, at).unwrap() & 0x3ff_ffff) as u64;
            assert_eq!((word(&got, to(BASE + 0x1100)), word(&got, to(BASE + 0x1200))), (Some(0x5280_0020), Some(0x5280_0040)));
        }
        remove_all(&root).unwrap();
        // B's code can't be followed (it finds its place by the page): A's goes instead
        put("B", &[(0x1300, w(&[bl(BASE + 0x1200, free)])), (0x3d00, w(&[0x9000_0000, 0x5280_0040, 0xd65f_03c0]))]);
        let (s, p) = look(&Picks::default());
        if !strict {
            assert_eq!(p.fixes.iter().map(|f| (f.mod_name.as_str(), f.blocked.clone())).collect::<Vec<_>>(), [("A", None)]);
            assert_eq!(write(&s, &root, &p), Ok(State::Current));
            let got = built(&root, strict, &[]);
            let to = |at: u64| at + 4 * (word(&got, at).unwrap() & 0x3ff_ffff) as u64;
            assert_eq!((word(&got, to(BASE + 0x1100)), to(BASE + 0x1200), word(&got, free + 4)), (Some(0x5280_0020), free, Some(0x5280_0040)));
        }
        remove_all(&root).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }

    // fefw-recomp: two files of one mod that add the same code stop Set up; the copy has them in one
    set(Host { kind: Kind::FefwRecomp, ..Default::default() });
    let two = [(0x1200, w(&[bl(BASE + 0x1100, BASE + 0x3c00)])), (0x3d00, w(&[0x5280_0020, 0xd65f_03c0]))];
    put("A", &two);
    fs::write(root.join(format!("A/exefs/{ID}{}.ips", "0".repeat(24))), ips(&two)).unwrap();
    let (s, p) = look(&Picks::default());
    assert!(p.fixes[0].joined && p.fixes[0].blocked.is_none());
    assert_eq!(write(&s, &root, &p), Ok(State::Current));
    let files: Vec<_> = fs::read_dir(root.join("A/exefs")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().ends_with(".fateloom-off")).collect();
    assert_eq!(files, [true, true]);
    assert_eq!(word(&built(&root, false, &[]), BASE + 0x3c00), Some(0x5280_0020));
    let (s, p) = look(&Picks::default());
    assert_eq!(state(&s, &root, &p), Ok(State::Current));
    // without the game's code the need for it can't be seen: the copy stays
    let p = plan(&s, &root, &[], None, None, &Picks::default());
    assert!(state(&s, &root, &p).is_err() && write(&s, &root, &p).is_err());
    remove_all(&root).unwrap();
    fs::remove_dir_all(&root).unwrap();
    // the same mods folder used with ObeliskChamber afterwards: its copy has the files' own names, and the mods' files are on again
    put("A", &[(0x1100, w(&[1])), (0x2100, w(&[2]))]);
    put("H", &[]);
    fs::write(root.join("H/exefs/h.sites"), format!("@nsobid {ID}\ninline 0x7100001000\n")).unwrap();
    let (s, p) = look(&Picks::default());
    write(&s, &root, &p).unwrap();
    set(Host::default());
    let (s, p) = look(&Picks::default());
    write(&s, &root, &p).unwrap();
    assert!(root.join(FOLDER).join(format!("A/exefs/{ID}.ips")).exists() && root.join(format!("A/exefs/{ID}.ips")).exists());
    let (s, p) = look(&Picks::default());
    assert_eq!(state(&s, &root, &p), Ok(State::Current));
    set(Host { kind: Kind::FefwRecomp, ..Default::default() });
    remove_all(&root).unwrap();
    fs::remove_dir_all(&root).unwrap();
    // different code there: only the mod's maker knows which one is meant
    put("A", &two);
    fs::write(root.join(format!("A/exefs/{ID}{}.ips", "0".repeat(24))), ips(&[(0x3d00, w(&[0x5280_0040, 0xd65f_03c0]))])).unwrap();
    assert!(look(&Picks::default()).1.fixes[0].blocked.as_ref().unwrap().contains("different code"));
    fs::remove_dir_all(&root).unwrap();
    // a mod folder that is a link
    #[cfg(unix)]
    {
        put("A", &[(0x2100, w(&[1]))]);
        let far = dir.join("elsewhere");
        fs::rename(root.join("A"), &far).unwrap();
        std::os::unix::fs::symlink(&far, root.join("A")).unwrap();
        std::os::unix::fs::symlink(&root, far.join("round")).unwrap();
        put("H", &[]);
        fs::write(root.join("H/exefs/h.sites"), format!("@nsobid {ID}\ninline 0x7100002000\n")).unwrap();
        let (s, p) = look(&Picks::default());
        write(&s, &root, &p).unwrap();
        assert!(!far.join(format!("exefs/{ID}.ips")).exists());
        let (s, p) = look(&Picks::default());
        assert_eq!((state(&s, &root, &p), write(&s, &root, &p)), (Ok(State::Current), Ok(State::Current)));
        assert_eq!(remove_all(&root), Ok(true));
        assert!(far.join(format!("exefs/{ID}.ips")).exists());
        fs::remove_dir_all(&root).unwrap();
    }
    // a jump into another code file stops it too, whatever Fateloom does: that mod is left alone
    put("A", &[(0x1200, w(&[bl(BASE + 0x1100, BASE - 0x10000)])), (0x2100, w(&[1]))]);
    put("B", &[(0x2100, w(&[2]))]);
    let (_, p) = look(&Picks::default());
    assert!(p.clashes.is_empty() && p.fixes.is_empty() && p.odd.contains_key("A"));
    let _ = fs::remove_dir_all(&dir);
}
