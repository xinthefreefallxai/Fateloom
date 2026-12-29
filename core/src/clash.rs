//! Two code patches against each other: which pieces of the game's code both change, what each makes of them, and how added code is
//! moved when two mods want the same free space. `codefix` decides which mods' patches count and writes the result.
//!
//! In code, a piece is a row of changed instructions with no unchanged one between: half of one is no use, so where another mod wins,
//! the loser's whole piece goes and the game's own instructions come back. In data, only the bytes both write are at stake.

use crate::arm;
use crate::code::MAIN_BASE;
use crate::codefix::Original;
use std::collections::{BTreeMap, BTreeSet};

/// What a mod writes into the game's `main`: address in the running game, byte.
pub(crate) type Bytes = BTreeMap<u64, u8>;

/// One mod's patches as Set up will apply them.
pub(crate) struct Layer {
    pub name: String,
    pub bytes: Bytes,
    /// It is a copy of Fateloom's: they come first, whatever the mod's name.
    pub copied: bool,
    /// Why Fateloom's word on a clash wouldn't count over this mod.
    pub beyond: Option<String>,
}

/// A piece of the game's code or data that two or more mods change, each in its own way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clash {
    pub at: u64,
    pub end: u64,
    /// The mods, in the order of their names as Set up sorts them: without a pick, the last one's bytes count.
    pub mods: Vec<String>,
    pub code: bool,
    /// The mod the player picked.
    pub pick: Option<String>,
    /// Whose piece is written whole. None: left as Set up does it.
    pub winner: Option<String>,
    /// Mods that can't win, and why.
    pub no: BTreeMap<String, String>,
    /// Without a pick, parts of an earlier mod's piece stay around the last one's.
    pub mixed: bool,
    /// The first of its instructions: (address, the game's own where known, each mod's where it writes one).
    pub lines: Vec<(u64, Option<String>, Vec<Option<String>>)>,
    /// How many more there are.
    pub more: u64,
    writes: Vec<Bytes>,
}

impl Clash {
    pub fn meets(&self, at: u64, end: u64) -> bool {
        at < self.end && end > self.at
    }

    /// What makes the winner count. Nothing without one.
    pub(crate) fn wins(&self) -> Option<&Bytes> {
        let w = self.winner.as_ref()?;
        self.writes.get(self.mods.iter().position(|m| m == w)?)
    }
}

/// How many instructions of a clash are shown.
const SHOWN: usize = 16;

/// The instruction a mod leaves at `a`: None when it writes nothing there, Some(None) when that depends on unknown game code.
fn word(b: &Bytes, own: Option<u32>, a: u64) -> Option<Option<u32>> {
    let mut now = own.map_or([None; 4], |w| w.to_le_bytes().map(Some));
    let mut any = false;
    for (x, v) in b.range(a..a + 4) {
        now[(x - a) as usize] = Some(*v);
        any = true;
    }
    any.then(|| now.into_iter().collect::<Option<Vec<u8>>>().map(|v| u32::from_le_bytes(v.try_into().unwrap())))
}

/// A mod Fateloom can't compare, and where it writes: (address, length), in order.
pub(crate) type Odd<'a> = (&'a str, Vec<(u64, u64)>);

/// Everything two of the mods don't agree on. `layers`: a later one counts over an earlier one. `odd`: mods whose patches are there too, but not in
/// `layers`. `picks`: as in `codefix::Picks`.
pub(crate) fn find(layers: &[Layer], game: &Original, odd: &[Odd], picks: &BTreeMap<u64, (u64, String)>) -> Vec<Clash> {
    let mut out = in_code(layers, game);
    out.extend(in_data(layers, game));
    for c in &mut out {
        for l in layers.iter().filter(|l| c.mods.contains(&l.name)) {
            if let Some(why) = &l.beyond {
                c.no = c.mods.iter().map(|m| (m.clone(), why.clone())).collect();
            }
        }
        if let Some((m, _)) = odd.iter().find(|(_, r)| r.iter().any(|(o, n)| *o < c.end && o + n > c.at)) {
            c.no = c.mods.iter().map(|x| (x.clone(), format!("{m} changes this place too, and has a patch that Fateloom can't compare"))).collect();
        }
        // a clash can start elsewhere since it was picked: another version of a mod, or one more mod
        c.pick = match picks.get(&c.at) {
            Some((_, p)) => Some(p).filter(|p| c.mods.contains(p)).cloned(),
            None => {
                let mut old = picks.iter().filter(|(at, (end, p))| c.meets(**at, *end) && c.mods.contains(p)).map(|(_, (_, p))| p);
                old.next().filter(|p| old.all(|o| o == *p)).cloned()
            }
        };
        let can = |m: &&String| !c.no.contains_key(*m);
        c.winner = match &c.pick {
            Some(p) => Some(p).filter(can).cloned(),
            // a copy comes first, so without a word from Fateloom the order would not be the one the player knows
            None if layers.iter().any(|l| l.copied && c.mods.contains(&l.name)) => c.mods.last().filter(can).cloned(),
            None => None,
        };
    }
    out.sort_by_key(|c| c.at);
    out
}

