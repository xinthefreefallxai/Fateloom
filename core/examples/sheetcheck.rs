//! dev: sheetcheck <romfs folder> : reads every table as sheets, writes it back and checks it comes back the same
use fateloom::sheet::Sheets;
use fateloom::table::Table;
fn walk(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(d).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() { walk(&p, out) } else if p.extension().is_some_and(|x| x == "bin") { out.push(p) }
    }
}
fn main() {
    let mut files = Vec::new();
    walk(std::path::Path::new(&std::env::args().nth(1).unwrap()), &mut files);
    files.sort();
    let (mut ok, mut bad, mut refused) = (0, 0, 0);
    let t0 = std::time::Instant::now();
    for p in &files {
        let b = std::fs::read(p).unwrap();
        let Ok(t) = Table::read(&b) else { println!("NOT TABLE {}", p.display()); continue };
        match Sheets::read(&t) {
            Err(e) => { refused += 1; println!("REFUSED {}: {e}", p.display()) }
            Ok(s) => {
                let w = s.write().and_then(|t2| Table::read(&t2.write()).map_err(|e| e.to_string())).and_then(|t2| Sheets::read(&t2).map(|s2| (s2, t2)));
                match w {
                    Ok((s2, t2)) if s2 == s => { ok += 1; if std::env::args().nth(2).is_some() { println!("ok {} {} -> {} bytes", p.display(), b.len(), t2.write().len()) } }
                    Ok((s2, _)) => { bad += 1; println!("CHANGED {}", p.display());
                        for (a, b) in s.sheets.iter().zip(&s2.sheets) {
                            if a != b {
                                println!("  sheet {} layout same {}", a.name, a.same_layout(b));
                                if let (fateloom::sheet::Body::Rows(x), fateloom::sheet::Body::Rows(y)) = (&a.body, &b.body) {
                                    for (i, (r1, r2)) in x.iter().zip(y).enumerate() { if r1 != r2 { println!("  row {i}\n   {:?}\n   {:?}", r1, r2); break } }
                                }
                                if let (fateloom::sheet::Body::Groups(x), fateloom::sheet::Body::Groups(y)) = (&a.body, &b.body) {
                                    for (i, (r1, r2)) in x.iter().zip(y).enumerate() { if r1 != r2 { println!("  group {i}\n   {:?}\n   {:?}", r1, r2); break } }
                                }
                            }
                        }
                    }
                    Err(e) => { bad += 1; println!("FAILED {}: {e}", p.display()) }
                }
            }
        }
    }
    println!("{} tables: {ok} read and write back the same, {bad} changed or failed, {refused} refused ({:?})", files.len(), t0.elapsed());
}
