# Fateloom user guide

## Before you play

1. Close the game. Open **Fateloom** and expand **Where you play and your folders** on **Overview**.
2. For the Eden family, pick **Emulator**. Right-click the game in the emulator and choose **Open Mod Data Location**.
   Choose that game's folder inside `load` or use **Find my mods folder**. On PC, choose **ObeliskChamber**,
   **fefw-recomp** or **EmblemWeave**, then use **Fill from ObeliskChamber.ini** or **Fill from fefw.ini**.
   Check the paths, especially after moving or updating the game.
3. Choose **Game romfs** from an untouched dump of your own game. It contains `GameData`. In the emulator you can
   right-click the game and choose **Dump RomFS**. For code changes, keep the original `exefs` folder with
   `main` inside it beside `romfs`. A PC port may have already changed the code it runs.
4. Press **Read mods**. Review the game version and any warnings on **Overview**. **Threads (mods)** lists
   individual mods and what Fateloom could check. Review **Tables and files** and **Code and hooks**.
5. Press **Weave** to save your answers and update the tables and code copies. The result says what was written
   and what still needs attention. An older merge can still affect play after a refusal. Fix the named issue
   and press **Read mods** again, or remove the old merge. When **Weave** is grey, follow the link
   beside it. For example, **Choose which mod should win** opens **Code and hooks**.
   When everything is up to date, **Overview** shows what Fateloom made and how long ago.
6. After changing code, run Set up again on PC. In ObeliskChamber, rebuild the game code.
   In EmblemWeave, build the game again. Restart the emulator if you play there.

Repeat **Read mods** and **Weave** after installing, updating, moving, switching or removing a mod.
Your game may keep using an old merge until you do. Wait for a job to finish before changing folders.
Use **Cancel** to stop reading. Once Fateloom starts writing, closing the window lets it finish.
If the mods changed and there are new questions, Fateloom refreshes the preview and asks you to
check it before weaving. If the tables were written but the code could not be finished, your
choices stay on screen. Close any program using the files and press **Weave** again.

## Which game files to choose

| What you have | Game romfs | Update romfs | Other version’s romfs |
|---|---|---|---|
| One complete dump | The version you play | Leave empty | Leave empty |
| Two complete dumps | The version you play | Leave empty | The other version |
| 131072 and just the changes for 1.2.0, playing 1.2.0 | 131072 | Changed files for 1.2.0 | Leave empty |

**Overview** shows what the tables and code say about your version. The versions of fefw-recomp and
EmblemWeave checked here build 131072 only. For 1.2.0, use a program that supports it.
If the game files look edited or mix versions, choose a clean dump. Check the program's own settings too.
An old settings file can point at edited files even when the folder name looks right.

A mod for the other version is left out of the merge. Its own folder can still affect the game.
Switch it off or get a matching release. With both dumps, Fateloom can sometimes offer these choices.

- **Update this mod’s tables** applies changes from 131072 to 1.2.0 in the merge.
  It can't update code or convert a mod in the other direction. Check the author's advice first.
- **It is for my version** is available when rows, texts or layouts suggest another version.
  Use it if you know the mod matches your game or deliberately brings back older wording or screens.
  It cannot override a mismatch in table columns, code or patches.
- **Take back** restores the automatic check. Press **Weave** to save the change.

An unknown version means Fateloom lacks enough evidence. It can still include the mod.
Check the version on the mod's page.

## Data tables

Questions come first. Each answer shows what you get and what you give up. **Used now** shows the
current result, often decided by the order the game loads your mods. The gold button marks that answer.
Overview and the link beside Weave count the clashes still decided by load order.
Follow the links to see which changes would be lost. You can leave those decisions to the game.
A click answers the whole question.
Expand **Details** for individual changes. Fateloom checks the new combination before you save it.

- **Game value** restores that part of the original game. **Keep both**, where offered, keeps
  each distinct version as an extra row.
- When the rows can't be matched safely, a choice can cover a whole list. Choosing one version
  drops other changes to that list. Other groups and tables still merge.
- **Looks that apply over other mods’ looks** explains when two changes can both apply.
  A later outfit can replace a body while keeping an earlier hairstyle. The game decides which
  conditions apply as you play.
- Texts and menu layouts are merged as well. You are asked only when two mods change the same text
  or the same screen. One answer counts for that text in every language where the same mods change it.
- For models, sound, textures and map scripts, the game can use only one mod's file. You choose whose.
  A choice covers related files, like a model and its materials or a sound bank and its index.
  If two mods change different parts, Fateloom keeps both and tells you to check them together.
  Colour variants can be chosen separately when the underlying model and materials agree.
