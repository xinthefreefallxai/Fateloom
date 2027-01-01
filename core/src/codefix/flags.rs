// fefw-recomp recomp/nxrecomp/program.py:420,765-767. The lifter
// normally keeps NZCV local to a function. A new branch into another
// fragment must not separate a flag reader from the last writer.
pub(super) fn live(words: &super::gaps::Words, start: u64) -> bool {
    live_in(|a| words.get(&a).copied(), start)
}

pub(super) fn live_in(word: impl Fn(u64) -> Option<u32>, start: u64) -> bool {
    let mut work = vec![start];
    let mut seen = std::collections::BTreeSet::new();
    while let Some(a) = work.pop() {
        let Some(w) = word(a) else { continue };
        if !seen.insert(a) {
            continue;
        }
        if reads(w) {
            return true;
        }
        if writes(w) || super::arm::calls(w) {
            continue;
        }
        if let Some(t) = super::arm::target(w, a) {
            work.push(t)
        }
        if super::arm::goes_on(w) {
            work.push(a + 4)
        }
    }
    false
}

fn reads(w: u32) -> bool {
    w & 0xff000010 == 0x54000000 // b.cond
        || w & 0x1fe00000 == 0x1a800000 // csel
        || w & 0x1fe00000 == 0x1a400000 // ccmp
        || w & 0x1fe00000 == 0x1a000000 // adc/sbc
        || w & 0x5f200c00 == 0x1e200400 // fccmp
        || w & 0x5f200c00 == 0x1e200c00 // fcsel
        || w & 0xffffffe0 == 0xd53b4200 // mrs NZCV
        || w == 0xd500401f // cfinv
}

fn writes(w: u32) -> bool {
    w & 0x3f000000 == 0x31000000 // adds/subs immediate
        || w & 0x3f000000 == 0x2b000000 // adds/subs register
        || w & 0x7f000000 == 0x6a000000 // ands/bics
        || w & 0x7f800000 == 0x72000000 // ands immediate
        || w & 0x5f203c00 == 0x1e202000 // fcmp
        || w & 0x3fe00000 == 0x3a400000 // ccmp
        || w & 0x5f200c00 == 0x1e200400 // fccmp
        || w & 0x3fe0fc00 == 0x3a000000 // adcs/sbcs
        || w & 0xffffffe0 == 0xd51b4200 // msr NZCV
        || w & 0xffe07c10 == 0xba000400 // rmif
        || w & 0xffffbc1f == 0x3a00080d // setf8/setf16
        || w & 0xffe0fc00 == 0xbac00000 // subps
}

/// The lifters take a game function as one. Where a jump leaves it and comes back, they make a function of each place such a jump
/// leads to, and then of the places the jumps out of those lead to (fefw-recomp program.py:683-711, ObeliskChamber program.py
/// `lift_module`). Which places that are depends on all the jumps, so none of them may need a comparison made before it. Where a
/// jump by a table leads isn't known here, so there may be none.
///
/// The first place in `from..to` that is in the way. `into`: where jumps from elsewhere lead to.
pub(super) fn needed(word: impl Fn(u64) -> Option<u32>, (from, to): (u64, u64), into: impl IntoIterator<Item = u64>) -> Option<u64> {
    let words: Vec<u32> = (from..to).step_by(4).map(|a| word(a).unwrap_or(0)).collect();
    let here = |a: u64| (from..to).contains(&a).then(|| ((a - from) / 4) as usize);
    let at = |i: usize| from + 4 * i as u64;
    if let Some(i) = table(&words) {
        return Some(at(i));
    }
    let jump = |i: usize| super::arm::target(words[i], at(i)).filter(|_| !super::arm::calls(words[i]));
    // go back from each reader to what made the comparison
    let mut jumps: Vec<(usize, usize)> = (0..words.len()).filter_map(|i| Some((here(jump(i)?)?, i))).collect();
    jumps.sort_unstable();
    let mut live = vec![false; words.len()];
    let away = |i: usize| jump(i).is_some_and(|t| here(t).is_none() && live_in(&word, t));
    let mut work: Vec<usize> = (0..words.len()).filter(|&i| reads(words[i]) || away(i)).collect();
    while let Some(i) = work.pop() {
        if std::mem::replace(&mut live[i], true) {
            continue;
        }
        let first = jumps.partition_point(|j| j.0 < i);
        let before = jumps[first..].iter().take_while(|j| j.0 == i).map(|j| j.1);
        let last = i.checked_sub(1).filter(|&k| super::arm::goes_on(words[k]));
        work.extend(before.chain(last).filter(|&k| !live[k] && !writes(words[k]) && !super::arm::calls(words[k])));
    }
    jumps.iter().map(|j| j.0).chain(into.into_iter().filter_map(here)).filter(|&i| live[i]).min().map(at)
}

