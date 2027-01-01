//! No native windows, game process or real DLLs. Host rules are process-wide.
use super::*;
use fateloom::{
    codefix,
    sheet::{Body, Col, Row, Sheet, Sheets, Val},
};
use std::{
    fs,
    path::Path,
    sync::{Mutex, MutexGuard},
};

const BASE: &str = "DB93B0125F4850601D61C3EDDE012F8EB2ECFE77";
const UPDATE: &str = "BDE67CF40E0FE77113188F3AA9D01DD545C6B536";
static HOST: Mutex<()> = Mutex::new(());

pub(crate) struct Example {
    dir: PathBuf,
    pub(crate) s: Settings,
    _lock: MutexGuard<'static, ()>,
}

fn put(path: PathBuf, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn table(values: impl IntoIterator<Item = u32>) -> Vec<u8> {
    let rows = ["Amber", "Blue", "Coral", "Dawn"]
        .into_iter()
        .zip(values)
        .enumerate()
        .map(|(i, (key, n))| Row {
            key: Some(key.into()),
            labelled: true,
            f12: 1,
            f14: 0,
            line: 10 + i as u16,
            cells: vec![Val::Str(Some(key.into())), Val::Bytes(n.to_le_bytes().to_vec())],
            gaps: vec![0; 4],
        })
        .collect();
    let col = |name: &str, ty: &str, size, off| Col {
        name: Some(name.into()),
        type_name: Some(ty.into()),
        flags: 0,
        size,
        off,
    };
    Sheets {
        extra: [0; 16],
        sheets: vec![Sheet {
            date: 1,
            kind: 1,
            name: "Shops".into(),
            row_size: 0x30,
            cols: vec![col("Name", "string", 8, 0x20), col("Price", "u32", 4, 0x28)],
            d30: 0,
            d34: 0,
            d38: 0,
            body: Body::Rows(rows),
        }],
    }
    .write()
    .unwrap()
    .write()
}

// A miniature uncompressed main. The build IDs select version rules. All
// instructions, tables, mod names and values are synthetic.
fn main_file(id: &str) -> Vec<u8> {
    let mut b = vec![0; 0x100];
    b[..4].copy_from_slice(b"NSO0");
    for (at, n) in [
        (0x10, 0x100u32),
        (0x18, 0x3000),
        (0x60, 0x3000),
        (0x24, 0x3000),
        (0x34, 0x4000),
    ] {
        b[at..at + 4].copy_from_slice(&n.to_le_bytes());
    }
    for i in (0..40).step_by(2) {
        b[0x40 + i / 2] = u8::from_str_radix(&id[i..i + 2], 16).unwrap();
    }
    b.extend(0xd503_201fu32.to_le_bytes().repeat(0xc00));
    b
}

impl Example {
    pub(crate) fn new(host: Choice) -> Self {
        let lock = HOST.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "fateloom-app-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = dir.join(if host.is_emulator() { "04007EF01F8AE000" } else { "mods" });
        fs::create_dir_all(&root).unwrap();
        let romfs = dir.join("base/romfs");
        put(romfs.join("GameData/Shop.bin"), table([1; 4]));
        put(dir.join("base/exefs/main"), main_file(BASE));
        let s = Settings {
            host,
            mods: root.display().to_string(),
            romfs: romfs.display().to_string(),
            ..Default::default()
        };
        Self { dir, s, _lock: lock }
    }
    fn both_versions(&mut self) {
        let other = self.dir.join("new/romfs");
        put(other.join("GameData/Shop.bin"), table([1; 4]));
        put(self.dir.join("new/exefs/main"), main_file(UPDATE));
        self.s.romfs_older = other.display().to_string();
    }
    fn patch(&self, name: &str, id: &str, n: u32) {
        let mut b = b"PATCH\0\x11\0\0\x04".to_vec();
        b.extend(n.to_le_bytes());
        b.extend(b"EOF");
        put(self.s.mods_root().join(format!("{name}/exefs/{id}.ips")), b);
    }
    fn shop(&self, m: &str, n: u32) {
        put(
            self.s.mods_root().join(m).join("romfs/GameData/Shop.bin"),
            table([n, n, 1, 1]),
        );
    }
    fn read(&self, p: &Picks) -> ScanResult {
        work::scan(&self.s, p, &|_| {}).unwrap()
    }
    fn weave(&self, p: &Picks) -> Result<Outcome, String> {
        work::act(&self.s, p, Action::Weave)
    }
}

impl Drop for Example {
    fn drop(&mut self) {
        let _ = fs::remove_file(Settings::file());
        let _ = fs::remove_file(Settings::file().with_extension("fixture"));
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn emblem_reads_the_original_for_one_patch_then_offers_a_way_out_of_refusal() {
    let e = Example::new(Choice::EmblemWeave);
    let mut p = Picks::default();
    e.patch("Cloud", BASE, 0x5280_0020);
    assert!(e.read(&p).patches.unwrap().state.is_ok());
    e.patch("Rain", BASE, 0x5280_0040);
    let first = e.read(&p).patches.unwrap();
    assert!(first.state.is_err());
    assert!(e.weave(&p).is_err());
    let choices = first.summary.questions.iter().find(|q| q.options.len() == 2).unwrap();
    p.code.extend(&choices.options[0].apply);
    assert!(e.weave(&p).unwrap().complete);
    assert_eq!(e.read(&p).patches.unwrap().state, Ok(codefix::State::Current));
    work::act(&e.s, &p, Action::UndoCode).unwrap();
    for m in ["Rain", "Cloud"] {
        assert!(e.s.mods_root().join(format!("{m}/exefs/{BASE}.ips")).is_file());
    }
}

#[test]
fn offer_an_omission_only_on_request_and_restore_the_patch() {
    let e = Example::new(Choice::EmblemWeave);
    let mut p = Picks::default();
    let long = format!("{BASE}{}", "1".repeat(24));
    e.patch("Rain", BASE, 0x5280_0040);
    e.patch("Cloud", &long, 0x5280_0020);
    let file = e.s.mods_root().join(format!("Cloud/exefs/{long}.ips"));
    let before = e.read(&p).patches.unwrap();
    assert!(before.plan.omitted.is_empty() && file.exists());
    assert_eq!(before.alternatives, [vec!["Cloud".to_owned()]]);
    p.omit(&before.omissions, &before.alternatives, 0);
    let after = e.read(&p).patches.unwrap();
    assert!(after.partial() && after.plan.omitted.contains("Cloud"));
    assert!(!e.weave(&p).unwrap().complete);
    assert!(!file.exists());
    p.include("Cloud");
    assert!(e.read(&p).patches.unwrap().plan.omitted.is_empty());
    work::act(&e.s, &p, Action::UndoCode).unwrap();
    assert!(file.exists());
}

#[test]
fn grouped_answers_and_individual_exceptions_survive_a_numbered_folder() {
    let e = Example::new(Choice::ObeliskChamber);
    e.shop("Blue", 4);
    e.shop("Green", 6);
    let mut p = Picks::default();
    let t = e.read(&p).tables.unwrap();
    assert_eq!(t.questions.len(), 1);
    let q = &t.questions[0].question;
    assert_eq!(q.options[0].apply.len(), 2);
    p.choose(&q.options[0].apply);
    p.choose(&q.options[1].apply[..1]);
    let outcome = e.weave(&p).unwrap();
    assert!(outcome.complete);
    let root = e.s.mods_root();
    let numbered = root.join("03-Merged");
    fs::rename(root.join(e.s.out_name()), &numbered).unwrap();
    let again = e.read(&Picks::default());
    assert!(again.folders.tables);
    assert!(again
        .folders
        .items
        .iter()
        .any(|i| i.folder.dir == numbered && !i.issues.is_empty()));
    assert_eq!(
        again.tables.unwrap().questions[0].question.current.as_deref(),
        Some("mixed choices")
    );
    put(numbered.join("my notes.txt"), "keep");
    let why = work::act(&e.s, &p, Action::Remove).unwrap_err();
    assert!(why.contains("my notes.txt"), "{why}");
    assert_eq!(fs::read(numbered.join("my notes.txt")).unwrap(), b"keep");
    fs::rename(numbered.join("my notes.txt"), e.dir.join("my notes.txt")).unwrap();
    work::act(&e.s, &p, Action::Remove).unwrap();
    assert!(!numbered.exists());
    assert!(!fateloom::record::path(&root, "tables").unwrap().exists());
    fn kept(d: &Path) -> bool {
        fs::read_dir(d).unwrap().flatten().any(|e| {
            let path = e.path();
            if path.is_dir() {
                kept(&path)
            } else {
                path.ends_with("my notes.txt") && fs::read(path).unwrap() == b"keep"
            }
        })
    }
    assert!(kept(&e.dir));
}

#[test]
fn stale_empty_merge_is_refreshable_and_a_refused_table_stops_writing() {
    let e = Example::new(Choice::ObeliskChamber);
    let p = Picks::default();
    e.shop("Blue", 4);
    e.weave(&p).unwrap();
    let root = e.s.mods_root();
    let merged = root.join("00-Merged/romfs/GameData/Shop.bin");
    let old = fs::read(&merged).unwrap();
    put(root.join("Green/romfs/GameData/Shop.bin"), b"broken");
    let refused = e.read(&p);
    assert!(refused.tables.is_err() && !refused.after.is_empty());
    assert!(e.weave(&p).is_err());
    assert_eq!(fs::read(&merged).unwrap(), old);
    fs::remove_file(root.join("Green/romfs/GameData/Shop.bin")).unwrap();
    fs::remove_file(root.join("Blue/romfs/GameData/Shop.bin")).unwrap();
    assert!(!e.read(&p).folders.items[0].issues.is_empty());
    e.weave(&p).unwrap();
    assert!(!merged.exists());
}

#[test]
fn imported_edited_game_is_blocked_before_any_write() {
    let mut e = Example::new(Choice::ObeliskChamber);
    put(e.dir.join("base/romfs/Old/GameData/Shop.bin"), table([7; 4]));
    let ini = e.dir.join("ObeliskChamber.ini");
    put(ini.clone(), "[fs]\nromfs = \"base/romfs\" # untouched?\n");
    e.s.from_game_ini(&ini).unwrap();
    e.shop("Blue", 3);
    let p = Picks::default();
    assert!(e.read(&p).warnings.iter().any(|s| s.contains("edited")));
    assert!(e.weave(&p).unwrap_err().contains("edited"));
    assert!(!e.s.mods_root().join(e.s.out_name()).exists());
}

#[test]
fn a_missing_update_does_not_silently_use_the_base_game() {
    let mut e = Example::new(Choice::ObeliskChamber);
    e.s.romfs_patch = e.dir.join("missing").display().to_string();
    e.shop("Blue", 3);
    let p = Picks::default();
    assert!(e.read(&p).warnings.iter().any(|s| s.contains("update romfs")));
    assert!(e.weave(&p).unwrap_err().contains("update romfs"));
    assert!(!e.s.mods_root().join(e.s.out_name()).exists());
}

#[test]
fn check_versions_before_using_or_recording_any_choices() {
    let mut e = Example::new(Choice::ObeliskChamber);
    let mut p = Picks::default();
    let new = e.dir.join("new/romfs");
    put(new.join("GameData/Shop.bin"), table([2; 4]));
    put(e.dir.join("new/exefs/main"), main_file(UPDATE));
    e.s.romfs_older = e.s.romfs.clone();
    e.s.romfs = new.display().to_string();
    put(
        e.s.mods_root().join("Blue/romfs/GameData/Shop.bin"),
        table([1, 1, 1, 6]),
    );
    let m = &e.read(&p).versions.mods["Blue"];
    assert!(m.skipped && m.can_update && m.can_keep, "{m:?}");
    for choice in [version::Choice::Keep, version::Choice::Update] {
        p.versions.insert("Blue".into(), choice);
        assert!(!e.read(&p).versions.skipped("Blue"));
        e.weave(&p).unwrap();
        p.versions.insert("Blue".into(), version::Choice::Automatic);
        assert!(e.read(&p).versions.skipped("Blue"));
        assert!(!e.weave(&p).unwrap().complete);
    }
    e.s.host = Choice::FefwRecomp;
    assert!(e.weave(&p).unwrap_err().contains("1.2.0"));
    assert!(!e.s.mods_root().join("zz-Merged").exists());
}

#[test]
fn disconnected_settings_and_close_never_accept_or_detach_a_job() {
    let ctx = egui::Context::default();
    let mut app = App::empty(&ctx);
    let worker = || Worker {
        first: false,
        answer: false,
        input: Settings::default(),
        cancel: None,
        label: "Testing",
        progress: std::sync::mpsc::channel().1,
        handle: std::thread::spawn(|| Done {
            settings: Settings::default(),
            scan: None,
            picks: Picks::default(),
            status: Some(Outcome {
                saved: true,
                complete: true,
                message: "old".into(),
            }),
        }),
    };
    app.settings.mods = "changed".into();
    app.worker = Some(worker());
    while app.worker.is_some() {
        app.poll();
        std::thread::yield_now();
    }
    assert!(app.status.is_none() && app.settings.mods == "changed");
    let (tx, rx) = std::sync::mpsc::channel();
    app.worker = Some(Worker {
        first: false,
        answer: false,
        input: Settings::default(),
        cancel: None,
        label: "Testing",
        progress: std::sync::mpsc::channel().1,
        handle: std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(10));
            tx.send(()).unwrap();
            Done {
                settings: Settings::default(),
                scan: None,
                picks: Picks::default(),
                status: None,
            }
        }),
    });
    drop(app);
    rx.try_recv().unwrap();
}

