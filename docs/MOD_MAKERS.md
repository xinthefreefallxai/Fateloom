# Fateloom for mod makers


Nothing here is required. Fateloom works with any mod. These two optional files are for code mods (`.sites` hooks and DLLs)
made for the recomps; emulators don't load those. `merge_tables` and the capture run are ObeliskChamber's only.

## `hooks.txt`: say what your code does

Put a text file named `hooks.txt` in your mod's folder, beside `mod.ini`. Fateloom shows its lines to players in the code
report, next to each hook, and uses the addresses to find mods that hook the same place.

```
# hooks.txt (optional): what this mod's code does
about = Lets Kai recruit scouts and gives him his own lance

@nsobid DB93B0125F4850601D61C3EDDE012F8EB2ECFE77
0x7101234560 = Adds the scout permission key to the can-recruit check
0x7101234a00 = Raises the support points cap for pairs with Kai
0x710005d170 = Counts play time each frame

@nsobid BDE67CF40E0FE77113188F3AA9D01DD545C6B536
0x7101238880 = Adds the scout permission key to the can-recruit check
```

(The first two addresses of each block are placeholders. `0x710005d170` is one of Obelisk Chamber's own places, the
frame update.)

The format:

| Line | Meaning |
|---|---|
| `about = <text>` | One line on what the mod's code does as a whole. |
| `@nsobid <build ID>` | The lines below are for that game version (the same line as in a `.sites` file). Lines above the first `@nsobid` are for every version. |
| `0x<hex address> = <text>` | What your hook at that address does. One line per hook. The `0x` is required. |
| `# ...` | A comment: a whole line that starts with `#`. Blank lines are fine. |

- List every address your DLL hooks: the sites of your own `.sites` file, and also any place you hook that Obelisk Chamber or
  another mod provides. Those hooks are in no other file, so `hooks.txt` is the only way Fateloom can see them before the
  game runs.
- When a game update moves your hooks, `fateloom-cli code <mods folder> --game-code <new main> --other-code <old main>` suggests
  the new address of each hook in your `.sites` files. Check each one, and update the addresses inside your DLL as well.
- Write what the hook changes for the player ("Raises the support cap for pairs with Kai"), not how ("midhook, sets w25").
- Without `hooks.txt` Fateloom falls back to the comments in your `.sites` file (the text after `#` on a site's line, or the
  comment lines just above it), and without those it says the mod does not describe the hook.

## Sharing a place with other mods' hooks

- Return 0 from a midhook or entry hook whenever your mod changes nothing for this call. Returning nonzero ends the call for every
  hook after yours.
- To add to a game function, hook its entry, run the original with `call_guest`, put its result in `c->x[0]` and return 1,
  rather than writing the whole function again. Then other mods' hooks there still run, inside yours. The call comes back
  through your own hook: keep a per-thread flag and return 0 while it is set, or the game loops until it crashes.
- If you do replace a whole function, answer every case you don't change exactly as the game would. The hook helper then lets your
  version and another mod's both count, wherever the game's function only looks something up and
  answers with a whole number, a yes/no or a pointer (`x0`).
- Players can add Fateloom's hook helper, which orders the hooks at a shared place by what they answer.

## `mod.ini`: `merge_tables = off`

A DLL's table edits are normally put into the merged mod, and the game then skips running them. Add this line to your
`mod.ini` when your edits must run in the game at every start instead:

```ini
merge_tables = off
```

Use it when the edit depends on something Fateloom cannot see: the player's save, the date, or rows that a data mod adds.
You do not need it for random values or for edits that build on another DLL's rows: the capture run calls each edit twice
and all of them one after the other, and Fateloom leaves such edits to the game by itself. That also means your
`edit_file` callback is called up to three times for a file in a capture run, so it must not rely on being called once.


## Data mods

Data mods need nothing from you. To merge cleanly with other mods:
- Change only the rows you need. Fateloom keeps every row that only one mod changes or adds, so a mod that ships a whole table
  with only a few edits still merges row by row.
- Add new rows after a whole group of rows (for example after a class's last asset row), not in the middle of another group.
  Fateloom places another mod's added rows after the end of the group too.
