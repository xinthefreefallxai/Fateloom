//! gbtest <base romfs> <update romfs|-> <copy of mods folder> [pairs|alone|list|sets] [filter or new scratch directory] [other version romfs]
//! Every active pair per table, in both orders, including identical copies,
//! variants and unchanged inputs. No implicit conversion to another version.
use fateloom::{check, code, folder::Dump, merge, sheet::Sheets, table::Table, version};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

fn collect(
    dir: &Path,
    root: &Path,
    name: &str,
    files: &mut BTreeMap<String, Vec<(String, PathBuf)>>,
) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            collect(&p, root, name, files);
        } else if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("bin")) {
            let key = p
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
                .to_ascii_lowercase();
            files.entry(key).or_default().push((name.to_owned(), p));
        }
    }
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mut dump = Dump::new(
        Path::new(&args[0]),
        (args[1] != "-").then(|| Path::new(&args[1])),
    );
    dump.older = args.get(5).map(PathBuf::from);
    let root = Path::new(&args[2]);
    let mode = args.get(3).map(String::as_str).unwrap_or("pairs");
    if mode == "sets" {
        return sets(&dump, root, Path::new(&args[4]));
    }
    let alone = mode == "alone";
    let versions =
        version::inspect(root, Some(&dump), None, "00-Merged", &BTreeMap::new()).unwrap();
    versions.game.check().unwrap();
    let mut files = BTreeMap::new();
    for (name, dir) in code::find_mods(root) {
        let p = dir.join("romfs");
        if versions.mods.contains_key(&name)
            && !versions.skipped(&name)
            && fateloom::folder::part_on(&dir, "romfs")
            && p.is_dir()
        {
            collect(&p, &p, &name, &mut files);
        }
    }
    let start = std::time::Instant::now();
    let mut cases = Vec::new();
    let mut jobs = Vec::new();
    let (mut missing, mut opaque) = (0, 0);
    for (f, paths) in files {
        if (!alone && paths.len() < 2)
            || args
                .get(4)
                .is_some_and(|filter| !filter.split('+').any(|s| f.contains(s)))
        {
            continue;
        }
        let Some(game) = dump.find(&f) else {
            missing += 1;
            continue;
        };
        let Ok(t) = Table::read(&std::fs::read(game).unwrap()) else {
            opaque += 1;
            continue;
        };
        let Ok(base) = Sheets::read(&t) else {
            opaque += 1;
            continue;
        };
        let mut copies = Vec::new();
        for (name, p) in paths {
            let t = Table::read(&std::fs::read(p).unwrap()).unwrap();
            copies.push((name, Sheets::read(&t).unwrap()));
        }
        for i in 0..copies.len() {
            for j in 0..copies.len() {
                if (i == j) == alone {
                    jobs.push((cases.len(), i, j));
                }
            }
        }
        cases.push((f, base, copies));
    }
    println!(
        "{}: {} tables, {missing} paths absent from game, {opaque} unreadable, {} cases",
        versions.game.version.label(),
        cases.len(),
        jobs.len()
    );
    if args.get(3).is_some_and(|x| x == "list") {
        return;
    }
    let next = AtomicUsize::new(0);
    let counts = [const { AtomicUsize::new(0) }; 3];
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some(&(t, i, j)) = jobs.get(next.fetch_add(1, Relaxed)) {
                    let (f, base, copies) = &cases[t];
                    let (a, b) = (&copies[i], &copies[j]);
                    let no = |_: &str, _: &str, _: &str| None;
                    let mut inputs = vec![a.1.clone()];
                    let mut names = vec![a.0.clone()];
                    if !alone {
                        inputs.push(b.1.clone());
                        names.push(b.0.clone());
                    }
                    match merge::merge_sheets(base, &inputs, &names, &no) {
                        Err(e) => {
                            counts[2].fetch_add(1, Relaxed);
                            println!("REFUSED {f} {i}+{j} {e}");
                        }
                        Ok((out, c)) => {
                            let read =
                                Sheets::read(&Table::read(&out.write().unwrap().write()).unwrap())
                                    .unwrap();
                            assert!(read == out);
                            check::verify_choices(base, &inputs, &names, &read, &no, &c).unwrap();
                            if alone {
                                assert!(c.is_empty());
                                let mut expected = a.1.clone();
                                let mut actual = read;
                                // Compare in file order independently of row matching.
                                for t in [&mut expected, &mut actual] {
                                    for sheet in &mut t.sheets {
                                        use fateloom::sheet::Body;
                                        match &mut sheet.body {
                                            Body::Rows(rs) => rs.iter_mut().for_each(|r| r.line = 0),
                                            Body::Groups(gs) => for g in gs {
                                                g.line = 0;
                                                g.rows.iter_mut().for_each(|r| r.line = 0);
                                            },
                                        }
                                    }
                                }
                                assert!(expected.sheets == actual.sheets, "changed a single source in {f}");
                            }
                            counts[usize::from(!c.is_empty())].fetch_add(1, Relaxed);
                        }
                    }
                }
            });
        }
    });
    let [clean, picks, refused] = counts.map(|n| n.load(Relaxed));
    assert_eq!(clean + picks + refused, jobs.len());
    println!(
        "TOTAL {} clean {clean} with choices {picks} refused {refused}, {:?}",
        jobs.len(),
        start.elapsed()
    );
}