#[test]
fn only_visible_cards_are_laid_out() {
    let ctx = egui::Context::default();
    let mut cells = 0;
    let _ = ctx.run(input(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                visible(ui, "items", 1000, 100., |ui, _| {
                    cells += 1;
                    ui.add_space(100.);
                })
            });
        });
    });
    assert!((1..30).contains(&cells));
}

fn input() -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1180., 760.))),
        ..Default::default()
    }
}

fn demo(ctx: &egui::Context) -> (Example, App) {
    let e = Example::new(Choice::EmblemWeave);
    e.shop("Cloud", 4);
    e.shop("Rain", 6);
    e.patch("Cloud", BASE, 0x5280_0020);
    e.patch("Rain", BASE, 0x5280_0040);
    e.patch("Mist", UPDATE, 0x5280_0020);
    let mut app = App::empty(ctx);
    app.settings = e.s.clone();
    app.scan = Some(e.read(&Picks::default()));
    (e, app)
}

#[test]
fn draw_all_pages_with_refused_code_and_usable_buttons() {
    let ctx = egui::Context::default();
    let (_e, mut app) = demo(&ctx);
    for (page, want) in [
        (Page::Overview, "1.2.0"),
        (Page::Mods, "Cloud"),
        (Page::Tables, "Price"),
        (Page::Code, "Rain"),
    ] {
        app.page = page;
        let frame = ctx.run(input(), |ctx| app.draw(ctx));
        let labels = frame
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(labels.iter().any(|l| l.contains(want)), "{labels:?}");
        if page == Page::Code {
            assert!(labels.contains(&"Cloud") && labels.contains(&"Rain"), "{labels:?}")
        }
    }
}

