//! Describe local AArch64 effects. No guessed types, register names as
//! gameplay concepts, or assumptions that an unreachable path is executed.
use super::{plain, Confidence, Original};
use crate::{
    arm,
    clash::{word, Bytes},
};

const RET: u32 = 0xd65f03c0;
const NOP: u32 = 0xd503201f;

fn mov(w: u32) -> Option<u32> {
    // MOVZ Wd/Xd, #imm16, LSL #0
    (w & 0x7fe00000 == 0x52800000 && w & 31 != 31).then_some((w >> 5) & 65535)
}

fn compare(w: u32) -> Option<u32> {
    // CMP (alias of SUBS to the zero register).
    (w & 0x7f80001f == 0x7100001f)
        .then_some(((w >> 10) & 4095) << if w & 0x400000 != 0 { 12 } else { 0 })
}

fn conditional(w: u32) -> bool {
    (w & 0xff000010 == 0x54000000 && w & 15 < 14)
        || matches!(w & 0x7e000000, 0x34000000 | 0x36000000)
}

fn edit(a: u64, old: u32, new: u32, sites: &[(u64, String, String)]) -> Option<String> {
    if conditional(old) {
        if new == NOP {
            return Some("Removes a conditional jump and continues straight on.".into());
        }
        if new >> 26 == 5 && arm::target(old, a) == arm::target(new, a) {
            return Some("Skips a check and always takes the jump here.".into());
        }
        if conditional(new)
            && ((old ^ new == 1 && old >> 24 == 0x54)
                || (old ^ new == 1 << 24 && old >> 24 != 0x54))
        {
            return Some("Reverses which result takes the jump.".into());
        }
    }
    if arm::calls(old) && new == NOP {
        let name = arm::target(old, a).and_then(|t| {
            sites
                .iter()
                .find(|s| s.0 == t && s.1 == "entryhook" && !s.2.is_empty())
        });
        return Some(match name {
            Some(s) => format!("Removes a call here (PC port's note — {}).", plain(&s.2)),
            None => "No longer calls another function here.".into(),
        });
    }
    if let (Some(x), Some(y)) = (compare(old), compare(new)) {
        if old & 0xff8003ff == new & 0xff8003ff && x != y {
            return Some(format!(
                "Changes the number used in a check from {x} to {y}."
            ));
        }
    }
    if let (Some(x), Some(y)) = (mov(old), mov(new)) {
        if old & 0x8000001f == new & 0x8000001f && x != y {
            return Some(format!("Uses {y} instead of {x} here."));
        }
    }
    if new == RET {
        return Some("Returns immediately at this point.".into());
    }
    if new == NOP {
        return Some("Leaves out a step here.".into());
    }
    if new >> 26 == 0x25 {
        return Some(
            if arm::calls(old) {
                "Changes which function is called here."
            } else {
                "Calls a function here."
            }
            .into(),
        );
    }
    if new >> 26 == 5 {
        return Some("Redirects play to another part of the code here.".into());
    }
    if conditional(new) && !conditional(old) {
        return Some("Adds a conditional jump here.".into());
    }
    None
}

// MOVZ Wd, imm16, LSL #16 followed by FMOV Sd, Wn. Require an
// uninterrupted use in both versions. Otherwise keep the raw instruction.
fn decimal(g: &Original, b: &Bytes, a: u64, old: u32, new: u32) -> Option<String> {
    if old & 0xffe00000 != 0x52a00000
        || new & 0xffe00000 != 0x52a00000
        || old & 31 != new & 31
        || old & 31 == 31
    {
        return None;
    }
    let to_float = |w: u32| {
        let f = f32::from_bits((w >> 5 & 65535) << 16);
        (1e-6..1e7).contains(&f).then_some(f)
    };
    for pc in (a + 4..=a + 16).step_by(4) {
        let w = g.word(pc)?;
        if word(b, Some(w), pc).unwrap_or(Some(w)) != Some(w) {
            return None;
        }
        if w & 0xfffffc00 == 0x1e270000 && (w >> 5) & 31 == old & 31 {
            return Some(format!(
                "Uses {} instead of {} here.",
                to_float(new)?,
                to_float(old)?
            ));
        }
        if w != NOP && !(w & 0x7f800000 == 0x52800000 && w & 31 != old & 31) {
            break;
        }
    }
    None
}

fn outside(g: &Original, pc: u64) -> bool {
    let end = g.code.image_end;
    end != 0 && pc.wrapping_sub(super::MAIN_BASE) >= end
}

// Only compare complete straight paths. PC-relative operands, calls,
// conditional flow and missing words disqualify a match.
fn path(g: &Original, b: &Bytes, a: u64) -> Option<(Vec<u32>, Option<u64>)> {
    let w = word(b, g.word(a), a)??;
    if w >> 26 != 5 {
        return None;
    }
    let mut pc = arm::target(w, a)?;
    let mut body = Vec::new();
    for _ in 0..12 {
        if !g.addition(pc) {
            return (!body.is_empty() && g.word(pc).is_some()).then_some((body, Some(pc)));
        }
        let w = word(b, g.word(pc), pc)??;
        if w >> 26 == 5 {
            pc = arm::target(w, pc)?;
            continue;
        }
        if !arm::known(w)
            || arm::calls(w)
            || arm::reach(w, pc).is_some()
            || arm::page(w, pc).is_some()
        {
            return None;
        }
        body.push(w);
        if w == RET {
            return Some((body, None));
        }
        if !arm::goes_on(w) {
            return None;
        }
        pc += 4;
    }
    None
}