- With both versions' game files, texts and layouts made for the other version are fitted to yours.
  Fateloom keeps what the mod changed and takes everything else from your game. When both the
  update and the mod changed a screen, check the mod's screen in play. If a file also has a patch,
  the patch can still change the chosen file in the game.
- Expand the lists below the questions to see what was combined without a choice, what one mod
  changed and any file that couldn't be merged.

If a mod would take priority over the merged tables, **Rename a mod folder first** opens the
suggested new name. Rename the original folder while the game is closed and press **Read mods**.
If a table can't be written safely, Weave stops. Check the named mod and both game versions.
Take back an unsaved choice if it caused the problem, or switch off the affected mod and read again.

## Code and hooks

A hook lets a PC mod run when the game reaches a particular place. A patch changes the game's
instructions or data. When they disagree, read what each option keeps and what the other mod loses.
A mod's name alone can't tell you what its code does.

Choose a side, even when the current merge is blocked. Fateloom checks your new choices together.
Open **Details** for individual choices and the places to show a mod maker.
If Fateloom asks for the original code, check that `exefs/main` is beside your game’s RomFS.
On PC, set **Game program** to check the program's own hooks. You can also select its list under
**More code checks**.

**A partial merge still needs attention.** Independent repairs can work while other patches still
overlap, get skipped or stop the game from building. On EmblemWeave, an unresolved repair blocks Weave.
If Fateloom offers to leave out patches, read the names before accepting. Each option stops **all**
patches from its named mods, including changes outside this clash. Choosing a different option
replaces the first choice. Fateloom says “fewest” only when it has ruled out smaller choices.
If your choice is no longer needed or leaves another clash, the page tells you.
On EmblemWeave, you can choose a winner and leave out incompatible patches in either order.
Both choices must work together before you can save them.

Tables, hooks and DLLs stay enabled and might need those patches. Switch off the
whole mod if necessary. **Include patches … again** takes back the choice. Press **Weave** again
when the remaining changes work together.

## One DLL mod on Windows

**New, please keep a copy of your saves.** DLLs run only on PC recompilations. They can do anything
the game can do on your PC. Use only mods you trust. Reading the list in Fateloom doesn't run them.

1. Close the game. Finish the table and code merge first. On **Code and hooks**, remove the old hook
   helper if it's present. The two can't run together.
2. Look under **One DLL mod**. Check which DLLs can be combined and why others will still run
   separately. The Windows download includes the DLLs Fateloom needs. Keep them beside
   `Fateloom.exe`. If one is missing, unpack the whole download again.
3. Choose **Make merged DLL mod**, then **Make**. Fateloom adds `.fateloom-off` to the names of
   the selected original DLLs. Their contents stay the same. Keep the original folders installed
   and enabled. The combined mod needs them for settings, saves and other files.
4. After playing, close the game and press **Read mods** again. Some choices appear only after
   the game reports a clash. Pick which value to use, which mod should get the first chance to
   take over a function, or which should run last when every change runs. The game needs a fixed
   order for frame updates. You can see that order but can't change it.
5. To apply your DLL choices, use **Undo DLL merge** and then **Make merged DLL mod** again.
   **Clear DLL choices** returns to the normal order the next time you make the merged DLL.
   The installed choices still apply until you undo that merge. Fateloom drops choices for
   DLLs you removed. Undo restores the original names. Use it before changing combined mods or their tables.
   If the files or values changed since play, review the next report again.

Some ObeliskChamber builds can record DLL edits separately. When available, **Record DLL edits
when weaving** on Overview starts ObeliskChamber and runs the enabled DLLs. Only choose this for
trusted mods. An edit that depends on another mod or changes between runs can still be left to
the game. Recording is unavailable while the merged DLL is installed.

## What stays installed and how to undo

Keep your original mods. Fateloom puts changed tables together in `00-Merged` or `zz-Merged`,
including tables changed by a single mod. A launcher may number or rename the folder. Overview
shows the name it has now. Keep Fateloom's folders enabled and in the order shown. Move duplicate
copies out of the mods folder. If a file can't be verified, move it somewhere safe as directed.

- **Remove merged mod** on Overview restores the original patches first. If that stops, the tables stay in place.
  Next it removes the merged tables and their saved choices. If Fateloom finds a file you added, it names it
  and leaves the folder in place. Move that file somewhere safe, then try again.
