//! Drive the same drawing, worker and refresh paths as the native window.
use super::*;

struct Window {
    ctx: egui::Context,
    app: App,
}

impl Window {
    fn new(e: &Example) -> Self {
        let ctx = egui::Context::default();
        let mut app = App::empty(&ctx);
        app.settings = e.s.clone();
        Self { ctx, app }
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut i = input();
        i.screen_rect.as_mut().unwrap().max.y = 3000.;
        i.events = events;
        self.ctx.run(i, |ctx| self.app.draw(ctx))
    }

    fn text(&mut self) -> String {
        self.frame(vec![]); // Let egui measure the changed status area.
        labels(&self.frame(vec![])).join("\n")
    }

    fn press(&mut self, target: &str) {
        for _ in 0..5 {
            self.frame(vec![]);
        }
        let frame = self.frame(vec![]);
        let pos = frame
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t)
                    if t.galley.text() == target
                        || t.galley.text().starts_with(&format!("{target}   "))
                        || t.galley.text() == format!("{target}  ·  Used now") =>
                {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing {target} in {:?}", labels(&frame)));
        self.frame(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.frame(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            }]);
        }
    }

    fn click(&mut self, target: &str) {
        self.press(target);
        let start = std::time::Instant::now();
        while self.app.worker.is_some() {
            assert!(start.elapsed().as_secs() < 60);
            std::thread::sleep(std::time::Duration::from_millis(2));
            self.app.poll();
        }
    }
}

#[test]
fn preview_names_each_order_problem_once_and_remembers_valid_folders() {
    for (host, name, side) in [
        (Choice::ObeliskChamber, "00-Cloud", "after"),
        (Choice::FefwRecomp, "zzz-Cloud", "before"),
    ] {
        let e = Example::new(host);
        let mut w = Window::new(&e);
        let path = e.s.mods_root().join(name).join("romfs/GameData");
        put(path.join("Shop.bin"), b"cut short");
        w.click("Read mods");
        assert!(w.app.scan.as_ref().unwrap().tables.is_err());
        assert_eq!(Settings::load(), e.s);
        e.shop(name, 5);
        put(e.dir.join("base/romfs/GameData/B.bin"), table([1; 4]));
        put(path.join("B.bin"), table([3; 4]));
        w.click("Read mods");
        w.click("Weave");
        assert!(w.app.status.is_none());
        w.click("Rename a mod folder first");
        let text = w.text();
        assert_eq!(text.matches("Rename the folder").count(), 1, "{text}");
        assert!(text.contains(&format!("sorts {side} {}", e.s.out_name())) && text.contains("01-Cloud"));
    }
}

#[test]
fn load_order_links_work_before_and_after_weaving_with_one_dump() {
    let e = Example::new(Choice::ObeliskChamber);
    let mut w = Window::new(&e);
    for (name, n) in [("Cloud", 4), ("Rain", 6)] {
        e.shop(name, n);
        e.patch(name, BASE, 0x5280_0000 + n * 32);
    }
    w.click("Read mods");
    assert!(w.text().contains("2 clashes decided by load order"), "{}", w.text());
    w.click("Code and hooks (1)");
    assert_eq!(w.app.page, Page::Code);
    w.click("Weave");
    w.click("Overview");
    let t = w.text();
    // Both have a patch for the version played, so the other version's files aren't needed.
    assert!(
        t.contains("Up to date") && !t.contains("Can't tell if") && t.contains("2 clashes decided by load order"),
        "{t}"
    );
    // Nothing tells which version this one is for.
    fs::remove_dir_all(e.s.mods_root().join("Rain/exefs")).unwrap();
    w.click("Read mods");
    w.click("Weave");
    w.click("Overview");
    let t = w.text();
    assert!(
        t.contains("Up to date") && t.contains("Can't tell if the tables in Rain are for 131072 or 1.2.0.") && t.contains("1 clash decided by load order"),
        "{t}"
    );
    w.click("Tables and files (1)");
    assert_eq!(w.app.page, Page::Tables);
}

