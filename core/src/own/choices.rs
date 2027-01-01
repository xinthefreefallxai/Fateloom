use super::*;
use crate::{merge, version};
use std::collections::BTreeSet;

// fefw-recomp strips any numeric rank followed by '-' or '_', while
// ObeliskChamber adds NN-. Also recognize ranks left by another launcher
// or applied by hand. Only one prefix may be removed on either side.
fn stem(s: &str) -> &str {
    if let Some((rank, name)) = s.split_once(['-', '_']) {
        if !rank.is_empty() && !name.is_empty() && rank.bytes().all(|b| b.is_ascii_digit()) {
            return name;
        }
    }
    s
}

pub(crate) struct Names(Vec<String>);
impl Names {
    pub(crate) fn new(root: &Path) -> Self {
        Self(
            crate::code::find_mods(root)
                .into_iter()
                .filter(|(_, d)| !d.join(folder::MARKER).exists() && !host::is_off(d))
                .map(|(n, _)| n)
                .collect(),
        )
    }
    pub(crate) fn current(&self, old: &str) -> Option<&str> {
        if let Some(n) = self.0.iter().find(|n| n.as_str() == old) {
            return Some(n);
        }
        let mut names = self.0.iter().filter(|n| {
            let new = n.as_str();
            stem(new) == stem(old) || stem(new) == old || new == stem(old)
        });
        let one = names.next()?;
        names.next().is_none().then_some(one)
    }
    pub(crate) fn remap(&self, name: &mut String) {
        let suffix = if name.ends_with(" (DLL)") {
            " (DLL)"
        } else {
            ""
        };
        if let Some(n) = self.current(name.strip_suffix(suffix).unwrap()) {
            *name = format!("{n}{suffix}");
        }
    }
}

pub fn picks(root: &Path, out: &Path) -> Vec<folder::SavedPick> {
    let mut picks = folder::read_picks_file(out);
    if !picks.is_empty() {
        let names = Names::new(root);
        for p in &mut picks {
            if version::is_update(p) || version::is_keep(p) {
                names.remap(&mut p.row);
            } else if !matches!(p.choice.as_str(), merge::GAME_VALUE | merge::KEEP_ALL) {
                names.remap(&mut p.choice);
            }
        }
    }
    picks
}

pub(crate) fn unused(
    saved: &[folder::SavedPick],
    rep: &folder::FolderReport,
    versions: &version::Report,
) -> Vec<String> {
    let mut notes = BTreeSet::new();
    if saved.is_empty() { return vec![]; }
    let conflicts = rep.conflicts();
    for p in saved {
        if version::is_update(p)||version::is_keep(p){
            if !versions.mods.get(&p.row).is_some_and(|m|m.updating||m.keeping){
                notes.insert(format!("The saved version choice for {} no longer applies. Check whether the mod is enabled and still needs it.",p.row));
            }
        } else if !conflicts.get(&p.key()).is_some_and(|c| c.options.contains(&p.choice)) {
            notes.insert(format!("The saved choice of {} for {} no longer applies. Check the mod and its switches.",p.choice,p.path));
        }
    }
    notes.into_iter().collect()
}

#[test]
fn numbered_picks_and_version_choices_require_a_unique_mod() {
    let dir = std::env::temp_dir().join(format!("choices-{}", std::process::id()));
    let out = dir.join("pack/renamed");
    fs::create_dir_all(&out).unwrap();
    fs::create_dir_all(dir.join("100-A/romfs")).unwrap();
    let mut p = version::update_pick("01-A");
    p.path = "GameData/T.bin".into();
    p.choice = "A".into();
    folder::write_picks(&out, &[p, version::update_pick("02-A")]).unwrap();
    fs::write(out.join(folder::MARKER), "tables").unwrap();
    let saved = picks(&dir, &out);
    assert_eq!(saved, folder::read_picks(&dir.join("00-Merged")));
    assert_eq!(saved[0].choice, "100-A");
    assert_eq!(saved[1].row, "100-A");
    fs::create_dir_all(dir.join("03-A/romfs")).unwrap();
    let saved = picks(&dir, &out);
    assert_eq!(saved[0].choice, "A");
    assert_eq!(saved[1].row, "02-A");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn numbered_author_names_follow_each_launcher() {
    let names = Names(vec![
        "03-Handed A".into(),
        "04-04_native A".into(),
        "78-PickA".into(),
        "1_PickB".into(),
    ]);
    assert_eq!(names.current("2-Handed A"), Some("03-Handed A"));
    assert_eq!(names.current("04_native A"), Some("04-04_native A"));
    assert_eq!(names.current("PickA"), Some("78-PickA"));
    assert_eq!(names.current("1000-PickB"), Some("1_PickB"));
    assert_eq!(
        Names(vec!["2-A".into(), "12_A".into()]).current("03-A"),
        None
    );
}
