//! Two mods that both replace a function, on the same call: whose answer the game gets.
//!
//! Like Fateloom's tables, cell by cell (core/src/merge.rs): the game's own answer is the base, a mod that gives the same one changed
//! nothing here, and the mod that did change it wins. Only two different changes of one answer need the player's choice.
use std::ffi::c_void;

/// `x[32]` and `v[32]`, the start of the recomps' Ctx (recomp/include/nxrecomp/ctx.h, the same in all three).
pub const WORDS: usize = 32 + 64;
pub type Regs = [u64; WORDS];

pub unsafe fn save(c: *mut c_void) -> Regs {
    c.cast::<Regs>().read_unaligned()
}
pub unsafe fn load(c: *mut c_void, r: &Regs) {
    c.cast::<Regs>().write_unaligned(*r)
}

/// The same value. A 32-bit answer may leave anything its writer's sign made of it in the upper half.
fn same(a: u64, b: u64) -> bool {
    let small = |v: u64| matches!(v >> 32, 0 | 0xffff_ffff);
    a == b || (a as u32 == b as u32 && small(a) && small(b))
}

/// Which of `answers` (registers after each mod, in the order the mods go) the game gets, and whether that hides another mod's
/// change. `start` are the registers the function was called with; `base` is the game's own x0, where it could be asked.
pub fn pick(start: &Regs, answers: &[Regs], base: impl FnOnce() -> Option<u64>) -> (usize, bool) {
    // x0, x1, and all of v0
    let part = |r: &Regs| [r[0], r[1], r[32], r[33]];
    let (s, first) = (part(start), part(&answers[0]));
    let alike = |r: &Regs| {
        let p = part(r);
        same(p[0], first[0]) && p[1..] == first[1..]
    };
    if answers.iter().all(alike) {
        return (0, false);
    }
    // only x0 of the game's own answer is known, so x0 must be all the mods answered with
    let only_x0 = answers.iter().all(|r| part(r)[1..] == s[1..]);
    let changed: Vec<usize> = match only_x0.then(base).flatten() {
        Some(b) => (0..answers.len()).filter(|i| !same(answers[*i][0], b)).collect(),
        // a mod that left all of them alone gave no answer
        None => (0..answers.len()).filter(|i| part(&answers[*i]) != s).collect(),
    };
    let Some(&at) = changed.first() else { return (0, false) };
    let won = part(&answers[at]);
    let hides = changed.iter().any(|i| {
        let p = part(&answers[*i]);
        !same(p[0], won[0]) || p[1..] != won[1..]
    });
    (at, hides)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mod_that_changed_the_answer_wins() {
        let start: Regs = [7; WORDS];
        let x = |v: u64| {
            let mut r = start;
            r[0] = v;
            r
        };
        let v = |f: u64| {
            let mut r = start;
            r[32] = f;
            r
        };
        let p = |a: &[Regs], b| pick(&start, a, || b);
        assert_eq!(p(&[x(5), x(9)], Some(5)), (1, false));
        assert_eq!(p(&[x(9), x(5)], Some(5)), (0, false));
        assert_eq!(p(&[x(5), x(5), x(9)], Some(5)), (2, false));
        assert_eq!(p(&[x(8), x(9)], Some(5)), (0, true));
        assert_eq!(p(&[x(5), x(8), x(9)], Some(5)), (1, true));
        assert_eq!(p(&[x(9), x(9)], Some(5)), (0, false));
        // -1 as a 32-bit number, once with and once without its sign
        assert_eq!(p(&[x(u64::MAX), x(3)], Some(0xffff_ffff)), (1, false));
        // pointers are compared whole
        assert_eq!(p(&[x(0x71_0000_0001), x(3)], Some(0x21_0000_0001)), (0, true));
        // the game's answer is not known: only a mod that gave none is certain
        assert_eq!(p(&[x(7), x(9)], None), (1, false));
        assert_eq!(p(&[x(8), x(9)], None), (0, true));
        // a decimal answer: the game's own can't be read
        assert_eq!(p(&[v(1), v(2)], Some(5)), (0, true));
        assert_eq!(p(&[start, v(2)], Some(5)), (1, false));
    }
}
