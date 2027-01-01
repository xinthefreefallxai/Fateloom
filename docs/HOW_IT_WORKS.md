# How Fateloom works

This is for contributors and curious mod makers. Players need only the [user guide](USER_GUIDE.md).

## What it reads

- **The game's own files**: the RomFS folder the player dumped from their own copy (plus, optionally, an update's RomFS of
  only the files it changed). This is the base of every comparison. Nothing from the game ships with Fateloom.
- **The mods folder**: every sub-folder with a `romfs/` (data) or `exefs/` (code) folder is a mod. Which sub-folders count,
  which are switched off and which mod wins a file depend on where the player plays (below).

## Game versions

Run `fateloom-cli versions <mods folder> --romfs <game romfs> [--patch <update romfs>] [--plays-on <program>]`.
For a full updated dump use `--older <131072 romfs>` in place of `--patch`. When playing 131072, the same option can name the complete
1.2.0 RomFS for comparison only. Every selected RomFS folder must contain GameData. A patch cannot inherit its version
from the unpatched folder alone. The listing and `code` also accept
`--game-code <main>`, `--game <install folder>` or `--main <build ID>`. The listing gives the evidence and confidence for
each mod. A release number can be the author's own version of the mod, so names and release numbers never decide a merge.

`version::inspect` returns the game, all mod verdicts, warnings and the filtered code scan. Call `Report::check()` before
adopting a folder, capturing edits or writing anything. Use the returned scan for code checks, planning and writing. Pass
the same choices to `version::inspect_choices` and `folder::merge_folder_with_choices`. `Choice::Keep`
overrides a guess based on rows, texts or layouts for the selected game version. It cannot override columns, patch offsets
or code. `Choice::Update` requests conversion and `Choice::Automatic` clears either choice. The ordinary `merge_folder` uses saved choices.

- The main build IDs come from ObeliskChamber abade846 `recomp/games/fefw/config.py` lines 19–22. AssetTable, Costume
  and Skill have different column counts, types and row sizes in the two dumps. A known mismatch between game tables
  and code stops the merge. An unknown build has unknown support. fefw-recomp d1c7ce4
  (`game-build/release/fefw_build.py` lines 285–305 and `dump_hashes.json` lines 4–5) and EmblemWeave 77351cc5
  (`engine/fefw-recomp/tools/nso/prepare_exefs.py` lines 28–41 and 87–93, `recomp/games/fefw/config.py` lines 16–18)
  can only build 131072. Recheck those limits when a new version ships.
- A patch's build ID, a hook list's `@nsobid`, a whole main file and known columns are direct evidence. With both dumps,
  Fateloom checks other layouts against the originals and counts untouched rows where the originals differ. A likely
  match needs at least three rows, four times as many matches as the other side and agreement from a second count by
  field. Below 32 matching rows, even one opposite row leaves the result uncertain. This is a clue to the source table,
  never a guarantee of author intent. Every table is checked independently. Small samples can also contribute
  to a joint verdict. Missing anonymous rows cast no votes. One matching part cannot clear a mismatch elsewhere. A DLL alone gives no version. Uncertain mods stay in.
  When no changed row matches, individual fields, sheet lengths and row order can prompt a warning or
  an update offer. Those clues alone never exclude a mod. With both dumps, tables added by a mod and
  compatible tables present only in the selected version need no missing-original warning.
- A mod can ship a patch or hook list per build. Only the matching alternatives count. A loose table or another
  required part for the wrong version excludes the entire mod from both merges, including captured edits. Its original
  files stay as they are, even if a patch was previously switched off. The game can still give it a file, load its DLL
  or build in matching code. EmblemWeave may stop at a patch with no matching sibling
  (`apps/emblemweave/src/patches.rs` lines 836–846). Keep the other versions' paths through
  version inspection so a corrected mod never leaves an orphaned patch enabled. A mod with no
  matching patch stays out of both merges. EmblemWeave needs it switched off, replaced with a
  matching release or explicitly named with `--leave-out-code` before the code merge can succeed.
- Disabled code gives no version evidence. Set up can retain sites for switching
  (ObeliskChamber `common.cpp` 684–694, `fefw_build.py` 2029–2038). Check matching patches and hooks
  against excluded mods before filtering. `Scan::keep_copies` lists clashes and unchecked saved updates
  that prevent changing the code copies. Check `Report::unchecked_updates` before presenting a code plan. Switched-off files still count for Undo. Supply the table folders
  to `code --resolve` when replacing copies.
  Shared hooks alone do not block unrelated copies. Equal writes to ordinary game bytes are harmless.
  ObeliskChamber and fefw-recomp reserve padding even for identical writes
  (`fefw_build.py` 1652–1658 and 654–661 respectively). Without the original code, keep the copies unchanged.
- Even an excluded folder can win a file. The merged result must sort ahead of it, including when
  the fitting or updated table now agrees with the game. An excluded data patch gets the same winning
  no-op as a merged patch. A stub still removes the file.

### Checking the originals

`version::originals::check_romfs` is a read-only folder check for selection or import. It checks known
column layouts and compares existing `Old/GameData` backups byte for byte, skipping a backup identified
as the other version. It never substitutes a backup. A different backup is a clue, not proof. Without
one, changes that preserve the layout can escape this check. The independent shared-cell warning below
also works without backups. Neither check needs a distributed list of game hashes.

