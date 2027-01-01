//! Proof from the two images. Do not import Graph, Route, Space or the
//! relocation decoder here. Pair each source PC with the PC reached by
//! following the installed bytes, starting only at fixed entry points.
use super::*;
use std::collections::BTreeSet as Set;
type Words = BTreeMap<u64, u32>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Ref {
    Branch,
    Address,
    Page,
    Load(usize),
}

fn decode(a: u64, w: u32) -> Option<(Ref, u64, u32)> {
    // Sign extend by subtracting the sign bit after toggling it.
    let rel = |n: u32, bits: u32| {
        let sign = 1 << (bits - 1);
        i64::from((n & (sign * 2 - 1)) ^ sign) - i64::from(sign)
    };
    let (kind, mask, d) = match w >> 24 {
        0x14..=0x17 | 0x94..=0x97 => (Ref::Branch, 0xfc000000, 4 * rel(w, 26)),
        0x54 if w & 16 == 0 => (Ref::Branch, 0xff00001f, 4 * rel(w >> 5, 19)),
        0x34 | 0x35 | 0xb4 | 0xb5 => (Ref::Branch, 0xff00001f, 4 * rel(w >> 5, 19)),
        0x36 | 0x37 | 0xb6 | 0xb7 => (Ref::Branch, 0xfff8001f, 4 * rel(w >> 5, 14)),
        0x10 | 0x30 | 0x50 | 0x70 | 0x90 | 0xb0 | 0xd0 | 0xf0 => {
            let d = rel(((w >> 5) << 2) | (w >> 29 & 3), 21);
            if w >> 31 == 1 {
                return Some((
                    Ref::Page,
                    (a & !4095).wrapping_add_signed(d * 4096),
                    w & 0x9f00001f,
                ));
            }
            (Ref::Address, 0x9f00001f, d)
        }
        x if x & 0x3b == 0x18 => {
            let n = match x {
                0x18 | 0x1c | 0x98 => 1,
                0x58 | 0x5c => 2,
                0x9c => 4,
                _ => 0,
            };
            (Ref::Load(n), 0xff00001f, 4 * rel(w >> 5, 19))
        }
        _ => return None,
    };
    Some((kind, a.wrapping_add_signed(d), w & mask))
}

fn continues(w: u32) -> bool {
    w >= 65536
        && w >> 26 != 5
        && !matches!(w & 0xffe0001f, 0xd4200000 | 0xd4400000)
        && (w >> 25 != 0x6b || (w >> 21) & 15 == 1)
}
fn edges(a: u64, w: u32) -> impl Iterator<Item = u64> {
    let jump = decode(a, w).and_then(|(k, t, _)| (k == Ref::Branch).then_some(t));
    jump.into_iter().chain(continues(w).then_some(a + 4))
}

// Reuse the checked unwind record reader, never the planner's free list or
// its scan for references. This is shared by all plans for the same dump.
#[derive(Default)]
pub(super) struct Ground {
    pub(super) free: Set<u64>,
    pub(super) fixed: Set<u64>,
}
impl Ground {
    fn read(g: &Original) -> Self {
        let code = &g.code;
        let mut map = Self::default();
        let frames = padding::Padding::frames(code).unwrap_or_default().frames;
        let end = g.text_limit();
        let mut named = vec![false; ((end - MAIN_BASE) / 4) as usize];
        let mut mark = |a: u64| {
            if let Some(i) = a
                .checked_sub(MAIN_BASE)
                .and_then(|n| named.get_mut((n / 4) as usize))
            {
                *i = true;
            }
        };
        let mut pages = Set::new();
        for (i, &w) in code.words.iter().enumerate() {
            let a = MAIN_BASE + 4 * i as u64;
            if let Some((k, t, _)) = decode(a, w) {
                match k {
                    Ref::Page => {
                        if let Some(&n) = code.words.get(i + 1).filter(|&&n| {
                            n >> 22 == 0x244 && n & 31 == w & 31 && n >> 5 & 31 == w & 31
                        }) {
                            mark(t + u64::from(n >> 10 & 4095))
                        } else if (MAIN_BASE..end).contains(&t) {
                            pages.insert(t);
                        }
                    }
                    Ref::Load(n) => {
                        for i in 0..n.max(1) {
                            mark(t + 4 * i as u64)
                        }
                    }
                    _ => mark(t),
                }
            }
        }
        let mut possible = vec![false; ((end - MAIN_BASE) / 4) as usize];
        for b in &code.data_parts {
            for v in b.chunks_exact(8) {
                let x = u64::from_le_bytes(v.try_into().unwrap());
                mark(x);
                mark(x.wrapping_add(MAIN_BASE));
            }
            for v in b.chunks_exact(4) {
                let x = u32::from_le_bytes(v.try_into().unwrap()) as usize;
                if let Some(slot) = possible.get_mut(x >> 2) {
                    *slot = true
                }
            }
        }
        let used = |a: u64| named[((a - MAIN_BASE) / 4) as usize] || pages.contains(&(a & !4095));
        let reserved = |a: u64| used(a) || possible[((a - MAIN_BASE) / 4) as usize];
        for pair in frames.windows(2) {
            let (start, stop) = (pair[0].1, pair[1].0);
            if stop <= start || stop - start > 28 {
                continue;
            }
            let prev = g.word(start - 4).unwrap_or(0);
            if !(prev >> 26 == 5
                || matches!(prev, 0xd65f03c0 | 0xd65f0bff | 0xd65f0fff)
                || prev & 0xfffffc1f == 0xd61f0000)
                || (start..stop)
                    .step_by(4)
                    .any(|a| used(a) || g.word(a) != Some(0))
            {
                map.fixed.extend((start..stop).step_by(4));
            } else if !(start..stop).step_by(4).any(reserved) {
                map.free.extend((start..stop).step_by(4));
            }
        }
        for a in (g.text_end()..end).step_by(4) {
            if reserved(a) {
                map.fixed.insert(a);
            } else {
                map.free.insert(a);
            }
        }
        map
    }
}

