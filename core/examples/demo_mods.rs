// Writes a small made-up game RomFS and mods folder for trying Fateloom (screenshots, by-hand checks): no game data.
// cargo run --example demo_mods -- <folder>  ->  <folder>/romfs, <folder>/mods
use fateloom::sheet::{Body, Col, Row, Sheet, Sheets, Val};
use fateloom::table::Table;
use std::fs;
use std::path::Path;

/// A one-sheet table shaped like the game's (a key, a name and a number per row): made up, not the game's.
fn row_table(rows: &[(u64, &str, u64)]) -> Table {
    let col = |n: &str, t: &str, size, off| Col { name: Some(n.into()), type_name: Some(t.into()), flags: 0, size, off };
    let rows = rows
        .iter()
        .enumerate()
        .map(|(i, &(id, name, val))| Row {
            key: Some(name.to_string()),
            labelled: true,
            f12: 1,
            f14: 0,
            line: 10 + i as u16,
            cells: vec![Val::Str(Some(name.trim_start_matches("IID_").to_string())), Val::Bytes((val as u32).to_le_bytes().to_vec()), Val::Bytes((id as u32).to_le_bytes().to_vec())],
            gaps: Vec::new(),
        })
        .collect();
    let sheet = Sheet {
        date: 0x20251201,
        kind: 1,
        name: "Items".into(),
        row_size: 0x30,
        cols: vec![col("Name", "string", 8, 0x20), col("Price", "u32", 4, 0x28), col("Icon", "u32", 4, 0x2c)],
        d30: 0,
        d34: 0,
        d38: 0,
        body: Body::Rows(rows),
    };
    let t = Sheets { extra: [0; 16], sheets: vec![sheet] }.write().unwrap();
    Table::read(&t.write()).unwrap()
}

fn put(p: &Path, b: &[u8]) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, b).unwrap();
}

fn main() {
    let root = std::env::args().nth(1).expect("folder");
    let root = Path::new(&root);
    // only a folder this example made is replaced
    if root.exists() {
        if !root.join("fateloom_demo.txt").is_file() {
            eprintln!("{} exists and is not a demo folder; give a new folder", root.display());
            std::process::exit(2);
        }
        fs::remove_dir_all(root).expect("remove the old demo");
    }
    fs::create_dir_all(root).expect("create");
    fs::write(root.join("fateloom_demo.txt"), "made by cargo run --example demo_mods\n").expect("marker");
    let v = [(1, "IID_IronSword", 5), (2, "IID_SteelSword", 8), (3, "IID_Vulnerary", 1), (4, "IID_SilverLance", 12), (5, "IID_Elixir", 3), (6, "IID_KillerBow", 9)];
    put(&root.join("romfs/GameData/Item.bin"), &row_table(&v).write());
    put(&root.join("romfs/GameData/Shop.bin"), &row_table(&v).write());
    put(&root.join("romfs/UI/Title.png"), b"title");
    let m = root.join("mods");
    put(&m.join("Bigger Shops/romfs/GameData/Shop.bin"), &row_table(&[v[0], (7, "IID_HeroSword", 20), v[1], v[2], v[3], v[4], v[5]]).write());
    put(&m.join("Bigger Shops/romfs/GameData/Item.bin"), &row_table(&[v[0], (2, "IID_SteelSword", 9), v[2], v[3], v[4], v[5], (7, "IID_HeroSword", 30)]).write());
    put(&m.join("Rebalanced Weapons/romfs/GameData/Item.bin"), &row_table(&[v[0], (2, "IID_SteelSword", 10), v[2], v[3], v[4], v[5]]).write());
    put(&m.join("Rebalanced Weapons/romfs/GameData/Shop.bin"), &row_table(&[v[0], v[1], v[2], (4, "IID_SilverLance", 14), v[4], v[5]]).write());
    put(&m.join("Hard Mode/romfs/GameData/Item.bin"), &row_table(&[v[0], (2, "IID_SteelSword", 6), v[2], v[3], v[4], (6, "IID_KillerBow", 11)]).write());
    put(&m.join("Hard Mode/romfs/UI/Title.png"), b"hard");
    put(&m.join("New Title Screen/romfs/UI/Title.png"), b"new");
    let bid = "DB93B0125F4850601D61C3EDDE012F8EB2ECFE77";
    put(&m.join("Smarter Foes/exefs/SmarterFoes.dll"), b"MZ");
    put(&m.join("Smarter Foes/exefs/SmarterFoes.sites"), format!("@nsobid {bid}\n# enemy target choice\nmidhook 0x7101220828\n").as_bytes());
    put(&m.join("Smarter Foes/hooks.txt"), b"about = Enemies pick weaker targets and retreat when hurt\n0x7101220828 = Scores each target by how easily it can be beaten\n0x710005d170 = Checks every frame whether a hurt enemy should retreat\n");
    put(&m.join("Frame Counter/exefs/FrameCounter.dll"), b"MZ");
    put(&m.join("Frame Counter/hooks.txt"), format!("about = Shows a frame time graph\n@nsobid {bid}\n0x710005d170 = Records how long each frame took\n").as_bytes());
    println!("{}", root.display());
}