`version::originals::check_runtime` compares every effective `GameData/**/*.bin` with the selected dump,
including names present in just one tree. ObeliskChamber reads the update over the base
(`runtime/src/services/common.cpp` 461–462, `fs.cpp` 635–644). fefw-recomp uses the base alone
(`common.cpp` 378, `fs.cpp` 492–515). Use `--game` to name the install when its settings are elsewhere
than beside the mods folder. Files outside the merge still come from that installation.
ObeliskChamber ignores a leftover patch for 131072 (`fefw_main.cpp` 1046–1057).
Packed .nup files have no loose tree to compare. A preview omits incompatible captures and
sets `FolderReport::capture_used` to false so the player can record them again.
Refresh refuses a known mismatch before capture or reuse. A loose-table merge warns. A capture
taken through Fateloom records local fingerprints of all original tables before and after the run.
A different or incomplete record prevents reuse even after the player corrects the settings.
A marked Fateloom capture with no record needs a new capture. An unmarked external capture
can only be checked against the current installation
when known. Fateloom warns that its original inputs cannot be verified.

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
  inside a changed sheet stops the write.
- `merge.rs` compares each mod with the selected original. Unique keys and exact, unique rows can be
  followed across moves. A removed key and a new key are a deletion and an addition. If two mods introduce
  the same key, one definition wins by pick or load order. New duplicate keys stop the merge. The repeated
  key on children inside a group is allowed.
- Between matching neighbours, equal-length runs of unnamed rows are compared by position. A substantial
  replacement against a different edit is a whole-row choice. A same-length shift of exact anonymous rows
  can also be an edit in place. In that case, a tie in the alignment, or incompatible permutations, the
  decision is the whole affected list. A single changed version is taken intact. Otherwise a normal saved
  choice picks a mod's entire list or the game's, defaulting to load order. Other groups merge separately.
- New rows follow their preceding surviving original. At one position the winner's run comes last
  on a tie. Equal additions there coalesce, ignoring writer-specific header numbers. Repetition
  within one input survives. “Keep both” emits one copy per distinct version in reverse priority order.
  In an appearance list, the same rule at two positions remains at both, even if only a part row
  separates them. This includes identical new names with conditions. Only the first occurrence keeps
  the name and label, so the result can be merged again. Mods can hold the same new looks in opposite
  orders. The winner's order then stays whole, a lower mod gives way where it contradicts it, and a
  note names them. Other new names in a flat list still have one owner across positions.
  In other lists and groups, keep a shared entry once at the winning position if each donor
  adds it once and the original list has no equivalent rows. Otherwise keep the separate positions,
  since repetition may be intentional. The report explains both decisions. It also says when one mod
  puts an entry in place of a game row that another mod adds elsewhere, as both stay.
- If two mods make the same change to a row and one of them also moves it, a row that stays in place replaces
  the moved copy, so the entry isn't there twice. It does so only if the two are the same after every
  other change and choice. Lists with repeated entries keep both.
- `order.rs` models the loader. In the player's 131072 main image, 0x66cc80 looks for the main file,
  then `_P0`, `_P1`, `_P2`, `_P3` and `_2nd` beside it, including under HubDispos. For each sheet,
  files count only when the name, format date and row size match. One file keeps its own order.
  With several files the game sorts by unsigned line at +0x16 and keeps earlier files first on ties,
  then numbers rows by position (0x7f9b20, 0x7fb0e0, 0x7fa02c, also 1.2.0 at 0x7f8c80).
  Groups of the same name join before sorting groups and their children (0x8ae814–0x8aec78).
- Compare each copy in that order. A writer shifting or doubling all its lines creates no choices.
  Preserve the game's lines, including its parts, and number rows by file position at +0x10.
  An insertion normally shares its predecessor's line. At the top use the next line minus one
  where possible. To follow a part row from the main file use that part's line plus one.
  Only a genuine move can give an existing row a new place.
- Labels matter. The first occurrence of a name in a flat list and each named group get a label.
  A labelled part row can replace the first slot with the original's line and take its line plus one
  (0x7f97bc–0x7f990c). A chain of replacements can reach a neighbour. The checker replays the load
  using the audited row positions and checks surviving originals, inserted rows and replacement targets.
  A restored original may need to be written to hide a renumbered mod file.
- Matching appearance rows apply in order, column by column (0x7ed738–0x7ed774, 0x7f1ac0).
  Named rows without conditions are skipped in the walk. A row requested by name applies last
  (0x7ea938, 0x7edf9c). For competing insertions at one position, rank general
  looks first, then classes and generic soldiers, named characters, and finally status effects.
  A named row without conditions starts at rank zero. At a status-to-character border use general,
  class, status, character. At other falling borders use exact section matches when clear. Include
  part rows when finding both neighbours. These rules never sort the game's rows or move a mod's
  late class rule ahead of its own character rule. Each donor contributes an ordering constraint
  between consecutive additions. A shared row waits for all predecessors and inherits the highest
  rank reached by any of them. Incompatible orders for the same shared rows stop the merge.
  The checker walks each donor independently and checks that the next eligible row wins. With
  comparable original lines it also checks placement against the donor before normalization.
