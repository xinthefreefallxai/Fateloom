//! A mod for another game version, on EmblemWeave. In a process of its own:
//! which program it is counts for the whole process.
use fateloom::host::{set, Host, Kind};
use fateloom::version::inspect;
use std::collections::BTreeMap;
use std::fs;

const BASE: &str = "DB93B0125F4850601D61C3EDDE012F8EB2ECFE77";
const UPDATE: &str = "BDE67CF40E0FE77113188F3AA9D01DD545C6B536";

/// EmblemWeave stops at a patch for another version only if the mod has none
/// for this one (apps/emblemweave/src/patches.rs, inspect_list).
#[test]
fn emblemweave_is_only_said_to_stop_where_it_does() {
    let dir = std::env::temp_dir().join(format!("fateloom_other_version_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let exefs = dir.join("mods/Mist/exefs");
    fs::create_dir_all(&exefs).unwrap();
    set(Host { kind: Kind::EmblemWeave, ..Default::default() });
    let name = |id: &str, on: bool| format!("{}.ips{}", id, if on { "" } else { ".fateloom-off" });
    for (ours, other, stops) in [(None, true, true), (Some(false), true, true), (Some(true), true, false), (Some(false), false, false)] {
        let _ = fs::remove_dir_all(&exefs);
        fs::create_dir_all(&exefs).unwrap();
        fs::write(exefs.join(name(UPDATE, other)), b"PATCHEOF").unwrap();
        if let Some(on) = ours {
            fs::write(exefs.join(name(BASE, on)), b"PATCHEOF").unwrap();
        }
        // The hook list makes it a mod for the other version either way.
        fs::write(exefs.join("list.sites"), format!("@nsobid {}\nentryhook 0x7100001000\n", UPDATE)).unwrap();
        let report = inspect(&dir.join("mods"), None, Some(BASE), "zz-Merged", &BTreeMap::new()).unwrap();
        let warning = report.mods["Mist"].warning.clone().unwrap_or_default();
        assert_eq!(warning.contains("stop EmblemWeave"), stops, "{ours:?} {other}: {warning}");
    }
    fs::remove_dir_all(dir).unwrap();
}