pub(super) fn same_path(g: &Original, b: &Bytes, c: &Bytes, a: u64) -> bool {
    path(g, b, a).is_some_and(|p| Some(p) == path(g, c, a))
}

/// Follow only the mod's own direct transfers. A call, conditional branch,
/// missing word or loop ends our evidence for a simple return.
fn addition(
    g: &Original,
    b: &Bytes,
    at: u64,
    w: u32,
    details: &mut Vec<String>,
) -> Option<(String, Confidence)> {
    if !matches!(w >> 26, 5 | 0x25) {
        return None;
    }
    let mut pc = arm::target(w, at)?;
    if outside(g, pc) {
        let s = if !arm::calls(w) {
            "Jumps out of the game's main code file here. Fateloom can't see what runs there."
        } else if g.word(at).is_some_and(arm::calls) {
            "Calls code outside the game's main code file instead of the game's own function. Fateloom can't see what it does."
        } else {
            "Calls code outside the game's main code file here. Fateloom can't see what it does."
        };
        return Some((s.into(), Confidence::Partial));
    }
    let mut body = vec![];
    let mut seen = Vec::new();
    for _ in 0..12 {
        if !g.addition(pc) || seen.contains(&pc) {
            break;
        }
        let Some(Some(ins)) = word(b, g.word(pc), pc) else {
            break;
        };
        if !arm::known(ins) {
            break;
        }
        seen.push(pc);
        details.push(format!("Added 0x{pc:x}  {}", arm::text(ins, pc)));
        if ins >> 26 == 5 {
            pc = arm::target(ins, pc)?;
            continue;
        }
        body.push(ins);
        if !arm::goes_on(ins) || arm::calls(ins) || arm::target(ins, pc).is_some() {
            break;
        }
        pc += 4;
    }
    if seen.is_empty() {
        return None;
    }
    let call = arm::calls(w);
    let action = if call {
        "Calls added code"
    } else {
        "Jumps to added code"
    };
    if let [v, RET] = body.as_slice() {
        if let Some(n) = mov(*v).filter(|_| v & 31 == 0) {
            return Some((format!("{action} that returns {n}."), Confidence::Known));
        }
    }
    if !call
        && pc == at + 4
        && seen.last().is_some_and(|&last| {
            word(b, g.word(last), last)
                .flatten()
                .is_some_and(|i| i >> 26 == 5)
        })
    {
        let n = body.len();
        let text=match g.word(at){
            Some(old) if arm::reach(old,at).is_none() && arm::page(old,at).is_none() && body.last()==Some(&old)=>format!("Adds {} steps before this one, then continues as the game does.",n-1),
            Some(old) if !body.contains(&old)=>format!("Replaces this step with {n} steps of its own, then continues with the game's next step."),
            _=>format!("Runs {n} steps of its own here, then continues with the game's next step.")
        };
        return Some((text, Confidence::Partial));
    }
    let through = match body.last().copied() {
        Some(i) if arm::calls(i) => {
            format!(" It reaches a call after {} added steps.", body.len() - 1)
        }
        Some(i) if conditional(i) => match body.iter().rev().nth(1).and_then(|&w| compare(w)) {
            Some(n) if i >> 24 == 0x54 => format!(" It checks against {n} before choosing a path."),
            _ => format!(" It reaches a check after {} added steps.", body.len() - 1),
        },
        Some(RET) => " It reaches a return.".into(),
        _ => String::new(),
    };
    Some((
        format!("{action}.{through} The result in play isn't known."),
        Confidence::Partial,
    ))
}

