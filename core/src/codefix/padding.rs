//! Only allocate between adjacent unwind ranges. Recognize other zero runs
//! too, so that an uncertain allocation is never settled as a player pick.
use super::*;

#[derive(Default)]
pub(super) struct Padding {
    pub free: Vec<(u64, u64)>,
    pub frames: Vec<(u64, u64)>,
    pub unwind: (u64, u64),
    pub pinned: BTreeSet<u64>,
}

fn word(b: &[u8], a: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(a..a.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn rel(b: &[u8], a: usize, base: usize) -> Option<usize> {
    base.checked_add_signed(word(b, a)? as i32 as isize)
}

impl Padding {
    // fefw-recomp recomp/nxrecomp/image.py:143-162,176-191 and
    // eh.py:150-184. Accept only the game's pcrel sdata4 encoding,
    // verifying both copies of each start and every record boundary.
    pub(super) fn frames(c: &Code) -> Option<Self> {
        let ro = c.data_parts.first()?;
        let start = c.parts.get(1)?.0 as usize;
        let m = (*c.words.get(1)? as usize).checked_sub(start)?;
        if ro.get(m..m + 4)? != b"MOD0" {
            return None;
        }
        let h = rel(ro, m + 16, m)?;
        if word(ro, h)? != 0x3b031b01 {
            return None;
        }
        let count = word(ro, h + 8)? as usize;
        let mut end = h + 12 + count.checked_mul(8)?;
        if end > ro.len() {
            return None;
        }
        let mut frames = Vec::with_capacity(count);
        let mut last = 0;
        for i in 0..count {
            let row = h + 12 + i * 8;
            let first = rel(ro, row, h + start)?;
            let f = rel(ro, row + 4, h)?;
            let len = word(ro, f)? as usize;
            if len < 12 || f + 4 + len > ro.len() || rel(ro, f + 8, start + f + 8)? != first {
                return None;
            }
            let next = first + word(ro, f + 12)? as usize;
            if first < last || next <= first || next > c.words.len() * 4 || (first | next) % 4 != 0
            {
                return None;
            }
            frames.push((MAIN_BASE + first as u64, MAIN_BASE + next as u64));
            last = next;
            end = end.max(f + 4 + len);
        }
        let ro_base = MAIN_BASE + start as u64;
        Some(Self {
            frames,
            unwind: (ro_base + h as u64, ro_base + end as u64),
            ..Self::default()
        })
    }

    pub fn read(c: &Code) -> Self {
        let mut map = Self::frames(c).unwrap_or_default();
        let end = MAIN_BASE + 4 * c.words.len() as u64;
        let limit = end.div_ceil(PAGE) * PAGE;
        // A bit per instruction avoids building a tree of millions of targets.
        let mut named = vec![false; ((limit - MAIN_BASE) / 4) as usize];
        let mut pages = BTreeSet::new();
        let mut mark = |a: u64| {
            if (MAIN_BASE..limit).contains(&a) {
                named[((a - MAIN_BASE) / 4) as usize] = true
            }
        };
        for (i, &w) in c.words.iter().enumerate() {
            let a = MAIN_BASE + i as u64 * 4;
            if let Some(t) = arm::reach(w, a) {
                mark(t);
                if w & 0x3b00_0000 == 0x1800_0000 {
                    for n in 1..super::gaps::literal_words(w) as u64 {
                        mark(t.wrapping_add(n * 4));
                    }
                }
            }
            if let Some(t) = arm::page(w, a).filter(|t| (MAIN_BASE..limit).contains(t)) {
                // ADRP followed by ADD overwriting the same register
                // forms one address. Any other consumer pins the whole page.
                if let Some(&next) = c.words.get(i + 1).filter(|&&n| {
                    n & 0xffc00000 == 0x91000000 && n & 31 == w & 31 && n >> 5 & 31 == w & 31
                }) {
                    mark(t + ((next >> 10) & 4095) as u64);
                } else {
                    pages.insert(t);
                }
            }
        }
        // Treat every offset-shaped value as occupied when choosing
        // destinations. Only full pointers (absolute or module-relative)
        // establish an additional way into a mod's existing instructions.
        let mut possible = vec![false; ((limit - MAIN_BASE) / 4) as usize];
        for b in &c.data_parts {
            for v in b.chunks_exact(4) {
                let offset = u32::from_le_bytes(v.try_into().unwrap()) as usize;
                if let Some(slot) = possible.get_mut(offset / 4) {
                    *slot = true;
                }
            }
            for v in b.chunks_exact(8) {
                let value = u64::from_le_bytes(v.try_into().unwrap());
                mark(value);
                mark(MAIN_BASE.wrapping_add(value));
            }
        }
        let used = |a: u64| named[((a - MAIN_BASE) / 4) as usize] || pages.contains(&(a & !4095));
        for pair in map.frames.windows(2) {
            let (lo, hi) = (pair[0].1, pair[1].0);
            if lo == hi || hi - lo > 28 {
                continue;
            }
            let i = ((lo - MAIN_BASE) / 4) as usize;
            let before = c.words[i - 1];
            let terminal = before >> 26 == 5
                || matches!(before, 0xd65f03c0 | 0xd65f0bff | 0xd65f0fff)
                || before & 0xffff_fc1f == 0xd61f_0000;
            if terminal
                && (lo..hi)
                    .step_by(4)
                    .all(|a| c.words[((a - MAIN_BASE) / 4) as usize] == 0 && !used(a))
            {
                if (lo..hi)
                    .step_by(4)
                    .all(|a| !possible[((a - MAIN_BASE) / 4) as usize])
                {
                    map.free.push((lo, hi));
                }
            } else {
                map.pinned.extend((lo..hi).step_by(4));
            }
        }
        map.pinned.extend(
            (end..limit)
                .step_by(4)
                .filter(|a| used(*a) || possible[((a - MAIN_BASE) / 4) as usize]),
        );
        map
    }

    pub fn function(&self, a: u64) -> Option<(u64, u64)> {
        let i = self.frames.partition_point(|f| f.0 <= a);
        self.frames
            .get(i.checked_sub(1)?)
            .copied()
            .filter(|f| a < f.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_two_matching_unwind_records_a_terminator_and_no_references() {
        let mut c = Code::new("ab".repeat(32), vec![0xd503201f; 32]);
        c.words[1] = 0x1000;
        c.words[19] = 0xd65f03c0;
        c.words[20..24].fill(0);
        c.parts = vec![(0, 128), (0x1000, 256)];
        let mut ro = vec![0; 256];
        ro[..4].copy_from_slice(b"MOD0");
        for (at, v) in [
            (16, 32i32),
            (32, 0x3b031b01),
            (40, 2),
            (44, 16 - 0x1020),
            (48, 32),
            (52, 96 - 0x1020),
            (56, 56),
            (64, 12),
            (72, 16 - 0x1048),
            (76, 64),
            (88, 12),
            (96, 96 - 0x1060),
            (100, 16),
        ] {
            ro[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        c.data_parts.push(ro);
        let map = || Padding::read(&c);
        assert_eq!(map().free, [(MAIN_BASE + 80, MAIN_BASE + 96)]);
        c.words[19] = 0xd503201f;
        assert!(Padding::read(&c).free.is_empty());
        c.words[19] = 0xd65f03c0;
        for w in [
            arm::b(MAIN_BASE, MAIN_BASE + 84).unwrap(),
            0x90000000,
            0x58000280,
        ] {
            c.words[0] = w;
            assert!(Padding::read(&c).free.is_empty());
        }
        c.words[0] = 0xd503201f;
        c.data_parts[0][160..168].copy_from_slice(&(MAIN_BASE + 88).to_le_bytes());
        assert!(Padding::read(&c).free.is_empty());
        c.data_parts[0][160..168].fill(0);
        c.data_parts[0][96] ^= 4;
        assert!(Padding::read(&c).frames.is_empty());
    }
}
