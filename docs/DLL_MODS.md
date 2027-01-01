# One DLL mod on Windows

Windows experiment, 30 December 2026. This is for PC recompilations only. Do not
install it alongside the old hook helper. It is an ordinary mod, with no changes to
the ports, their exports or their memory. Native mods still have all the rights of
the game. An emulator cannot run them.

## A. What the host can see

Source references below are in ObeliskChamber abade846 (O), fefw-recomp d1c7ce4 (F)
and EmblemWeave 77351cc5, engine/fefw-recomp (E), in that order. Under runtime,
A = include/nxrt/mod_api.h, D = src/services/mods_dll.cpp, H = src/core/hooks.cpp,
C = src/services/common.cpp. See A 15–96,180–290 / 14–76,132–228 / 15–89,142–248
and the actual assignments D 729–757 / 542–572 / 1433–1468.

I read the PE headers, exports and imports of the DLLs in public mod packages.
All have a native x64 nxmod_init. Counts below include copies and backups.
They count **possible** calls per file, joining by full digest to the
hooks-dlls scan of indirect calls from the API argument through registers, spills,
saved globals and some helpers. Neither a string nor a potential call proves
execution. An indirect call can be missed. No downloaded code was run.

The prefix is version, byte size, game ID pointer and main address. Offsets in
bytes on Win64. v1 ends at 96, v2 at 112, v3 at 184. O v4 ends at 192, F/E
v4 and O v5 at 200. v6 ends at 208, v7 at 216. No separate shared v5 feature.

| First | Offset and member | Files | Use, clash and policy |
|---|---|---:|---|
| 1 | 24 log |159|Keep severity and identify the child in text. Runtime sees the host.|
| 1 | 32 hook_inline |39|Observe or write registers. Run every reached callback in order. Last write stands.|
| 1 | 40 hook_mid |28|Continue or supply the rest of a function. First handled stops, order selectable. Never replay.|
| 1 | 48 hook_entry |36|Observe, wrap or replace a function. Same rule. Choose between incompatible handlers.|
| 1 | 56 hook_remove |2|Remove one registration by global child ID, even through a peer.|
| 1 | 64 call_guest |97|Run lifted code with arguments. Pass through exactly once. Re-entry is a new call.|
| 1 | 72 is_mapped |135|Range query. Pass through. Gives no evidence of actual writes.|
| 1 | 80 on_frame |97|Main thread updates and key polling. Keep order, withdraw declined owners. No key arbitration.|
| 1 | 88 is_function |102|Query callable targets, pass through.|
| 2 | 96 make_function |44|Return the real callable address. Keep it alive but answer zero after decline. No synthetic chaining.|
| 2 | 104 make_writable |48|Permit memory changes. Preserve requests, report intersecting requested bytes where tracked.|
| 3 | 112 edit_file |77|Edit overlaid bytes at image build. Preserve sequential edits and combine reviewed exact-file results.|
| 3 | 120 mod_count |19|Enumerate installed content. Hide the generated host.|
| 3 | 128 mod_folder |19|Find companions in that same order. Preserve string lifetime and null past end.|
| 3 | 136 read_file |91|Settings and data. Forward with original paths and size queries.|
| 3 | 144 write_file |72|Settings and saves. Preserve writes. Shared destinations need author agreement.|
| 3 | 152 zstd_decompress |61|Decode compressed data or query size. Forward.|
| 3 | 160 zstd_compress |49|Encode or query capacity. Forward.|
| 3 | 168 alloc |29|Allocate zeroed storage with the host allocator.|
| 3 | 176 free_mem |32|Use the matching runtime allocator. No ownership guessing.|
| O4 | 184 open_list |shared|Open one game list. Keep O's context test and F/E refusal.|
| F/E4, O5 | 184 add_panel |44|Same slot, different signature. Keep separate registrations and title order, report collisions.|
| F/E4, O5 | 192 panel_visible |18|Read overlay visibility from the runtime.|
| 6 | 200 get_interface |2|Return the same child API for nxp.nxmod, preserve compatible shared tables, refuse private owner substitution.|
| 7 | 208 notice |3|Preserve severity. The port owns drawing, queue limits and deduplication.|

