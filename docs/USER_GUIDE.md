# Fateloom user guide

1. Open `Fateloom.exe`.
2. Under **Where do you play?**, pick **Emulator**, or open **Recomp** and pick your PC port.
3. Set your mods folder.
   - Eden family: right-click the game, then **Open Mod Data Location**. **Find my mods folder** looks in the usual places.
   - ObeliskChamber: use **Fill from ObeliskChamber.ini**.
   - fefw-recomp and EmblemWeave: use **Fill from fefw.ini**.
4. Set the game's RomFS folder from your own copy of the game. In the Eden family, right-click the game, then **Dump RomFS**.
   - If a game update changed tables, mods made before it can undo the update. When you also have the game files from before the
     update, set them under **Romfs of the game version before the update**. If you filled in **Update romfs**, Fateloom already has them.
5. Press **Read mods** and look through the pages:
   - **Data tables** lists every table two or more mods change, and every place where they disagree: the same value set two
     ways, a row one mod removes and another changes, or the same new row added in different ways. Each place shows every
     mod's value; pick the one to use. Until you pick, the mod that wins files in your load order wins. For rows without a name
     of their own (for example AssetTable's), **Keep both** keeps every mod's version, the winning one lowest.
     Any number of mods can change one table: everything only one of them changes or adds is kept.
   - **Code and hooks** lists where code patches and hooks clash. On a PC port, with its exe set on the Overview and its Set up
     done, each hook is also checked against the game's code:
     - **No other change found**: no mod's patch touches that spot.
     - **A mod changes the exact spot**: pick who wins there (see below).
     - **Made for another game version**: the spot may be somewhere else in your game. Fateloom shows the new address for the mod's maker. It doesn't
       change the mod: many mods hold more addresses inside their DLL, and those need updating too.
     - **No clear spot**: Fateloom can't tell where the hook belongs. Ask the mod's maker.

     **Two mods change the same spot** (recomps): one mod's code patch changes the exact place another mod hooks. ObeliskChamber's
     Set up would leave out all of the first mod's code patches; fefw-recomp's and EmblemWeave's would stop. Fateloom shows both
     changes side by side:
     - On one side is the mod with the hook, with what its maker says it does. On the other is the game's code as the patch
       changes it.
     - Pick who wins there. The other mod's change at that spot does nothing; everything else both mods change is kept. The mod
       with the hook wins until you pick.
     - Press **Merge with these picks**, or Weave. Fateloom writes a copy of the patches in a mod folder named
       `00-Fateloom code`.
       - On ObeliskChamber your mods' own files stay as they are.
       - On fefw-recomp, EmblemWeave and the Eden family, the mod's own patch file would still be used. So Fateloom switches it off:
         it adds `.fateloom-off` to the end of the file's name. What is in the file doesn't change, and it gets its name back when it
         isn't needed any more or you press **Take the copies away**.
     - Run Set up (ObeliskChamber: Rebuild the game code; EmblemWeave: build the game again). In the Eden family, just start the game
       again. ObeliskChamber's Set up still names the mod with the patches as left out and uses the copy in its place.
     - Play a little with both mods. Fateloom can't tell whether they get along in the game.
     - After you add, update, switch off or remove one of these mods, read your mods in Fateloom again and update the copies or
       take them away, then run Set up. Until then the copy stays in the game, and it can keep the first mod's own patches out.
     - To switch a copy off, press **Take the copies away**. Don't use the game's mod menu for it: Fateloom writes the folder new.
     - Before you delete Fateloom or the folder `00-Fateloom code` by hand, press **Take the copies away**, so that your mods' patch
       files are switched on again. If the folder is already gone, read your mods in Fateloom again and press it then.
     - In the Eden family, keep Fateloom's folders switched on under Add-Ons, and open Fateloom after you remove or switch off a mod
       before you play: its patches are in the merged copy too.
     - Sometimes only one of the two can win, or neither. Fateloom says why.

     **Two code patches change the same code** (every program): without a pick, the last mod by name goes on top, and parts of the
     other mod's change can stay around it. EmblemWeave doesn't build the game at all until you pick. Fateloom shows each place with every mod's version side by side:
     - Keep your dump's `exefs` folder beside the `romfs` folder you set on the Overview. Fateloom compares the patches with the game's
       own code in it. In the Eden family, **Dump RomFS** doesn't make that folder: turn on **Dump ExeFS** in the emulator's
       Filesystem settings and start the game once without mods, then put the `exefs` folder it makes beside your `romfs` folder.
     - Pick who wins at each place, or let one mod win everywhere. One mod's changes often need each other, so the same mod everywhere
       is the safer pick. All the places the mods don't share are kept from both.
     - If one mod was made to go on top of the other, leave it without a pick.
     - Merge and run Set up as above. The picks are in a second mod folder, `zz-Fateloom code` (not on EmblemWeave).
     - Two mods can also add code of their own in the same free space. They would get in each other's way. Fateloom moves one mod's
       code in a copy, so there is nothing to pick. When it can't, it says why: that space is small, and a few big mods fill it.
       On EmblemWeave, mods that add code there don't work at all.
       When both add the very same code, as mods by one author can, it is used once.
     - Update or take away the copies **before** you run Set up or start the game when you remove one of these mods. A leftover piece of a removed mod can
       crash the game.

     For a mod made for another game version, Fateloom also needs that version's code. ObeliskChamber keeps it when you switch
     versions. Otherwise set it on the Overview: the file named `main`, in `exefs` where the PC port was set up with that version.
6. Press **Weave**. Fateloom names the merged mod so that it wins those files over the single mods:

| Where you play | Which mod wins a file | Merged mod | Switching a mod off |
|---|---|---|---|
| Eden family | The first by name | `00-Merged` | The game's Properties, under Add-Ons |
| fefw-recomp, EmblemWeave | The last by name (ignoring case) | `zz-Merged` | Start its folder name with `-` or `_` |
| ObeliskChamber | The first by name, or the last with `[fs] mod_priority = last` | `00-Merged` or `zz-Merged` | `mod.ini` |

Fateloom warns you when a mod's name would sort past the merged mod, since that mod would then win over it.

What merges and what doesn't:
- Tables (`GameData/*.bin`) are compared row by row against the game's own copy. Every row that only one mod changes or adds
  is kept.
- A table made for the game version before the update keeps only the mod's own changes, so the update's other changes stay. Where both changed the same value,
  the mod's is used. This needs the
  game files from before the update (step 4). Fateloom weaves such a table even when only one mod changes it.
- Small patches of data files (`romfs_ext`, `.ips`) are woven in like any other change. Fateloom says so when it
  can't tell which copy of the table a patch was made for. This is for ObeliskChamber and the Eden family.
- When a mod takes a file out of the game (`romfs_ext`, `.stub`), no mod's copy of it counts. Fateloom names the mod; switch it off
  to keep the file.
- Mods for a DLC, or for another game, in the same mods folder are left alone on the PC ports.
- Other files (models, textures, sound) can't be merged. Fateloom says which mod's copy is used.
- A table Fateloom can't read is not merged either: one mod's copy is used, and Fateloom says so.

After you add, remove or switch mods, open Fateloom and weave again. The Overview says when the merged mod is out of date.
A future ObeliskChamber version will also check at every start and leave out a merged mod that no longer fits.

## Code mods that hook the same place (recomps)

Code mods (DLLs) attach themselves to places in the game. When two attach to the same place, the game goes through them by folder
name and stops at the first that handles it. The mods after it do nothing there, and nothing tells you.

The **hook helper** sorts this out:

1. On **Code and hooks**, press **Add the hook helper**. It adds a mod folder, `00-Fateloom hooks`, to your mods. You don't need
   to run Set up again, and your other mods are not changed.
2. Play as usual. The first time a shared place is reached the helper sees what each mod does there. From then on it lets the mods that add something
   or only watch go first, and the one that replaces what the game does last, so every mod gets its turn. It remembers this for the next start.
3. Press **Read mods** to see the shared places. When two mods replace the same thing, Fateloom says how they get on:
   - **They work together:** the game only looks something up there, so the helper asks both mods and uses the result that
     differs from the game's own. Nothing to do.
   - **They want different results from the same call:** pick whose counts then.
   - **Only the first runs:** the game may also change something there (give an item, for example), and two mods doing it could do
     it twice. Pick who goes first, or tick **Let all of them run** if you know that is fine. Try that on a copy of your save.
     It also counts for mods you add later that replace the same thing.

   Your choices count from the next start of the game.

Good to know:
- The helper only sees mods that load after it. Fateloom names those it can't reach; rename them so they sort after it.
- It can't tell which of two mods changed a decimal number, so there you pick, even if only one of them did.
- It can't make two mods agree when both change the same result to something different, and it doesn't touch code patches
  (`.pchtxt`, `.ips`).
- Some code mods don't hook: they swap one of the game's own function pointers for theirs. The helper doesn't see those.
- While it learns, the first call at a place can still go to the wrong mod.
- It works with Windows code mods (`.dll`), not with Linux ones (`.so`).
- If a game problem starts after you add it, press **Remove it** and try again without it.

## Command line

`fateloom-cli` does the same from a terminal. Add `--plays-on yuzu` (Eden family), `--plays-on fefw-recomp` or
`--plays-on emblemweave` when you don't play on ObeliskChamber. With `--plays-on yuzu`, the emulator's list of switched-off
mods is read too.

```
fateloom-cli merge-folder <game romfs> <mods folder> [--dry-run]   merge every table two or more mods change
        [--older <romfs before the update>]                         and keep the update's changes for older mods
fateloom-cli code <mods folder> [--game <game folder>]              code patches and hooks, and where they clash
    [--game-code <main>] [--other-code <main of another version>]   the game's code to check hooks against, if not found
    [--win "<mod with the patch>@0x<address>=hook"]   who wins where a patch sits on a hook: hook or patch
    [--win "<mod>@0x<address>"]   who wins where two patches change the same code ("@0x<address>" takes the pick back)
    [--resolve]   write or update the copies that keep the rest of both mods
fateloom-cli hooks <mods folder> [--add | --remove]                 the hook helper: add or remove it, and what it saw
fateloom-cli refresh <game romfs> <mods folder>                    merge again if the mods changed
        (add the same --patch <update romfs> you merged with)
```

## ObeliskChamber only

- **Code mods (DLLs) that edit tables are merged too.** Set ObeliskChamber.exe in the app, or pass `refresh ... --exe <ObeliskChamber.exe>`,
  and the game starts once without a window to record each DLL's edits. A DLL that edits no table has no part in the merge.
  This needs an ObeliskChamber version that can record them; with an older one, Fateloom merges the data mods only and says
  so, and the DLLs keep making their edits while the game runs.
- **`[fs] mod_priority = last`:** the merged mod is named `zz-Merged`. On the command line, add `--last-wins`.
- **The start-up check (future ObeliskChamber version):** when a mod the merge was made from is gone or switched off, has another copy of a merged file, a mod
  with files was added, or a DLL whose edits it holds is not loaded or was updated, the game leaves the merged mod out for
  that start and says so on screen. A changed settings file of a code mod is only seen when you weave again.


## How a merge stays correct

- The merged folder records what it was made from (`merge_inputs.txt`), the picks (`picks.tsv`, each tied to the mod it was
  made against) and the DLL edits it holds (`dll_edits.tsv`).
- Weaving again (or `refresh`) makes it again when a mod is added, removed or switched, a merged file changes, or a code mod's DLL or settings
  change.
- A future ObeliskChamber version checks the record at every start (mods, the merged files' copies, the DLLs) and does not use a merged mod that
  no longer fits.

## Troubleshooting

- **"looks like a single mod or the game's own folder"**: pick the folder that holds your mods, not one mod or the game.
- **"Choose the game's own folder inside the emulator's mods folder"**: pick the folder named by the game's 16-character title
  id (inside `load`), not `load` itself.
- **A mod sorts ahead of (or after) the merged mod**: rename it as the warning says. Otherwise its own copy of a merged file wins
  and the merge does nothing for that file.
- **The window doesn't open**: Fateloom draws with OpenGL. On a PC or virtual machine without a graphics driver, use
  `fateloom-cli` instead.
- **Something looks wrong in game**: press **Remove merged mod** on the Overview. Fateloom deletes only the folder it made
  (it carries `merged_by_obelisk_modmerge.txt`); your own mods are never touched.
