//! Replay the filesystem operations, without starting a launcher or game.
//! One test process because selecting a program affects the entire scan.
use fateloom::{
    code,
    codefix::{self, Original, Picks, State},
    host::{self, Host, Kind},
    movehook::Code,
    own,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn put(p: &Path, bytes: &[u8]) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, bytes).unwrap();
}
fn check(dir: &Path, file: &str, expected: &[u8]) {
    let p = dir.join(file);
    let off = dir.join(format!("{file}.fateloom-off"));
    assert_ne!(p.exists(), off.exists(), "{}", p.display());
    assert_eq!(
        fs::read(if p.exists() { p } else { off }).unwrap(),
        expected
    );
}

// fefw-recomp launcher/src-tauri/src/mods.rs:573-652, ObeliskChamber
// launcher/src-tauri/src/mods.rs:915-969. Winners first with the default
// priority. The first code folder's leading 00- disappears on reorder.
fn reorder(root: &Path, names: &[&str]) -> Vec<PathBuf> {
    for (i, n) in names.iter().enumerate() {
        fs::rename(root.join(n), root.join(format!(".tmp-{i}"))).unwrap();
    }
    names
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let stem = n.strip_prefix("00-").unwrap_or(n);
            let p = root.join(format!("{:02}-{stem}", i + 1));
            fs::rename(root.join(format!(".tmp-{i}")), &p).unwrap();
            p
        })
        .collect()
}

#[test]
fn reorder_toggle_remove_undo() {
    let base = std::env::temp_dir().join(format!("launchers-{}", std::process::id()));
    let id = "AB".repeat(20);
    let file = format!("exefs/{id}.ips");
    let game = Original::new(Code::new(
        format!("{id:0<64}").to_lowercase(),
        vec![0x91000400; 4096],
    ));
    for kind in [Kind::ObeliskChamber, Kind::FefwRecomp, Kind::EmblemWeave] {
        host::set(Host {
            kind,
            ..Default::default()
        });
        let root = base.join(format!("{kind:?}")).join("mods");
        let mut a = root.join("A");
        let mut b = root.join("B");
        let patch = |word: u8| {
            let mut v = b"PATCH\x00\x11\x00\x00\x04".to_vec();
            v.extend([word, 0, 0, 0]);
            v.extend(b"\0\x14\0\0\x04");
            v.extend([word, 0, 0, 0]);
            v.extend(b"EOF");
            v
        };
        let (left, right) = (patch(1), patch(2));
        put(&a.join(&file), &left);
        put(&b.join(&file), &right);
        let run = |first: bool| {
            let scan = code::scan(&root);
            let mut picks = if first {
                Picks::default()
            } else {
                codefix::saved_picks(&root)
            };
            if first {
                for at in [0x7100001000, 0x7100001300] {
                    picks.clashes.insert(at, (at + 4, "A".into()));
                }
            }
            let plan = codefix::plan(&scan, &root, &[], None, Some(&game), &picks);
            codefix::write(&scan, &root, &plan)
        };
        assert_eq!(run(true), Ok(State::Current), "{kind:?}");
        check(&a, &file, &left);
        check(&b, &file, &right);
        let output = if kind == Kind::EmblemWeave {
            codefix::FOLDER
        } else {
            codefix::LAST
        };
        if kind != Kind::EmblemWeave {
            let paths = reorder(&root, &[output, "A", "B"]);
            a = paths[1].clone();
            b = paths[2].clone();
            check(&a, &file, &left);
            check(&b, &file, &right);
            assert_eq!(
                codefix::saved_picks(&root)
                    .clashes
                    .values()
                    .next()
                    .unwrap()
                    .1,
                "02-A"
            );
        }
        assert_eq!(run(false), Ok(State::Current), "{kind:?}");
        assert!(root.join(output).exists());
        assert_eq!(own::find(&root).unwrap().len(), 1);
        check(&a, &file, &left);
        check(&b, &file, &right);
        // ObeliskChamber mods.rs:873-909 writes switches. EmblemWeave
        // apps/emblemweave/src/mods.rs:711-725 and fefw mods.rs:532-566
        // rename disabled entries and move removed mods out of the root.
        let off = root.join(format!("_{output}"));
        if kind == Kind::ObeliskChamber {
            put(&root.join(output).join("mod.ini"), b"exefs=off")
        } else {
            fs::rename(root.join(output), &off).unwrap()
        }
        assert!(run(false).unwrap_err().contains("off"));
        assert!(own::find(&root).unwrap()[0].off);
        check(&a, &file, &left);
        check(&b, &file, &right);
        let gone = root.parent().unwrap().join("mods-removed/A");
        fs::create_dir_all(gone.parent().unwrap()).unwrap();
        fs::rename(&a, &gone).unwrap();
        check(&gone, &file, &left);
        check(&b, &file, &right);
        assert!(codefix::remove_all(&root).unwrap());
        assert!(own::find(&root).unwrap().is_empty());
        assert_eq!(fs::read(b.join(&file)).unwrap(), right);
        check(&gone, &file, &left);
        assert!(!codefix::remove_all(&root).unwrap());

        let generated = root.join(codefix::FOLDER);
        let marker="Made by Fateloom: copies of code patches,\nsource\tMy pack\noff\tMy pack/PatchD/exefs/a.ips\n";
        put(&generated.join(codefix::MARKER), marker.as_bytes());
        put(&root.join("My pack/PatchD").join(&file), &left);
        put(&root.join("00-Bird").join(&file), &left);
        let rows = own::inspect(&root, "00-Merged", true, None).unwrap();
        let note = rows[0].issues.join(" ");
        if kind == Kind::EmblemWeave {
            assert!(rows[0].missing_mods.is_empty(), "{note}");
            assert!(
                !note.contains("order") && !note.contains("00-Bird"),
                "{note}"
            );
        }
        assert!(
            !note.contains("Rename or move") && !note.contains("Out of order"),
            "{note}"
        );
    }
    fs::remove_dir_all(base).unwrap();
}
