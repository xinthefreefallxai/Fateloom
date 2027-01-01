//! Where the player plays: ObeliskChamber, or an emulator. Each reads a mods folder its own way, and the merge must follow the
//! same rules to be right there:
//!
//! - ObeliskChamber: each mod's `mod.ini` switches its parts (`romfs = off`...), folders starting with `-`, `_` or `.` are skipped,
//!   mods load in name-byte order.
//! - The yuzu family (Eden and its forks): no mod.ini; the emulator's own list of switched-off add-ons (its settings file,
//!   `[DisabledAddOns]`) leaves mods out; every sub-folder counts; mod folders are sorted by name bytes and the first one that
//!   has a file wins it (yuzu `PatchManager::PatchRomFS`, `std::sort` by `GetName()`, `LayeredVfsDirectory` returns the first
//!   layer's file).
//! - fefw-recomp and EmblemWeave (which carries its own fefw-recomp): no mod.ini; a folder starting with `-` or `_` is off; mods
//!   are sorted by name ignoring case and the LAST one that has a file wins it (fefw-recomp docs/MODS.md "whose name sorts last
//!   wins", common.cpp installed_mods `_stricmp` sort, fs_romfs.cpp lays each overlay over the ones before). Code patches are
//!   read by the recomp rules, `.sites` hooks and DLL mods load.
//! - Ryujinx: no mod.ini; `games/<title id>/mods.json` switches mods off; mods are taken in the order Windows lists the folder
//!   (NTFS: names compared ignoring case) and the first one that has a file wins it (Ryujinx `ModLoader.AddFiles`: a later copy
//!   of a path already added is skipped).
//!
//! The rules are set once for the process (the app and the command line set them before any merge); unset = ObeliskChamber.

use std::path::Path;
use std::sync::RwLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    ObeliskChamber,
    YuzuFamily,
    Ryujinx,
    /// fefw-recomp.
    FefwRecomp,
    /// EmblemWeave: fefw-recomp's mod folder rules, its own patch reader (the recomp rules).
    EmblemWeave,
}

/// fefw-recomp d1c7ce4 game-build/release/fefw_build.py:285-305 and dump_hashes.json:4-5.
/// EmblemWeave 77351cc5 engine/fefw-recomp/tools/nso/prepare_exefs.py:28-41,87-93 and
/// recomp/games/fefw/config.py:16-18. Revisit with each release. ObeliskChamber abade846
/// recomp/games/fefw/config.py:19-22 lists both. Eden has no recomp build to check.
pub fn supports(k: Kind, v: crate::version::Version) -> Option<bool> {
    use crate::version::Version::{Base, Update};
    match (k, v) {
        (Kind::FefwRecomp | Kind::EmblemWeave, Update) => Some(false),
        (Kind::Ryujinx, _) => None,
        (_, Base | Update) => Some(true),
        _ => None,
    }
}

/// fefw-recomp and EmblemWeave share one mods-folder runtime.
pub fn fefw_family() -> bool {
    fefw_kind(kind())
}

#[derive(Clone, Debug, Default)]
pub struct Host {
    pub kind: Kind,
    /// Mod folder names (lower case) the emulator has switched off.
    pub off: Vec<String>,
    /// Ryujinx: switched-off paths (lower case, `/` separators); a mod is off when its path contains one, as Ryujinx matches.
    pub off_paths: Vec<String>,
}

static HOST: RwLock<Option<Host>> = RwLock::new(None);

pub fn set(h: Host) {
    *HOST.write().unwrap() = Some(h);
}

pub fn kind() -> Kind {
    HOST.read().unwrap().as_ref().map(|h| h.kind).unwrap_or_default()
}

/// The mod's `mod.ini` counts (ObeliskChamber only).
pub fn reads_mod_ini() -> bool {
    kind() == Kind::ObeliskChamber
}

/// The emulator has switched this mod folder off.
pub fn is_off(dir: &Path) -> bool {
    let g = HOST.read().unwrap();
    let Some(h) = g.as_ref() else { return false };
    let Some(n) = dir.file_name() else { return false };
    let n = n.to_string_lossy().to_lowercase();
    if h.off.iter().any(|o| *o == n) {
        return true;
    }
    let full = norm_path(&dir.to_string_lossy());
    h.off_paths.iter().any(|p| !p.is_empty() && (full.contains(p.as_str()) || format!("{full}/romfs").contains(p.as_str())))
}