fn value(g: &Original, b: &Bytes, a: u64) -> u32 {
    let mut v = g.word(a).unwrap_or(0).to_le_bytes();
    for (i, x) in v.iter_mut().enumerate() {
        if let Some(&y) = b.get(&(a + i as u64)) {
            *x = y
        }
    }
    u32::from_le_bytes(v)
}

// Independently propagate possible indexed addresses *forward* from
// register additions and subtractions, until overwritten or used by BR.
fn computed_branches(words: &Words) -> Set<u64> {
    let regs: Set<_> = words
        .values()
        .filter(|w| **w >> 10 == 0x3587c0 && **w & 31 == 0)
        .map(|w| w >> 5 & 31)
        .collect();
    if regs.is_empty() {
        return Set::new();
    }
    let jumps: Set<_> = words
        .iter()
        .filter_map(|(&a, &w)| match decode(a, w) {
            Some((Ref::Branch, t, _)) if w >> 26 != 0x25 => Some(t),
            _ => None,
        })
        .collect();
    let replaces = |w: u32, r| {
        w & 31 == r
            && w & 0x3bc00000 != 0x39000000
            && w & 0xfffffc1f != 0xd63f0000
            && w != 0xd503201f
            && !matches!(decode(0, w), Some((Ref::Branch, _, _)))
    };
    let immediate = |at: u64, r| {
        for i in 1..=16 {
            let a = at.wrapping_sub(i * 4);
            let Some(&w) = words.get(&a) else {
                return false;
            };
            if jumps.contains(&(a + 4))
                || !continues(w)
                || w >> 26 == 0x25
                || w & 0xfffffc1f == 0xd63f0000
            {
                return false;
            }
            if replaces(w, r) && w >> 23 & 255 != 0xe5 {
                return w >> 23 & 255 == 0xa5;
            }
        }
        false
    };
    let mut work = Vec::new();
    for (&pc, &w) in words {
        if w & 0xbf000000 == 0x8b000000
            && regs.contains(&(w & 31))
            && !immediate(pc, w >> 5 & 31)
            && !immediate(pc, w >> 16 & 31)
        {
            work.push((pc + 4, w & 31));
        }
    }
    let mut seen = Set::new();
    let mut out = Set::new();
    while let Some((pc, r)) = work.pop() {
        let Some(&w) = words.get(&pc) else { continue };
        if !seen.insert((pc, r)) {
            continue;
        }
        if w == 0xd61f0000 | (r << 5) {
            out.insert(pc);
        } else if !replaces(w, r) {
            work.extend(
                edges(pc, w)
                    .filter(|&t| w >> 26 != 0x25 || t == pc + 4)
                    .map(|t| (t, r)),
            );
        }
    }
    out
}