// Use copies and a fresh output per draw. Never follow links or remove an
// existing folder. Repeat the same draws across builds and versions.
fn sets(dump: &Dump, root: &Path, scratch: &Path) {
    use std::fs;
    fn copy_tree(src: &Path, dst: &Path) {
        fs::create_dir(dst).unwrap();
        for e in fs::read_dir(src).unwrap() {
            let e = e.unwrap();
            let to = dst.join(e.file_name());
            let ty = e.file_type().unwrap();
            if ty.is_dir() {
                copy_tree(&e.path(), &to);
            } else if ty.is_file() {
                fs::copy(e.path(), to).unwrap();
            } else {
                panic!("unexpected link");
            }
        }
    }
    let mut mods: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(Result::unwrap)
        .filter(|e| {
            e.file_type().unwrap().is_dir()
                && e.path().join("romfs/GameData").is_dir()
                && !e.path().join(fateloom::folder::MARKER).exists()
        })
        .collect();
    mods.sort_by_key(|e| e.file_name());
    assert!(mods.len() >= 15);
    fs::create_dir(scratch).unwrap();
    let mut state = 123456789u64;
    let mut rand = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as usize % n
    };
    let draws: Vec<_> = (0..100)
        .map(|_| {
            let mut indexes: Vec<_> = (0..mods.len()).collect();
            let count = 5 + rand(11);
            for i in 0..count {
                indexes.swap(i, i + rand(mods.len() - i));
            }
            indexes.truncate(count);
            indexes
        })
        .collect();
    let next = AtomicUsize::new(0);
    let refused = AtomicUsize::new(0);
    let written = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Relaxed);
                let Some(draw) = draws.get(i) else { break };
                let dir = scratch.join(i.to_string());
                fs::create_dir(&dir).unwrap();
                for &j in draw {
                    copy_tree(&mods[j].path(), &dir.join(mods[j].file_name()));
                }
                match fateloom::folder::merge_folder(
                    dump,
                    &dir,
                    "00-Merged",
                    true,
                    true,
                    None,
                    &|_, _, _, _| None,
                ) {
                    Ok(report) => {
                        written.fetch_add(report.written.len(), Relaxed);
                        println!("set {i} wrote {}", report.written.len());
                    }
                    Err(e) => {
                        refused.fetch_add(1, Relaxed);
                        println!("REFUSED set {i} {e}");
                    }
                }
            });
        }
    });
    println!(
        "TOTAL {} sets of 5-15 from {} mods, {} refused, {} files written",
        draws.len(),
        mods.len(),
        refused.load(Relaxed),
        written.load(Relaxed)
    );
}
