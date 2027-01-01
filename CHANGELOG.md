# Changelog

## 0.2.0

Fateloom now merges text and menu layouts alongside data tables. You can also settle code conflicts on more platforms and combine compatible DLL mods on Windows.

**Coming from 0.1.0?** Close the game and extract the full download, including `fateloom_dllhost.dll`. Keep your original mods installed. Press **Read mods**, review your choices and press **Weave** to replace your old merge. After code changes, run your PC port's setup or rebuild step, or restart your emulator.

### Game versions

- Fateloom checks which game version each mod's tables and code were made for. A mod for the other version is named and left out.
- A mod whose tables are known to be for your version needs no files of the other version. Fateloom asks for them only when it
  can't tell.
- With complete files of both versions you can choose, mod by mod, to update a mod's tables from 131072 to 1.2.0.
- Fateloom warns when your game files look edited or don't match the version you play.

### Tables

- All changed tables go into one mod folder, also the tables only one mod changes.
- A row added in the middle no longer makes the rows after it count as changed. Different rows that two mods add at the same
  place are both kept.
- Tables the game loads in several parts are compared together, in the order the game uses them.
- Mods that add thousands of rows to one table can be merged.
- Looks keep their order, so conditions work as they do in the game. Fateloom names mods whose looks can apply over others.
- Every written table is read back and compared with the game and with each mod. A merge that fails the check isn't saved.
- One question covers changes that belong together and says what each answer gives you and what the other mod loses.

### Text, menus and other files

- Texts are merged one by one, in every language. Two mods that change the same text file both work, and you choose only where they
  change the same text.
- Menu layouts are merged screen by screen.
- Texts and layouts made for the other game version are fitted to yours when you give both versions' files. Texts that a mod's older
  file lacks no longer go missing in the game.
- For models, textures, sound and map scripts you now choose which mod's files are used. A choice covers related files like a
  sound bank and its index. Independent changes to different parts are kept and flagged for a check in play.
- Saved choices follow a model when another mod is switched off. Text styles follow their names across game versions.

### Code mods

- Jumps, addresses and data that point into moved code are followed, and the finished patches are checked again on their own.
  When they can't be combined safely, Fateloom says why and writes nothing for them.
- When a DLL hooks an instruction that a patch changes, only that change gives way. The rest of the patch mod stays, also
  when its added code has leftover jumps. You can also let the patch win, now even when it calls code of its own: then only what
  the DLL does at that place doesn't run. Not possible for EmblemWeave, nor where the recomp
  would lose a comparison the game makes.
- Where no side can win everywhere, Fateloom can suggest which mod's patches to leave out. It offers only choices it has checked.

### DLL mods on Windows PC ports

- **One DLL mod** combines compatible DLL mods. Table edits are merged by value, and you choose the order when two mods change
  the same function. Keep a copy of your saves. The originals stay installed, with `.fateloom-off` at the end of the DLL's name.

### Folders and window

- Fateloom finds its own folders after a mod launcher renames, numbers or moves them, and says so when one is off, damaged or out of date.
- Removing a merge restores the names of your mods' files. A stopped or interrupted change is finished or taken back the next time.
- The window shows open questions first, checks new answers before you save them and lets you cancel reading.

### Other compatibility changes

- The hook helper of earlier test builds is gone, because it could stop some mods' hooks. **One DLL mod** takes its place, and
  Fateloom removes the old helper for you when you ask it to.
- From trying mods on GameBanana: mods made for 131072 that change AssetTable or Skill work with 1.2.0's new columns, mods that
  number their added groups in their own way are read, a mod that changes nearly every row can be merged, and two code mods that
  carry the same helper code can both be used.
- Clashing code patches can now be merged for fefw-recomp, EmblemWeave and the Eden family too, not only for ObeliskChamber: pick who
  wins where a patch sits on a hook or two patches change the same code, and the rest of both mods is kept. Those programs would still
  use the mods' own patch files, so Fateloom switches a clashing one off by adding `.fateloom-off` to its name, and on again when
  you take the copies away. What is in the file doesn't change.
- When two mods want the same free space for added code, either of them can now be the one that moves.

## 0.1.0

First release as its own project (it started inside ObeliskChamber's repo as `tools/modmerge`).

- Window app (`Fateloom.exe`): Overview, Threads (mods), Data tables (pick any mod's value, or keep both), Code and hooks.
- Command line (`fateloom-cli`): `merge-folder`, `code`, `refresh`, plus table tools (`info`, `sheets`, `merge`, `compare`, `roundtrip`, `relayout`).
- Where you play: ObeliskChamber, fefw-recomp, EmblemWeave, or an Eden Switch 2 fork, each with its own mod rules.
- Tables read as the game's own sheets (columns, types, lists and references known exactly) and merged for any number of
  mods at once; every merge is checked (each mod's changes present, written and read back the same) before it is used.
- A merge that fails writes nothing; the last merged mod stays as it was.
- Code report: byte clashes, shared hook places, patches over hooks, hooks on the PC port's own places (its hook list is read
  from your install or a file you point to: ObeliskChamber, fefw-recomp, EmblemWeave); optional `hooks.txt` descriptions.
- Hooks are checked against the game's code (PC ports): each one is fine, changed by another mod, or moved, with the new
  address suggested, also for a hook made for another game version.
- ObeliskChamber: when one mod's patch sits on another mod's hook, Fateloom shows both changes side by side and you pick who wins
  there. It then makes a copy of the patches that keeps everything else both mods change.
- ObeliskChamber: DLL mods' table edits captured and merged, once ObeliskChamber can record them (an older ObeliskChamber.exe
  is never started for it); the start-up check of the merged mod comes with that ObeliskChamber version.