- Replay the game, each mod alone and the checked merge with their parts. Index each alternative by
  a required term. For an overlap, test the combined conditions, expand condition sets and compare
  the last writer of the same column or accessory slot. Both mods must visibly differ from the
  game and each other, and the final value must come from the named winner. A question about
  the final write already explains that choice. A later rule that hides an earlier answer still
  needs a note. Additive lists, hidden writes and identical visible values
  do not compete. Different class or person IDs are exclusive. Two appearance IDs can coexist
  when a branch names both. Use known genders from the merged Person family. Leave ambiguous
  and missing values open. The scan cannot prove whether every combination is reachable in play
  and can miss effects requiring additional conditions.
- `folder::scan_looks` and `FolderReport::look_warnings` check late rules against the game's own
  sections. Only displaced game rules count. Other affected mods remain available as data.
  A mixed look combines one mod's conditions with another's visible value. Counts in
  `Note::by_mod` are distinct subjects per direction, with one bucket for general looks and up
  to three examples per direction. `FolderReport::look_details` retains the full list.
  `explain::table_report` resolves names with the questions' message lookup. Show its notes and
  late warnings once. Above ten notes the initial list summarizes the two themes, and
  `TableReport::look_details` holds the localized breakdown for expansion.
- For a single file, `merge::merge_table_bytes` takes an original buffer, independently edited copies in priority order and a
  choice function. It returns checked bytes and the same choices as a file merge. In-memory callers
  must handle unresolved choices before publishing the bytes. Use `merge_table_bytes_in` with the
  other installed files for a split table. Neither function loads a mod.
- `check::verify_choices` indexes keys and content independently, tests alternate alignments and consumes the
  result group by group. It checks the complete list on an ambiguous match, counts occurrences across
  adjacent deletions, and derives the expected choices, options, picks and winners from the inputs.
  Missing, duplicate, extra or incorrect choices fail verification. The serialized result must read back exactly.
- With no more specific backup or runtime warning, Fateloom checks for identical non-game cells in
  uniquely labelled rows of different copies before merging. Agreement in at least two tables suggests
  checking the original dump. A shared change in one table can be deliberate. This is a hint only.
- If a table cannot be combined safely, the preview, write and refresh return an error. No tables are
  published and there is no final reference report. Falling back to the game's copy for a refused target
  could incorrectly blame another mod for missing rows.
- `references.rs` warns once per possible missing target. It infers a link when at least five distinct
  nonempty original strings or data keys in a column, including list items, all belong to just one
  labelled sheet in a different file. It checks unchanged tables too and distinguishes a gap already
  present with one mod alone from one introduced by combining mods. This is a hint. Small or ambiguous
  columns, numeric references, dynamic providers, stubs, and links into new files can escape it.

`model.rs` is the older object view of a table, still used by `compare`.

**Picks** live in `picks.tsv` (format 2). Each stores the path, sheet, row, column or row decision, and
a mod name, “Keep both” or “Game value”. Tabs, line breaks and backslashes are escaped. Duplicate column
names include the column number. Unused picks stay saved. A mod setting a column back to the game value
looks identical to leaving it alone. Use `merge-folder ... --dry-run --details --show-changes` to list changes and
`--pick "file|sheet|row|column=Game value"` to restore one, even with just one changed value. A reset
can require writing the game's original values to win over a still-enabled mod. An explicit pick of
the donor retires a lone reset. The CLI previews options for `--all` and applies it only to matching choices.

### Checked choices for players

The CLI and the app can use the same `explain::Question<T>`. Its state distinguishes a choice,
a fixed result, a refusal, a partial result and an unchecked case. The current result is separate
from the options. Each option carries an effect, the loss and the exact picks to add. Render quoted
author text as plain text. A section note can describe a place, a file heading cannot.

- `Context::code_report` groups patch overlaps and hook decisions by the mods involved.
  Each candidate reruns `codefix::plan` over the current picks. A fallback to the other side,
  a missing site, or a plan that still has unresolved work fails the check. A proposed omission
  must also produce the displayed omitted set. If replay restores some patches, show only
  the remaining checked omissions. Reject a replay that needs any extra omission.
  A side that fails throughout a group can still work
  in one place. The individual options are tested separately and must be rechecked if combined.
  Detailed reports add place descriptions and
  diagnostics. Hook order is explained by hook kind and program, without assuming registration
  order or claiming to know a DLL's behaviour from its name.
- `explain::table_report` replays a disputed file and dependent parts from parsed inputs retained
  by the folder report. Each answer goes through the row audit, part check and serialization
  round trip. Reports without those inputs use the dry merge callback with the supplied
  `SavedPick` values over the existing choices. Every key must
  come back picked for the requested side. Group numbers are local to a preview. `--group`
  expands them and checks the combined result before writing. `TableQuestion::picks` keeps every
  original key, including parts of a table. `extra` holds checked options for the expanded view.
  Equal replacements keep the game's original header in both the merger and the independent check.
- Recruiting uses the resulting row from each trial, including undisputed fields. Appearance
  questions bring together conditions and shared models. Display `look_warnings` and `notes`
  from this report once. The order scan identifies mixed rows, overlapping edits and possible overrides
  between sections. It cannot know which conditions a player will meet during play.

