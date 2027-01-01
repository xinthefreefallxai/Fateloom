//! Joint placement of code in alignment padding. Build each input graph
//! before changing any addresses. Occupied places include ALL input files,
//! even those not being moved, plus hooks and planned detours.
use super::*;

pub(super) type Words = BTreeMap<u64, u32>;
pub(super) type Addresses = BTreeSet<u64>;

pub(super) struct Graph {
    pub words: Words,
    pub added: Addresses,
    pub code: Addresses,
    pub literals: Addresses,
    pub pinned: Addresses,
    // External roots differ from places we simply cannot relocate.
    external: Addresses,
    named: BTreeMap<u64, Addresses>,
    pub(super) references: Addresses,
    pub(super) pages: Addresses,
}

pub(super) fn literal_words(w: u32) -> usize {
    if w & 0x3b00_0000 != 0x1800_0000 {
        return 0;
    }
    match (w >> 30, w >> 26 & 1) {
        (0, _) | (2, 0) => 1,
        (1, _) => 2,
        (2, 1) => 4,
        _ => 0,
    }
}

// Reconstruct the complete value, even when an IPS record only writes
// the changed bytes. A pointer can straddle records or sit in packed data.
fn data_byte(b: &Bytes, g: &Original, a: u64) -> u8 {
    b.get(&a).copied().unwrap_or_else(|| g.data_byte(a))
}

fn data_targets(b: &Bytes, g: &Original) -> Addresses {
    let mut targets = Addresses::new();
    let mut next = 0;
    let mut start = 0;
    for (&a, _) in b.range(g.text_limit()..) {
        if a > next {
            start = a;
            next = a - 3;
        }
        for s in next..=a {
            let v = u32::from_le_bytes([0, 1, 2, 3].map(|k| data_byte(b, g, s + k)));
            let delta = v as i32 as i64;
            for t in [
                MAIN_BASE + v as u64,
                s.wrapping_add_signed(delta),
                start.wrapping_add_signed(delta),
            ] {
                if (MAIN_BASE..g.text_limit()).contains(&t) {
                    targets.insert(t & !3);
                }
            }
        }
        next = a + 1;
    }
    targets
}

