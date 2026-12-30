# Changelog

## Unreleased

- Hook helper for the recomps: a small mod Fateloom can add to your mods folder, so that code mods hooking the same place in the
  game all get their turn. Code and hooks shows what each mod does at a shared place and lets you choose who goes first when two
  replace the same thing. Where the game only looks something up, two replacements both count: the one that changed
  the result wins (for decimal results you pick). `fateloom-cli hooks` does the same from a terminal.
- From trying mods on GameBanana: mods made for 131072 that change AssetTable or Skill work with 1.2.0's new columns, mods that
  number their added groups in their own way are read, a mod that changes nearly every row can be merged, and two code mods that
  carry the same helper code can both be used.
- Clashing code patches can now be merged for fefw-recomp, EmblemWeave and the Eden family too, not only for ObeliskChamber: pick who
  wins where a patch sits on a hook or two patches change the same code, and the rest of both mods is kept. Those programs would still
  use the mods' own patch files, so Fateloom switches a clashing one off by adding `.fateloom-off` to its name, and on again when
  you take the copies away. What is in the file doesn't change.
- When two mods want the same free space for added code, either of them can now be the one that moves.

## 0.1.0 (unreleased)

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
