<p align="center"><img src="docs/images/banner.png" alt="Fateloom: weave your mods into one" width="640"></p>

# Fateloom

**A mod merger for Fire Emblem: Fortune's Weave.**

Fateloom compares mods with your own game files and combines changes to data tables, text and menu layouts.
When mods disagree, you can choose which changes to keep. Fateloom also checks code patches and can combine
compatible DLL mods on Windows PC ports. Keep your original mods installed.
Fateloom can temporarily rename replaced patch files and DLLs. Undo restores their names.

## Works with

- **Recomps (PC ports):** ObeliskChamber, fefw-recomp, EmblemWeave
- **Emulator:** Eden's Switch 2 forks (Eglantine, Lichii, Fortune's Eden, Orchid, Fritchii and others)

## Quick start

1. Download the latest release and unzip it anywhere.
2. Open `Fateloom.exe`.
3. Pick where you play, then set your mods folder and the game's RomFS folder (dumped from your own copy of the game).
4. Press **Read mods**. Check the version and any mods left out on **Overview**.
5. Review the choices on **Tables and files** and **Code and hooks**.
6. Press **Weave**. Check the result before playing. On PC, run Set up again after code changes.

Full steps, including where each program keeps its mods: [user guide](docs/USER_GUIDE.md).

## What merges

| | |
|---|---|
| Data tables (`GameData/*.bin`) | Merged row by row against the game's own copy. Any number of mods per table; rows only one mod changes or adds are all kept. |
| Texts (`Msg/**/*.msbt`) | Merged text by text, in every language. Any number of mods can change or add texts in one file. |
| Menu layouts (`Layout/**/*.arc`) | Merged screen by screen. Two mods can change different screens and pictures of one layout. |
| The same value, text or screen changed by several mods | You pick which mod's version is used (the load-order winner until you pick). For rows without a name of their own, you can keep every version. |
| Models, textures, sound, map scripts | One file can't be combined, so you pick the mod. A choice covers related files like a model and its materials. When mods change different parts, Fateloom keeps both and flags the combination. |
| Code patches and hooks | Choose between checked changes. Fateloom names any patches it can't combine and explains what leaving one out would cost. |
| DLL mods on Windows PC ports | **One DLL mod** is an optional merge included in the Windows download. Leave the supplied DLL beside Fateloom. Keep a copy of your saves. Read the mods again after playing to see choices reported by the game. |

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
