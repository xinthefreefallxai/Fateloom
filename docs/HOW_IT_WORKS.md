# How Fateloom works

This is for contributors and curious mod makers. Players need only the [user guide](USER_GUIDE.md).

## What it reads

- **The game's own files**: the RomFS folder the player dumped from their own copy (plus, optionally, an update's RomFS of
  only the files it changed). This is the base of every comparison. Nothing from the game ships with Fateloom.
- **The mods folder**: every sub-folder with a `romfs/` (data) or `exefs/` (code) folder is a mod. Which sub-folders count,
  which are switched off and which mod wins a file depend on where the player plays (below).

## Data tables

The game's tables (`romfs/GameData/**/*.bin`) share one layout: a 0x20-byte header (file size, data size, pointer count,
label count), the data, a list of pointers into the data, a list of labels (named entry points), and a name block that is
also the string pool. Lists inside the data start with a 16-byte header (count, element size, a pointer to the elements).

- `table.rs` reads and writes a table byte for byte.
- `model.rs` splits a table into named objects (records, lists, strings) and lays it out again.
- `rows.rs` finds the row lists (from the row-number field or the pointer layout) and diffs two copies row by row (Myers),
  matching rows by name and ignoring row counters that shift on every insert.
- `merge3.rs` sets two mods' changes against the game's copy (a three-way merge). Rows only one mod changes or adds are
  kept. Where both change the same field of the same row, the player picks: A wins, B wins, or keep both.
- `write.rs` builds the merged table: the game's rows with both mods' planned changes, laid out again.

**Placement.** A table can hold groups of rows (for example a class's block of asset rows), and the row lower down takes
precedence. An added row never goes inside another mod's group: it moves past the end of that group. "Keep both" adds the
second mod's row as a new line below the end of the first mod's group.

**More than two mods.** `folder.rs` chains the mods in load order, winner first: the merge so far is A, the next mod is B.

**Other files** (models, textures, sound) can't be merged. The report names the copy that wins.

## Where the player plays

Each program reads a mods folder its own way, and the merged mod must follow the same rules to win (`host.rs`):

| | ObeliskChamber | fefw-recomp | EmblemWeave | Emulator (Eden's Switch 2 forks) |
|---|---|---|---|---|
| Switch a mod off | `mod.ini` (`romfs = off`...) or a `-`, `_` or `.` name | `-` or `_` name | `-` or `_` name | the game's Add-Ons list (`[DisabledAddOns]` in `qt-config.ini`) |
| Mod folders | up to 4 levels deep | up to 4 levels deep | up to 4 levels deep | only the title folder's own sub-folders |
| Load order | name bytes | names, A-Z folded to lower case (`_stricmp`), whole path | same as fefw-recomp | name bytes |
| Who wins a file | the first (or the last with `[fs] mod_priority = last`) | the last | the last | the first |
| Merged mod | `00-Merged` (`zz-Merged` when last wins) | `zz-Merged` | `zz-Merged` | `00-Merged` |
| Code patches | emulator rules, or recomp rules per mod (`patch_rules = recomp`) | fefw-recomp's own reader (8-digit addresses, off until `@enabled`) | recomp rules | emulator rules |
| `.sites` hooks, DLL mods | yes | yes | yes | no |

Sources: yuzu `PatchManager::PatchRomFS` (sorts by name, the first layer has the file); fefw-recomp `docs/MODS.md`,
`runtime/src/services/common.cpp` (`installed_mods`) and `fs_romfs.cpp` (each mod laid over the ones before);
fefw-recomp `game-build/release/fefw_build.py` (`parse_pchtxt`). Fortune's Weave is a Switch 2 game; Ryujinx and the Switch 1
emulators don't run it. The library still knows Ryujinx's rules (`ModLoader.AddFiles`: the first copy of a path wins;
`games/<title>/mods.json`), but the app doesn't offer it.

## Code report

`code.rs` reads each mod's `exefs/`: IPS/IPS32 and `.pchtxt` patches (by build ID), `.sites` hook lists and DLLs, plus an
optional `hooks.txt` (see [mod makers](MOD_MAKERS.md)). It reports two mods writing the same bytes, two mods hooking the same
place, a patch over another mod's hook, and (with a function list) one function changed by several mods. The PC port's own
hook places are read from the player's install, so a mod hooking one of them shows up before the game runs. The player can
point to the hook list, else `find_game_sites` looks in the folder of the game's exe (first match wins):

| Program | Hook list | Source |
|---|---|---|
| ObeliskChamber | `ObeliskChamber.sites`, else `tools/build/recomp/games/fefw/builds/<build>/main.sites` | ObeliskChamber `game-build/release/fefw_build.py` (write_lifted_sites), `game-build/scripts/make-release.ps1` |
| fefw-recomp | `fefw.sites`, else `tools/build/recomp/games/fefw/main.sites` | fefw-recomp `game-build/release/fefw_build.py` (write_lifted_sites), `game-build/scripts/make-release.ps1` |
| EmblemWeave | `fefw.sites` | EmblemWeave `apps/emblemweave/src/engine.rs` (copies it beside fefw.exe) |

The list beside the exe is the one the game was built with: the port's sites, then the sites the installed mods add after a
`# ---- added by mods` line. Fateloom reads only the part above that line. A list's game version is its `@nsobid` line, else
a build ID in its heading comment, else its folder's name; a list for another version gives no sites. A build ID may be
given as its start (16 or more hex digits).

## The merged mod

`00-Merged` (or `zz-Merged`) holds only the merged files plus:
- `merged_by_obelisk_modmerge.txt`: the marker. Fateloom replaces or removes a folder only when it has this file.
- `merge_inputs.txt`: what the merge was made from (mods, switches, the files' sizes and times, merged copies by content).
  Fateloom compares it on every read to say when the merge is out of date; ObeliskChamber also checks it at start.
- `picks.tsv`: the picks, each tied to the mod it was made against, kept when the merge is made again.
- `dll_edits.tsv` (ObeliskChamber): the DLL mods' table edits the merged mod already holds.

## ObeliskChamber's DLL capture

DLL mods edit tables in memory while the game runs. With the game's exe set, Fateloom starts ObeliskChamber once with
`--capture-edits <folder>`: it runs each DLL's edits on the game's own files (twice, to spot edits that change between runs, and
all together, to spot edits that build on each other), writes the results and quits. Steady edits are merged; the others are
left to the game. The runtime side lives in the ObeliskChamber repo.