#[test]
fn a_disabled_or_duplicate_merge_cannot_be_overwritten() {
    let e = Example::new(Choice::ObeliskChamber);
    let p = Picks::default();
    e.shop("Sky", 4);
    e.weave(&p).unwrap();
    let dir = e.s.mods_root().join(e.s.out_name());
    let file = dir.join("romfs/GameData/Shop.bin");
    let before = fs::read(&file).unwrap();
    let other = e.s.mods_root().join("08-Copy");
    put(other.join(fateloom::folder::MARKER), b"extra");
    let preview = e.read(&p);
    assert_eq!(preview.folders.items.iter().filter(|i| i.folder.duplicate).count(), 2);
    assert!(e.weave(&p).is_err());
    assert!(work::act(&e.s, &p, Action::Remove).is_err());
    fs::remove_file(other.join(fateloom::folder::MARKER)).unwrap();
    put(dir.join("mod.ini"), "[mod]\nromfs = off\n");
    assert!(e.read(&p).folders.items[0].folder.off);
    assert!(e.weave(&p).is_err());
    assert_eq!(fs::read(file).unwrap(), before);
}

#[test]
fn emulator_notice_and_no_dll_installer() {
    let e = Example::new(Choice::EdenFamily);
    let read = e.read(&Picks::default());
    assert!(matches!(read.dll, work::dll::View::Hidden(_)));
    assert!(read
        .patches
        .unwrap()
        .summary
        .questions
        .iter()
        .any(|q| q.subject.contains("DLL mods only")));
    let mut other = e.s.clone();
    other.mods = e.dir.join("0000000000000000").display().to_string();
    fs::create_dir_all(other.mods_root()).unwrap();
    assert!(other.check().is_err());
}