For example, Bird Time variants observe a shared menu entry, while Creator can
conditionally call back into an entry. A declaration in a sites file says neither
which behavior is intended nor when it occurs. Turn Control and LevelUpIntervention
can replace the same menu pointer. NativeAppearance and Level-Up Reroll poll F8.
Several class and character mods edit some of the same data. These are static
leads, not observations from play.

## B. Installation and operation

### What changes

One marked folder, `00-Fateloom DLLs`, contains `exefs/fateloom_dllhost.dll`,
a roster, choices, a private copy at `dlls/<folder>/exefs/<name>.dll` per hosted DLL
and, when needed, the player's original tables in `game/`. The port loads the host.
It still needs the original mod folders. The DLL's name is preserved for module
lookups. Its directory changes. The mod_dir argument still points to the original
folder, so settings and saves written through that argument stay in place.
An arbitrary DLL can derive other paths or write beside its new module. Undo keeps
unexpected files. Never distribute this folder or the player's game files.

O/F/E C 544–581,681–694 / 398–438 / 468–516 stop discovery at the first mod.
D 923–932 / 713–724 / 1748–1784 read direct DLL children of exefs. Original DLLs
selected for hosting gain `.fateloom-off`. Their bytes, settings, patches and hook
lists stay in place. The setup readers collect the original lists independently
of the DLL extension (O/F game-build/release/fefw_build.py 1940–2013 / 728–776,
E apps/emblemweave/src/sites.rs 172–230). No joined site lists are written.
A hook registration alone cannot establish whether Set up lifted its target.

Only enabled Windows x64 DLL mods count. The last exefs assignment in O's mod.ini
wins, including spaces, matching quotes, BOM and comments (C 481–536). F and E
ignore that file. All three skip names starting with a dot, dash or underscore.
Unrelated files and patch-only folders do not affect eligibility. Inspect lists
individual refusals. Keeping a package together avoids moving part of its code.

- The installer reads PE headers, exports and import tables without loading code.
  A mod must export nxmod_init. Delayed imports and adjacent dependencies stay native.
  For fefw_rt.dll only call_indirect, guest_trap and nx_site_midhook are allowed,
  after checking the selected runtime's exports. A string like EmblemWeave.ini
  does not imply an import. Runtime loading failures and dynamic dependencies
  remain possible. This check provides no trust or isolation.
- E D 1386,1567–1589,1683–1752,1786–1816, services/mod_info.cpp 411–466,704–776
  and fs.cpp 549–561 give the native loader responsibility for identities,
  conflicts, requirements, rejected overlays and owner-bound services.
  A metadata-only emblemweave.json is fine. Leave private services, manifests with
  requirements or IDs, plugin.json and lib with E. One enabled mod declaring
  a conflict also keeps its target native. Match folder, leaf, title or ID
  on inspection and startup, including declarations by data-only mods
  (E mod_info.cpp 669–690,744–776). A DLL with RomFS also needs
  resolvable direct imports and no nxmod_early. A failure during mapping can still
  leave hosted data visible. The host cannot revoke an overlay after the fact.
- Original-path checks cannot be satisfied by leaving a second file at the
  expected name. Every port would load it. Keep F8 Compat with NativeAppearance,
  Character Loader with Trinity and its patcher, and G0 variants native.
  If a new native DLL may need an already hosted companion on disk, the
  startup warning names both. Undo and merge again to move them together.
  The review found no reliable evidence of own-path settings in the reviewed set.
- Also leave duplicated files or basenames, title wrappers and packages exceeding
  the 128-child capacity with the port. Do not combine the old hook helper with
  this host. These rules are conservative and cannot detect every computed lookup.