fn norm_path(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

/// How deep below the mods folder a mod folder may be: the yuzu family reads only the title folder's own sub-folders.
pub fn mod_depth() -> u32 {
    if kind() == Kind::YuzuFamily { 1 } else { 4 }
}

/// Fortune's Weave's title ID, public with every copy of the game (ObeliskChamber
/// runtime/games/ObeliskChamber/ObeliskChamber_data.cpp).
const TITLE_ID: &str = "04007EF01F8AE000";

/// Emulator load/contents directories are per title. A GameData folder
/// alone cannot identify the game and a patch-only install has none.
pub fn game_mods(dir: &Path) -> bool {
    dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case(TITLE_ID))
        && !crate::code::find_mods(dir).is_empty()
}

#[cfg(test)]
#[test]
fn find_only_this_title_even_with_just_patches() {
    let base = std::env::temp_dir().join(format!("find-title-{}", std::process::id()));
    let game = base.join(TITLE_ID.to_lowercase());
    let other = base.join("0123456789ABCDEF");
    std::fs::create_dir_all(game.join("Patch/exefs")).unwrap();
    std::fs::create_dir_all(other.join("Wrong/romfs/GameData")).unwrap();
    assert!(game_mods(&game));
    assert!(!game_mods(&other));
    assert!(!game_mods(&base));
    std::fs::remove_dir_all(base).unwrap();
}

/// A folder named by the ID of another game, or of one of this game's DLCs: the recomps read nothing below it as a mod of the game
/// (runtime/src/services/common.cpp find_mods, in all three; ObeliskChamber lays a DLC's mods over that DLC's own files).
pub fn other_title(folder: &str) -> bool {
    loads_code_mods() && folder.len() == 16 && folder.bytes().all(|c| c.is_ascii_hexdigit()) && !folder.eq_ignore_ascii_case(TITLE_ID)
}

/// romfs_ext/ counts: patches of data files (`.ips`) and files taken out (`.stub`). ObeliskChamber (runtime/src/services/fs.cpp
/// lay_mods) and the yuzu family (src/core/file_sys/patch_manager.cpp ApplyLayeredFS); fefw-recomp and EmblemWeave don't read it.
pub fn reads_romfs_ext() -> bool {
    matches!(kind(), Kind::ObeliskChamber | Kind::YuzuFamily)
}

/// Folders starting with `-`, `_` or `.` are not mods (the recomps' way to set a mod aside; emulators read them all).
pub fn skips_prefixed() -> bool {
    kind() == Kind::ObeliskChamber || fefw_family()
}

/// `.sites` hooks and DLL code mods load (the recomps); an emulator loads only patch files.
pub fn loads_code_mods() -> bool {
    kind() == Kind::ObeliskChamber || fefw_family()
}

/// Code patches are read by the recomp rules (EmblemWeave, apps/emblemweave/src/patches.rs) rather than the emulator's.
pub fn recomp_patch_rules() -> bool {
    kind() == Kind::EmblemWeave
}

/// Code patches are read by fefw-recomp's own Set up reader (game-build/release/fefw_build.py parse_pchtxt).
pub fn fefw_patch_rules() -> bool {
    kind() == Kind::FefwRecomp
}

/// The host gives a file to the last mod in its order (fefw-recomp, EmblemWeave), so the merged mod must sort last.
pub fn last_wins() -> bool {
    fefw_family()
}

/// What Set up does when a mod's patch writes the instruction another mod hooks. ObeliskChamber leaves the patching mod out
/// (game-build/release/fefw_build.py `apply_exefs_patches`); fefw-recomp (same function) and EmblemWeave (docs/PATCHES.md, "Hook
/// sites and patch conflicts") stop.
pub fn on_patched_hook(patcher: &str) -> String {
    if kind() == Kind::ObeliskChamber {
        format!("Set up leaves {patcher} out because of this")
    } else {
        "Set up stops because of this until Fateloom merges them or one of the mods is switched off".into()
    }
}

/// What a program does with a mod's code patch that clashes with another mod's hook or patch, so what Fateloom has to do.
/// - ObeliskChamber's Set up leaves the mod's patches out by itself (`apply_exefs_patches`): a corrected copy beside them is enough.
/// - fefw-recomp's Set up stops at a patch on a hook, and where two mods add code in the same place (its `apply_exefs_patches`).
///   EmblemWeave's stops wherever two mods write different bytes (apps/emblemweave/src/patches.rs `can_build`). The yuzu family
///   applies everything (patch_manager.cpp `PatchNSO`). There the clashing file itself has to be switched off: all three read only
///   files that end in .ips or .pchtxt (EmblemWeave also .ips32), so another ending does it.
pub fn switches_files_off() -> bool {
    matches!(kind(), Kind::FefwRecomp | Kind::EmblemWeave | Kind::YuzuFamily)
}

