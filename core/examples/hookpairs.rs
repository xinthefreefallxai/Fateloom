//! Dev check: two versions of main and two hook lists with the same places in the same order. How many does `locate` find?
use fateloom::{code::parse_sites, movehook::{locate, Code}};
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let t = std::time::Instant::now();
    let (old, new) = (Code::read(a[0].as_ref()).unwrap(), Code::read(a[1].as_ref()).unwrap());
    let sites = |p: &str| parse_sites(&std::fs::read_to_string(p).unwrap()).1;
    let (x, y) = (sites(&a[2]), sites(&a[3]));
    assert_eq!(x.len(), y.len());
    let (mut good, mut none, mut wrong) = (0, 0, 0);
    for (p, q) in x.iter().zip(&y) {
        assert_eq!(p.1, q.1);
        match locate(&old, p.2, &new) {
            Some(b) if b == q.2 => good += 1,
            None => { none += 1; println!("none  {} {:#x} (is {:#x})", p.1, p.2, q.2) }
            Some(b) => { wrong += 1; println!("WRONG {} {:#x}: {b:#x}, is {:#x}", p.1, p.2, q.2) }
        }
    }
    println!("{good} right, {none} not found, {wrong} wrong of {} in {:?}", x.len(), t.elapsed());
}