### Window previews and rechecks

The window keeps one read on its worker. `app/src/work/preview.rs` compares the program, folders,
version choices, build and the file names, sizes and modification times before and after reuse.
A missing stamp forces a fresh read. A code answer retains the original code and the table report.
A table answer replays its own family in `order/trials.rs`, including dependent siblings. It refreshes
the selected cells, checked changes, cross-table references and any affected appearance warnings.
The other families keep their questions. Names come from the same original dump. An option check
can be reused when it overwrites every changed pick in that family. Linked prices always use the
actual resulting rows. Cancellation is cooperative between read stages, files and option checks.

Weave never publishes a cached result. It checks the mods, version and code again. Before staging
the table files, `folder::write_reviewed` compares the actual conflict keys and participants with
the window's previous read. A new rival requires review even on an answered row. The code plan is
checked again after table publication. These are separate transactions. If the latter fails, the
window keeps the player's answers and says what happened to the tables. Writes cannot be cancelled.
`own::still_off` reads the two away records without consuming the core's one-time Undo notices.

### Each mod's copy, before the merge

`copies.rs`, run on every copy of a table that takes part:

- **Updating older tables is optional.** With both versions' game files, `merge-folder --update-mod <folder name>`
  asks Fateloom to bring just that mod's older tables from 131072 to 1.2.0. Repeat for more mods.
  `--no-update-mod <folder name>` clears the choice. It is saved in `picks.tsv` with an empty path and the folder name
  in the row field. A saved update for an enabled mod requires both versions. Refresh remembers the comparison
  folder. Give the missing files or clear the choice with `--auto-version`. The CLI reads choices under
  the previous merge name and restores the name and record if it refuses before publication. There is no reverse conversion or
  code conversion. A mod with a required code part for the wrong build stays out.
  For each chosen copy, Fateloom checks the unpatched source's columns and matching values.
  When only positions have changed, Fateloom follows occurrences of repeated rows into the newer order before
  applying edits. If a copy has the newer length but the added rows cannot be identified, conversion stops.
  Fateloom finds the author's changes against the older version and applies them to the newer one,
  even for a file only one mod changes. Where both changed the same value, the mod wins. New columns use the most
  common updated value. Changed types use the mapping seen in the updated rows. An unknown mapping or a changed
  column the update removed can prevent conversion. Deliberate reversions may look like untouched older values.
- **Patches of data files** (`romfs_ext/<path>.ips`, ObeliskChamber and the Eden family). Their places are byte offsets in the file they
  were made for, and the game applies them to the merged file, where rows have moved. So each mod's patch is applied to its own copy, or to
  the game's file, and merged as that mod's copy. The merged mod ships a patch without any change under the same name: of two patches
  for one file the game uses the winning mod's (`RomfsExt` in ObeliskChamber's `runtime/src/services/fs_romfs.cpp`). A patch can be
  made for the game's file, the one from before the update, or as an add-on for another mod's file (the winner's, where the game runs
  it). Both originals are scored for a patch alone. A better fit is a clue to the
  version. A tie gives a warning and allows an update. The older original can supply bytes only on an
  explicit update, which prefers it on a tie. An add-on uses the winner's update choice on that copy.
  The best fit has the fewest records beginning or ending with an unchanged byte, then the fewest
  changed rows. A tie that gives different results is reported.
- **Files taken out** (`romfs_ext/<path>.stub`). One mod's stub takes a file or folder out whoever has a copy, a merged one too, so the
  file is not merged and the report names the mod.

### Texts, layouts and other files

`assets.rs` handles every file that is not a table, against the game's own copy:

- **Texts** (`Msg/<language>/*.msbt`, read by `msbt.rs`) are matched by label. What a mod changed or added counts, and where several
  mods have the same text there is nothing to ask. The words of a text and its settings (voice, face, style and so on) are separate, so
  two mods can each change one of them. The game's texts keep their order, and added texts follow. A text that a mod's copy lacks is
  taken as missing, never as removed: an update adds texts, and a copy made before it would otherwise blank them. So even a file only
  one mod has is written when it lacks texts of this game, with a note.
- **Menu layouts** (`Layout/**/*.arc`, read by `sarc.rs`) are archives of screens, animations and pictures. Those are compared file by
  file, and nothing is ever taken out.
- Both can come from a copy made for the other game version. When more of the places where the versions differ look like the other
  version's file, and both versions' files are given, only the mod's own changes are applied to this game's file. Marking the mod
  as made for your version turns that off. A screen that both the update and the mod changed is the mod's, with a note.
  Text settings, styles and add-on marks count as version evidence. Style numbers are matched through the names in both
  versions' language-specific Msg.msbp lists. Unmatched numbers stay in place with a warning. Blank add-on placeholders
  do not erase words supplied by this game. Unreadable files and settings the output cannot store fall back to a whole file.
- The finished file is read back and compared with the game and with each mod, like a table. Files are packed the way the game's are
  (`zstd.rs`): one piece that states its full size, with a checksum.