/// Where two mods' patches write the same bytes, the last mod by name counts. EmblemWeave refuses them instead.
pub fn last_patch_counts() -> bool {
    kind() != Kind::EmblemWeave
}

/// Code a patch adds behind the game's own is run. EmblemWeave writes patches by their place in the file, where the fixed data comes
/// right behind the code (its tools/nso/nso_unpack.py stores the segments back to back), so added code would land in that data.
pub fn runs_added_code() -> bool {
    kind() != Kind::EmblemWeave
}

/// Only patch files directly in exefs/ that end in .ips or .pchtxt are read (fefw-recomp `collect_exefs_patches`, yuzu
/// `CollectPatches`); the others look in subfolders too, and at .ips32.
pub fn plain_patch_files() -> bool {
    matches!(kind(), Kind::FefwRecomp | Kind::YuzuFamily)
}

/// What the player has to do for changed code patches to count.
pub fn after_code_change() -> &'static str {
    match kind() {
        Kind::ObeliskChamber => "Run Set up (Rebuild the game code) before you play.",
        Kind::FefwRecomp => "Run Set up before you play.",
        Kind::EmblemWeave => "Build the game again in EmblemWeave before you play.",
        Kind::YuzuFamily | Kind::Ryujinx => "If the game is running, start it again.",
    }
}

/// What happens to a mod's code patches that Fateloom can't correct.
pub fn when_not_fixed(mod_name: &str) -> String {
    match kind() {
        Kind::ObeliskChamber => format!("Set up leaves out all of {mod_name}'s code patches"),
        k if fefw_kind(k) => "Set up stops until one of the mods is switched off".into(),
        _ => "The game can crash with both mods on".into(),
    }
}

fn fefw_kind(k: Kind) -> bool {
    matches!(k, Kind::FefwRecomp | Kind::EmblemWeave)
}

/// Load-order compare of two mod names: name bytes, or ignoring case for Ryujinx on Windows.
pub fn order(a: &str, b: &str) -> std::cmp::Ordering {
    order_for(kind(), a, b)
}

/// The load order with ObeliskChamber's mod priority: with [fs] mod_priority = last it sorts ignoring case (_stricmp,
/// runtime/src/services/fs.cpp romfs_mods sort), with first by name bytes; the other programs as `order`.
pub fn order_by(first_wins: bool, a: &str, b: &str) -> std::cmp::Ordering {
    if kind() == Kind::ObeliskChamber && !first_wins {
        order_for(Kind::FefwRecomp, a, b)
    } else {
        order(a, b)
    }
}

fn order_for(k: Kind, a: &str, b: &str) -> std::cmp::Ordering {
    if matches!(k, Kind::FefwRecomp | Kind::EmblemWeave) {
        // _stricmp: A-Z folded to lower case, every other byte as is (so '_' and '[' sort after the letters' upper case but
        // before their lower case)
        let fold = |s: &str| s.bytes().map(|c| c.to_ascii_lowercase()).collect::<Vec<u8>>();
        fold(a).cmp(&fold(b)).then_with(|| a.cmp(b))
    } else if k == Kind::Ryujinx {
        a.to_uppercase().cmp(&b.to_uppercase()).then_with(|| a.cmp(b))
    } else {
        a.as_bytes().cmp(b.as_bytes())
    }
}

/// The emulator's own settings that switch mods off, found from where its mods folder is: yuzu family `<user>/load/<title>` ->
/// `<user>/config/qt-config.ini` (on Linux also `~/.config/<name>/qt-config.ini`, the first that exists); Ryujinx
/// `<data>/mods/contents/<title>` -> `<data>/games/<title>/mods.json`. None for the recomps, or when the folder is not inside an
/// emulator's.
pub fn emulator_switches(kind: Kind, root: &Path) -> Option<std::path::PathBuf> {
    match kind {
        Kind::ObeliskChamber | Kind::FefwRecomp | Kind::EmblemWeave => None,
        Kind::YuzuFamily => {
            let user = root.ancestors().find(|a| a.file_name().is_some_and(|n| n.eq_ignore_ascii_case("load")))?.parent()?;
            let mut tries = vec![user.join("config").join("qt-config.ini")];
            if let Some(name) = user.file_name() {
                let cfg = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")));
                if let Some(c) = cfg {
                    tries.push(c.join(name).join("qt-config.ini"));
                }
            }
            Some(tries.iter().find(|p| p.is_file()).cloned().unwrap_or_else(|| tries[0].clone()))
        }
        Kind::Ryujinx => {
            let title = root.file_name()?.to_string_lossy().to_lowercase();
            let data = root.ancestors().find(|a| a.file_name().is_some_and(|n| n.eq_ignore_ascii_case("mods")))?.parent()?;
            Some(data.join("games").join(title).join("mods.json"))
        }
    }
}

