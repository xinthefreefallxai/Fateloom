//! dev: fuzzmerge <table.bin>... : random mods (cell changes, removed and added rows) merged several at a time
use fateloom::merge::merge_tables;
use fateloom::sheet::{Body, Row, Sheets, Val};
use fateloom::table::Table;
struct Rng(u64);
impl Rng { fn n(&mut self, m: usize) -> usize { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; (self.0 % m.max(1) as u64) as usize } }
fn rows_mut<'a>(s: &'a mut Sheets, r: &mut Rng) -> Option<&'a mut Vec<Row>> {
    let cand: Vec<usize> = (0..s.sheets.len()).filter(|&i| s.sheets[i].row_count() > 0 && !s.sheets[i].cols.is_empty()).collect();
    if cand.is_empty() { return None }
    let si = cand[r.n(cand.len())];
    match &mut s.sheets[si].body {
        Body::Rows(v) => Some(v),
        Body::Groups(g) => { let gs: Vec<usize> = (0..g.len()).filter(|&i| !g[i].rows.is_empty()).collect(); let gi = gs[r.n(gs.len())]; Some(&mut g[gi].rows) }
    }
}
fn poke(row: &mut Row, r: &mut Rng, tag: &str) {
    let c = r.n(row.cells.len());
    match &mut row.cells[c] {
        Val::Bytes(b) if !b.is_empty() => { let i = r.n(b.len()); b[i] = b[i].wrapping_add(1 + r.n(200) as u8) }
        Val::Str(s) => *s = Some(tag.to_string()),
        Val::Data(s, _) => *s = Some(tag.to_string()),
        Val::List { items, .. } if !items.is_empty() => { let i = r.n(items.len()); items.remove(i); }
        _ => row.f14 = row.f14.wrapping_add(1),
    }
}
fn main() {
    let uniq = std::env::var("UNIQ").is_ok();
    let mut rng = Rng(0x9e3779b97f4a7c15);
    let (mut ok, mut refused, mut conflicts) = (0, 0, 0);
    for p in std::env::args().skip(1) {
        let Ok(base_t) = Table::read(&std::fs::read(&p).unwrap()) else { continue };
        let Ok(base) = Sheets::read(&base_t) else { continue };
        for round in 0..3 {
            let nmods = 2 + rng.n(5);
            let nmods = if std::env::var("FUZZ1").is_ok() { 1 } else { nmods };
            let mut mods = Vec::new();
            for k in 0..nmods {
                let mut m = base.clone();
                for i in 0..(3 + rng.n(25)) {
                    let tag = format!("FUZZ_{round}_{k}_{i}");
                    let Some(rows) = rows_mut(&mut m, &mut rng) else { break };
                    match rng.n(10) {
                        0..=5 => { let j = rng.n(rows.len()); if uniq && rows.iter().filter(|r| r.same(&rows[j])).count() > 1 { continue } poke(&mut rows[j], &mut rng, &tag) }
                        6 | 7 => { if rows.len() > 1 { let j = rng.n(rows.len()); if uniq && rows.iter().filter(|r| r.same(&rows[j])).count() > 1 { continue } rows.remove(j); } }
                        _ => { let j = rng.n(rows.len()); let mut nr: Row = rows[j].clone(); if nr.key.is_some() && nr.key.as_deref() != Some(">") && rng.n(2) == 0 { nr.key = Some(tag.clone()) } poke(&mut nr, &mut rng, &tag); let at = rng.n(rows.len() + 1); rows.insert(at, nr) }
                    }
                }
                let Ok(t) = m.write() else { continue };
                mods.push((format!("M{k}"), Table::read(&t.write()).unwrap()));
            }
            let nmods = mods.len();
            for pick_last in [false, true] {
                let r = merge_tables(&base_t, &mods, &|_, _, _| if pick_last { Some(format!("M{}", nmods - 1)) } else { None });
                match r {
                    Ok((t, c)) => {
                        ok += 1; conflicts += c.len();
                        if nmods == 1 {
                            // one mod: the result is that mod's table
                            let a = Sheets::read(&t).unwrap();
                            let b = Sheets::read(&mods[0].1).unwrap();
                            let flat = |s: &Sheets| -> Vec<Row> { s.sheets.iter().flat_map(|x| match &x.body { Body::Rows(r) => r.clone(), Body::Groups(g) => g.iter().flat_map(|g| g.rows.clone()).collect() }).collect() };
                            let (fa, fb) = (flat(&a), flat(&b));
                            if fa.len() != fb.len() || fa.iter().zip(&fb).any(|(x, y)| !x.same(y)) {
                                let key = |r: &Row| format!("{:?}", (&r.key, r.f12, r.f14, &r.cells, &r.gaps));
                                let mut ka: Vec<String> = fa.iter().map(key).collect(); let mut kb: Vec<String> = fb.iter().map(key).collect();
                                ka.sort(); kb.sort();
                                println!("SINGLE MOD DIFFERS {p} round {round} (same rows in another order: {}) ours {} mod {} base {}", ka == kb, fa.len(), fb.len(), flat(&base).len());
                                if let Some(i) = fa.iter().zip(&fb).position(|(x, y)| !x.same(y)) {
                                    let sh = |r: &Row| { let v = format!("{:?} {:?}", r.key, r.cells); v.chars().take(160).collect::<String>() };
                                    println!("   at {i}: ours {}\n          mod  {}", sh(&fa[i]), sh(&fb[i]));
                                    if i + 1 < fa.len().min(fb.len()) { println!("   at {}: ours {}\n          mod  {}", i + 1, sh(&fa[i + 1]), sh(&fb[i + 1])); }
                                }
                            }
                        }
                    }
                    Err(e) => { refused += 1; println!("REFUSED {p} round {round} ({nmods} mods, pick_last {pick_last}): {e}") }
                }
            }
        }
    }
    println!("{ok} merges checked, {refused} refused, {conflicts} conflicts decided");
}
