use super::*;
use crate::code;
use std::collections::BTreeSet;

#[derive(Debug)]
pub struct Status {
    pub folder: Found,
    pub expected: PathBuf,
    pub issues: Vec<String>,
    pub missing_mods: Vec<String>,
}

/// An Undo can finish its available moves while a mod is away. Keep this
/// separate from the one-time notices returned by the transaction.
#[derive(Debug)]
pub struct Deferred {
    pub name: String,
    pub file: String,
    pub dll: bool,
    /// A disabled original was found again, possibly under a new rank.
    pub returned: Option<String>,
}

/// A damaged record becomes a note, so that it never stops reading the mods.
pub fn still_off(root: &Path, notes: &mut Vec<String>) -> Result<Vec<Deferred>, String> {
    let mut out: Vec<Deferred> = Vec::new();
    for (group, dll) in [("dlls", true), ("patches", false)] {
        let away = transaction::read_away(root, group, false, notes).map_err(|e| e.to_string())?;
        if away.is_empty() {
            continue;
        }
        let mut disabled = std::collections::BTreeMap::new();
        // Only compare potential matches. Never follow a link or use a
        // report path as permission to move a file.
        for (_, dir) in code::find_mods(root) {
            for tree in ["exefs", "exefs_patches"] {
                let mut dirs = vec![dir.join(tree)];
                while let Some(d) = dirs.pop() {
                    if !record::plain(&d).is_ok_and(|m| m.is_dir()) {
                        continue;
                    }
                    let Ok(entries) = fs::read_dir(d) else {
                        continue;
                    };
                    for entry in entries.flatten() {
                        let p = entry.path();
                        let Ok(meta) = record::plain(&p) else {
                            continue;
                        };
                        if meta.is_dir() {
                            if !dll {
                                dirs.push(p);
                            }
                            continue;
                        }
                        let Ok(rel) = transaction::relative(root, &p) else {
                            continue;
                        };
                        let Some(name) = rel.strip_suffix(codefix::OFF) else {
                            continue;
                        };
                        let leaf = Path::new(name).file_name();
                        if !away.iter().any(|(n, _)| {
                            Path::new(n)
                                .file_name()
                                .zip(leaf)
                                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
                        }) {
                            continue;
                        }
                        if let Ok(bytes) = transaction::checked(root, &rel).and_then(fs::read) {
                            disabled.insert(name.to_owned(), dllmerge::digest(&bytes));
                        }
                    }
                }
            }
        }
        let matches = record::originals(&away, &disabled, |_, _| false);
        for ((file, _), found) in matches {
            let returned = match found {
                Ok(record::Original::Off(n)) => Some(n),
                _ => None,
            };
            // Two remembered versions of one absent file need one line.
            if out.iter().any(|d| d.file == file && d.dll == dll && d.returned == returned) {
                continue;
            }
            out.push(Deferred {
                name: source(root, &[], &file),
                file,
                dll,
                returned,
            });
        }
    }
    Ok(out)
}

