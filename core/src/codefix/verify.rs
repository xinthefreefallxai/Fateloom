//! Re-read the proposed files before publishing them. The recompiler may
//! discard an entire original, or apply it again after an earlier copy.
//! Check decoded control flow against the unmodified input graph.
use super::*;
use crate::host::{kind, Kind};
use gaps::{Addresses, Placed};

/// Why a patch can't win although there is a way around the hook.
pub(crate) fn comparison_lost() -> String {
    let name = if kind() == Kind::ObeliskChamber { "ObeliskChamber" } else { "fefw-recomp" };
    format!("{name} would lose a comparison the game makes there")
}

/// How a refusal for that reason starts.
pub(crate) fn lost_comparison(mod_name: &str, hook: u64) -> String {
    format!("{mod_name}: {}, at the hook at 0x{hook:x}.", comparison_lost())
}

pub(super) fn apply(
    s: &Scan,
    root: &Path,
    plan: &Plan,
    g: &Original,
    ours: &[(u64, String, String)],
) -> Result<Bytes, String> {
    let want = wanted(s, root, plan)?;
    let mut mods: BTreeMap<String, Vec<Bytes>> = BTreeMap::new();
    let id = &g.code.build;
    for p in s
        .patches
        .iter()
        .filter(|p| same_build(&p.build, id) && !want.off.contains(&switched_on(&p.path)))
    {
        let rec = bytes(p)
            .ok_or_else(|| format!("Can't check {}. Check the mod's patch files.", p.file))?;
        mods.entry(p.mod_name.clone())
            .or_default()
            .push(flat(rec.iter()));
    }
    if kind() == Kind::EmblemWeave {
        for p in &s.patches {
            if want.off.contains(&switched_on(&p.path)) {
                continue;
            }
            if emblem::padded(p) {
                return Err(format!("EmblemWeave cannot read the patch name {}. Check this mod's files.", p.file));
            }
            if !mods.contains_key(&p.mod_name) {
                return Err(format!("{} would have only patches for a different game version. Switch off the mod or install the matching patch.",p.mod_name));
            }
        }
    }
    for (folder, files) in want.folders {
        for (path, b) in files {
            let Some(ext) = path.extension() else {
                continue;
            };
            let name = if !crate::host::switches_files_off() && folder == FOLDER {
                format!("{folder}/{}", path.iter().next().unwrap().to_string_lossy())
            } else {
                folder.into()
            };
            let rec = if ext.eq_ignore_ascii_case("pchtxt") {
                let source = plan
                    .fixes
                    .iter()
                    .find(|f| format!("{FOLDER}/{}", copy_name(&f.mod_name)) == name)
                    .ok_or("Unknown text patch copy")?;
                let emu = !crate::code::mod_rules_recomp(&root.join(&source.mod_name));
                let Some(declared) = crate::code::parse_pchtxt(&String::from_utf8_lossy(&b), emu).0
                else {
                    return Err(format!("{name} has a damaged text patch"));
                };
                if !same_build(&declared, id) {
                    continue;
                }
                pchtxt_bytes(&b, emu).ok_or("Can't verify the corrected text patch")?
            } else if ext.eq_ignore_ascii_case("ips") || ext.eq_ignore_ascii_case("ips32") {
                let stem = path.file_name().unwrap().to_string_lossy();
                if !same_build(stem.split('.').next().unwrap(), id) {
                    continue;
                }
                records(&b)?.0
            } else {
                continue;
            };
            let b = if kind() == Kind::EmblemWeave {
                super::emblem::unpack(g, &rec)?
            } else {
                flat(rec.iter())
            };
            mods.entry(name).or_default().push(b);
        }
    }
    let order = crate::code::patch_order(root, &mods.keys().cloned().collect::<Vec<_>>());
    let mut out = Bytes::new();
    let mut sites: Addresses = hooks(s)
        .filter(|t| same_build(&t.build, id))
        .map(|t| t.addr)
        .collect();
    sites.extend(ours.iter().map(|t| t.0));
    let (ds, de) = g.data_gap();
    let gap = |a: u64| (g.text_end()..g.text_limit()).contains(&a) || (ds..de).contains(&a);
    // ObeliskChamber fefw_build.py:1572-1706, fefw-recomp:645-700,
    // EmblemWeave patches.rs:1045-1084,1439-1517, Eden patch_manager.cpp:498-516.
    let mut writers = BTreeMap::new();
    for name in &order {
        let files = &mods[name];
        if kind() == Kind::ObeliskChamber
            && files
                .iter()
                .flat_map(|b| b.keys())
                .any(|a| sites.contains(&(a & !3)) || gap(*a) && out.contains_key(a))
        {
            continue;
        }
        for file in files {
            for (&a, &v) in file {
                if sites.contains(&(a & !3)) {
                    return Err(format!("{name} would write on a hook at 0x{a:x}"));
                }
                if kind() == Kind::EmblemWeave
                    && a >= g.text_end()
                    && (name != FOLDER || g.file_offset(a).is_none())
                {
                    return Err(format!(
                        "{name}: EmblemWeave would put the change at 0x{a:x} in the wrong place"
                    ));
                }
                if kind() == Kind::FefwRecomp {
                    writers.insert(a, name);
                }
                if let Some(old) = out.insert(a, v) {
                    if kind() == Kind::FefwRecomp && gap(a)
                        || kind() == Kind::EmblemWeave && old != v
                    {
                        return Err(format!(
                            "{name} would overwrite a different patch at 0x{a:x}"
                        ));
                    }
                }
            }
        }
    }
    if kind() == Kind::FefwRecomp {
        let end = if out.range(g.text_end()..g.text_limit()).next().is_some() {
            g.text_limit()
        } else {
            g.text_end()
        };
        for a in out
            .range(..g.text_end())
            .map(|(a, _)| a & !3)
            .collect::<Addresses>()
        {
            let w = read(&out, g, a);
            if w & 0x7c000000 == 0x14000000
                && !arm::target(w, a).is_some_and(|t| (MAIN_BASE..end).contains(&t))
            {
                let names = writers
                    .range(a..a + 4)
                    .flat_map(|(_, m)| {
                        if m.as_str() == FOLDER || m.as_str() == LAST {
                            plan.fixes
                                .iter()
                                .map(|f| f.mod_name.clone())
                                .chain(
                                    plan.clashes
                                        .iter()
                                        .filter(|c| c.meets(a, a + 4))
                                        .flat_map(|c| c.mods.iter().cloned()),
                                )
                                .collect()
                        } else {
                            vec![(*m).clone()]
                        }
                    })
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join(", ");
                let reason = FAR.replace("{}", &format!("0x{a:x}"));
                return Err(format!("{names}: {reason}"));
            }
        }
    }
    Ok(out)
}

