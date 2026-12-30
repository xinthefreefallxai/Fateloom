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
                let mut it = place.splitn(3, '|');
                Some((it.next()?.to_string(), it.next()?.to_string(), it.next()?.to_string(), who.to_string()))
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
    let (merged, conflicts) = match fateloom::merge::merge_tables(&t0, &named, &choose) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("not merged: {e}");
            return ExitCode::FAILURE;
        }
    };
    for c in &conflicts {
        println!("  {}{}|{}|{}: {} -> {}", if c.picked { "" } else { "CONFLICT " }, c.sheet, c.row, c.what, c.options.join(" / "), c.chosen);
    }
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
fn print_fixes(s: &fateloom::code::Scan, root: &Path, plan: &fateloom::codefix::Plan, game: Option<&fateloom::codefix::Original>, write: bool) -> Result<fateloom::codefix::State, String> {
    use fateloom::codefix::{self, State, Winner, FOLDER, LAST};
    for (m, why) in &plan.odd {
        println!("  {m} can't be compared with other mods: {why}");
    }
    for f in &plan.fixes {
        if let Some(m) = f.moved.as_ref().filter(|m| m.same) {
            println!("  {} and {} both add the same code at 0x{:x}: {}'s copy leaves that to {}", m.with, f.mod_name, m.from, f.mod_name, m.with);
        } else if let Some(m) = f.moved.as_ref().filter(|m| m.from == m.to) {
            println!("  {} and {} both add code at the same place: {}'s stays at 0x{:x}", m.with, f.mod_name, f.mod_name, m.from);
        } else if let Some(m) = &f.moved {
            println!("  {} and {} both add code at the same place: {}'s moves from 0x{:x} to 0x{:x}", m.with, f.mod_name, f.mod_name, m.from, m.to);
        }
        for (a, x) in &f.spots {
            let hooks = x.hooks.iter().cloned().collect::<Vec<_>>().join(", ");
            println!("  0x{a:x}: {} patches what {hooks} hooks", f.mod_name);
            let v = codefix::view(s, f, *a, game);
            for (at, own, now) in &v.lines {
                println!("    {}0x{at:x}  {:<34}{}", if at == a { "> " } else { "  " }, own.as_deref().unwrap_or("?"), now.as_ref().map(|n| format!("{}: {n}", f.mod_name)).unwrap_or_default());
            }
            for (at, t) in &v.added {
                println!("      0x{at:x}  added by {}: {t}", f.mod_name);
            }
            for t in s.sites.iter().filter(|t| t.addr == *a && x.hooks.contains(&t.mod_name)) {
                println!("    {} hooks it ({}): {}", t.mod_name, t.kind, if t.note.is_empty() { "the mod does not say what for" } else { &t.note });
            }
            for (name, w, why) in [(&hooks, Winner::Hook, &x.no_hook), (&f.mod_name, Winner::Patch, &x.no_patch)] {
                println!("    {} {name}{}", if x.winner == Some(w) { "wins:" } else { "or:  " }, why.as_ref().map(|t| format!(" (not possible: {t})")).unwrap_or_default());
            }
        }
        if f.joined {
            println!("  {}: two of its patch files both add code, which stops Set up: the copy has them in one", f.mod_name);
        }
        if !f.lost.is_empty() {
            println!("  {}: gives way to other mods at {} byte(s)", f.mod_name, f.lost.len());
        }
        if let Some(why) = &f.blocked {
            println!("  {}: can't be fixed: {why}", f.mod_name);
        } else if f.nothing_left {
            println!("  {}: changes nothing else, so nothing needs a copy", f.mod_name);
        }
    }
    if let Some(why) = &plan.unseen {
        println!("  overlapping patches were not compared: {why}");
    }
    for c in &plan.clashes {
        println!("  0x{:x}: {} change the same {}", c.at, c.mods.join(" and "), if c.code { "piece of code" } else { "data" });
        for (a, own, by) in &c.lines {
            println!("    0x{a:x}  game: {}", own.as_deref().unwrap_or("?"));
            for (m, t) in c.mods.iter().zip(by).filter(|(_, t)| t.is_some() && *t != own) {
                println!("      {m}: {}", t.as_deref().unwrap_or(""));
            }
        }
        if c.more > 0 {
            println!("    and {} more", c.more);
        }
        match &c.winner {
            Some(w) => println!("    wins: {w}{}", if c.pick.is_none() { " (not picked)" } else { "" }),
            None if !fateloom::host::last_patch_counts() => println!("    no pick: the game can't be built until one is picked"),
            None => println!("    no pick: {} comes last and counts{}", c.mods.last().unwrap(), if c.mixed { ", with parts of the others left around it" } else { "" }),
        }
        for (m, why) in &c.no {
            println!("    {m} can't win: {why}");
        }
    }
    let was = codefix::state(s, root, plan)?;
    if write && matches!(was, State::Needed | State::Outdated) {
        let now = codefix::write(s, root, plan)?;
        println!("  {}", if now == State::Current { format!("wrote Fateloom's copies ({FOLDER}, {LAST}). {}", fateloom::host::after_code_change()) } else { format!("removed Fateloom's copies: nothing needs them any more. {}", fateloom::host::after_code_change()) });
        return Ok(now);
    }
    match was {
        State::None => {}
        State::Current => println!("  Fateloom's copies are up to date"),
        State::Needed => println!("  pass --resolve to write the copies that let both mods run"),
        State::Outdated => println!("  Fateloom's copies no longer fit your mods or picks: pass --resolve to update them"),
    }
    Ok(was)
}