/// A read-only check for the app and CLI. Use the selected dump to include
/// changes to originals. Replan code for a specific build before writing.
pub fn inspect(
    root: &Path,
    table_name: &str,
    first_wins: bool,
    dump: Option<&folder::Dump>,
) -> Result<Vec<Status>, String> {
    let found = find(root)?;
    let manual = found.iter().any(|f| {
        f.kind == Kind::First
            && !f.dir.join(transaction::RECEIPT).exists()
            && fs::read_to_string(f.dir.join(codefix::MARKER))
                .is_ok_and(|text| text.lines().any(|l| l.starts_with("off\t")))
    });
    let mods = code::find_mods(root);
    let names = choices::Names::new(root);
    let mut out = vec![];
    for f in found {
        let expected = root.join(f.kind.name(table_name));
        let mut issues = vec![];
        let dir = &f.dir;
        let rel = transaction::relative(root, dir).map_err(|e| e.to_string())?;
        if f.off {
            issues.push("Switched off. Switch it on before merging.".into())
        }
        if f.duplicate {
            issues.push("Duplicate. Move all but one copy out of the mods folder.".into())
        }
        // Older releases recorded paths alone. The switched-off file
        // report supplies the exact manual renames before Undo can run.
        let legacy = f.kind.code() && manual;
        if legacy {
            issues.push(
                "Older code copies. Check the switched-off files before using folders --undo-code."
                    .into(),
            );
        }
        if dir != &expected && !legacy {
            let action = match f.kind {
                Kind::Hooks => "Remove the old hook helper instead of trying",
                Kind::Dlls => "Undo the DLL merge and install it again",
                _ => "Merge again",
            };
            issues.push(format!(
                "{action} to restore its place at {}.",
                expected.display()
            ))
        }
        if rel.split('/').count() > host::mod_depth() as usize {
            issues.push("Too deep for this program to load.".into())
        }
        let mut sources = BTreeSet::new();
        if f.kind == Kind::Dlls {
            if dir.parent() == Some(root) {
                match dllmerge::check_installed(dir, false) {
                    Ok(p) => {
                        if p.port != host::kind() {
                            issues.push("Made for a different program.".into())
                        }
                        issues.extend(
                            p.notes
                                .into_iter()
                                .filter(|n| !dllmerge::describes_only(n)),
                        )
                    }
                    Err(e) => issues.push(e.to_string()),
                }
            }
        } else if !legacy {
            if let Err(e) = verify(root, &f) {
                issues.push(e.to_string())
            }
        }
        if f.kind == Kind::Tables {
            let text = fs::read_to_string(dir.join(folder::INPUTS)).unwrap_or_default();
            for line in text.lines() {
                let cols: Vec<_> = line.split('\t').collect();
                if let ["file" | "ext" | "lite" | "code", name, ..] = cols.as_slice() {
                    sources.insert(name.to_string());
                }
            }
            if let Some(dump) = dump {
                if dir == &expected {
                    if let Some(why) =
                        folder::changed_since_merge(dump, root, table_name, first_wins)
                    {
                        issues.push(why)
                    }
                }
            } else {
                issues.push("Give --romfs to check the original tables and mod files.".into())
            }
            for (name, path) in &mods {
                let key = if host::fefw_family() {
                    name
                } else {
                    code::in_title(name)
                };
                if sources.contains(name)
                    && folder::part_on(path, "romfs")
                    && host::order_by(first_wins, key, &rel).is_lt() == first_wins
                {
                    issues.push(format!("{name} has higher priority for tables."));
                }
            }
        } else if f.kind.code() {
            let text = fs::read_to_string(dir.join(codefix::MARKER)).unwrap_or_default();
            for line in text.lines() {
                match line.split('\t').collect::<Vec<_>>().as_slice() {
                    ["clash" | "unpicked", _, _, mods, _] => {
                        sources.extend(mods.split(", ").map(str::to_owned))
                    }
                    [name, _, hooks, "patch" | "hook"] => {
                        sources.insert(name.to_string());
                        sources.extend(
                            hooks
                                .split(", ")
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned),
                        );
                    }
                    ["source" | "moved" | "joined" | "omit", name, ..] => {
                        sources.insert(name.to_string());
                    }
                    ["off", p] => {
                        sources.insert(source(root, &mods, p));
                    }
                    _ => (),
                }
            }
            if let Some(saved) = text
                .lines()
                .find_map(|l| l.strip_prefix("inputs\t"))
                .filter(|_| !legacy)
            {
                if code_inputs(root).as_deref() != Ok(saved) {
                    issues.push("The code mods or their switches changed. Merge again.".into())
                }
            } else if !legacy {
                issues.push("Check these older copies with the code command.".into())
            }
            // codefix::verify already checked the actual application
            // order. A name sorting earlier is harmless when inputs match.
        } else if f.kind == Kind::Hooks {
            let before = hookmod::before_it(root);
            if !before.is_empty() {
                issues.push(format!("Loads after {}.", before.join(", ")))
            }
        }
        let missing_mods: Vec<_> = sources
            .into_iter()
            .filter(|m| names.current(m).is_none())
            .collect();
        if !missing_mods.is_empty() {
            issues.push(format!(
                "Missing or disabled mods from this merge include {}.",
                missing_mods.join(", ")
            ))
        }
        out.push(Status {
            folder: f,
            expected,
            issues,
            missing_mods,
        });
    }
    Ok(out)
}

pub(super) fn verify(root: &Path, f: &Found) -> io::Result<()> {
    let group = match f.kind {
        Kind::Tables => "tables",
        Kind::Hooks => "hooks",
        _ => "patches",
    };
    let missing = || io::Error::other("Missing or damaged record. Merge again before playing.");
    let r = transaction::read(&record::path(root, group)?)?.ok_or_else(missing)?;
    if transaction::read(&f.dir.join(transaction::RECEIPT))?.as_ref() != Some(&r) {
        return Err(missing());
    }
    verify_contents(f, &r)
}

