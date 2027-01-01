//! Local check on a real game folder: every text file and layout archive must come back byte for byte, and a merge of the
//! game's own copy must change nothing. Prints counts only. `assetcheck <romfs> [<older romfs>] [--save <new folder>]`
use fateloom::{assets, msbt::Msbt, sarc::Sarc, zstd};
use std::{fs, path::{Path, PathBuf}, sync::atomic::{AtomicUsize, Ordering::Relaxed}};

fn walk(d: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()) {
        if e.is_dir() { walk(&e, out) } else if assets::mergeable(&e.to_string_lossy()) { out.push(e) }
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let root = PathBuf::from(&a[0]);
    let older = a.get(1).filter(|x| *x != "--save").map(PathBuf::from);
    let save = a.iter().position(|x| x == "--save").map(|i| PathBuf::from(&a[i + 1]));
    let mut files = Vec::new();
    walk(&root, &mut files);
    let storage_only = AtomicUsize::new(0);
    let (next, good, updated, sides_ok) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| while let Some(p) = files.get(next.fetch_add(1, Relaxed)) {
                let rel = p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
                let b = fs::read(p).unwrap();
                let run = || -> Result<(), String> {
                    let z = rel.ends_with(".zst");
                    let raw = if z { zstd::unpack(&b)? } else { b.clone() };
                    let back = if assets::kind(&rel) == Some(assets::Kind::Text) { Msbt::read(&raw)?.write()? } else { Sarc::read(&raw)?.write()? };
                    if back != raw { return Err("not the same".into()) }
                    if z {
                        let packed = zstd::pack(&raw)?;
                        if zstd::unpack(&packed)? != raw { return Err("packing changed it".into()) }
                        if let Some(d) = &save {
                            let n = d.join(rel.replace('/', "__"));
                            fs::create_dir_all(d).unwrap();
                            fs::write(&n, packed).unwrap();
                            fs::write(n.with_extension("raw"), &raw).unwrap();
                        }
                    }
                    let m = assets::merge(&rel, Some(&b), &[assets::Copy { name: "A", bytes: &b, older: None }], None, &|_, _, _| None)?;
                    if m.bytes.is_some() || !m.changes.is_empty() { return Err("a merge of nothing changed it".into()) }
                    // the older game's own copy, brought up to date, is the newer one
                    if let Some(o) = older.as_ref().map(|o| o.join(&rel)).filter(|o| o.is_file()) {
                        let o = fs::read(o).unwrap();
                        let (old, new) = assets::sides(&rel, &o, &b, &o)?;
                        if new > 0 { return Err(format!("the older copy looks new: {old} {new}")) }
                        if old == 0 && o != b {
                            // Some copies differ only in zero padding or the arrangement of setting strings.
                            let other = if z { zstd::unpack(&o)? } else { o.clone() };
                            if other != raw && (assets::kind(&rel) != Some(assets::Kind::Text)
                                || Msbt::read(&other)? != Msbt::read(&raw)?) {
                                return Err("different content gave no version evidence".into());
                            }
                            storage_only.fetch_add(1, Relaxed);
                        }
                        if old > 0 {
                            let styles = if assets::kind(&rel) == Some(assets::Kind::Text) {
                                let list = Path::new(&rel).parent().unwrap().join("Msg.msbp");
                                Some(assets::Styles::read(&fs::read(older.as_ref().unwrap().join(&list)).unwrap(), &fs::read(root.join(list)).unwrap())?)
                            } else { None };
                            sides_ok.fetch_add(1, Relaxed);
                            let m = assets::merge(&rel, Some(&b), &[assets::Copy { name: "A", bytes: &o, older: Some(&o) }], styles.as_ref(), &|_, _, _| None)?;
                            let out = m.bytes.ok_or("the older copy was kept")?;
                            if (if z { zstd::unpack(&out)? } else { out }) != raw || !m.changes.is_empty() { return Err("the older copy didn't become the newer".into()) }
                            updated.fetch_add(1, Relaxed);
                        }
                    }
                    Ok(())
                };
                match run() {
                    Ok(()) => { good.fetch_add(1, Relaxed); }
                    Err(e) => println!("{rel}: {e}"),
                }
            });
        }
    });
    println!("{} of {} files are the same again. {} differ between the versions, {} brought up to date", good.load(Relaxed), files.len(), sides_ok.load(Relaxed), updated.load(Relaxed));
    println!("{} differ only in storage", storage_only.load(Relaxed));
    assert_eq!(good.load(Relaxed), files.len());
    assert!(!files.is_empty());
}