#[derive(Default)]
struct Source {
    words: Words,
    added: Set<u64>,
    fixed: Set<u64>,
    entries: Set<u64>,
    named: BTreeMap<u64, Set<u64>>,
    pages: Set<u64>,
    /// Where the ways around hooks lead: the patch's own destination and the one in the image.
    around: Vec<(u64, u64)>,
}
impl Source {
    fn trace(&self, lost: &Set<u64>, external: bool) -> Set<u64> {
        let mut q: Vec<_> = self
            .words
            .keys()
            .filter(|a| !self.added.contains(a) && !lost.contains(a))
            .copied()
            .collect();
        if external {
            q.extend(self.entries.intersection(&self.added).copied());
            q.extend(self.around.iter().map(|x| x.0).filter(|t| self.added.contains(t)));
        }
        let mut seen = Set::new();
        while let Some(a) = q.pop() {
            if !seen.insert(a) {
                continue;
            }
            q.extend(edges(a, self.words[&a]).filter(|t| self.added.contains(t)));
            if external {
                if let Some(named) = self.named.get(&a) {
                    q.extend(named.intersection(&self.added).copied());
                }
            }
        }
        seen
    }

    fn pools(&self, live: &Set<u64>) -> Set<u64> {
        let mut pools = Set::new();
        for &a in live {
            if let Some((Ref::Load(n), t, _)) = decode(a, self.words[&a]) {
                let mut span = (0..n).map(|k| t + 4 * k as u64);
                if span.clone().all(|t| self.added.contains(&t)) {
                    pools.extend(&mut span);
                }
            }
        }
        pools
    }

    fn read(g: &Original, b: &Bytes, ground: &Ground) -> Self {
        let mut s = Self::default();
        for &a in b.range(..g.text_limit()).map(|(a, _)| a) {
            let a = a & !3;
            if s.words.contains_key(&a) {
                continue;
            }
            let w = value(g, b, a);
            s.words.insert(a, w);
            if g.addition(a) {
                s.added.insert(a);
                if ground.fixed.contains(&a) {
                    s.entries.insert(a);
                }
                if (a..a + 4).any(|v| !b.contains_key(&v)) {
                    s.fixed.insert(a);
                }
                if w & 0x3f000000 == 0x08000000
                    || w >> 25 == 0x6b
                        && !matches!(w, 0xd65f03c0 | 0xd65f0bff | 0xd65f0fff)
                        && (w >> 10 != 0x358fc0 || w & 31 != 0)
                {
                    s.fixed.insert(a);
                }
            }
            if let Some((Ref::Page, t, _)) = decode(a, w) {
                let n = value(g, b, a + 4);
                if n >> 22 == 0x244 && n & 31 == w & 31 && n >> 5 & 31 == w & 31 {
                    s.named
                        .entry(a)
                        .or_default()
                        .insert(t + u64::from(n >> 10 & 4092));
                } else if n & 0x7f80001f == 0x52800000 | (w & 31) {
                    s.fixed.insert(a);
                } else {
                    s.pages.insert(t);
                    s.named
                        .entry(a)
                        .or_default()
                        .extend(b.range(t..t + 4096).map(|(pc, _)| pc & !3));
                }
            }
            if w & 0x7f000000 == 0x11000000 || w & 0x3b000000 == 0x39000000 {
                for p in (a - 64..a).step_by(4) {
                    let v = g.word(p).unwrap_or(0);
                    if v & 31 == w >> 5 & 31 {
                        if let Some((Ref::Page, t, _)) = decode(p, v) {
                            s.pages.insert(t);
                            s.named
                                .entry(a)
                                .or_default()
                                .extend(b.range(t..t + 4096).map(|(pc, _)| pc & !3));
                        }
                    }
                }
            }
        }
        let mut last = 0;
        let mut start = 0;
        let byte = |p: u64| {
            b.get(&p)
                .copied()
                .or_else(|| {
                    g.code.data_parts.iter().enumerate().find_map(|(i, d)| {
                        let n = p.checked_sub(MAIN_BASE + g.code.parts.get(i + 1)?.0)?;
                        d.get(n as usize).copied()
                    })
                })
                .unwrap_or(0)
        };
        for (&a, _) in b.range(g.text_limit()..) {
            if a != last + 1 {
                start = a;
            }
            for p in (a - 3).max(last + 1)..=a {
                let x = u32::from_le_bytes([byte(p), byte(p + 1), byte(p + 2), byte(p + 3)]);
                for base in [p, start, MAIN_BASE] {
                    let t = base.wrapping_add_signed(x as i32 as i64);
                    if (MAIN_BASE..g.text_limit()).contains(&t) {
                        s.entries.insert(t & !3);
                    }
                }
            }
            last = a;
        }
        let code = s.trace(&Set::new(), false);
        let pools = s.pools(&code);
        for (&a, &w) in &s.words {
            if !code.contains(&a) {
                s.entries.insert(MAIN_BASE + u64::from(w));
            }
            if matches!(decode(a, w), Some((Ref::Address, _, _))) {
                let t = decode(a, w).unwrap().1 & !3;
                s.named.entry(a).or_default().insert(t);
            }
        }
        let mut stopped = false;
        let mut last = 0;
        for &a in &s.added {
            let w = s.words[&a];
            stopped = (last == a - 4 && stopped
                || s.words.get(&(a - 4)).is_some_and(|&v| !continues(v)))
                && (w == 0xd503201f || w & 0x7fe0ffe0 == 0x2a0003e0)
                && !code.contains(&a)
                && !pools.contains(&a)
                && !s.pages.contains(&(a & !4095))
                && !s.entries.contains(&a)
                && !s.named.values().any(|r| r.contains(&a))
                && !s
                    .words
                    .iter()
                    .any(|(&p, &v)| decode(p, v).is_some_and(|(_, t, _)| t == a));
            last = a;
            if code.contains(&a) || pools.contains(&a) {
                continue;
            }
            let w = s.words[&a];
            if w != 0xd65f03c0 {
                s.fixed.insert(a);
            }
            if continues(w) && !stopped {
                s.entries.insert(a + 4);
            }
            if let Some((k, t, _)) = decode(a, w) {
                // An indexed jump can enter any branch in an otherwise
                // unreachable row. Count neither literal pools nor calls.
                let row = w >> 26 == 5
                    && [a - 4, a + 4].into_iter().any(|pc| {
                        s.added.contains(&pc)
                            && !code.contains(&pc)
                            && !pools.contains(&pc)
                            && s.words[&pc] >> 26 == 5
                    });
                if k == Ref::Branch
                    && !row
                    && s.words.get(&(a - 4)).is_some_and(|&v| !continues(v))
                    && !s.entries.contains(&a)
                    && !s.named.values().any(|set| set.contains(&a))
                {
                    continue;
                }
                let n = if let Ref::Load(n) = k { n.max(1) } else { 1 };
                if k != Ref::Page {
                    s.entries.extend((0..n).map(|i| (t & !3) + 4 * i as u64));
                }
            }
        }
        for pc in computed_branches(&s.words) {
            s.named.entry(pc).or_default().extend(&s.added);
        }
        for (&a, refs) in &s.named {
            if !code.contains(&a) {
                s.entries.extend(refs);
            }
        }
        s.fixed.extend(&s.entries);
        for refs in s.named.values() {
            s.fixed.extend(refs);
        }
        s
    }
}

