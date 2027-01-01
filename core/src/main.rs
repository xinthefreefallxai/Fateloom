//! fateloom-cli: the command line.
//!
//!   fateloom-cli info <table.bin>...        sizes, pointer and label counts, the first labels
//!   fateloom-cli roundtrip <folder>         reads and rewrites every table below the folder in memory and reports any whose
//!                                               bytes differ (nothing is written)
//!   fateloom-cli relayout <folder>          reads every table below the folder as sheets, writes it again in memory and checks
//!                                               that it reads back the same (nothing is written)
//!   fateloom-cli compare <dump.bin> <mod.bin>...   what each mod's copy changed against the dump's: added, removed and
//!                                               changed objects
//!   fateloom-cli sheets <table.bin>         the sheets in a table: name, rows, columns
//!   fateloom-cli merge <dump.bin> <out.bin> <mod.bin>... [--pick <sheet>|<row>|<column>=<mod.bin>]...
//!                                               merges the mods' copies (the first wins conflicts unless picked) into out.bin
//!   fateloom-cli relayout-one <in.bin> <out.bin>   writes a table laid out again, unchanged in content (a game test of
//!                                               the writer on its own)

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use fateloom::model::{compare, Model};
use fateloom::sheet::{Body, Sheets};
use fateloom::table::Table;

fn tables_below(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            tables_below(&p, out);
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("bin")) {
            out.push(p);
        }
    }
}

