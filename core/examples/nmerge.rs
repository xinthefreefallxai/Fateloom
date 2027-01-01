//! nmerge <game.bin> <reference.bin|-> <mod.bin>...
//! Check a complete result without printing any table contents or writing files.
use fateloom::{check, merge, sheet::Sheets, table::Table};
fn read(path: &str) -> Table {
    Table::read(&std::fs::read(path).unwrap()).unwrap()
}
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let base = read(&args[0]);
    let mods: Vec<_> = args[2..].iter().map(|p| (p.clone(), read(p))).collect();
    let pick = |_: &str, _: &str, _: &str| None;
    let (out, conflicts) = merge::merge_tables(&base, &mods, &pick).unwrap();
    let result = Sheets::read(&out).unwrap();
    let inputs: Vec<_> = mods.iter().map(|(_, t)| Sheets::read(t).unwrap()).collect();
    let proof = check::verify(&Sheets::read(&base).unwrap(), &inputs, &args[2..], &result, &pick).unwrap();
    println!("{} changes verified, {} choices", proof.len(), conflicts.len());
    if args[1] != "-" {
        assert!(
            result == Sheets::read(&read(&args[1])).unwrap(),
            "the reference differs, including order, groups or headers"
        );
        println!("Reference matches");
    }
}
