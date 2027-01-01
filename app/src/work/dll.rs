//! Offline inspection only. The DLL host writes observations during play.
//! Report text can describe a choice, never a file to open or an instruction to run.
use super::*;
use fateloom::{
    dllmerge::{self, Choices, Plan},
    record,
};
use std::io::Read;

pub enum View {
    Hidden(String),
    Available {
        plan: Plan,
        questions: Vec<Question>,
        notes: Vec<String>,
        details: Vec<String>,
        installed: bool,
    },
}

impl View {
    pub fn choices(&self) -> usize {
        match self {
            Self::Available { questions, .. } => questions.iter().filter(|q| !matches!(q.key, Key::Frame)).count(),
            Self::Hidden(_) => 0,
        }
    }

    /// The same words the hook notes use, beside the choice they are about.
    pub(crate) fn name_hooks(&mut self, patches: &Result<Patches, String>) {
        let (Self::Available { questions, .. }, Ok(patches)) = (self, patches) else {
            return;
        };
        for q in questions {
            let Key::Order(kind, at) = &q.key else { continue };
            q.words = q
                .owners
                .iter()
                .filter_map(|owner| {
                    let name = owner.split_once("/exefs/").map_or(owner.as_str(), |(m, _)| m);
                    let words = patches.summary.hooks.get(&(name.to_owned(), kind.clone(), *at))?;
                    Some(format!("{}: “{words}”", label(owner, &q.owners)))
                })
                .collect();
        }
    }
}

#[derive(Debug)]
pub enum Key {
    Cell(String),
    Order(String, u64),
    Frame,
}

#[derive(Debug)]
pub struct Question {
    pub key: Key,
    pub subject: String,
    pub detail: String,
    pub owners: Vec<String>,
    pub current: String,
    /// What the mods' authors write about their hooks at this place.
    pub words: Vec<String>,
}

impl Question {
    pub fn choose(&self, choices: &mut Choices, name: &str) {
        if !self.owners.iter().any(|m| m == name) {
            return;
        }
        match &self.key {
            Key::Cell(token) => {
                choices.cells.insert(token.clone(), name.into());
            }
            Key::Order(kind, addr) => {
                let mut order = self.owners.clone();
                order.retain(|m| m != name);
                // Inline listeners all run, so a preferred writer runs last.
                // Entry and mid handlers can stop later listeners.
                if kind == "inline" {
                    order.push(name.into())
                } else {
                    order.insert(0, name.into())
                }
                choices.first.insert((kind.clone(), *addr), order);
            }
            Key::Frame => {}
        }
    }
}

#[cfg(test)]
fn shipped() -> Result<PathBuf, String> {
    let path = Settings::file().with_extension("fixture");
    path.is_file().then_some(path).ok_or_else(|| "No test host".into())
}

#[cfg(not(test))]
fn shipped() -> Result<PathBuf, String> {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        return Err("Merging DLL mods needs a Windows PC running a 64-bit recompilation.".into());
    }
    std::env::current_exe()
        .ok()
        .map(|p| p.with_file_name(dllmerge::HOST))
        .filter(|p| record::plain(p).is_ok_and(|m| m.is_file()))
        .ok_or_else(|| "This copy of Fateloom doesn’t include the program for merging DLL mods.".into())
}

fn inspect(s: &Settings, f: &Folders, v: &version::Report, choices: Choices) -> Result<Plan, String> {
    if f.helper {
        return Err("Remove the old hook helper before merging DLL mods.".into());
    }
    let root = s.mods_root();
    let plan =
        dllmerge::inspect_with(&root, s.kind(), choices, s.game_dir(), Some(&s.dump())).map_err(|e| e.to_string())?;
    for dll in &plan.dlls {
        if let Some((name, _)) = dll.rsplit_once("/exefs/") {
            if v.skipped(name) {
                return Err(format!(
                    "Switch off {name} before merging DLLs. It’s for a different game version."
                ));
            }
        }
    }
    Ok(plan)
}

pub fn view(s: &Settings, f: &Folders, v: &version::Report, valid: bool) -> View {
    // The emulator notice is already a question in Context::code_report.
    if s.host.is_emulator() {
        return View::Hidden(String::new());
    }
    if let Err(why) = shipped() {
        return View::Hidden(why);
    }
    available(s, f, v, valid)
}

