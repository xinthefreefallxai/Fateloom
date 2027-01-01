//! ARM64 instructions: reading them as text, and moving one to another address.

use yaxpeax_arch::{Decoder, U8Reader};

/// Where a direct branch at `at` goes.
pub fn target(w: u32, at: u64) -> Option<u64> {
    let go = |v: u32, bits: u32| Some(at.wrapping_add_signed(((v << (32 - bits)) as i32 >> (32 - bits)) as i64 * 4));
    if w & 0x7c00_0000 == 0x1400_0000 {
        go(w & 0x3ff_ffff, 26)
    } else if w & 0xff00_0010 == 0x5400_0000 || w & 0x7e00_0000 == 0x3400_0000 {
        go(w >> 5 & 0x7_ffff, 19)
    } else if w & 0x7e00_0000 == 0x3600_0000 {
        go(w >> 5 & 0x3fff, 14)
    } else {
        None
    }
}

/// The page an adrp at `at` names.
pub(crate) fn page(w: u32, at: u64) -> Option<u64> {
    let v = (w >> 5 & 0x7_ffff) << 2 | w >> 29 & 3;
    (w & 0x9f00_0000 == 0x9000_0000).then(|| (at & !0xfff).wrapping_add_signed(((v << 11) as i32 >> 11) as i64 * 4096))
}

/// The place an instruction names by its distance: where a direct branch goes, what adr points at, or what a load from beside the
/// code reads.
pub fn reach(w: u32, at: u64) -> Option<u64> {
    if w & 0x9f00_0000 == 0x1000_0000 {
        let v = (w >> 5 & 0x7_ffff) << 2 | w >> 29 & 3;
        Some(at.wrapping_add_signed(((v << 11) as i32 >> 11) as i64))
    } else if w & 0x3b00_0000 == 0x1800_0000 {
        Some(at.wrapping_add_signed(((w >> 5 << 13) as i32 >> 13) as i64 * 4))
    } else {
        target(w, at)
    }
}

/// The same instruction at `at`, naming `to` instead (see `reach`). None when that is too far.
pub fn aim(w: u32, at: u64, to: u64) -> Option<u32> {
    let d = to.wrapping_sub(at) as i64;
    let now = if w & 0x9f00_0000 == 0x1000_0000 {
        w & 0x9f00_001f | (d as u32 & 3) << 29 | (d as u32 >> 2 & 0x7_ffff) << 5
    } else {
        let d = (d >> 2) as u32;
        if w & 0x7c00_0000 == 0x1400_0000 {
            w & 0xfc00_0000 | d & 0x3ff_ffff
        } else if w & 0x7e00_0000 == 0x3600_0000 {
            w & !(0x3fff << 5) | (d & 0x3fff) << 5
        } else {
            w & !(0x7_ffff << 5) | (d & 0x7_ffff) << 5
        }
    };
    (reach(now, at) == Some(to)).then_some(now)
}

/// The instruction as text, with whole addresses for the places it names.
pub fn text(w: u32, at: u64) -> String {
    let b = w.to_le_bytes();
    let Ok(i) = yaxpeax_arm::armv8::a64::InstDecoder::default().decode(&mut U8Reader::new(&b)) else { return format!("0x{w:08x}") };
    let t = i.to_string();
    match (target(w, at).or_else(|| page(w, at)), t.find('$')) {
        (Some(to), Some(p)) => format!("{}0x{to:x}", &t[..p]),
        _ => t,
    }
}

pub fn b(from: u64, to: u64) -> Option<u32> {
    let d = (to as i64 - from as i64) / 4;
    (-(1 << 25)..1 << 25).contains(&d).then_some(0x1400_0000 | d as u32 & 0x3ff_ffff)
}

/// An instruction the game runs straight through or returns to: not one that always goes elsewhere.
pub fn goes_on(w: u32) -> bool {
    let away = w & 0xfc00_0000 == 0x1400_0000                    // b
        || w & 0xfe00_0000 == 0xd600_0000 && w >> 21 & 0xf != 1  // br, ret, eret, drps (blr comes back)
        || [0xd420_0000, 0xd440_0000].contains(&(w & 0xffe0_001f)); // brk, hlt
    !away && w >> 16 != 0
}

