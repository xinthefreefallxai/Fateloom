//! dev: nmerge <dump.bin> <ref.bin|-> <mod.bin>...  merges (winner first), prints conflicts and compares with a reference
use fateloom::merge::merge_tables;
use fateloom::sheet::{Body, Sheets};
use fateloom::table::Table;
fn rd(p: &str) -> Table { Table::read(&std::fs::read(p).unwrap()).unwrap() }
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let base = rd(&a[0]);
    let mods: Vec<(String, Table)> = a[2..].iter().map(|p| (p.clone(), rd(p))).collect();
    let t0 = std::time::Instant::now();
    match merge_tables(&base, &mods, &|_, _, _| None) {
        Err(e) => println!("REFUSED: {e}"),
        Ok((t, c)) => {
            println!("merged in {:?}, {} conflicts", t0.elapsed(), c.len());
            for x in c.iter().take(30) { println!("  {} | {} | {} | {:?} -> {}", x.sheet, x.row, x.what, x.values, x.chosen) }
            let out = Sheets::read(&t).unwrap();
            std::fs::write("/tmp/nmerge_out.bin", t.write()).unwrap();
            if a[1] != "-" {
                let r = Sheets::read(&rd(&a[1])).unwrap();
                for (x, y) in out.sheets.iter().zip(&r.sheets) {
                    let (rx, ry) = match (&x.body, &y.body) { (Body::Rows(p), Body::Rows(q)) => (p.clone(), q.clone()), (Body::Groups(p), Body::Groups(q)) => (p.iter().flat_map(|g| g.rows.clone()).collect(), q.iter().flat_map(|g| g.rows.clone()).collect()), _ => panic!() };
                    let same = rx.len() == ry.len() && rx.iter().zip(&ry).all(|(p, q)| p.same(q));
                    if !same {
                        let mut hx: Vec<_> = rx.iter().map(|r| format!("{:?}", (&r.key, r.f12, r.f14, &r.cells, &r.gaps))).collect();
                        let mut hy: Vec<_> = ry.iter().map(|r| format!("{:?}", (&r.key, r.f12, r.f14, &r.cells, &r.gaps))).collect();
                        let ordered = hx == hy;
                        hx.sort(); hy.sort();
                        let only_x: Vec<_> = hx.iter().filter(|v| !hy.contains(v)).collect();
                        let only_y: Vec<_> = hy.iter().filter(|v| !hx.contains(v)).collect();
                        println!("sheet {}: ours {} rows, reference {} rows, same order {ordered}, only ours {}, only reference {}", x.name, rx.len(), ry.len(), only_x.len(), only_y.len());
                        for v in only_x.iter().take(3) { println!("   ours: {}", &v[..v.len().min(400)]) }
                        for v in only_y.iter().take(3) { println!("   ref:  {}", &v[..v.len().min(400)]) }
                        if only_x.is_empty() && only_y.is_empty() {
                            let px: Vec<_> = rx.iter().map(|r| format!("{:?}", (&r.key, &r.cells))).collect();
                            let py: Vec<_> = ry.iter().map(|r| format!("{:?}", (&r.key, &r.cells))).collect();
                            if let Some(i) = px.iter().zip(&py).position(|(p, q)| p != q) { println!("   first order difference at row {i}:\n   ours {}\n   ref  {}", &px[i][..px[i].len().min(200)], &py[i][..py[i].len().min(200)]) }
                        }
                    } else { println!("sheet {}: same rows as the reference ({})", x.name, rx.len()) }
                }
            }
        }
    }
}