fn in_code(layers: &[Layer], game: &Original) -> Vec<Clash> {
    let end = game.text_end();
    let words: Vec<BTreeMap<u64, Option<u32>>> = layers
        .iter()
        .map(|l| {
            let at: BTreeSet<u64> = l.bytes.range(MAIN_BASE..end).map(|(a, _)| a & !3).collect();
            at.into_iter().filter_map(|a| Some((a, word(&l.bytes, game.word(a), a)?))).collect()
        })
        .collect();
    // writing what the game has there anyway counts only where another mod changes it
    let mut by: BTreeMap<u64, usize> = BTreeMap::new();
    let changes = |a: u64, w: Option<u32>| w.is_none() || w != game.word(a);
    for (a, w) in words.iter().flatten() {
        *by.entry(*a).or_default() += changes(*a, *w) as usize;
    }
    let mut rows: Vec<(u64, u64, usize)> = Vec::new();
    for (i, l) in words.iter().enumerate() {
        let first = rows.len();
        for a in l.keys().filter(|a| by[a] > 0) {
            match rows[first..].last_mut().filter(|r| r.1 == *a) {
                Some(r) => r.1 += 4,
                None => rows.push((*a, a + 4, i)),
            }
        }
    }
    rows.sort_unstable();
    let mut pieces: Vec<(u64, u64, BTreeSet<usize>)> = Vec::new();
    for (a, b, i) in rows {
        match pieces.last_mut().filter(|p| a < p.1) {
            Some(p) => {
                p.1 = p.1.max(b);
                p.2.insert(i);
            }
            None => pieces.push((a, b, BTreeSet::from([i]))),
        }
    }
    let mut out = Vec::new();
    for (at, end, who) in pieces {
        let who: Vec<usize> = who.into_iter().collect();
        let differ = |a: u64| {
            let mut v = who.iter().filter_map(|i| words[*i].get(&a));
            v.next().is_some_and(|f| v.any(|x| x != f || x.is_none()))
        };
        if !(at..end).step_by(4).any(differ) {
            continue;
        }
        let mut no = BTreeMap::new();
        let mut writes = Vec::new();
        for i in &who {
            let mut b = Bytes::new();
            for a in (at..end).step_by(4) {
                let w = match words[*i].get(&a) {
                    Some(w) => *w,
                    None => game.word(a),
                };
                match w {
                    Some(w) => b.extend((a..).zip(w.to_le_bytes())),
                    None => {
                        no.insert(layers[*i].name.clone(), format!("the other mod changes more here, and Fateloom can't see the game's own code at 0x{a:x} to put it back"));
                        break;
                    }
                }
            }
            writes.push(b);
        }
        let now = |a: u64| who.iter().rev().find_map(|i| words[*i].get(&a)).copied().flatten();
        let last = &words[who[who.len() - 1]];
        out.push(Clash {
            at,
            end,
            mods: who.iter().map(|i| layers[*i].name.clone()).collect(),
            code: true,
            pick: None,
            winner: None,
            no,
            mixed: (at..end).step_by(4).any(|a| !last.contains_key(&a) && now(a) != game.word(a)),
            lines: (at..end).step_by(4).take(SHOWN).map(|a| (a, game.word(a).map(|w| arm::text(w, a)), who.iter().map(|i| words[*i].get(&a).map(|w| w.map_or("?".into(), |w| arm::text(w, a)))).collect())).collect(),
            more: ((end - at) / 4).saturating_sub(SHOWN as u64),
            writes,
        });
    }
    out
}

fn in_data(layers: &[Layer], game: &Original) -> Vec<Clash> {
    let mut at: BTreeSet<u64> = BTreeSet::new();
    for (from, to) in game.data() {
        let mut seen: BTreeMap<u64, u8> = BTreeMap::new();
        for (a, b) in layers.iter().flat_map(|l| l.bytes.range(from..to)) {
            if *seen.entry(*a).or_insert(*b) != *b {
                at.insert(a & !3);
            }
        }
    }
    let who = |a: u64| -> Vec<usize> { (0..layers.len()).filter(|i| layers[*i].bytes.range(a..a + 4).next().is_some()).collect() };
    let mut out: Vec<Clash> = Vec::new();
    for a in at {
        let mods: Vec<String> = who(a).into_iter().map(|i| layers[i].name.clone()).collect();
        let fresh = out.last().is_none_or(|c| c.end != a || c.mods != mods);
        if fresh {
            out.push(Clash { at: a, end: a, writes: vec![Bytes::new(); mods.len()], mods, code: false, pick: None, winner: None, no: BTreeMap::new(), mixed: false, lines: Vec::new(), more: 0 });
        }
        let c = out.last_mut().unwrap();
        c.end += 4;
        let mut line = Vec::new();
        for (k, i) in who(a).into_iter().enumerate() {
            let b = &layers[i].bytes;
            c.writes[k].extend(b.range(a..a + 4).map(|(a, b)| (*a, *b)));
            line.push(Some((a..a + 4).map(|x| b.get(&x).map_or("--".into(), |b| format!("{b:02x}"))).collect::<Vec<_>>().join(" ")));
        }
        if c.lines.len() < SHOWN {
            c.lines.push((a, None, line));
        } else {
            c.more += 1;
        }
    }
    out
}