struct Proof<'a> {
    g: &'a Original,
    ground: &'a Ground,
    image: &'a Bytes,
    used: Set<u64>,
    busy: Set<u64>,
    pages: Set<u64>,
}

impl Proof<'_> {
    fn place(&mut self, pc: u64, old: Option<u64>) -> Result<(), u64> {
        if old != Some(pc)
            && (!self.ground.free.contains(&pc)
                || self.busy.contains(&pc)
                || self.pages.contains(&(pc & !4095)))
        {
            return Err(pc);
        }
        self.used.insert(pc);
        Ok(())
    }

    /// Read a way around a hook word by word: the instruction before the hook, the
    /// patched one, and back. Each is the patch's own, or the game's where it has none.
    fn around(&mut self, s: &Source, at: u64, spot: u64) -> Result<Vec<(u64, u64)>, u64> {
        let now = |a| value(self.g, self.image, a);
        let jump = |a| match decode(a, now(a)) {
            Some((Ref::Branch, t, _)) if now(a) >> 26 == 5 => Ok(t),
            _ => Err(spot),
        };
        let start = jump(at)?;
        let (mut pc, mut to) = (start, Vec::new());
        for a in [at, spot] {
            let w = s.words.get(&a).copied().or_else(|| self.g.word(a)).ok_or(spot)?;
            if a == spot && arm::goes_on(w) {
                to.push((spot + 4, spot + 4));
            }
            match decode(a, w) {
                None if now(pc) == w => pc += 4,
                Some((Ref::Page, t, op)) if decode(pc, now(pc)) == Some((Ref::Page, t, op)) => pc += 4,
                Some((Ref::Branch, t, op)) if w & 0x7c000000 == 0x14000000 => match decode(pc, now(pc)) {
                    Some((Ref::Branch, u, op2)) if op == op2 => {
                        to.push((t, u));
                        pc += 4;
                    }
                    _ => return Err(spot),
                },
                // the condition goes two on, where the jump is; else over it
                Some((Ref::Branch, t, op)) if decode(pc, now(pc)) == Some((Ref::Branch, pc + 8, op)) && jump(pc + 4)? == pc + 12 => {
                    to.push((t, jump(pc + 8)?));
                    pc += 12;
                }
                _ => return Err(spot),
            }
        }
        if jump(pc)? != spot + 4 {
            return Err(spot);
        }
        self.used.insert(at);
        for a in (start..=pc).step_by(4) {
            if !self.ground.free.contains(&a) || !self.used.insert(a) {
                return Err(a);
            }
        }
        Ok(to)
    }

    /// Where each of these goes in the image, past a connecting jump.
    fn follow(
        &mut self,
        s: &Source,
        code: &Set<u64>,
        live: &Set<u64>,
        mapped: &Words,
        next: Vec<(u64, u64)>,
        work: &mut Vec<(u64, u64)>,
    ) -> Result<(), u64> {
        for (t, mut u) in next {
            // Only a new unconditional branch, in proven free space,
            // can stand between an instruction and its successor.
            if t != u && (MAIN_BASE..self.g.text_limit()).contains(&u) {
                let v = value(self.g, self.image, u);
                if v >> 26 == 5
                    && self.ground.free.contains(&u)
                    && (!s.added.contains(&t)
                        || s.words[&t] >> 26 != 5
                        || mapped
                            .get(&t)
                            .is_some_and(|&at| MAIN_BASE + u64::from(at) != u))
                {
                    self.place(u, None)?;
                    u = decode(u, v).unwrap().1;
                }
            }
            if !s.added.contains(&t) {
                if u != t {
                    return Err(t);
                }
            } else if code.contains(&t)
                && live.contains(&t)
                && (MAIN_BASE..self.g.text_limit()).contains(&u)
            {
                work.push((t, u));
            } else {
                return Err(t);
            }
        }
        Ok(())
    }

    fn walk(&mut self, s: &Source, lost: &Set<u64>) -> Result<(), u64> {
        let code = s.trace(&Set::new(), false);
        let live = s.trace(lost, true);
        let pools = s.pools(&code);
        let kept = s.pools(&live);
        let mut mapped = Words::new();
        let mut reverse = BTreeMap::new();
        let mut work = Vec::new();
        for (&a, &w) in &s.words {
            if !s.added.contains(&a) {
                if !lost.contains(&a) {
                    work.push((a, a));
                }
            } else if !code.contains(&a) && !pools.contains(&a) {
                // An opaque word has no decoding that licenses a move.
                // Its possible successors are independently held fixed.
                if value(self.g, self.image, a) != w {
                    return Err(a);
                }
                self.used.insert(a);
            } else if live.contains(&a) && s.fixed.contains(&a) && code.contains(&a) {
                work.push((a, a));
            }
        }
        let mut next = s.around.clone();
        loop {
            self.follow(s, &code, &live, &mapped, std::mem::take(&mut next), &mut work)?;
            let Some((a, pc)) = work.pop() else { break };
            if let Some(old) = mapped.insert(a, (pc - MAIN_BASE) as u32) {
                if MAIN_BASE + u64::from(old) != pc {
                    return Err(a);
                }
                continue;
            }
            if reverse.insert(pc, a).is_some() || (a != pc && s.fixed.contains(&a)) {
                return Err(a);
            }
            self.place(pc, Some(a))?;
            let w = s.words[&a];
            let now = value(self.g, self.image, pc);
            match (decode(a, w), decode(pc, now)) {
                (None, None) if w == now => {}
                (Some((k, t, op)), Some((k2, u, op2))) if k == k2 && op == op2 => match k {
                    Ref::Branch => next.push((t, u)),
                    Ref::Load(n) if pools.contains(&t) => {
                        if t % 16 != u % 16 {
                            return Err(t);
                        }
                        for i in 0..n {
                            let (src, to) = (t + 4 * i as u64, u + 4 * i as u64);
                            if s.words.get(&src) != Some(&value(self.g, self.image, to))
                                || (src != to && s.fixed.contains(&src))
                            {
                                return Err(src);
                            }
                            self.place(to, Some(src))?;
                        }
                    }
                    _ if t == u => {}
                    _ => return Err(a),
                },
                _ => return Err(a),
            }
            if continues(w) {
                next.push((a + 4, pc + 4));
            }
        }
        for &a in code.intersection(&s.added) {
            if live.contains(&a) && !mapped.contains_key(&a) {
                return Err(a);
            }
        }
        // (a value whose address a live instruction works out is in `live`)
        for &a in &pools {
            if (kept.contains(&a) || live.contains(&a)) && s.fixed.contains(&a) {
                if value(self.g, self.image, a) != s.words[&a] {
                    return Err(a);
                }
                self.used.insert(a);
            }
        }
        Ok(())
    }
}

