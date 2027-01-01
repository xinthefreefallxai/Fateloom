//! Which pieces of the game two patches both change, and what each makes of them.
//! Code added in padding is placed separately in codefix/gaps.rs.
//!
//! In code, a piece is a row of changed instructions with no unchanged one between: half of one is no use, so where another mod wins,
//! the loser's whole piece goes and the game's own instructions come back. In data, keep the entire picked value, including bytes left alone.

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
pub(crate) fn word(b: &Bytes, own: Option<u32>, a: u64) -> Option<Option<u32>> {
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
            let at: BTreeSet<u64> = l.bytes.range(MAIN_BASE..end).map(|(a, _)| a & !3).filter(|a| !game.addition(*a)).collect();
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

// IPS records have no field types. Even disjoint writes up to seven
// bytes apart can be parts of the same (possibly packed) pointer or
// double. Cover whole aligned values without following a long write
// through the rest of a table. A loader relocation proves the boundary
// on both sides of its eight-byte pointer, even for a partial write.
fn in_data(layers: &[Layer], game: &Original) -> Vec<Clash> {
    let separate = |x: u64, y: u64| {
        let (x, y) = (x & !7, y & !7);
        x != y && [x, y].iter().any(|a| game.pointer_slots().contains(&(a - MAIN_BASE)))
    };
    let mut out = Vec::new();
    for (from, to) in game.data() {
        let mut writes: Vec<_> = layers.iter().enumerate().flat_map(|(i, layer)| {
            layer.bytes.range(from..to).map(move |(&a, _)| (a, i))
        }).collect();
        writes.sort_unstable();
        let mut spans: Vec<(u64, u64)> = Vec::new();
        let mut first = 0;
        for (k, &(a, i)) in writes.iter().enumerate() {
            while writes[first].0 + 8 <= a { first += 1; }
            let Some(&(start, _)) = writes[first..k].iter().find(|(b, j)| *j != i && !separate(*b, a)) else { continue };
            let lo = (start & !7).max(from);
            let hi = ((a & !7) + 8).min(to);
            if let Some(prev) = spans.last_mut().filter(|p| lo < p.1) {
                prev.0 = prev.0.min(lo);
                prev.1 = hi;
            } else {
                spans.push((lo, hi));
            }
        }
        for (at, end) in spans {
            let writers = || layers.iter().filter(|l| l.bytes.range(at..end).next().is_some());
            let own: Bytes = (at..end).map(|a| (a, game.data_byte(a))).collect();
            let mut loaded = Bytes::new();
            let mut conflict = false;
            let writes: Vec<_> = writers().map(|l| {
                let mut value = own.clone();
                for (&a, &v) in l.bytes.range(at..end) {
                    conflict |= loaded.insert(a, v).is_some_and(|old| old != v);
                    value.insert(a, v);
                }
                value
            }).collect();
            let mixed = !writes.iter().any(|b| loaded.iter().all(|(a, v)| b.get(a) == Some(v)));
            if !conflict && !mixed {
                continue;
            }
            let lines = (at..end).step_by(4).take(SHOWN).map(|a| {
                let show = |b: &Bytes| b.range(a..a + 4).map(|(_, v)| format!("{v:02x}")).collect::<Vec<_>>().join(" ");
                (a, Some(show(&own)), writes.iter().map(|b| Some(show(b))).collect())
            }).collect();
            out.push(Clash {
                at, end, mods: writers().map(|l| l.name.clone()).collect(), code: false,
                pick: None, winner: None, no: BTreeMap::new(), mixed, lines,
                more: (end - at).div_ceil(4).saturating_sub(SHOWN as u64), writes,
            });
        }
    }
    out
}
