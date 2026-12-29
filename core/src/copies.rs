//! Each mod's own copy of a data table, before the merge:
//! - a table made from the game version before an update is brought over to the newer version (`bring_over`), so the merge does
//!   not take the older version's values for the mod's changes;
//! - a mod's `romfs_ext/<path>.ips` is applied to the file it was made for (`apply_ips`), since its places in the file mean nothing
//!   once rows move;
//! - `romfs_ext/<path>.stub` takes a file or folder out of the game, whoever has a copy of it (`Ext::removed_by`).
//!
//! romfs_ext follows ObeliskChamber's runtime/src/services/fs_romfs.cpp (`apply_ips_all_or_nothing`, `RomfsExt`), which reads it as
//! Eden does (src/core/file_sys/ips_layer.cpp, fsmitm_romfsbuild.cpp).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::merge::merge_tables;
use crate::sheet::{Body, Row, Sheets};
use crate::table::Table;

/// Applies an IPS (PATCH ... EOF) or IPS32 (IPS32 ... EEOF) patch as the game program does: a bad start, a record past the end of
/// the file, a cut-off record or a missing end mark reject all of it; a run is cut at the end of the file; the file never grows.
pub fn apply_ips(ips: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let (size, end): (usize, &[u8]) = if ips.starts_with(b"IPS32") {
        (4, b"EEOF")
    } else if ips.starts_with(b"PATCH") {
        (3, b"EOF")
    } else {
        return Err("not an IPS or IPS32 file".into());
    };
    if data.is_empty() {
        return Err("the file it patches is empty".into());
    }
    let cut = || "the patch ends inside a record".to_string();
    let mut out = data.to_vec();
    let mut at = 5;
    loop {
        let o = ips.get(at..at + size).ok_or("the patch has no end mark")?;
        at += size;
        if o == end {
            return Ok(out);
        }
        let off = o.iter().fold(0usize, |v, &b| v << 8 | b as usize);
        if off > out.len() {
            return Err("a record starts past the end of the file".into());
        }
        let n = ips.get(at..at + 2).map(|b| (b[0] as usize) << 8 | b[1] as usize).ok_or_else(cut)?;
        at += 2;
        if n == 0 {
            let r = ips.get(at..at + 3).ok_or_else(cut)?;
            at += 3;
            let stop = (off + ((r[0] as usize) << 8 | r[1] as usize)).min(out.len());
            out[off..stop].fill(r[2]);
        } else {
            let to = out.get_mut(off..off + n).ok_or("a record reaches past the end of the file")?;
            to.copy_from_slice(ips.get(at..at + n).ok_or_else(cut)?);
            at += n;
        }
    }
}

/// A patch that changes nothing. The merged mod ships one beside a merged file, so the mods' own patches of it, which are in the
/// merged file already, are not applied again: of two patches for one file the game uses the winning mod's.
pub const NO_CHANGE: &[u8] = b"PATCHEOF";

/// The mods' romfs_ext/ folders: (mod, path) by the file's path in lower case.
#[derive(Default)]
pub struct Ext {
    stubs: BTreeMap<String, Vec<usize>>,
    pub ips: BTreeMap<String, Vec<(usize, PathBuf)>>,
}

impl Ext {
    pub fn add(&mut self, k: usize, dir: &Path, files: &[String]) {
        for f in files {
            let low = f.to_ascii_lowercase();
            if let Some(p) = low.strip_suffix(".stub") {
                self.stubs.entry(p.into()).or_default().push(k);
            } else if let Some(p) = low.strip_suffix(".ips") {
                self.ips.entry(p.into()).or_default().push((k, dir.join(f)));
            }
        }
    }
    /// The mods that take the file, or a folder it is in, out of the game.
    pub fn removed_by(&self, lower: &str) -> Vec<usize> {
        if self.stubs.is_empty() {
            return Vec::new();
        }
        let ends = lower.match_indices('/').map(|(i, _)| i).chain(std::iter::once(lower.len()));
        let mut by: Vec<usize> = ends.filter_map(|i| self.stubs.get(&lower[..i])).flatten().copied().collect();
        by.sort();
        by.dedup();
        by
    }
}

/// The rows of a sheet, those of groups named by their group too.
fn rows(b: &Body) -> Vec<(Option<String>, &Row)> {
    let key = |k: &Option<String>| k.clone().filter(|k| k != ">");
    match b {
        Body::Rows(r) => r.iter().map(|r| (key(&r.key), r)).collect(),
        Body::Groups(g) => g.iter().flat_map(|g| g.rows.iter().map(move |r| (key(&g.key).zip(key(&r.key)).map(|(g, r)| format!("{g}\u{1}{r}")), r))).collect(),
    }
}