- Mixed installations put all hosted packages at the host's position. For
  instance A, B, C becomes A, C, B when B stays native and the host sorts first.
  Inspect and the run report give the order for shared hook sites, table edits,
  pointer writes and module lookups. This is the order of starts in each phase.
  Registration from workers can differ. An early lookup can miss a later module.
  The host cannot reorder a native callback or arbitrate arbitrary pointer writes.

### Starting and stopping

The checked roster includes the host hash, children, original table hashes, disk
overlay fingerprints and choices. A second copy lives beside the mods folder.
It detects accidental changes and provides recovery. It is not authenticated.
Install and undo only while the game is stopped. A valid internal marker and
matching host suffice to start. A missing or different outer record gives a
note. The host tries to rewrite it, retaining earlier valid rosters for Undo.
Failure to write this backup does not block play. Two active host copies
still require Undo to avoid loading every child twice. Disabled directory
copies do not count. Match each disabled original and private copy by digest. A renumbered original is sorted and passed to its child under the
new name. A missing, updated, changed, repeated or switched-off child is named
and skipped. A new DLL can run natively. A broken host record suspends the host.

D 504–514,610–669,677–785 / 409–464,472–511 / 969–1092,1333–1426,1830–1887.
Load each copy by absolute path using normal DLL-directory and default search
flags. Call optional early immediately, then init on the first main frame.
Record the mod and step before entering it. The last unfinished start in
`run-<pid>-<n>.log` can identify a failing mod. A decline withdraws registrations
and prevents further starts. Cached edits and memory writes cannot be reversed.
E stops accepted mods in reverse order, including early-only starts when play
ends before init. Callbacks remain live through their owner's shutdown.
Keep modules, API pointers and published callback arguments for the process.

Only current v6/208 and v7/216 layouts are supported. Preserve every unmodified
word. Child-specific registration functions preserve ownership even from a
worker. E services/mod_interfaces.cpp 95–101,124–139,158–160 returns the child
for nxp.nxmod. Never lend owner-bound services. Startup panels are held globally
until acceptance, in registration order. Attribute duplicate titles to their mods.
The runtime tooltip still identifies the host. Forward the shared panel/list
slot after startup. Even during startup, only hold back callbacks inside
loaded modules. Pass a game item address straight to the port's open_list
check (D 475–482 / 653–669 / 918–945).

All three ports get one warning panel in Mods, even for a first warning after startup. O/E get an on-screen warning too.
Keep a failed host inert and accepted so withdrawal cannot erase the warning.
Queue child notices through acceptance and pace startup overflow. The host has
one runtime quota (mod_notice.h 21–32). A paused renderer or later bursts can
still drop notices. F has no notice slot. The player must open Mods to see the
panel. No in-process warning is possible if the host is absent or disabled.
The app should check the external record, disabled sources and last report before
play. Launchers may lose the DLL badge and blame a startup crash on Fateloom.

### Hooks and table edits

H 109–156,254–292 / 101–148,212–250 / 109–156,199–239,412–450.
Each ordinary hook gets one real registration and removal. The runtime snapshot
controls the in-progress call, including a peer removed during it. No host
registry lock is taken on this path. Only a picked address and kind get a shared
listener, at the first registration's place. Each call takes one ordered snapshot.
A port or native listener registered between two picked listeners runs after
the whole group, if reached. Hosted mods can remove native hook IDs through
the port. A native mod cannot remove an individual member of a picked group.
Entry picks at the frame function are ignored, with a note. Otherwise an
early handler could hide the port's frame updates. See O runtime/games/
ObeliskChamber/ObeliskChamber_game.cpp 96 and F/E runtime/games/fefw/
fefw_game.cpp 94, plus D 937 / 728 / 1822 (main + 0x5d170).
Every inline listener runs. At entry and mid sites the first nonzero answer
stops the chain. Wrapping calls recurse normally. No learning or replay.
A C++ exception counts against that registration and retires it after three
faults. O and F normally let these exceptions escape. Crashes and hangs remain
possible. An observer behind a replacement can still be hidden.