#[test]
fn no_success_message_for_partial_or_skipped_code() {
    let e = Example::new(Choice::ObeliskChamber);
    let read = e.read(&Picks::default());
    let mut p = read.patches.unwrap();
    assert!(!p.partial());
    p.plan.unresolved.push("Sky still conflicts".into());
    assert!(p.partial());
    assert!(!p.write(&e.s.mods_root(), &read.versions.code).unwrap().complete);
    p.plan.unresolved.clear();
    p.plan.skipped.insert("Sky".into(), "Skipped by the game".into());
    assert!(p.partial());
    assert!(!p.write(&e.s.mods_root(), &read.versions.code).unwrap().complete);
}

#[test]
fn report_recovery_and_keep_the_location_of_unverified_files() {
    let e = Example::new(Choice::ObeliskChamber);
    let p = Picks::default();
    let root = e.s.mods_root();
    let empty = e.dir.join("mods.fateloom-work-1-1.txt");
    let unknown = e.dir.join("mods.fateloom-work-1-2.txt");
    put(empty.join("staging"), "Fateloom work-1-1\n");
    put(unknown.join("notes"), "my notes");
    let result = work::act(&e.s, &p, Action::Remove).unwrap();
    assert!(!empty.exists());
    assert!(result.message.contains("work-1-1"));
    assert!(result.message.contains("work-1-2"));
    let saved = fateloom::own::saved_files(&root);
    assert_eq!(saved.len(), 1);
    assert!(e.read(&p).warnings.contains(&saved[0]));
    assert_eq!(fs::read(unknown.join("notes")).unwrap(), b"my notes");
}

#[test]
fn remove_restores_code_before_tables_and_names_the_file_that_blocked_it() {
    let e = Example::new(Choice::EmblemWeave);
    let mut p = Picks::default();
    e.shop("Cloud", 4);
    e.patch("Cloud", BASE, 0x5280_0020);
    e.patch("Rain", BASE, 0x5280_0040);
    let first = e.read(&p).patches.unwrap();
    let choices = first.summary.questions.iter().find(|q| q.options.len() == 2).unwrap();
    p.code.extend(&choices.options[0].apply);
    e.weave(&p).unwrap();
    let root = e.s.mods_root();
    let numbered = root.join("07-Merged");
    fs::rename(root.join(e.s.out_name()), &numbered).unwrap();
    let installed = e.read(&p);
    let code = installed
        .folders
        .items
        .iter()
        .find(|i| i.folder.kind.code())
        .unwrap()
        .folder
        .dir
        .clone();
    let notes = code.join("player.txt");
    put(notes.clone(), "keep");
    let why = work::act(&e.s, &p, Action::Remove).unwrap_err();
    assert!(
        why.contains("player.txt") && why.contains("tables were left alone"),
        "{why}"
    );
    assert!(numbered.join("romfs/GameData/Shop.bin").is_file());
    fs::remove_file(notes).unwrap();
    put(numbered.join("list.txt"), "keep");
    let why = work::act(&e.s, &p, Action::Remove).unwrap_err();
    assert!(
        why.contains("Removed the code copies") && why.contains("list.txt"),
        "{why}"
    );
    assert!(!code.exists());
    for m in ["Cloud", "Rain"] {
        assert!(root.join(format!("{m}/exefs/{BASE}.ips")).is_file());
    }
    assert_eq!(fs::read(numbered.join("list.txt")).unwrap(), b"keep");
}