fn info(files: &[String]) -> ExitCode {
    let mut bad = false;
    for f in files {
        match std::fs::read(f).map_err(|e| e.to_string()).and_then(|b| Table::read(&b).map_err(|e| e.to_string())) {
            Ok(t) => {
                println!("{f}: data {} bytes, {} pointers, {} labels", t.data.len(), t.pointers.len(), t.labels.len());
                for l in t.labels.iter().take(5) {
                    println!("  0x{:x} {}", l.at, l.name);
                }
            }
            Err(e) => {
                bad = true;
                eprintln!("{f}: {e}");
            }
        }
    }
    if bad { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn roundtrip(dir: &str) -> ExitCode {
    let mut files = Vec::new();
    tables_below(Path::new(dir), &mut files);
    let (mut same, mut differ, mut other) = (0, 0, 0);
    for p in &files {
        let Ok(b) = std::fs::read(p) else { continue };
        if !Table::looks_like(&b) {
            other += 1;
            println!("not a table: {}", p.display());
            continue;
        }
        match Table::read(&b) {
            Ok(t) if t.write() == b => same += 1,
            Ok(t) => {
                differ += 1;
                let w = t.write();
                let first = w.iter().zip(&b).position(|(x, y)| x != y).unwrap_or(w.len().min(b.len()));
                println!("DIFFERS: {} (first difference at 0x{first:x}, {} vs {} bytes)", p.display(), w.len(), b.len());
            }
            Err(e) => {
                differ += 1;
                println!("UNREADABLE: {}: {e}", p.display());
            }
        }
    }
    println!("{} .bin files: {same} round-trip byte for byte, {differ} differ or fail, {other} are not tables", files.len());
    if differ == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn read_table(p: &str) -> Result<Table, String> {
    let b = std::fs::read(p).map_err(|e| format!("{p}: {e}"))?;
    Table::read(&b).map_err(|e| format!("{p}: {e}"))
}

fn relayout(dir: &str) -> ExitCode {
    let mut files = Vec::new();
    tables_below(Path::new(dir), &mut files);
    let (mut ok, mut bad, mut refused) = (0, 0, 0);
    for p in &files {
        let Ok(b) = std::fs::read(p) else { continue };
        if !Table::looks_like(&b) {
            continue;
        }
        let Ok(t) = Table::read(&b) else { continue };
        let s = match Sheets::read(&t) {
            Ok(s) => s,
            Err(e) => {
                refused += 1;
                println!("NOT AS SHEETS: {}: {e}", p.display());
                continue;
            }
        };
        let back = s.write().and_then(|t2| Table::read(&t2.write()).map_err(|e| e.to_string())).and_then(|t2| Sheets::read(&t2));
        match back {
            Ok(s2) if s2 == s => ok += 1,
            Ok(_) => {
                bad += 1;
                println!("CHANGED: {}", p.display());
            }
            Err(e) => {
                bad += 1;
                println!("UNREADABLE AFTER RELAYOUT: {}: {e}", p.display());
            }
        }
    }
    println!("{ok} tables lay out again to the same sheets, {bad} do not, {refused} don't read as sheets (merged as whole files)");
    if bad == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn compare_cmd(base: &str, mods: &[String]) -> ExitCode {
    let b = match read_table(base) {
        Ok(t) => Model::from_table(&t),
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    println!("{base}: {} objects", b.objects.len());
    for m in mods {
        let mm = match read_table(m) {
            Ok(t) => Model::from_table(&t),
            Err(e) => {
                eprintln!("{e}");
                continue;
            }
        };
        let c = compare(&b, &mm);
        println!("{m}: {} objects; {} added, {} removed, {} changed", mm.objects.len(), c.added.len(), c.removed.len(), c.changed.len());
        for n in c.added.iter().take(15) {
            println!("  + {n}");
        }
        for n in c.removed.iter().take(15) {
            println!("  - {n}");
        }
        for (n, d) in c.changed.iter().take(25) {
            match d {
                Some(f) => println!("  ~ {n} (fields {f:?})"),
                None => println!("  ~ {n} (other shape)"),
            }
        }
    }
    ExitCode::SUCCESS
}


fn sheets_cmd(p: &str) -> ExitCode {
    let s = match read_table(p).and_then(|t| Sheets::read(&t)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{p}: {e}");
            return ExitCode::FAILURE;
        }
    };
    for sh in &s.sheets {
        let groups = match &sh.body {
            Body::Groups(g) => format!(" in {} groups", g.len()),
            Body::Rows(_) => String::new(),
        };
        let cols: Vec<String> = sh.cols.iter().enumerate().map(|(i, c)| format!("{} ({})", c.label(i), c.type_name.as_deref().unwrap_or("?"))).collect();
        println!("{}: {} rows{groups} of 0x{:x} bytes; {}", sh.name, sh.row_count(), sh.row_size, cols.join(", "));
    }
    ExitCode::SUCCESS
}

fn options(c: &fateloom::merge::Conflict) -> String {
    c.options.iter().enumerate().map(|(i, name)| {
        let value = c.values.get(i).map(String::as_str).unwrap_or("one copy of each different version");
        format!("{name} = {value}")
    }).collect::<Vec<_>>().join(" / ")
}

fn show_choice(path: &str, c: &fateloom::merge::Conflict) {
    let how = if c.picked { "picked" } else { "default by load order" };
    println!("    {path}|{}|{}|{}: {} -> {} ({how})", c.sheet, c.row, c.what, options(c), c.chosen);
}

fn pick_key(place: &str) -> Option<(String, String, String)> {
    let (sheet, rest) = place.split_once('|')?;
    let (row, column) = rest.rsplit_once('|')?;
    Some((sheet.into(), row.into(), column.into()))
}

/// `merge <dump> <out> <mod>... [--pick <sheet>|<row>|<column>=<mod file>]...`: the first mod wins every conflict no pick answers.
fn merge_cmd(args: &[String]) -> ExitCode {
    let (base, out) = (&args[0], &args[1]);
    let mut mods: Vec<String> = Vec::new();
    let mut picks: Vec<(String, String, String, String)> = Vec::new();
    let mut i = 2;
    while i < args.len() {
        if args[i] == "--pick" {
            let parsed = args.get(i + 1).and_then(|v| {
                let (place, who) = v.rsplit_once('=')?;
                let (s, r, w) = pick_key(place)?;
                Some((s, r, w, who.to_string()))
            });
            match parsed {
                Some(p) => picks.push(p),
                None => {
                    eprintln!("usage: fateloom-cli merge <dump.bin> <out.bin> <mod.bin>... [--pick <sheet>|<row>|<column>=<mod.bin>]...");
                    return ExitCode::from(2);
                }
            }
            i += 2;
        } else {
            mods.push(args[i].clone());
            i += 1;
        }
    }
    let t0 = match read_table(base) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let mut named = Vec::new();
    for m in &mods {
        match read_table(m) {
            Ok(t) => named.push((m.clone(), t)),
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        }
    }
    let choose = |sheet: &str, row: &str, what: &str| picks.iter().rev().find(|p| p.0 == sheet && p.1 == row && p.2 == what).map(|p| p.3.clone());
    let (merged, conflicts, notes) = match fateloom::folder::merge_one(Path::new(base), &t0, &named, &choose) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("not merged: {e}");
            return ExitCode::FAILURE;
        }
    };
    for (s, r, w, who) in &picks {
        if !conflicts.iter().any(|v| (&v.sheet, &v.row, &v.what, &v.chosen) == (s, r, w, who) && v.picked) {
            eprintln!("No choice fits '{s}|{r}|{w}={who}'. Check the row and the mod name.");
            return ExitCode::FAILURE;
        }
    }
    for c in &conflicts {
        println!("  {}{}|{}|{}: {} -> {}", if c.picked { "" } else { "CONFLICT " }, c.sheet, c.row, c.what, options(c), c.chosen);
    }
    for note in notes { println!("  NOTE {note}") }
    let bytes = merged.write();
    if let Err(e) = std::fs::write(out, &bytes) {
        eprintln!("{out}: {e}");
        return ExitCode::FAILURE;
    }
    let picked = conflicts.iter().filter(|c| c.picked).count();
    println!("{out}: {} bytes, {picked} conflicts picked, {} left to the first mod", bytes.len(), conflicts.len() - picked);
    ExitCode::SUCCESS
}

fn relayout_one(inp: &str, out: &str) -> ExitCode {
    match read_table(inp) {
        Ok(t) => {
            let b = match Sheets::read(&t).and_then(|s| s.write()) {
                Ok(t2) => t2.write(),
                Err(e) => {
                    eprintln!("{inp}: {e}");
                    return ExitCode::FAILURE;
                }
            };
            match std::fs::write(out, &b) {
                Ok(()) => {
                    println!("{out}: {} bytes ({} before)", b.len(), t.write().len());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{out}: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// The mods whose patches sit on another mod's hook, both changes at each spot, and Fateloom's copies; `write`: make them now.
fn print_fixes(s: &fateloom::code::Scan, root: &Path, plan: &fateloom::codefix::Plan, write: bool, _details: bool) -> Result<fateloom::codefix::State, String> {
    use fateloom::codefix::{self, State, FOLDER, LAST};
    for f in plan.fixes.iter().filter(|_|_details) {
        if f.joined { println!("  {} has its changes in one patch for this program.", f.mod_name); }
        if !f.lost.is_empty() { println!("  {} gives way at {} bytes.", f.mod_name, f.lost.len()); }
    }
    let was = codefix::state(s, root, plan)?;
    if write && matches!(was, State::Needed | State::Outdated) {
        let (now,notes) = codefix::write_with_notes(s, root, plan)?;
        for note in notes {eprintln!("{note}");}
        let made: Vec<_> = [FOLDER, LAST].into_iter().filter(|n| root.join(n).is_dir()).collect();
        println!("  {}", if now == State::Current { format!("wrote Fateloom's copies ({}). {}", made.join(", "), fateloom::host::after_code_change()) } else { format!("removed Fateloom's copies: nothing needs them any more. {}", fateloom::host::after_code_change()) });
        return Ok(now);
    }
    match was {
        State::None => {}
        State::Current => println!("  Fateloom's copies are up to date"),
        State::Needed => println!("  pass --resolve to write the checked code changes"),
        State::Outdated => println!("  Fateloom's copies no longer fit your mods or picks: pass --resolve to update them"),
    }
    Ok(was)
}

/// The hooks against the code the game will run.
fn print_hook_check(s: &fateloom::code::Scan, main: Option<&std::path::Path>, dir: Option<&std::path::Path>, others: &[std::path::PathBuf], fixed: &[fateloom::codefix::Fix], details: bool) -> Result<(), String> {
    use fateloom::movehook::{check, game_code, kept_versions, uses_whole_files, Code, Verdict};
    let found = match (main, dir) {
        (Some(m), _) => Some((m.to_path_buf(), Code::read(m)?)),
        (None, Some(d)) => game_code(d).unwrap_or_else(|e| {
            println!("note: {e}");
            None
        }),
        _ => None,
    };
    let Some((path, game)) = found else {
        println!("hooks against the game's code: not checked (pass --game <folder of the game's exe> after its Set up, or --game-code <main>)");
        return Ok(());
    };
    let mut others = others.iter().map(|p| Code::read(p)).collect::<Result<Vec<_>, _>>()?;
    if let Some(d) = dir {
        others.extend(kept_versions(d, s, &game));
    }
    let (all, notes) = check(s, &game, &others, uses_whole_files(dir));
    let fine = all.iter().filter(|c| c.verdict == Verdict::Fine).count();
    if details { println!("hooks against the game's code ({}): {fine} of {} fine", path.display(), all.len()); }
    for n in notes {
        println!("  note: {n}");
    }
    for c in &all {
        let what = match &c.verdict {
            Verdict::Fine => continue,
            Verdict::Changed(_) if !details => continue,
            Verdict::Changed(by) if by.iter().all(|m| fixed.iter().any(|f| f.mod_name == *m && f.blocked.is_none() && f.spots.contains_key(&c.addr))) => {
                let patch = fixed.iter().any(|f| by.contains(&f.mod_name) && f.spots.get(&c.addr).is_some_and(|x| x.winner == Some(fateloom::codefix::Winner::Patch)));
                if patch { format!("settled: {} wins here, so this hook never runs", by.join(" and ")) } else { format!("settled: this hook wins over {}", by.join(" and ")) }
            }
            Verdict::Changed(by) => format!("review: {0} changes the instruction it hooks; {1}", by.join(" and "), fateloom::host::on_patched_hook(&by.join(" and "))),
            Verdict::Moved(_) if !details => "made for a different game version. Look for an updated mod.".into(),
            Verdict::Moved(to) => format!("for another game version; the same place here is 0x{to:x}"),
            Verdict::Gone => "review: no place in this code is clearly the same".into(),
            Verdict::OtherVersion => "for another game version (pass that version's main with --other-code to look for the place)".into(),
        };
        if details {
            println!("  {} 0x{:x} ({}): {what}", c.kind, c.addr, c.at);
        } else {
            println!("  {} — {what}", fateloom::explain::plain(&c.mod_name));
        }
    }
    Ok(())
}

/// `code <mods folder> [--main <build id>] [--functions <file>] [--game <folder>] [--our-sites <file>] [--game-code <main>]
/// [--other-code <main of another version>]... [--win <mod>@0x<address>[=hook|patch]]... [--resolve]`: code conflicts between
/// the installed mods. The game program's own hook places come from --our-sites, else from the install --game names.
fn code_cmd(args: &[String], listing: bool) -> ExitCode {
    use fateloom::version;
    let (mut romfs, mut patch, mut older, mut out) = (None, None, None, None);
    use fateloom::code::{build_of_mods, find_game_sites, read_game_sites, kind_words, norm_build, read_function_starts, report};
    let (mut details, mut run) = (false, None);
    let mut main_build = None;
    let mut game: Option<std::path::PathBuf> = None;
    let mut our_file: Option<std::path::PathBuf> = None;
    let mut ours: Vec<(u64, String, String)> = Vec::new();
    // a capture run's list (ObeliskChamber.exe --capture-edits): which DLL edits which table files
    let mut edits: Option<Vec<fateloom::folder::DllEdit>> = None;
    let mut funcs = std::collections::BTreeSet::new();
    let mut new_picks = fateloom::codefix::Picks::default();
    let (mut game_code, mut other_code, mut resolve) = (None::<std::path::PathBuf>, Vec::new(), false);
    let mut i = 1;
    while i < args.len() {
        match (args[i].as_str(), args.get(i + 1)) {
            ("--romfs", Some(p)) => romfs = Some(Path::new(p)),
            ("--older", Some(p)) => older = Some(PathBuf::from(p)),
            ("--patch", Some(p)) => patch = Some(Path::new(p)),
            ("--out", Some(p)) => out = Some(p.as_str()),
            ("--details", _) => { details = true; i += 1; continue; }
            ("--dll-report", Some(f)) => match fateloom::explain::Observations::read(Path::new(f)) {
                Ok(o) => run = Some(o),
                Err(e) => { eprintln!("{e}"); return ExitCode::FAILURE; }
            },
            ("--main", Some(b)) if norm_build(b).is_some() => main_build = norm_build(b),
            ("--game", Some(g)) => game = Some(std::path::PathBuf::from(g)),
            ("--functions", Some(f)) => match std::fs::read_to_string(f) {
                Ok(t) => funcs = read_function_starts(&t),
                Err(e) => {
                    eprintln!("{f}: {e}");
                    return ExitCode::FAILURE;
                }
            },
            ("--dll-edits", Some(d)) => match fateloom::folder::read_dll_edits(Path::new(d)) {
                Ok(e) => edits = Some(e),
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            },
            ("--game-code", Some(f)) => game_code = Some(std::path::PathBuf::from(f)),
            ("--other-code", Some(f)) => other_code.push(std::path::PathBuf::from(f)),
            (option @ ("--leave-out-code" | "--include-code"), Some(m)) => {
                new_picks.omit.insert(m.clone(), option == "--leave-out-code");
            }
            ("--win", Some(p)) => {
                use fateloom::codefix::Winner;
                let read = |p: &str| {
                    let (name, at) = p.rsplit_once('@')?;
                    let (addr, who) = at.split_once('=').unwrap_or((at, ""));
                    let addr = u64::from_str_radix(addr.strip_prefix("0x")?, 16).ok()?;
                    let mut one = fateloom::codefix::Picks::default();
                    match who {
                        "hook" if !name.is_empty() => one.spots.insert((name.into(), addr), Winner::Hook).is_none(),
                        "patch" if !name.is_empty() => one.spots.insert((name.into(), addr), Winner::Patch).is_none(),
                        "" => one.clashes.insert(addr, (addr.checked_add(1)?, name.into())).is_none(),
                        _ => return None,
                    };
                    Some(one)
                };
                let Some(p) = read(p) else {
                    eprintln!("--win takes <mod with the patch>@0x<address>=hook or =patch for a patch on a hook, <mod>@0x<address> for two patches (@0x<address> takes that back)");
                    return ExitCode::from(2);
                };
                new_picks.extend(&p);
            }
            ("--resolve", _) => {
                resolve = true;
                i += 1;
                continue;
            }
            ("--our-sites", Some(f)) => our_file = Some(std::path::PathBuf::from(f)),
            _ => {
                eprintln!("usage: fateloom-cli code|versions <mods folder> [--details] [--dll-report <run log>] [--romfs <romfs> [--patch <update romfs>] [--older <older romfs>]] [--main <build id>] [--functions <file>] [--game <game folder>] [--our-sites <hook list>] [--dll-edits <capture folder>] [--game-code <main>] [--other-code <main of another game version>]... [--win <mod>@0x<address>=hook|patch]... [--leave-out-code <mod> | --include-code <mod>]... [--resolve]");
                return ExitCode::from(2);
            }
        }
        i += 2;
    }
    let root = Path::new(&args[0]);
    if romfs.is_none() && (patch.is_some() || older.is_some()) {
        eprintln!("Give --romfs with --patch or --older.");
        return ExitCode::from(2);
    }
    let dump = romfs.map(|r| fateloom::folder::Dump { older, ..fateloom::folder::Dump::new(r, patch) });
    let running = game.as_deref().and_then(fateloom::movehook::running_build);
    let supplied = game_code.as_deref().and_then(fateloom::movehook::Code::build_of);
    if game_code.is_some() && supplied.is_none() {
        eprintln!("Can't read the game's build ID. Choose the game's main code file.");
        return ExitCode::FAILURE;
    }
    let mut set_up = running.or(supplied.clone()).or(main_build.clone());
    if let Some(id) = &set_up {
        if supplied.iter().chain(&main_build).any(|b| !fateloom::code::same_build(b, id)) {
            eprintln!("The selected game files have different build IDs. Choose files for the same version.");
            return ExitCode::FAILURE;
        }
    }
    let out = out.unwrap_or(if fateloom::host::last_wins() { "zz-Merged" } else { "00-Merged" });
    let mut places: Vec<std::path::PathBuf> = game_code.iter().cloned().collect();
    places.extend(fateloom::movehook::own_mains(dump.as_ref().map_or(&[], |d| d.roots.as_slice()), game.as_deref()));
    let report_versions = match version::inspect_with_code(root, dump.as_ref(), set_up.as_deref(), out, &Default::default(), &places) {
        Ok(v) => v,
        Err(e) => { eprintln!("{e}"); return ExitCode::FAILURE }
    };
    let v = &report_versions.game;
    if listing {
        println!("Game {}   Tables {}   Code {}   Build ID {}   Supported {}",
            v.version.label(), v.tables.label(), v.code.label(), v.build_id.as_deref().unwrap_or("unknown"),
            match v.supported { Some(true) => "yes", Some(false) => "no", None => "not known" });
    }
    if let Err(e) = report_versions.check() { eprintln!("{e}"); return ExitCode::FAILURE }
    if let (Some(dump), Some(run)) = (&dump, &game) {
        if let Err(e) = version::originals::check_runtime(dump, run) { println!("  warning: {e}") }
    }
    if listing {
        for m in report_versions.mods.values() {
            let action = if m.updating { "updating tables" } else if m.keeping { "marked for my version" }
                else if m.can_keep && !m.skipped { "adapting texts or layouts, can use --for-my-version" }
                else if m.can_keep && m.can_update { "left out, can update tables or use --for-my-version" }
                else if m.can_keep { "left out, can use --for-my-version" }
                else if m.can_update { "can update tables" }
                else if m.skipped { "left out" } else { "" };
            println!("{}\t{}\t{:?}\t{}\t{}", m.name, m.version.label(), m.confidence, action, m.evidence.join(", "));
        }
    }
    if v.version == version::Version::Unknown {
        println!("  note: Can't tell your game version. Give --game-code <main> or --romfs <game files> to check for mismatches.");
    }
    for warning in report_versions.warnings() { println!("  warning: {warning}") }
    if listing {
        if let Some(dump) = &dump {
            match fateloom::folder::scan_looks(dump, root, &report_versions) {
                Ok(warnings) => for note in warnings { println!("  warning: {note}"); },
                Err(e) => println!("  warning: Couldn't check all appearance changes. {e}"),
            }
        }
        return ExitCode::SUCCESS
    }
    set_up = v.build_id.clone();
    main_build = set_up.clone();
    let s = report_versions.code;
    if resolve && !s.keep_copies.is_empty() {
        eprintln!("Fateloom left the code copies and original patches as they were.");
        return ExitCode::FAILURE;
    }
    if resolve && dump.is_none() && fateloom::own::find(root).is_ok_and(|all| all.iter().any(|f| f.kind.code())) {
        eprintln!("Give --romfs and any update folders to check versions before replacing existing code copies.");
        return ExitCode::FAILURE;
    }
    println!("{} mods, {} patch files, {} hook sites{}", s.mods.len(), s.patches.len(), s.sites.len(),
             if funcs.is_empty() { String::new() } else { format!(", {} game functions", funcs.len()) });
    for p in &s.problems {
        println!("  note: {p}");
    }
    // the game program's own hook places: the list --our-sites names, else the one in the install --game names, for the game
    // version --main names, else the one the mods name
    if main_build.is_none() {
        main_build = build_of_mods(&s);
    }
    let kind = fateloom::host::kind();
    let file = our_file.or_else(|| game.as_deref().and_then(|g| find_game_sites(kind, g, main_build.as_deref())));
    match &file {
        Some(f) => match read_game_sites(f, main_build.as_deref()) {
            Ok(o) => ours = o,
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        },
        None => println!("  note: the game program's own hook places are not checked: {}",
                         if game.is_none() { "pass --game <folder of the game's exe> or --our-sites <its hook list>" }
                         else if main_build.is_none() && kind == fateloom::host::Kind::ObeliskChamber { "the mods name no game version, or more than one; pass --main <build ID of the game's main>" }
                         else { "no hook list found in that folder; pass --our-sites <file>" }),
    }
    if file.is_some() && ours.is_empty() {
        println!("  note: the hook list has no sites for this game version");
    }
    let own_code = fateloom::codefix::Original::find(&places, set_up.as_deref(), &s, root);
    let mut picks = fateloom::codefix::saved_picks(root);
    if let Some(m) = new_picks.omit.keys().find(|m| !s.patches.iter().any(|p| p.mod_name == **m) && !s.incompatible_names.iter().any(|(n, _, _)| n == *m && s.mods.contains(n))) {
        eprintln!("No matching patch for {m}. Check the mod folder name and game version.");
        return ExitCode::FAILURE;
    }
    picks.extend(&new_picks);
    let plan = fateloom::codefix::plan(&s, root, &ours, main_build.as_deref(), own_code.as_ref(), &picks);
    // The checked alternatives can take a few seconds. Show the
    // reason first, including when no alternative can be verified.
    if let Some(why) = fateloom::explain::refusal(&plan) {
        println!("  {why}");
    } else if let Some(why) = plan.unresolved.first().or(plan.unseen.as_ref())
        .or_else(|| plan.fixes.iter().find_map(|f| f.blocked.as_ref()))
        .or_else(|| plan.odd.values().next()) {
        println!("  {why}");
    }
    for note in fateloom::codefix::unused_picks(root, &plan) { eprintln!("{note}"); }
    let invalid = !fateloom::explain::followed(&plan, &new_picks);
    let r = report(&s, main_build.as_deref(), &funcs, &ours);
    let explanations = fateloom::explain::Context::new(root, &s, own_code.as_ref(), &r, &ours);
    let summary = explanations.code_report(root, main_build.as_deref(), &plan, &picks, details);
    summary.print(details);
    if invalid || plan.refusal.is_some() {
        if invalid && new_picks.clashes.values().any(|(_,m)|m.is_empty()) {
            eprintln!("No choice to clear at this place. Check --details.");
        }
        eprintln!("Nothing was changed.");
        return ExitCode::FAILURE;
    }
    if let Some(o) = run { o.print(details); }
    if details { println!("mods with code: {}", r.code_mods.len()); }
    for m in r.code_mods.iter().filter(|_| details) {
        let mut has = Vec::new();
        if !m.dlls.is_empty() {
            has.push(format!("DLL {}", m.dlls.join(", ")));
        }
        if m.patch_files > 0 {
            has.push(format!("{} patch file(s)", m.patch_files));
        }
        let own = m.hooks.iter().filter(|h| h.place == "own").count();
        has.push(format!("{own} hook site(s) of its own"));
        if m.hooks.len() > own {
            has.push(format!("{} hook(s) on other places", m.hooks.len() - own));
        }
        println!("  {}: {}", m.name, has.join("; "));
        explanations.print_clues(&m.name, details);
        if !m.dlls.is_empty() {
            // the capture run names a mod by its folder's own name
            // the capture run names a mod by its path below the mods folder (older lists: its folder's own name)
            let folder = m.name.rsplit(['/', '\\']).next().unwrap_or(&m.name);
            let files: Option<Vec<String>> = edits.as_ref().map(|es| {
                let mut f: Vec<String> = es.iter().filter(|e| e.folder.eq_ignore_ascii_case(&m.name) || e.folder.eq_ignore_ascii_case(folder)).map(|e| e.key.clone()).collect();
                f.sort();
                f.dedup();
                f
            });
            let what = match (&files, m.tables_live) {
                (Some(f), _) if f.is_empty() => "none: this DLL edits no game file, so it has no part in the table merge".to_string(),
                (Some(f), true) => format!("{} - kept out of the merged mod (merge_tables = off): the game runs them at each start", f.join(", ")),
                (Some(f), false) => format!("{} - put into the merged mod", f.join(", ")),
                (None, true) => "kept out of the merged mod (merge_tables = off): the game runs them at each start".to_string(),
                (None, false) => "not known without a capture run (--dll-edits); any it makes go into the merged mod".to_string(),
            };
            println!("    table edits: {what}");
            if m.hooks.is_empty() {
                println!("    hooks: none of its own and no hooks.txt; a DLL may still hook the game program's places, which then only shows while the game runs");
            }
        }
        for h in m.hooks.iter().filter(|_| details) {
            let f = h.function.map(|f| format!(" in f_{f:x}")).unwrap_or_default();
            let place = match h.place.as_str() {
                "built-in" => " (a place the game program provides)",
                "another mod's" => " (a place another mod adds)",
                "unknown" => " (no hook place is known at this address: the hook would not run)",
                "not checked" => " (not one of the mod's own places; not checked against the game program's, see the note above)",
                _ => "",
            };
            println!("    {} 0x{:x}{f}{place}: {}", h.kind, h.addr, if h.kind == "hook" { "kind not known" } else { kind_words(&h.kind) });
            if let Some(note) = explanations.hook_note(&m.name, &h.kind, h.addr) {
                println!("      Mod author’s words — {note}");
            }
            if let Some((a, what)) = &h.ours_in_function {
                println!("      the game program hooks {} too (0x{a:x}): {}", if *a == h.addr { "this instruction" } else { "this function" }, if what.is_empty() { "no comment" } else { what });
            }
        }
    }
    for c in r.byte_clashes.iter().filter(|_| details) {
        println!("  Patch file overlap (may match), {} bytes from offset 0x{:x}: {} ({}) then {} ({})", c.bytes, c.at, c.first.0, c.first.1, c.later.0, c.later.1);
    }
    let fixed = match print_fixes(&s, root, &plan, resolve, details) {
        Ok(state) => state == fateloom::codefix::State::Current,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    if !fixed && !resolve && !details {
        for f in plan.fixes.iter().filter(|f| !f.spots.is_empty() && f.blocked.is_none() && !f.nothing_left) {
            println!("  Until then, {}.", fateloom::host::when_not_fixed(&f.mod_name));
        }
    }
    if fateloom::host::loads_code_mods() && !s.sites.is_empty() {
        if let Err(e) = print_hook_check(&s, game_code.as_deref(), game.as_deref(), &other_code, if fixed { &plan.fixes } else { &[] }, details) {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    }
    if details && !funcs.is_empty() {
        println!("functions changed or hooked by several mods: {}", r.shared_functions.len());
        for x in &r.shared_functions {
            let by: Vec<String> = x.by.iter().map(|(m, k, at)| format!("{m} {k} ({at})")).collect();
            println!("  f_{:x}: {}", x.start, by.join(", "));
        }
    }
    if plan.unresolved.is_empty() { ExitCode::SUCCESS } else { ExitCode::from(2) }
}

/// The older hook helper. It can still be removed and inspected, not added: use One DLL mod in the window.
/// `hooks <mods folder> [--remove | --first <kind>|<address>=<mod>/<DLL> | --all-run <kind>|<address> | --one-runs <kind>|<address>]`
fn hooks_cmd(args: &[String]) -> ExitCode {
    use fateloom::hookmod::{before_it, choose, find, is_off, read_first, read_seen, remove, run_both, stable, Does, Together};
    let mods = Path::new(&args[0]);
    let done = match args.get(1).map(String::as_str) {
        None => Ok(()),
        Some("--add") => Err("The hook helper is no longer offered, because it could stop some mods' hooks. On a PC port, use One DLL mod in the Fateloom window.".into()),
        Some("--remove") if args.len() == 2 => {
            return match remove(mods) {
                Ok(d) => {
                    println!("removed {}", d.display());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("--first") if args.len() == 3 => (|| {
            let dir = find(mods).ok_or("the hook helper is not in this mods folder")?;
            let (at, who) = args[2].split_once('=').ok_or("--first takes <kind>|<address>=<mod>/<DLL>")?;
            let seen = read_seen(&dir);
            let p = seen.iter().find(|p| format!("{}|0x{:x}", p.kind, p.addr) == at.to_ascii_lowercase()).ok_or("no such shared place (run without --first for the list)")?;
            if !p.who.iter().any(|(w, d)| w == who && *d == Does::TakesOver) {
                return Err(format!("{who} replaces nothing there"));
            }
            choose(&dir, p, who)
        })(),
        Some(how @ ("--all-run" | "--one-runs")) if args.len() == 3 => (|| {
            let dir = find(mods).ok_or("the hook helper is not in this mods folder")?;
            let seen = read_seen(&dir);
            let p = seen.iter().find(|p| p.two_replace() && format!("{}|0x{:x}", p.kind, p.addr) == args[2].to_ascii_lowercase()).ok_or("no two mods replace anything there (run `hooks` alone for the list)")?;
            run_both(&dir, p, how == "--all-run")
        })(),
        _ => {
            eprintln!("usage: fateloom-cli hooks <mods folder> [--remove | --first <kind>|<address>=<mod>/<DLL> | --all-run <kind>|<address> | --one-runs <kind>|<address>]");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = done {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    for m in before_it(mods) {
        println!("note: {m} loads before the hook helper, which can't reach it: rename it so it sorts after \"{}\"", find(mods).and_then(|d| Some(d.file_name()?.to_string_lossy().into_owned())).unwrap_or_else(|| fateloom::hookmod::FOLDER.into()));
    }
    let Some(dir) = find(mods) else {
        println!("The old hook helper is not in this mods folder. There is nothing to do.");
        return ExitCode::SUCCESS;
    };
    if is_off(&dir) {
        println!("note: the hook helper is switched off, so it does nothing");
    }
    let (seen, first) = (read_seen(&dir), read_first(&dir));
    println!("places two or more mods hooked while the game ran: {}", seen.len());
    for p in &seen {
        println!("  {}|0x{:x}", p.kind, p.addr);
        for (w, d) in &p.who {
            let chosen = first.get(&(p.kind.clone(), p.addr)).is_some_and(|c| c.first.as_deref() == Some(stable(w)));
            println!("    {w}: {}{}", match d {
                Does::Wraps => "adds to what the game does",
                Does::Watches => "lets the game carry on",
                Does::NotReached => "not called yet",
                Does::TakesOver => "replaces what the game does",
                Does::Inline => "always runs",
            }, if chosen { " (your choice to go first)" } else { "" });
        }
        if p.two_replace() {
            println!("    {}", match p.together {
                Some(Together::Merged) => "they work together: no two changed the same result so far",
                Some(Together::Differ) => "they gave different results for the same call; the first counts there: choose with --first",
                Some(Together::One) => "this may change the game's state, so only the first runs: choose with --first, or let all run with --all-run",
                Some(Together::All) => "all of them run there; where they change the same thing the first in your choice counts",
                None => "not known yet whether they work together",
            });
            if first.get(&(p.kind.clone(), p.addr)).is_some_and(|c| c.both) {
                println!("    your choice: all of them run (--one-runs takes that back)");
            }
        }
    }
    ExitCode::SUCCESS
}

/// `merge-folder <dump romfs> <mods folder> [--out <name>] [--game <install folder>] [--last-wins] [--dry-run] [--show-changes] [--patch <update romfs>] [--older <romfs before the update>] [--update-mod <name> | --for-my-version <name> | --auto-version <name> | --no-update-mod <name>]... [--dll-edits <capture folder>] [--all <mod>] [--group <number>=<mod>] [--pick <file>|<sheet>|<row>|<column>=<mod>]...`
fn merge_folder_cmd(args: &[String]) -> ExitCode {
    use fateloom::folder::{merge_folder_with_choices, Dump, Outcome};
    use fateloom::version::Choice;
    let mut updates = std::collections::BTreeMap::new();
    let (dump, mods) = (&args[0], &args[1]);
    let (mut out, mut first_wins, mut write, mut all) = (None::<String>, true, true, None);
    let (mut details, mut language) = (false, "USen");
    let mut show_changes = false;
    let mut groups = Vec::new();
    let mut dll_dir: Option<String> = None;
    let mut game_dir: Option<PathBuf> = None;
    let mut patch: Option<String> = None;
    let mut older: Option<PathBuf> = None;
    let mut picks: Vec<(String, String, String, String, String)> = Vec::new();
    let mut i = 2;
    while i < args.len() {
        let (k, v) = (args[i].as_str(), args.get(i + 1));
        let step = match (k, v) {
            ("--last-wins", _) => { first_wins = false; 1 }
            ("--dry-run", _) => { write = false; 1 }
            ("--details", _) => { details = true; 1 }
            ("--language", Some(v)) => { language = v; 2 }
            ("--show-changes", _) => { show_changes = true; 1 }
            ("--out", Some(v)) => { out = Some(v.clone()); 2 }
            ("--update-mod", Some(v)) => { updates.insert(v.clone(), Choice::Update); 2 }
            ("--for-my-version", Some(v)) => { updates.insert(v.clone(), Choice::Keep); 2 }
            ("--no-update-mod" | "--auto-version", Some(v)) => { updates.insert(v.clone(), Choice::Automatic); 2 }
            ("--game", Some(v)) => { game_dir = Some(PathBuf::from(v)); 2 }
            ("--dll-edits", Some(v)) => { dll_dir = Some(v.clone()); 2 }
            ("--older", Some(v)) => { older = Some(PathBuf::from(v)); 2 }
            ("--patch", Some(v)) => { patch = Some(v.clone()); 2 }
            ("--all", Some(v)) => { all = Some(v.clone()); 2 }
            ("--group", Some(v)) => {
                let Some((i, name)) = v.split_once('=').and_then(|(i, n)| Some((i.parse::<usize>().ok()?.checked_sub(1)?, n))) else {
                    eprintln!("Use --group \"number=mod name\" from the preview.");
                    return ExitCode::FAILURE;
                };
                groups.push((i,name));
                2
            }
            ("--pick", Some(v)) => {
                let parsed = v.rsplit_once('=').and_then(|(place, who)| {
                    let (file, rest) = place.split_once('|')?;
                    let (s, r, w) = pick_key(rest)?;
                    Some((file.into(), s, r, w, who.to_string()))
                });
                match parsed { Some(p) => { picks.push(p); 2 } None => 0 }
            }
            _ => 0,
        };
        if step == 0 {
            eprintln!("usage: fateloom-cli merge-folder <dump romfs> <mods folder> [--details] [--language <message folder>] [--out <name>] [--game <install folder>] [--last-wins] [--dry-run] [--show-changes] [--patch <update romfs>] [--older <romfs before the update>] [--update-mod <name> | --for-my-version <name> | --auto-version <name> | --no-update-mod <name>]... [--dll-edits <capture folder>] [--all <mod>] [--pick <file>|<sheet>|<row>|<column>=<mod>]...");
            return ExitCode::from(2);
        }
        i += step;
    }
    // the host decides which mod wins a file (emulators: the first; fefw-recomp and EmblemWeave: the last)
    if fateloom::host::kind() != fateloom::host::Kind::ObeliskChamber {
        first_wins = !fateloom::host::last_wins();
    }
    // the merged mod must win every file it holds: first by name bytes, or last ignoring case with [fs] mod_priority = last
    let out = out.unwrap_or_else(|| if first_wins { "00-Merged".into() } else { "zz-Merged".into() });
    let dump = Dump { older, ..Dump::new(Path::new(dump), patch.as_deref().map(Path::new)) };
    use fateloom::version::originals;
    let mut shown = Vec::new();
    for root in dump.roots.iter().chain(&dump.older) {
        if root.join("Old/GameData").is_dir() {
            match originals::check_romfs(root) {
                Ok(notes) => for n in notes {
                    eprintln!("  warning: {n}");
                    shown.push(n);
                },
                Err(e) => { eprintln!("{e}"); return ExitCode::FAILURE }
            }
        }
    }
    if let Some(run) = game_dir.as_deref().or_else(|| originals::beside(Path::new(mods))) {
        if let Err(e) = originals::check_runtime(&dump, run) {
            eprintln!("  warning: {e}");
            if dll_dir.is_some() {
                if write { return ExitCode::FAILURE; }
                eprintln!("Preview left out recorded DLL edits. Record them again with the same game files.");
                dll_dir = None;
            }
            shown.push(e);
        }
    }
    if let Some(name) = &all {
        if !fateloom::code::find_mods(Path::new(mods)).iter().any(|(n, _)| n == name)
            && !name.ends_with(" (DLL)") {
            eprintln!("No mod named {name}. Check the folder name after --all.");
            return ExitCode::FAILURE;
        }
    }
    let saved = fateloom::own::picks(Path::new(mods), &fateloom::folder::previous_output(Path::new(mods), &out));
    let explicit = |path: &str, sheet: &str, row: &str, what: &str| {
        picks.iter().rev().find(|p| fateloom::assets::same_place(&p.0, path, sheet) && p.1 == sheet && p.2 == row && p.3 == what).map(|p| p.4.clone())
    };
    let previous = fateloom::folder::pick_lookup(&saved);
    // The pick callback does not receive its alternatives. Limit --all
    // to places in the preview that actually offer this mod.
    let mut bulk = std::collections::BTreeSet::new();
    if all.is_some() || !picks.is_empty() {
        let prior = |p: &str, s: &str, r: &str, w: &str| explicit(p,s,r,w).or_else(|| previous(p,s,r,w));
        let preview = match merge_folder_with_choices(&dump, Path::new(mods), &out, first_wins, false, dll_dir.as_deref().map(Path::new), &prior, &updates) {
            Ok(r) => r,
            Err(e) => { for line in e.lines().filter(|l| !shown.iter().any(|n| n == l)) { eprintln!("{line}"); } return ExitCode::FAILURE; }
        };
        for (path, sheet, row, what, who) in &picks {
            let matches = preview.files.iter().any(|f| fateloom::assets::same_place(&f.path, path, sheet) &&
                matches!(&f.outcome, Outcome::Merged { conflicts } if conflicts.iter().any(|c|
                    (&c.sheet, &c.row, &c.what, &c.chosen) == (sheet, row, what, who) && c.picked)));
            // Picking the sole donor retires an earlier Game value reset.
            let donor = preview.changes.iter().any(|(p, changes)| p.eq_ignore_ascii_case(path)
                && changes.iter().any(|c| (&c.sheet, &c.row, &c.what, &c.by) == (sheet, row, what, who)));
            if !matches && !donor {
                eprintln!("No choice fits '{path}|{sheet}|{row}|{what}={who}'. Copy the line from --details.");
                return ExitCode::FAILURE;
            }
        }
        if let Some(name) = &all {
        for f in &preview.files {
            if let Outcome::Merged { conflicts } = &f.outcome {
                for c in conflicts.iter().filter(|c| c.options.contains(name)) {
                    bulk.insert((f.path.clone(), c.sheet.clone(), c.row.clone(), c.what.clone()));
                }
            }
        }
        if bulk.is_empty() {
            if !preview.mods.contains(name) {
                eprintln!("No active table mod named {name}. Check the folder name after --all.");
                return ExitCode::FAILURE;
            }
            eprintln!("{name} has no choices to settle. Kept your other picks.");
        }
        }
    }
    let prior = |path: &str, sheet: &str, row: &str, what: &str| {
        explicit(path, sheet, row, what)
            .or_else(|| all.as_ref().filter(|_| bulk.contains(&(path.into(), sheet.into(), row.into(), what.into()))).cloned())
            .or_else(|| previous(path, sheet, row, what))
    };
    let preview = |extra: &[fateloom::folder::SavedPick]| {
        let extra = fateloom::folder::pick_lookup(extra);
        let choose = |path: &str, sheet: &str, row: &str, what: &str| {
            extra(path, sheet, row, what).or_else(|| prior(path, sheet, row, what))
        };
        merge_folder_with_choices(&dump, Path::new(mods), &out, first_wins, false, dll_dir.as_deref().map(Path::new), &choose, &updates)
    };
    let mut grouped = Vec::new();
    if !groups.is_empty() {
        let base = match preview(&[]) { Ok(r) => r, Err(e) => { eprintln!("{e}"); return ExitCode::FAILURE; } };
        let options = fateloom::explain::table_questions(&dump, &base, language, &preview);
        for (i, name) in groups {
            let Some(pick) = options.get(i).and_then(|q| q.question.options.iter().chain(&q.extra).find(|o| o.name == name)) else {
                eprintln!("No group choice fits '{}={name}'. Check the current preview.", i + 1);
                return ExitCode::FAILURE;
            };
            if pick.apply.iter().any(|p| explicit(&p.path, &p.sheet, &p.row, &p.what).is_some_and(|v| v != p.choice)) {
                eprintln!("Group {} disagrees with an individual --pick. Nothing was changed.", i + 1);
                return ExitCode::FAILURE;
            }
            grouped.extend_from_slice(&pick.apply);
        }
        if !preview(&grouped).is_ok_and(|r| fateloom::explain::table_winners(&r, &grouped)) {
            eprintln!("These choices can't all be used together. Nothing was changed.");
            return ExitCode::FAILURE;
        }
    }
    let selected = fateloom::folder::pick_lookup(&grouped);
    let choose = |path: &str, sheet: &str, row: &str, what: &str| {
        selected(path, sheet, row, what)
            .or_else(|| prior(path, sheet, row, what))
    };
    let rep = match fateloom::version::output::with_priority(Path::new(mods), &out, write, &dump, Some(&updates), |d| {
        merge_folder_with_choices(d, Path::new(mods), &out, first_wins, write, dll_dir.as_deref().map(Path::new), &choose, &updates)
    }) {
        Ok(r) => r,
        Err(e) => {
            for line in e.lines().filter(|l| !shown.iter().any(|n| n == l)) { eprintln!("{line}"); }
            return ExitCode::FAILURE;
        }
    };
    println!("{} mods with RomFS files; {} changed files or clashes", rep.mods.len(), rep.files.len());
    let again = |p: &[fateloom::folder::SavedPick]| {
        let mut delta = grouped.clone();
        delta.extend_from_slice(p);
        preview(&delta)
    };
    let summary = fateloom::explain::table_report(&dump, &rep, language, &again);
    for w in &summary.look_warnings { println!("  note: {w}"); }
    for n in &summary.notes {
        if !shown.contains(n) { println!("  note: {n}") }
    }
    if summary.look_details.len() > fateloom::order::looks::FEW {
        if details {
            println!("  looks, for every pair of mods:");
            for n in &summary.look_details { println!("    {n}"); }
        } else {
            println!("  note: use --details to see which characters and classes that is about");
        }
    }
    for (m, f) in &rep.older {
        // texts and layouts can be hundreds of files, and a note counts them
        if details || fateloom::assets::kind(f).is_none() {
            println!("  {m}'s {f} was made from the other game version: only its own changes are used");
        }
    }
    for (m, f, why) in &rep.kept_live {
        println!("  {m}'s edit of {f} is left to the game: {why}");
    }
    for f in &rep.files {
        match &f.outcome {
            Outcome::Merged { conflicts } => {
                if details { println!("  merged {} ({}), {} individual choices", f.path, f.mods.join(" + "), conflicts.len()); }
            }
            Outcome::Removed { by } => println!("  removed {}: {} takes it out of the game, so the other mods' copies don't count ({})", f.path, by.join(", "), f.mods.join(", ")),
            Outcome::WholeFile { why, used } => println!("  not merged {} ({}): {why}; the game uses {used}'s", f.path, f.mods.join(", ")),
        }
    }
    let questions = summary.questions;
    for (i, q) in questions.iter().enumerate() {
        for (j,line) in q.question.lines(details).iter().enumerate() {
            if j == 0 { println!("  {}. {line}", i + 1); } else { println!("    {line}"); }
        }
        if details {
            for opt in &q.extra { println!("    {} — {} (--group \"{}={}\")",opt.name,opt.effect,i+1,opt.name); }
        }
    }
    if !questions.is_empty() { println!("  Choose with --group \"number=mod name\". Use --details for individual changes."); }
    if show_changes {
        for (path, changes) in &rep.changes {
            for c in changes {
                println!("  {}|{}|{}|{}={}", path, c.sheet, c.row, c.what, c.by);
            }
        }
    }
    for w in &rep.written {
        println!("  wrote {}", w.display());
    }
    ExitCode::SUCCESS
}

/// `refresh <dump romfs> <mods folder> [--exe <ObeliskChamber.exe>] [--capture-to <folder>] [--run-in <game folder>] [--out <name>] [--last-wins]`
fn refresh_cmd(args: &[String]) -> ExitCode {
    use fateloom::folder::{refresh, Dump, Refresh};
    let (dump, mods) = (Path::new(&args[0]), Path::new(&args[1]));
    let (mut exe, mut cap, mut out, mut first_wins) = (None::<PathBuf>, None::<PathBuf>, None::<String>, true);
    let mut patch: Option<PathBuf> = None;
    let mut older: Option<PathBuf> = None;
    let mut run_in: Option<PathBuf> = None;
    // whether the player named the mod priority; without it the merged mod that is there says which it was made for
    let mut said = false;
    let mut i = 2;
    while i < args.len() {
        let (k, v) = (args[i].as_str(), args.get(i + 1));
        let step = match (k, v) {
            ("--last-wins", _) => { first_wins = false; said = true; 1 }
            ("--first-wins", _) => { first_wins = true; said = true; 1 }
            ("--exe", Some(v)) => { exe = Some(PathBuf::from(v)); 2 }
            ("--capture-to", Some(v)) => { cap = Some(PathBuf::from(v)); 2 }
            ("--run-in", Some(v)) => { run_in = Some(PathBuf::from(v)); 2 }
            ("--older", Some(v)) => { older = Some(PathBuf::from(v)); 2 }
            ("--patch", Some(v)) => { patch = Some(PathBuf::from(v)); 2 }
            ("--out", Some(v)) => { out = Some(v.clone()); 2 }
            _ => 0,
        };
        if step == 0 {
            eprintln!("usage: fateloom-cli refresh <dump romfs> <mods folder> [--exe <ObeliskChamber.exe>] [--capture-to <folder>] [--run-in <game folder>] [--out <name>] [--first-wins | --last-wins] [--patch <update romfs>] [--older <romfs before the update>]");
            return ExitCode::from(2);
        }
        i += step;
    }
    if fateloom::host::kind() != fateloom::host::Kind::ObeliskChamber {
        first_wins = !fateloom::host::last_wins();
        said = true;
    }
    if !said && out.is_none() {
        let previous = fateloom::folder::previous_output(mods, "00-Merged");
        first_wins = !previous.ends_with("zz-Merged") && !std::fs::read_to_string(previous.join(fateloom::folder::INPUTS))
            .is_ok_and(|t| t.lines().any(|l| l == "order\tlast"));
        said = true;
    }
    let out = out.unwrap_or_else(|| if first_wins { "00-Merged".into() } else { "zz-Merged".into() });
    let dump = Dump { older, ..Dump::new(dump, patch.as_deref()) };
    if let Err(e) = fateloom::version::Game::read(Some(&dump), None).check() {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    let run_in = run_in.or_else(|| exe.as_ref().and_then(|e| e.parent().map(Path::to_path_buf)));
    if let Some(run) = run_in.as_deref().or_else(|| fateloom::version::originals::beside(mods)) {
        if let Err(e) = fateloom::version::originals::check_runtime(&dump, run) {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    }
    let cap = cap.unwrap_or_else(|| mods.parent().unwrap_or(Path::new(".")).join("mod_edits_capture"));
    // the capture runs in the game's folder (its ini names the mods and RomFS): the exe's own folder unless --run-in says otherwise
    let run_in = run_in.unwrap_or_else(|| PathBuf::from("."));
    match fateloom::version::output::with_priority(mods, &out, said, &dump, None, |d| {
        refresh(d, mods, &out, first_wins, exe.as_deref().map(|e| (e, run_in.as_path())), &cap)
    }) {
        Ok(Refresh::NoMerge) => println!("no merged mod ({out}): nothing to do"),
        Ok(Refresh::UpToDate) => println!("{out} is up to date"),
        Ok(Refresh::Remade { why, captured, capture_failed, report }) => {
            println!("{out} made again: {why}{}", if captured { " (code mods' edits captured)" } else { "" });
            if let Some(e) = capture_failed {
                println!("  code mods' edits not captured ({e}): merged from the data mods; the game runs the code mods' edits itself");
            }
            for n in &report.notes { println!("  note: {n}") }
            for (m, f) in report.older.iter().filter(|(_, f)| fateloom::assets::kind(f).is_none()) { println!("  Updated {m}'s {f} for 1.2.0.") }
            for (m, f, why) in &report.kept_live {
                println!("  {m}'s edit of {f} is left to the game: {why}");
            }
            for f in &report.files {
                println!("  {} ({})", f.path, f.mods.join(" + "));
                if let fateloom::folder::Outcome::Merged { conflicts } = &f.outcome {
                    for c in conflicts { show_choice(&f.path, c); }
                }
            }
        }
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

/// Started with no arguments (a double-click in Explorer): a short help screen that waits for Enter, so the window does not
/// close before it can be read.
fn help_and_wait() -> ExitCode {
    println!("Fateloom command line - mod merger for Fire Emblem: Fortune's Weave mods");
    println!();
    println!("For the window version, open Fateloom.exe. This one runs from a terminal: open one in this folder");
    println!("(in Explorer: type cmd in the address bar and press Enter) and run one of:");
    println!();
    println!("  fateloom-cli versions <mods folder> --romfs <game romfs folder> [--patch <update romfs>]");
    println!("      check game and mod versions before merging");
    println!("  fateloom-cli code <mods folder> [--game-code <main>] [--dll-report <run log>] [--details]");
    println!("      what every code mod hooks or patches, and where mods clash");
    println!("  fateloom-cli hooks <mods folder> --remove");
    println!("      removes the hook helper of older versions. One DLL mod in the window takes its place");
    println!("  fateloom-cli merge-folder <game romfs folder> <mods folder> --dry-run [--language USen] [--details]");
    println!("      preview every changed table, even from one mod. A refused table stops the entire write.");
    println!("  fateloom-cli merge-folder <game romfs folder> <mods folder> [--patch <update romfs> --update-mod <name>]");
    println!("      write every changed table to one winning folder. Your original mods stay installed.");
    println!("      --show-changes lists edits. Use --pick \"file|sheet|row|column=mod\" or choose Game value.");
    println!("      --all \"mod folder\" picks that mod where offered. Other choices stay saved.");
    println!("      For an unclear list the winning mod supplies the whole list unless you pick another copy.");
    println!("      --for-my-version <name> overrides a version guess from rows, texts or layouts. --auto-version <name> clears that choice or an update.");
    println!("  fateloom-cli refresh <game romfs folder> <mods folder> [--exe <ObeliskChamber.exe>]");
    println!("      makes 00-Merged again after you change your mods");
    println!();
    println!("Add --plays-on yuzu (Eden and its forks), --plays-on fefw-recomp or --plays-on emblemweave when you don't play on ObeliskChamber.");
    println!();
    println!("Example:");
    println!("  fateloom-cli merge-folder \"D:\\dump\\romfs\" \"%APPDATA%\\eden\\load\\<title id>\" --plays-on yuzu --dry-run");
    println!();
    println!("More in README.md beside this program.");
    println!();
    print!("Press Enter to close.");
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return help_and_wait();
    }
    // `--plays-on yuzu|ryujinx|obeliskchamber` anywhere: read the mods folder by that program's rules (default ObeliskChamber)
    if let Some(i) = args.iter().position(|a| a == "--plays-on") {
        let kind = match args.get(i + 1).map(|v| v.to_ascii_lowercase()).as_deref() {
            Some("yuzu" | "eden") => fateloom::host::Kind::YuzuFamily,
            Some("ryujinx") => fateloom::host::Kind::Ryujinx,
            Some("fefw-recomp") => fateloom::host::Kind::FefwRecomp,
            Some("emblemweave") => fateloom::host::Kind::EmblemWeave,
            Some("obeliskchamber") => fateloom::host::Kind::ObeliskChamber,
            _ => {
                eprintln!("--plays-on takes yuzu, fefw-recomp, emblemweave, ryujinx or obeliskchamber");
                return ExitCode::from(2);
            }
        };
        args.drain(i..i + 2);
        // an emulator's own list of switched-off mods, read for the mods folder the command works on
        let mods = match args.first().map(String::as_str) {
            Some("merge-folder" | "refresh") => args.get(2),
            Some("code" | "versions" | "hooks" | "folders") => args.get(1),
            _ => None,
        };
        match mods {
            Some(m) => {
                let note = fateloom::host::apply(kind, Path::new(m));
                if !note.is_empty() {
                    eprintln!("{note}");
                }
            }
            None => fateloom::host::set(fateloom::host::Host { kind, ..Default::default() }),
        }
    }
    let root_index = match args.first().map(String::as_str) {
        Some("merge-folder" | "refresh") => Some(2),
        Some("code" | "versions" | "hooks" | "folders") => Some(1),
        _ => None,
    };
    // Follow a player-selected junction once, before recovery or scanning.
    // A link inside that folder never grants permission to change its target.
    if let Some(name) = root_index.and_then(|i| args.get_mut(i)) {
        let path = Path::new(name);
        if std::fs::symlink_metadata(path).is_ok_and(|m| fateloom::record::linked(&m)) {
            match path.canonicalize() {
                Ok(p) => *name = p.to_string_lossy().into_owned(),
                Err(e) => { eprintln!("Check the linked mods folder {}. {e}",path.display()); return ExitCode::FAILURE; }
            }
        }
    }
    let root = root_index.and_then(|i|args.get(i));
    if let Some(root) = root {
        if !Path::new(root).is_dir() {
            eprintln!("Can't find the mods folder at {root}. Check the path.");
            return ExitCode::FAILURE;
        }
        match fateloom::own::recover(Path::new(root)) {
            Ok(notes) => for note in notes { eprintln!("{note}"); },
            Err(e) => { eprintln!("{e}"); return ExitCode::FAILURE; }
        }
    }
    let result = match args.first().map(String::as_str) {
        Some("folders") if args.len() >= 2 => folders(&args[1..]),
        Some("info") if args.len() > 1 => info(&args[1..]),
        Some("roundtrip") if args.len() == 2 => roundtrip(&args[1]),
        Some("relayout") if args.len() == 2 => relayout(&args[1]),
        Some("sheets") if args.len() == 2 => sheets_cmd(&args[1]),
        Some("merge") if args.len() >= 4 => merge_cmd(&args[1..]),
        Some("relayout-one") if args.len() == 3 => relayout_one(&args[1], &args[2]),
        Some("refresh") if args.len() >= 3 => refresh_cmd(&args[1..]),
        Some("merge-folder") if args.len() >= 3 => merge_folder_cmd(&args[1..]),
        Some("code" | "versions") if args.len() >= 2 => code_cmd(&args[1..], args[0] == "versions"),
        Some("hooks") if args.len() >= 2 => hooks_cmd(&args[1..]),
        Some("compare") if args.len() > 2 => compare_cmd(&args[1], &args[2..]),
        _ => {
            eprintln!("usage: fateloom-cli info <table.bin>... | roundtrip <folder> | relayout <folder> | compare <dump.bin> <mod.bin>... | sheets <table.bin> | merge <dump.bin> <out.bin> <mod.bin>... [--pick <sheet>|<row>|<column>=<mod.bin>]... | relayout-one <in.bin> <out.bin> | versions <mods folder> [--romfs <romfs>] [--patch <update romfs>] [--game-code <main>] | code <mods folder> [--main <build id>] [--functions <file>] | hooks <mods folder> [--remove | --first <kind>|<address>=<mod>/<DLL>] | merge-folder <dump romfs> <mods folder> [--out <name>] [--game <install folder>] [--last-wins] [--dry-run] [--show-changes] [--patch <update romfs>] [--older <romfs before the update>] [--update-mod <name> | --for-my-version <name> | --auto-version <name> | --no-update-mod <name>]... [--dll-edits <capture folder>] [--all <mod>] [--pick <file>|<sheet>|<row>|<column>=<mod>]... | refresh <dump romfs> <mods folder> [--exe <exe>] [--capture-to <folder>]");
            ExitCode::from(2)
        }
    };
    if result == ExitCode::FAILURE && (matches!(args[0].as_str(), "merge-folder" | "refresh") || args.iter().any(|a| a == "--resolve")) {
        if let Some(root) = root {
            for msg in fateloom::own::after_refusal(Path::new(root)) { eprintln!("{msg}"); }
        }
    }
    if let Some(root) = root.filter(|r| !fateloom::own::busy(Path::new(r))) {
        for msg in fateloom::own::saved_files(Path::new(root)) {
            eprintln!("{msg}");
        }
    }
    result
}

fn folders(args: &[String]) -> ExitCode {
    let root = Path::new(&args[0]);
    let mut first = !fateloom::host::last_wins();
    let mut dump = None;
    let mut opts = args[1..].iter();
    while let Some(opt) = opts.next() {
        match opt.as_str() {
            "--last-wins" => first = false,
            "--romfs" => if let Some(dir) = opts.next() {
                dump = Some(fateloom::folder::Dump::one(Path::new(dir)));
            } else { return ExitCode::from(2) },
            "--undo-code" | "--undo-tables" if args.len() == 3 && args[1..].contains(&"--undo-code".to_string()) && args[1..].contains(&"--undo-tables".to_string()) => {
                let code=folders(&[args[0].clone(),"--undo-code".into()]);
                if code != ExitCode::SUCCESS {return code;}
                return folders(&[args[0].clone(),"--undo-tables".into()]);
            }
            "--undo-code" if args.len() == 2 => return match fateloom::codefix::remove_with_notes(root) {
                Ok((done,notes)) => {
                    println!("{}", if done { format!("Removed the code copies. {}", fateloom::host::after_code_change()) } else { "No recorded code copies found.".into() });
                    for note in notes {println!("{note}");}
                    ExitCode::SUCCESS
                },
                Err(e) => { eprintln!("{e}"); ExitCode::FAILURE }
            },
            "--undo-tables" if args.len() == 2 => return match fateloom::own::remove_tables(root) {
                Ok(done) => { println!("{}", if done { "Removed the table merge." } else { "No merged tables found." }); ExitCode::SUCCESS },
                Err(e) => { eprintln!("{e}"); ExitCode::FAILURE }
            },
            _ => { eprintln!("usage: fateloom-cli folders <mods folder> [--romfs <game files>] [--last-wins] | --undo-tables | --undo-code"); return ExitCode::from(2); }
        }
    }
    let name = if first { "00-Merged" } else { "zz-Merged" };
    match fateloom::own::inspect(root, name, first, dump.as_ref()) {
        Ok(rows) => {
            match fateloom::own::switched_off(root) {
                Ok(notes) => {
                    if rows.is_empty() && notes.is_empty() { println!("No Fateloom folders found."); }
                    for note in notes { println!("{note}"); }
                }
                Err(e) => eprintln!("{e}"),
            }
            for row in rows {
                println!("{}   {}   {}", row.folder.dir.display(), if row.folder.off { "off" } else { "on" }, row.issues.join(" "));
            }
            ExitCode::SUCCESS
        }
        Err(e) => { eprintln!("{e}"); ExitCode::FAILURE }
    }
}

#[cfg(test)]
mod version_tests {
    use super::*;
    use fateloom::host::{self, Host, Kind};
    use std::fs;

    static HOST: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn combined_undo_checks_code_before_removing_tables() {
        let base=std::env::temp_dir().join(format!("combined-undo-{}", std::process::id()));
        let root=base.join("mods");
        let code=root.join("00-Fateloom code");
        let tables=root.join("00-Merged");
        std::fs::create_dir_all(&tables).unwrap();
        std::fs::create_dir_all(&code).unwrap();
        std::fs::write(tables.join("merged_by_obelisk_modmerge.txt"),"tables").unwrap();
        std::fs::write(code.join("fateloom_code.txt"),"Made by Fateloom: copies\n").unwrap();
        std::fs::write(code.join("mine"),"keep").unwrap();
        let args=[root.to_string_lossy().into_owned(),"--undo-tables".into(),"--undo-code".into()];
        assert_eq!(super::folders(&args),std::process::ExitCode::FAILURE);
        assert!(tables.is_dir());
        std::fs::remove_file(code.join("mine")).unwrap();
        assert_eq!(super::folders(&args),std::process::ExitCode::SUCCESS);
        assert!(!tables.exists() && !code.exists());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn row_keys_can_end_in_pipes() {
        for row in ["K|", "K||", "K|||"] {
            assert_eq!(pick_key(&format!("sheet|{row}|cost")).unwrap().1, row);
        }
    }

    #[test]
    fn shows_each_choice_and_keeps_picks_outside_bulk_mod() {
        let _host = HOST.lock().unwrap();
        use fateloom::folder::{read_picks, MARKER};
        use fateloom::sheet::{Body, Col, Row, Sheet, Sheets, Val};
        let root = std::env::temp_dir().join(format!("table_cli_{}", std::process::id()));
        let (mods, game) = (root.join("mods"), root.join("game"));
        let table = |v| Sheets { extra: [0; 16], sheets: vec![Sheet {
            name: "cost".into(), date: 0x20251201, kind: 1, row_size: 40, d30: 0, d34: 0, d38: 0,
            cols: vec![Col { name: Some("price".into()), type_name: Some("u8".into()), flags: 0, size: 1, off: 32 }],
            body: Body::Rows(vec![Row { key: Some("K".into()), labelled: true, f12: 0, f14: 1, line: 8,
                gaps: vec![0; 7], cells: vec![Val::Bytes(vec![v])] }]),
        }] }.write().unwrap().write();
        for (name, path, value) in [("", "X", 1), ("", "Y", 1), ("A", "X", 2), ("B", "X", 3), ("A", "Y", 4), ("C", "Y", 5)] {
            let dir = if name.is_empty() { game.clone() } else { mods.join(name).join("romfs") }.join("GameData");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("{path}.bin")), table(value)).unwrap();
        }
        let run = |name: &str| merge_folder_cmd(&[game.display().to_string(), mods.display().to_string(),
            "--out".into(), "00-Merged".into(), "--all".into(), name.into()]);
        let out = mods.join("00-Merged");
        let unmapped = [game.display().to_string(), mods.display().to_string(), "--pick".into(),
            "GameData/X.bin|cost|missing|price=B".into()];
        assert_eq!(merge_folder_cmd(&unmapped), ExitCode::FAILURE);
        assert_eq!(run("Missing"), ExitCode::FAILURE);
        assert!(!out.join(MARKER).exists());
        assert_eq!(run("B"), ExitCode::SUCCESS);
        assert_eq!(run("C"), ExitCode::SUCCESS);
        let picks = read_picks(&out);
        assert_eq!(picks.iter().map(|p| p.choice.as_str()).collect::<Vec<_>>(), ["B", "C"]);
        let preview = fateloom::folder::merge_folder(&fateloom::folder::Dump::one(&game), &mods,
            "00-Merged", true, false, None, &|_,_,_,_| None).unwrap();
        let fateloom::folder::Outcome::Merged { conflicts } = &preview.files[0].outcome else { panic!() };
        assert_eq!(options(&conflicts[0]), "A = 2 / B = 3 / Game value = 1");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unsupported_game_stops_before_adopting_or_writing() {
        let _host = HOST.lock().unwrap();
        let root = std::env::temp_dir().join(format!("fateloom_cli_version_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mods = root.join("mods");
        let before = mods.join("00-Merged");
        let dump = root.join("romfs");
        for p in [&dump, &before, &root.join("exefs")] { fs::create_dir_all(p).unwrap() }
        fs::write(before.join(fateloom::folder::MARKER), b"keep this").unwrap();
        let mut main = vec![0; 0x100];
        main[..4].copy_from_slice(b"NSO0");
        // Version 1.2.0 from ObeliskChamber recomp/games/fefw/config.py:21.
        let id = "bde67cf40e0fe77113188f3aa9d01dd545c6b536";
        for i in (0..id.len()).step_by(2) {
            main[0x40 + i / 2] = u8::from_str_radix(&id[i..i+2], 16).unwrap();
        }
        fs::write(root.join("exefs/main"), &main).unwrap();
        let tables = [dump.display().to_string(), mods.display().to_string()];
        let code = [mods.display().to_string(), "--main".into(), id.into(), "--resolve".into()];
        for kind in [Kind::FefwRecomp, Kind::EmblemWeave] {
            host::set(Host { kind, ..Default::default() });
            assert_eq!(merge_folder_cmd(&tables), ExitCode::FAILURE);
            assert_eq!(refresh_cmd(&tables), ExitCode::FAILURE);
            assert_eq!(code_cmd(&code, false), ExitCode::FAILURE);
            assert_eq!(fs::read_dir(&mods).unwrap().count(), 1);
            assert_eq!(fs::read(before.join(fateloom::folder::MARKER)).unwrap(), b"keep this");
        }
        host::set(Host::default());
        let mut args = tables.to_vec();
        args.extend(["--last-wins".into(), "--update-mod".into(), "Typo".into()]);
        assert_eq!(merge_folder_cmd(&args), ExitCode::FAILURE);
        assert!(!before.join(fateloom::folder::INPUTS).exists());
        let marker = mods.join(fateloom::codefix::FOLDER).join(fateloom::codefix::MARKER);
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        fs::write(&marker, "picked").unwrap();
        assert_eq!(code_cmd(&code, false), ExitCode::FAILURE);
        assert_eq!(fs::read(&marker).unwrap(), b"picked");
        host::set(Host { kind: Kind::YuzuFamily, ..Default::default() });
        let patch = mods.join("Mixed/exefs");
        fs::create_dir_all(&patch).unwrap();
        fs::write(patch.join("main"), &main).unwrap();
        fs::write(patch.join("subsdk9"), b"example").unwrap();
        let base = "DB93B0125F4850601D61C3EDDE012F8EB2ECFE77";
        fs::write(patch.join(format!("{base}.ips")), b"PATCHEOF").unwrap();
        let scan = fateloom::version::inspect(&mods, None, Some(base), "00-Merged", &Default::default()).unwrap();
        let warning = scan.mods["Mixed"].warning.as_ref().unwrap();
        assert!(warning.contains("whole code file") && warning.contains("subsdk9") && warning.contains("matching code patch"));
        host::set(Host::default());
        assert_eq!(fs::read(before.join(fateloom::folder::MARKER)).unwrap(), b"keep this");
        fs::remove_dir_all(root).unwrap();
    }
}
