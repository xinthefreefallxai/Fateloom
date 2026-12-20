<p align="center"><img src="docs/images/banner.png" alt="Fateloom: weave your mods into one" width="640"></p>

# Fateloom

**A mod merger for Fire Emblem: Fortune's Weave.**

When two mods change the same game file, only one of them normally works. Fateloom finds those clashes and weaves the data
tables that several mods change into one merged mod, so every mod's rows are kept. It also shows where mods' code patches and
hooks collide. Your own mods are never changed: Fateloom only adds one folder, and can remove it again.

## Works with

- **Recomps (PC ports):** ObeliskChamber, fefw-recomp, EmblemWeave
- **Emulator:** Eden's Switch 2 forks (Eglantine, Lichii, Fortune's Eden, Orchid, Fritchii and others)

## Quick start

1. Download the latest release and unzip it anywhere.
2. Open `Fateloom.exe`.
3. Pick where you play, then set your mods folder and the game's RomFS folder (dumped from your own copy of the game).
4. Press **Read mods**. Fateloom lists every table two or more mods change.
5. Where two mods change the same row, pick which one wins, or keep both.
6. Press **Weave**.

Full steps, including where each program keeps its mods: [user guide](docs/USER_GUIDE.md).

## What merges

| | |
|---|---|
| Data tables (`GameData/*.bin`) | Merged row by row against the game's own copy. Rows only one mod changes or adds are all kept. |
| Same row changed by two mods | You pick: one mod wins, or keep both (the second mod's row is added after the first mod's group of rows). |
| Models, textures, sound | Can't be merged. Fateloom says which mod's copy is used. |
| Code patches and hooks | Reported when two mods write the same bytes or hook the same place. |
| DLL mods' table edits (ObeliskChamber) | Recorded by starting the game once without a window, then merged like data mods. Needs an ObeliskChamber version that can record them (coming soon; Fateloom tells you when yours can't yet). |

## For mod makers

Nothing is required. Code mods for the recomps can add an optional `hooks.txt` that tells players what each hook does:
[mod-maker guide](docs/MOD_MAKERS.md).

## Docs

- [User guide](docs/USER_GUIDE.md): setup, picks, the command line, troubleshooting
- [Mod-maker guide](docs/MOD_MAKERS.md): `hooks.txt`, `merge_tables = off`, merging cleanly
- [How it works](docs/HOW_IT_WORKS.md): table format, three-way merge, each program's mod rules
- [Building](docs/BUILDING.md): build from source, the demo mod set
- [Changelog](CHANGELOG.md)

## License

GPL-3.0-or-later (see [LICENSE](LICENSE)). Fonts: Cinzel and Alegreya Sans, SIL Open Font License 1.1
(`app/assets/OFL-*.txt`).

Fateloom ships nothing from the game. It reads the game files from your own dump on your own machine.