pub(super) fn describe(
    g: &Original,
    b: &Bytes,
    places: &[u64],
    sites: &[(u64, String, String)],
    details: &mut Vec<String>,
) -> (String, Confidence) {
    let mut effects = vec![];
    let mut unknown = 0;
    let mut certainty = Confidence::Known;
    let mut changed = 0;
    if places.is_empty() {
        return (
            "The change is outside the part shown.".into(),
            Confidence::Unknown,
        );
    }
    let mut skip = None;
    for &a in places {
        if skip == Some(a) {
            continue;
        }
        let Some((old, new)) = g
            .word(a)
            .and_then(|old| Some((old, word(b, Some(old), a)??)))
        else {
            unknown += 1;
            continue;
        };
        if old == new {
            continue;
        }
        changed += 1;
        if let Some((effect, c)) = addition(g, b, a, new, details) {
            effects.push(effect);
            certainty = certainty.min(c);
            continue;
        }
        if let Some(effect) = decimal(g, b, a, old, new) {
            effects.push(effect);
            continue;
        }
        if let Some(n) = mov(new).filter(|_| new & 31 == 0) {
            let next = g.word(a + 4);
            if word(b, next, a + 4).unwrap_or(next) == Some(RET)
                && (next == Some(RET) || places.contains(&(a + 4)))
            {
                skip = Some(a + 4);
                let start = g.padding().function(a).is_some_and(|(s, _)| s == a);
                effects.push(if start {
                    format!("Replaces the function with an immediate return of {n}.")
                } else {
                    format!("Returns {n} on reaching this point.")
                });
                continue;
            }
        }
        if let Some(s) = edit(a, old, new, sites) {
            effects.push(s)
        } else {
            unknown += 1
        }
    }
    if changed == 0 && unknown == 0 && !places.is_empty() {
        return (
            "Keeps the game's instructions here.".into(),
            Confidence::Known,
        );
    }
    if effects.is_empty() {
        let effect = if changed == 0 {
            "Can't read the changed instructions here.".into()
        } else {
            format!(
                "Changes {changed} instruction{} here. The result in play isn't known.",
                if changed == 1 { "" } else { "s" }
            )
        };
        return (effect, Confidence::Unknown);
    }
    let mut counts = Vec::<(String, usize)>::new();
    for e in effects {
        if let Some(t) = counts.iter_mut().find(|t| t.0 == e) {
            t.1 += 1
        } else {
            counts.push((e, 1))
        }
    }
    let mut effects = vec![];
    let mut extra = 0;
    for (s, n) in counts {
        let text = if n == 1 {
            s
        } else {
            format!("{} ({n} places).", s.trim_end_matches('.'))
        };
        if effects.len() < 3 {
            effects.push(text)
        } else {
            extra += n;
            details.push(text)
        }
    }
    if extra > 0 {
        effects.push(format!("{extra} more changes are listed under --details."))
    }
    if unknown > 0 {
        certainty = Confidence::Partial;
        effects.push(format!("{unknown} more changes here aren't understood."))
    }
    (effects.join(" "), certainty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{code::MAIN_BASE as A, movehook::Code};
    #[test]
    fn counts_and_direct_uses() {
        let mut game = Code::new("test".into(), vec![0x7100041f; 5]);
        game.image_end = 20;
        let g = Original::new(game);
        let show = |data: &[u32]| {
            let b = (A..)
                .zip(data.iter().flat_map(|x| x.to_le_bytes()))
                .collect();
            describe(
                &g,
                &b,
                &(0..data.len())
                    .map(|i| A + i as u64 * 4)
                    .collect::<Vec<_>>(),
                &[],
                &mut vec![],
            )
            .0
        };
        assert!(show(&[0x7100241f; 5]).contains("5 places"));
        assert!(show(&[0x7100041f, 1, 0x7100041f]).contains("1 instruction here"));
        assert_eq!(
            show(&[0x52800020, RET]),
            "Returns 1 on reaching this point."
        );
        assert!(show(&[0x14000020]).contains("out of"));
        let g = Original::new(Code::new("test".into(), vec![0, 0x1e270000]));
        assert_eq!(
            decimal(&g, &Bytes::new(), A, 0x52a88e00, 0x52a88f00).as_deref(),
            Some("Uses 992 instead of 960 here.")
        );
    }
    #[test]
    fn exact_checks_only() {
        let cmp = 0x7100001f;
        assert!(edit(A, cmp | 5 << 10, cmp | 99 << 10, &[])
            .unwrap()
            .contains("5 to 99"));
        assert_eq!(edit(A, cmp, cmp | 32, &[]), None);
        assert!(edit(A, 0x54000040, 0x14000002, &[])
            .unwrap()
            .contains("always"));
        assert!(!edit(A, 0x54000040, 0x14000003, &[])
            .unwrap()
            .contains("always"));
        assert!(edit(A, 0x94000001, NOP, &[]).unwrap().contains("No longer"));
        assert_eq!(edit(A, 0x5400000e, 0x5400000f, &[]), None);
    }
    #[test]
    fn no_guessed_boolean_or_return_after_a_branch() {
        let g = Original::new(Code::new("test".into(), vec![NOP, RET, 0, 0]));
        let mut b = Bytes::new();
        for (a, w) in [(A, 0x14000002u32), (A + 8, 0x52800020), (A + 12, RET)] {
            b.extend((a..).zip(w.to_le_bytes()))
        }
        let check = |b: &Bytes| describe(&g, b, &[A], &[], &mut vec![]);
        assert_eq!(
            check(&b),
            (
                "Jumps to added code that returns 1.".into(),
                Confidence::Known
            )
        );
        assert!(same_path(&g, &b, &b, A));
        let mut other = b.clone();
        other.extend((A + 8..).zip(0x52800040u32.to_le_bytes()));
        assert!(!same_path(&g, &b, &other, A));
        b.extend((A + 8..).zip(0x54000020u32.to_le_bytes()));
        assert_eq!(check(&b).1, Confidence::Partial);
        b.extend((A + 8..).zip(0x14000000u32.to_le_bytes()));
        assert_eq!(check(&b).1, Confidence::Partial);
    }
}
