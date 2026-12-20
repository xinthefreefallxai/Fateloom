# Changelog

## 0.1.0 (unreleased)

First release as its own project (it started inside ObeliskChamber's repo as `tools/modmerge`).

- Window app (`Fateloom.exe`): Overview, Threads (mods), Data tables with A wins / B wins / Keep both, Code and hooks.
- Command line (`fateloom-cli`): `merge-folder`, `code`, `refresh`, plus table tools (`info`, `rows`, `diffrows`, `compare`).
- Where you play: ObeliskChamber, fefw-recomp, EmblemWeave, or an Eden Switch 2 fork, each with its own mod rules.
- Row-by-row three-way merge of data tables, with placement after other mods' row groups.
- Code report: byte clashes, shared hook places, patches over hooks, hooks on the PC port's own places (its hook list is read
  from your install or a file you point to: ObeliskChamber, fefw-recomp, EmblemWeave); optional `hooks.txt` descriptions.
- ObeliskChamber: DLL mods' table edits captured and merged, once ObeliskChamber can record them (an older ObeliskChamber.exe
  is never started for it); the start-up check of the merged mod comes with that ObeliskChamber version.