/// A jump by a table: its register was added up, or loaded from a place in a row of them. A tail call's comes from a fixed place.
fn table(words: &[u32]) -> Option<usize> {
    let all = || words.iter().enumerate();
    if !words.iter().any(|w| w & 0xffff_fc1f == 0xd61f_0000) {
        return None;
    }
    let mut found = super::arm::switches(&all().map(|(i, w)| (4 * i as u64, *w)).collect());
    for (i, w) in all().filter(|(_, w)| *w & 0xffff_fc1f == 0xd61f_0000) {
        // ldr Xt, [Xn, Xm, lsl #3]
        let row = words[..i].iter().rev().take(16).any(|v| v & 0xffe0_1c00 == 0xf860_1800 && v & 31 == w >> 5 & 31);
        found.extend(row.then_some(4 * i as u64));
    }
    found.iter().min().map(|a| (a / 4) as usize)
}

/// Whether the comparison needed behind `at` is made right before it, with no jump between.
pub(super) fn made_before(word: impl Fn(u64) -> Option<u32>, at: u64) -> bool {
    (1..).map_while(|k| word(at.checked_sub(4 * k)?)).find_map(|w| {
        let straight = super::arm::goes_on(w) && super::arm::target(w, at).is_none() && !super::arm::calls(w);
        (writes(w) || !straight).then(|| writes(w))
    }) == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A loop over a hook: the code behind it jumps back to the head, which reads what it compared.
    #[test]
    fn a_place_a_jump_leads_to_may_need_a_comparison() {
        const NOP: u32 = 0xd503_201f;
        let (cmp, ret, beq) = (0xf100_013f, 0xd65f_03c0, 0x5400_0040);
        let jump = |from: u64, to: u64| 0x1400_0000 | ((to as i64 - from as i64) / 4) as u32 & 0x3ff_ffff;
        let run = |edits: &[(u64, u32)], into: &[u64]| {
            let mut code: std::collections::BTreeMap<u64, u32> = (0x100..0x180).step_by(4).map(|a| (a, NOP)).collect();
            code.extend([(0x104, cmp), (0x108, 0x5400_01a0), (0x13c, ret), (0x17c, ret)]);
            code.extend(edits.iter().copied());
            needed(|a| code.get(&a).copied(), (0x100, 0x140), into.iter().copied())
        };
        assert_eq!(run(&[(0x128, cmp), (0x12c, jump(0x12c, 0x108))], &[]), Some(0x108));
        // the head compares by itself
        assert_eq!(run(&[(0x128, cmp), (0x12c, jump(0x12c, 0x104))], &[]), None);
        // another function, or the code of a mod, comes back there
        assert_eq!(run(&[], &[0x108, 0x150]), Some(0x108));
        assert_eq!(run(&[], &[0x104, 0x150]), None);
        // a comparison read past a join, and one that a call ends
        assert_eq!(run(&[(0x110, 0xb400_0083), (0x128, beq)], &[]), Some(0x120));
        assert_eq!(run(&[(0x110, 0xb400_0083), (0x124, 0x9400_0000), (0x128, beq)], &[]), None);
        // a table can lead anywhere, a tail call only away
        assert_eq!(run(&[(0x110, 0x8b0a_0129), (0x118, 0xd61f_0120)], &[]), Some(0x118));
        assert_eq!(run(&[(0x110, 0xf86a_7909), (0x118, 0xd61f_0120)], &[]), Some(0x118));
        assert_eq!(run(&[(0x110, 0xf940_0109), (0x118, 0xd61f_0120)], &[]), None);
        assert_eq!(run(&[(0x130, ret), (0x134, beq)], &[]), None);
        assert_eq!(run(&[(0x130, ret), (0x134, beq)], &[0x134]), Some(0x134));
    }

    #[test]
    fn a_comparison_right_before_has_no_way_around_it() {
        let (cmp, nop) = (0xf100_013f, 0xd503_201f);
        let run = |v: &[u32]| made_before(|a| v.get((a / 4) as usize).copied(), 4 * v.len() as u64);
        assert!(run(&[cmp, nop, nop]) && run(&[cmp]));
        for between in [0x5400_0040, 0x9400_0010, 0x1400_0002, 0xb400_0040, 0xd65f_03c0] {
            assert!(!run(&[cmp, between, nop]));
        }
        assert!(!run(&[nop, nop]) && !run(&[]));
    }

    #[test]
    fn keep_compare_and_conditional_together() {
        let words = [
            (4, 0xeb00013f),
            (8, 0x9100054a),
            (12, 0x9100054a),
            (16, 0x5400000b),
            (20, 0xd65f03c0),
        ]
        .into();
        assert!(!live(&words, 4));
        assert!(live(&words, 8));
        assert!(live(&words, 16));
        assert!(!live(&words, 20));
    }
}