#[test]
fn a_numbered_merge_can_be_removed_even_when_nothing_needs_weaving() {
    let e = Example::new(Choice::ObeliskChamber);
    let p = Picks::default();
    e.shop("Mist", 5);
    e.weave(&p).unwrap();
    let root = e.s.mods_root();
    let numbered = root.join("07-Merged");
    fs::rename(root.join(e.s.out_name()), &numbered).unwrap();
    fs::remove_file(root.join("Mist/romfs/GameData/Shop.bin")).unwrap();
    let read = e.read(&p);
    assert!(read.folders.tables && !read.folders.items[0].issues.is_empty());
    let ctx = egui::Context::default();
    let mut app = App::empty(&ctx);
    app.settings = e.s.clone();
    app.scan = Some(read);
    let output = ctx.run(input(), |ctx| app.draw(ctx));
    let text = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        text.contains("07-Merged") && text.contains("Remove merged mod"),
        "{text}"
    );
    work::act(&e.s, &p, Action::Remove).unwrap();
    assert!(!numbered.exists());
}

#[test]
fn a_new_omission_replaces_the_saved_or_pending_option() {
    let mut p = Picks::default();
    let alternatives = vec![vec!["A".into(), "C".into()], vec!["B".into(), "C".into()]];
    p.omit(&["Saved".into()], &alternatives, 0);
    assert_eq!(p.code.omit["Saved"], false);
    assert!(p.code.omit["A"] && p.code.omit["C"]);
    p.omit(&alternatives[0], &alternatives, 1);
    assert!(!p.code.omit["A"] && p.code.omit["B"] && p.code.omit["C"]);
    assert_eq!(p.alternatives, alternatives);
    assert_eq!(p.code.prefer, ["B".into(), "C".into()].into());
}

#[test]
fn the_worker_reports_why_before_finishing_the_omission_search() {
    let e = Example::new(Choice::EmblemWeave);
    e.patch("Rain", BASE, 0x5280_0040);
    e.patch("Cloud", &format!("{BASE}{}", "1".repeat(24)), 0x5280_0020);
    let s = e.s.clone();
    let (tx, progress) = std::sync::mpsc::channel();
    let (resume, rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        work::scan(&s, &Picks::default(), &|why| {
            tx.send(why.to_owned()).unwrap();
            rx.recv().unwrap();
        })
        .unwrap()
    });
    let reason = progress.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    assert!(!handle.is_finished());
    resume.send(()).unwrap();
    let patches = handle.join().unwrap().patches.unwrap();
    assert_eq!(Some(reason), explain::refusal(&patches.plan));
    assert!(!patches.alternatives.is_empty());
}

#[test]
fn draw_the_refusal_before_both_omission_choices() {
    let ctx = egui::Context::default();
    let (_fixture, mut app) = demo(&ctx);
    app.page = Page::Code;
    let patches = app.scan.as_mut().unwrap().patches.as_mut().unwrap();
    patches.alternatives = vec![vec!["Cloud".into()], vec!["Rain".into()]];
    let frame = ctx.run(input(), |ctx| app.draw(ctx));
    let labels = frame
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let reason = labels.find("Can't combine").unwrap();
    for name in ["Cloud", "Rain"] {
        assert!(
            reason < labels.find(&format!("Leave out patches from {name}")).unwrap(),
            "{labels}"
        );
    }
}

#[test]
fn either_order_requires_both_answers_before_any_write() {
    for omit_first in [false, true] {
        let (e, app) = demo(&egui::Context::default());
        let mut p = Picks::default();
        for omit in [omit_first, !omit_first] {
            let patches = e.read(&p).patches.unwrap();
            assert!(patches.state.is_err());
            assert!(e.weave(&p).is_err());
            assert!(!e.s.mods_root().join(e.s.out_name()).exists());
            if omit {
                assert_eq!(patches.alternatives, [vec!["Mist".to_string()]]);
                p.omit(&patches.omissions, &patches.alternatives, 0);
                assert!(p.code.prefer.contains("Mist"));
            } else {
                let winner = patches
                    .summary
                    .questions
                    .iter()
                    .flat_map(|q| &q.options)
                    .find(|o| o.name == "Rain")
                    .unwrap();
                p.code.extend(&winner.apply);
            }
        }
        let result = e.read(&p).patches.unwrap();
        assert_eq!(result.state, Ok(codefix::State::Needed));
        assert_eq!(result.plan.omitted, ["Mist".into()].into());
        assert_eq!(result.plan.clashes[0].winner.as_deref(), Some("Rain"));
        assert!(!e.weave(&p).unwrap().complete);
        drop(app);
    }
}