- **Everything else** (models, materials, textures, sound, map scripts) uses a whole file. Only .bin files under a GameData
  folder count as tables. A sound bank and its .fsid.bin index are one choice. Files sharing a folder and the name before
  the first dot form a family. Voice streams are paired with lip movements across their two folders. Only changed copies
  compete. When the model or base materials clash, the choice covers the family. Otherwise disputed colours are separate.
  Independent parts from different mods are kept with a note. Where only a losing or excluded mod supplies a part, the
  game's own copy is restored if available. A saved choice follows the family and colour even as the disputed file changes.
- A DLL's edits of these files stay with the DLL. A romfs_ext patch makes the target a whole-file choice, with a warning
  that the patch can still affect the result. A patch alone supplies no copy. Eden compares exact names
  (vfs_layered.cpp lines 71 and 87), so Fateloom writes a winning copy under the game's spelling when necessary.

ObeliskChamber `fs.cpp` 563–571 and Eden `patch_manager.cpp` 559–562 put `romfslite` below the
same mod's own `romfs`. Fateloom records those tables and warns when a merged file could hide one.
For whole files such as models, the mod’s romfslite copy participates when its romfs lacks that file. **Not handled yet** are `[fs] romfs_ext = false` and mods for a DLC, which the recomps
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

### Finding and undoing generated folders

Run `fateloom-cli folders <mods> [--plays-on <program>] [--romfs <game files>] [--last-wins]`.
Use `folders <mods> --undo-tables` or `folders <mods> --undo-code` for one kind of merge.
Give both switches to undo code first. If code Undo fails, the table merge stays in place.
Keep the game and launcher closed during changes. Run Set up again after changing code.

Call `own::recover` before reading the mods and show its messages. Then call `own::inspect`
with the selected dump, output name and order. `own::find` recognizes table, hook, DLL and
both code markers through four levels, including disabled folders. The selected mods root can be
a junction. Discovery skips links below it and names folders ending with a dot or space.
Paths about to change are checked separately and reject links. A renamed table or code output
goes back to its usual place on the next merge. An off switch or a duplicate stops replacement.
A hook helper of an older version is only removed. Undo and reinstall a renamed DLL merge.
`own::after_refusal` lists previous outputs and missing sources. `own::switched_off` lists
recorded patches even when the launcher deleted the generated folder.

- fefw-recomp `launcher/src-tauri/src/mods.rs` 160–176 and 573–652 strips digits followed by a
  hyphen or underscore and adds a two- or three-digit rank. ObeliskChamber 259–266 and 915–939
  strips exactly two digits and a hyphen. EmblemWeave `apps/emblemweave/src/mods.rs` 711–725
  toggles by rename. For saved choices, try the exact name first, then a unique match after
  removing one rank on either side or both. This also covers manual numbering on emulators.
  `codefix::unused_picks` reports choices that no longer apply. When a saved winner has
  disappeared from a continuing clash, choose again before replacing the merge.
- Table, hook and patch installations have a `fateloom_files.json` record inside and a second
  record beside the mods root (`<mods>.fateloom-{tables,hooks,patches}.txt`). They list
  directories, SHA-256 hashes and original patch paths. A restored backup can supply its
  own matching inner record. DLLs keep their separate format in `DLL_MODS.md`.
- Reserve exact paths with matching hashes first, then unique numbered names. Group the rest by
  filename and hash. If the records cover every matching copy, pair them off and remember the
  remaining originals. More copies than records need a manual check. Never enable an extra copy.
- Undo finishes the other moves and remembers absent originals in
  `<mods>.fateloom-patches-away.txt` or `<mods>.fateloom-dlls-away.txt`. Each path holds one
  SHA-256 digest or several separated by spaces, so an update can be removed and returned
  independently of its predecessor. Put the mod back and run Undo or merge again.
  Inspection reports a damaged record. The next write keeps it under a free name beside
  the mods folder and lists unverified files. Show the notices from `own::switched_off`,
  `codefix::remove_with_notes` and `codefix::write_with_notes`. Older markers with paths alone
  cannot authorize a rename. Check the original mods, make the listed renames by hand and undo.
- `code::scan` fingerprints code inputs before reading patches for the plan. The writer compares
  the same inputs under the lock before publishing copies. A change requires a new scan.
- One exclusive lock protects the state read and publication for tables, patches, hooks and
  DLL installation and removal. A newly created Windows lock disappears when its handle closes.
  Other systems lock the directory. `own/transaction.rs` prepares complete trees beside the mods
  root. A pending journal records each move before the first live change. Windows moves use
  absolute verbatim paths at both ends, including names longer than 260 characters.
- Recovery verifies completed moves, including a move interrupted before its checkpoint.
  A failed move reverses earlier steps in reverse order. The rollback decision survives a
  second interruption. If both names of a patch are gone, reverse the completed moves and
  remember that path and digest before clearing the journal. This covers a patch moved away
  immediately before or after its rename. For a missing generated folder, restore its original
  name and start Fateloom again.
- A retired tree may be deleted only when it matches the outside record from before this job,
  including the copy of that record inside the folder. This protects downloaded merges and
  backups even if the player already has a different outside record. A launcher-only
  `mod.ini` with recognized switches is allowed. Hook observations in `hooks_seen.tsv` and
  `hooks_seen.tmp` can change during play. The player's `hooks_first.tsv` still counts.
  Other changes and legacy copies can remain under `<mods>.fateloom-work-*.txt/old-*`.
  Show `own::saved_files` after an operation for each original name and full saved location.
  Before publication a staging log records
  each intended file and digest. Recovery removes only verified leftovers under the lock.