#[test]
fn undo_keeps_reporting_a_missing_patch_and_offers_to_restore_it() {
    let e = Example::new(Choice::EmblemWeave);
    e.patch("Rain", BASE, 0x5280_0040);
    e.patch("Cloud", BASE, 0x5280_0020);
    let mut w = Window::new(&e);
    w.click("Read mods");
    w.click("Choose which mod should win");
    w.click("Rain");
    w.click("Weave");
    let root = e.s.mods_root();
    let file = root.join(format!("Cloud/exefs/{BASE}.ips"));
    assert!(!file.exists(), "{}", w.text());
    fs::rename(root.join("Cloud"), e.dir.join("away")).unwrap();
    w.click("Read mods");
    for _ in 0..2 {
        w.click("Remove code copies");
        w.click("Remove");
        let o = w.app.status.as_ref().unwrap();
        assert!(!o.complete && o.message.contains("Cloud"), "{o:?}");
    }
    fs::rename(e.dir.join("away"), root.join("Cloud")).unwrap();
    w.click("Read mods");
    w.click("Remove code copies");
    w.click("Remove");
    assert!(file.exists());
}

#[test]
fn dll_choices_follow_the_installed_mods_and_undo_waits_for_returns() {
    let e = Example::new(Choice::FefwRecomp);
    put(Settings::file().with_extension("fixture"), b"inert test host");
    let mut w = Window::new(&e);
    w.click("Read mods");
    w.click("Code and hooks");
    assert!(!w.text().contains("One DLL mod"));
    let root = e.s.mods_root();
    for name in ["Cloud", "Rain", "Mist"] {
        put(
            root.join(format!("{name}/exefs/{name}.dll")),
            work::dll::tests::fixture(name),
        );
    }
    let make = |w: &mut Window| {
        w.click("Make merged DLL mod");
        w.click("Make");
        assert!(w.app.status.as_ref().unwrap().complete, "{}", w.text());
    };
    let undo = |w: &mut Window| {
        w.click("Undo DLL merge");
        w.click("Undo");
    };
    w.click("Read mods");
    make(&mut w);
    let log = root.join(fateloom::dllmerge::FOLDER).join("run-1.log");
    let pair = "Cloud/exefs/Cloud.dll -> Rain/exefs/Rain.dll";
    put(log,format!("entryhook 7100001004 order: {pair}\nentryhook 7100001008 order: {pair}\nMist/exefs/Mist.dll: DllMain failed\nConflict in GameData/Shop.bin row 3 cell 4. Table mod set 2, Cloud/exefs/Cloud.dll set 4. Selected Table mod. choice {}\n","a".repeat(64)));
    w.click("Read mods");
    let text = w.text();
    for word in [
        "Game function 1",
        "Game function 2",
        "Shop.bin",
        "Mist’s DLL didn’t start",
        "Cloud → Rain",
    ] {
        assert!(text.contains(word), "{text}");
    }
    for raw in ["0x", "DllMain failed", "/exefs/", "cell 4"] {
        assert!(!text.contains(raw), "{text}");
    }
    // The authors' words stand beside the choice they are about.
    {
        let read = w.app.scan.as_mut().unwrap();
        let hooks = &mut read.patches.as_mut().unwrap().summary.hooks;
        let place = |m: &str| (m.to_owned(), "entryhook".to_owned(), 0x71_0000_1004);
        hooks.insert(place("Cloud"), "Hides the sun".into());
        hooks.insert(place("Rain"), "Doubles the rain".into());
        let patches = std::mem::replace(&mut read.patches, Err(String::new()));
        read.dll.name_hooks(&patches);
        read.patches = patches;
    }
    let text = w.text();
    for line in ["Cloud: “Hides the sun”", "Rain: “Doubles the rain”"] {
        assert_eq!(text.matches(line).count(), 1, "{text}");
    }
    w.click("Rain");
    undo(&mut w);
    make(&mut w);
    assert_eq!(w.app.picks.dlls.first.len(), 1);
    w.click("Clear DLL choices");
    w.click("Read mods");
    assert!(w.app.picks.dlls.first.is_empty() && w.text().contains("normal order"));
    undo(&mut w);
    make(&mut w);
    assert!(w.app.picks.dlls.first.is_empty());
    let away = e.dir.join("away");
    fs::rename(root.join("Rain"), &away).unwrap();
    w.click("Read mods");
    for _ in 0..2 {
        undo(&mut w);
        let o = w.app.status.as_ref().unwrap();
        assert!(!o.complete && o.message.contains("Rain"), "{o:?}");
    }
    fs::rename(&away, root.join("Rain")).unwrap();
    w.click("Read mods");
    let t = w.text();
    assert!(
        t.contains("restore the returned mod") && !t.contains("without a recovery record"),
        "{t}"
    );
    undo(&mut w);
    assert!(root.join("Rain/exefs/Rain.dll").exists());
    w.click("Rain");
    make(&mut w);
    undo(&mut w);
    assert_eq!(w.app.picks.dlls.first.len(), 1);
    fs::rename(root.join("Rain"), &away).unwrap();
    w.click("Read mods");
    assert!(w.app.picks.dlls.first.is_empty());
    make(&mut w);
}

