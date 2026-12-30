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
- Git: never force-push, amend pushed commits or delete remote branches. Kai merges every PR, so each must be safe as it stands.
- Each code PR gets a reviewer pass before it is reported.
- Player-facing text (README, docs/USER_GUIDE.md, the app) uses plain player words, no internal names.