/// Sets the rules of `kind` for this process, with the emulator's switched-off mods read for the mods folder `root`; says what
/// was read (empty when there is nothing to say).
pub fn apply(kind: Kind, root: &Path) -> String {
    let mut h = Host { kind, ..Default::default() };
    let note = match (kind, emulator_switches(kind, root)) {
        (Kind::ObeliskChamber | Kind::FefwRecomp | Kind::EmblemWeave, _) => String::new(),
        (_, None) => "Could not tell which emulator folder this is, so every mod counts as switched on.".into(),
        (k, Some(p)) => match std::fs::read_to_string(&p) {
            Ok(t) => {
                if k == Kind::Ryujinx {
                    (h.off, h.off_paths) = ryujinx_disabled(&t);
                } else {
                    h.off = yuzu_disabled(&t, root);
                }
                format!("Read the emulator's mod switches ({} switched off).", h.off.len())
            }
            // Ryujinx writes mods.json only once a mod is switched; yuzu's file may sit elsewhere
            Err(_) if k == Kind::Ryujinx => String::new(),
            Err(_) => format!("Could not read the emulator's settings ({}), so every mod counts as switched on.", p.display()),
        },
    };
    set(h);
    note
}

/// Title folder names are 16 hex digits; yuzu's settings file keys add-ons by the title id as a decimal number.
fn title_id(dir: &Path) -> Option<u64> {
    dir.ancestors().filter_map(|a| a.file_name()).map(|n| n.to_string_lossy().into_owned()).find(|n| n.len() == 16 && n.bytes().all(|c| c.is_ascii_hexdigit())).and_then(|n| u64::from_str_radix(&n, 16).ok())
}

/// The add-ons switched off for the title whose mods are in `mods_root`, from a yuzu-family settings file (`qt-config.ini`):
/// `[DisabledAddOns]` with `N\title_id=<decimal>`, `N\disabled\M\d=<name>`.
pub fn yuzu_disabled(config: &str, mods_root: &Path) -> Vec<String> {
    let Some(tid) = title_id(mods_root) else { return Vec::new() };
    let mut in_sec = false;
    let mut tids: std::collections::HashMap<String, u64> = Default::default();
    let mut names: Vec<(String, String)> = Vec::new();
    for line in config.trim_start_matches('\u{feff}').lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_sec = l.eq_ignore_ascii_case("[DisabledAddOns]");
            continue;
        }
        if !in_sec {
            continue;
        }
        let Some((k, v)) = l.split_once('=') else { continue };
        let parts: Vec<&str> = k.trim().split('\\').collect();
        match parts.as_slice() {
            [n, "title_id"] => {
                if let Ok(t) = v.trim().parse::<u64>() {
                    tids.insert(n.to_string(), t);
                }
            }
            [n, "disabled", _, "d"] => names.push((n.to_string(), v.trim().trim_matches('"').to_string())),
            _ => {}
        }
    }
    names.into_iter().filter(|(n, _)| tids.get(n) == Some(&tid)).map(|(_, m)| m.to_lowercase()).collect()
}

/// A JSON string body (after the opening quote) up to its closing quote, with escapes decoded (System.Text.Json writes `'`, `&`,
/// `+`, `<`, `>` and every non-ASCII character as `\uXXXX`).
fn json_string(s: &str) -> String {
    let mut v = String::new();
    let mut it = s.chars();
    let hex4 = |it: &mut std::str::Chars| -> Option<u32> { u32::from_str_radix(&it.by_ref().take(4).collect::<String>(), 16).ok() };
    while let Some(c) = it.next() {
        match c {
            '"' => break,
            '\\' => match it.next() {
                Some('n') => v.push('\n'),
                Some('t') => v.push('\t'),
                Some('r') => v.push('\r'),
                Some('b') => v.push('\u{8}'),
                Some('f') => v.push('\u{c}'),
                Some('u') => {
                    let Some(hi) = hex4(&mut it) else { continue };
                    let code = if (0xd800..0xdc00).contains(&hi) {
                        let mut look = it.clone();
                        if look.next() == Some('\\') && look.next() == Some('u') {
                            match hex4(&mut look) {
                                Some(lo) if (0xdc00..0xe000).contains(&lo) => {
                                    it = look;
                                    0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00)
                                }
                                _ => 0xfffd,
                            }
                        } else {
                            0xfffd
                        }
                    } else {
                        hi
                    };
                    v.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                }
                Some(o) => v.push(o),
                None => break,
            },
            o => v.push(o),
        }
    }
    v
}