/// A mod's patches with the code they add behind the game's own moved to `free` space, and where from and to. `taken`: added code of
/// others. Every way into the added code that the patches show is followed; where one can't be, nothing is moved.
pub(crate) fn relocate(b: &Bytes, game: &Original, taken: &[(u64, u64)]) -> Result<(Bytes, u64, u64), String> {
    let (end, limit) = (game.text_end(), game.text_limit());
    let odd = || String::from("its patches change less than a whole instruction where Fateloom can't see the game's own code");
    let code = |from: u64, to: u64| -> Result<BTreeMap<u64, u32>, String> {
        let at: BTreeSet<u64> = b.range(from..to).map(|(a, _)| a & !3).collect();
        // nothing stands behind the game's code
        at.into_iter().map(|a| word(b, if a >= end { Some(0) } else { game.word(a) }, a).flatten().map(|w| (a, w)).ok_or_else(odd)).collect()
    };
    let (text, cave) = (code(MAIN_BASE, end)?, code(end, limit)?);
    let (Some((&first, _)), Some((&last, _))) = (cave.first_key_value(), cave.last_key_value()) else { return Err("it adds no code".into()) };
    let inside = |a: u64| (first..last + 4).contains(&a);
    let lost = |a: u64| format!("Fateloom can't follow how the mod reaches its added code (at 0x{a:x})");
    // data that holds a place in it: the low half is enough, since the game's code starts at a round address
    let mut rest = b.range(limit..).peekable();
    while let Some((a, _)) = rest.next() {
        let v = word(b, Some(0), a & !3).flatten().unwrap_or(0) as u64;
        if inside(MAIN_BASE + v) {
            return Err(lost(*a));
        }
    }
    let by_page = |w: u32, a: u64| arm::page(w, a).is_some_and(|p| p == end & !0xfff || p == first & !0xfff);
    let mut open = Vec::new();
    for (a, w) in &text {
        if by_page(*w, *a) {
            return Err(lost(*a));
        }
        if let Some(t) = arm::reach(*w, *a).filter(|t| (end..limit).contains(t)) {
            if !cave.contains_key(&(t & !3)) {
                return Err(lost(*a));
            }
            if arm::target(*w, *a).is_some() {
                open.push(t);
            }
        }
    }
    let mut runs = BTreeSet::new();
    while let Some(a) = open.pop() {
        let Some(w) = cave.get(&a).filter(|_| runs.insert(a)) else { continue };
        if by_page(*w, a) {
            return Err(lost(a));
        }
        open.extend(arm::target(*w, a));
        if arm::goes_on(*w) {
            open.push(a + 4);
        }
    }
    // the rest is data, or code reached in a way not seen here: that would need its jumps out changed too
    for (a, w) in cave.iter().filter(|(a, _)| !runs.contains(a)) {
        let out = arm::reach(*w, *a).is_some_and(|t| (MAIN_BASE..limit).contains(&t) && !inside(t));
        if out || inside(MAIN_BASE + *w as u64) {
            return Err(lost(*a));
        }
    }
    let taken: Vec<&(u64, u64)> = taken.iter().filter(|(f, t)| *f < limit && *t > end).collect();
    // spaces of 16 keep whatever the mod lined up in place
    let on = (16..limit - first).step_by(16).map(|d| d as i64);
    let back = (16..first - end + 1).step_by(16).map(|d| -(d as i64));
    let by = on.chain(back).find(|d| {
        cave.keys().all(|a| {
            let a = a.wrapping_add_signed(*d);
            (end..limit).contains(&a) && !taken.iter().any(|(f, t)| *f < a + 4 && *t > a)
        })
    });
    let by = by.ok_or("there is no free space left behind the game's code")?;
    let shift = |a: u64| if inside(a) { a.wrapping_add_signed(by) } else { a };
    let mut out: Bytes = b.iter().filter(|(a, _)| !(end..limit).contains(*a)).map(|(a, v)| (*a, *v)).collect();
    for (a, w) in text.iter().chain(&cave) {
        let mut now = *w;
        if *a < end || runs.contains(a) {
            if let Some(t) = arm::reach(*w, *a) {
                now = arm::aim(*w, shift(*a), shift(t)).ok_or("one of its jumps would be too long")?;
            }
        }
        // only what the mod writes, and what it now has to
        for (k, v) in now.to_le_bytes().into_iter().enumerate() {
            if b.contains_key(&(a + k as u64)) || now != *w {
                out.insert(shift(*a) + k as u64, v);
            }
        }
    }
    Ok((out, first, first.wrapping_add_signed(by)))
}