D 364–383,489–501,829–886 / 302–321,394–406,592–651 / 822–845,954–966,1559–1669.
Ask the runtime for each registration so its image-closure boundary applies.
The child receives its registered path and one private replace that copies
immediately. The last replacement wins. Discard a throwing editor's replacement.
Ordinary callbacks run once on the preceding bytes, including resets and
increments. Only the last callback settles choices and restores row order
for readable tables. Unknown layouts keep the editor's bytes. Image creation can
omit DLC, large files and packed entries (services/fs_romfs.cpp 837–856 / 846–865 /
798–821). Exclude captured DLL edits from the disk merge to avoid double edits.

For readable GameData tables log before/after hashes. Attribute a disk
change to Table mod only when the input fingerprint matches. At the last
live editor, report one conflict per field with all writers and their last
values. A choice token binds the field, writers and observed values. Keeping
the editors' normal intermediate inputs lets a later writer invalidate a
saved choice. Apply matching choices at the end and read back the result
to check every field. A mod changing its own value twice is one writer.
A removed row that returns is reported. No guessed reinstatement of deleted
rows. At most 100 detailed changes per table, followed by a count. A failed
comparison goes in the report only. It does not suppress the editor's bytes.
Numeric byte fields are unsigned little-endian values. Each list is one field.

For the reviewed exact-file builds of BattleDancer (AnimSet, AssetTable, Job,
Skill), CarryWeight (Skill) and NativeAppearance (AssetTable), match the DLL by
full SHA-256. Recognize the original table by the check the DLL itself holds:
SHA-256 as text in CarryWeight, size and FNV-1a 64 in BattleDancer, the size in
NativeAppearance. The source has no digest of a game file. Give an editor its current input unchanged
if already accepted, including BattleDancer's second AssetTable and Skill
variants (size and FNV-1a 64 in records 2 and 5, file offset 0xc00, stride 56).
The DLL itself handles both Skill text variants. Compressed messages and
icons always run in order. Only substitute the saved game file for a first
callback on a reviewed table with earlier edits. Combine the result against
that original using `merge_table_bytes_in` and its independent checker.
The host stores the matching game parts too. It checks merged parts against
their recorded fingerprints. A sheet in two or more files uses stable line
order. An added row can share a line with the row above it. An editor
that renumbers a table keeps its changes and the game's rows regain their
own lines. A line alone never creates a choice. Match anonymous rows inside
each group by equal content and order between anchors. Unclear matches
suppress anonymous choices. An anonymous choice also binds both table hashes.
Subsequent
callbacks from the same DLL get the preceding output. If the initial bytes
match neither the game nor the recorded overlay or an accepted variant,
disable substitution and ask for a fresh merge. An unrecorded native edit
can also trigger this warning. New tables with no original run in order.

For other builds, inspection searches PE data for the effective game tables'
SHA-256 (binary or hexadecimal) or both size and FNV-1a 64. A match gives a
hint only. It never selects an editor for substitution. Both full dumps gave
zero unexplained matches in 97 distinct DLLs including backups. As a positive
control, changing the build fingerprints of local copies identified the four
BattleDancer tables and CarryWeight's Skill. No downloaded DLL was loaded.

The verified 131072 dump has Skill of 2,998,699 bytes and Job of 154,314 bytes.
BattleDancer's four uncompressed input checks match, as does CarryWeight's
embedded Skill digest. They genuinely compete for an untouched Skill on that
version. A single no-op is never evidence for classifying an editor.

### Recovery