/// The mods switched off in a Ryujinx `mods.json` (`{"mods":[{"name":..,"path":..,"enabled":false}]}`): the last part of each
/// switched-off path (Ryujinx matches a mod's folder when its path contains the listed one).
pub fn ryujinx_disabled(json: &str) -> (Vec<String>, Vec<String>) {
    // a small reader for this one shape: split into objects, read "path" and "enabled"
    let mut out = Vec::new();
    let mut paths = Vec::new();
    for obj in json.split('{').skip(1) {
        let obj = obj.split('}').next().unwrap_or("");
        let field = |k: &str| -> Option<String> {
            let at = obj.find(&format!("\"{k}\""))?;
            let rest = obj[at + k.len() + 2..].trim_start().strip_prefix(':')?.trim_start();
            if let Some(s) = rest.strip_prefix('"') {
                Some(json_string(s))
            } else {
                Some(rest.split([',', '}']).next().unwrap_or("").trim().to_string())
            }
        };
        if field("enabled").as_deref() == Some("false") {
            if let Some(p) = field("path") {
                paths.push(norm_path(&p));
                let p = p.trim_end_matches(['/', '\\']);
                // the listed path may end in the mod folder or in its romfs/exefs folder
                let mut parts = p.rsplit(['/', '\\']);
                let last = parts.next().unwrap_or("");
                let name = if ["romfs", "exefs"].iter().any(|k| last.eq_ignore_ascii_case(k)) { parts.next().unwrap_or("") } else { last };
                if !name.is_empty() {
                    out.push(name.to_lowercase());
                }
            }
        }
    }
    (out, paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yuzu_list_for_this_title_only() {
        let cfg = "[UI]\nx=1\n[DisabledAddOns]\nsize=2\n1\\title_id=72057594037927936\n1\\disabled\\size=1\n1\\disabled\\1\\d=Other Game Mod\n2\\title_id=81985529216486895\n2\\disabled\\size=2\n2\\disabled\\1\\d=Hard Mode\n2\\disabled\\2\\d=Update\n";
        // 81985529216486895 = 0x0123456789ABCDEF
        let off = yuzu_disabled(cfg, Path::new("/x/load/0123456789ABCDEF"));
        assert_eq!(off, vec!["hard mode".to_string(), "update".to_string()]);
        assert!(yuzu_disabled(cfg, Path::new("/x/load")).is_empty());
    }

    #[test]
    fn ryujinx_list() {
        let j = r#"{"mods":[{"name":"A","path":"C:\\R\\mods\\contents\\0123456789abcdef\\Kai\u0027s Mode","enabled":false},{"name":"B","path":"C:\\R\\mods\\contents\\0123456789abcdef\\Shops\\romfs","enabled":true},{"name":"C","path":"/r/mods/contents/0123456789abcdef/Titl\u00e9 \ud83d\ude00/romfs","enabled": false}]}"#;
        let (names, paths) = ryujinx_disabled(j);
        assert_eq!(names, vec!["kai's mode".to_string(), "titlé 😀".to_string()]);
        assert_eq!(paths[0], "c:/r/mods/contents/0123456789abcdef/kai's mode");
    }

    #[test]
    fn ryujinx_order_ignores_case() {
        assert_eq!(order_for(Kind::Ryujinx, "a mod", "B mod"), std::cmp::Ordering::Less);
        assert_eq!(order_for(Kind::YuzuFamily, "a mod", "B mod"), std::cmp::Ordering::Greater);
        // _stricmp folds to lower case: '[' (0x5b) and '_' (0x5f) sort before 'b', 'z_fix' before 'zz-merged'
        assert_eq!(order_for(Kind::FefwRecomp, "[HD] Textures", "Better Maps"), std::cmp::Ordering::Less);
        assert_eq!(order_for(Kind::FefwRecomp, "z_fix", "zz-Merged"), std::cmp::Ordering::Less);
    }
}