fn read(b: &Bytes, g: &Original, a: u64) -> u32 {
    let own = g.word(a).unwrap_or(0);
    clash::word(b, Some(own), a).flatten().unwrap_or(own)
}

fn follows(out: &Bytes, g: &Original, p: &Placed, actual: u64, want: u64) -> bool {
    if actual == want {
        return true;
    }
    let w = read(out, g, actual);
    p.route.bridges.contains_key(&actual) && w >> 26 == 5 && arm::target(w, actual) == Some(want)
}

fn instruction(out: &Bytes, g: &Original, p: &Placed, a: u64, w: u32) -> bool {
    let r = &p.route;
    let pc = r.at(a);
    let now = read(out, g, pc);
    if let Some(t) = arm::target(w, a) {
        let keep = if w & 0x7c000000 == 0x14000000 {
            0xfc000000
        } else if w & 0x7e000000 == 0x36000000 {
            0xfff8001f
        } else {
            0xff00001f
        };
        if now & keep != w & keep
            || !arm::target(now, pc).is_some_and(|v| follows(out, g, p, v, r.at(t)))
        {
            return false;
        }
        if g.addition(t) && (!p.graph.code.contains(&t) || r.drop.contains(&t)) {
            return false;
        }
    } else if let Some(t) = arm::reach(w, a) {
        let keep = if w & 0x9f000000 == 0x10000000 {
            0x9f00001f
        } else {
            0xff00001f
        };
        if now & keep != w & keep || arm::reach(now, pc) != Some(r.at(t & !3) + (t & 3)) {
            return false;
        }
    } else if let Some(t) = arm::page(w, a) {
        if now & 0x9f00001f != w & 0x9f00001f || arm::page(now, pc) != Some(t) {
            return false;
        }
    } else if w != now {
        return false;
    }
    !arm::goes_on(w) || follows(out, g, p, pc + 4, r.at(a + 4))
}

/// As for an ordinary game caller, a mod can enter the checked first instruction
/// of another edit. Never enter the middle of its replacement block.
fn starts_an_edit(
    out: &Bytes,
    g: &Original,
    plan: &Plan,
    layers: &[Layer],
    from: &str,
    t: u64,
) -> bool {
    !g.addition(t)
        && layers.iter().any(|other| {
            other.name != from
                && other.bytes.range(t - 4..t).next().is_none()
                && other.bytes.range(t..t + 4).next().is_some()
                && read(&other.bytes, g, t) == read(out, g, t)
                && !plan.clashes.iter().any(|c| {
                    c.meets(t, t + 4)
                        && c.mods.contains(&other.name)
                        && c.winner.as_ref() != Some(&other.name)
                })
        })
}