pub(super) fn check(
    g: &Original,
    scan: &Scan,
    plan: &Plan,
    image: &Bytes,
    layers: &[Layer],
) -> Result<(), String> {
    let ground = g.ground.get_or_init(|| Ground::read(g));
    let mut proof = Proof {
        g,
        ground,
        image,
        used: Set::new(),
        busy: Set::new(),
        pages: Set::new(),
    };
    let mut inputs = Vec::new();
    let mut data = Bytes::new();
    for l in layers {
        let mut input = Bytes::new();
        for patch in scan
            .patches
            .iter()
            .filter(|p| p.mod_name == l.name && same_build(&p.build, &g.code.build))
        {
            let rec = bytes(patch)
                .ok_or_else(|| format!("Cannot check {}. Check the patch files.", patch.file))?;
            input.extend(flat(rec.iter()));
        }
        let moved = plan.blocks.get(&l.name);
        if let Some(block) = moved {
            let (lo, hi) = g.data_gap();
            let p = value(g, &input, block.page);
            let add = value(g, &input, block.add);
            let page = decode(block.page, p)
                .filter(|v| v.0 == Ref::Page)
                .map(|v| v.1);
            let old = block.from;
            let new = block.to;
            let length = block.len;
            let first = block.page + 4;
            let jump = value(g, &input, first);
            if old < lo
                || new < lo
                || old + length > hi
                || new + length > hi
                || old % 16 != new % 16
                || page != Some(lo & !4095)
                || add & 0xffc00000 != 0x91000000
                || add & 31 != p & 31
                || (add >> 5) & 31 != p & 31
                || u64::from((add >> 10) & 4095) != old & 4095
                || first != block.add
                    && !(jump >> 26 == 5 && decode(first, jump).is_some_and(|x| x.1 == block.add))
                || (0..length).any(|i| {
                    input.get(&(old + i)).is_none()
                        || input.get(&(old + i)) != image.get(&(new + i))
                })
                || scan.patches.iter().any(|p| {
                    same_build(&p.build, &g.code.build)
                        && p.ranges.iter().any(|&(o, n)| {
                            let a = MAIN_BASE + o - 256;
                            a < new + length && a + n > new
                        })
                })
            {
                return Err(format!(
                    "{}: the moved values do not match the original patch.",
                    l.name
                ));
            }
            let changed = (add & 0xffc003ff) | (((new & 4095) as u32) << 10);
            input.extend((block.add..).zip(changed.to_le_bytes()));
        }
        // Reconstruct the selected values from the original patches,
        // independently of the planner's winner bytes. A missing byte
        // in the selected patch means the game's byte.
        data.extend(
            input
                .range(g.text_limit()..)
                .filter(|(a, _)| {
                    !plan
                        .clashes
                        .iter()
                        .any(|c| !c.code && c.winner.is_some() && c.meets(**a, **a + 1))
                })
                .map(|(&a, &v)| match moved {
                    Some(b) if (b.from..b.from + b.len).contains(&a) => (b.to + (a - b.from), v),
                    _ => (a, v),
                }),
        );
        for c in plan
            .clashes
            .iter()
            .filter(|c| !c.code && c.winner.as_ref() == Some(&l.name))
        {
            for a in c.at..c.end {
                data.insert(a, input.get(&a).copied().unwrap_or_else(|| g.data_byte(a)));
            }
        }
        let mut lost = Set::new();
        for c in plan
            .clashes
            .iter()
            .filter(|c| c.code && c.mods.contains(&l.name) && c.winner.as_ref() != Some(&l.name))
        {
            lost.extend((c.at..c.end).step_by(4));
        }
        let mut ways = Vec::new();
        for f in plan.fixes.iter().filter(|f| f.mod_name == l.name) {
            for (&a, x) in &f.spots {
                lost.insert(a);
                if let Some(d) = x
                    .detour
                    .as_ref()
                    .filter(|_| x.winner == Some(Winner::Patch))
                {
                    lost.insert(d.at);
                    ways.push((d.at, a, x.instead()));
                }
            }
        }
        let mut s = Source::read(g, &input, ground);
        for (at, spot, instead) in ways {
            let to = proof.around(&s, at, spot).map_err(|_| {
                format!(
                    "{}: the way around the hook at 0x{spot:x} could not be verified. {}.",
                    l.name, instead
                )
            })?;
            s.around.extend(to);
        }
        if !lost.is_empty() {
            // Unchanged words outside the direct graph can still branch
            // to a helper whose last direct caller just lost. Start the
            // proof at that original destination in the proposed image.
            let original = s.trace(&Set::new(), false);
            let live = s.trace(&lost, true);
            let pools = s.pools(&original);
            for &a in s.added.difference(&original) {
                if pools.contains(&a) {
                    continue;
                }
                if let Some((Ref::Branch, t, _)) = decode(a, s.words[&a]) {
                    if original.contains(&t) && s.added.contains(&t) && !live.contains(&t) {
                        s.entries.insert(t);
                        s.fixed.insert(t);
                    }
                }
            }
        }
        proof.busy.extend(&s.entries);
        proof.pages.extend(&s.pages);
        for refs in s.named.values() {
            proof.busy.extend(refs);
        }
        for (&a, &w) in &s.words {
            if a < g.text_end() {
                proof.busy.insert(a);
            }
            if let Some((k, t, _)) = decode(a, w) {
                let n = if let Ref::Load(n) = k { n.max(1) } else { 1 };
                if k != Ref::Page {
                    // A whole tail run can move over its old suffix. Its
                    // internal references are checked at their new targets.
                    proof.busy.extend(
                        (0..n)
                            .map(|i| (t & !3) + 4 * i as u64)
                            .filter(|v| !s.added.contains(v)),
                    );
                }
            }
        }
        inputs.push((&l.name, s, lost));
    }
    check_data(g, image, &data)?;
    for (name, s, lost) in &inputs {
        proof.walk(s, lost).map_err(|a| {
            format!(
                "{name}: the merged code could not be verified at 0x{a:x}. Leave this code out."
            )
        })?;
    }
    for &a in image.range(..g.text_limit()).map(|(a, _)| a) {
        let a = a & !3;
        if !proof.used.contains(&a)
            && value(g, image, a) != g.word(a).unwrap_or(0)
            && !inputs
                .iter()
                .any(|(_, s, _)| s.words.contains_key(&a) && !s.added.contains(&a))
        {
            return Err(format!("The merged patch would leave an unexplained instruction at 0x{a:x}. Check the code mods."));
        }
    }
    Ok(())
}