#[test]
fn weave_refreshes_unseen_rivals_before_any_publication() {
    for host in [Choice::ObeliskChamber, Choice::EdenFamily, Choice::FefwRecomp] {
        let e = Example::new(host);
        e.shop("Cloud", 4);
        let mut w = Window::new(&e);
        w.click("Read mods");
        e.shop("Rain", 6);
        w.click("Weave");
        let out = e.s.mods_root().join(e.s.out_name());
        assert!(!out.exists() && w.text().contains("Your mods changed."), "{}", w.text());
        assert_eq!(w.app.scan.as_ref().unwrap().load_order(), (1, 0));
        e.patch("Cloud", BASE, 0x5280_0020);
        e.patch("Rain", BASE, 0x5280_0040);
        e.shop("Storm", 1);
        w.click("Read mods");
        w.click("Code and hooks");
        w.click("Cloud");
        assert!(!w.app.picks.code.clashes.is_empty(), "{}", w.text());
        e.patch("Storm", BASE, 0x5280_0060);
        w.click("Weave");
        assert!(!out.exists() && w.text().contains("Your mods changed."), "{}", w.text());
        assert!(w
            .app
            .scan
            .as_ref()
            .unwrap()
            .patches
            .as_ref()
            .unwrap()
            .plan
            .clashes
            .iter()
            .any(|c| c.mods.len() == 3));
        assert!(!w.app.picks.code.clashes.is_empty());
        w.click("Weave");
        assert!(out.is_dir(), "{}", w.text());
    }
}

#[test]
fn changed_content_with_the_same_mods_only_stops_for_a_new_question() {
    let e = Example::new(Choice::ObeliskChamber);
    e.shop("Cloud", 4);
    e.shop("Rain", 1);
    let mut w = Window::new(&e);
    w.click("Read mods");
    e.shop("Rain", 7);
    w.click("Weave");
    let file = e.s.mods_root().join("00-Merged/romfs/GameData/Shop.bin");
    assert!(
        !file.exists() && w.text().contains("Check the new questions"),
        "{}",
        w.text()
    );
    e.shop("Cloud", 9);
    w.click("Weave");
    assert!(file.exists(), "{}", w.text());
    assert_eq!(fs::read(file).unwrap(), table([9, 9, 1, 1]));
}

#[test]
fn a_changed_input_forces_a_fresh_read_on_the_next_answer() {
    let e = Example::new(Choice::ObeliskChamber);
    e.shop("Cloud", 4);
    e.shop("Rain", 6);
    let mut w = Window::new(&e);
    w.click("Read mods");
    w.click("Tables and files");
    e.patch("Mist", UPDATE, 0x5280_0040);
    w.click("Rain");
    assert!(w.app.scan.as_ref().unwrap().versions.skipped("Mist"));
    put(e.s.mods_root().join("Cloud/romfs/GameData/Shop.bin"), b"broken");
    w.click("Cloud");
    assert!(w.app.scan.as_ref().unwrap().tables.is_err());
}