#[test]
fn unnecessary_omissions_are_explained_once_and_do_not_block_a_merge() {
    let e = Example::new(Choice::EmblemWeave);
    e.patch("Rain", BASE, 0x5280_0040);
    let mut p = Picks::default();
    p.omit(&[], &[vec!["Rain".into()]], 0);
    let read = e.read(&p).patches.unwrap();
    assert!(read.state.is_ok() && read.plan.omitted.is_empty());
    assert_eq!(
        read.summary
            .questions
            .iter()
            .filter(|q| q.subject.contains("isn't needed"))
            .count(),
        1
    );
    assert!(!read.notes.iter().any(|s| s.contains("Rain")));
    e.patch("Mist", UPDATE, 0x5280_0020);
    let blocked = e.read(&p).patches.unwrap();
    assert!(blocked.state.is_err());
    assert_eq!(
        blocked
            .summary
            .questions
            .iter()
            .filter(|q| q.subject.contains("isn't enough"))
            .count(),
        1
    );
}

#[test]
fn missing_patch_is_reported_once_on_write_or_undo_and_can_return() {
    for action in [Action::UndoCode, Action::Remove, Action::Weave] {
        let e = Example::new(Choice::EmblemWeave);
        e.patch("Rain", BASE, 0x5280_0040);
        e.patch("Cloud", BASE, 0x5280_0020);
        let mut p = Picks::default();
        let first = e.read(&p).patches.unwrap();
        let winner = first.summary.questions.iter().flat_map(|q| &q.options).next().unwrap();
        p.code.extend(&winner.apply);
        e.weave(&p).unwrap();
        let root = e.s.mods_root();
        let gone = ["Cloud", "Rain"]
            .into_iter()
            .find(|m| root.join(format!("{m}/exefs/{BASE}.ips.fateloom-off")).exists())
            .unwrap();
        fs::rename(root.join(gone), e.dir.join("away")).unwrap();
        let p = Picks::default();
        let outcome = work::act(&e.s, &p, action).unwrap();
        assert!(!outcome.complete, "{action:?}: {outcome:?}");
        assert_eq!(
            outcome.message.matches("remembered this file").count(),
            1,
            "{outcome:?}"
        );
        assert!(outcome.message.contains(gone));
        assert!(e.read(&p).folders.code);
        fs::rename(e.dir.join("away"), root.join(gone)).unwrap();
        let again = work::act(&e.s, &p, Action::UndoCode).unwrap();
        assert!(!again.message.contains("remembered this file"));
        assert!(root.join(format!("{gone}/exefs/{BASE}.ips")).is_file());
    }
}

fn crowded_code(e: &Example) {
    let mut main = main_file(BASE);
    for at in [0x18, 0x60] {
        main[at..at + 4].copy_from_slice(&0x2c00u32.to_le_bytes());
    }
    main.truncate(0x2d00);
    put(e.dir.join("base/exefs/main"), main);
    for (name, value) in [("Cloud", 0xd61f0000u32), ("Rain", 0xd61f0020)] {
        let mut b = b"PATCH\0\x2d\x04\0\x04".to_vec();
        b.extend(value.to_le_bytes());
        b.extend(b"EOF");
        put(e.s.mods_root().join(format!("{name}/exefs/{BASE}.ips")), b);
    }
}

#[test]
fn checked_alternatives_switch_a_saved_omission_without_stacking() {
    let e = Example::new(Choice::FefwRecomp);
    crowded_code(&e);
    let mut p = Picks::default();
    let read = e.read(&p).patches.unwrap();
    assert!(read.omission_hint.contains("fewest"), "{:?}", read.summary.questions);
    assert_eq!(read.alternatives.len(), 2);
    p.omit(&[], &read.alternatives, 0);
    assert!(!e.weave(&p).unwrap().complete);
    p.code.clear();
    let saved = e.read(&p).patches.unwrap();
    assert_eq!(saved.omissions, read.alternatives[0]);
    assert_eq!(saved.alternatives, read.alternatives);
    assert!(!saved.omission_hint.contains("fewest"));
    p.omit(&saved.omissions, &saved.alternatives, 1);
    let changed = e.read(&p).patches.unwrap();
    assert_eq!(changed.omissions, read.alternatives[1]);
    assert_eq!(changed.plan.omitted, changed.omissions.iter().cloned().collect());
}

fn labels(frame: &egui::FullOutput) -> Vec<&str> {
    frame
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect()
}

