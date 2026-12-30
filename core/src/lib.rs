//! Fateloom: merges mods that change the same game files.
//!
//! Every input file comes from the player's own machine: the game's original from their dump (the base of a three-way merge) and
//! each mod's copy. Nothing from the game is in this crate; its tests build their own small files.
//!
//! - `table`: the game's data tables (`romfs/GameData/**/*.bin`): read and write, byte for byte.
//! - `sheet`: a table as the game's own sheets (columns with types, rows, groups of rows), read exactly and written back.
//! - `merge`: any number of mods' copies of a table merged sheet by sheet against the game's (conflicts, picks, keep both).
//! - `code`: code conflicts in the mods folder (same bytes patched, same hook site, a patch over a site, one function changed
//!   by several mods).
//! - `clash`: two mods' patches on the same code: whose piece counts, and moving added code.
//! - `codefix`: a patch on another mod's hook: a copy of the patches without that spot, so both mods run.
//! - `movehook`: the game's code: whether each hook still stands where it should, and where a moved place went.
//! - `folder`: a whole mods folder: every RomFS clash merged in load order into one more mod, `00-Merged`.
//! - `hookmod`: Fateloom's hook helper in the mods folder (`hooks/`): add, remove, what it saw, the player's choices.
//! - `host`: where the player plays (ObeliskChamber or an emulator) and that host's rules for a mods folder.
//! - `model`: a table as named objects (records, arrays, strings), for comparing two copies wherever each put things.

pub mod code;
pub mod copies;
pub mod folder;
pub mod hookmod;
pub mod host;
pub mod model;
pub mod sheet;
pub mod merge;
pub mod arm;
pub mod clash;
pub mod codefix;
pub mod movehook;
pub mod table;
pub mod zbic;
