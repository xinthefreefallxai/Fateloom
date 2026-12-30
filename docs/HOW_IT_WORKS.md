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
also the string pool.

- `table.rs` reads and writes a table byte for byte.
- `sheet.rs` reads a table as the game's own sheets. Each sheet carries a descriptor that names its columns, their types,
  sizes and places in the row, so every row, string, list and reference is known exactly, with no guessing (the layout is in
  the file's header comment). Lists start with a 16-byte header (count, item size, a pointer to the items). A sheet is a list
  of rows, or a list of groups of rows. Every table of the game reads and writes back the same except two template files,
  which are left whole. Bytes outside every sheet (old list items some mod tools leave behind) are dropped; anything unknown
  inside a sheet refuses the file, and the merge then leaves that file whole.
- `merge.rs` merges any number of mods' copies of one table against the game's copy:
  1. Each mod is compared with the game's copy on its own (rows matched by key where the key names one row, else by content,
     in order; removed and added rows that are mostly alike are paired as one changed row, in the way that makes all pairs the most alike together; with more than
     about 600 on both sides, only rows at most 64 places off are looked at, and the table is refused when most rows look like another's). What is left is that mod's own
     changes: rows changed or removed, and rows added after a game row.
  2. All mods' changes are put together. Each column takes the one new value mods gave it. A column mods set in different
     ways, a row one mod removed and another changed, or one new key added in different ways is a conflict: the mod that wins
     files in the load order wins it, unless the player picks another mod's version.
  3. Rows several mods add after the same game row are all kept, each mod's run whole, the winner's lowest (the lower of two
     matching rows wins in game). A row several mods add alike is written once.
  4. For a row without a key of its own (for example AssetTable's), "Keep both" writes every version, the winner's lowest.
  5. Groups merge by their keys, and the rows inside a group the same way.
- The result is checked before it is used: every mod's change must be in it (or have lost a conflict), and the merged sheets
  are written, read back and compared.

`model.rs` is the older object view of a table, still used by `compare`.

**Picks** are saved in `picks.tsv` (format 2): file, sheet, row, column or "whole row"/"added row", and the chosen mod (or
"Keep both"), with tabs, line breaks and backslashes escaped. A saved pick that answers nothing this time is kept for later.

### Each mod's copy, before the merge

`copies.rs`, run on every copy of a table that takes part:

- **Made for the version before the update.** A table made from 131072's file holds that version's values everywhere the mod changed
  nothing. Compared with 1.2.0's file, those look like the mod's changes and undo the update. When the older file is at hand, the
  places where the two versions differ decide: a copy that has the older value in most of them was made from it. Its changes are then
  worked out against the older file and put on the newer one (a place both changed goes to the mod). This is done for a table only one
  mod changes too. The older file is the base's copy when the update's RomFS holds only its changed files (`[fs] romfs_patch`), else the
  one in the folder the player gives. An update can also add a column or change a column's type (1.2.0 did both): the older
  file and the mod's copy get the new columns first. A new column holds what most rows of the updated table have there, and a changed
  type holds what the game's own rows became. When that can't be told (a row
  of the mod's own in a sheet where each row has its own value in the new column, a value the game's rows never had, or a change
  in a column the update took out), the table is left whole. Without an older file, nothing is checked. A mod made to bring the older values back looks the
  same as one made from the older file, so its values are not kept.
- **Patches of data files** (`romfs_ext/<path>.ips`, ObeliskChamber and the Eden family). Their places are byte offsets in the file they
  were made for, and the game applies them to the merged file, where rows have moved. So each mod's patch is applied to its own copy, or to
  the game's file, and merged as that mod's copy. The merged mod ships a patch without any change under the same name: of two patches
  for one file the game uses the winning mod's (`RomfsExt` in ObeliskChamber's `runtime/src/services/fs_romfs.cpp`). A patch can be
  made for the game's file, the one from before the update, or as an add-on for another mod's file (the winner's, where the game runs
  it). It is put on each, and the best fit counts: the fewest records that begin or end with a byte that is there already (a tool that
  compares two files writes none on the right one), then the fewest rows changed. When that is even, it is taken as made for the
  game's file, and the report says so if the others would give something else.
- **Files taken out** (`romfs_ext/<path>.stub`). One mod's stub takes a file or folder out whoever has a copy, a merged one too, so the
  file is not merged and the report names the mod.

**Other files** (models, textures, sound) can't be merged. The report names the copy that wins.

**Not handled yet:** a mod that moves a keyed row to another place keeps it at the game's place (same rows, order differs);
`romfslite` files; `[fs] romfs_ext = false`; mods for a DLC, which the recomps
lay over that DLC's own files (a folder named by a DLC's ID or another game's is left out, as in their `find_mods`).

## Where the player plays

Each program reads a mods folder its own way, and the merged mod must follow the same rules to win (`host.rs`):

| | ObeliskChamber | fefw-recomp | EmblemWeave | Emulator (Eden's Switch 2 forks) |
|---|---|---|---|---|
| Switch a mod off | `mod.ini` (`romfs = off`...) or a `-`, `_` or `.` name | `-` or `_` name | `-` or `_` name | the game's Add-Ons list (`[DisabledAddOns]` in `qt-config.ini`) |
| Mod folders | up to 4 levels deep | up to 4 levels deep | up to 4 levels deep | only the title folder's own sub-folders |
| Load order | name bytes (ignoring case when the last wins) | names, A-Z folded to lower case (`_stricmp`), whole path | same as fefw-recomp | name bytes |
| Who wins a file | the first (or the last with `[fs] mod_priority = last`) | the last | the last | the first |
| Merged mod | `00-Merged` (`zz-Merged` when last wins) | `zz-Merged` | `zz-Merged` | `00-Merged` |
| Code patches | emulator rules, or recomp rules per mod (`patch_rules = recomp`) | fefw-recomp's own reader (8-digit addresses, off until `@enabled`) | recomp rules | emulator rules |
| `.sites` hooks, DLL mods | yes | yes | yes | no |

fefw-recomp's launcher can reorder mods by renaming them `01-<name>`, `02-<name>`...; a merged mod renamed that way is renamed
back to `zz-Merged` so it sorts last again (`launcher/src-tauri/src/mods.rs`, `reorder_top_level_mapped`). ObeliskChamber
with the last mod winning sorts with `_stricmp` (`runtime/src/services/fs.cpp`, the romfs mod sort).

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

### Hooks against the game's code

`movehook.rs` compares each `.sites` hook with the code the game will run. It only reports; no mod is changed (for a patch on a
hook, see the next section).

- **The game's code** is the `main` the recomp runs: the one its settings file names (`[fs] main`, else `[fs] exefs`), else the one
  Set up unpacked, `exefs/main` in the folder of its exe (release package) or `game/dump/exefs/main` (source tree). Set up
  writes the mods' patches into that file, so patches are looked up by address, not by comparing code. Set up unpacks the game's own packed file; Fateloom reads plain and LZ4 files only.
- **Changed by a mod:** a patch for the same build covers the hooked instruction (the mod's own patch counts too). Set up refuses
  that: ObeliskChamber leaves the patching mod out (`apply_exefs_patches`), fefw-recomp and EmblemWeave stop.
- **Whole `main` files:** only ObeliskChamber uses them (`layered_picks`, `collect_layered`): the first by name, left out when it is
  for another build or shorter, else its changed bytes count as patches, so it never moves code. Off with
  `[mods] layered_exefs = off` or the recomp patch rules. `exefs = off` in a mod's `mod.ini` leaves out its patches and whole
  files, not its hooks. Such hooks give way when another mod's patch is on them (`sites_for_patches`).
- **Moved:** the hook is for another game version, and that version's `main` is at hand: the player gave it, or ObeliskChamber kept
  it after a version switch (`build/versions/<build ID>/exefs/main`, `build_paths`). A mod with hooks for the game's own version
  is checked by those alone.
- **Finding a place again** (`locate`): call targets, page addresses and load offsets are left out of each instruction, since a
  new build changes them. The place is where the most instructions in a row are the same (up to 64 each way, at least 12), and
  must be the only such place in both versions. With equal places on either side, how far the code around the hook moved
  decides. Anything else is "no place is clearly the same".

### A patch on another mod's hook

`codefix.rs`. This is how it works for ObeliskChamber; "The other programs" below has the differences. Set up leaves out every patch of a mod that writes a hooked instruction
(`apply_exefs_patches`). The player picks who counts at that spot, and Fateloom writes a copy of the patching mod's code patches and
whole code files to `00-Fateloom code/<mod>/exefs`. Set up still leaves the original out and applies the copy.

- **The hook wins** (the default): the copy leaves out the bytes it writes to the hooked instruction, so the hook runs over the
  game's own code there.
- **The patch wins:** Set up accepts no write on a hooked instruction, so the copy goes around it. The instruction before it becomes
  a branch to the free end of the last page of the game's code, where that instruction, the patched one and a branch back stand
  (`exefs/fateloom/<build>.ips`; `arm.rs` moves them). The hook stays set and never runs. Not possible when the game reaches the
  spot any other way (a direct branch to it, a function's start), when the instruction before is hooked, changed by another mod or
  a call, when one of the two can't be moved, when the spot is the comparison before a jump table (the lifter reads the number of
  cases there), when there is no free space, or when another midhook is within 0x4000 bytes: the way around cuts the game's
  function in two, and the lifter may then not call that hook.
- **Why not both:** running the hook and then the patched instruction does both changes at once, which neither mod expects.
- **The game's own code** is needed for the patch to win: the `main` beside the player's game files (packed as in the dump:
  `zbic.rs` unpacks it and checks the hash the file gives), a copy without mods that Set up made (`build/exefs_base`, gone when it is done), or the
  one the recomp runs. Only a file for the game version the recomp is set up with counts. Set up writes the mods' patches into that last one and lists them in
  `exefs_mods.txt`; it is used only when it holds just what those mods' files say now, and what our own copies replaced is in
  the marker file. A pick that can't win for want of this code is kept, and nothing is written until it can or the player picks
  again.
- **Load order:** of whole code files the first mod by name counts (`layered_picks`), so the copy sorts first. Of patches on the
  same bytes the last mod counts, which the copy's place would change: see the next section for who counts then. Patch files for
  another game version that overlap another mod's stay out of the copy.
- **Not merged either:** a whole `main`, a code file another mod replaces too, whole code files in a folder that sorts before the
  copies, a mod with a file Fateloom can't read, and a patch on one of the port's own hook places (Set up refuses the copy too;
  only known when the port's hook list is found). The hook can't win over a change of several instructions in a row.
- **Not seen:** related changes a few instructions away from the spot (the copy keeps those), and a jump to the spot through an
  address worked out while the game runs.
- **Stale copies:** if the hook mod goes away and Set up runs before Fateloom does, the copy is applied before the original. The
  original's change at the hook can then stay out, because both want the same free space for added code.
- **The folder** carries `fateloom_code.txt`. Only a folder with it is replaced or removed, and Fateloom doesn't read it as a mod.
  Fateloom compares it with the mods on every read, and Weave refreshes it.

### Two mods' patches on the same code

`clash.rs` and `codefix.rs`, in `main`. Needs the game's own code without any mod in it: once Set up has written
the mods into the `main` the recomp runs, only the one from the dump will do. Without it nothing is compared, and what our folders
hold already stays as it is.

- **What Set up does:** it applies the mods by name, ignoring case (`mod_sort_key`, `[mods] exefs_order`), and a later mod's bytes
  stand over an earlier one's. So parts of the earlier mod's change can stay around the later one's.
- **A clash in code** is a row of changed instructions of one mod that meets another mod's, unless they agree on every instruction
  both write. An instruction written as the game has it counts only where another mod changes it. A mod that wins gets its whole
  row, and where only the loser changed something, the game's own instruction comes back. Rows that meet through a third mod are one
  clash.
- **A clash in data** is just the bytes both write.
- **Picks:** without one, nothing is written and Set up does as above. With one, the winner's piece is written again to
  `zz-Fateloom code/exefs/<build>.ips`, which Set up applies last. A mod whose name sorts after that folder can't be handled. The
  picks are in that folder's `fateloom_code.txt`, by address; a pick still counts while the clash
  overlaps the place it was made for.
- **Not compared:** a mod with a patch outside the code, the data and the empty memory behind it (the recomp patch rules: and the data), or with
  text in a `.pchtxt`. Its overlaps are only listed, nobody can win a clash it is part of, and a mod that shares free space with it isn't
  compared either.
- **With a copy of ours in play** (a hook, or moved code) there is always a winner, by default the last mod by name, since the copy
  comes first and the order would otherwise change.
- **Added code in the same place:** the space behind the game's code up to the end of the page is free, and a second mod that writes
  there is left out whole (`cave_owner`). Its copy has that code moved to where nobody else's is (`relocate`). When only the first mod's
  can move, that one goes, and a copy of the second mod's patches as they are keeps the place from the first mod's own files. Direct branches, `adr`
  and loads by distance are changed on both sides, and followed from the mod's own patches through the added code. Nothing is
  moved when a way in or out can't be followed (a page address, a stored pointer, code reached only another way), when there is no
  room, or when the free space behind the fixed data is what both want (even the same bytes). An address the mod works out piece by piece in registers is
  not seen.
  When code can't be moved but every byte both write there is the same (one author's mods often carry the same helper code), the copy
  leaves those bytes to the other mod instead. That copy only works beside the other mod: when that one is removed, the copies have
  to be updated before Set up.
- **Not seen:** that one mod's changes in different places need each other, and two patches that change different instructions
  without touching.
- **Stale:** as with the copies, a mod that goes away must be taken out by Fateloom too before Set up runs, or its piece stays in.

### The other programs

What they do with a clash, read from their source:

| | A patch on a hooked instruction | Two patches, different bytes | Added code in the same place | Patch files read |
|---|---|---|---|---|
| fefw-recomp (`game-build/release/fefw_build.py` `collect_exefs_patches`, `apply_exefs_patches`, d1c7ce4) | Set up stops | the last mod by name counts | Set up stops, also for two files of one mod | `.ips`, `.pchtxt` directly in `exefs/` |
| EmblemWeave (`apps/emblemweave/src/patches.rs` `can_build`, 516176d) | the build stops | the build stops | as for any other bytes | `.ips`, `.ips32`, `.pchtxt`, subfolders too |
| Eden family (yuzu `patch_manager.cpp` `CollectPatches`, `PatchNSO`) | no hooks | the last mod by name counts | the last mod overwrites the first one's code | `.ips`, `.pchtxt` directly in `exefs/` |

None of them leaves a clashing mod out, so a copy beside it is not enough (`host.rs` `switches_files_off`):

- **One file:** all corrected patches for a game version go into `00-Fateloom code/exefs/<build>.ips`, so that no two files write the
  free space.
- **Switched off:** each patch file that is corrected there gets `.fateloom-off` at the end of its name, which none of them reads.
  Its bytes don't change. Fateloom still reads it as the mod's patch. When the mod is updated and the real file is there again, that
  one counts; if it has to be switched off too, the older one is kept with `.old1` (`.old2`...) behind its name. Files are switched on first, then the folders are written, then files
  are switched off. `remove_all` switches every file on again, also when the folder with the marker is gone.
- **The name** is the build ID in capital letters: yuzu compares it with `HexToString`, which gives capitals. A mod's `.ips` named in
  small letters does nothing there, so it is left out of the comparison.
- **Eden family:** two mods that write the same bytes in the free space do no harm, so both stay as they are. A copy folder that is switched off
  in the emulator is reported, since the mods' own files are off too.
- **EmblemWeave** has no last word by name, so nothing goes to `zz-Fateloom code`. Each loser's patch is corrected instead, and the picks
  are in the first folder's marker. Without a pick nothing can be written, since its build stops anyway.
- **EmblemWeave and added code:** it writes patches by their place in the file, into a `main` whose parts are stored back to back
  (its `tools/nso/nso_unpack.py`). What a patch writes behind the game's code, or in the data, so ends up elsewhere. Fateloom doesn't
  compare such mods there and says so.
  Not looked at: its `exefs_patches/` folders, and what stops its build with one mod alone (a patch for another version, a file that
  isn't named for one, two files of one mod that differ).
- **fefw-recomp** also stops at a jump into another of the game's code files, and at a write behind the data. Such a mod is left
  out of the merge, so that Set up names the mod itself.

`core/examples/codepairs.rs` checks all this on a folder of real mods: every two that touch, for each program, with either one
winning, and as many at once as go together. It reads the result again the way each program does.

Not covered: patches removed since the last Set up (they are still in the game's `main`), hooks a DLL makes on its own, code outside `main`, and a function whose meaning changed around an unchanged hook.

## Hook helper

`hooks/` builds `fateloom_hooks.dll`, a code mod that Fateloom puts into `00-Fateloom hooks/exefs/` (`core/src/hookmod.rs`). It
changes no file of another mod and needs nothing from the recomp.

The clash it solves: entry hooks and midhooks at one address run in the order they were registered, and the first that returns
nonzero ("handled") ends the chain (ObeliskChamber, fefw-recomp and EmblemWeave `runtime/src/core/hooks.cpp`,
`runtime/include/nxrt/hooks.h`). Mods register in folder name order (`runtime/src/services/mods_dll.cpp` load_dll_mods, start_all).
Inline hooks all run, so they need nothing.

How it gets between (`hooks/src/win.rs`): its folder sorts first, so its `nxmod_early` runs before the next mod loads. It registers
with `LdrRegisterDllNotification`; in each DLL loaded after it that exports `nxmod_init`, it points that export and `nxmod_early`
at stubs of its own, in memory. When the runtime calls them it swaps the four hook functions in the mod's own `NxModApi` table and
calls the real function. Every hook is still registered with the runtime one to one, during its own mod's start, so ids,
`hook_remove` and the runtime's clean-up of a mod that declines work as before.

The order (`hooks/src/chain.rs`), from what each hook is seen to answer:

| Goes | What it was seen to do | Why there |
|---|---|---|
| First | Handled the call after running the game's function itself (`call_guest` came back through this place) | Everything else runs once, inside it |
| Next | Always let the game carry on, or not called yet | Loses nothing by going before a replacement |
| Last | Handled the call without the place being reached again | It hides only another one like it; there the player's choice goes first, then the load order |

### Two that replace the same function

When a hook handles a call without running the game's function, and another mod's hook there is known to do the same, both are asked,
each with the registers the call came with. `hooks/src/join.rs` picks the answer the way the tables are merged: the game's own
answer is the base, a mod that gives the same one changed nothing, and the one that did change it wins. Two different changes of one
answer: the player's choice, then the load order, and the place is reported as `differ`.

This happens by itself only at an entry hook of a function that only reads (`hooks/src/reads.rs`): its ARM64 code, and that of every
function it calls, is followed in the game's memory, and has no store outside the stack, no atomic, no call through a pointer or
into another module, and no system instruction. Then running it once more for its answer changes nothing. A hook of another mod
inside that code also rules it out. Everywhere else only the first runs, unless the player lets all run (`both` in
`hooks_first.tsv`); then the one that counts runs last, so what it writes stays.

Limits: `call_guest` gives back x0 only, so for an answer in a vector register (decimal numbers) the game's own is not known, and
two different answers there count as `differ`. The check reads the code as it is in memory: a code patch the port compiled in but
did not write there is not seen, nor are the port's own hooks inside the function, which run once more when the game's version is asked.
Only the game's function is checked: both mods' replacements run, with whatever else they do.

A hook that ran before one that wraps is not run again inside it, so each hook gets one turn for each call. The exception is a hook
seen to call the function for a purpose of its own and then let the game carry on: the others see that call too.

Until something is seen, the order is the runtime's own, so of two mods that replace the same thing either may win once while the
helper learns. `hooks_seen.tsv` keeps what was learned for the next start;
`hooks_first.tsv` holds the player's choices. Both know a mod by its folder's name without a launcher's `NN-` number. A midhook that runs the rest of the function itself counts as replacing: the
lifter gives the site's own function no callout, so the place is not reached again (`recomp/nxrecomp/program.py` lift_function; EmblemWeave's calls it at a function's
start, and there it counts as wrapping).

EmblemWeave catches a C++ exception out of a hook, goes on with the next and drops the hook at the third (its `hooks.cpp`
invoke_site_hook). After its first exception a hook therefore runs from its own registration, so the later ones count against
the right mod; the first may be logged against another. EmblemWeave's start-up notice about mods at the same place still names
the runtime's own order.

Not covered: function pointers a mod swaps in the game's own tables (`make_writable` and `make_function`), code patches, native Linux code mods (`.so`), and mods that load before the helper (reported).
`hooks/tests/runtime.rs` runs the built DLL between a made-up runtime and made-up mods; CI runs it on Windows.

## The merged mod

`00-Merged` (or `zz-Merged`) holds only the merged files plus:
- `merged_by_obelisk_modmerge.txt`: the marker. Fateloom replaces or removes a folder only when it has this file, and writes nothing until every file has merged.
- `merge_inputs.txt`: what the merge was made from (the program and its mod order, mods, switches, every clashing file, the
  files' sizes and times, merged copies by content).
  Fateloom compares it on every read to say when the merge is out of date; ObeliskChamber also checks it at start.
- `picks.tsv`: the picks, each tied to the mod it was made against, kept when the merge is made again.
- `dll_edits.tsv` (ObeliskChamber): the DLL mods' table edits the merged mod already holds.

## ObeliskChamber's DLL capture

DLL mods edit tables in memory while the game runs. With the game's exe set, Fateloom starts ObeliskChamber once with
`--capture-edits <folder>`: it runs each DLL's edits on the game's own files (twice, to spot edits that change between runs, and
all together, to spot edits that build on each other), writes the results and quits. Steady edits are merged; the others are
left to the game. The runtime side lives in the ObeliskChamber repo.