- `core/tests/launcher.rs` replays reorder, toggle, removal and Undo with made-up patches.
  Transaction tests stop around each move, remove a source during recovery, restore a backup
  and check the player's original bytes.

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
  writes the mods' patches into that file, so patches are looked up by address, not by comparing code. Fateloom reads plain, LZ4 and ZBIC files and checks the segment hashes supplied with ZBIC.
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
  (`exefs/fateloom/<build>.ips`; `arm.rs` moves them). The patched instruction may call code the mod adds; that code comes along.
  The way around is a function of its own to the lifter, and so is every place the code behind it jumps back to, and so on
  (`program.py`, found entries). A comparison counts only inside one such piece. So the patch can't win in a function where any place
  a jump leads to needs a comparison made before it, or that has a jump by a table (`flags.rs`, `needed`): about one in fifty of the
  game's. Nor can it in code without unwind data, where a function's end isn't known. That is more than strictly necessary, but
  doesn't depend on how each program cuts the code. ObeliskChamber lifts the pieces that hold patched code
  without that shortcut (`plain`), so there a comparison made on the way around, or right before it, still counts behind the hook.
  fefw-recomp has no such rule. The hook stays set and never runs. Not possible when the game reaches the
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
- **A clash in data** includes conflicting writes and separate edits that together produce a value
  no mod supplied. Patch records do not specify types. Bytes up to seven places apart could belong
  to one packed pointer or double. Round affected ranges out to eight-byte boundaries within
  each segment, merging overlapping ranges. Stop at either edge of a pointer in the game's
  RELR relocation list on every program. A longer patch record can include a whole table, so
  its other values stay in place. Complete each selected value with bytes from the clean game
  (zero in uninitialized memory). On EmblemWeave losing copies omit the entire affected range.
  Without type information this can ask about separate fields together. An unaligned value
  crossing the edge of an affected range can still be split.
- **Picks:** without one, nothing is written and Set up does as above. With one, the winner's piece is written again to
  `zz-Fateloom code/exefs/<build>.ips`, which Set up applies last. A mod whose name sorts after that folder can't be handled. The
  picks are in that folder's `fateloom_code.txt`, by address; a pick still counts while the clash
  overlaps the place it was made for.
- **Not compared:** a mod with a patch outside the code, the data and the empty memory behind it (the recomp patch rules: and the data), or with
  text in a `.pchtxt`. Its overlaps are only listed, nobody can win a clash it is part of, and a mod that shares free space with it isn't
  compared either.
- **With a copy of ours in play** (a hook, or moved code) there is always a winner, by default the last mod by name, since the copy
  comes first and the order would otherwise change.
- **Added code** can occupy the last code page or alignment gaps between functions. Sharing that space does not
  give the player a choice between the mods. `codefix/gaps.rs` follows direct branches, calls, their return paths
  and both arms of conditions from each mod's edits to existing functions. A pick removes helpers and literal values
  used only by the losing edit. A remaining jump to a lost edit stops the merge.
- **Finding space** uses the player's clean `main`. `codefix/padding.rs` checks starts and ends in the unwind records.
  An interior destination must be one to seven zero words after an unconditional transfer between two verified
  function ranges. Direct targets, possible pointers, unresolved page references, patch writes and hooks reserve space.
  Without usable unwind records there are no interior destinations.
- **Moving pieces** starts with the most constrained additions across all mods. Pieces that fit stay put. A moved piece
  can use the free end of the page or several short gaps linked by branches. A short conditional jump can reach a
  nearby branch to a distant target. The planner adjusts incoming and outgoing references, keeps page address pairs
  together and preserves the alignment of known literal pools. An indirect jump, a stored pointer or an unexplained
  way into a piece can prevent moving it. An indirect call has a return path. A signed return ends the path.
  The planner reconstructs even partly written and unaligned pointers against the original bytes, checks relative
  table entries and keeps callbacks in place. An address used only by a branch that can be rewritten may move.
  A computed branch through a register sum or difference may select a case in a table or a row
  of branches. Preserve possible targets at their existing addresses while that branch survives.
  The planner traces the register backwards across jumps, and the independent check follows
  the calculation forwards. Both treat consecutive unconditional branches in added code
  as possible indexed jump rows when neither direct flow nor a literal pool accounts for them.
  Every such destination stays fixed, even if the index calculation went through memory.
  An immediate offset built with MOVZ and MOVK can name a fixed target.
  A jump into another mod's edit must land on its checked first instruction. On fefw-recomp, a new split cannot
  carry a comparison result across functions (nxrecomp/program.py 420, 765–767).
- **Shared data space** on Eden can hold identical bytes or a contiguous block with a single verified address
  calculation on the same page. Fateloom follows a direct branch between the page calculation and the addition.
  Sparse blocks and unknown readers still prevent a move.