#[test]
fn cached_answers_agree_with_a_full_read_and_keep_independent_work() {
    let e = Example::new(Choice::ObeliskChamber);
    e.shop("Cloud", 4);
    e.shop("Rain", 6);
    e.patch("Cloud", BASE, 0x5280_0020);
    e.patch("Rain", BASE, 0x5280_0040);
    for name in ["Shop_P0", "Travel"] {
        let rel = format!("romfs/GameData/{name}.bin");
        put(e.dir.join("base").join(&rel), table([1; 4]));
        for (owner, n) in [("Cloud", 5), ("Rain", 7)] {
            put(e.s.mods_root().join(owner).join(&rel), table([n, n, 1, 1]));
        }
    }
    let mut w = Window::new(&e);
    w.click("Read mods");
    w.click("Tables and files");
    let describe = |s: &ScanResult| {
        let t = s.tables.as_ref().unwrap();
        let q = t
            .questions
            .iter()
            .map(|q| format!("{:?} {:?} {:?}", q.question, q.extra, q.picks))
            .collect::<Vec<_>>();
        (
            q,
            t.notes.clone(),
            t.looks.clone(),
            s.patches.as_ref().unwrap().plan.clone(),
        )
    };
    let old = w.app.scan.as_mut().unwrap();
    assert_eq!(old.tables.as_ref().unwrap().questions.len(), 2);
    old.patches.as_mut().unwrap().notes.push("unchanged code".into());
    w.click("Rain");
    let read = w.app.scan.as_ref().unwrap();
    assert!(read
        .patches
        .as_ref()
        .unwrap()
        .notes
        .iter()
        .any(|n| n == "unchanged code"));
    assert_eq!(describe(read), describe(&e.read(&w.app.picks)));
    w.click("Cloud");
    let read = w.app.scan.as_ref().unwrap();
    assert_eq!(describe(read), describe(&e.read(&w.app.picks)));
    w.app
        .scan
        .as_mut()
        .unwrap()
        .tables
        .as_mut()
        .unwrap()
        .other
        .push("unchanged table".into());
    w.click("Code and hooks");
    w.click("Cloud");
    let read = w.app.scan.as_ref().unwrap();
    assert!(read
        .tables
        .as_ref()
        .unwrap()
        .other
        .iter()
        .any(|n| n == "unchanged table"));
    assert_eq!(describe(read), describe(&e.read(&w.app.picks)));
}

#[cfg(windows)]
#[test]
fn a_locked_patch_keeps_answers_and_only_shows_the_system_error_in_details() {
    use std::os::windows::fs::OpenOptionsExt;
    let e = Example::new(Choice::EmblemWeave);
    e.shop("Cloud", 4);
    e.shop("Rain", 6);
    e.patch("Cloud", BASE, 0x5280_0020);
    e.patch("Rain", BASE, 0x5280_0040);
    let mut w = Window::new(&e);
    w.click("Read mods");
    w.click("Tables and files");
    w.click("Cloud");
    w.click("Code and hooks");
    w.click("Rain");
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(e.s.mods_root().join(format!("Cloud/exefs/{BASE}.ips")))
        .unwrap();
    w.click("Weave");
    let text = w.text();
    assert!(
        e.s.mods_root().join("zz-Merged/romfs/GameData/Shop.bin").exists(),
        "{text}"
    );
    assert!(text.contains("Wrote 1 merged file."), "{text}");
    assert!(!w.app.status.as_ref().unwrap().complete);
    assert!(!w.app.picks.code.clashes.is_empty() && !w.app.picks.tables.is_empty());
    assert!(
        text.contains("file is in use") && !text.contains("os error") && !text.contains("previous merge"),
        "{text}"
    );
    drop(lock);
    w.click("Weave");
    assert!(w.app.status.as_ref().unwrap().complete, "{}", w.text());
}

#[test]
fn a_broken_patch_points_to_the_mod_instead_of_unavailable_choices() {
    let e = Example::new(Choice::EmblemWeave);
    put(e.s.mods_root().join(format!("Cloud/exefs/{BASE}.ips")), b"PATCH");
    let mut w = Window::new(&e);
    w.click("Read mods");
    let text = w.text();
    assert!(!text.contains("for choices") && text.contains("Cloud"), "{text}");
    w.click("Code and hooks");
    assert!(!w.text().contains("0x"));
}