fn available(s: &Settings, f: &Folders, v: &version::Report, valid: bool) -> View {
    if !valid {
        return View::Hidden("Check the game folders before merging DLLs.".into());
    }
    let root = s.mods_root();
    let (plan, dir) = if f.dlls {
        let Some(item) = f.items.iter().find(|i| i.folder.kind == own::Kind::Dlls) else {
            return View::Hidden(
                "The merged DLL folder is missing. Use Undo to restore the original DLL names.".into(),
            );
        };
        (
            fateloom::installed_dlls(&item.folder.dir).map_err(|e| e.to_string()),
            item.folder.dir.as_path(),
        )
    } else {
        (inspect(s, f, v, Choices::default()), root.as_path())
    };
    let plan = match plan {
        Ok(plan) => plan,
        Err(e) => return View::Hidden(e),
    };
    let mut notes = plan.notes.clone();
    // The installation checker only sees current records. A returned mod
    // still has an Undo record outside that installation.
    notes.retain(|note| {
        !f.deferred.iter().any(|d| {
            d.dll
                && d.returned
                    .as_ref()
                    .is_some_and(|file| note.starts_with(&format!("{file}.fateloom-off ")))
        })
    });
    // The load order only describes a sound merge.
    let (mut details, mut notes): (Vec<_>, Vec<_>) =
        notes.into_iter().partition(|n| n.starts_with("Load order for "));
    let questions = match latest(dir, f.dlls) {
        Ok(Some(text)) => {
            let mut raw = Vec::new();
            let qs = questions(&text, &plan.dlls, &mut raw);
            for line in raw {
                let owner = plan.dlls.iter().find(|d| line.starts_with(d.as_str()));
                let message = match owner {
                    Some(m)
                        if line.contains("declined")
                            || line.contains("DllMain failed")
                            || line.contains("could not load") =>
                    {
                        format!(
                            "{}’s DLL didn’t start. Check the mod and its required files.",
                            label(m, &plan.dlls)
                        )
                    }
                    Some(m) => format!(
                        "{} reported a problem. Check this mod before playing.",
                        label(m, &plan.dlls)
                    ),
                    None if line.starts_with("Conflict in ") => {
                        "Some table changes couldn’t be combined. Check the play report in Details.".into()
                    }
                    None => "Check the last DLL report in Details. Some changes couldn’t be checked.".into(),
                };
                if !notes.contains(&message) {
                    notes.push(message);
                }
                details.push(line);
            }
            qs
        }
        Ok(None) => vec![],
        Err(e) => {
            notes.push("Couldn’t read the last DLL report. Check Details.".into());
            details.push(e);
            vec![]
        }
    };
    View::Available {
        plan,
        questions,
        notes,
        details,
        installed: f.dlls,
    }
}

pub fn make(s: &Settings, picks: &Picks, f: &Folders, v: &version::Report) -> Result<Outcome, String> {
    let program = shipped()?;
    let host = fs::read(program).map_err(|e| e.to_string())?;
    install(s, picks, f, v, &host)
}

fn install(s: &Settings, picks: &Picks, f: &Folders, v: &version::Report, host: &[u8]) -> Result<Outcome, String> {
    let mut reviewed = picks
        .reviewed
        .clone()
        .ok_or("Read the DLLs and check which ones will be combined first.")?;
    reviewed.choices = picks.dlls.clone();
    let plan = inspect(s, f, v, picks.dlls.clone())?;
    if reviewed != plan {
        return Err("The DLLs changed. Read your mods and check the list again before merging.".into());
    }
    dllmerge::install(&s.mods_root(), &plan, host).map_err(|e| e.to_string())?;
    // (naming none that "run separately" only raises questions)
    let apart=match plan.native.len() { 0=>String::new(), 1=>" 1 more stays a mod of its own.".into(), n=>format!(" {n} more stay mods of their own.") };
    let mut message=format!("Combined {} DLLs into one.{apart} Keep the original mods installed: the combined one needs their files. Read the mods again after playing to check for choices.",plan.dlls.len());
    if !plan.native.is_empty() {
        for note in &plan.notes {
            message.push('\n');
            message.push_str(note);
        }
    }
    Ok(Outcome {
        saved: true,
        complete: plan.native.is_empty(),
        message,
    })
}

