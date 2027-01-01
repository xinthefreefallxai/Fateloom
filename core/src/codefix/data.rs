//! An address within the last read-only page can be retargeted without
//! changing ADRP. Require a single proved address constructor for a
//! complete, contiguous block. No guessing at bytes between sparse writes.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Block {
    pub from: u64,
    pub to: u64,
    pub len: u64,
    pub page: u64,
    pub add: u64,
    pub owner: String,
}

fn word(b: &Bytes, a: u64) -> Option<u32> {
    clash::word(b, None, a).flatten()
}

fn one(g: &Original, b: &Bytes) -> Option<(u64, u64, u64, u64)> {
    let (lo, hi) = g.data_gap();
    let start = *b.range(lo..hi).next()?.0;
    let end = *b.range(lo..hi).next_back()?.0 + 1;
    if start % 8 != 0 || b.range(start..end).count() as u64 != end - start {
        return None;
    }
    let mut pair = None;
    for a in b
        .keys()
        .copied()
        .filter(|a| a % 4 == 0 && *a < g.text_limit())
    {
        let Some(w) = word(b, a) else { continue };
        if arm::reach(w, a).is_some_and(|t| (lo..hi).contains(&t)) {
            return None;
        }
        if arm::page(w, a) != Some(lo & !4095) {
            continue;
        }
        if pair.is_some() || w & 31 == 31 {
            return None;
        }
        let mut pc = a + 4;
        let first = word(b, pc)?;
        if first >> 26 == 5 {
            pc = arm::target(first, pc)?;
            if !g.addition(pc)
                || b.keys().any(|&p| {
                    p != a + 4
                        && p % 4 == 0
                        && word(b, p).and_then(|v| arm::target(v, p)) == Some(pc)
                })
            {
                return None;
            }
        }
        let v = word(b, pc)?;
        if v >> 22 != 0x244
            || v & 31 != w & 31
            || v >> 5 & 31 != w & 31
            || u64::from(v >> 10 & 4095) != start & 4095
        {
            return None;
        }
        pair = Some((a, pc));
    }
    // Reject possible absolute and relative links into the table.
    for &a in b.range(g.text_limit()..).map(|(a, _)| a) {
        if let Some(w) = word(b, a) {
            // A zero displacement within the same moved block is invariant.
            if (start..end).contains(&a) && w == 0 {
                continue;
            }
            if [a, start, MAIN_BASE]
                .iter()
                .any(|base| (start..end).contains(&base.wrapping_add_signed(w as i32 as i64)))
            {
                return None;
            }
        }
    }
    let (p, a) = pair?;
    Some((start, end, p, a))
}

impl Block {
    pub fn apply(&self, b: &mut Bytes) {
        let w = word(b, self.add).unwrap();
        let n = (w & !(4095 << 10)) | (((self.to & 4095) as u32) << 10);
        b.extend((self.add..).zip(n.to_le_bytes()));
        for i in 0..self.len {
            let x = b.remove(&(self.from + i)).unwrap();
            b.insert(self.to + i, x);
        }
    }
}

pub(super) fn separate(g: &Original, layers: &mut [Layer]) -> BTreeMap<String, Block> {
    let mut blocks = BTreeMap::new();
    let (lo, hi) = g.data_gap();
    if lo >= hi || crate::host::kind() != crate::host::Kind::YuzuFamily {
        return blocks;
    }
    let mut busy: BTreeSet<u64> = layers
        .iter()
        .flat_map(|l| l.bytes.range(lo..hi).map(|(&a, _)| a))
        .collect();
    for i in 0..layers.len() {
        let b = &layers[i].bytes;
        let Some(other) = layers.iter().enumerate().find(|(j, l)| {
            *j != i
                && b.range(lo..hi)
                    .any(|(a, x)| l.bytes.get(a).is_some_and(|y| x != y))
        }) else {
            continue;
        };
        let Some((from, end, page, add)) = one(g, b) else {
            continue;
        };
        let len = end - from;
        let Some(to) = (lo..=hi - len)
            .find(|&a| a % 16 == from % 16 && busy.range(a..a + len).next().is_none())
        else {
            continue;
        };
        let m = Block {
            from,
            to,
            len,
            page,
            add,
            owner: other.1.name.clone(),
        };
        busy.extend(to..to + len);
        m.apply(&mut layers[i].bytes);
        blocks.insert(layers[i].name.clone(), m);
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_same_register_page_reference_only() {
        let mut c = Code::new("ab".repeat(32), vec![0xd503201f; 64]);
        c.parts = vec![(0, 256), (4096, 256), (8192, 16)];
        let g = Original::new(c);
        let mut b = Bytes::new();
        b.extend((MAIN_BASE..).zip(0xb0000001u32.to_le_bytes()));
        b.extend((MAIN_BASE + 4..).zip(0x91040021u32.to_le_bytes()));
        b.extend((MAIN_BASE + 4352..).zip([1u8; 16]));
        assert!(one(&g, &b).is_some());
        b.extend((MAIN_BASE + 8..).zip(0xb0000002u32.to_le_bytes()));
        assert!(one(&g, &b).is_none());
    }
}