- **Checking the result** in `codefix/verify.rs` reads the proposed files in program order before any rename.
  ObeliskChamber can leave a whole mod out for a hook or a clash at the end of the page. It can still apply an
  original that only overlaps interior padding. The last folder then restores the chosen instructions and corrected
  jumps. Fateloom decodes the resulting instructions and checks destinations, conditions, fallthrough, literals,
  connecting branches and surviving data against each input. A second check in `codefix/audit.rs` decodes
  the inputs independently, identifies entry points and reserved addresses, and follows the proposed bytes to
  recover destinations without using the planner's relocation map. It rebuilds data from the
  original patches and picks and compares the union of input and output writes against the dump.
  This includes the gap between the data segments. A moved block counts only at its new
  address after the audit verifies its original contents, bounds and address calculation.
  Outside that union both images are the same by construction. A failure appears in `Plan::refusal`. The `codepairs`
  example also reads the installed files independently and compares the entire resulting patch map.
- **Limits** include addresses computed at runtime, the meaning of separate edits to one function and interactions
  with DLLs. These checks cannot establish how two mods behave together in play.
- **Stale:** as with the copies, a mod that goes away must be taken out by Fateloom too before Set up runs, or its piece stays in.

### When only some code changes fit

Fateloom groups patches by the places they read and write. If a group fails, it can still publish independent
repairs. It checks the surviving groups together and checks their final addresses against the untouched groups.
When the host can apply the original patches, the unresolved bytes must match that result, including whole mods
skipped by ObeliskChamber (fefw_build.py 1633–1668). If the original simulation fails, fefw-recomp
can receive a partial repair only if its build still stops. EmblemWeave must refuse in this case.
Its actual writer can overwrite packed data at a location rejected by Fateloom's checks. The CLI returns 2 for a partial plan and lists its unresolved mods. An outright
refusal returns 1. Earlier copies can remain active after a refusal, even if a source mod has gone away.

Use `--leave-out-code <mod>` with `code --resolve` to approve leaving out that mod's patches, or `--include-code <mod>`
to withdraw approval. Repeat for several mods. The latest choices take priority over saved alternatives.
The report names unused choices and explains when more are needed. All group and individual
picks share one second of trial time. An unchecked alternative can still work.
`codefix::omission_choices` first tries keeping batches of mods, splitting a batch when it fails
and retaining the last answer checked against the whole installation. This pass gets three
seconds, or seven for more than 24 candidate mods. A second pass tests mods alone, isolates
failing groups and tries smaller omissions first. It gets three seconds, or one when a checked
answer already exists for more than 12 candidates. Trial deadlines never cut a check short.
Replaying a choice spends up to one second trying to restore unnecessary omissions.
The report gives up to five equally small checked answers, identifies incomplete searches
and suggests switching off a conflicting mod if no answer survives replay. `smallest_omission`
returns the first answer for existing callers. Suggestions alone never disable a patch. ObeliskChamber uses
early reservations and final corrections without renaming originals. The other programs use the reversible
patch renames below. Updating the merge restores files that no longer need to be off. Tables, DLLs and hooks
stay enabled, so a mod that needs those patches may have to be switched off entirely.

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
  one counts. Undo or the next code merge keeps a superseded original outside the mods folder
  under `<mods>.fateloom-work-*.txt/earlier-*` and reports the full path.
  `remove_all` restores only recorded, matching originals and never overwrites an update.
- **The name** is the build ID in capital letters: yuzu compares it with `HexToString`, which gives capitals. A mod's `.ips` named in
  small letters does nothing there, so it is left out of the comparison.
- **Eden family:** two mods that write the same bytes in the free space do no harm, so both stay as they are. A copy folder that is switched off
  in the emulator is reported, since the mods' own files are off too.
- **EmblemWeave** has no last word by name, so nothing goes to `zz-Fateloom code`. Each loser's patch is corrected instead, and the picks
  are in the first folder's marker. A missing choice can still stop that group's build.
- **EmblemWeave** reads `exefs/` and `exefs_patches/`. Its `tools/nso/nso_unpack.py` packs segments back to back
  and `patches.rs` writes directly at file offsets. Fateloom moves additions past the end of the code into verified
  interior padding when possible. It refuses writes without a matching file location, including ambiguous data writes
  and corrections for a single hook, before switching off any file. For pointers to the same mod's code in
  existing loader relocation slots it converts the address to the packed file offset. A corrected mod's alternate
  builds are switched off alongside its active patch because EmblemWeave rejects them on their own
  (patches.rs 837–846). When all patches target another version, the selected build ID still
  identifies the original game file for checking an explicit omission.
- **Patch selection** follows each program's build ID comparison, filename case and text patch rules. A prefix can help
  identify a version in a report. Applying a patch requires the program's own match. EmblemWeave accepts 32 or 40
  hexadecimal digits in an IPS name. A 40-digit ID followed by 24 zeroes can be written under
  the shorter name after all location and overlap checks (patches.rs 244–252, 646–664). Other
  64-digit names still stop the merge and are reported with their file paths. The player can
  explicitly leave out that mod's patches, including that file, and Undo restores their names. The Eden family needs uppercase ID digits and lowercase extensions. ObeliskChamber
  honors quoted `exefs = "off"`. Eden dispatches text directives on the first letter after `@`. A damaged text patch cannot contribute a partial set of corrections.
- **fefw-recomp** also stops at a jump into another of the game's code files, and at a write behind the data. Such a mod is left
  out of the merge, so that Set up names the mod itself.