// dllhost/src/win.rs:550-558 and core/src/dllmerge.rs (archive):
// after Undo, reports move to the mods folder with a Fateloom- prefix.
fn latest(dir: &Path, installed: bool) -> Result<Option<String>, String> {
    let prefix = if installed { "run-" } else { "Fateloom-run-" };
    let newest = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let tail = name.to_str()?.strip_prefix(prefix)?;
            let (_, suffix) = tail.split_once(".log")?;
            if !suffix.is_empty() && !suffix.strip_prefix('.').is_some_and(|s| s.parse::<u32>().is_ok()) {
                return None;
            }
            let meta = record::plain(&e.path()).ok()?;
            if !meta.is_file() {
                return None;
            }
            Some((meta.modified().ok()?, e.path()))
        })
        .max();
    let Some((_, path)) = newest else { return Ok(None) };
    let mut text = String::new();
    let limit = 16 << 20;
    fs::File::open(&path)
        .and_then(|f| f.take(limit + 1).read_to_string(&mut text))
        .map_err(|e| format!("Couldn’t read the last DLL report. {e}"))?;
    if text.len() > limit as usize {
        return Err("The DLL report is over 16 MB. Open the report to check it.".into());
    }
    Ok(Some(text))
}

pub fn label(path: &str, all: &[String]) -> String {
    let Some((name, file)) = path.rsplit_once("/exefs/") else {
        return path.into();
    };
    if all
        .iter()
        .any(|d| d != path && d.rsplit_once("/exefs/").is_some_and(|(n, _)| n == name))
    {
        format!("{name} ({file})")
    } else {
        name.into()
    }
}

pub fn reconcile(view: &View, p: &mut Picks) -> bool {
    let View::Available { plan, installed, .. } = view else {
        return false;
    };
    if *installed && !p.dlls_cleared {
        for (key, order) in &plan.choices.first {
            p.dlls.first.entry(key.clone()).or_insert_with(|| order.clone());
        }
        for (key, owner) in &plan.choices.cells {
            p.dlls.cells.entry(key.clone()).or_insert_with(|| owner.clone());
        }
    }
    let before = p.dlls.first.len() + p.dlls.cells.len();
    p.dlls
        .first
        .retain(|_, order| order.iter().all(|d| plan.dlls.contains(d)));
    p.dlls
        .cells
        .retain(|_, name| matches!(name.as_str(), "Table mod" | "Earlier runtime edits") || plan.dlls.contains(name));
    before != p.dlls.first.len() + p.dlls.cells.len()
}