impl Graph {
    pub fn read(b: &Bytes, g: &Original) -> Self {
        let mut words = Words::new();
        let mut added = Addresses::new();
        let mut pinned = Addresses::new();
        let mut pages = Addresses::new();
        let mut pointers = data_targets(b, g);
        let mut external = pointers.clone();
        let mut named = BTreeMap::<u64, Addresses>::new();
        let mut by_page = BTreeMap::<u64, Addresses>::new();
        let mut last = 0;
        for a in b.keys().map(|a| a & !3) {
            if a == last {
                continue;
            }
            last = a;
            let w = clash::word(b, Some(g.word(a).unwrap_or(0)), a)
                .flatten()
                .unwrap();
            if a >= g.text_limit() {
                continue;
            }
            if g.addition(a) {
                added.insert(a);
                if g.padding().pinned.contains(&a) {
                    pinned.insert(a);
                    external.insert(a);
                }
                // A partial instruction depends on the untouched bytes at
                // its address. That alone supplies no extra way to call it.
                if (0..4).any(|k| !b.contains_key(&(a + k))) {
                    pinned.insert(a);
                }
            }
            words.insert(a, w);
            if let Some(page) = arm::page(w, a) {
                // A same-register ADD resolves the page exactly. Preserve
                // its effective address and pin the referenced word.
                let next = clash::word(b, g.word(a + 4), a + 4)
                    .flatten()
                    .or_else(|| g.word(a + 4));
                if let Some(n) = next.filter(|n| {
                    n & 0xffc00000 == 0x91000000 && n & 31 == w & 31 && n >> 5 & 31 == w & 31
                }) {
                    let t = (page.wrapping_add(((n >> 10) & 4095) as u64)) & !3;
                    pointers.insert(t);
                    named.entry(a).or_default().insert(t);
                } else if next.is_some_and(|n| n & 0x7f800000 == 0x52800000 && n & 31 == w & 31) {
                    // MOVZ overwrites this register without reading it. We
                    // still leave the original address-producing pair in place.
                    pinned.insert(a);
                } else {
                    pages.insert(page);
                    by_page.entry(page).or_default().insert(a);
                }
            }
            // An unchanged ADRP can have a changed second instruction.
            if w & 0x7f00_0000 == 0x1100_0000 || w & 0x3b00_0000 == 0x3900_0000 {
                for j in 1..=16 {
                    let p = a - 4 * j;
                    if let Some(t) = g
                        .word(p)
                        .and_then(|v| arm::page(v, p).filter(|_| v & 31 == w >> 5 & 31))
                    {
                        pages.insert(t);
                        by_page.entry(t).or_default().insert(a);
                    }
                }
            }
        }
        for (page, by) in by_page {
            for a in by {
                named
                    .entry(a)
                    .or_default()
                    .extend(added.range(page..page + 4096));
            }
        }
        let mut graph = Self {
            external,
            named,
            words,
            added,
            pinned,
            references: Addresses::new(),
            pages,
            code: Addresses::new(),
            literals: Addresses::new(),
        };
        graph.code = graph.reachable(&Addresses::new());
        for (&a, &w) in &graph.words {
            if graph.added.contains(&a) && !graph.code.contains(&a) {
                pointers.insert(MAIN_BASE + w as u64);
                graph.external.insert(MAIN_BASE + w as u64);
                continue;
            }
            if let Some(t) = arm::reach(w, a).filter(|_| arm::target(w, a).is_none()) {
                let n = literal_words(w);
                if n > 0
                    && t % 4 == 0
                    && (0..n).all(|k| graph.added.contains(&t.wrapping_add(k as u64 * 4)))
                {
                    graph.literals.extend((0..n).map(|k| t + k as u64 * 4));
                } else {
                    // An address that escapes can be indexed or used as a jump table.
                    graph.pinned.insert(t & !3);
                    graph.named.entry(a).or_default().insert(t & !3);
                }
            }
        }
        // Padding after a terminal transfer cannot run on into the next
        // helper. Only recognize a NOP or register copy with no reference
        // to it, and stop at the first unknown instruction.
        let mut padding = Addresses::new();
        for &a in &graph.added {
            let w = graph.words[&a];
            if (w == 0xd503201f || w & 0x7fe0ffe0 == 0x2a0003e0)
                && (padding.contains(&(a - 4))
                    || graph.words.get(&(a - 4)).is_some_and(|p| !arm::goes_on(*p)))
                && !graph.code.contains(&a)
                && !graph.literals.contains(&a)
                && !graph.pages.contains(&(a & !4095))
                && !pointers.contains(&a)
                && !graph.pinned.contains(&a)
                && !graph
                    .words
                    .iter()
                    .any(|(&x, &v)| arm::reach(v, x) == Some(a))
            {
                padding.insert(a);
            }
        }
        // Code reached only indirectly is opaque. A callback may call a
        // directly reached helper. Its unchanged branch must still work.
        // Do this *after* finding literal pools, whose bytes are not code.
        // Adjacent B instructions form a possible indexed jump row.
        // Every slot can run, even immediately after another jump.
        let slot = |a: u64| {
            graph.added.contains(&a)
                && !graph.code.contains(&a)
                && !graph.literals.contains(&a)
                && graph.words[&a] >> 26 == 5
        };
        for &a in &graph.added {
            if graph.code.contains(&a) || graph.literals.contains(&a) {
                continue;
            }
            let w = graph.words[&a];
            let after_stop = graph.words.get(&(a - 4)).is_some_and(|p| !arm::goes_on(*p));
            if let Some(t) = arm::reach(w, a) {
                if !after_stop
                    || w >> 26 == 5 && (slot(a - 4) || slot(a + 4))
                    || pointers.contains(&a)
                    || graph.pinned.contains(&a)
                    || arm::target(w, a).is_none()
                {
                    for i in 0..literal_words(w).max(1) {
                        let target = (t & !3).wrapping_add(i as u64 * 4);
                        pointers.insert(target);
                        graph.external.insert(target);
                    }
                }
            }
            if arm::goes_on(w) && !padding.contains(&a) {
                pointers.insert(a + 4);
                graph.external.insert(a + 4);
            }
        }
        for &a in &graph.added {
            let w = graph.words[&a];
            if graph.pages.contains(&(a & !4095))
                || pointers.contains(&a)
                || !graph.code.contains(&a) && !graph.literals.contains(&a) && w != 0xd65f03c0
                || graph.code.contains(&a)
                    && (graph.literals.contains(&a)
                        || !arm::known(w)
                        || w & 0xfe00_0000 == 0xd600_0000
                            && !matches!(w, 0xd65f03c0 | 0xd65f0bff | 0xd65f0fff)
                            && w & 0xfffffc1f != 0xd63f0000
                        || w & 0x3f00_0000 == 0x0800_0000)
            {
                graph.pinned.insert(a);
            }
        }
        // Keep every possible case at its original address, but only
        // while the switch itself survives the player's picks.
        for pc in arm::switches(&graph.words) {
            graph.pinned.extend(&graph.added);
            graph.named.entry(pc).or_default().extend(&graph.added);
        }
        for (&a, refs) in &graph.named {
            if graph.added.contains(&a) && !graph.code.contains(&a) {
                graph.external.extend(refs);
            }
        }
        // An escaped ADR can be the base of an indexed access, a jump
        // table or return-address arithmetic. Keep the entire suffix at
        // its original offsets, including instructions after a return.
        for (&pc, &w) in &graph.words {
            if w & 0x9f000000 != 0x10000000
                || graph.added.contains(&pc) && !graph.code.contains(&pc)
            {
                continue;
            }
            let t = arm::reach(w, pc).unwrap() & !3;
            if graph.added.contains(&t) && graph.address_escapes(pc, w & 31) {
                let mut a = t;
                while graph.added.contains(&a) {
                    graph.pinned.insert(a);
                    a += 4;
                }
            }
        }
        graph.references = pointers;
        graph
    }

    // A use through another register, a call, an unrecognized operation
    // or running back into the game leaves us without a bound on indexing.
    fn address_escapes(&self, at: u64, reg: u32) -> bool {
        let mut work = vec![at + 4];
        let mut seen = Addresses::new();
        while let Some(a) = work.pop() {
            if !seen.insert(a) {
                continue;
            }
            let Some(&w) = self.words.get(&a) else {
                return true;
            };
            if arm::calls(w) {
                return true;
            }
            if let Some(t) = arm::target(w, a) {
                work.push(t);
            } else if matches!(w, 0xd65f03c0 | 0xd65f0bff | 0xd65f0fff) {
                if reg <= 1 {
                    return true;
                }
                continue;
            } else if w & 0x1f000000 == 0x10000000 || w & 0x7f800000 == 0x52800000 {
                if w & 31 == reg {
                    continue;
                }
            } else if w != 0xd503201f {
                // Includes arithmetic, loads, stores and indirect transfers.
                return true;
            }
            if arm::goes_on(w) {
                work.push(a + 4)
            }
        }
        false
    }