`core/examples/codepairs.rs` checks all this on a folder of real mods: every two that touch, for each program, with either one
winning, and as many at once as go together. It reads the result again the way each program does.

The fourth code review on 30 December replayed 275 touching pairs on 131072 with each mod
winning and with no pick. A pair counts once if any of the three runs kept both mods without
a skip or partial repair. The last columns give CLI exit counts on 60 additional sets per
program, in the order success / partial / refusal. A successful command can still report
a host skip. Before refers to the start of this round (b6c7509).

| Program | Pairs before | Pairs after | Sets before | Sets after |
|---|---:|---:|---:|---:|
| Eden family | 148 | 148 | 25 / 1 / 34 | 25 / 1 / 34 |
| ObeliskChamber | 90 | 90 | 40 / 0 / 20 | 40 / 0 / 20 |
| fefw-recomp | 76 | 76 | 21 / 2 / 37 | 21 / 2 / 37 |
| EmblemWeave | 7 | 7 | 12 / 0 / 48 | 12 / 0 / 48 |

All 3,300 pair outcomes and 438 additional runs with mixed picks kept their status. Only
Chore-less with Chosen Bond produced different files. Reapplying those files gave the same
finished bytes in all four ordinary and 96 mixed runs with differences. The seven Eden pairs
that relocate a block in the data gap still passed. On 1.2.0 only three pairs touched after
version filtering. Across the 276 pairs from both versions, Eden and ObeliskChamber each
accepted all 828 runs on 1.2.0, including cases with no matching changes. The other two
programs rejected the unsupported build before planning.

The same 240 sets kept their exit codes. In this timed run 140 sets received a checked
leave-out choice, up from 133. All 194 suggested commands succeeded on replay and passed
the program-specific file checks. The number of suggestions can vary with machine load.

In 12 real pair and program cases the final check caught all 2,226 injected changes across
42 kinds of damage, including 44 stray writes between data segments. A 43rd kind needed a
restored instruction that none of these cases supplied. Of 60 made-up switch cases tested
with an ARM64 interpreter, 59 matched the standalone routines and fefw-recomp refused one.
No game was played.

Not covered: patches removed since the last Set up (they are still in the game's `main`), hooks a DLL makes on its own, code outside `main`, and a function whose meaning changed around an unchanged hook.

## Hook helper (no longer offered)

Fateloom doesn't add or ship the helper any more. `core/src/hookmod.rs` still finds and removes one from an older version, and
`docs/DLL_MODS.md` describes what took its place. The rest of this section describes the old design. It had faults: with several
hooks of one mod at a place, or hooks removed while the game runs, it could skip a live hook or run a removed one.

`hooks/` builds `fateloom_hooks.dll`, a code mod that Fateloom put into `00-Fateloom hooks/exefs/`. It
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

One folder (`00-Merged` or `zz-Merged`) holds all changed tables, including single-mod changes and
the results of individual data patches. Unchanged tables stay out. A newly supplied readable table
without an original can only be copied verbatim if all providers agree. No DLL, model or other
companion file moves into this folder. Keep any original mods needed for those parts enabled.

- The merger refuses to write if the output is off or a participating source would win a table over
  it. The recomps lay overlays in order (ObeliskChamber `runtime/src/services/fs.cpp` 615–644,
  fefw-recomp 493–515, EmblemWeave 549–564). Eden takes the first matching name
  (`src/core/file_sys/vfs/vfs_layered.cpp` 31–37, 71, 87). Fateloom enumerates dump directory
  entries even on Windows for exact output spelling. Eden and ObeliskChamber in exact mode
  may miss a differently spelled original. The other modes try ASCII case folding
  (`fs_romfs.cpp` 625–646, 403–405 and 525–527 respectively).
- EmblemWeave 77351cc5 `fs.cpp` 554–558 skips the original overlay if its code mod is inactive.
  A separate merged folder has no such runtime condition. Fateloom warns about mixed DLL and
  table mods on recomps. EmblemWeave's `mod_info.cpp` 415–425 and 522–534 can reject even data-only
  folders, so either manifest also triggers a warning there. Switch off rejected mods and merge again.
- `merged_by_obelisk_modmerge.txt` marks the folder. No table is staged until every merge passes.
  `picks.tsv` holds the player's choices and `dll_edits.tsv` identifies captured edits already included.
- `merge_inputs.txt` records the program, order, switches, source tables (even unchanged ones),
  data patches, relevant game and older copies, code settings and output files. Table reads must match
  their initial content fingerprints. Fateloom compares the inputs again after staging and before
  finishing, and compares installed files with the bytes prepared in memory. Other large assets use
  size and time. A missing record forces a rebuild. Refresh also detects changed, missing, extra
  or disabled output, and can clear obsolete tables when no changes remain.
- Fateloom checks this record. The reviewed programs, including ObeliskChamber abade846, do
  not check it on launch. Recheck after changing mods and before playing.

## ObeliskChamber's DLL capture

DLL mods edit tables in memory while the game runs. With the game's exe set, Fateloom starts ObeliskChamber once with
`--capture-edits <folder>`: it runs each DLL's edits on the game's own files (twice, to spot edits that change between runs, and
all together, to spot edits that build on each other), writes the results and quits. Steady edits are merged; the others are
left to the game. The runtime side lives in the ObeliskChamber repo.