// The launcher may change mod.ini after publication. Its presence is
// allowed for recognition, but still prevents deleting the original tree.
pub(super) fn verify_contents(f: &Found, r: &transaction::Receipt) -> io::Result<()> {
    let mut files = transaction::tree(&f.dir)?;
    files.remove(transaction::RECEIPT);
    let variable = |s: &str| {
        s == "mod.ini"
            || (f.kind == Kind::Hooks
                && matches!(s, "hooks_first.tsv" | "hooks_seen.tsv" | "hooks_seen.tmp"))
    };
    files.retain(|n, _| !variable(n));
    if !r.1.values().any(|saved| {
        let mut expected = saved.clone();
        expected.retain(|n, _| !variable(n));
        expected == files
    }) {
        return Err(io::Error::other(
            "The generated files are damaged or have changed. Merge again.",
        ));
    }
    Ok(())
}

/// Normalize only the suffix changed by our own publication.
pub(crate) fn code_inputs(root: &Path) -> Result<String, String> {
    let scan = code::read_scan(root);
    let mut data = vec![format!("{:?}", host::kind())];
    for p in scan
        .patches
        .iter()
        .map(|p| &p.path)
        .chain(scan.whole.iter().map(|(_, p)| p))
    {
        let name =
            transaction::relative(root, &codefix::switched_on(p)).map_err(|e| e.to_string())?;
        let bytes = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        data.push(format!("{name}\t{}", dllmerge::digest(&bytes)));
    }
    for s in scan.sites {
        data.push(format!(
            "{}\t{}\t{}\t{}",
            s.mod_name, s.build, s.addr, s.kind
        ))
    }
    data.sort();
    Ok(dllmerge::digest(data.join("\n").as_bytes()))
}

#[test]
fn refusal_names_the_remaining_copy_and_absent_mod() {
    let root = std::env::temp_dir().join(format!("refusal-{}", std::process::id()));
    let d = root.join("03-Merged");
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join(folder::MARKER), "old").unwrap();
    fs::write(
        d.join(folder::INPUTS),
        "file\tGone\tGameData/X.bin\tcontent 0\n",
    )
    .unwrap();
    let code = root.join("02-Fateloom code");
    fs::create_dir_all(&code).unwrap();
    fs::write(
        code.join(codefix::MARKER),
        "P\t0x10\tMissing hook\thook\noff\tPack/P/exefs/a.ips\n",
    )
    .unwrap();
    let note = after_refusal(&root).join(" ");
    assert!(note.contains("Missing hook") && note.contains("Pack/P"));
    assert!(note.contains("03-Merged") && note.contains("Gone") && note.contains("still enabled"));
    fs::write(d.join("mod.ini"), "romfs=off").unwrap();
    assert!(after_refusal(&root)
        .join(" ")
        .contains("still switched off"));
    fs::remove_dir_all(root).unwrap();
}

pub fn after_refusal(root: &Path) -> Vec<String> {
    let Ok(all) = inspect(root, "00-Merged", true, None) else {
        return vec![];
    };
    all.into_iter()
        .filter(|s| s.folder.kind == Kind::Tables || s.folder.kind.code())
        .map(|s| {
            let state = if s.folder.off {
                "is still switched off"
            } else {
                "is still enabled and can still change the game"
            };
            let mut text = format!("The previous merge at {} {state}.", s.folder.dir.display());
            if !s.missing_mods.is_empty() {
                text += &format!(
                    " It includes mods now absent or disabled: {}.",
                    s.missing_mods.join(", ")
                )
            }
            text
        })
        .collect()
}

pub(crate) fn source(root: &Path, mods: &[(String, PathBuf)], name: &str) -> String {
    let path = root.join(name.replace('\\', "/"));
    if let Some((owner, _)) = mods
        .iter()
        .filter(|(_, dir)| path.starts_with(dir))
        .max_by_key(|(_, d)| d.components().count())
    {
        return owner.clone();
    }
    name.split(['/', '\\'])
        .take_while(|s| {
            !s.eq_ignore_ascii_case("exefs") && !s.eq_ignore_ascii_case("exefs_patches")
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[test]
fn helper_and_dll_locations_need_their_own_commands() {
    let root = std::env::temp_dir().join(format!("advice-{}", std::process::id()));
    for (n, mark) in [("03-hooks", hookmod::MARK), ("04-dlls", dllmerge::MARK)] {
        fs::create_dir_all(root.join(n)).unwrap();
        fs::write(root.join(n).join(mark), "test").unwrap();
    }
    let rows = inspect(&root, "00-Merged", true, None).unwrap();
    assert!(rows[0].issues.join(" ").contains("Remove the old hook helper"));
    assert!(rows[1].issues.join(" ").contains("Undo the DLL merge"));
    fs::remove_dir_all(root).unwrap();
}