#[test]
fn weave_link_opens_the_only_missing_choice_and_shows_the_current_table_button() {
    let e = Example::new(Choice::EmblemWeave);
    let ctx = egui::Context::default();
    let mut app = App::empty(&ctx);
    assert_eq!(app.weave_hint().unwrap().0, Page::Overview);
    e.patch("Cloud", BASE, 0x5280_0020);
    e.patch("Rain", BASE, 0x5280_0040);
    e.shop("Cloud", 4);
    e.shop("Rain", 6);
    app.settings = e.s.clone();
    app.scan = Some(e.read(&app.picks));
    let prompt = "Choose which mod should win";
    assert_eq!(app.weave_hint(), Some((Page::Code, prompt)));
    let frame = ctx.run(input(), |ctx| app.draw(ctx));
    let pos = frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == prompt => Some(t.visual_bounding_rect().center()),
            _ => None,
        })
        .unwrap();
    for pressed in [true, false] {
        let mut i = input();
        i.events = vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            },
        ];
        let _ = ctx.run(i, |ctx| app.draw(ctx));
    }
    assert_eq!(app.page, Page::Code);
    let frame = ctx.run(input(), |ctx| app.draw(ctx));
    let text = labels(&frame).join(" ");
    for bad in ["current plan", "game version", "switch off", "Switch off"] {
        assert!(!text.contains(bad), "{text}");
    }
    assert_eq!(text.matches(prompt).count(), 1);
    let scan = app.scan.as_ref().unwrap();
    let patches = scan.patches.as_ref().unwrap();
    let opt = patches
        .summary
        .questions
        .iter()
        .flat_map(|q| &q.options)
        .next()
        .unwrap();
    app.picks.code.extend(&opt.apply);
    app.page = Page::Tables;
    app.scan = Some(e.read(&app.picks));
    assert_eq!(app.weave_hint(), None);
    let frame = ctx.run(input(), |ctx| app.draw(ctx));
    let text = labels(&frame).join(" ");
    assert!(
        text.contains("Rain  ·  Used now") && text.contains("Used now by load order"),
        "{text}"
    );
}

#[test]
fn weave_is_available_for_new_changes_and_stale_merges_only() {
    let mut e = Example::new(Choice::ObeliskChamber);
    e.both_versions();
    let ctx = egui::Context::default();
    let mut app = App::empty(&ctx);
    app.settings = e.s.clone();
    app.scan = Some(e.read(&app.picks));
    assert!(app.weave_hint().is_some());
    e.shop("Cloud", 4);
    app.scan = Some(e.read(&app.picks));
    assert!(app.weave_hint().is_none());
    e.weave(&app.picks).unwrap();
    app.scan = Some(e.read(&app.picks));
    assert!(app.weave_hint().is_some());
    let frame = ctx.run(input(), |ctx| app.draw(ctx));
    assert!(
        labels(&frame)
            .iter()
            .any(|s| s.contains("Up to date") && s.contains("Merged files made just now")),
        "{:?}",
        labels(&frame)
    );
    e.shop("Cloud", 7);
    app.scan = Some(e.read(&app.picks));
    assert!(app.weave_hint().is_none());
    put(e.s.mods_root().join("Cloud/romfs/GameData/Shop.bin"), b"broken");
    app.scan = Some(e.read(&app.picks));
    assert_eq!(app.weave_hint().unwrap().0, Page::Tables);
    e.shop("Cloud", 9);
    app.scan = Some(e.read(&app.picks));
    assert!(app.weave_hint().is_none());
}

#[test]
fn draw_dll_install_question_and_archived_question_after_undo() {
    let ctx = egui::Context::default();
    let mut app = App::empty(&ctx);
    app.page = Page::Code;
    app.settings.host = Choice::FefwRecomp;
    work::dll::tests::draw_states(|stage, scan| {
        if stage == "installed" {
            assert!(scan.current(&app.picks).is_some_and(|s| s.contains("DLL mod made just now")));
        }
        app.scan = Some(scan);
        let frame = ctx.run(input(), |ctx| app.draw(ctx));
        let text = labels(&frame).join(" ");
        if matches!(stage, "question" | "undo") {
            assert!(
                text.contains("Review the DLL choices") && !text.contains("No conflicting changes"),
                "{text}"
            );
        }
        assert!(text.contains("One DLL mod"), "{stage}: {text}");
        assert_eq!(
            text.contains("Make merged DLL mod"),
            matches!(stage, "before" | "undo"),
            "{stage}: {text}"
        );
        assert_eq!(
            text.contains("Undo DLL merge"),
            matches!(stage, "installed" | "question"),
            "{stage}: {text}"
        );
        assert_eq!(
            text.contains("Which should go first?"),
            matches!(stage, "question" | "undo"),
            "{stage}: {text}"
        );
    });
}

#[test]
fn long_and_japanese_names_fit_the_minimum_window_at_both_scales() {
    theme::load_japanese();
    let mut e = Example::new(Choice::ObeliskChamber);
    e.both_versions();
    let long = "Sunshine".repeat(18);
    let japanese = "星の降る夜に光る青い雲と雨の物語";
    e.shop(&long, 4);
    e.shop(japanese, 6);
    for scale in [1., 2.] {
        let ctx = egui::Context::default();
        let mut app = App::empty(&ctx);
        app.settings = e.s.clone();
        app.scan = Some(e.read(&app.picks));
        for page in [Page::Mods, Page::Tables] {
            app.page = page;
            let mut raw = input();
            raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(900., 560.)));
            raw.viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let frame = ctx.run(raw, |ctx| app.draw(ctx));
            assert_eq!(frame.pixels_per_point, scale);
            let text = labels(&frame).join(" ");
            assert!(text.contains(&long) && text.contains(japanese), "{text}");
            for shape in &frame.shapes {
                if let egui::Shape::Text(t) = &shape.shape {
                    assert!(t.visual_bounding_rect().right() <= 900., "{}", t.galley.text());
                }
            }
        }
    }
}

