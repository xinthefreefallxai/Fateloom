//! Read-only appearance preview for the versions listing and the app.
//! Resolve the same enabled copies and sibling names as the folder merge.
use super::*;
use crate::order::{looks, Parts};

/// The single-file command has no install folder. Only the game's neighbouring
/// files are known. Use merge-folder to include changes to those neighbours.
pub fn merge_one(
    path: &Path,
    base: &Table,
    named: &[(String, Table)],
    pick: crate::merge::Picks,
) -> Result<(Table, Vec<Conflict>, Vec<String>), String> {
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Missing table name")?;
    let dump = Dump::one(path.parent().unwrap_or(Path::new(".")));
    let parts = Parts::read(filename, |f| {
        dump.find(f)
            .map(|p| fs::read(&p).map_err(|e| format!("Can't read {}. {e}", p.display())))
            .transpose()
    })?;
    let rel = format!("GameData/{filename}");
    let mut notes = vec![];
    let (t, c, proof) = crate::merge::audited(
        base,
        named,
        pick,
        &parts,
        &mut |_, _| {},
        &mut |base, mods, names, out, sources| {
            parts.replacement_notes(&rel, base, mods, names, out, &mut notes);
            let mut review = looks::Review::default();
            review.record(&rel, &parts, base, mods, names);
            review.merged(&rel, names, out, sources);
            let root = Dump::one(
                path.parent()
                    .and_then(Path::parent)
                    .unwrap_or(Path::new(".")),
            );
            review.read_people(&root);
            let mut details = review.notes();
            let mut warnings = review.warnings();
            crate::explain::Names::localize_looks(&root, "USen", &mut details, &mut warnings);
            notes.extend(looks::summarize(&details));
            notes.extend(warnings.iter().map(ToString::to_string));
        },
    )
    .map_err(|e| e.to_string())?;
    notes.extend(proof.notes);
    Ok((t, c, notes))
}

pub fn scan_looks(
    dump: &Dump,
    root: &Path,
    versions: &crate::version::Report,
) -> Result<Vec<looks::Reach>, String> {
    let mut review = looks::Review::default();
    let mods: Vec<_> = find_mods(root)
        .into_iter()
        .filter(|(_, dir)| !dir.join(MARKER).is_file() && has_data(dir) && romfs_on(dir))
        .collect();
    let mut ext = Ext::default();
    if crate::host::reads_romfs_ext() {
        for (i, (_, dir)) in mods.iter().enumerate() {
            let d = dir.join("romfs_ext");
            let mut paths = vec![];
            files_below(&d, "", &mut paths);
            paths.sort();
            ext.add(i, &d, &paths);
        }
    }
    for suffix in crate::order::SUFFIXES {
        let path = format!("GameData/AssetTable{suffix}.bin");
        scan_file(dump, &mods, &ext, versions, &path, &mut review)?;
    }
    review.read_people(dump);
    let mut warnings = review.warnings();
    crate::explain::Names::localize_looks(dump, "USen", &mut [], &mut warnings);
    Ok(warnings)
}
fn scan_file(
    dump: &Dump,
    mods: &[(String, PathBuf)],
    ext: &Ext,
    versions: &crate::version::Report,
    path: &str,
    review: &mut looks::Review,
) -> Result<(), String> {
    let lower = path.to_ascii_lowercase();
    let mut inputs = Vec::new();
    for (name, dir) in mods.iter().cloned() {
        let own = find_ci(&dir.join("romfs"), path);
        inputs.push((name, dir, own));
    }
    if !ext.removed_by(&lower).is_empty() {
        return Ok(());
    }
    let patches = ext.ips.get(&lower);
    let read = |p: &Path| fs::read(p).map_err(|e| format!("Can't read {}. {e}", p.display()));
    let Some(game) = dump.find(path) else {
        return Ok(());
    };
    let active = |name: &str| versions.mods.get(name).is_some_and(|m| !m.skipped);
    if patches.is_none() && !inputs.iter().any(|(n, _, p)| active(n) && p.is_some()) {
        return Ok(());
    }
    let parts = Parts::read(path, |other| {
        if !ext.removed_by(other).is_empty() {
            return Ok(None);
        }
        dump.find(other)
            .or_else(|| {
                inputs
                    .iter()
                    .filter(|(n, _, _)| active(n))
                    .find_map(|(_, dir, _)| find_ci(&dir.join("romfs"), other))
            })
            .map(|p| read(&p))
            .transpose()
    })?;
    let bytes = read(&game)?;
    let mut base = Sheets::read(&Table::read(&bytes).map_err(|e| e.to_string())?)?;
    parts.read_order(&mut base);
    let mut copies = vec![];
    let mut names = vec![];
    let winner = inputs
        .iter()
        .filter(|(n, _, _)| active(n))
        .find_map(|(n, _, p)| p.as_deref().map(|p| (n.as_str(), p)));
    for (i, (name, _, own)) in inputs.iter().enumerate() {
        if !active(name) {
            continue;
        }
        let patch = patches
            .and_then(|ps| ps.iter().find(|(j, _)| *j == i))
            .map(|(_, p)| p.as_path());
        if own.is_none() && patch.is_none() {
            continue;
        }
        let update = versions.mods[name].updating;
        let old = if update {
            dump.older_copy(path).map(|p| read(&p)).transpose()?
        } else {
            None
        };
        let t = copy_with_reader(
            own.as_deref(),
            patch,
            &bytes,
            old.as_deref(),
            winner,
            update,
            false,
            &parts,
            &read,
        )
        .map_err(|e| format!("Can't check {name}'s looks. {e}"))?;
        let mut m =
            Sheets::read(&t.table).map_err(|e| format!("Can't check {name}'s looks. {e}"))?;
        parts.read_order(&mut m);
        parts.prepare(&base, &mut m);
        copies.push(m);
        names.push(name.clone());
    }
    review.record(path, &parts, &base, &copies, &names);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::tests::{r3, sheet, table_of};

    #[test]
    fn single_file_command_uses_adjacent_game_parts() {
        let dir = std::env::temp_dir().join(format!("fateloom_order_cli_{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("Table.bin");
        let table = |xs: &[(&str, u16)]| {
            let mut sh = sheet(
                "rows",
                xs.iter()
                    .map(|&(name, _)| r3(Some(name), "", 0, &[]))
                    .collect(),
            );
            // The shared fixture assigns sequential lines during construction.
            let Body::Rows(rows) = &mut sh.body else {
                unreachable!()
            };
            for (row, &(_, line)) in rows.iter_mut().zip(xs) {
                row.line = line;
            }
            table_of(&Sheets {
                extra: [0; 16],
                sheets: vec![sh],
            })
        };
        let base = table(&[("a", 10), ("b", 20)]);
        let m = table(&[("a", 10), ("late", 30), ("b", 20)]);
        let result = || {
            let (out, c, _) =
                merge_one(&file, &base, &[("mod".into(), m.clone())], &|_, _, _| None).unwrap();
            assert!(c.is_empty());
            let out = Sheets::read(&out).unwrap();
            let Body::Rows(rs) = &out.sheets[0].body else {
                panic!()
            };
            rs[2].key.clone().unwrap()
        };
        assert_eq!(result(), "b");
        let part = dir.join("Table_P0.bin");
        fs::write(&part, table(&[("part", 15)]).write()).unwrap();
        assert_eq!(result(), "late");
        fs::remove_file(part).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