/// A register branch reached from ADD/SUB of two registers can index a
/// table or a row of branches. Follow incoming edges back to the producer,
/// including when the author split the calculation across padding gaps.
pub(crate) fn switches(words: &std::collections::BTreeMap<u64, u32>) -> Vec<u64> {
    use std::collections::{BTreeMap, BTreeSet};
    let branches: Vec<_> = words.iter().filter(|(_, w)| **w & 0xffff_fc1f == 0xd61f_0000).collect();
    if branches.is_empty() { return Vec::new() }
    let mut incoming = BTreeMap::<u64, Vec<u64>>::new();
    for (&a, &w) in words {
        if !calls(w) {
            if let Some(t) = target(w, a) { incoming.entry(t).or_default().push(a); }
        }
    }
    let writes = |v: u32, r| v & 31 == r && target(v, 0).is_none() && !calls(v)
        && v & 0x3bc0_0000 != 0x3900_0000 && v != 0xd503_201f;
    // A constant offset built with MOVZ and optional MOVK isn't an index.
    let constant = |mut pc: u64, reg| {
        for _ in 0..16 {
            if incoming.contains_key(&pc) { return false }
            pc = pc.wrapping_sub(4);
            let Some(&w) = words.get(&pc) else { return false };
            if !goes_on(w) || calls(w) { return false }
            if writes(w, reg) && w & 0x7f80_0000 != 0x7280_0000 {
                return w & 0x7f80_0000 == 0x5280_0000;
            }
        }
        false
    };
    let mut out = Vec::new();
    for (&at, &br) in branches {
        let reg = br >> 5 & 31;
        let mut seen = BTreeSet::new();
        let mut todo = vec![at];
        'search: while let Some(a) = todo.pop() {
            if !seen.insert(a) { continue }
            let prev = a.wrapping_sub(4);
            let fall = words.get(&prev).filter(|w| goes_on(**w)).map(|_| &prev);
            for &p in fall.into_iter().chain(incoming.get(&a).into_iter().flatten()) {
                let w = words[&p];
                if !writes(w, reg) {
                    todo.push(p);
                } else if matches!(w >> 24, 0x8b | 0xcb) && !constant(p, w >> 5 & 31) && !constant(p, w >> 16 & 31) {
                    out.push(at);
                    break 'search;
                }
            }
        }
    }
    out
}

/// bl and blr.
pub fn calls(w: u32) -> bool {
    w >> 26 == 0x25 || w & 0xfe00_0000 == 0xd600_0000 && w >> 21 & 0xf == 1
}

pub(crate) fn known(w: u32) -> bool {
    w >> 16 != 0 && yaxpeax_arm::armv8::a64::InstDecoder::default().decode(&mut U8Reader::new(&w.to_le_bytes())).is_ok()
}

/// What does the work of the instruction at `from` when it stands at `to`. None: it can't be moved.
pub fn moved(w: u32, from: u64, to: u64) -> Option<Vec<u32>> {
    if !known(w) {
        return None;
    }
    if w & 0x7c00_0000 == 0x1400_0000 {
        return Some(vec![b(to, target(w, from)?)? | w & 0x8000_0000]);
    }
    if let Some(t) = target(w, from) {
        // the condition goes two on, else over it
        let (short, mask) = if w & 0x7e00_0000 == 0x3600_0000 { (2 << 5, 0x3fff << 5) } else { (2 << 5, 0x7_ffff << 5) };
        return Some(vec![w & !mask | short, b(to + 4, to + 12)?, b(to + 8, t)?]);
    }
    if let Some(p) = page(w, from) {
        let d = (p as i64 - (to & !0xfff) as i64) >> 12;
        if !(-(1 << 20)..1 << 20).contains(&d) {
            return None;
        }
        return Some(vec![w & 0x9f00_001f | (d as u32 & 3) << 29 | (d as u32 >> 2 & 0x7_ffff) << 5]);
    }
    // adr and loads from beside the code name a place by its distance; br may belong to a jump table
    let beside = w & 0x9f00_0000 == 0x1000_0000 || w & 0x3b00_0000 == 0x1800_0000;
    let br = w & 0xfe00_0000 == 0xd600_0000 && w >> 21 & 0xf == 0;
    (!beside && !br).then(|| vec![w])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_moves() {
        let at = 0x7100001000;
        assert_eq!(text(0xf100051f, at), "cmp x8, #0x1");
        assert_eq!(text(0x540004c8, at), "b.hi 0x7100001098");
        assert_eq!(text(0x9000e6e0, at), format!("adrp x0, 0x{:x}", at + 0x1cdc000));
        assert_eq!(moved(0xf100051f, at, at + 0x9000), Some(vec![0xf100051f]));
        // bl: the same place from elsewhere
        let bl = 0x97db0000;
        let m = moved(bl, at, at + 0x5000).unwrap();
        assert_eq!((m.len(), target(m[0], at + 0x5000)), (1, target(bl, at)));
        // conditions: past the branch over, to the far branch
        for w in [0x540004c8, 0x36080040, 0xb4000041, 0x54ffff68] {
            let m = moved(w, at, at + 0x5000).unwrap();
            assert_eq!((target(m[0], 0), target(m[1], 4), target(m[2], at + 0x5008)), (Some(8), Some(12), target(w, at)));
            assert_eq!(m[0] & 0xff00_001f, w & 0xff00_001f);
        }
        let m = moved(0x9000e6e0, at, at + 0x123000).unwrap();
        assert_eq!(page(m[0], at + 0x123000), page(0x9000e6e0, at));
        // adr, ldr from beside the code, br, nothing at all
        for w in [0x10000040, 0x58000040, 0xd61f0200, 0] {
            assert_eq!(moved(w, at, at + 0x5000), None);
        }
        for (w, on) in [(0xd65f03c0, false), (0xd61f0200, false), (0xd63f0100, true), (0x14000002, false), (0x97db0000, true), (0x540004c8, true), (0, false)] {
            assert_eq!(goes_on(w), on, "{w:x}");
        }
    }
}