mod clicks;

#[test]
fn model_names_and_saved_choices_remain_visible() {
    let e = Example::new(Choice::ObeliskChamber);
    let root = e.s.mods_root();
    let mut p = Picks::default();
    for name in ["Cloud", "Rain"] {
        put(root.join(name).join("romfs/Character/CD_1.bfres"), name);
    }
    let t = e.read(&p).tables.unwrap();
    let q = &t.questions[0].question;
    assert!(q.subject.contains("CD_1"));
    p.choose(&q.options[0].apply);
    assert!(e.weave(&p).unwrap().message.contains("Saved your choices. No merged files needed."));
    assert!(e.weave(&p).unwrap().message.contains("Saved your choices. No merged files needed."));
    p.choose(&q.options[1].apply);
    assert!(e.weave(&p).unwrap().message.contains("Wrote 1 merged file."));
    p.choose(&q.options[0].apply);
    assert!(e.weave(&p).unwrap().message.contains("Cleared obsolete merged files."));
}

#[test]
fn eden_gets_a_single_models_game_spelling() {
    let e = Example::new(Choice::EdenFamily);
    put(Path::new(&e.s.romfs).join("Character/CD_1.bfres"), b"game");
    put(e.s.mods_root().join("Cloud/romfs/character/cd_1.bfres"), b"change");
    e.weave(&Picks::default()).unwrap();
    let folder = e.s.mods_root().join(e.s.out_name()).join("romfs/Character");
    assert_eq!(fs::read_dir(&folder).unwrap().next().unwrap().unwrap().file_name(), "CD_1.bfres");
    assert_eq!(fs::read(folder.join("CD_1.bfres")).unwrap(), b"change");
}

// A one-message UTF-8 file, with no optional sections.
fn message(words: &str) -> Vec<u8> {
    let mut bytes = vec![0; 32];
    bytes[..10].copy_from_slice(b"MsgStdBn\xff\xfe");
    bytes[13] = 3;
    bytes[14] = 2;
    let mut labels = vec![];
    for n in [1u32, 1, 12] { labels.extend(n.to_le_bytes()); }
    labels.extend(b"\x01A\0\0\0\0");
    let mut text = vec![];
    for n in [1u32, 8] { text.extend(n.to_le_bytes()); }
    text.extend(words.as_bytes());
    text.push(0);
    for (tag, section) in [(b"LBL1", labels), (b"TXT2", text)] {
        bytes.extend(tag);
        bytes.extend((section.len() as u32).to_le_bytes());
        bytes.extend([0; 8]);
        bytes.extend(section);
        bytes.resize(bytes.len().next_multiple_of(16), 0xab);
    }
    let size = bytes.len() as u32;
    bytes[18..22].copy_from_slice(&size.to_le_bytes());
    bytes
}

#[test]
fn texts_keep_underscores_in_titles_and_answers() {
    let e = Example::new(Choice::EdenFamily);
    let path = "Msg/USen/Shop_1.msbt";
    put(Path::new(&e.s.romfs).join(path), message("base"));
    for name in ["Cloud", "Rain"] {
        put(e.s.mods_root().join(name).join("romfs/msg/usen/shop_1.msbt"), message(&format!("from_{name}")));
    }
    let mut p = Picks::default();
    let t = e.read(&p).tables.unwrap();
    let q = &t.questions[0].question;
    assert!(q.subject.contains("Shop_1"));
    assert!(q.options[0].effect.contains("from_Cloud"));
    p.choose(&q.options[0].apply);
    e.weave(&p).unwrap();
    let root = e.s.mods_root().join(e.s.out_name()).join("romfs/Msg/USen");
    assert_eq!(fs::read_dir(&root).unwrap().next().unwrap().unwrap().file_name(), "Shop_1.msbt");
    assert_eq!(fs::read(root.join("Shop_1.msbt")).unwrap(), message("from_Cloud"));
}

#[test]
fn a_version_choice_for_one_text_can_be_saved_without_writing_a_file() {
    let mut e = Example::new(Choice::ObeliskChamber);
    e.both_versions();
    let path = "Msg/USen/Shop.msbt";
    put(Path::new(&e.s.romfs).join(path), message("base"));
    put(Path::new(&e.s.romfs_older).join(path), message("other"));
    put(e.s.mods_root().join("Rain/romfs").join(path), message("other"));
    let mut p = Picks::default();
    let initial = e.read(&p);
    assert!(initial.versions.mods["Rain"].can_keep);
    assert!(initial.tables.unwrap().notes.iter().any(|n| n.contains("adds no changes")));
    p.versions.insert("Rain".into(), version::Choice::Keep);
    let read = e.read(&p);
    assert_eq!(read.tables.as_ref().unwrap().count, 0);
    assert!(read.needs_weave(&p));
    assert!(e.weave(&p).unwrap().message.contains("Saved your choices."));
    assert!(e.read(&Picks::default()).versions.mods["Rain"].keeping);
}