    /// The roots are writes in existing functions. Follow both arms of
    /// conditional branches, and both the callee and return edge of BL.
    pub fn reachable(&self, lost: &Addresses) -> Addresses {
        let mut stack: Vec<_> = self
            .words
            .keys()
            .filter(|a| !self.added.contains(a) && !lost.contains(a))
            .copied()
            .collect();
        let mut seen = Addresses::new();
        // First pass defines code from direct transfers. With a pick,
        // only surviving sources can keep an address-taken helper alive.
        seen.extend(self.external.intersection(&self.code));
        if !lost.is_empty() {
            // Even an opaque branch following a terminal instruction
            // survives a pick. Keep the helper if it would otherwise
            // disappear. The independent walk checks its original entry.
            for &a in self.added.difference(&self.code) {
                if !self.literals.contains(&a) {
                    if let Some(t) =
                        arm::target(self.words[&a], a).filter(|t| self.code.contains(t))
                    {
                        seen.insert(t);
                    }
                }
            }
        }
        stack.extend(&seen);
        while let Some(a) = stack.pop() {
            if let Some(named) = self.named.get(&a) {
                for &t in named.intersection(&self.code) {
                    if seen.insert(t) {
                        stack.push(t);
                    }
                }
            }
            let w = self.words[&a];
            for t in arm::target(w, a)
                .into_iter()
                .chain(arm::goes_on(w).then_some(a + 4))
            {
                if self.added.contains(&t) && seen.insert(t) {
                    stack.push(t)
                }
            }
        }
        seen
    }
}

#[derive(Default, Clone, Debug)]
pub(super) struct Route {
    pub moved: BTreeMap<u64, u64>,
    pub bridges: Words,
    pub drop: Addresses,
    pub shared: Addresses,
    pub with: Option<String>,
}

impl Route {
    pub fn at(&self, a: u64) -> u64 {
        self.moved.get(&a).copied().unwrap_or(a)
    }

    fn emit(&mut self, graph: &Graph, old: &Bytes, space: &mut Space) -> Result<Bytes, String> {
        let mut out = old.clone();
        for a in self.moved.keys().chain(&self.drop).chain(&self.shared) {
            for i in 0..4 {
                out.remove(&(a + i));
            }
        }
        for (&a, &w) in &graph.words {
            if self.drop.contains(&a) || self.shared.contains(&a) {
                continue;
            }
            let pc = self.at(a);
            let mut now = w;
            if !graph.added.contains(&a) || graph.code.contains(&a) {
                if let Some(t) = arm::reach(w, a) {
                    let to = self.at(t & !3) + (t & 3);
                    if pc != a || to != t {
                        now = if let Some(v) = arm::aim(w, pc, to) {
                            v
                        } else if arm::target(w, a).is_some() {
                            // The short jump keeps its condition. A nearby
                            // unconditional branch reaches the final target.
                            let relay = space
                                .take(1, pc, |x| arm::aim(w, pc, x).is_some())
                                .ok_or("a short jump can't reach free space")?;
                            self.bridges
                                .insert(relay, arm::b(relay, to).ok_or("the jump is too long")?);
                            arm::aim(w, pc, relay).ok_or("the short jump is too long")?
                        } else {
                            return Err("a value read beside the code would be too far away".into());
                        };
                    }
                } else if pc != a && arm::page(w, a).is_some() {
                    now = arm::moved(w, a, pc).ok_or("a page address would be too far away")?[0];
                }
                if arm::goes_on(w) && self.at(a + 4) != pc + 4 {
                    if pc == a {
                        return Err("the game runs straight into that piece of added code".into());
                    }
                    self.bridges.insert(
                        pc + 4,
                        arm::b(pc + 4, self.at(a + 4)).ok_or("the return jump is too long")?,
                    );
                }
            }
            if pc != a || now != w {
                out.extend((pc..).zip(now.to_le_bytes()));
            }
        }
        for (&a, &w) in &self.bridges {
            if out.range(a..a + 4).next().is_some() {
                return Err("a connecting jump would overwrite another instruction".into());
            }
            out.extend((a..).zip(w.to_le_bytes()));
        }
        Ok(out)
    }
}

struct Space {
    by_size: [Addresses; 8],
    busy: Addresses,
    tail: (u64, u64),
}

impl Space {
    fn new(g: &Original, graphs: &[Graph], reserved: &[(u64, u64)]) -> Self {
        let mut busy = Addresses::new();
        let mut pages = Addresses::new();
        for &(a, b) in reserved {
            busy.extend((a.max(MAIN_BASE) & !3..b.min(g.text_limit())).step_by(4));
        }
        for gr in graphs {
            busy.extend(&gr.references);
            pages.extend(&gr.pages);
            for (&a, &w) in &gr.words {
                busy.insert(a);
                if let Some(t) = arm::reach(w, a) {
                    for k in 0..literal_words(w).max(1) {
                        busy.insert((t & !3).wrapping_add(k as u64 * 4));
                    }
                }
            }
        }
        let tail = (g.text_end(), g.text_limit());
        busy.extend(g.padding().pinned.range(tail.0..tail.1).copied());
        busy.extend(
            (tail.0..tail.1)
                .step_by(4)
                .filter(|a| pages.contains(&(a & !4095))),
        );
        let mut by_size: [Addresses; 8] = Default::default();
        for &(a, b) in &g.padding().free {
            if !pages.contains(&(a & !4095)) && busy.range(a - 4..b).next().is_none() {
                by_size[((b - a) / 4) as usize].insert(a);
            }
        }
        Self {
            by_size,
            busy,
            tail,
        }
    }

