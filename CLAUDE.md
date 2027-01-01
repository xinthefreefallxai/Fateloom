# CLAUDE.md: Fateloom

Fateloom merges Fire Emblem: Fortune's Weave mods (data tables row by row) and reports code clashes. Read `docs/HOW_IT_WORKS.md`
before changing the merge or a program's mod rules.

- Nothing from the game in the repo: no game files, tables, text, assets or hook lists. Tests build their own small files.
  A PC port's own hook list is read from the player's install (`code::find_game_sites`), never copied here.
- Each program's mod rules (`core/src/host.rs`) follow that program's source: cite it in the comment and in `docs/HOW_IT_WORKS.md`.
- Keep the file names ObeliskChamber's runtime reads unchanged: `merged_by_obelisk_modmerge.txt`, `merge_inputs.txt`,
  `dll_edits.tsv`, `picks.tsv`, `.obelisk_capture`.
- Never delete or overwrite a folder without the marker file; never change a player's own mods. One exception (Kai, Dec 29 2026):
  outside ObeliskChamber, a clashing patch file gets `.fateloom-off` at the end of its name, and loses it again when it isn't needed.
  What is in it never changes.
  The same goes for the names of DLLs that Fateloom puts in the merged DLL mod (Kai, Dec 30 2026). The original mods stay installed.
- Decided by Kai, Dec 30 2026: fefw-recomp, EmblemWeave, ObeliskChamber and the emulators never need a change for a merged mod to work.
  A mod for another game version is named and left out, never fixed without the player choosing it. All table changes go into one folder.
- Table rows: the game's own rows, order and groups stay unless a mod changes them. A row put in the middle never makes the rows after it
  count as changed, and different rows added at one place are all kept. AssetTable is ordered and conditional (the lower row wins when its
  conditions hold), and classes do override outfits that way: never undo it. Only rows that several mods add at one place are ranked.
  A mod whose rows can override other sections keeps that effect and gets a warning.
- Git: never force-push, amend pushed commits or delete remote branches. Kai merges every PR, so each must be safe as it stands.
- Each code PR gets a reviewer pass before it is reported.
- Player-facing text (README, docs/USER_GUIDE.md, the app) uses plain player words, no internal names.