#[test]
fn progress_and_cancel_are_only_offered_for_reads() {
    let e = Example::new(Choice::ObeliskChamber);
    e.shop("Cloud", 5);
    let mut w = Window::new(&e);
    let (tx, rx) = std::sync::mpsc::channel();
    let stage = std::cell::RefCell::new(Vec::new());
    let read = work::read(&e.s, &Picks::default(), &|_| {}, &|| false, &|s| {
        stage.borrow_mut().push(s)
    })
    .unwrap();
    let first = stage.into_inner().remove(0);
    assert_eq!(first, "Reading 1 mod…");
    tx.send(first).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let kept = e.s.clone();
    w.app.worker = Some(Worker {
        first: false,
        answer: false,
        input: e.s.clone(),
        label: "Reading…",
        progress: rx,
        cancel: Some(cancel),
        handle: std::thread::spawn(move || {
            let start = std::time::Instant::now();
            while !stop.load(Ordering::Relaxed) && start.elapsed().as_secs() < 5 {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Done {
                settings: kept,
                picks: Picks::default(),
                scan: Some(read),
                status: None,
            }
        }),
    });
    assert!(w.text().contains("Reading 1 mod…"));
    w.click("Cancel");
    assert!(w.app.scan.is_none() && w.text().contains("Read cancelled"));
    w.click("Read mods");
    w.press("Weave");
    assert!(w.app.worker.as_ref().unwrap().cancel.is_none());
    assert!(!w.text().contains("Cancel"));
    drop(w);
    assert!(e.s.mods_root().join("00-Merged/romfs/GameData/Shop.bin").exists());
}

#[test]
fn technical_warnings_only_appear_inside_details() {
    let e = Example::new(Choice::ObeliskChamber);
    e.shop("Cloud", 5);
    let mut w = Window::new(&e);
    w.click("Read mods");
    let r = w.app.scan.as_mut().unwrap();
    r.warnings.push("Cloud could not be read (os error 32)".into());
    r.tables = Err("Could not read this table (os error 32)".into());
    r.patches = Err("Patch at 0x7100002010 is unavailable".into());
    for page in ["Overview", "Tables and files", "Code and hooks"] {
        w.click(page);
        let text = w.text();
        assert!(
            text.contains("Details") && !text.contains("os error") && !text.contains("0x71"),
            "{text}"
        );
    }
}

#[test]
fn a_new_omission_also_requires_review_before_tables_are_written() {
    let e = Example::new(Choice::FefwRecomp);
    e.shop("Cloud", 4);
    e.shop("Rain", 1);
    let mut w = Window::new(&e);
    w.click("Read mods");
    crowded_code(&e);
    w.click("Weave");
    assert!(w.text().contains("Your mods changed."), "{}", w.text());
    assert!(!e.s.mods_root().join(e.s.out_name()).exists());
    w.click("Code and hooks");
    assert!(w.text().contains("Leave out patches from"), "{}", w.text());
}

impl Example {
    fn patch_at(&self, name: &str, at: u32, n: u32) {
        let mut b = b"PATCH".to_vec();
        b.extend(&at.to_be_bytes()[1..]);
        b.extend([0, 4]);
        b.extend(n.to_le_bytes());
        b.extend(b"EOF");
        put(self.s.mods_root().join(format!("{name}/exefs/{BASE}.ips")), b);
    }
}

fn code_plan(w: &Window) -> &work::Patches {
    w.app.scan.as_ref().unwrap().patches.as_ref().unwrap()
}

#[test]
fn several_clashes_that_each_need_a_winner_can_be_answered_one_by_one() {
    let e = Example::new(Choice::EmblemWeave);
    e.patch_at("Cloud", 0x1100, 0x5280_0020);
    e.patch_at("Rain", 0x1100, 0x5280_0040);
    e.patch_at("Mist", 0x1200, 0x5280_0060);
    e.patch_at("Storm", 0x1200, 0x5280_0080);
    let mut w = Window::new(&e);
    w.click("Read mods");
    w.click("Code and hooks");
    for name in ["Cloud", "Rain", "Mist", "Storm"] {
        assert!(w.text().contains(name), "{}", w.text());
    }
    w.click("Rain");
    assert!(code_plan(&w).state.is_err());
    let current: Vec<_> = code_plan(&w)
        .summary
        .questions
        .iter()
        .filter_map(|q| q.current.clone())
        .collect();
    assert_eq!(current, ["Rain"], "{}", w.text());
    w.click("Mist");
    assert!(code_plan(&w).state.is_ok(), "{}", w.text());
    w.click("Weave");
    assert!(w.app.status.as_ref().unwrap().complete, "{}", w.text());
}

#[test]
fn a_refused_unchecked_choice_brings_the_earlier_answers_back() {
    let e = Example::new(Choice::ObeliskChamber);
    e.patch("Cloud", BASE, 0x5280_0020);
    e.patch("Rain", BASE, 0x5280_0040);
    let mut w = Window::new(&e);
    w.click("Read mods");
    w.click("Code and hooks");
    w.click("Cloud");
    let before = w.app.picks.code.clone();
    assert!(!before.clashes.is_empty());
    // Stand in for a choice the short check never reached and that fails.
    let read = w.app.scan.as_mut().unwrap().patches.as_mut().unwrap();
    let option = read
        .summary
        .questions
        .iter_mut()
        .flat_map(|q| &mut q.options)
        .find(|o| o.name == "Rain")
        .unwrap();
    for (_, name) in option.apply.clashes.values_mut() {
        *name = "Ghost".into();
    }
    w.click("Rain");
    let text = w.text();
    assert_eq!(w.app.picks.code, before, "{text}");
    assert!(
        text.contains("Rain can’t win here") && text.contains("earlier choices are back"),
        "{text}"
    );
    assert!(code_plan(&w).state.is_ok());
    assert!(!code_plan(&w)
        .summary
        .questions
        .iter()
        .flat_map(|q| &q.options)
        .any(|o| o.name == "Rain"));
    // The next read checks it again and can offer it.
    w.click("Read mods");
    w.click("Rain");
    assert!(!w.text().contains("can’t win here") && w.app.picks.code != before);
    w.click("Weave");
    assert!(w.app.status.as_ref().unwrap().complete, "{}", w.text());
}

#[test]
fn answers_outlive_a_clash_and_go_with_a_removed_mod() {
    let e = Example::new(Choice::ObeliskChamber);
    e.shop("Cloud", 4);
    e.shop("Rain", 6);
    e.patch("Cloud", BASE, 0x5280_0020);
    e.patch("Rain", BASE, 0x5280_0040);
    let mut w = Window::new(&e);
    w.click("Read mods");
    w.click("Tables and files");
    w.click("Cloud");
    // The rival no longer changes these values. The answer still holds.
    e.shop("Rain", 1);
    w.click("Read mods");
    assert!(w.app.scan.as_ref().unwrap().tables.is_ok(), "{}", w.text());
    e.shop("Rain", 6);
    w.click("Read mods");
    w.click("Rain");
    w.click("Code and hooks");
    w.click("Cloud");
    fs::rename(e.s.mods_root().join("Rain"), e.dir.join("away")).unwrap();
    w.click("Read mods");
    w.click("Overview");
    let text = w.text();
    assert!(text.contains("Dropped your unsaved answers about Rain"), "{text}");
    assert!(
        w.app.picks.tables.is_empty() && !w.app.picks.code.clashes.is_empty(),
        "{text}"
    );
    w.click("Weave");
    assert!(w.app.status.as_ref().unwrap().complete, "{}", w.text());
    w.click("Read mods");
    assert!(!w.text().contains("Dropped your unsaved answers"));
}

#[test]
fn an_answer_waits_while_its_clash_is_gone() {
    for host in [Choice::ObeliskChamber, Choice::FefwRecomp, Choice::EmblemWeave, Choice::EdenFamily] {
        let e = Example::new(host);
        let pairs = [("Cloud", "Rain", 0x1100), ("Mist", "Storm", 0x1200), ("Dew", "Hail", 0x1300)];
        for (a, b, at) in pairs {
            e.patch_at(a, at, 0x5280_0020);
            e.patch_at(b, at, 0x5280_0040);
        }
        let mut w = Window::new(&e);
        w.click("Read mods");
        w.click("Code and hooks");
        for (a, _, _) in pairs {
            w.click(a);
        }
        let all = w.app.picks.code.clone();
        assert_eq!(all.clashes.len(), 3);
        // One rival moves away and another gets a new folder name.
        e.patch_at("Storm", 0x1400, 0x5280_0040);
        let (old, new) = (e.s.mods_root().join("Hail"), e.s.mods_root().join("Hail 2"));
        fs::rename(&old, &new).unwrap();
        w.click("Read mods");
        assert!(code_plan(&w).state.is_ok(), "{host:?} {}", w.text());
        assert_eq!(w.app.picks.code, all);
        assert!(!w.text().contains("Dropped your unsaved"));
        // It counts again when the rival comes back.
        e.patch_at("Storm", 0x1200, 0x5280_0040);
        w.click("Read mods");
        let plan = &code_plan(&w).plan;
        assert!(plan.clashes.iter().all(|c| c.winner == c.pick && c.pick.is_some()), "{host:?}");
        // Without its own mod an answer goes, also when nothing was read since.
        fs::remove_dir_all(e.s.mods_root().join("Mist")).unwrap();
        w.app.scan = None;
        w.click("Read mods");
        assert_eq!(w.app.picks.code.clashes.len(), 2);
        assert!(code_plan(&w).state.is_ok(), "{host:?} {}", w.text());
        w.click("Overview");
        assert!(w.text().contains("Dropped your unsaved answers about Mist, no longer"), "{}", w.text());
    }
}

#[test]
fn answers_survive_a_mods_folder_that_is_away_and_a_changed_winner() {
    let e = Example::new(Choice::ObeliskChamber);
    e.shop("Cloud", 4);
    e.shop("Rain", 6);
    let mut w = Window::new(&e);
    w.click("Read mods");
    w.click("Tables and files");
    w.click("Cloud");
    let answers = w.app.picks.tables.len();
    assert!(answers > 0);
    let away = e.dir.join("away");
    fs::rename(e.s.mods_root(), &away).unwrap();
    w.click("Read mods");
    assert!(w.app.scan.is_none());
    fs::rename(&away, e.s.mods_root()).unwrap();
    w.click("Read mods");
    assert_eq!(w.app.picks.tables.len(), answers);
    // The chosen mod itself no longer changes the value.
    e.shop("Cloud", 1);
    w.click("Read mods");
    assert!(w.app.scan.as_ref().unwrap().tables.is_ok(), "{}", w.text());
    assert_eq!(w.app.picks.tables.len(), answers);
}

#[test]
fn a_waiting_answer_never_hides_the_saved_one() {
    for host in [Choice::ObeliskChamber, Choice::FefwRecomp, Choice::EmblemWeave, Choice::EdenFamily] {
        let e = Example::new(host);
        e.shop("Cloud", 4);
        e.shop("Rain", 6);
        let merged = || fs::read(e.s.mods_root().join(e.s.out_name()).join("romfs/GameData/Shop.bin")).ok();
        let mut w = Window::new(&e);
        w.click("Read mods");
        w.click("Tables and files");
        w.click("Game value");
        w.click("Weave");
        let game = merged();
        w.click("Tables and files");
        w.click("Cloud");
        // Cloud leaves these values alone now, so the saved answer counts.
        e.shop("Cloud", 1);
        w.click("Read mods");
        let tables = w.app.scan.as_ref().unwrap().tables.as_ref().unwrap();
        assert!(tables.questions.iter().all(|q| q.question.current.as_deref() == Some("Game value")), "{host:?}");
        assert_eq!(w.app.picks.tables.len(), 2);
        w.click("Weave");
        assert_eq!(merged(), game, "{host:?}");
        // A third mod: the clash goes on without the chosen one.
        e.shop("Mist", 8);
        e.shop("Cloud", 4);
        w.click("Read mods");
        w.click("Tables and files");
        w.click("Cloud");
        e.shop("Cloud", 1);
        w.click("Read mods");
        assert!(w.app.scan.as_ref().unwrap().tables.is_ok(), "{host:?} {}", w.text());
        w.click("Rain");
        assert!(w.app.scan.as_ref().unwrap().tables.is_ok(), "{host:?} {}", w.text());
        w.click("Weave");
        assert_ne!(merged(), game, "{host:?}");
    }
}

#[test]
fn the_only_mod_left_can_be_chosen_over_a_saved_game_value() {
    let e = Example::new(Choice::ObeliskChamber);
    e.shop("Cloud", 4);
    e.shop("Rain", 6);
    let merged = || fs::read(e.s.mods_root().join(e.s.out_name()).join("romfs/GameData/Shop.bin")).ok();
    let mut w = Window::new(&e);
    w.click("Read mods");
    w.click("Tables and files");
    w.click("Game value");
    w.click("Weave");
    let game = merged();
    fs::remove_dir_all(e.s.mods_root().join("Rain")).unwrap();
    w.click("Read mods");
    w.click("Tables and files");
    w.click("Cloud");
    w.click("Read mods");
    assert_eq!(w.app.picks.tables.len(), 2);
    w.click("Weave");
    assert!(w.app.status.as_ref().unwrap().complete, "{}", w.text());
    assert_ne!(merged(), game);
}

#[test]
fn an_answer_counts_again_after_its_row_was_gone() {
    let e = Example::new(Choice::ObeliskChamber);
    let shop = |m: &str, rows: &[u32]| put(e.s.mods_root().join(m).join("romfs/GameData/Shop.bin"), table(rows.to_vec()));
    shop("Ash", &[1, 1, 1]);
    shop("Elm", &[1, 1, 1, 6]);
    shop("Oak", &[1, 1, 1, 8]);
    let tables = e.read(&Picks::default()).tables.unwrap();
    let found = tables.rows.iter().flatten().find(|r| r.pick.what == "whole row").unwrap();
    let pick = |what: &str, choice: &str| {
        let mut p = found.pick.clone();
        (p.what, p.choice) = (what.into(), choice.into());
        p
    };
    let mut picks = Picks::default();
    picks.choose(&[pick("whole row", "Elm"), pick("Price", "Oak")]);
    assert!(e.weave(&picks).unwrap().complete);
    let mut w = Window::new(&e);
    w.click("Read mods");
    for (what, c) in [("Price", "Elm"), ("whole row", "Ash"), ("whole row", "Elm")] {
        let p = pick(what, c);
        w.app.picks.choose(&[p.clone()]);
        w.app.start(Job::Answer(work::Answer::Tables(vec![p])));
        while w.app.worker.is_some() {
            std::thread::sleep(std::time::Duration::from_millis(2));
            w.app.poll();
        }
        assert!(w.app.scan.as_ref().unwrap().tables.is_ok(), "{c}: {}", w.text());
    }
    let t = w.app.scan.as_ref().unwrap().tables.as_ref().unwrap();
    assert!(t.questions.iter().any(|q| q.question.current.as_deref() == Some("Elm")));
}

#[test]
fn only_a_finished_read_drops_an_answer_and_recorded_edits_keep_theirs() {
    let e = Example::new(Choice::ObeliskChamber);
    e.shop("Cloud", 4);
    e.shop("Rain", 6);
    let mut w = Window::new(&e);
    w.click("Read mods");
    w.click("Tables and files");
    w.click("Cloud");
    let mut picks = w.app.picks.clone();
    let root = e.s.mods_root();
    fs::rename(root.join("Cloud"), e.dir.join("away")).unwrap();
    // This read stops before its end, so it says nothing and drops nothing.
    let stop = Arc::new(AtomicBool::new(true));
    let done = Job::Read.perform(e.s.clone(), picks.clone(), std::sync::mpsc::channel().0, None, stop);
    assert!(done.scan.is_none() && done.picks.tables.len() == picks.tables.len());
    w.click("Read mods");
    w.click("Overview");
    assert!(w.app.picks.tables.is_empty());
    assert!(w.text().contains("Dropped your unsaved answers about Cloud"), "{}", w.text());
    for (name, kept) in [("Rain (DLL)", true), ("Rain/Rain.dll (DLL)", true), ("Rainy (DLL)", false)] {
        picks.tables.iter_mut().for_each(|p| p.choice = name.into());
        let told = work::drop_gone(&e.s, &mut picks.clone());
        assert_eq!(told.is_none(), kept, "{name}");
    }
}

#[test]
fn a_finished_weave_forgets_its_answers_even_with_a_mod_left_out() {
    let e = Example::new(Choice::ObeliskChamber);
    e.shop("Cloud", 4);
    e.shop("Rain", 6);
    e.patch("Mist", UPDATE, 0x5280_0040);
    let mut w = Window::new(&e);
    w.click("Read mods");
    w.click("Tables and files");
    w.click("Rain");
    w.click("Weave");
    let done = w.app.status.as_ref().unwrap();
    assert!(done.saved && !done.complete, "{}", w.text());
    assert!(w.app.picks.tables.is_empty());
    let read = w.app.scan.as_ref().unwrap();
    assert!(!read.needs_weave(&w.app.picks), "{}", w.text());
}

#[test]
fn cancelling_the_first_read_keeps_the_saved_folders() {
    let e = Example::new(Choice::ObeliskChamber);
    e.shop("Cloud", 4);
    e.s.save();
    let ctx = egui::Context::default();
    let mut app = App::empty(&ctx);
    app.start(Job::Start);
    app.worker
        .as_ref()
        .unwrap()
        .cancel
        .as_ref()
        .unwrap()
        .store(true, Ordering::Relaxed);
    while app.worker.is_some() {
        app.poll();
    }
    assert_eq!(app.settings.mods, e.s.mods);
    assert!(app.scan.is_none());
}

#[test]
fn the_window_never_shows_commands_or_resolved_path_prefixes() {
    for text in [
        "The code merge switched off A.ips. Use folders --undo-code to restore it.",
        "Then run folders --undo-code before merging again.",
        "Older code copies. Check the switched-off files before using folders --undo-code.",
        r"Kept the previous 00-Merged at \\?\C:\mods.fateloom-1.txt\old-0. Check it before deleting it.",
        r"Check \\?\UNC\server\mods.",
    ] {
        let shown = words(text);
        assert!(!shown.contains("--undo") && !shown.contains(r"\\?\"), "{shown}");
        assert!(!technical_line(text), "{shown}");
    }
    assert!(words(r"Check \\?\UNC\server\mods.").contains(r"\\server\mods"));
}