    fn take(&mut self, need: usize, near: u64, ok: impl Fn(u64) -> bool) -> Option<u64> {
        // Prefer nearby holes even if a larger piece would fit elsewhere.
        // Two fragments within this radius can always use LDR literal.
        let radius = 0x70000;
        for set in self.by_size.iter_mut().skip(need) {
            let choices = [
                set.range(near.saturating_sub(radius)..near)
                    .rev()
                    .find(|a| ok(**a)),
                set.range(near..=near.saturating_add(radius))
                    .find(|a| ok(**a)),
            ];
            if let Some(a) = choices
                .into_iter()
                .flatten()
                .copied()
                .min_by_key(|a| near.abs_diff(*a))
            {
                set.remove(&a);
                return Some(a);
            }
        }
        None
    }

    fn move_run(&mut self, route: &mut Route, gr: &Graph, lo: u64, hi: u64) -> Result<(), String> {
        if let Some(a) = gr.pinned.range(lo..hi).next() {
            return Err(format!(
                "Fateloom can't follow every use of the added code or data at 0x{a:x}"
            ));
        }
        if lo >= self.tail.0 && crate::host::runs_added_code() {
            let target = (self.tail.0..self.tail.1).step_by(4).find(|&a| {
                a % 16 == lo % 16
                    && a + hi - lo <= self.tail.1
                    && self.busy.range(a..a + hi - lo).next().is_none()
            });
            if let Some(to) = target {
                self.busy.extend((to..to + hi - lo).step_by(4));
                route
                    .moved
                    .extend((lo..hi).step_by(4).map(|a| (a, to + a - lo)));
                return Ok(());
            }
        }
        // A literal is only movable if every byte belongs to a decoded
        // load, with no other way in. Preserve the original alignment and
        // keep overlapping loads in one contiguous pool.
        let mut a = lo;
        while a < hi {
            if gr.literals.contains(&a) {
                let start = a;
                while a < hi && gr.literals.contains(&a) {
                    a += 4;
                }
                let n = ((a - start) / 4) as usize;
                let to = self
                    .take(n, start, |x| x % 16 == start % 16)
                    .ok_or("the added values need one continuous space with the same alignment")?;
                for p in (start..a).step_by(4) {
                    route.moved.insert(p, to + p - start);
                }
                continue;
            }
            let end = gr.literals.range(a..hi).next().copied().unwrap_or(hi);
            let words = ((end - a) / 4) as usize;
            let falls = arm::goes_on(gr.words[&(end - 4)]);
            let mut found = None;
            for n in (1..=words.min(7)).rev() {
                let last = a + 4 * (n - 1) as u64;
                // Keep ADRP and its consumer together. BL returns to
                // the next instruction, which can itself be a bridge.
                if arm::page(gr.words[&last], last).is_some() {
                    continue;
                }
                let bridge = (n < words || falls) && arm::goes_on(gr.words[&last]);
                if bridge
                    && crate::host::kind() == crate::host::Kind::FefwRecomp
                    && super::flags::live(&gr.words, last + 4)
                {
                    continue;
                }
                // A reference to game data near the end of ADR's range
                // can make even the closest seven-word gap unsuitable.
                // Try shorter pieces instead of stranding that instruction.
                let reaches = |to: u64| {
                    (a..=last).step_by(4).all(|p| {
                        let w = gr.words[&p];
                        arm::reach(w, p).is_none_or(|t| {
                            arm::target(w, p).is_some()
                                || gr.literals.contains(&t)
                                || arm::aim(w, to + p - a, t).is_some()
                        })
                    })
                };
                if let Some(to) = self.take(n + bridge as usize, a, reaches) {
                    found = Some((to, n));
                    break;
                }
            }
            let (to, n) = found.ok_or("there is no safe space between functions for this piece")?;
            for i in 0..n {
                route.moved.insert(a, to + i as u64 * 4);
                a += 4;
            }
        }
        Ok(())
    }
}

fn runs(gr: &Graph, dead: &Addresses) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = Vec::new();
    for &a in gr.added.difference(dead) {
        let prev = a - 4;
        let cut = gr.code.contains(&prev) && !arm::goes_on(gr.words[&prev])
            || !gr.code.contains(&prev) && gr.code.contains(&a);
        if let Some(r) = out.last_mut().filter(|r| {
            r.1 == a && !(cut && !(gr.literals.contains(&prev) && gr.literals.contains(&a)))
        }) {
            r.1 += 4
        } else {
            out.push((a, a + 4))
        }
    }
    out
}
// Identical instructions can still belong to different routines. Compare
// the transitive closure of both branches, fallthrough and literal reads.
// A shared caller also needs its own copy if either callee moved.
fn same_path(
    a: u64,
    left: &Graph,
    right: &Graph,
    lr: &Route,
    rr: &Route,
    seen: &mut Addresses,
) -> bool {
    let mut work = vec![a];
    while let Some(pc) = work.pop() {
        if !seen.insert(pc) {
            continue;
        }
        if left.words.get(&pc) != right.words.get(&pc)
            || lr.at(pc) != pc
            || rr.at(pc) != pc
            || lr.drop.contains(&pc)
            || rr.drop.contains(&pc)
        {
            return false;
        }
        if !left.code.contains(&pc) && !right.code.contains(&pc) {
            continue;
        }
        let w = left.words[&pc];
        let mut visit = |t| {
            if left.added.contains(&t) || right.added.contains(&t) {
                work.push(t)
            }
        };
        if arm::goes_on(w) {
            visit(pc + 4)
        }
        if let Some(t) = arm::reach(w, pc) {
            for k in 0..literal_words(w).max(1) {
                visit((t & !3) + 4 * k as u64);
            }
        }
    }
    true
}