Install and Undo share the writer lock with tables, patches and the hook helper.
Publish a recovery record before staging the host beside the mods folder. Activate
the host before switching off the first original. Undo restores sources before moving
the host. On a stopped run either name can exist. Reserve exact paths and hashes first,
then unique launcher renames. For a shared filename and hash, the remaining records
must account for every matching disabled copy.
Installation refuses an existing switched-off twin before it changes any names.
Undo can finish when a mod was removed. It remembers the missing original separately in
`<mods>.fateloom-dlls-away.txt`. Put the mod back and run Undo or merge again to restore
the DLL. Each path can have several space-separated hashes, one per version. A single
hash from an earlier release remains valid. Inspection identifies returning DLLs by name
and hash. If restoring them changes the planned selection, check it again before installing.
A write keeps a damaged away record separately and reports its path. Check any unverified
DLL before removing its `.fateloom-off` suffix.
Updates win. The earlier file moves beside the mods folder under
`<mods>.fateloom-work-*.txt/earlier-*` and Undo reports its location.
Missing, blocked and modified files are named. A write-open probe catches loaded
hosts. No recursive deletion, replacement of updates or traversal through
junctions. If the outside record does not confirm the host and roster, Undo keeps
the entire folder beside the mods folder and reports both names. Matching host copies
are cleaned individually. Changed or extra files
are retained under a disabled saved-files folder. Reports go to free names in
the mods root. Keep the recovery record until all moves finish.
Undo uses the active host's marker first, then the outside record. Restore
verified files from either, including older rosters retained after a folder
swap. Warn about two active copies and explain how to restore an orphaned
file. The mods root may be a junction. Links below it remain off limits.

## C. Experimental command

Build on x86_64-pc-windows-msvc with
`cargo build --release -p fateloom-dllhost --lib --examples -j 4`.
Use a private copy of reviewed packages. DLL inspection and file operations
never load them. The window app offers the same steps under One DLL mod. `fateloom-cli` doesn't.

```text
dllmods inspect MODS O [--runtime EXE_DIR] [--romfs GAME_ROMFS [--patch UPDATE_ROMFS]]
dllmods install MODS O HOST_DLL [CHOICES] [--runtime EXE_DIR] [--romfs GAME_ROMFS [--patch UPDATE_ROMFS]]
dllmods check HOST_FOLDER
dllmods remove MODS
```

F and E select the other ports. Supply the matching complete game RomFS
or a base RomFS plus the update's changed files. Dump::find looks in the
update first. Missing originals are listed and skipped. No machine-specific source
path is read from a downloaded roster. A choices file has tab-separated lines.
Use `first`, kind, hexadecimal address and original relative DLL path (forward
slashes), repeating owners in order. Use `cell`, the report's choice token and
the desired earlier writer. Undo and reinstall with these choices before the
next start. The example has no game version selector. The caller must apply
the core version checks before installing and avoid a later build switch.

### Other callable tables

- A O 130–178 / F 101–130 / E 113–141. NxModUi's text, text_disabled,
  text_colored, checkbox, slider_float, slider_int, button, same_line,
  separator, begin_disabled, end_disabled, tree_node, tree_pop and tooltip
  belong to the presentation thread. Forward the actual UI pointer. Labels
  and input handling stay with the port. NxModList's page, label, value,
  help, pick, back and side callbacks stay on O's game thread. The list
  route also exists by name through NxModListApi.open_list (O D 888–892).
- O/E include/nxrt/mod_nxp.h 39–224 / 37–222. Shared interface version 1
  includes host data, input hold/release, mouse_delta, pad and key_down,
  capture request_png/status, render capabilities/frame_info/set_grade/
  clear_grade, graphics capabilities/info/stats and notice post. Preserve
  availability and table identity. Input ownership and picture settings
  remain shared resources, with no synthetic winner.
- E include/nxrt/mod_emblemweave.h 120–164,222–244,281–307,366–390.
  Refuse owner-bound events (register_type, subscribe with filter/handler,
  unsubscribe, emit, type_info, listener_count), mods (count, info, find,
  declare, require), services (publish, withdraw, acquire, table, release,
  count, info, available) and storage (write, read, remove, exists, info,
  recover). Shared storage or subscription ownership would violate isolation.

## D. Reproducing the Windows test

```text
python -B dllhost/tests/ports.py SOURCE_ROOT RELEASE_DIR PRIVATE_WORK_DIR
```

