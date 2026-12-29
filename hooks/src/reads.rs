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
        // (address, how much of the stack this function has taken there)
        let mut todo = vec![(f, 0i64)];
        let mut done: BTreeMap<u64, i64> = BTreeMap::new();
        while let Some((at, mut depth)) = todo.pop() {
            match done.insert(at, depth) {
                Some(d) if d == depth => continue,
                Some(_) => return None,
                None => {}
            }
            if code.len() >= LIMIT {
                return None;
            }
            let i = read(at)?;
            code.insert(at, i);
            let next = at + 4;
            let (rd, rn) = (i & 31, i >> 5 & 31);
            let signed = |v: u32, bits: u32| ((v << (32 - bits)) as i32 >> (32 - bits)) as i64;
            let to = |v: u32, bits: u32| at.wrapping_add_signed(signed(v, bits) * 4);
            match i >> 25 & 15 {
                // data processing with an immediate
                8 | 9 => {
                    let add = i & 0x1f80_0000 == 0x1100_0000 || i & 0x1f80_0000 == 0x1180_0000;
                    let flags = i >> 29 & 1 == 1;
                    if add && rn == 31 && !flags {
                        // SP moves, or x29 gets it; its address anywhere else is lost track of
                        let n = ((i >> 10 & 0xfff) as i64) << (12 * (i >> 22 & 1));
                        match rd {
                            _ if i >> 31 == 0 => return None,
                            31 => depth += if i >> 30 & 1 == 1 { n } else { -n },
                            29 => {}
                            _ => return None,
                        }
                    } else if rd == 31 && !flags && (add || i & 0x1f80_0000 == 0x1200_0000) {
                        return None; // SP set from something else
                    }
                    todo.push((next, depth));
                }
                // data processing with registers ("add x0, sp, x1, uxtx" is lost track of too), and vectors and floats
                5 | 13 => {
                    if i & 0x1f20_0000 == 0x0b20_0000 && (rn == 31 || (rd == 31 && i >> 29 & 1 == 0)) {
                        return None;
                    }
                    todo.push((next, depth));
                }
                7 | 15 => todo.push((next, depth)),
                10 | 11 => match () {
                    _ if i >> 26 == 0b000101 => todo.push((to(i & 0x3ff_ffff, 26), depth)),
                    _ if i >> 26 == 0b100101 => {
                        let callee = to(i & 0x3ff_ffff, 26);
                        if known.insert(callee) {
                            functions.push(callee);
                        }
                        todo.push((next, depth));
                    }
                    // b.cond, cbz / cbnz
                    _ if i & 0xff00_0010 == 0x5400_0000 || i & 0x7e00_0000 == 0x3400_0000 => todo.extend([(next, depth), (to(i >> 5 & 0x7_ffff, 19), depth)]),
                    // tbz / tbnz
                    _ if i & 0x7e00_0000 == 0x3600_0000 => todo.extend([(next, depth), (to(i >> 5 & 0x3fff, 14), depth)]),
                    // ret
                    _ if i == 0xd65f_03c0 => {}
                    // nop and the other hints
                    _ if i & 0xffff_f01f == 0xd503_201f => todo.push((next, depth)),
                    // calls through a pointer (what they reach is not known), traps, system calls and registers
                    _ => return None,
                },
                4 | 6 | 12 | 14 => {
                    // where it reads or writes from the base register, how many bytes, and what it then adds to that register
                    let (load, off, bytes, moves) = match () {
                        // ldp / stp
                        _ if i & 0x3a00_0000 == 0x2800_0000 => {
                            let size = if i >> 26 & 1 == 1 { 4 << (i >> 30) } else { 4 << (i >> 31) };
                            let off = signed(i >> 15 & 0x7f, 7) * size;
                            let (off, moves) = match i >> 23 & 3 {
                                1 => (0, off),
                                3 => (off, off),
                                _ => (off, 0),
                            };
                            (i >> 22 & 1 == 1, Some(off), 2 * size, moves)
                        }
                        // ldr of a constant
                        _ if i & 0x3b00_0000 == 0x1800_0000 => {
                            todo.push((next, depth));
                            continue;
                        }
                        // ldr / str of one register
                        _ if i & 0x3a00_0000 == 0x3800_0000 => {
                            let (size, vector, opc) = (i >> 30, i >> 26 & 1 == 1, i >> 22 & 3);
                            let store = opc == 0 || (vector && opc == 2 && size == 0);
                            let scale = if vector && opc >= 2 { 4 } else { size };
                            let near = signed(i >> 12 & 0x1ff, 9);
                            let (off, moves) = match (i >> 24 & 1, i >> 21 & 1, i >> 10 & 3) {
                                (1, ..) => (Some(((i >> 10 & 0xfff) as i64) << scale), 0),
                                (0, 0, 3) => (Some(near), near),
                                (0, 0, 1) => (Some(0), near),
                                (0, 0, _) => (Some(near), 0),
                                (_, 1, 2) => (None, 0),
                                _ => return None, // atomics
                            };
                            (!store, off, 1i64 << scale, moves)
                        }
                        // ld1 to ld4, st1 to st4
                        _ if i & 0xbe00_0000 == 0x0c00_0000 => (i >> 22 & 1 == 1, None, 0, 0),
                        _ => return None,
                    };
                    match off {
                        // inside what the function took: not its caller's part, where arguments can be, which `call_guest` can't pass
                        Some(off) if rn == 31 && {
                            // "[sp, #-16]!" first takes the room, then writes to it
                            let (depth, off) = if moves != 0 && off == moves { (depth - moves, 0) } else { (depth, off) };
                            off >= 0 && off + bytes <= depth
                        } => depth -= moves,
                        _ if rn == 31 || !load => return None,
                        // the frame pointer: its caller's part starts 16 bytes up
                        Some(off) if rn == 29 && off >= 16 => return None,
                        _ => {}
                    }
                    todo.push((next, depth));
                }
                _ => return None,
            }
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
            ("add x8, sp, #0", 0x910003e8),
            ("add x8, sp, x1, uxtx", 0x8b2163e8),
            ("mov sp, x0", 0x9100001f),
            ("and sp, x0, #-16", 0x927cec1f),
            ("ldr x0, [sp, x1]", 0xf8616be0),
            ("str x1, [sp] (no room taken)", 0xf90003e1),
            ("str x1, [sp, #-8] (below the stack)", 0xf81f83e1),
            ("udf", 0),
        ] {
            assert_eq!(check(&[i, RET]), None, "{what}");
        }
        // a call to a function that writes, a run off the end, a jump out of the known code
        assert_eq!(check(&[0x94000002, RET, 0xb9000001, RET]), None);
        assert_eq!(check(&[0x11000400]), None);
        assert_eq!(check(&[0x14001000]), None);
        // ldr w8, [sp]; stp x29, x30, [sp, #-32]!
        assert_eq!(check(&[0xb94003e8, 0xa9be7bfd, 0xa8c27bfd, RET]), None);
        // stp x29, x30, [sp, #-16]!; mov sp, x0; str x1, [sp]
        assert_eq!(check(&[0xa9bf7bfd, 0x9100001f, 0xf90003e1, RET]), None);
        // sub sp, sp, #16; ldr x0, [sp, #16]
        assert_eq!(check(&[0xd10043ff, 0xf9400be0, 0x910043ff, RET]), None);
    }
}
