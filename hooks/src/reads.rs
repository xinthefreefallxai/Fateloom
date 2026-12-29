//! Does a function of the game only read? Then nothing is done twice when two mods answer for it and the game's own version is asked
//! too. Looks at the game's ARM64 code in memory, where the recomps keep it (mod_api.h: "guest addresses are host addresses").
//! Anything not known to be harmless counts as writing.
use std::collections::{BTreeMap, BTreeSet};

/// Instructions looked at before giving up.
const LIMIT: usize = 4000;

/// Every address of the function at `entry` and of the functions it calls, when none of it writes anywhere but its own stack.
pub fn only_reads(entry: u64, read: &dyn Fn(u64) -> Option<u32>) -> Option<Vec<u64>> {
    let mut code: BTreeMap<u64, u32> = BTreeMap::new();
    let mut functions = vec![entry];
    let mut known = BTreeSet::from([entry]);
    while let Some(f) = functions.pop() {
        // what this function takes off SP, and how far above SP it reads
        let (mut frame, mut above) = (0i64, -1i64);
        let mut todo = vec![f];
        let mut done = BTreeSet::new();
        while let Some(at) = todo.pop() {
            if !done.insert(at) {
                continue;
            }
            if code.len() >= LIMIT {
                return None;
            }
            let i = read(at)?;
            code.insert(at, i);
            let next = at + 4;
            let rn = i >> 5 & 31;
            let signed = |v: u32, bits: u32| ((v << (32 - bits)) as i32 >> (32 - bits)) as i64;
            let to = |v: u32, bits: u32| at.wrapping_add_signed(signed(v, bits) * 4);
            match i >> 25 & 15 {
                // data processing with an immediate; "sub sp, sp, #n"
                8 | 9 => {
                    if i & 0xff80_03ff == 0xd100_03ff {
                        frame += ((i >> 10 & 0xfff) as i64) << (12 * (i >> 22 & 1));
                    }
                    todo.push(next);
                }
                // data processing with registers, and vectors and floats
                5 | 13 | 7 | 15 => todo.push(next),
                10 | 11 => match () {
                    _ if i >> 26 == 0b000101 => todo.push(to(i & 0x3ff_ffff, 26)),
                    _ if i >> 26 == 0b100101 => {
                        let callee = to(i & 0x3ff_ffff, 26);
                        if known.insert(callee) {
                            functions.push(callee);
                        }
                        todo.push(next);
                    }
                    // b.cond, cbz / cbnz
                    _ if i & 0xff00_0010 == 0x5400_0000 || i & 0x7e00_0000 == 0x3400_0000 => todo.extend([next, to(i >> 5 & 0x7_ffff, 19)]),
                    // tbz / tbnz
                    _ if i & 0x7e00_0000 == 0x3600_0000 => todo.extend([next, to(i >> 5 & 0x3fff, 14)]),
                    // ret
                    _ if i == 0xd65f_03c0 => {}
                    // nop and the other hints
                    _ if i & 0xffff_f01f == 0xd503_201f => todo.push(next),
                    // calls through a pointer (what they reach is not known), traps, system calls and registers
                    _ => return None,
                },
                4 | 6 | 12 | 14 => {
                    let (load, off) = match () {
                        // ldp / stp, and with the base register changed first
                        _ if i & 0x3a00_0000 == 0x2800_0000 => {
                            let size = if i >> 26 & 1 == 1 { 4 << (i >> 30) } else { 4 << (i >> 31) };
                            let off = signed(i >> 15 & 0x7f, 7) * size;
                            if i >> 23 & 7 == 3 && rn == 31 {
                                frame -= off.min(0);
                            }
                            (i >> 22 & 1 == 1, Some(if i >> 23 & 3 == 1 { 0 } else { off }))
                        }
                        // ldr of a constant
                        _ if i & 0x3b00_0000 == 0x1800_0000 => (true, None),
                        // ldr / str of one register
                        _ if i & 0x3a00_0000 == 0x3800_0000 => {
                            let (size, vector, opc) = (i >> 30, i >> 26 & 1 == 1, i >> 22 & 3);
                            let store = opc == 0 || (vector && opc == 2 && size == 0);
                            let scale = if vector && opc >= 2 { 4 } else { size };
                            let near = signed(i >> 12 & 0x1ff, 9);
                            let off = match (i >> 24 & 1, i >> 21 & 1, i >> 10 & 3) {
                                (1, ..) => Some(((i >> 10 & 0xfff) as i64) << scale),
                                (0, 0, 3) => {
                                    if rn == 31 {
                                        frame -= near.min(0);
                                    }
                                    Some(near)
                                }
                                (0, 0, 1) => Some(0),
                                (0, 0, _) => Some(near),
                                (_, 1, 2) => None,
                                _ => return None, // atomics
                            };
                            (!store, off)
                        }
                        // ld1 to ld4, st1 to st4
                        _ if i & 0xbe00_0000 == 0x0c00_0000 => (i >> 22 & 1 == 1, None),
                        _ => return None,
                    };
                    if !load && rn != 31 {
                        return None;
                    }
                    match off {
                        Some(off) if rn == 31 => above = above.max(off),
                        // the frame pointer: its caller's part starts 16 bytes up
                        Some(off) if rn == 29 && off >= 16 && f == entry => return None,
                        _ => {}
                    }
                    todo.push(next);
                }
                _ => return None,
            }
        }
        // arguments on the stack: `call_guest` can't pass those
        if f == entry && above >= frame.max(0) {
            return None;
        }
    }
    Some(code.into_keys().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(code: &[u32]) -> Option<usize> {
        only_reads(0x1000, &|a| code.get((a as usize - 0x1000) / 4).copied()).map(|v| v.len())
    }

    #[test]
    fn functions_that_only_read() {
        const RET: u32 = 0xd65f03c0;
        // ldrb w0, [x0, #8]; add w0, w0, #1
        assert_eq!(check(&[0x39402000, 0x11000400, RET]), Some(3));
        // cbz x0, +12; ldr w0, [x0]; ret; mov w0, #0; ret
        assert_eq!(check(&[0xb4000060, 0xb9400000, RET, 0x52800000, RET]), Some(5));
        // stp x29, x30, [sp, #-16]!; mov x29, sp; bl +12; ldp x29, x30, [sp], #16; ret; ldr s0, [x0]; ret
        assert_eq!(check(&[0xa9bf7bfd, 0x910003fd, 0x94000003, 0xa8c17bfd, RET, 0xbd400000, RET]), Some(7));
        // sub sp, sp, #16; str x0, [sp, #8]; ldr x0, [sp, #8]; add sp, sp, #16
        assert_eq!(check(&[0xd10043ff, 0xf90007e0, 0xf94007e0, 0x910043ff, RET]), Some(5));
    }

    #[test]
    fn functions_that_may_do_more() {
        const RET: u32 = 0xd65f03c0;
        for (what, i) in [
            ("str w1, [x0]", 0xb9000001),
            ("stp x1, x2, [x0]", 0xa9000801),
            ("str q0, [x0]", 0x3d800000),
            ("str x1, [x0, x2]", 0xf8226801),
            ("stur w1, [x0, #-4]", 0xb81fc001),
            ("st1 {v0.16b}, [x0]", 0x4c007000),
            ("ldadd w1, w0, [x0]", 0xb8210000),
            ("ldxr w1, [x0]", 0x885f7c01),
            ("stlr w1, [x0]", 0x889ffc01),
            ("blr x8", 0xd63f0100),
            ("br x8", 0xd61f0100),
            ("svc #0", 0xd4000001),
            ("brk #1", 0xd4200020),
            ("mrs x0, tpidrro_el0", 0xd53bd060),
            ("ldr x0, [sp] (an argument on the stack)", 0xf94003e0),
            ("udf", 0),
        ] {
            assert_eq!(check(&[i, RET]), None, "{what}");
        }
        // a call to a function that writes, a run off the end, a jump out of the known code
        assert_eq!(check(&[0x94000002, RET, 0xb9000001, RET]), None);
        assert_eq!(check(&[0x11000400]), None);
        assert_eq!(check(&[0x14001000]), None);
        // sub sp, sp, #16; ldr x0, [sp, #16]
        assert_eq!(check(&[0xd10043ff, 0xf9400be0, 0x910043ff, RET]), None);
    }
}
