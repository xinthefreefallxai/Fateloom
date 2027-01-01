//! The game's archives (`romfs/Layout/**/*.arc`): many small files in one, here the screens and animations of a menu.

use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sarc {
    key: u32,
    /// Name to content.
    pub files: BTreeMap<String, Vec<u8>>,
    /// The places each kind of file may start at, by the end of its name.
    align: BTreeMap<String, usize>,
}

fn u32_at(b: &[u8], at: usize) -> Result<usize, String> {
    b.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize).ok_or_else(|| "it is cut short".into())
}

fn hash(name: &str, key: u32) -> u32 {
    name.bytes().fold(0u32, |h, c| h.wrapping_mul(key).wrapping_add(c as i8 as i32 as u32))
}

fn kind(name: &str) -> String {
    name.rsplit('/').next().unwrap_or(name).rsplit_once('.').map_or("", |x| x.1).to_ascii_lowercase()
}

/// Textures and shaders start on a page (0x1000), as in the game's own archives. Every other kind on 16 bytes.
const PAGE: usize = 0x1000;

impl Sarc {
    pub fn read(b: &[u8]) -> Result<Sarc, String> {
        if b.len() < 0x20 || &b[..4] != b"SARC" || b[6..8] != [0xff, 0xfe] || b[4..6] != [0x14, 0] {
            return Err("it is not an archive of this game".into());
        }
        let data = u32_at(b, 12)?;
        if u32_at(b, 8)? != b.len() || data > b.len() || &b[0x14..0x18] != b"SFAT" || b[0x18..0x1a] != [0xc, 0] {
            return Err("it is an archive Fateloom can't read".into());
        }
        let n = u16::from_le_bytes([b[0x1a], b[0x1b]]) as usize;
        let key = u32_at(b, 0x1c)? as u32;
        let names = 0x20 + 16 * n + 8;
        if b.get(names - 8..names - 4) != Some(b"SFNT") {
            return Err("it is an archive Fateloom can't read".into());
        }
        let (mut files, mut align) = (BTreeMap::new(), BTreeMap::<String, usize>::new());
        // its files can share one place, and each is copied
        let mut copied = 0;
        for i in 0..n {
            let e = 0x20 + 16 * i;
            let at = u32_at(b, e + 4)?;
            if at >> 24 != 1 {
                return Err("some of its files have no name or share one's place".into());
            }
            let from = names + (at & 0xff_ffff) * 4;
            let name = b.get(from..data).and_then(|s| s.split(|&c| c == 0).next()).ok_or("it is cut short")?;
            let name = std::str::from_utf8(name).map_err(|_| "a name in it can't be read")?.to_owned();
            let (from, to) = (u32_at(b, e + 8)?, u32_at(b, e + 12)?);
            let body = data.checked_add(from).zip(data.checked_add(to)).and_then(|(x, y)| b.get(x..y)).ok_or("it is cut short")?;
            copied += body.len() as u64;
            if copied > crate::zstd::LIMIT {
                return Err("its files are too large".into());
            }
            if u32_at(b, e)? as u32 != hash(&name, key) {
                return Err("a name in it doesn't match its place".into());
            }
            let a = 1usize << (data + from).trailing_zeros().min(PAGE.trailing_zeros());
            align.entry(kind(&name)).and_modify(|x| *x = a.min(*x)).or_insert(a);
            if files.insert(name, body.to_vec()).is_some() {
                return Err("two files in it have one name".into());
            }
        }
        for a in align.values_mut() {
            *a = if *a >= PAGE { PAGE } else { (*a).max(16) };
        }
        Ok(Sarc { key, files, align })
    }

    /// The files of another copy may start at the same kinds of place.
    pub fn learn(&mut self, other: &Sarc) {
        for (k, a) in &other.align {
            self.align.entry(k.clone()).or_insert(*a);
        }
    }

    pub fn write(&self) -> Result<Vec<u8>, String> {
        let size = |x: usize| u32::try_from(x).map(u32::to_le_bytes).map_err(|_| "it grew too large".to_owned());
        let mut order: Vec<(u32, &String)> = self.files.keys().map(|n| (hash(n, self.key), n)).collect();
        order.sort();
        // the game looks a name up by this number alone
        if order.windows(2).any(|w| w[0].0 == w[1].0) {
            return Err("two names in it look the same to the game".into());
        }
        let count = u16::try_from(order.len()).map_err(|_| "it has too many files")?;
        let (mut names, mut table, mut body) = (Vec::new(), Vec::new(), Vec::new());
        let bytes: usize = self.files.keys().map(|n| (n.len() + 1).next_multiple_of(4)).sum();
        let data = (0x20 + 16 * order.len() + 8 + bytes).next_multiple_of(PAGE);
        for (h, name) in order {
            let content = &self.files[name];
            let to = self.align.get(&kind(name)).copied().unwrap_or(PAGE);
            body.resize((data + body.len()).next_multiple_of(to) - data, 0);
            if names.len() / 4 > 0xff_ffff {
                return Err("it has too many files".into());
            }
            table.extend(h.to_le_bytes());
            table.extend(size(0x0100_0000 | names.len() / 4)?);
            table.extend(size(body.len())?);
            body.extend(content);
            table.extend(size(body.len())?);
            names.extend(name.as_bytes());
            names.resize((names.len() + 1).next_multiple_of(4), 0);
        }
        let mut out = b"SARC\x14\0\xff\xfe".to_vec();
        out.extend(size(data + body.len())?);
        out.extend(size(data)?);
        out.extend(b"\0\x01\0\0SFAT\x0c\0");
        out.extend(count.to_le_bytes());
        out.extend(self.key.to_le_bytes());
        out.extend(table);
        out.extend(b"SFNT\x08\0\0\0");
        out.extend(names);
        out.resize(data, 0);
        out.extend(body);
        Ok(out)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn archive(files: &[(&str, &[u8])]) -> Sarc {
        Sarc {
            key: 101,
            files: files.iter().map(|(n, b)| (n.to_string(), b.to_vec())).collect(),
            align: BTreeMap::from([("bflyt".into(), 16), ("bntx".into(), PAGE)]),
        }
    }

    #[test]
    fn an_archive_reads_back_the_same_and_damage_is_refused() {
        let a = archive(&[("blyt/A.bflyt", b"first"), ("blyt/Bee.bflyt", b""), ("timg/T.bntx", b"picture"), ("blyt/C.bflyt", b"x")]);
        let b = a.write().unwrap();
        let back = Sarc::read(&b).unwrap();
        assert_eq!(back.files, a.files);
        assert_eq!(back.write().unwrap(), b);
        let at = b.windows(7).position(|w| w == b"picture").unwrap();
        assert_eq!(at % PAGE, 0);
        for cut in 0..b.len() {
            assert!(Sarc::read(&b[..cut]).is_err());
        }
        for at in 0..0x120 {
            for v in [0, 1, 0x7f, 0xff] {
                let mut bad = b.clone();
                bad[at] = v;
                if let Ok(a) = Sarc::read(&bad) {
                    let _ = a.write();
                }
            }
        }
    }
}