/// The hooks against the code the game will run.
fn print_hook_check(s: &fateloom::code::Scan, main: Option<&std::path::Path>, dir: Option<&std::path::Path>, others: &[std::path::PathBuf], fixed: &[fateloom::codefix::Fix]) -> Result<(), String> {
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
    println!("hooks against the game's code ({}): {fine} of {} fine", path.display(), all.len());
    for n in notes {
        println!("  note: {n}");
    }
    for c in &all {
        let what = match &c.verdict {
            Verdict::Fine => continue,
            Verdict::Changed(by) if by.iter().all(|m| fixed.iter().any(|f| f.mod_name == *m && f.blocked.is_none() && f.spots.contains_key(&c.addr))) => {
                let patch = fixed.iter().any(|f| by.contains(&f.mod_name) && f.spots.get(&c.addr).is_some_and(|x| x.winner == Some(fateloom::codefix::Winner::Patch)));
                if patch { format!("settled: {} wins here, so this hook never runs", by.join(" and ")) } else { format!("settled: this hook wins over {}", by.join(" and ")) }
            }
            Verdict::Changed(by) => format!("review: {0} changes the instruction it hooks; {1}", by.join(" and "), fateloom::host::on_patched_hook(&by.join(" and "))),
            Verdict::Moved(to) => format!("for another game version; the same place here is 0x{to:x}"),
            Verdict::Gone => "review: no place in this code is clearly the same".into(),
            Verdict::OtherVersion => "for another game version (pass that version's main with --other-code to look for the place)".into(),
        };
        println!("  {} 0x{:x} ({}): {what}", c.kind, c.addr, c.at);
    }
    Ok(())
}

