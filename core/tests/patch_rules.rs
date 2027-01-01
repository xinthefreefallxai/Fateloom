//! Host selection is process wide.
use fateloom::{
    code::scan,
    codefix::{plan, write, Original, Picks},
    host::{set, Host, Kind},
    movehook::Code,
};
use std::fs;

#[test]
fn never_promote_ignored_or_invalid_patches() {
    let root = std::env::temp_dir().join(format!("fateloom_rules_{}", std::process::id()));
    let dir = root.join("A/exefs");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(root.join("B/exefs")).unwrap();
    let id = "AB".repeat(20);
    let game = Original::new(Code::new(format!("{id:0<64}"), vec![0xd503201f; 256]));
    let ips = b"PATCH\x00\x01\x04\x00\x01\x01EOF";
    let site = root.join("B/exefs/b.sites");
    let host = |kind| {
        set(Host {
            kind,
            ..Default::default()
        })
    };
    for kind in [Kind::ObeliskChamber, Kind::FefwRecomp] {
        host(kind);
        let text = dir.join("a.pchtxt");
        fs::write(&site, format!("@nsobid {id}\ninline 0x7100000004\n")).unwrap();
        for bad in [
            "00000108 XX",
            "@flag offset_shift Z",
            "@nsobid-CDCDCDCDCDCDCDCD",
        ] {
            if kind == Kind::ObeliskChamber {
                fs::write(root.join("A/mod.ini"), "patch_rules=recomp").unwrap();
            }
            fs::write(
                &text,
                format!("@nsobid-{id}\n@enabled\n00000104 01\n{bad}\n"),
            )
            .unwrap();
            assert!(scan(&root).patches.is_empty(), "{bad}");
        }
        fs::remove_file(text).unwrap();
        let short = dir.join(format!("{}.ips", &id[..16]));
        fs::write(&short, ips).unwrap();
        assert!(plan(
            &scan(&root),
            &root,
            &[],
            Some(&id),
            Some(&game),
            &Picks::default()
        )
        .fixes
        .is_empty());
        fs::remove_file(short).unwrap();
        fs::write(
            &site,
            format!("@nsobid {}\ninline 0x7100000004\n", &id[..16]),
        )
        .unwrap();
        let file = dir.join(format!("{id}.ips"));
        fs::write(&file, ips).unwrap();
        assert!(plan(
            &scan(&root),
            &root,
            &[],
            Some(&id),
            Some(&game),
            &Picks::default()
        )
        .fixes
        .is_empty());
        fs::remove_file(file).unwrap();
    }
    host(Kind::ObeliskChamber);
    let file = dir.join(format!("{id}.IPS"));
    fs::write(&file, ips).unwrap();
    fs::write(root.join("A/mod.ini"), "exefs = \"off\"").unwrap();
    assert!(scan(&root).patches.is_empty());
    fs::remove_file(root.join("A/mod.ini")).unwrap();
    assert_eq!(scan(&root).patches.len(), 1);
    host(Kind::YuzuFamily);
    assert!(scan(&root).patches.is_empty());
    fs::remove_file(file).unwrap();
    let eden = dir.join("eden.pchtxt");
    fs::write(&eden,format!("@nsobid-{id}\n@little-endian\n@author me\n@ENABLE\n00000108 01020304\n@description\n0000010C FF\n@Else\n@big\n00000110 AA\n@StopHere\n00000114 FF")).unwrap();
    let s = scan(&root);
    assert_eq!(s.patches[0].ranges, [(0x108, 4), (0x110, 1)]);
    let p = plan(&s, &root, &[], Some(&id), Some(&game), &Picks::default());
    assert!(p.refusal.is_none(), "{:?}", p.refusal);
    fs::write(
        &eden,
        format!("@nsobid-{id}\n@enabled\n00000108 01\n@name me"),
    )
    .unwrap();
    let p = plan(
        &scan(&root),
        &root,
        &[],
        Some(&id),
        Some(&game),
        &Picks::default(),
    );
    assert!(p
        .refusal
        .as_deref()
        .unwrap()
        .contains("A/exefs/eden.pchtxt"));
    fs::remove_file(eden).unwrap();
    let trailing = b"PATCHEOF\x00\x01\x01EOF";
    assert!(fateloom::code::parse_ips(trailing).unwrap().is_empty());
    host(Kind::FefwRecomp);
    assert_eq!(fateloom::code::parse_ips(trailing).unwrap().len(), 1);
    let far = dir.join(format!("{id}.ips"));
    fs::write(&far, b"PATCH\x00\x01\x04\x00\x04\xff\xff\xff\x15EOF").unwrap();
    let p = plan(
        &scan(&root),
        &root,
        &[],
        Some(&id),
        Some(&game),
        &Picks::default(),
    );
    assert!(
        p.refusal
            .as_deref()
            .is_some_and(|e| e.contains("A:") && e.contains("jumps")),
        "{p:?}"
    );
    fs::remove_file(far).unwrap();
    host(Kind::EmblemWeave);
    let nested = root.join("A/exefs_patches/Set");
    fs::create_dir_all(&nested).unwrap();
    let f = nested.join(format!("{id}.ips"));
    fs::write(
        &f,
        b"PATCH\x00\x01\x04\x00\x01\x01\x00\x01\x04\x00\x01\x01EOF",
    )
    .unwrap();
    assert!(scan(&root).patches.is_empty());
    fs::write(&f, ips).unwrap();
    assert_eq!(scan(&root).patches.len(), 1);
    fs::write(nested.join(format!("{id}{}.ips", "12".repeat(12))), ips).unwrap();
    let s = scan(&root);
    assert_eq!(s.patches.len(), 1);
    let p = plan(&s, &root, &[], Some(&id), Some(&game), &Picks::default());
    let why = write(&s, &root, &p).unwrap_err();
    assert!(
        why.contains("32 or 40") && !why.contains("damaged"),
        "{why}"
    );
    assert!(f.exists());
    let long = nested.join(format!("{id}{}.ips", "12".repeat(12)));
    let mut picks = Picks::default();
    picks.omit.insert("A".into(), true);
    let choice =
        fateloom::codefix::smallest_omission(&s, &root, &[], Some(&id), &game, &Picks::default())
            .unwrap();
    assert_eq!(choice.into_iter().collect::<Vec<_>>(), ["A"]);
    let p = plan(&s, &root, &[], Some(&id), Some(&game), &picks);
    write(&s, &root, &p).unwrap();
    assert!(!long.exists() && !f.exists());
    assert_eq!(fateloom::codefix::saved_picks(&root).omit, picks.omit);
    fateloom::codefix::remove_all(&root).unwrap();
    assert!(long.exists() && f.exists());
    fs::remove_file(long).unwrap();
    fs::write(&site, format!("@nsobid {id}\ninline 0x7100000004\n")).unwrap();
    let outside = b"PATCH\x00\x01\x04\x00\x01\x01\x00\x11\x00\x00\x01\x11EOF";
    fs::write(&f, outside).unwrap();
    let s = scan(&root);
    let p = plan(&s, &root, &[], Some(&id), Some(&game), &Picks::default());
    assert_eq!(p.fixes.len(), 1);
    assert!(p.refusal.as_deref().unwrap().contains("wrong place"));
    assert!(write(&s, &root, &p).is_err());
    assert_eq!(fs::read(&f).unwrap(), outside);
    assert!(!root.join("00-Fateloom code").exists());
    // EmblemWeave ignores other builds only while this mod has a
    // working sibling. Switching off just the main patch breaks the build.
    fs::write(&f, ips).unwrap();
    let other = "CD".repeat(20);
    for extra in [nested.join(format!("{other}.ips")), dir.join("sdk.pchtxt")] {
        if extra.extension().unwrap() == "ips" {
            fs::write(&extra, ips).unwrap();
        } else {
            fs::write(&extra, format!("@nsobid-{other}\n@enabled\n00000104 02\n")).unwrap();
        }
        let s = scan(&root);
        assert_eq!(s.patches.len(), 2, "{:?}", s.problems);
        let p = plan(&s, &root, &[], Some(&id), Some(&game), &Picks::default());
        write(&s, &root, &p).unwrap();
        assert!(!extra.exists() && !f.exists());
        let marker = fs::read_to_string(root.join("00-Fateloom code/fateloom_code.txt")).unwrap();
        assert_eq!(marker.lines().filter(|l| l.starts_with("off\t")).count(), 2);
        fateloom::codefix::remove_all(&root).unwrap();
        assert!(extra.exists() && f.exists());
        fs::remove_file(extra).unwrap();
    }
    fs::remove_dir_all(&root).unwrap();

    // The CLI and app go through version inspection before planning.
    // The two known build IDs are metadata, all patch bytes are made up.
    let base = "DB93B0125F4850601D61C3EDDE012F8EB2ECFE77";
    let update = "BDE67CF40E0FE77113188F3AA9D01DD545C6B536";
    let mut code = Code::new(format!("{base:0<64}"), vec![0xd503201f; 256]);
    code.parts = vec![(0, 1024), (1024, 64)];
    let original = Original::new(code);
    let inspect = || {
        fateloom::version::inspect_with_code(
            &root,
            None,
            Some(base),
            "zz-Merged",
            &Default::default(),
            &[],
        )
        .unwrap()
    };
    fs::create_dir_all(&dir).unwrap();
    let extra = dir.join(format!("{update}.ips"));
    fs::write(&extra, ips).unwrap();
    let report = inspect();
    assert!(report.skipped("A"));
    let s = report.code;
    // No active mod names the selected build. Use the same original
    // lookup as the CLI, including its fallback without a selected ID.
    let main = root.join("main");
    let mut bytes = vec![0u8; 0x100 + 1024];
    bytes[..4].copy_from_slice(b"NSO0");
    bytes[0x10..0x14].copy_from_slice(&0x100u32.to_le_bytes());
    for o in [0x18, 0x60] {
        bytes[o..o + 4].copy_from_slice(&1024u32.to_le_bytes());
    }
    for i in 0..20 {
        bytes[0x40 + i] = u8::from_str_radix(&base[2 * i..2 * i + 2], 16).unwrap();
    }
    fs::write(&main, bytes).unwrap();
    let find = |id| Original::find(std::slice::from_ref(&main), id, &s, &root);
    assert!(find(None).is_none());
    assert!(find(Some(update)).is_none());
    let selected = find(Some(base)).unwrap();
    let answers = fateloom::codefix::omission_choices(
        &s,
        &root,
        &[],
        Some(base),
        &selected,
        &Picks::default(),
    );
    assert_eq!(answers.choices, vec![["A".to_string()].into()]);
    assert!(plan(&s, &root, &[], Some(base), Some(&selected), &picks)
        .omitted
        .contains("A"));
    fs::remove_file(main).unwrap();
    let p = plan(
        &s,
        &root,
        &[],
        Some(base),
        Some(&original),
        &Picks::default(),
    );
    assert!(p.refusal.as_deref().unwrap().contains("A"));
    assert!(write(&s, &root, &p).is_err());
    let p = plan(&s, &root, &[], Some(base), Some(&original), &picks);
    assert!(p.omitted.contains("A"));
    write(&s, &root, &p).unwrap();
    assert!(!extra.exists());
    let saved = fateloom::codefix::saved_picks(&root);
    let s = inspect().code;
    let p = plan(&s, &root, &[], Some(base), Some(&original), &saved);
    assert_eq!(
        fateloom::codefix::state(&s, &root, &p).unwrap(),
        fateloom::codefix::State::Current
    );
    fateloom::codefix::remove_all(&root).unwrap();
    assert_eq!(fs::read(&extra).unwrap(), ips);
    for padded in [false, true] {
        let current = dir.join(if padded {
            format!("{base:0<64}.ips")
        } else {
            format!("{base}.ips")
        });
        fs::write(&current, ips).unwrap();
        if !padded {
            fs::create_dir_all(root.join("B/exefs")).unwrap();
            fs::write(&site, format!("@nsobid {base}\ninline 0x7100000004\n")).unwrap();
        }
        let s = inspect().code;
        let p = plan(
            &s,
            &root,
            &[],
            Some(base),
            Some(&original),
            &Picks::default(),
        );
        write(&s, &root, &p).unwrap();
        assert!(!current.exists() && !extra.exists());
        if padded {
            assert!(root
                .join(format!("00-Fateloom code/exefs/{base}.ips"))
                .is_file());
        } else {
            fs::remove_file(&site).unwrap();
        }
        fateloom::codefix::remove_all(&root).unwrap();
        assert_eq!(fs::read(&current).unwrap(), ips);
        fs::remove_file(current).unwrap();
    }
    fs::remove_dir_all(&root).unwrap();

    // On EmblemWeave the loser has to lose the entire value in the
    // first folder. There is no last folder to restore missing bytes.
    for (m, b) in [("A", &[1, 2, 3][..]), ("B", &[9, 8, 7, 6][..])] {
        let dir = root.join(m).join("exefs");
        fs::create_dir_all(&dir).unwrap();
        let mut patch = b"PATCH".to_vec();
        patch.extend([0, 5, 0, 0, b.len() as u8]);
        patch.extend(b);
        patch.extend(b"EOF");
        let file = if m == "A" {
            format!("{base:0<64}.ips")
        } else {
            format!("{base}.ips")
        };
        fs::write(dir.join(file), patch).unwrap();
    }
    let s = inspect().code;
    let mut data_pick = Picks::default();
    let addr = 0x7100000400;
    data_pick.clashes.insert(addr, (addr + 4, "A".into()));
    let p = plan(&s, &root, &[], Some(base), Some(&original), &data_pick);
    let result = p.checked_image().unwrap_or_else(|| panic!("{p:?}"));
    assert_eq!(result.get(&(addr + 2)), Some(&3));
    assert_eq!(result.get(&(addr + 3)).copied().unwrap_or(0), 0);
    write(&s, &root, &p).unwrap();
    fs::remove_dir_all(&root).unwrap();

    host(Kind::ObeliskChamber);
    for (name, off, v) in [("A", 4, 1), ("B", 4, 2), ("C", 8, 3)] {
        let d = root.join(name).join("exefs");
        fs::create_dir_all(&d).unwrap();
        let mut b = ips.to_vec();
        b[7] = off;
        b[10] = v;
        fs::write(d.join(format!("{id}.ips")), b).unwrap();
    }
    let ours = [(0x7100000008, "midhook".into(), "built in".into())];
    let s = scan(&root);
    let mut picks = Picks::default();
    picks
        .clashes
        .insert(0x7100000004, (0x7100000008, "A".into()));
    let p = plan(&s, &root, &ours, Some(&id), Some(&game), &picks);
    assert!(p.refusal.is_none(), "{:?}", p.refusal);
    assert!(p.skipped.contains_key("C"));
    write(&s, &root, &p).unwrap();
    assert!(root.join("zz-Fateloom code/fateloom_code.txt").exists());
    fs::remove_dir_all(root.join("A")).unwrap();
    let mut refused = fateloom::codefix::Plan::default();
    refused.refusal = Some("B and C need the same space.".into());
    let why = write(&scan(&root), &root, &refused).unwrap_err();
    assert!(
        why.contains("still active") && why.contains("missing mods (A)"),
        "{why}"
    );
    fs::remove_dir_all(&root).unwrap();

    // Two mods share the gap after read-only data. Only A has a proven
    // reference. Its entire block must move and B must stay at the old site.
    host(Kind::YuzuFamily);
    let mut code = Code::new(format!("{id:0<64}"), vec![0xd503201f; 256]);
    code.parts = vec![(0, 1024), (4096, 256), (8192, 16)];
    code.image_end = 8208;
    let gap_game = Original::new(code);
    for (m, v) in [("A", 1), ("B", 2)] {
        let d = root.join(m).join("exefs");
        fs::create_dir_all(&d).unwrap();
        let mut patch = b"PATCH".to_vec();
        if m == "A" {
            patch.extend([0, 1, 0, 0, 8]);
            patch.extend(0xb0000001u32.to_le_bytes()); // adrp x1, next page
            patch.extend(0x91040021u32.to_le_bytes()); // add x1, x1, #0x100
        }
        patch.extend([0, 0x12, 0, 0, 16]);
        patch.extend([v; 16]);
        patch.extend(b"EOF");
        fs::write(d.join(format!("{id}.ips")), patch).unwrap();
    }
    let p = plan(
        &scan(&root),
        &root,
        &[],
        Some(&id),
        Some(&gap_game),
        &Picks::default(),
    );
    let image = p
        .checked_image()
        .unwrap_or_else(|| panic!("{:?}", p.refusal));
    for i in 0..16 {
        assert_eq!(image[&(0x7100001100 + i)], 2);
        assert_eq!(image[&(0x7100001110 + i)], 1);
    }
    fs::remove_dir_all(&root).unwrap();

    // Two indirect jumps need the same address. Picking one of C/D
    // elsewhere can still be honoured, even on a host that won't build.
    for kind in [
        Kind::ObeliskChamber,
        Kind::FefwRecomp,
        Kind::YuzuFamily,
        Kind::EmblemWeave,
    ] {
        host(kind);
        for (name, off, v) in [
            ("A", 0x504u32, 0xd61f0000u32),
            ("B", 0x504, 0xd61f0020),
            ("C", 0x110, 0x91000400),
            ("D", 0x110, 0x91000800),
        ] {
            let d = root.join(name).join("exefs");
            fs::create_dir_all(&d).unwrap();
            let mut b = b"PATCH".to_vec();
            b.extend(&off.to_be_bytes()[1..]);
            b.extend(4u16.to_be_bytes());
            b.extend(v.to_le_bytes());
            b.extend(b"EOF");
            fs::write(d.join(format!("{id}.ips")), b).unwrap();
        }
        let mut picks = Picks::default();
        picks
            .clashes
            .insert(0x7100000010, (0x7100000014, "C".into()));
        let s = scan(&root);
        let p = plan(&s, &root, &[], Some(&id), Some(&game), &picks);
        if kind == Kind::EmblemWeave {
            assert!(p.refusal.is_some() && p.unresolved_mods.is_empty());
            assert!(write(&s, &root, &p).is_err());
            // Even a single tail patch could overwrite packed data if
            // correcting C/D allowed the build to continue.
            let b = root.join(format!("B/exefs/{id}.ips"));
            let backup = fs::read(&b).unwrap();
            fs::remove_file(&b).unwrap();
            let s = scan(&root);
            let p = plan(&s, &root, &[], Some(&id), Some(&game), &picks);
            assert!(p.refusal.is_some() && p.unresolved_mods.is_empty());
            assert!(write(&s, &root, &p).is_err());
            fs::write(b, backup).unwrap();
        } else {
            assert_eq!(p.unresolved_mods.len(), 2, "{kind:?} {p:?}");
            assert!(p.notices().iter().any(|x| x.contains("Partial")));
            write(&s, &root, &p).unwrap();
        }
        assert!(root.join(format!("B/exefs/{id}.ips")).exists());
        let s = scan(&root);
        let omit =
            fateloom::codefix::smallest_omission(&s, &root, &[], Some(&id), &game, &picks).unwrap();
        let n = if kind == Kind::EmblemWeave { 2 } else { 1 };
        assert_eq!(omit.len(), n);
        let answers = fateloom::codefix::omission_choices(&s, &root, &[], Some(&id), &game, &picks);
        assert!(answers.minimum);
        assert_eq!(answers.choices.len(), if n == 1 { 2 } else { 1 });
        assert_eq!(answers.choices[0], omit);
        let report = fateloom::code::report(&s, Some(&id), &Default::default(), &[]);
        let cx = fateloom::explain::Context::new(&root, &s, Some(&game), &report, &[]);
        let questions = cx.code_questions(&root, Some(&id), &p, &picks);
        let choices = questions
            .iter()
            .find(|q| q.state == fateloom::explain::State::Omission)
            .unwrap();
        assert_eq!(choices.options.len(), answers.choices.len());
        if n == 1 {
            assert!(choices
                .lines(false)
                .iter()
                .any(|line| line.contains("Or use")));
            let mut prior = picks.clone();
            prior.omit.insert("A".into(), true);
            let mut newer = Picks::default();
            newer.omit.insert("B".into(), true);
            prior.extend(&newer);
            let changed = plan(&s, &root, &[], Some(&id), Some(&game), &prior);
            assert_eq!(changed.omitted, ["B".to_string()].into());
            let notes = cx.code_questions(&root, Some(&id), &changed, &prior);
            assert!(notes.iter().any(|q| q.subject.contains("A isn't needed")));
        } else {
            let mut one = picks.clone();
            one.omit.insert("A".into(), true);
            let still = plan(&s, &root, &[], Some(&id), Some(&game), &one);
            assert!(still.refusal.is_some());
            let notes = cx.code_questions(&root, Some(&id), &still, &one);
            assert!(notes.iter().any(|q| q.subject.contains("A isn't enough")));
            assert!(notes.iter().any(|q| q.reason.contains("also leave out B")));
        }
        picks.omit.insert("B".into(), true);
        if n == 2 {
            picks.omit.insert("A".into(), true);
        }
        let p = plan(&s, &root, &[], Some(&id), Some(&game), &picks);
        assert_eq!(p.omitted.len(), n, "{kind:?} {p:?}");
        write(&s, &root, &p).unwrap();
        let b = root.join(format!("B/exefs/{id}.ips"));
        assert_eq!(b.exists(), kind == Kind::ObeliskChamber);
        let saved = fateloom::codefix::saved_picks(&root);
        assert_eq!(saved.omit, picks.omit);
        if n == 1 {
            fs::remove_dir_all(root.join("A")).unwrap();
            let s = scan(&root);
            let p = plan(&s, &root, &[], Some(&id), Some(&game), &saved);
            assert!(p.omitted.is_empty(), "{kind:?} {p:?}");
            write(&s, &root, &p).unwrap();
            assert!(b.exists());
        }
        fateloom::codefix::remove_all(&root).unwrap();
        assert!(b.exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
