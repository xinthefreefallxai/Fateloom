//! dev: gbtest <romfs> <update romfs|-> <mods folder> [list|pairs] [table name part, + between] [first pair] [seconds]
//! Reads every mod's tables, merges each pair of mods per table and checks the result without the merge code. It does every fourth
//! pair, so four can run side by side from 0, 1, 2 and 3. A mod folder's name starts with its GameBanana number and `_`.
use fateloom::{copies, merge::merge_tables, sheet::{Body, Row, Sheets}, table::Table};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
fn ci(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut p = root.to_path_buf();
    for c in rel.split('/') { p = std::fs::read_dir(&p).ok()?.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(c))?.path(); }
    Some(p)
}
fn walk(d: &Path, rel: &str, out: &mut Vec<String>) {
    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
        let n = format!("{rel}/{}", e.file_name().to_string_lossy());
        if e.path().is_dir() { walk(&e.path(), &n, out) } else if n.to_lowercase().ends_with(".bin") { out.push(n.trim_start_matches('/').to_lowercase()) }
    }
}
fn rows(b: &Body) -> Vec<(String, &Row)> {
    match b { Body::Rows(r) => r.iter().map(|r| (String::new(), r)).collect(), Body::Groups(g) => g.iter().flat_map(|g| g.rows.iter().map(move |r| (g.key.clone().unwrap_or_default(), r))).collect() }
}
fn says(g: &str, r: &Row) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (r.f12, r.f14, &r.cells, &r.gaps).hash(&mut h);
    format!("{g}|{:?} {:?}|{:x}", r.key, r.cells.first(), h.finish())
}
fn uniq<'a>(v: &[(String, &'a Row)]) -> HashMap<String, Option<&'a Row>> {
    let mut m: HashMap<String, Option<&Row>> = HashMap::new();
    for (g, r) in v { if let Some(k) = r.key.as_ref().or(None) { m.entry(format!("{g}|{k}")).and_modify(|x| *x = None).or_insert(Some(r)); } }
    m
}
/// what is wrong with a merge of `mods` (as brought over) onto `base`
fn check(base: &Sheets, mods: &[&Sheets], out: &Sheets, conflicts: usize) -> Vec<String> {
    let mut bad = Vec::new();
    if out.sheets.len() != base.sheets.len() { return vec!["sheet count".into()]; }
    for (si, o) in out.sheets.iter().enumerate() {
        let (b, o_, ms) = (rows(&base.sheets[si].body), rows(&o.body), mods.iter().map(|m| rows(&m.sheets[si].body)).collect::<Vec<_>>());
        let (ub, uo, um) = (uniq(&b), uniq(&o_), ms.iter().map(|m| uniq(m)).collect::<Vec<_>>());
        let keys: HashSet<&String> = ub.keys().chain(uo.keys()).chain(um.iter().flat_map(|m| m.keys())).collect();
        for k in keys {
            if ub.get(k) == Some(&None) || uo.get(k) == Some(&None) || um.iter().any(|m| m.get(k) == Some(&None)) { continue; }
            let g = |m: &HashMap<String, Option<&'_ Row>>| m.get(k).copied().flatten().cloned();
            let (rb, ro) = (g(&ub), g(&uo));
            let rm: Vec<Option<Row>> = um.iter().map(|m| g(m)).collect();
            match (&rb, &ro) {
                (Some(rb), Some(ro)) => for f in 0..rb.fields() {
                    let ch: Vec<&Row> = rm.iter().flatten().filter(|r| !r.field_eq(rb, f)).collect();
                    let ok = if ch.is_empty() { ro.field_eq(rb, f) } else { ch.iter().any(|r| r.field_eq(ro, f)) };
                    if !ok { bad.push(format!("{} {k} field {f}: neither the game's nor a changing mod's", o.name)); }
                },
                (Some(_), None) => if rm.iter().all(|r| r.is_some()) { bad.push(format!("{} {k}: gone, no mod removed it", o.name)) },
                (None, Some(_)) => if rm.iter().all(|r| r.is_none()) { bad.push(format!("{} {k}: from nowhere", o.name)) },
                (None, None) => if rm.iter().any(|r| r.is_some()) { bad.push(format!("{} {k}: a mod's new row is missing", o.name)) },
            }
        }
        // rows as a whole: a new row of one mod is there; a row nobody touched is there
        let cnt = |v: &[(String, &Row)]| { let mut c: HashMap<String, i64> = HashMap::new(); v.iter().for_each(|(g, r)| *c.entry(says(g, r)).or_insert(0) += 1); c };
        let (cb, co, cm) = (cnt(&b), cnt(&o_), ms.iter().map(|m| cnt(m)).collect::<Vec<_>>());
        let zero = 0i64;
        for (r, n) in &cb { if cm.iter().all(|c| c.get(r) == Some(n)) && co.get(r).unwrap_or(&zero) < n { bad.push(format!("{}: an untouched row is missing: {}", o.name, &r.chars().take(90).collect::<String>())); } }
        if conflicts == 0 {
            // (a row two mods changed in different fields is neither's row: then the result has one that differs from this
            // mod's only in fields where this mod kept the game's value)
            let was: Vec<&Row> = b.iter().filter(|(g, r)| { let k = says(g, r); co.get(&k).unwrap_or(&zero) < cb.get(&k).unwrap() }).map(|(_, r)| *r).collect();
            let made: Vec<&Row> = o_.iter().filter(|(g, r)| { let k = says(g, r); !cb.contains_key(&k) }).map(|(_, r)| *r).collect();
            // (not when a mod changes thousands of rows: too slow; the check of every field above still ran)
            if was.len() * made.len() < 1_000_000 { for (c, m) in cm.iter().zip(&ms) { for (g, row) in m {
                let k = says(g, row);
                if c[&k] > *cb.get(&k).unwrap_or(&zero) && *co.get(&k).unwrap_or(&zero) < c[&k] {
                    let together = made.iter().any(|o| {
                        let d: Vec<usize> = (0..row.fields()).filter(|&f| !row.field_eq(o, f)).collect();
                        d.len() < row.fields() && was.iter().any(|w| d.iter().all(|&f| w.field_eq(row, f)) && (0..row.fields()).filter(|&f| !w.field_eq(row, f)).count() * 2 < row.fields())
                    });
                    if !together { bad.push(format!("{}: a changed row is missing: {}", o.name, k.chars().take(300).collect::<String>())); }
                }
            } } }
        }
        // nothing invented where only one mod changed the sheet
        let touched: Vec<usize> = (0..mods.len()).filter(|&i| cm[i] != cb).collect();
        if touched.len() == 1 && co != cm[touched[0]] { bad.push(format!("{}: only one mod changed this sheet, but it isn't as in that mod", o.name)); }
        if touched.is_empty() && co != cb { bad.push(format!("{}: nobody changed this sheet, but it isn't the game's", o.name)); }
    }
    bad
}
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (base, upd, root) = (Path::new(&a[0]), (a[1] != "-").then(|| Path::new(&a[1])), Path::new(&a[2]));
    let mut by: BTreeMap<String, Vec<(String, PathBuf)>> = BTreeMap::new();
    let mut ms: Vec<_> = std::fs::read_dir(root).unwrap().flatten().map(|e| e.path()).collect();
    ms.sort();
    for m in &ms {
        let mut f = Vec::new();
        walk(&m.join("romfs"), "", &mut f);
        for x in f { let p = ci(&m.join("romfs"), &x).unwrap(); by.entry(x).or_default().push((m.file_name().unwrap().to_string_lossy().into_owned(), p)); }
    }

    // [pairs|list] [table name part] [first pair] [seconds]
    let (what, part) = (a.get(3).cloned().unwrap_or("list".into()), a.get(4).cloned().unwrap_or_default());
    let (first, secs): (usize, u64) = (a.get(5).map_or(0, |x| x.parse().unwrap()), a.get(6).map_or(35, |x| x.parse().unwrap()));
    let start = std::time::Instant::now();
    by.retain(|f, _| part.split('+').any(|p| f.contains(p)));
    struct T { f: String, gt: Table, gs: Sheets, good: Vec<(String, Table, Sheets)> }
    let mut ts: Vec<T> = Vec::new();
    for (f, l) in &by {
        let old = ci(base, f);
        let new = upd.and_then(|u| ci(u, f));
        let Some(game) = new.clone().or(old.clone()) else { if what == "list" { println!("NEWFILE {f}: {}", l.iter().map(|x| x.0.as_str()).collect::<Vec<_>>().join(", ")) }; continue };
        let gb = std::fs::read(&game).unwrap();
        let Ok(gt) = Table::read(&gb) else { println!("GAMEUNREAD {f}"); continue };
        let gs = match Sheets::read(&gt) { Ok(s) => s, Err(e) => { println!("GAMENOSHEETS {f}: {e}"); continue } };
        let ob = new.as_ref().and(old.as_ref()).map(|p| std::fs::read(p).unwrap()).filter(|o| o != &gb);
        let got: Vec<_> = l.chunks(1).flat_map(|c| std::thread::scope(|s| { let h: Vec<_> = c.iter().map(|(_, p)| { let (gb, ob) = (&gb, &ob); s.spawn(move || copies::copy_of(Some(p), None, gb, ob.as_deref(), None)) }).collect(); h.into_iter().map(|h| h.join().unwrap()).collect::<Vec<_>>() })).collect();
        let mut seen: HashMap<Vec<u8>, String> = HashMap::new();
        let mut good = Vec::new();
        for ((n, _), c) in l.iter().zip(got) {
            match c {
                Err(e) => println!("COPY {f} | {n} | ERR {e}"),
                Ok(c) => {
                    let s = match Sheets::read(&c.table) { Ok(s) => s, Err(e) => { println!("COPY {f} | {n} | NOSHEETS {e}"); continue } };
                    let same = s.sheets.len() == gs.sheets.len() && s.sheets.iter().zip(&gs.sheets).all(|(a, b)| a.same_layout(b));
                    let (mut add, mut del) = (0, 0);
                    if same { for (x, y) in s.sheets.iter().zip(&gs.sheets) { let (x, y) = (rows(&x.body), rows(&y.body)); let c = |v: &[(String, &Row)]| { let mut h: HashMap<String, i64> = HashMap::new(); v.iter().for_each(|(g, r)| *h.entry(says(g, r)).or_insert(0) += 1); h }; let (cx, cy) = (c(&x), c(&y));
                        for (k, n) in &cx { add += (n - cy.get(k).unwrap_or(&0)).max(0) } for (k, n) in &cy { del += (n - cx.get(k).unwrap_or(&0)).max(0) } } }
                    if what == "list" { println!("COPY {f} | {n} | {}{} rows new/changed {add}, gone/changed {del} of {}", if c.older { "OLDER " } else { "" }, if same { "" } else { "OTHER-LAYOUT" }, gs.sheets.iter().map(|s| s.row_count()).sum::<usize>()) }
                    if add + del == 0 && same { continue }
                    if seen.insert(c.table.write(), n.clone()).is_some() { continue }
                    good.push((n.clone(), c.table, s));
                }
            }
        }
        ts.push(T { f: f.clone(), gt, gs, good });
    }
    if what != "pairs" { return }
    let sub = |n: &str| n.split('_').next().unwrap().to_string();
    let mut jobs = Vec::new();
    for (t, x) in ts.iter().enumerate() { for i in 0..x.good.len() { for j in 0..x.good.len() { if i != j && (sub(&x.good[i].0) != sub(&x.good[j].0) || sub(&x.good[i].0) == "747352") { jobs.push((t, i, j)) } } } }
    println!("loaded in {:?}", start.elapsed());
    let t0 = std::time::Instant::now();
    let next = std::sync::atomic::AtomicUsize::new(first);
    let done = std::sync::Mutex::new((0usize, 0usize, 0usize, 0usize, 0usize));
    std::thread::scope(|s| { s.spawn(|| loop {
        if t0.elapsed().as_secs() >= secs { break }
        let k = next.fetch_add(4, std::sync::atomic::Ordering::SeqCst);
        let Some(&(t, i, j)) = jobs.get(k) else { break };
        let (x, a, b) = (&ts[t], &ts[t].good[i], &ts[t].good[j]);
        let r = merge_tables(&x.gt, &[(a.0.clone(), a.1.clone()), (b.0.clone(), b.1.clone())], &|_, _, _| None);
        let (kind, text) = match r {
            Err(e) => (2, format!("REFUSED {} | {} + {}: {e}", x.f, a.0, b.0)),
            Ok((m, c)) => {
                let bad = check(&x.gs, &[&a.2, &b.2], &Sheets::read(&m).unwrap(), c.len());
                let mut l = if i < j || !bad.is_empty() { format!("PAIR {} | {} + {} | {} conflicts", x.f, a.0, b.0, c.len()) } else { String::new() };
                if !bad.is_empty() { l += &format!("\nBAD {} | {} + {}: {} problems, e.g. {}", x.f, a.0, b.0, bad.len(), bad.iter().take(3).cloned().collect::<Vec<_>>().join(" ;; ")) }
                (if !bad.is_empty() { 3 } else if c.is_empty() { 0 } else { 1 }, l)
            }
        };
        let mut d = done.lock().unwrap();
        d.0 += 1;
        match kind { 0 => d.1 += 1, 1 => d.2 += 1, 2 => d.3 += 1, _ => d.4 += 1 }
        if !text.is_empty() { println!("{text}") }
    }); });
    let d = done.lock().unwrap();
    println!("TOTAL {} of {} from {first}: clean {}, conflicts {}, refused {}, failed the check {}; NEXT {}", d.0, jobs.len(), d.1, d.2, d.3, d.4, next.load(std::sync::atomic::Ordering::SeqCst).min(jobs.len()));
}