pub(super) fn check(
    s: &Scan,
    root: &Path,
    plan: &mut Plan,
    g: &Original,
    placed: &BTreeMap<String, Placed>,
    layers: &[Layer],
    ours: &[(u64, String, String)],
) -> Result<(), String> {
    // For an interior move ObeliskChamber can still apply the original.
    // Reassert the corrected entries and owners after it, restoring zeros
    // only where nobody else needs the old space.
    let mut restore = Addresses::new();
    if kind() == Kind::ObeliskChamber {
        for l in layers {
            let p = &placed[&l.name];
            if p.route.with.is_none() {
                continue;
            }
            for (&a, b) in &p.original {
                if a < g.text_end() && l.bytes.get(&a) != Some(b) {
                    restore.insert(a & !3);
                }
            }
        }
        for a in restore {
            if layers
                .iter()
                .any(|l| sorts_last(&l.name) && l.bytes.range(a..a + 4).next().is_some())
            {
                return Err(format!("A patch would overwrite the correction at 0x{a:x}. Rename the mod so it sorts before {LAST}."));
            }
            let w = layers
                .iter()
                .rev()
                .find_map(|l| clash::word(&l.bytes, g.word(a), a).flatten())
                .unwrap_or_else(|| g.word(a).unwrap_or(0));
            plan.corrections.extend((a..).zip(w.to_le_bytes()));
        }
    }
    if !crate::host::last_patch_counts() && plan.clashes.iter().any(|c| c.winner.is_none()) {
        return Err(
            "EmblemWeave needs a choice for every patch conflict. Choose which mod should win."
                .into(),
        );
    }
    if let Some(c) = plan.clashes.iter().find(|c| !c.code && c.mixed && c.winner.is_none()) {
        return Err(format!("{} would mix parts of different values at 0x{:x}. Choose which mod should win.", c.mods.join(" and "), c.at));
    }
    let out = apply(s, root, plan, g, ours)?;
    let (lo, hi) = g.padding().unwind;
    if out.range(lo..hi).next().is_some() && placed.values().any(|p| !p.graph.added.is_empty()) {
        return Err("A patch changes how the game returns from functions. Fateloom cannot verify the added code.".into());
    }
    for l in layers {
        let p = &placed[&l.name];
        let gr = &p.graph;
        let r = &p.route;
        let lost = |a| {
            plan.clashes.iter().any(|c| {
                c.meets(a, a + 1) && c.mods.contains(&l.name) && c.winner.as_ref() != Some(&l.name)
            })
        };
        let error = |a| {
            let others = layers
                .iter()
                .filter(|other| {
                    other.name != l.name
                        && [a & !3, r.at(a) & !3].iter().any(|&at| {
                            other.bytes.range(at..at + 4).next().is_some()
                                || placed[&other.name]
                                    .original
                                    .range(at..at + 4)
                                    .next()
                                    .is_some()
                        })
                })
                .map(|o| o.name.as_str())
                .collect::<Vec<_>>();
            let pair = if others.is_empty() {
                l.name.clone()
            } else {
                format!("{} and {}", l.name, others.join(", "))
            };
            format!("{pair}: the instruction or its destination at 0x{a:x} would change. Switch off one of the conflicting mods.")
        };
        // A branch that needed a new destination may itself have
        // introduced a new disagreement at its caller. Never leave the
        // now-unreachable private path in the published copy.
        // What the way around a hook runs is still in use.
        let input = p.whole.as_ref().unwrap_or(gr);
        let hook_wins = |a: &u64| {
            plan.fixes.iter().any(|f| {
                f.mod_name == l.name
                    && f.spots
                        .get(a)
                        .is_some_and(|x| x.winner == Some(Winner::Hook))
            })
        };
        let lost_roots: Addresses = input
            .words
            .keys()
            .filter(|a| !input.added.contains(a) && (lost(**a) || hook_wins(a)))
            .copied()
            .collect();
        if !lost_roots.is_empty() {
            let live = input.reachable(&lost_roots);
            if let Some(a) = gr.code.difference(&live).find(|a| !r.drop.contains(a)) {
                return Err(error(*a));
            }
        }
        for &a in &r.drop {
            if !layers
                .iter()
                .any(|other| other.bytes.range(a..a + 4).next().is_some())
                && read(&out, g, a) != g.word(a).unwrap_or(0)
            {
                return Err(error(a));
            }
        }
        for (&a, &w) in &gr.words {
            if r.drop.contains(&a) || lost(a) {
                continue;
            }
            if kind() == Kind::FefwRecomp && gr.code.contains(&a) {
                for t in arm::target(w, a)
                    .into_iter()
                    .chain(arm::goes_on(w).then_some(a + 4))
                {
                    if gr.code.contains(&t)
                        && !arm::calls(w)
                        && (r.at(t).wrapping_sub(t) != r.at(a).wrapping_sub(a)
                            || arm::target(w, a).is_some()
                                && arm::target(read(&out, g, r.at(a)), r.at(a)) != Some(r.at(t)))
                        && super::flags::live(&gr.words, t)
                        && (a.min(t)..=a.max(t))
                            .step_by(4)
                            .all(|v| gr.code.contains(&v))
                    {
                        return Err(format!("{}: fefw-recomp would lose a comparison needed at 0x{t:x}. Leave this code out.",l.name));
                    }
                }
            }
            if gr.added.contains(&a) && !gr.code.contains(&a) {
                if read(&out, g, r.at(a)) != w {
                    return Err(error(a));
                }
            } else if !instruction(&out, g, p, a, w) {
                return Err(error(a));
            }
            if !gr.added.contains(&a) || gr.code.contains(&a) {
                if let Some(t) = arm::target(w, a) {
                    // The expected word at a game destination is either the
                    // author's edit (checked in its own turn) or the original.
                    if lost(t) {
                        return Err(error(t));
                    }
                    if !gr.words.contains_key(&t)
                        && g.word(t).is_some_and(|v| v != read(&out, g, t))
                    {
                        if !starts_an_edit(&out, g, plan, layers, &l.name, t) {
                            return Err(error(t));
                        }
                    }
                }
            }
            if gr.added.contains(&a)
                && gr.code.contains(&a)
                && arm::goes_on(w)
                && g.addition(a + 4)
                && !gr.code.contains(&(a + 4))
            {
                return Err(error(a + 4));
            }
        }
        for (&a, &w) in &r.bridges {
            if read(&out, g, a) != w {
                return Err(error(a));
            }
        }
        for (&a, &v) in p.original.range(g.text_limit()..) {
            if !lost(a) && out.get(&a) != Some(&v) {
                return Err(error(a));
            }
        }
    }
    let whole = |at: u64| (MAIN_BASE..g.text_limit()).contains(&at).then(|| read(&out, g, at));
    // The code with the patched instructions in their places and no way around, and where
    // the patches' jumps lead to then.
    let mut inline = BTreeMap::new();
    let mut at: Addresses = out.keys().map(|a| a & !3).collect();
    for f in plan.fixes.iter().filter(|f| f.blocked.is_none()) {
        for (&a, x) in f.spots.iter().filter(|(_, x)| x.winner == Some(Winner::Patch)) {
            let Some(d) = &x.detour else { continue };
            for from in [d.at, a] {
                if let Some(w) = super::patched(s, &f.mod_name, &g.code.build, from, g.word(from)) {
                    inline.insert(from, w);
                }
            }
            at.retain(|&b| b != d.at && !(d.to..d.to + 4 * d.code.len() as u64).contains(&b));
        }
    }
    // the game's own jump at a hook isn't run then, but still read
    at.extend(inline.keys());
    let both = |a: u64| [Some(read(&out, g, a)), inline.get(&a).copied()].into_iter().flatten();
    // added code can come back by an address it works out: adrp, then add on the same register
    let sum = |at: u64, adrp: u32, add: u32| {
        let pair = add & 0xffc0_0000 == 0x9100_0000 && add >> 5 & 31 == adrp & 31;
        arm::page(adrp, at).filter(|_| pair).map(|page| page + u64::from(add >> 10 & 0xfff))
    };
    let jumps: Addresses = at
        .into_iter()
        .flat_map(|a| both(a).map(move |w| (a, w)))
        .flat_map(|(a, w)| {
            let near = (1..=8).map(|k| 4 * k);
            let ahead = near.clone().filter(|_| arm::page(w, a).is_some()).flat_map(|k| both(a + k)).filter_map(|v| sum(a, w, v));
            let behind = near.filter(|_| w & 0xffc0_0000 == 0x9100_0000).flat_map(|k| both(a - k).map(move |v| (a - k, v)));
            let behind = behind.filter_map(|(at, v)| sum(at, v, w));
            arm::reach(w, a).into_iter().chain(ahead).chain(behind).collect::<Vec<_>>()
        })
        .collect();
    let straight = |at: u64| inline.get(&at).copied().or_else(|| whole(at));
    for f in plan.fixes.iter().filter(|f| f.blocked.is_none()) {
        for (&a, x) in &f.spots {
            if let Some(d) = x
                .detour
                .as_ref()
                .filter(|_| x.winner == Some(Winner::Patch))
            {
                if arm::target(read(&out, g, d.at), d.at) != Some(d.to)
                    || d.code
                        .iter()
                        .enumerate()
                        .any(|(i, w)| read(&out, g, d.to + 4 * i as u64) != *w)
                {
                    return Err(format!(
                        "{}: the way around the hook at 0x{a:x} would change",
                        f.mod_name
                    ));
                }
                // The way around is a function of its own to the lifter, and what it goes
                // on to is another. A comparison counts only inside one of them.
                if matches!(kind(), Kind::FefwRecomp | Kind::ObeliskChamber) {
                    let mut next = vec![];
                    for from in [d.at, a] {
                        let Some(w) = super::patched(s, &f.mod_name, &g.code.build, from, g.word(from)) else { continue };
                        if let Some(t) = arm::target(w, from).filter(|_| !arm::calls(w)) {
                            next.push(placed.get(&f.mod_name).map_or(t, |p| p.route.at(t)));
                        }
                        if from == a && arm::goes_on(w) {
                            next.push(a + 4);
                        }
                    }
                    let live = |at: u64| super::flags::live_in(whole, at);
                    let frame = |at: u64| g.padding().function(at);
                    let ranges: BTreeSet<_> = next
                        .iter()
                        .filter(|&&t| t < g.text_end() && !g.addition(t) && frame(t).is_none_or(|f| f.0 != t))
                        .chain([&a])
                        .map(|&t| frame(t).unwrap_or((MAIN_BASE, g.text_end())))
                        .collect();
                    let lost = if kind() == Kind::FefwRecomp {
                        next.iter().chain([&d.to]).any(|&t| live(t))
                    } else {
                        // It lifts the code around a patch, and the way around, so that
                        // their comparisons count behind them, past no jump between.
                        live(d.to) && !super::flags::made_before(whole, d.at)
                    };
                    let places = || {
                        let hooked = hooks(s).filter(|t| t.kind == "midhook" && same_build(&t.build, &g.code.build)).map(|t| t.addr);
                        let own = ours.iter().filter(|t| t.1 == "midhook").map(|t| t.0);
                        next.iter().copied().filter(|&t| t != a + 4).chain(jumps.iter().copied()).chain(g.entries().iter().copied()).chain(hooked).chain(own)
                    };
                    if lost || ranges.iter().any(|&r| super::flags::needed(straight, r, places()).is_some()) {
                        return Err(format!("{} {}", lost_comparison(&f.mod_name, a), x.instead()));
                    }
                }
                // Read the two instructions again from the patch: the added
                // code they lead to may have moved or gone since.
                let Some(p) = placed.get(&f.mod_name) else {
                    continue;
                };
                for from in [d.at, a] {
                    let goal = super::patched(s, &f.mod_name, &g.code.build, from, g.word(from))
                        .and_then(|w| arm::target(w, from));
                    let Some(t) = goal else {
                        continue;
                    };
                    let there = (0..d.code.len())
                        .map(|i| d.to + 4 * i as u64)
                        .any(|pc| arm::target(read(&out, g, pc), pc) == Some(p.route.at(t)));
                    let lost = plan.clashes.iter().any(|c| {
                        c.meets(t, t + 4)
                            && c.mods.contains(&f.mod_name)
                            && c.winner.as_ref() != Some(&f.mod_name)
                    });
                    // the instruction before a hook can also start a way around, which runs it first
                    let another = plan.fixes.iter().filter(|o| o.blocked.is_none()).any(|o| {
                        o.spots.values().any(|x| {
                            x.winner == Some(Winner::Patch)
                                && x.detour.as_ref().is_some_and(|d| d.at == t)
                        }) && (o.mod_name == f.mod_name
                            || !layers.iter().any(|l| {
                                l.name == o.mod_name && l.bytes.range(t - 4..t).next().is_some()
                            }))
                    });
                    let others = !p.graph.words.contains_key(&t)
                        && !another
                        && g.word(t).is_some_and(|v| v != read(&out, g, t))
                        && !starts_an_edit(&out, g, plan, layers, &f.mod_name, t);
                    if !there || lost || others || p.route.drop.contains(&t) {
                        return Err(format!("{}: the way around the hook at 0x{a:x} would lead to other code. {}", f.mod_name, x.instead()));
                    }
                }
            }
        }
    }
    super::audit::check(g, s, plan, &out, layers)?;
    plan.checked = out;
    Ok(())
}