/// `code <mods folder> [--main <build id>] [--functions <file>] [--game <folder>] [--our-sites <file>] [--game-code <main>]
/// [--other-code <main of another version>]... [--win <mod>@0x<address>[=hook|patch]]... [--resolve]`: code conflicts between
/// the installed mods. The game program's own hook places come from --our-sites, else from the install --game names.
fn code_cmd(args: &[String]) -> ExitCode {
    use fateloom::code::{build_of_mods, find_game_sites, read_game_sites, kind_words, norm_build, read_function_starts, report, scan};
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
            ("--main", Some(b)) => main_build = norm_build(b),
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
            ("--win", Some(p)) => {
                use fateloom::codefix::Winner;
                let read = |p: &str| {
                    let (name, at) = p.rsplit_once('@')?;
                    let (addr, who) = at.split_once('=').unwrap_or((at, ""));
                    let addr = u64::from_str_radix(addr.strip_prefix("0x")?, 16).ok()?;
                    let mut one = fateloom::codefix::Picks::default();
                    match who {
                        "hook" => one.spots.insert((name.into(), addr), Winner::Hook).is_none(),
                        "patch" => one.spots.insert((name.into(), addr), Winner::Patch).is_none(),
                        "" => one.clashes.insert(addr, (addr + 4, name.into())).is_none(),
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
                eprintln!("usage: fateloom-cli code <mods folder> [--main <build id>] [--functions <file>] [--game <game folder>] [--our-sites <hook list>] [--dll-edits <capture folder>] [--game-code <main>] [--other-code <main of another game version>]... [--win <mod>@0x<address>=hook|patch]... [--resolve]");
                return ExitCode::from(2);
            }
        }
        i += 2;
    }
    let s = scan(Path::new(&args[0]));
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
    let root = Path::new(&args[0]);
    let mut places: Vec<std::path::PathBuf> = game_code.iter().cloned().collect();
    places.extend(fateloom::movehook::own_mains(&[], game.as_deref()));
    // the version the recomp is set up with comes before the one of a file named here
    let set_up = game.as_deref().and_then(fateloom::movehook::running_build).or_else(|| game_code.as_deref().and_then(fateloom::movehook::Code::build_of));
    let own_code = fateloom::codefix::Original::find(&places, set_up.as_deref(), &s, root);
    let mut picks = fateloom::codefix::saved_picks(root);
    picks.extend(&new_picks);
    let plan = fateloom::codefix::plan(&s, root, &ours, main_build.as_deref(), own_code.as_ref(), &picks);
    let lost = picks.clashes.iter().filter(|(a, (end, m))| !m.is_empty() && !plan.clashes.iter().any(|c| c.meets(**a, *end) && c.mods.contains(m))).map(|(a, (_, m))| (m, a));
    if let Some((m, a)) = picks.spots.keys().map(|(m, a)| (m, a)).filter(|(m, a)| !plan.fixes.iter().any(|f| f.mod_name == **m && f.spots.contains_key(a))).chain(lost).next() {
        println!("  note: the pick for {m} at 0x{a:x} fits no clash here");
    }
    let r = report(&s, main_build.as_deref(), &funcs, &ours);
    println!("mods with code: {}", r.code_mods.len());
    for m in &r.code_mods {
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
        if !m.about.is_empty() {
            println!("    about: {}", m.about);
        }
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
        for h in &m.hooks {
            let f = h.function.map(|f| format!(" in f_{f:x}")).unwrap_or_default();
            let place = match h.place.as_str() {
                "built-in" => " (a place the game program provides)",
                "another mod's" => " (a place another mod adds)",
                "unknown" => " (no hook place is known at this address: the hook would not run)",
                "not checked" => " (not one of the mod's own places; not checked against the game program's, see the note above)",
                _ => "",
            };
            println!("    {} 0x{:x}{f}{place}: {}", h.kind, h.addr, if h.kind == "hook" { "kind not known" } else { kind_words(&h.kind) });
            println!("      what it does: {}", if h.note.is_empty() { "the mod does not say (no hooks.txt line, no comment in its .sites file)" } else { &h.note });
            if let Some((a, what)) = &h.ours_in_function {
                println!("      the game program hooks {} too (0x{a:x}): {}", if *a == h.addr { "this instruction" } else { "this function" }, if what.is_empty() { "no comment" } else { what });
            }
        }
    }
    println!("same bytes patched by two mods: {}", r.byte_clashes.len());
    for c in &r.byte_clashes {
        let end = if fateloom::host::last_patch_counts() { format!("{} wins", c.later.0) } else { "the game can't be built while they differ".into() };
        println!("  {} bytes from offset 0x{:x}: {} ({}) then {} ({}) - {end}", c.bytes, c.at, c.first.0, c.first.1, c.later.0, c.later.1);
    }
    println!("places two or more mods hook: {}", r.shared_sites.len());
    for x in &r.shared_sites {
        let by: Vec<String> = x.by.iter().map(|(m, k, at)| format!("{m} {k} ({at})")).collect();
        println!("  0x{:x}: {}", x.addr, by.join(", "));
        println!("    {}", if x.by.iter().all(|(_, k, _)| k == "inline") { "every mod's hook runs, in the order the mods load" } else { "the hooks run in the order the mods load; the first that says it handled the call stops the ones after it" });
    }
    println!("patches over another mod's hook site: {}", r.patches_over_sites.len());
    for x in &r.patches_over_sites {
        println!("  0x{:x}: {} ({}) patches {}'s site ({})", x.addr, x.patch.0, x.patch.1, x.site.0, x.site.1);
    }
    let fixed = match print_fixes(&s, root, &plan, own_code.as_ref(), resolve) {
        Ok(state) => state == fateloom::codefix::State::Current,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    if fateloom::host::loads_code_mods() && !s.sites.is_empty() {
        if let Err(e) = print_hook_check(&s, game_code.as_deref(), game.as_deref(), &other_code, if fixed { &plan.fixes } else { &[] }) {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    }
    if funcs.is_empty() {
        println!("functions changed by several mods: not checked (pass --functions <funcs.h or list>)");
    } else {
        println!("functions changed or hooked by several mods: {}", r.shared_functions.len());
        for x in &r.shared_functions {
            let by: Vec<String> = x.by.iter().map(|(m, k, at)| format!("{m} {k} ({at})")).collect();
            println!("  f_{:x}: {}", x.start, by.join(", "));
        }
    }
    ExitCode::SUCCESS
}

/// `hooks <mods folder> [--add | --remove | --first <kind>|<address>=<mod>/<DLL> | --all-run <kind>|<address> | --one-runs <kind>|<address>]`
fn hooks_cmd(args: &[String]) -> ExitCode {
    use fateloom::hookmod::{before_it, choose, find, install, is_off, read_first, read_seen, remove, run_both, stable, shipped, Does, Together};
    let mods = Path::new(&args[0]);
    let done = match args.get(1).map(String::as_str) {
        None => Ok(()),
        Some("--add") if args.len() == 2 => shipped().and_then(|d| install(mods, &d)).map(|d| println!("added {}", d.display())),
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
            let dir = find(mods).ok_or("the hook helper is not in this mods folder (add it with --add)")?;
            let (at, who) = args[2].split_once('=').ok_or("--first takes <kind>|<address>=<mod>/<DLL>")?;
            let seen = read_seen(&dir);
            let p = seen.iter().find(|p| format!("{}|0x{:x}", p.kind, p.addr) == at.to_ascii_lowercase()).ok_or("no such shared place (run without --first for the list)")?;
            if !p.who.iter().any(|(w, d)| w == who && *d == Does::TakesOver) {
                return Err(format!("{who} replaces nothing there"));
            }
            choose(&dir, p, who)
        })(),
        Some(how @ ("--all-run" | "--one-runs")) if args.len() == 3 => (|| {
            let dir = find(mods).ok_or("the hook helper is not in this mods folder (add it with --add)")?;
            let seen = read_seen(&dir);
            let p = seen.iter().find(|p| p.two_replace() && format!("{}|0x{:x}", p.kind, p.addr) == args[2].to_ascii_lowercase()).ok_or("no two mods replace anything there (run `hooks` alone for the list)")?;
            run_both(&dir, p, how == "--all-run")
        })(),
        _ => {
            eprintln!("usage: fateloom-cli hooks <mods folder> [--add | --remove | --first <kind>|<address>=<mod>/<DLL> | --all-run <kind>|<address> | --one-runs <kind>|<address>]");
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
        println!("The hook helper is not in this mods folder (add it with --add).");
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

/// `merge-folder <dump romfs> <mods folder> [--out <name>] [--last-wins] [--dry-run] [--patch <update romfs>] [--older <romfs before the update>] [--dll-edits <capture folder>] [--all <mod>] [--pick <file>|<sheet>|<row>|<column>=<mod>]...`
fn merge_folder_cmd(args: &[String]) -> ExitCode {
    use fateloom::folder::{merge_folder, Dump, Outcome};
    let (dump, mods) = (&args[0], &args[1]);
    let (mut out, mut first_wins, mut write, mut all) = (None::<String>, true, true, None);
    let mut dll_dir: Option<String> = None;
    let mut patch: Option<String> = None;
    let mut older: Option<PathBuf> = None;
    let mut picks: Vec<(String, String, String, String, String)> = Vec::new();
    let mut i = 2;
    while i < args.len() {
        let (k, v) = (args[i].as_str(), args.get(i + 1));
        let step = match (k, v) {
            ("--last-wins", _) => { first_wins = false; 1 }
            ("--dry-run", _) => { write = false; 1 }
            ("--out", Some(v)) => { out = Some(v.clone()); 2 }
            ("--dll-edits", Some(v)) => { dll_dir = Some(v.clone()); 2 }
            ("--older", Some(v)) => { older = Some(PathBuf::from(v)); 2 }
            ("--patch", Some(v)) => { patch = Some(v.clone()); 2 }
            ("--all", Some(v)) => { all = Some(v.clone()); 2 }
            ("--pick", Some(v)) => {
                let parsed = v.rsplit_once('=').and_then(|(place, who)| {
                    let mut it = place.splitn(4, '|');
                    Some((it.next()?.to_string(), it.next()?.to_string(), it.next()?.to_string(), it.next()?.to_string(), who.to_string()))
                });
                match parsed { Some(p) => { picks.push(p); 2 } None => 0 }
            }
            _ => 0,
        };
        if step == 0 {
            eprintln!("usage: fateloom-cli merge-folder <dump romfs> <mods folder> [--out <name>] [--last-wins] [--dry-run] [--patch <update romfs>] [--older <romfs before the update>] [--dll-edits <capture folder>] [--all <mod>] [--pick <file>|<sheet>|<row>|<column>=<mod>]...");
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
    // a merged mod left under the other name (00-/zz-Merged) would still load beside the new one: take it over
    if write {
        if let Err(e) = fateloom::folder::adopt_other_name(Path::new(mods), &out) {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    }
    // --pick and --all answer first; a conflict they leave open gets the pick the last merge used for it (picks.tsv)
    let saved = fateloom::folder::read_picks(&Path::new(mods).join(&out));
    let choose = |path: &str, sheet: &str, row: &str, what: &str| {
        picks
            .iter()
            .rev()
            .find(|p| p.0.eq_ignore_ascii_case(path) && p.1 == sheet && p.2 == row && p.3 == what)
            .map(|p| p.4.clone())
            .or_else(|| all.clone())
            .or_else(|| saved.iter().rev().find(|p| p.fits(path, sheet, row, what)).map(|p| p.choice.clone()))
    };
    let rep = match merge_folder(&Dump { older, ..Dump::new(Path::new(dump), patch.as_deref().map(Path::new)) }, Path::new(mods), &out, first_wins, write, dll_dir.as_deref().map(Path::new), &choose) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    println!("{} mods with RomFS files; {} files in two or more mods", rep.mods.len(), rep.files.len());
    for n in &rep.notes {
        println!("  note: {n}");
    }
    for (m, f) in &rep.older {
        println!("  {m}'s {f} was made for the game version before the update: only its own changes are used");
    }
    for (m, f, why) in &rep.kept_live {
        println!("  {m}'s edit of {f} is left to the game: {why}");
    }
    for f in &rep.files {
        match &f.outcome {
            Outcome::Merged { conflicts } => {
                println!("  merged {} ({}): {} conflict(s)", f.path, f.mods.join(" + "), conflicts.len());
                for c in conflicts {
                    let how = if c.picked { "picked" } else { "the winning mod's" };
                    println!("    {}|{}|{}|{}: {} -> {} ({how})", f.path, c.sheet, c.row, c.what, c.options.join(" / "), c.chosen);
                }
            }
            Outcome::Removed { by } => println!("  removed {}: {} takes it out of the game, so the other mods' copies don't count ({})", f.path, by.join(", "), f.mods.join(", ")),
            Outcome::WholeFile { why, used } => println!("  not merged {} ({}): {why}; the game uses {used}'s", f.path, f.mods.join(", ")),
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
    if !said && out.is_none() && !mods.join("00-Merged").exists() && mods.join("zz-Merged").join(fateloom::folder::MARKER).is_file() {
        first_wins = false;
    }
    let out = out.unwrap_or_else(|| if first_wins { "00-Merged".into() } else { "zz-Merged".into() });
    if said {
        // the priority was changed since the merge: the merged mod made under the other name is taken over
        if let Err(e) = fateloom::folder::adopt_other_name(mods, &out) {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    }
    let cap = cap.unwrap_or_else(|| mods.parent().unwrap_or(Path::new(".")).join("mod_edits_capture"));
    // the capture runs in the game's folder (its ini names the mods and RomFS): the exe's own folder unless --run-in says otherwise
    let run_in = run_in.or_else(|| exe.as_ref().and_then(|e| e.parent().map(Path::to_path_buf))).unwrap_or_else(|| PathBuf::from("."));
    match refresh(&Dump { older, ..Dump::new(dump, patch.as_deref()) }, mods, &out, first_wins, exe.as_deref().map(|e| (e, run_in.as_path())), &cap) {
        Ok(Refresh::NoMerge) => println!("no merged mod ({out}): nothing to do"),
        Ok(Refresh::UpToDate) => println!("{out} is up to date"),
        Ok(Refresh::Recorded) => println!("{out} was made before merges kept a record: recorded the mods as they are now, not made again"),
        Ok(Refresh::Remade { why, captured, capture_failed, report }) => {
            println!("{out} made again: {why}{}", if captured { " (code mods' edits captured)" } else { "" });
            if let Some(e) = capture_failed {
                println!("  code mods' edits not captured ({e}): merged from the data mods; the game runs the code mods' edits itself");
            }
            for (m, f, why) in &report.kept_live {
                println!("  {m}'s edit of {f} is left to the game: {why}");
            }
            for f in &report.files {
                println!("  {} ({})", f.path, f.mods.join(" + "));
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
    println!("  fateloom-cli code <mods folder>");
    println!("      what every code mod hooks or patches, and where mods clash");
    println!("  fateloom-cli hooks <mods folder> --add");
    println!("      adds the hook helper, so code mods that hook the same place all get their turn (recomps only)");
    println!("  fateloom-cli merge-folder <game romfs folder> <mods folder> --dry-run");
    println!("      which data tables two or more mods change, and how they would merge");
    println!("  fateloom-cli merge-folder <game romfs folder> <mods folder>");
    println!("      writes the merged mod, 00-Merged, into the mods folder (your mods are not changed)");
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
            Some("code" | "hooks") => args.get(1),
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
    match args.first().map(String::as_str) {
        Some("info") if args.len() > 1 => info(&args[1..]),
        Some("roundtrip") if args.len() == 2 => roundtrip(&args[1]),
        Some("relayout") if args.len() == 2 => relayout(&args[1]),
        Some("sheets") if args.len() == 2 => sheets_cmd(&args[1]),
        Some("merge") if args.len() >= 4 => merge_cmd(&args[1..]),
        Some("relayout-one") if args.len() == 3 => relayout_one(&args[1], &args[2]),
        Some("refresh") if args.len() >= 3 => refresh_cmd(&args[1..]),
        Some("merge-folder") if args.len() >= 3 => merge_folder_cmd(&args[1..]),
        Some("code") if args.len() >= 2 => code_cmd(&args[1..]),
        Some("hooks") if args.len() >= 2 => hooks_cmd(&args[1..]),
        Some("compare") if args.len() > 2 => compare_cmd(&args[1], &args[2..]),
        _ => {
            eprintln!("usage: fateloom-cli info <table.bin>... | roundtrip <folder> | relayout <folder> | compare <dump.bin> <mod.bin>... | sheets <table.bin> | merge <dump.bin> <out.bin> <mod.bin>... [--pick <sheet>|<row>|<column>=<mod.bin>]... | relayout-one <in.bin> <out.bin> | code <mods folder> [--main <build id>] [--functions <file>] | hooks <mods folder> [--add | --remove | --first <kind>|<address>=<mod>/<DLL>] | merge-folder <dump romfs> <mods folder> [--out <name>] [--last-wins] [--dry-run] [--patch <update romfs>] [--older <romfs before the update>] [--dll-edits <capture folder>] [--all <mod>] [--pick <file>|<sheet>|<row>|<column>=<mod>]... | refresh <dump romfs> <mods folder> [--exe <exe>] [--capture-to <folder>]");
            ExitCode::from(2)
        }
    }
}