// Both images overlay the same dump. Outside the union of the sparse
// writes every byte necessarily agrees, including zero-filled memory.
fn check_data(g: &Original, image: &Bytes, expected: &Bytes) -> Result<(), String> {
    for (lo, hi) in g.data().into_iter().chain([g.data_gap()]) {
        for (&a, _) in image.range(lo..hi).chain(expected.range(lo..hi)) {
            let byte = |b: &Bytes| b.get(&a).copied().unwrap_or_else(|| g.data_byte(a));
            if byte(image) != byte(expected) {
                return Err(format!("The merged data at 0x{a:x} differs from the selected patches. Check the code mods."));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jump_row_after_a_return_still_names_fixed_entries() {
        let g = Original::new(Code::new("ab".repeat(32), vec![0xd503201f; 64]));
        let row = g.text_end() + 4;
        let mut b = Bytes::new();
        put(&mut b, row - 4, 0xd65f03c0);
        for i in [0, 4] {
            put(&mut b, row + i, arm::b(row + i, row + i + 64).unwrap());
        }
        let source = Source::read(&g, &b, &Ground::read(&g));
        assert!(source.entries.contains(&(row + 64)));
        assert!(source.entries.contains(&(row + 68)));
    }

    #[test]
    fn independent_switch_check_follows_register_sums_through_jumps() {
        let mut words = Words::from([
            (100, 0xcb080129), // sub x9, x9, x8
            (104, 0x14000004),
            (120, 0xd61f0120),
        ]);
        assert_eq!(computed_branches(&words), Set::from([120]));
        words.insert(96, 0xd2800208); // movz x8, #16
        assert!(computed_branches(&words).is_empty());
        assert!(arm::switches(&words).is_empty());
    }

    #[test]
    fn check_every_data_byte_against_the_input_and_the_dump() {
        let mut c = Code::new("ab".repeat(20), vec![0xd503201f; 256]);
        c.parts = vec![(0, 1024), (4096, 16), (8192, 16)];
        c.data_parts = vec![vec![7; 16], vec![8; 16]];
        c.image_end = 8256;
        let g = Original::new(c);
        let at = MAIN_BASE + 4096;
        let expected = Bytes::from([(at, 2)]);
        for offset in [1, 15, 16, 100, 4095, 4096, 4144] {
            let mut image = expected.clone();
            image.insert(at + offset, 3);
            assert!(check_data(&g, &image, &expected).is_err());
        }
        assert!(check_data(&g, &Bytes::new(), &expected).is_err());
        assert!(check_data(&g, &expected, &expected).is_ok());
    }

    fn put(b: &mut Bytes, a: u64, w: u32) {
        b.extend((a..).zip(w.to_le_bytes()));
    }

    // Mutate the candidate image, never the proof. The first eighteen
    // cases correspond to the planner review in order. The last six
    // exercise the second review's independent mutations.
    #[test]
    fn reject_changed_results_of_twenty_four_planner_faults() {
        let base = MAIN_BASE;
        let src = base + 0x200;
        let dst = base + 0x480;
        let after = dst + 64;
        let data = after + 64;
        let relay = dst + 32;
        let b = |a, t| arm::b(a, t).unwrap();
        let call = |a| b(a, base + 32) | 0x80000000;
        let cond = |a, t| arm::aim(0x54000001, a, t).unwrap();
        let tb = |a, t| arm::aim(0x36000005, a, t).unwrap();
        let load = |a, t| arm::aim(0x18000001, a, t).unwrap();
        for fault in 1..=24 {
            let mut c = Code::new("ca".repeat(32), vec![0xd503201f; 128]);
            if fault == 13 {
                c.words[5] = b(base + 20, dst);
            }
            let g = Original::new(c);
            let mut ground = Ground::read(&g);
            let mut input = Bytes::new();
            let mut out = Bytes::new();
            let opaque = src + 48;
            for (a, w) in [
                (base, b(base, src)),
                (src, call(src)),
                (src + 4, cond(src + 4, src + 20)),
                (src + 8, load(src + 8, src + 32)),
                (src + 12, 0x91000421),
                (src + 16, tb(src + 16, src)),
                (src + 20, 0xd65f03c0),
                (src + 32, 123),
                (opaque, 0xd65f03c0),
                (src + 64, 0x90000002),
                (src + 68, 0x91000042),
                (src + 72, 0xd65f03c0),
                (base + 4, b(base + 4, src + 64)),
            ] {
                put(&mut input, a, w);
            }
            for (a, w) in [
                (base, b(base, dst)),
                (dst, call(dst)),
                (dst + 4, b(dst + 4, after)),
                (after, cond(after, relay)),
                (relay, b(relay, after + 16)),
                (after + 4, load(after + 4, data)),
                (after + 8, 0x91000421),
                (after + 12, tb(after + 12, dst)),
                (after + 16, 0xd65f03c0),
                (data, 123),
                (opaque, 0xd65f03c0),
                (src + 64, 0x90000002),
                (src + 68, 0x91000042),
                (src + 72, 0xd65f03c0),
                (base + 4, b(base + 4, src + 64)),
            ] {
                put(&mut out, a, w);
            }
            let valid = |input: &Bytes, out: &Bytes, ground: &Ground| {
                let s = Source::read(&g, input, ground);
                let mut proof = Proof {
                    g: &g,
                    ground,
                    image: out,
                    used: Set::new(),
                    busy: Set::new(),
                    pages: Set::new(),
                };
                proof.walk(&s, &Set::new()).is_ok()
                    && out.keys().all(|a| proof.used.contains(&(a & !3)))
            };
            if fault != 13 {
                assert!(valid(&input, &out, &ground), "control {fault}");
            }
            match fault {
                1 | 23 => put(&mut out, dst + 4, b(dst + 4, after + 4)),
                2 => put(&mut out, relay, b(relay, after + 20)),
                3 | 24 => put(&mut out, dst, call(src)),
                4 => put(&mut out, after, cond(after, relay) ^ 1),
                5 => put(&mut out, src + 64, 0xb0000002),
                6 => put(&mut out, data, 0),
                7 => put(&mut out, after + 4, 0xd65f03c0),
                8 | 19 => {
                    let bad = if fault == 8 { base + 64 } else { dst - 64 };
                    ground.free.remove(&bad);
                    put(&mut out, base, b(base, bad));
                    put(&mut out, bad, call(bad));
                    put(&mut out, bad + 4, b(bad + 4, after));
                    out.retain(|a, _| !(dst..dst + 8).contains(a));
                }
                9 | 21 => put(&mut input, g.text_limit(), (src - base) as u32),
                10 | 20 => out.retain(|a, _| !(after + 8..after + 12).contains(a)),
                11 => put(&mut out, src, call(src)),
                12 => {
                    put(&mut out, after + 4, load(after + 4, data + 4));
                    put(&mut out, data + 4, 123);
                    out.retain(|a, _| !(data..data + 4).contains(a));
                }
                13 => assert!(!ground.free.contains(&dst)),
                14 => out.retain(|a, _| !(opaque..opaque + 4).contains(a)),
                15 => {
                    put(&mut input, src + 12, 0xc85f7c00);
                    put(&mut out, after + 8, 0xc85f7c00);
                }
                16 | 22 => put(&mut out, after + 12, tb(src + 16, src)),
                17 => put(&mut out, dst + 4, 0),
                18 => put(&mut out, after + 8, 0x91000420),
                _ => unreachable!(),
            }
            assert!(!valid(&input, &out, &ground), "missed fault {fault}");
        }
    }
}