Requires clang++ with MSVC headers and the three source trees at the revisions
above under SOURCE_ROOT. RELEASE_DIR holds the DLL and the two built examples.
Run on Windows. The test generates its own packages and tables, extracts the
ports' actual load_one, start_all, withdrawal, frame, guest-call, hook API and
file editing functions into temporary directories and links each full hooks.cpp.
It supplies a synthetic folder scan, API initializer (also in place of O's inline
assignments), state, diagnostics, platform shims, dependency, thunk, game and
renderer services. It does not test the complete launcher, dependency resolver,
lifter, game, RomFS image creation, real guest code or performance in play.

The harness also uses the ports' add_panel, O's list_or_panel_impl and O/E's
mod_notice.cpp. It compares native and hosted output and exercises every API
slot. The 76 runs cover same-pass removal, early and late hook interleaving,
8 concurrent callers, registration during dispatch, picks for all three kinds,
C++ exceptions, accepted and declined notices, overflow, panel order, module
names, a loader dependency, stale originals, corrupted choices, interrupted
startup, cell picks and E shutdown. Compare native and hosted traces line by
line for an init-only DLL, a preceding DLL that refuses to load, and frame,
function and hook registrations from a frame callback and a worker thread.
The new tests caught all 14 further single changes, including missing
warnings, lost late registrations, repeated callback failures and changing
the active dispatch snapshot during removal. The port API cannot catch an access violation.

The review's 20 changes were repeated on isolated builds with a passing control.
All 20 failed the updated fixtures. The old change that allowed a removed
listener to run in the current snapshot is now correct. Its regression test
injects the opposite error. The read-lock mutation timed out in a picked chain.

### Third review regression checks

One isolated change per build. The native comparison uses line-by-line
callback traces for the late and failed-load cases. Other checks use callback
counts, messages, order or the final flushed report line. F has no notices.

| Change introduced | Test that caught it |
|---|---|
| Unnamed owners before the chosen owner | pick, inline order |
| Ignore the three-failure limit | throw, frame/function/panel counts |
| Drop the owner from duplicate panel titles | late, both panel labels |
| Skip the early start report | interrupted-early, final report line |
| Suppress callback fault messages | throw, all four messages |
| Drop later frame registrations | late, native trace |
| Drop later made functions | late, made function registration |
| Lose delayed notice severity | overflow on O and E |
| Drop worker-thread hooks | late, worker registration |
| Skip a removed peer in the current picked snapshot | pick, first and second dispatch |
| Stop loading after one failed DLL | load, later callbacks |
| Skip an init-only DLL | late, both mods start |
| Drop later midhooks | late, midhook registration |
| Hide the loader error | load, Mods panel |

### Offline coverage on 30 December 2026

The second review's sampler takes one package per selected page, 5 to 15
per set, with seeds 20261230 (DLL sets) and 41 (mixed, at least one DLL).
No runtime exports supplied. All 1,086 inspections succeeded.

| Sample | Port | Any selected | All selected | DLLs selected |
|---|---|---:|---:|---:|
| Single packages, 62 | O and F each | 54 | 54 | 87% |
| Single packages, 62 | E | 49 | 49 | 79% |
| DLL sets, 150 | O and F each | 150 | 24 | 81% |
| DLL sets, 150 | E | 150 | 11 | 72% |
| Mixed sets, 150 | O and F each | 150 | 104 | 90% |
| Mixed sets, 150 | E | 144 | 76 | 81% |

The overlay, launcher UI, game behavior and real DLL callbacks remain untested.

The exact-editor test used the verified 131072 originals, 43 copies from
the second pack and four statically reconstructed BattleDancer outputs.
Combining increased from 14 to 38 copies. The remaining five AssetTable
copies change original row numbering. With an anonymous row edited and
then all lines doubled, an earlier choice changed zero bytes and the report
offered no redirected choice. The 54 new Engage Maps tables no longer stop
installation. The test installed and undid the DLL on a private copy.