fn questions(text: &str, dlls: &[String], notes: &mut Vec<String>) -> Vec<Question> {
    let mut cells = BTreeMap::new();
    let mut orders = BTreeMap::new();
    // The host records a new snapshot with every added listener. Use
    // only the latest per place. Do not truncate a writer or a choice token.
    for line in text.lines() {
        if let Some((place, list)) = line.split_once(" order: ") {
            if let Some((kind, pc)) = place.split_once(' ') {
                if matches!(kind, "inline" | "entryhook" | "midhook") {
                    if let Ok(pc) = u64::from_str_radix(pc, 16) {
                        orders.insert((kind, pc), list);
                    }
                }
            }
        } else if line.starts_with("Conflict in ") {
            if let Some((body, token)) = line
                .rsplit_once(" choice ")
                .filter(|(_, k)| k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                cells.insert(token, body);
            } else {
                notes.push(line.to_owned())
            }
        } else if line.contains("failed")
            || line.contains("declined")
            || line.contains("could not")
            || line.contains("omitted")
        {
            notes.push(line.to_owned())
        }
    }
    let mut out = Vec::new();
    for ((kind, pc), list) in orders {
        let mut owners = Vec::new();
        for item in list.split(" -> ") {
            if !dlls.iter().any(|d| d == item) {
                owners.clear();
                break;
            }
            if !owners.iter().any(|m| m == item) {
                owners.push(item.to_owned())
            }
        }
        if owners.len() < 2 {
            notes.push(format!("Can’t match this earlier order to two merged mods. {list}"));
            continue;
        }
        // Same exceptions as dllmerge::Plan::keep_frame_order. O runtime/games/
        // ObeliskChamber/ObeliskChamber_game.cpp:96, F/E fefw_game.cpp:94.
        let frame = kind == "entryhook" && (pc == 0x5d170 || pc == code::MAIN_BASE + 0x5d170);
        let subject = if frame {
            "The game needs this order to update mods every frame."
        } else if kind == "inline" {
            "All these changes run. Which one should run last?"
        } else {
            "The first mod to take over can stop the others. Which should go first?"
        };
        out.push(Question {
            key: if frame { Key::Frame } else { Key::Order(kind.into(), pc) },
            subject: if frame {
                subject.into()
            } else {
                format!("Game function {} · {subject}", out.len() + 1)
            },
            detail: format!("{kind}  0x{pc:x} · {list}"),
            current: owners.iter().map(|d| label(d, &owners)).collect::<Vec<_>>().join(" → "),
            owners,
            words: vec![],
        });
    }
    for (token, body) in cells {
        let Some((values, selected)) = body.rsplit_once(". Selected ") else {
            notes.push(body.into());
            continue;
        };
        let current = selected.strip_suffix('.').unwrap_or(selected);
        let mut owners = Vec::new();
        for name in dlls
            .iter()
            .map(String::as_str)
            .chain(["Table mod", "Earlier runtime edits"])
        {
            if values.contains(&format!(". {name} set ")) || values.contains(&format!(", {name} set ")) {
                owners.push(name.to_owned())
            }
        }
        if owners.len() < 2 || !owners.iter().any(|m| m == current) {
            notes.push(body.into());
            continue;
        }
        let location = values
            .trim_start_matches("Conflict in ")
            .split(". ")
            .next()
            .unwrap_or_default();
        let file = location
            .split_once(".bin")
            .map(|(p, _)| format!("{}.bin", p.rsplit('/').next().unwrap_or(p)))
            .unwrap_or_else(|| "a table".into());
        out.push(Question {
            key: Key::Cell(token.into()),
            subject: format!("These mods set the same value in {file}. Which should count?"),
            detail: body.into(),
            current: label(current, &owners),
            owners,
            words: vec![],
        });
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn observed_writers_orders_and_fixed_frame() {
        let dlls = vec!["Sky/exefs/blue.dll".to_string(), "Rose/exefs/red.dll".into()];
        let token = "a".repeat(64);
        let log=format!("entryhook 710005d170 order: {} -> {}\ninline 7100001000 order: {} -> {}\nentryhook 7100001004 order: {} -> {}\nConflict in Shops. Table mod set 10, {} set 2. Selected {}. choice {token}\nConflict in old. X set 2. Selected X.\n",
            dlls[0],dlls[1],dlls[0],dlls[1],dlls[0],dlls[1],dlls[0],dlls[0]);
        let mut notes = Vec::new();
        let qs = questions(&log, &dlls, &mut notes);
        assert_eq!(qs.len(), 4);
        assert_eq!(notes.len(), 1);
        let mut picks = Choices::default();
        for q in qs {
            match &q.key {
                Key::Cell(_) => q.choose(&mut picks, "Table mod"),
                Key::Order(k, _) if k == "inline" => q.choose(&mut picks, &dlls[0]),
                _ => q.choose(&mut picks, &dlls[1]),
            }
        }
        assert_eq!(picks.first.len(), 2);
        assert_eq!(picks.first[&("entryhook".into(), 0x7100001004)][0], dlls[1]);
        assert_eq!(picks.first[&("inline".into(), 0x7100001000)][1], dlls[0]);
        assert_eq!(picks.cells[&token], "Table mod");
        let mut stale = Vec::new();
        assert!(questions(&log, &dlls[1..], &mut stale).is_empty());
    }

    // Inert PE fixture with an export directory. It has no executable body.
    pub(crate) fn fixture(tag: &str) -> Vec<u8> {
        let mut b = vec![0u8; 1024];
        b[..2].copy_from_slice(b"MZ");
        b[60] = 64;
        b[64..68].copy_from_slice(b"PE\0\0");
        for (offset, value) in [(68, 0x8664u16), (70, 1), (84, 240), (86, 0x2022), (88, 0x20b)] {
            b[offset..offset + 2].copy_from_slice(&value.to_le_bytes())
        }
        for (offset, value) in [
            (196, 16u32),
            (200, 0x1000),
            (204, 100),
            (336, 512),
            (340, 0x1000),
            (344, 512),
            (348, 512),
            (532, 1),
            (536, 1),
            (540, 0x1030),
            (544, 0x1034),
            (548, 0x1038),
            (560, 0x1100),
            (564, 0x1040),
        ] {
            b[offset..offset + 4].copy_from_slice(&value.to_le_bytes())
        }
        b[576..586].copy_from_slice(b"nxmod_init");
        b.extend(b"EmblemWeave.ini\0fefw_rt.dll\0");
        b.extend(tag.as_bytes());
        b
    }

    // Exercise the real install and archive paths. No library is loaded.
    pub(crate) fn draw_states(mut show: impl FnMut(&str, ScanResult)) {
        let e = crate::tests::Example::new(Choice::FefwRecomp);
        let root = e.s.mods_root();
        for name in ["Cloud", "Rain"] {
            let dir = root.join(name).join("exefs");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("{name}.dll")), fixture(name)).unwrap();
        }
        let read = || scan_with(&e.s, &Picks::default(), &|_| {}, available, &|| false, &|_| {}).unwrap();
        let first = read();
        let View::Available { plan, .. } = &first.dll else {
            panic!("missing DLL card")
        };
        assert_eq!(plan.dlls.len(), 2);
        let p = Picks {
            reviewed: Some(plan.clone()),
            ..Default::default()
        };
        show("before", first);
        let before = read();
        install(&e.s, &p, &before.folders, &before.versions, b"inert test program").unwrap();
        show("installed", read());
        fs::write(
            root.join(dllmerge::FOLDER).join("run-1.log"),
            "entryhook 7100001004 order: Cloud/exefs/Cloud.dll -> Rain/exefs/Rain.dll\n",
        )
        .unwrap();
        show("question", read());
        act(&e.s, &p, Action::UndoDll).unwrap();
        show("undo", read());
    }

    #[test]
    fn install_only_the_reviewed_dlls_then_restore_their_exact_names() {
        let e = crate::tests::Example::new(Choice::FefwRecomp);
        let root = e.s.mods_root();
        let file = root.join("Cloud/exefs/Cloud.dll");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, fixture("cloud")).unwrap();
        let read = scan(&e.s, &Picks::default(), &|_| {}).unwrap();
        let plan = inspect(&e.s, &read.folders, &read.versions, Choices::default()).unwrap();
        assert_eq!(plan.dlls.len(), 1, "{:?}", plan.notes);
        let picks = Picks {
            reviewed: Some(plan),
            ..Default::default()
        };
        let publish = || install(&e.s, &picks, &read.folders, &read.versions, b"inert");
        fs::write(&file, fixture("changed")).unwrap();
        assert!(publish().is_err() && file.exists());
        fs::write(&file, fixture("cloud")).unwrap();
        publish().unwrap();
        assert!(!file.exists());
        let off = file.with_extension("dll.fateloom-off");
        assert_eq!(fs::read(&off).unwrap(), fixture("cloud"));
        assert_eq!(
            fateloom::installed_dlls(&root.join(dllmerge::FOLDER))
                .unwrap()
                .dlls
                .len(),
            1
        );
        act(&e.s, &picks, Action::UndoDll).unwrap();
        assert_eq!(fs::read(file).unwrap(), fixture("cloud"));
        assert!(!off.exists());
    }

    #[test]
    fn helper_and_dll_merge_are_mutually_exclusive() {
        let e = crate::tests::Example::new(Choice::ObeliskChamber);
        let s = &e.s;
        let v = versions(s, &Picks::default(), &|| false).unwrap();
        let f = Folders {
            helper: true,
            ..Default::default()
        };
        assert!(inspect(s, &f, &v, Choices::default()).unwrap_err().contains("helper"));
    }
}