pub(super) struct Placed {
    pub graph: Graph,
    /// The same with the patch's words at hooked places, where there are any.
    pub whole: Option<Graph>,
    pub route: Route,
    pub original: Bytes,
    pub needs: BTreeSet<String>,
}

pub(super) fn arrange(
    g: &Original,
    layers: &mut [Layer],
    reserved: &[(u64, u64)],
    fixes: &[Fix],
    clashes: &[Clash],
    s: &Scan,
) -> Result<BTreeMap<String, Placed>, (String, String)> {
    let mut graphs: Vec<_> = layers.iter().map(|l| Graph::read(&l.bytes, g)).collect();
    // The way around a hook runs the patch's own instruction, which is not in
    // these bytes. Read the added code it leads to as code all the same.
    for (l, gr) in layers.iter().zip(&mut graphs) {
        let won: Vec<_> = fixes
            .iter()
            .filter(|f| f.mod_name == l.name)
            .flat_map(|f| &f.spots)
            .filter(|(_, x)| x.winner == Some(Winner::Patch))
            .collect();
        if won.is_empty() {
            continue;
        }
        let mut full = l.bytes.clone();
        for a in won
            .into_iter()
            .flat_map(|(a, x)| [Some(*a), x.detour.as_ref().map(|d| d.at)])
            .flatten()
        {
            if let Some(w) = patched(s, &l.name, &g.code.build, a, g.word(a))
                .filter(|w| g.word(a) != Some(*w))
            {
                full.extend((a..).zip(w.to_le_bytes()));
            }
        }
        *gr = Graph::read(&full, g);
        // Nothing is written at these places themselves.
        gr.words.retain(|a, _| l.bytes.range(*a..*a + 4).next().is_some());
    }
    let graphs = graphs;
    let mut space = None;
    let mut routes = vec![Route::default(); layers.len()];
    let mut wholes = Vec::new();
    let mut needs = vec![BTreeSet::new(); layers.len()];
    let mut owned = BTreeMap::<u64, usize>::new();
    let mut data = BTreeMap::<u64, usize>::new();
    let mut jobs = Vec::new();
    let (ds, de) = g.data_gap();
    for (i, (l, gr)) in layers.iter().zip(&graphs).enumerate() {
        for (&a, &x) in l.bytes.range(ds..de) {
            if let Some(prev) = data.insert(a, i) {
                if crate::host::kind() != crate::host::Kind::YuzuFamily
                    || layers[prev].bytes[&a] != x
                {
                    return Err((l.name.clone(),format!("{} adds data in the same free space. Fateloom can't verify every use of that data",layers[prev].name)));
                }
            }
        }
        let mut lost = Addresses::new();
        for c in clashes.iter().filter(|c| {
            c.code && c.mods.contains(&l.name) && c.winner.as_ref().is_some_and(|n| n != &l.name)
        }) {
            lost.extend((c.at..c.end).step_by(4));
        }
        let mut before = None;
        if let Some(f) = fixes
            .iter()
            .find(|f| f.mod_name == l.name && !f.spots.is_empty())
        {
            let mut full = l.bytes.clone();
            for (&a, x) in &f.spots {
                if let Some(w) = patched(s, &l.name, &g.code.build, a, g.word(a)) {
                    full.extend((a..).zip(w.to_le_bytes()));
                    if x.winner == Some(Winner::Hook) {
                        lost.insert(a);
                    }
                }
            }
            // The patched instruction before a hook runs on the way around too,
            // and can work out an address together with the one at the hook.
            for d in f
                .spots
                .values()
                .filter(|x| x.winner == Some(Winner::Patch))
                .filter_map(|x| x.detour.as_ref())
            {
                if let Some(w) = patched(s, &l.name, &g.code.build, d.at, g.word(d.at))
                    .filter(|w| g.word(d.at) != Some(*w))
                {
                    full.extend((d.at..).zip(w.to_le_bytes()));
                }
            }
            before = Some(Graph::read(&full, g));
        }
        if !lost.is_empty() {
            // `gr` no longer has the hooked words, so it can't tell that what
            // they called is code, nor keep what a leftover jump still needs.
            let input = before.as_ref().unwrap_or(gr);
            let live = input.reachable(&lost);
            routes[i].drop = input.code.difference(&live).copied().collect();
            // Only withdraw literal pools whose readers all disappeared.
            let mut read = Addresses::new();
            for (&a, &w) in &gr.words {
                if lost.contains(&a) || routes[i].drop.contains(&a) {
                    continue;
                }
                if let Some(t) = arm::reach(w, a) {
                    read.extend((0..literal_words(w)).map(|k| t + 4 * k as u64));
                }
            }
            // An address worked out by two instructions, or kept as data, is a reader too.
            read.extend(&input.external);
            for (a, refs) in &input.named {
                if !lost.contains(a) && !routes[i].drop.contains(a) {
                    read.extend(refs);
                }
            }
            routes[i]
                .drop
                .extend(input.literals.difference(&read).copied());
            if !routes[i].drop.is_empty() {
                routes[i].with = Some("the chosen change".into());
            }
            for (&a, &w) in &gr.words {
                if lost.contains(&a) || routes[i].drop.contains(&a) {
                    continue;
                }
                if arm::reach(w, a)
                    .is_some_and(|t| lost.contains(&(t & !3)) || routes[i].drop.contains(&(t & !3)))
                {
                    let other = clashes
                        .iter()
                        .filter(|c| c.mods.contains(&l.name))
                        .flat_map(|c| &c.mods)
                        .filter(|m| **m != l.name)
                        .chain(
                            fixes
                                .iter()
                                .filter(|f| f.mod_name == l.name)
                                .flat_map(|f| f.spots.values())
                                .flat_map(|x| &x.hooks),
                        )
                        .cloned()
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err((
                        l.name.clone(),
                        format!("a change at 0x{a:x} still needs the code replaced by {other}"),
                    ));
                }
            }
        }
        for (a, b) in runs(gr, &routes[i].drop) {
            // Place constrained pieces before movable ones, breaking ties in load order.
            let pinned = gr.pinned.range(a..b).next().is_some();
            jobs.push((!pinned, i, a, b));
        }
        wholes.push(before);
    }
    jobs.sort_unstable();
    for (_, i, a, b) in jobs {
        let gr = &graphs[i];
        let both: Vec<_> = owned.range(a..b).map(|(&a, &j)| (a, j)).collect();
        let tail = a >= g.text_end();
        let force = tail && !crate::host::runs_added_code();
        let mut visited = BTreeMap::<usize, Addresses>::new();
        let same = both.iter().all(|&(p, j)| {
            same_path(
                p,
                gr,
                &graphs[j],
                &routes[i],
                &routes[j],
                visited.entry(j).or_default(),
            )
        });
        if force || !same {
            let other = both
                .first()
                .map_or("EmblemWeave", |&(_, j)| layers[j].name.as_str());
            let space = space.get_or_insert_with(|| Space::new(g, &graphs, reserved));
            if tail {
                // The relocated piece may overlap its own old suffix, but
                // only if no original of another mod or reference uses it.
                for pc in (a..b).step_by(4) {
                    if !g.padding().pinned.contains(&pc)
                        && !owned.contains_key(&pc)
                        && !graphs
                            .iter()
                            .any(|x| x.references.contains(&pc) || x.pages.contains(&(pc & !4095)))
                        && !graphs
                            .iter()
                            .enumerate()
                            .any(|(k, x)| k != i && x.added.contains(&pc))
                        && !routes.iter().any(|r| r.moved.values().any(|to| *to == pc))
                        && reserved.iter().filter(|(x, y)| *x <= pc && pc < *y).count() == 1
                    {
                        space.busy.remove(&pc);
                    }
                }
            }
            space.move_run(&mut routes[i], gr, a, b).map_err(|e| {
                (
                    layers[i].name.clone(),
                    format!(
                        "{other} needs a different place for the added code at 0x{a:x}, and {e}"
                    ),
                )
            })?;
            routes[i].with = Some(other.into());
            // An earlier original moved for a later owner's sake must
            // encounter that owner's copy first (cave_owner, O:1653-1706).
            if tail && !crate::host::switches_files_off() {
                for &(_, j) in &both {
                    if j > i {
                        routes[j].with = Some(layers[i].name.clone())
                    }
                }
            }
        } else {
            if tail && crate::host::kind() != crate::host::Kind::YuzuFamily {
                for (p, j) in both {
                    routes[i].shared.insert(p);
                    routes[i].with = Some(layers[j].name.clone());
                    needs[i].insert(layers[j].name.clone());
                }
            }
            for p in (a..b).step_by(4) {
                owned.entry(p).or_insert(i);
            }
        }
    }
    let mut space = space.unwrap_or_else(|| Space {
        by_size: Default::default(),
        busy: Default::default(),
        tail: (0, 0),
    });
    let mut out = BTreeMap::new();
    for ((((l, graph), whole), mut route), needs) in
        layers.iter_mut().zip(graphs).zip(wholes).zip(routes).zip(needs)
    {
        let mut original = l.bytes.clone();
        if route.with.is_some() {
            let bytes = route
                .emit(&graph, &original, &mut space)
                .map_err(|e| (l.name.clone(), e))?;
            original = std::mem::replace(&mut l.bytes, bytes);
        }
        out.insert(
            l.name.clone(),
            Placed {
                graph,
                whole,
                route,
                original,
                needs,
            },
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_indirect_jump_row_keeps_both_destinations() {
        let g = Original::new(Code::new("ab".repeat(32), vec![0xd503201f; 64]));
        let helper = g.text_end();
        let row = helper + 64;
        let mut b = Bytes::new();
        for (a, w) in [
            (MAIN_BASE, arm::b(MAIN_BASE, helper).unwrap()),
            (helper, 0xd65f03c0),
            (row - 4, 0xd61f0140), // br x10
            (row, arm::b(row, MAIN_BASE + 16).unwrap()),
            (row + 4, arm::b(row + 4, helper).unwrap()),
        ] {
            b.extend((a..).zip(w.to_le_bytes()));
        }
        let gr = Graph::read(&b, &g);
        assert!(gr.pinned.contains(&helper));
        assert!(gr.external.contains(&(MAIN_BASE + 16)));
    }

    #[test]
    fn switch_targets_are_fixed_only_while_the_switch_is_live() {
        let g = Original::new(Code::new("ab".repeat(32), vec![0xd503201f; 64]));
        let helper = g.text_end();
        let pc = helper + 64;
        let mut b = Bytes::new();
        for (a, w) in [
            (MAIN_BASE, arm::b(MAIN_BASE, pc).unwrap()),
            (pc, arm::aim(0x54000008, pc, helper).unwrap()),
            (pc + 4, 0x8b204908), // add x8, x8, w0, uxtw #2
            (pc + 8, arm::b(pc + 8, pc + 32).unwrap()),
            (pc + 32, 0xd61f0100), // br x8
            (helper, 0xd65f03c0),
        ] {
            b.extend((a..).zip(w.to_le_bytes()));
        }
        let gr = Graph::read(&b, &g);
        assert!(gr.pinned.contains(&helper));
        assert!(gr.named[&(pc + 32)].contains(&helper));
        assert!(!gr.reachable(&Addresses::from([MAIN_BASE])).contains(&helper));
    }

    #[test]
    fn partial_instruction_is_fixed_but_needs_a_surviving_caller() {
        let g = Original::new(Code::new("ab".repeat(32), vec![0xd503201f; 64]));
        let helper = g.text_end();
        let mut b = Bytes::new();
        b.extend((MAIN_BASE..).zip(arm::b(MAIN_BASE, helper).unwrap().to_le_bytes()));
        // The leading zero byte of ADD already exists in the gap.
        b.extend((helper + 1..).zip(0x91000400u32.to_le_bytes().into_iter().skip(1)));
        b.extend((helper + 4..).zip(0xd65f03c0u32.to_le_bytes()));
        let gr = Graph::read(&b, &g);
        assert!(gr.pinned.contains(&helper) && gr.code.contains(&helper));
        let lost = Addresses::from([MAIN_BASE]);
        assert!(!gr.reachable(&lost).contains(&helper));
        let mut pointer = b.clone();
        pointer.extend((g.text_limit()..).zip(helper.to_le_bytes()));
        assert!(Graph::read(&pointer, &g).reachable(&lost).contains(&helper));
        let from = helper + 16;
        b.extend((from - 4..).zip(0xd65f03c0u32.to_le_bytes()));
        b.extend((from..).zip(arm::b(from, helper).unwrap().to_le_bytes()));
        assert!(Graph::read(&b, &g).reachable(&lost).contains(&helper));
    }

    #[test]
    fn indirect_callback_cannot_keep_a_stale_branch() {
        let g = Original::new(Code::new("ab".repeat(32), vec![0xd503201f; 64]));
        let helper = g.text_end();
        let callback = helper + 16;
        let mut b = Bytes::new();
        for a in [MAIN_BASE, callback] {
            b.extend((a..).zip(arm::b(a, helper).unwrap().to_le_bytes()));
        }
        b.extend((helper..).zip(0xd65f03c0u32.to_le_bytes()));
        b.extend((g.text_limit()..).zip(callback.to_le_bytes()));
        let gr = Graph::read(&b, &g);
        assert!(gr.pinned.contains(&helper));
    }

    #[test]
    fn read_packed_partial_relative_and_table_pointers() {
        let mut c = Code::new("ab".repeat(32), vec![0xd503201f; 128]);
        c.parts = vec![(0, 512), (4096, 64)];
        c.data_parts = vec![vec![0; 64]];
        c.data_parts[0][1] = 2;
        let g = Original::new(c);
        let table = g.text_limit();
        let t = g.text_end() + 8;
        for (at, base, len) in [
            (table, MAIN_BASE, 1),
            (table + 5, MAIN_BASE, 4),
            (table + 8, table + 8, 4),
            (table + 12, table, 4),
        ] {
            let mut b = Bytes::new();
            b.extend((t..).zip(0xd65f03c0u32.to_le_bytes()));
            if at == table + 12 {
                b.extend((table..at).zip(std::iter::repeat(0)));
            }
            b.extend(
                (at..)
                    .zip((t.wrapping_sub(base) as u32).to_le_bytes())
                    .take(len),
            );
            assert!(Graph::read(&b, &g).pinned.contains(&t), "{at:x} {base:x}");
        }
    }

    #[test]
    fn split_calls_short_branches_page_pairs_and_literals() {
        let mut game = Original::new(Code::new("ab".repeat(32), vec![0xd503201f; 0x8d00]));
        let base = MAIN_BASE;
        let start = game.text_end();
        let pc = start - 0x100;
        let mut map = padding::Padding::default();
        for (off, len) in [
            (0x1000, 3),
            (0x2000, 3),
            (0x3000, 3),
            (0x4000, 3),
            (0x5000, 3),
            (0x6000, 1),
            (0x22004, 1),
        ] {
            map.free.push((base + off, base + off + len * 4));
            game.code.words[off as usize / 4..(off + len * 4) as usize / 4].fill(0);
        }
        assert!(game.padding.set(map).is_ok());
        let mut bytes = Bytes::new();
        let short = arm::aim(0x36000003, pc, start).unwrap();
        bytes.extend((pc..).zip(short.to_le_bytes()));
        let words = [
            0x90000001,
            0x91000021,
            arm::b(start + 8, base + 0x100).unwrap() | 0x80000000,
            arm::aim(0x18000003, start + 12, start + 32).unwrap(),
            0x91000400,
            0x91000800,
            0x91000400,
            0xd65f03c0,
            123,
        ];
        bytes.extend((start..).zip(words.into_iter().flat_map(u32::to_le_bytes)));
        let gr = Graph::read(&bytes, &game);
        let mut space = Space::new(
            &game,
            std::slice::from_ref(&gr),
            &[(start, game.text_limit())],
        );
        let mut r = Route::default();
        space.move_run(&mut r, &gr, start, start + 36).unwrap();
        let out = r.emit(&gr, &bytes, &mut space).unwrap();
        let word = |a| clash::word(&out, None, a).flatten().unwrap();
        let relay = arm::target(word(pc), pc).unwrap();
        assert_ne!(relay, r.at(start));
        assert_eq!(arm::target(word(relay), relay), Some(r.at(start)));
        assert_eq!(r.at(start) + 4, r.at(start + 4));
        assert_eq!(
            arm::page(word(r.at(start)), r.at(start)),
            Some(start & !4095)
        );
        assert_eq!(
            arm::target(word(r.at(start + 8)), r.at(start + 8)),
            Some(base + 0x100)
        );
        assert_eq!(
            arm::reach(word(r.at(start + 12)), r.at(start + 12)),
            Some(r.at(start + 32))
        );
        assert_eq!(word(r.at(start + 32)), 123);
        assert_eq!(r.at(start + 32) % 16, 0);
        assert!(r.bridges.len() >= 3);
    }

    #[test]
    fn choose_a_shorter_piece_when_adr_needs_to_stay_near_the_data() {
        let game = Original::new(Code::new("ac".repeat(32), vec![0xd503201f; 0x8d00]));
        let a = game.text_end();
        let data = a + 0xff800;
        let mut b = Bytes::new();
        b.extend((MAIN_BASE..).zip(arm::b(MAIN_BASE, a).unwrap().to_le_bytes()));
        let words = [
            arm::aim(0x10000000, a, data).unwrap(),
            0x91000400,
            0xd65f03c0,
        ];
        b.extend((a..).zip(words.into_iter().flat_map(u32::to_le_bytes)));
        let gr = Graph::read(&b, &game);
        let mut space = Space {
            by_size: Default::default(),
            busy: Default::default(),
            tail: (0, 0),
        };
        space.by_size[3].insert(a - 0x10000);
        space.by_size[2].insert(a - 0x200);
        let mut r = Route::default();
        space.move_run(&mut r, &gr, a, a + 12).unwrap();
        let out = r.emit(&gr, &b, &mut space).unwrap();
        assert_eq!(r.at(a), a - 0x200);
        let w = clash::word(&out, None, r.at(a)).flatten().unwrap();
        assert_eq!(arm::reach(w, r.at(a)), Some(data));
    }

    #[test]
    fn sharing_follows_the_second_helper_and_respects_offset_bases() {
        let g = Original::new(Code::new("cd".repeat(32), vec![0xd503201f; 64]));
        let a = g.text_end();
        let make = |n: u32| {
            let mut bytes = Bytes::new();
            for (pc, w) in [
                (MAIN_BASE, arm::b(MAIN_BASE, a).unwrap()),
                (a, arm::b(a, a + 16).unwrap()),
                (a + 16, n),
                (a + 20, 0xd65f03c0),
            ] {
                bytes.extend((pc..).zip(w.to_le_bytes()));
            }
            bytes
        };
        let r = Route::default();
        let gr = Graph::read(&make(0x91000400), &g);
        assert!(!same_path(
            a,
            &gr,
            &Graph::read(&make(0x91000800), &g),
            &r,
            &r,
            &mut Addresses::new()
        ));
        let mut bytes = make(0x91000400);
        let x = MAIN_BASE + 32;
        bytes.extend((x..).zip(arm::aim(0x10000000, x, a + 16).unwrap().to_le_bytes()));
        bytes.extend((x + 4..).zip(0x8b010000u32.to_le_bytes()));
        assert!(Graph::read(&bytes, &g).pinned.contains(&(a + 20)));
    }

    #[test]
    fn unreachable_alignment_does_not_pin_an_adjacent_entry() {
        let g = Original::new(Code::new("cd".repeat(32), vec![0xd503201f; 64]));
        let a = g.text_end();
        let mut b = Bytes::new();
        for (pc, w) in [
            (MAIN_BASE, arm::b(MAIN_BASE, a + 8).unwrap()),
            (a, 0xd65f03c0),
            (a + 4, 0xd503201f),
            (a + 8, 0xd65f03c0),
        ] {
            b.extend((pc..).zip(w.to_le_bytes()));
        }
        assert!(!Graph::read(&b, &g).pinned.contains(&(a + 8)));
        b.extend((g.text_limit()..).zip((a + 4).to_le_bytes()));
        assert!(Graph::read(&b, &g).pinned.contains(&(a + 8)));
    }

    #[test]
    fn helpers_survive_only_through_live_sources() {
        let g = Original::new(Code::new("bc".repeat(32), vec![0xd503201f; 64]));
        let a = g.text_end();
        let mut b = Bytes::new();
        for (pc, w) in [
            (MAIN_BASE, arm::b(MAIN_BASE, a).unwrap()),
            (a, 0xc85f7c00),
            (a + 4, 0xd65f03c0),
            (
                MAIN_BASE + 32,
                arm::aim(0x10000000, MAIN_BASE + 32, a).unwrap(),
            ),
        ] {
            b.extend((pc..).zip(w.to_le_bytes()));
        }
        let gr = Graph::read(&b, &g);
        assert!(gr.reachable(&[MAIN_BASE].into()).contains(&a));
        assert!(gr.reachable(&[MAIN_BASE, MAIN_BASE + 32].into()).is_empty());
    }
    #[test]
    fn movable_register_calls_and_signed_returns() {
        let g = Original::new(Code::new("bc".repeat(32), vec![0xd503201f; 64]));
        let t = g.text_end();
        for w in [0xd63f0120u32, 0xd65f0bff, 0xd65f0fff] {
            let mut b = Bytes::new();
            b.extend((MAIN_BASE..).zip(arm::b(MAIN_BASE, t).unwrap().to_le_bytes()));
            b.extend((t..).zip(w.to_le_bytes()));
            assert!(!Graph::read(&b, &g).pinned.contains(&t), "{w:x}");
        }
    }
    #[test]
    fn pin_indirect_jump_exclusive_access_and_unknown_consumers() {
        let game = Original::new(Code::new("cb".repeat(32), vec![0xd503201f; 64]));
        let a = game.text_end();
        for w in [0xd61f0000u32, 0xc85f7c00, 0x90000000, 0x10000000] {
            let mut b = Bytes::new();
            b.extend((MAIN_BASE..).zip(arm::b(MAIN_BASE, a).unwrap().to_le_bytes()));
            b.extend((a..).zip(w.to_le_bytes()));
            assert!(Graph::read(&b, &game).pinned.contains(&a));
        }
    }
}