- **Remove code copies** removes only the patch copies. On fefw-recomp, EmblemWeave and the Eden family,
  replaced patch files get `.fateloom-off` while the copies are in use. Undo restores their names.
  ObeliskChamber keeps the original patch names throughout.
- **Undo DLL merge** on Code and hooks is separate. Use it before uninstalling or moving a combined DLL mod.

If a mod is missing, Fateloom restores the other names and remembers the missing file. Put the mod back,
then remove the code copies or undo the DLL merge again. You can ignore the reminder if you
removed that mod for good. If you installed an update over an older copy,
Fateloom keeps the update in place and tells you where it saved the earlier file.

Use these buttons before deleting Fateloom. Leave the records beside the mods folder in place.
After an interrupted change, read the mods again. Check any saved folders Fateloom names before
deleting anything. After removing code copies, run Set up again on PC.

If the window won't open, check that your graphics driver supports OpenGL or use the command line.

## Command line

`fateloom-cli` does the same from a terminal, except One DLL mod, which needs the window. Add `--plays-on yuzu` (Eden family), `--plays-on fefw-recomp` or
`--plays-on emblemweave` when you don't play on ObeliskChamber. With `--plays-on yuzu`, the emulator's list of switched-off
mods is read too.

```
fateloom-cli versions <mods folder> --romfs <game romfs>           check versions before merging
fateloom-cli merge-folder <game romfs> <mods folder> [--dry-run]   merge every changed table
        [--patch <update romfs> | --older <other complete romfs>]  compare both game versions
        [--game <game folder>]                                     compare the game's settings with your files
        [--update-mod <name> | --for-my-version <name>]            choose separately for each mod
        [--auto-version <name>]                                    clear a saved version choice
        [--language USen]                                          read names from this game message folder
        [--group "number=mod folder"]                              answer a whole question from the preview
        [--details]                                                show individual places and other checked options
        [--show-changes]                                           list even changes by just one mod
        [--pick "file|sheet|row|column=mod"]                       answer one choice
        [--all "mod folder"]                                       choose it wherever it is an option
fateloom-cli code <mods folder> [--game <game folder>]              code patches and hooks, and where they clash
    [--game-code <main>] [--other-code <main of another version>]   the game's code to check hooks against, if not found
    [--win "<mod with the patch>@0x<address>=hook"]   who wins where a patch sits on a hook: hook or patch
    [--win "<mod>@0x<address>"]   who wins where two patches change the same code ("@0x<address>" takes the pick back)
    [--romfs <game romfs> [--patch <update romfs> | --older <other complete romfs>]]
    [--details]   show the addresses and --win arguments for the checked options
    [--leave-out-code "<mod>" | --include-code "<mod>"]   leave out or restore all its patches
    [--resolve]   write or update the copies that keep the rest of both mods
fateloom-cli folders <mods folder> --romfs <game romfs>             check Fateloom’s folders
fateloom-cli folders <mods folder> --undo-code                     remove just the code copies
fateloom-cli folders <mods folder> --undo-tables                   remove just the table merge
fateloom-cli refresh <game romfs> <mods folder>                    merge again if the mods changed
        (add the same --patch <update romfs> you merged with)
```

Start with `merge-folder` and `--dry-run`. A question can cover a whole look, the number of uses
for several items or a recruiting price. Each answer shows what the merge would give you, including
changes the mods agree on. For example, if one mod removes an item requirement and both change the
amount, picking the smaller amount still leaves the item out. For looks, the last matching row that
sets a part wins. A later outfit can replace the body while keeping an earlier choice of hair.

Use `--group "1=Blue"` to take Blue's side of question 1. Use the exact folder name shown.
Repeat `--group` to answer more questions. Preview again if your files, mods or choices change,
as the numbers can change too. Drop `--dry-run` to save the individual picks behind those answers.
If you want different answers within a group, use `--pick` for those places instead.

For code, a single working side tells you what the other mod loses. If Fateloom can’t combine the mods yet,
an option that passed a fresh check still needs your pick. Copy **all** its `--win` arguments
from `--details` and preview again before adding `--resolve`. Each line marked “One place only”
is a separate alternative. Check any combination in another preview. A suggestion to leave out code
applies to every patch in the named mod. Its tables, hooks and DLLs can still need those patches.

Use the place printed by `--dry-run --details`, including `whole list` when shown. For example,
`--pick "GameData/Example.bin|Shop|Market|whole list=Game value"` restores the original market list.
To undo a reset, give the mod's name in place of `Game value`. A specific pick takes priority over
`--all`. Other saved choices stay in place. A preview saves nothing.
