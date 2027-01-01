//! EmblemWeave patches.rs:1045-1084,1306-1424,1464-1517. A file
//! offset and a module address can both be in bounds but name different
//! data. Only translate a coherent group of loader-relocated pointers
//! with a target supplied by the same patch.
use super::*;

pub(super) fn padded(file: &PatchFile) -> bool {
    !is_pchtxt(&file.path)
        && switched_on(&file.path)
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(crate::code::padded_id)
}

fn data(g: &Original, at: u64, len: usize) -> Option<&[u8]> {
    g.code.data_parts.iter().enumerate().find_map(|(i, b)| {
        let start = at.checked_sub(g.code.parts.get(i + 1)?.0)? as usize;
        b.get(start..start.checked_add(len)?)
    })
}
fn word(g: &Original, at: u64) -> Option<u64> {
    Some(u64::from_le_bytes(data(g, at, 8)?.try_into().ok()?))
}
fn slots(g: &Original) -> Option<BTreeSet<u64>> {
    let m = *g.code.words.get(1)? as u64;
    if data(g, m, 4)? != b"MOD0" {
        return None;
    }
    let dynamic =
        m.checked_add_signed(i32::from_le_bytes(data(g, m + 4, 4)?.try_into().ok()?) as i64)?;
    let (mut rel, mut size) = (0, 0);
    for i in 0..4096 {
        let p = dynamic.checked_add(i * 16)?;
        match word(g, p)? {
            0 => break,
            35 => size = word(g, p + 8)?,
            36 => rel = word(g, p + 8)?,
            _ => {}
        }
    }
    if rel == 0 || size == 0 || size % 8 != 0 || size > g.code.image_end {
        return None;
    }
    let mut out = BTreeSet::new();
    let mut next = 0;
    for r in data(g, rel, size as usize)?.chunks_exact(8) {
        let x = u64::from_le_bytes(r.try_into().ok()?);
        if x & 1 == 0 {
            out.insert(x);
            next = x.checked_add(8)?;
        } else {
            let end = next.checked_add(504)?;
            for i in 0..63 {
                if x >> (i + 1) & 1 != 0 {
                    out.insert(next + i * 8);
                }
            }
            next = end;
        }
    }
    Some(out)
}

impl Original {
    /// RELR describes the original image, regardless of the host.
    pub(crate) fn pointer_slots(&self) -> &BTreeSet<u64> {
        self.relr.get_or_init(|| slots(self).unwrap_or_default())
    }
}

pub(super) fn translated(g: &Original, b: &Bytes) -> bool {
    let mut linked = false;
    let Some(&(start, size)) = g.code.parts.get(2) else {
        return false;
    };
    let touched: BTreeSet<_> = b
        .range(g.text_limit()..)
        .map(|(a, _)| (a - MAIN_BASE) & !7)
        .collect();
    if touched.is_empty() {
        return false;
    }
    let slots = g.pointer_slots();
    for at in touched {
        if at < start || at + 8 > start + size || !slots.contains(&at) {
            return false;
        }
        let Some(old) = word(g, at) else { return false };
        let mut bytes = old.to_le_bytes();
        for (k, x) in bytes.iter_mut().enumerate() {
            if let Some(v) = b.get(&(MAIN_BASE + at + k as u64)) {
                *x = *v;
            }
        }
        let t = u64::from_le_bytes(bytes);
        if t >= start + size {
            return false;
        }
        if t % 4 == 0
            && MAIN_BASE + t < g.text_limit()
            && (0..4).all(|i| b.contains_key(&(MAIN_BASE + t + i)))
        {
            linked = true;
        }
    }
    linked
}

// Never coalesce records across segment boundaries, even when adjacent
// in the packed file.
pub(super) fn pack(parts: &[(u64, u64)], b: &Bytes) -> Result<Vec<u8>, String> {
    let mut out = b"IPS32".to_vec();
    let mut offset = MAIN_BASE;
    let mut count = 0;
    for &(start, size) in parts {
        let bytes: Bytes = b
            .range(MAIN_BASE + start..MAIN_BASE + start + size)
            .map(|(&a, &x)| (offset + (a - MAIN_BASE - start), x))
            .collect();
        count += bytes.len();
        let part = ips32(&bytes);
        out.extend_from_slice(&part[5..part.len() - 4]);
        offset += size;
    }
    if count != b.len() {
        return Err(
            "EmblemWeave cannot place a patch outside the game's stored code and data.".into(),
        );
    }
    out.extend(b"EEOF");
    Ok(out)
}

pub(super) fn unpack(g: &Original, r: &Records) -> Result<Bytes, String> {
    let mut bytes = Bytes::new();
    for (o, b) in r {
        let Some(a) = g.code.parts.iter().find_map(|&(start, size)| {
            let f = g.file_offset(MAIN_BASE + start)?;
            (*o >= f && *o + b.len() as u64 <= f + size).then(|| MAIN_BASE + start + (*o - f))
        }) else {
            return Err("EmblemWeave would put a patch outside one segment.".into());
        };
        bytes.extend((a..).zip(b.iter().copied()));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_retarget_proven_pointers_and_split_at_packed_boundaries() {
        let mut c = Code::new("cc".repeat(32), vec![0xd503201f; 64]);
        c.parts = vec![(0, 256), (4096, 16), (8192, 16)];
        c.data_parts = vec![vec![0; 16], vec![0; 16]];
        let g = Original::new(c);
        g.relr.set([8192].into()).unwrap();
        let mut b = Bytes::new();
        b.extend((MAIN_BASE + 8192..).zip(8u64.to_le_bytes()));
        assert!(!translated(&g, &b));
        b.extend((MAIN_BASE + 8..).zip(0xd65f03c0u32.to_le_bytes()));
        assert!(translated(&g, &b));
        b.insert(MAIN_BASE + 4096 + 15, 1);
        assert!(!translated(&g, &b));
        let r = records(&pack(&g.code.parts, &b).unwrap()).unwrap().0;
        assert_eq!(r.len(), 3);
        assert_eq!(r[2].0, 0x210);
        assert_eq!(unpack(&g, &r).unwrap(), b);
    }
}