/// Where the two game versions differ: how often `m` has it as the older one, and as the newer one.
fn sides(old: &Sheets, new: &Sheets, m: &Sheets) -> (usize, usize) {
    let (mut o, mut n) = (0, 0);
    for ((so, sn), sm) in old.sheets.iter().zip(&new.sheets).zip(&m.sheets) {
        if so.body == sn.body {
            continue;
        }
        let (ro, rn, rm) = (rows(&so.body), rows(&sn.body), rows(&sm.body));
        // rows with a name used once are compared column by column, the others whole
        fn named<'a>(l: &'a [(Option<String>, &'a Row)]) -> HashMap<&'a str, Option<&'a Row>> {
            let mut out: HashMap<&str, Option<&Row>> = HashMap::new();
            for (k, r) in l {
                if let Some(k) = k {
                    out.entry(k).and_modify(|x| *x = None).or_insert(Some(*r));
                }
            }
            out
        }
        let (ko, kn, km) = (named(&ro), named(&rn), named(&rm));
        let mut keys: HashSet<&str> = ko.keys().copied().collect();
        keys.extend(kn.keys());
        for k in keys {
            match (ko.get(k), kn.get(k), km.get(k)) {
                (Some(Some(a)), Some(Some(b)), Some(Some(c))) if a.fields() == b.fields() && b.fields() == c.fields() => {
                    for f in (0..a.fields()).filter(|&f| !a.field_eq(b, f)) {
                        o += c.field_eq(a, f) as usize;
                        n += c.field_eq(b, f) as usize;
                    }
                }
                (Some(Some(_)), None, c) => if c.is_some() { o += 1 } else { n += 1 },
                (None, Some(Some(_)), c) => if c.is_some() { n += 1 } else { o += 1 },
                _ => {}
            }
        }
        let bare = |l: &[(Option<String>, &Row)]| -> HashSet<String> {
            // (a row's place and line number are not part of what it says)
            l.iter().filter(|(k, _)| k.as_deref().map_or(true, |k| [&ko, &kn, &km].iter().any(|m| m.get(k) == Some(&None)))).map(|(_, r)| format!("{:?}", (&r.key, r.f12, r.f14, &r.cells, &r.gaps))).collect()
        };
        let (bo, bn, bm) = (bare(&ro), bare(&rn), bare(&rm));
        o += bo.difference(&bn).filter(|r| bm.contains(*r)).count();
        n += bn.difference(&bo).filter(|r| bm.contains(*r)).count();
    }
    (o, n)
}

/// A mod's copy of a table as made for the game's newer version, or None when it was not made from the older one. Where the two versions
/// differ, a copy that mostly has the older version's values was made from that: only what the mod itself changed is then put on the
/// newer version (a place both changed goes to the mod). Err: made from the older version, but its changes can't be brought over.
pub fn bring_over(old: &Table, new: &Table, m: &Table) -> Result<Option<Table>, String> {
    let (Ok(so), Ok(sn), Ok(sm)) = (Sheets::read(old), Sheets::read(new), Sheets::read(m)) else { return Ok(None) };
    let (o, n) = sides(&so, &sn, &sm);
    if o <= n {
        return Ok(None);
    }
    let two = [("the mod".to_string(), m.clone()), ("the game's update".to_string(), new.clone())];
    merge_tables(old, &two, &|_, _, _| None).map(|(t, _)| Some(t)).map_err(|e| e.to_string())
}

/// How many rows a patch changed, or None when the result is no table any more.
fn touched(game: &Table, patched: &Table) -> Option<usize> {
    let (a, b) = (Sheets::read(game).ok()?, Sheets::read(patched).ok()?);
    if a.sheets.len() != b.sheets.len() || a.sheets.iter().zip(&b.sheets).any(|(x, y)| !x.same_layout(y) || x.row_count() != y.row_count()) {
        return None;
    }
    Some(a.sheets.iter().zip(&b.sheets).map(|(x, y)| rows(&x.body).iter().zip(rows(&y.body)).filter(|(p, q)| !p.1.same(q.1)).count()).sum())
}

/// A mod's copy of a table, ready for the merge.
pub struct Copy {
    pub table: Table,
    /// Made for the game version before the update, and brought over.
    pub older: bool,
    /// A patch that fits both versions of the table in different ways: which one it is for can't be told.
    pub unsure: bool,
}

/// `own`: the mod's file; `ips`: its patch of the file. `old`: the older version's file, when it differs from the game's.
/// Err: why the copy can't be used.
pub fn copy_of(own: Option<&Path>, ips: Option<&Path>, game: &[u8], old: Option<&[u8]>) -> Result<Copy, String> {
    let table = |b: &[u8]| Table::read(b).map_err(|_| "a mod's copy is not a data table".to_string());
    let (new_t, old_t) = (table(game)?, old.and_then(|b| Table::read(b).ok()));
    let patch = ips.map(|p| fs::read(p).map_err(|e| format!("{}: {e}", p.display()))).transpose()?;
    let from_old = |t: Table| -> Result<Copy, String> {
        let Some(o) = &old_t else { return Ok(Copy { table: t, older: false, unsure: false }) };
        match bring_over(o, &new_t, &t) {
            Ok(None) => Ok(Copy { table: t, older: false, unsure: false }),
            Ok(Some(t)) => Ok(Copy { table: t, older: true, unsure: false }),
            Err(e) => Err(format!("a mod's copy was made for the game version before the update and can't be brought over: {e}")),
        }
    };
    if let Some(p) = own {
        let b = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        return from_old(table(&match &patch {
            Some(i) => apply_ips(i, &b).unwrap_or(b),
            None => b,
        })?);
    }
    let patch = patch.ok_or("no copy")?;
    // a patch alone: made for the game's own file, of either version
    let on = |bytes: &[u8], t: &Table| apply_ips(&patch, bytes).ok().and_then(|b| Table::read(&b).ok()).and_then(|p| touched(t, &p).map(|n| (n, p)));
    let on_new = on(game, &new_t);
    let on_old = old.zip(old_t.as_ref()).and_then(|(b, t)| on(b, t));
    match (on_new, on_old) {
        (None, None) => Err("a mod's patch of it does not fit the game's file".into()),
        (Some((_, t)), None) => Ok(Copy { table: t, older: false, unsure: false }),
        (Some((a, t)), Some((b, _))) if a <= b => Ok(Copy { table: t, older: false, unsure: a == b && old.is_some_and(|o| o.len() != game.len()) }),
        (_, Some((_, t))) => {
            let two = [("the mod".to_string(), t), ("the game's update".to_string(), new_t.clone())];
            let (t, _) = merge_tables(old_t.as_ref().unwrap(), &two, &|_, _, _| None).map_err(|e| format!("a mod's patch was made for the game version before the update and can't be brought over: {e}"))?;
            Ok(Copy { table: t, older: true, unsure: false })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::tests::{row_keys, row_table, row_value};

    pub fn ips(recs: &[(usize, &[u8])]) -> Vec<u8> {
        let mut b = b"PATCH".to_vec();
        for (o, d) in recs {
            b.extend_from_slice(&(*o as u32).to_be_bytes()[1..]);
            b.extend_from_slice(&(d.len() as u16).to_be_bytes());
            b.extend_from_slice(d);
        }
        b.extend_from_slice(b"EOF");
        b
    }

    #[test]
    fn a_patch_is_read_as_the_game_reads_it() {
        let d = [0u8; 8];
        assert_eq!(apply_ips(&ips(&[(1, &[5, 6]), (7, &[9])]), &d).unwrap(), [0, 5, 6, 0, 0, 0, 0, 9]);
        assert_eq!(apply_ips(NO_CHANGE, &d).unwrap(), d);
        // a run is cut at the end of the file, a plain record past it refuses the patch
        assert_eq!(apply_ips(b"PATCH\0\0\x06\0\0\0\x09\x07EOF", &d).unwrap(), [0, 0, 0, 0, 0, 0, 7, 7]);
        assert!(apply_ips(&ips(&[(7, &[1, 2])]), &d).is_err());
        assert!(apply_ips(&ips(&[(9, &[1])]), &d).is_err());
        assert_eq!(apply_ips(b"IPS32\0\0\0\x02\0\x01\x03EEOF", &d).unwrap()[2], 3);
        for bad in [&b"PATCH"[..], b"PATCH\0\0\x01", b"PATCH\0\0\x01\0\x05\x01EOF", b"NOPE", b""] {
            assert!(apply_ips(bad, &d).is_err());
        }
        assert!(apply_ips(NO_CHANGE, &[]).is_err());
    }

    #[test]
    fn stubs_take_out_files_and_folders() {
        let mut e = Ext::default();
        e.add(0, Path::new("x"), &["GameData/A.bin.stub".into(), "Model.STUB".into(), "GameData/B.bin.ips".into()]);
        e.add(1, Path::new("y"), &["GameData/a.bin.stub".into()]);
        assert_eq!(e.removed_by("gamedata/a.bin"), [0, 1]);
        assert_eq!(e.removed_by("model/x/y.bfres"), [0]);
        assert!(e.removed_by("models/x").is_empty() && e.removed_by("gamedata/b.bin").is_empty());
        assert_eq!(e.ips["gamedata/b.bin"][0].1, Path::new("x").join("GameData/B.bin.ips"));
    }

    #[test]
    fn a_copy_of_the_older_version_keeps_only_its_own_changes() {
        // the update changes B and D, removes E and adds F
        let old = row_table(&[(1, "A", 7), (2, "B", 3), (3, "C", 9), (4, "D", 1), (5, "E", 4)]);
        let new = row_table(&[(1, "A", 7), (2, "B", 30), (3, "C", 9), (4, "D", 10), (6, "F", 6)]);
        // made from the older one: A changed, B changed too, N added
        let m = row_table(&[(1, "A", 70), (2, "B", 33), (3, "C", 9), (9, "N", 5), (4, "D", 1), (5, "E", 4)]);
        let t = bring_over(&old, &new, &m).unwrap().unwrap();
        let keys = row_keys(&t);
        assert_eq!(keys.iter().collect::<HashSet<_>>().len(), 6);
        let v = |k: &str| row_value(&t, keys.iter().position(|x| x == k).unwrap());
        assert_eq!([v("A"), v("B"), v("C"), v("N"), v("D"), v("F")], [70, 33, 9, 5, 10, 6]);
        // made from the newer one: nothing to bring over, also when it removes a row the update added
        assert!(bring_over(&old, &new, &row_table(&[(1, "A", 70), (2, "B", 30), (3, "C", 9), (4, "D", 10)])).unwrap().is_none());
        // the older table itself, unchanged: the update's table
        assert_eq!(row_keys(&bring_over(&old, &new, &old).unwrap().unwrap()), row_keys(&new));
        assert!(bring_over(&old, &new, &new).unwrap().is_none());
    }

    #[test]
    fn random_updates_and_mods_come_together() {
        let mut x = 0x2545f491u32;
        let mut r = |n: u32| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x % n
        };
        let names: Vec<String> = (0..60).map(|i| format!("K{i}")).collect();
        for _ in 0..300 {
            let old: BTreeMap<usize, u32> = (0..20).map(|i| (i, r(5))).collect();
            // an update changes, removes and adds rows; the mod changes and adds other rows
            let mut new = old.clone();
            for _ in 0..3 + r(6) {
                let i = r(10) as usize;
                if r(4) == 0 { new.remove(&i); } else { new.insert(i, 100 + r(50)); }
            }
            new.insert(20 + r(10) as usize, 7);
            let mine: Vec<(usize, u32)> = (0..1 + r(5)).map(|_| if r(3) == 0 { (40 + r(10) as usize, 8) } else { (10 + r(10) as usize, 200 + r(50)) }).collect();
            let with = |b: &BTreeMap<usize, u32>| { let mut b = b.clone(); b.extend(mine.iter().copied()); b };
            let t = |b: &BTreeMap<usize, u32>| row_table(&b.iter().map(|(&i, &v)| (0, names[i].as_str(), v)).collect::<Vec<_>>());
            let got = bring_over(&t(&old), &t(&new), &t(&with(&old))).unwrap().unwrap();
            let mut have: Vec<(String, u32)> = row_keys(&got).into_iter().enumerate().map(|(i, k)| (k, row_value(&got, i))).collect();
            let mut want: Vec<(String, u32)> = with(&new).into_iter().map(|(i, v)| (names[i].clone(), v)).collect();
            have.sort();
            want.sort();
            assert_eq!(have, want);
            assert!(bring_over(&t(&old), &t(&new), &t(&with(&new))).unwrap().is_none());
        }
    }

    #[test]
    fn a_patch_goes_on_the_version_it_fits() {
        let dir = std::env::temp_dir().join(format!("fateloom_copies_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let old = row_table(&[(1, "A", 7), (2, "B", 3), (3, "C", 9)]);
        let new = row_table(&[(6, "F", 6), (1, "A", 7), (2, "B", 3), (3, "C", 9)]);
        let made = row_table(&[(1, "A", 7), (2, "B", 3), (3, "C", 90)]);
        let (o, n, m) = (old.write(), new.write(), made.write());
        let recs: Vec<(usize, &[u8])> = (0..o.len()).filter(|&i| o[i] != m[i]).map(|i| (i, &m[i..i + 1])).collect();
        let p = dir.join("t.ips");
        fs::write(&p, ips(&recs)).unwrap();
        let c = copy_of(None, Some(&p), &o, None).unwrap();
        assert_eq!((row_value(&c.table, 2), c.older, c.unsure), (90, false, false));
        // both versions take it (each has a row there): this version's is used, and it is said
        let c = copy_of(None, Some(&p), &n, Some(&o)).unwrap();
        assert!(c.older || c.unsure);
        fs::write(&p, b"junk").unwrap();
        assert!(copy_of(None, Some(&p), &o, None).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
