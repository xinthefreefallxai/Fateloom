//! A second ownership record beside the mods folder. Publish before touching
//! originals. A marker can disappear when the launcher removes a generated mod.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub fn path(root: &Path, kind: &str) -> io::Result<PathBuf> {
    if kind.is_empty() || !kind.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(io::Error::other("Invalid record type"));
    }
    let root = root.canonicalize()?;
    let mut name = root
        .file_name()
        .ok_or_else(|| io::Error::other("Choose a mods folder below the drive root."))?
        .to_owned();
    name.push(format!(".fateloom-{kind}.txt"));
    Ok(root.with_file_name(name))
}

/// A path as the player knows it, without the prefix Windows puts before a
/// resolved one.
pub fn shown(path: &Path) -> String {
    let text = path.display().to_string();
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}");
    }
    match text.strip_prefix(r"\\?\") {
        Some(plain) if plain.as_bytes().get(1) == Some(&b':') => plain.to_owned(),
        _ => text,
    }
}

/// Do not follow junctions or other reparse points when changing a mod tree.
pub fn linked(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    m.is_symlink()
}

pub fn plain(path: &Path) -> io::Result<fs::Metadata> {
    let m = fs::symlink_metadata(path)?;
    if !linked(&m) && (m.is_file() || m.is_dir()) {
        Ok(m)
    } else {
        Err(io::Error::other(format!(
            "{} is a link or special file. Choose a plain file or folder.",
            path.display()
        )))
    }
}

/// Same volume, fresh destination. MoveFileW never replaces another file.
pub fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::Error::other(format!(
            "{} already exists.",
            to.display()
        )));
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        extern "system" {
            fn MoveFileW(from: *const u16, to: *const u16) -> i32;
        }
        // Unlike std::fs, MoveFileW does not automatically lift MAX_PATH.
        // Canonicalize only the existing parent for a verbatim absolute path
        // (also for UNC shares). The destination leaf must not exist yet.
        let wide = |p: &Path| -> io::Result<Vec<u16>> {
            let name = p
                .file_name()
                .ok_or_else(|| io::Error::other("Missing file name."))?;
            let parent = p
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            if name.encode_wide().any(|c| c == 0) {
                return Err(io::Error::other("Invalid file name."));
            }
            let path = parent.canonicalize()?.join(name);
            Ok(path.as_os_str().encode_wide().chain([0]).collect())
        };
        let from = wide(from)?;
        let to = wide(to)?;
        if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    fs::rename(from, to)
}
pub fn publish(to: &Path, contents: &str) -> io::Result<()> {
    let mut tmp = to.as_os_str().to_owned();
    tmp.push(format!(".writing-{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let mut file = fs::File::create_new(&tmp)?;
    let result = (|| {
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        drop(file);
        move_new(&tmp, to)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub(crate) enum Original {
    Off(String),
    Active,
    Away,
}

pub(crate) fn absent_notice(name: &str) -> String {
    format!("Could not find {name}.fateloom-off. Fateloom remembered this file. Put the mod back and run Undo or merge again to restore it.")
}

fn numbered_path(a: &str, b: &str) -> bool {
    fn unrank(s: &str) -> &str {
        let s = s.trim_start_matches(['-', '_']);
        if let Some((rank, rest)) = s.split_once(['-', '_']) {
            if !rank.is_empty() && rank.bytes().all(|b| b.is_ascii_digit()) {
                return rest;
            }
        }
        s
    }
    let (Some((a, tail)), Some((b, other))) = (a.split_once('/'), b.split_once('/')) else {
        return false;
    };
    tail.eq_ignore_ascii_case(other)
        && (unrank(a).eq_ignore_ascii_case(unrank(b))
            || unrank(a).eq_ignore_ascii_case(b)
            || a.eq_ignore_ascii_case(unrank(b)))
}

/// Reserve exact paths, then unique launcher renames. Equal files are
/// interchangeable only if the remaining records cover every copy.
pub(crate) fn originals(
    expected: &BTreeSet<(String, String)>,
    disabled: &BTreeMap<String, String>,
    enabled: impl Fn(&str, &str) -> bool,
) -> BTreeMap<(String, String), Result<Original, String>> {
    let mut results = BTreeMap::new();
    let mut reserved = BTreeSet::new();
    let mut missing = vec![];
    for entry in expected {
        let (name, hash) = entry;
        if disabled.get(name) == Some(hash) {
            reserved.insert(name);
            results.insert(entry.clone(), Ok(Original::Off(name.clone())));
        } else if enabled(name, hash) && !disabled.contains_key(name) {
            results.insert(entry.clone(), Ok(Original::Active));
        } else {
            missing.push(entry);
        }
    }

    let mut claims = BTreeMap::<_, usize>::new();
    let mut numbered = Vec::new();
    for entry in missing {
        let (name, hash) = entry;
        let options: Vec<_> = disabled
            .iter()
            .filter(|(n, h)| !reserved.contains(n) && *h == hash && numbered_path(name, n))
            .map(|(n, _)| n)
            .collect();
        for n in &options {
            *claims.entry(*n).or_default() += 1;
        }
        numbered.push((entry, options));
    }
    let key = |name: &str, hash: &str| {
        (
            name.rsplit('/').next().unwrap().to_ascii_lowercase(),
            hash.to_owned(),
        )
    };
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (entry, options) in numbered {
        if let [n] = options.as_slice() {
            if claims[n] == 1 {
                reserved.insert(*n);
                results.insert(entry.clone(), Ok(Original::Off((*n).clone())));
                continue;
            }
        }
        groups
            .entry(key(&entry.0, &entry.1))
            .or_default()
            .push(entry);
    }
    let mut unmatched = vec![];
    for (id, entries) in groups {
        let files: Vec<_> = disabled
            .iter()
            .filter(|(n, h)| !reserved.contains(n) && key(n, h) == id)
            .map(|(n, _)| n)
            .collect();
        if files.len() > entries.len() {
            let paths = files
                .iter()
                .map(|n| n.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            for entry in entries {
                results.insert(entry.clone(), Err(format!("{}.fateloom-off cannot be matched uniquely ({paths}). Move the extra copies somewhere safe and undo again.", entry.0)));
            }
            continue;
        }
        let mut entries = entries.into_iter();
        for file in files {
            reserved.insert(file);
            results.insert(
                entries.next().unwrap().clone(),
                Ok(Original::Off(file.clone())),
            );
        }
        unmatched.extend(entries);
    }
    // Check changed files only after reserving every matching version.
    for entry in unmatched {
        let name = &entry.0;
        let result = if disabled
            .keys()
            .any(|n| !reserved.contains(n) && numbered_path(name, n))
        {
            Err(format!("{name}.fateloom-off has changed. Put the original file back under this name in its own folder, then undo again."))
        } else {
            Ok(Original::Away)
        };
        results.insert(entry.clone(), result);
    }
    results
}
