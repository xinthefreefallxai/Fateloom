//! The game's text files (`romfs/Msg/<language>/*.msbt`): messages found by label. Each has its text, a style, a row of settings
//! (voice, speaker, face...) and the add-on it comes with. Read exactly and written back, so a merge changes only the messages a mod changes.
//!
//! Sections: LBL1 (label -> number, in hash slots), ATO1 (where each setting sits in a row), ATR1 (the rows, then their strings),
//! TSY1 (styles), TXT2 (texts, UTF-8), AOCM (the add-on a text comes with, in some files).

use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Setting {
    Text(Vec<u8>),
    Raw(Vec<u8>),
}

impl Setting {
    pub fn is_empty(&self) -> bool {
        match self {
            Setting::Text(s) => s.is_empty(),
            Setting::Raw(r) => r.iter().all(|&b| b == 0),
        }
    }
}

/// The mark of a text that comes with the game itself.
pub const NO_MARK: u8 = 0xff;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub label: Vec<u8>,
    /// UTF-8 with the game's control codes, its end mark included.
    pub text: Vec<u8>,
    /// By the setting's number in the game's list, so files with different rows can be compared.
    pub settings: BTreeMap<usize, Setting>,
    pub style: Option<i32>,
    pub mark: Option<u8>,
    spare: Spare,
}

/// Zeros behind a text or setting the game's makers blanked in place, by setting (TEXT: the text). Tools that save a file drop
/// them and nobody sees them, so they are written back but are no difference between two messages.
#[derive(Clone, Debug, Default)]
struct Spare(BTreeMap<usize, usize>);
const TEXT: usize = usize::MAX;

impl PartialEq for Spare {
    fn eq(&self, _: &Spare) -> bool {
        true
    }
}
impl Eq for Spare {}

impl Message {
    pub fn new(label: Vec<u8>, text: Vec<u8>) -> Message {
        let (end, mut spare) = (end_of(&text), Spare::default());
        let mut text = text;
        if text[end..].iter().all(|&c| c == 0) && end < text.len() {
            if end + 1 < text.len() {
                spare.0.insert(TEXT, text.len() - end - 1);
            }
            text.truncate(end + 1);
        }
        Message { label, text, settings: BTreeMap::new(), style: None, mark: None, spare }
    }
}

/// How long the code at the start of this text is: a letter, or a control code (group, kind, size of its data).
fn step(t: &[u8]) -> usize {
    match t[0] {
        0x0e => 7 + t.get(5..7).map_or(0, |n| u16::from_le_bytes([n[0], n[1]]) as usize),
        0x0f => 5,
        _ => 1,
    }
}

/// Where the text ends, at a zero that is not inside a control code.
fn end_of(t: &[u8]) -> usize {
    let mut i = 0;
    while i < t.len() && t[i] != 0 {
        i += step(&t[i..]);
    }
    i.min(t.len())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Msbt {
    version: u8,
    sections: Vec<[u8; 4]>,
    slots: u32,
    /// Message numbers in the order the label table lists them.
    listed: Vec<usize>,
    /// Where each setting sits in a row (-1: not in this file).
    pub(crate) places: Vec<i32>,
    pub(crate) row: usize,
    pub messages: Vec<Message>,
}

fn u32_at(b: &[u8], at: usize) -> Result<usize, String> {
    b.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize).ok_or_else(|| "it is cut short".into())
}

fn slot(label: &[u8], slots: u32) -> u32 {
    label.iter().fold(0u32, |h, &c| h.wrapping_mul(0x492).wrapping_add(c as u32)) % slots
}

/// (setting, offset, size) in row order. A four-byte setting is the place of a string.
fn columns(places: &[i32], row: usize) -> Result<Vec<(usize, usize, usize)>, String> {
    let mut at: Vec<(usize, usize)> = places.iter().enumerate().filter(|(_, &o)| o >= 0).map(|(i, &o)| (o as usize, i)).collect();
    at.sort();
    if at.first().is_some_and(|x| x.0 != 0) || at.windows(2).any(|w| w[0].0 == w[1].0) || at.last().is_some_and(|x| x.0 >= row) {
        return Err("its settings don't line up".into());
    }
    Ok(at.iter().enumerate().map(|(n, &(o, i))| (i, o, at.get(n + 1).map_or(row, |x| x.0) - o)).collect())
}

impl Msbt {
    pub fn read(b: &[u8]) -> Result<Msbt, String> {
        if b.len() < 32 || &b[..8] != b"MsgStdBn" || b[8..10] != [0xff, 0xfe] {
            return Err("it is not a text file of this game".into());
        }
        if b[12] != 0 || u32_at(b, 18)? != b.len() {
            return Err("it is a kind of text file Fateloom doesn't know".into());
        }
        let count = u16::from_le_bytes([b[14], b[15]]) as usize;
        let (mut at, mut found, mut sections) = (32, HashMap::new(), Vec::new());
        for _ in 0..count {
            let tag: [u8; 4] = b.get(at..at + 4).ok_or("it is cut short")?.try_into().unwrap();
            let size = u32_at(b, at + 4)?;
            let body = (at + 16).checked_add(size).and_then(|end| b.get(at + 16..end)).ok_or("it is cut short")?;
            if !matches!(&tag, b"LBL1" | b"ATO1" | b"ATR1" | b"TSY1" | b"TXT2" | b"AOCM") || found.insert(tag, body).is_some() {
                return Err(format!("it has a part Fateloom doesn't know ({})", String::from_utf8_lossy(&tag)));
            }
            sections.push(tag);
            at = (at + 16 + size).next_multiple_of(16);
        }
        let get = |t: &[u8; 4]| found.get(t).copied();
        let text = get(b"TXT2").ok_or("it has no texts")?;
        let n = u32_at(text, 0)?;
        if n > text.len() / 4 {
            return Err("it is cut short".into());
        }
        let mut messages = Vec::with_capacity(n);
        for i in 0..n {
            let from = u32_at(text, 4 + 4 * i)?;
            let to = if i + 1 < n { u32_at(text, 8 + 4 * i)? } else { text.len() };
            let text = text.get(from..to).filter(|t| t.last() == Some(&0) && from >= 4 + 4 * n).ok_or("its texts overlap")?.to_vec();
            messages.push(Message::new(Vec::new(), text));
        }
        let labels = get(b"LBL1").ok_or("it has no labels")?;
        let slots = u32_at(labels, 0)? as u32;
        if slots == 0 || slots as usize > labels.len() / 8 {
            return Err("its labels can't be read".into());
        }
        let mut listed = Vec::with_capacity(n);
        for s in 0..slots {
            let (k, mut at) = (u32_at(labels, 4 + 8 * s as usize)?, u32_at(labels, 8 + 8 * s as usize)?);
            for _ in 0..k {
                let len = *labels.get(at).ok_or("it is cut short")? as usize;
                let label = labels.get(at + 1..at + 1 + len).ok_or("it is cut short")?;
                let i = u32_at(labels, at + 1 + len)?;
                let m = messages.get_mut(i).filter(|m| m.label.is_empty() && !label.is_empty()).ok_or("two labels share a text")?;
                if slot(label, slots) != s {
                    return Err("its labels are in the wrong place".into());
                }
                m.label = label.to_vec();
                listed.push(i);
                at += 5 + len;
            }
        }
        let mut seen = std::collections::HashSet::new();
        if listed.len() != n || !messages.iter().all(|m| seen.insert(&m.label)) {
            return Err("some texts have no label, or share one".into());
        }
        let places: Vec<i32> = match get(b"ATO1") {
            Some(o) if o.len() % 4 == 0 => o.chunks(4).map(|c| i32::from_le_bytes(c.try_into().unwrap())).collect(),
            Some(_) => return Err("its settings don't line up".into()),
            None => Vec::new(),
        };
        let mut row = 0;
        if let Some(a) = get(b"ATR1") {
            let rows = u32_at(a, 0)?;
            row = u32_at(a, 4)?;
            let strings = row.checked_mul(rows).and_then(|x| x.checked_add(8)).filter(|&x| rows == n && x <= a.len()).ok_or("its settings don't line up")?;
            let cols = columns(&places, row)?;
            if (cols.is_empty() && row > 0) || (!cols.iter().any(|c| c.2 == 4) && strings != a.len()) {
                return Err("its settings don't line up".into());
            }
            // where the last string was: message, setting, its end
            let mut last: Option<(usize, usize, usize)> = None;
            // many texts can share one string, which is copied for each
            let mut copied = 0;
            for i in 0..n {
                for &(id, off, size) in &cols {
                    let at = 8 + i * row + off;
                    let value = if size == 4 {
                        let from = u32_at(a, at)?;
                        let rest = a.get(from..).filter(|_| from >= strings).ok_or("its settings don't line up")?;
                        let end = rest.iter().position(|&c| c == 0).ok_or("its settings don't line up")?;
                        let spare = |m: &mut Message, id, old: usize, to: usize| {
                            if old < to && a[old..to].iter().all(|&c| c == 0) {
                                m.spare.0.insert(id, to - old);
                            }
                        };
                        if let Some((i, id, old)) = last {
                            spare(&mut messages[i], id, old, from);
                        }
                        last = Some((i, id, from + end + 1));
                        copied += end as u64;
                        if copied > crate::zstd::LIMIT {
                            return Err("its settings are too large".into());
                        }
                        Setting::Text(rest[..end].to_vec())
                    } else {
                        Setting::Raw(a[at..at + size].to_vec())
                    };
                    messages[i].settings.insert(id, value);
                }
            }
            if let Some((i, id, old)) = last.filter(|l| l.2 < a.len() && a[l.2..].iter().all(|&c| c == 0)) {
                messages[i].spare.0.insert(id, a.len() - old);
            }
        } else if !places.is_empty() {
            return Err("its settings don't line up".into());
        }
        if let Some(t) = get(b"TSY1") {
            if t.len() != 4 * n {
                return Err("its styles don't line up".into());
            }
            for (m, c) in messages.iter_mut().zip(t.chunks(4)) {
                m.style = Some(i32::from_le_bytes(c.try_into().unwrap()));
            }
        }
        if let Some(t) = get(b"AOCM") {
            if t.len() != 2 + n || u16::from_le_bytes([t[0], t[1]]) as usize != n & 0xffff {
                return Err("its marks don't line up".into());
            }
            for (m, &c) in messages.iter_mut().zip(&t[2..]) {
                m.mark = Some(c);
            }
        }
        Ok(Msbt { version: b[13], sections, slots, listed, places, row, messages })
    }

    /// Byte for byte what was read, when nothing changed.
    pub fn write(&self) -> Result<Vec<u8>, String> {
        let n = self.messages.len();
        let size = |x: usize| u32::try_from(x).map(u32::to_le_bytes).map_err(|_| "it grew too large".to_owned());
        let mut out = b"MsgStdBn\xff\xfe\0\0\0".to_vec();
        out.push(self.version);
        out.extend((self.sections.len() as u16).to_le_bytes());
        out.extend([0; 16]);
        for tag in &self.sections {
            let mut body = Vec::new();
            match tag {
                b"LBL1" => {
                    let mut in_slot = vec![Vec::new(); self.slots as usize];
                    for &i in &self.listed {
                        in_slot[slot(&self.messages[i].label, self.slots) as usize].push(i);
                    }
                    let mut at = 4 + 8 * self.slots as usize;
                    body.extend(self.slots.to_le_bytes());
                    for s in &in_slot {
                        body.extend(size(s.len())?);
                        body.extend(size(at)?);
                        at += s.iter().map(|&i| self.messages[i].label.len() + 5).sum::<usize>();
                    }
                    for &i in in_slot.iter().flatten() {
                        let l = &self.messages[i].label;
                        body.push(u8::try_from(l.len()).map_err(|_| "a label is too long")?);
                        body.extend(l);
                        body.extend(size(i)?);
                    }
                }
                b"ATO1" => body.extend(self.places.iter().flat_map(|p| p.to_le_bytes())),
                b"ATR1" => {
                    let cols = columns(&self.places, self.row)?;
                    body.extend(size(n)?);
                    body.extend(size(self.row)?);
                    let mut strings = Vec::new();
                    for m in &self.messages {
                        for &(id, _, len) in &cols {
                            match m.settings.get(&id) {
                                Some(Setting::Text(s)) if len == 4 => {
                                    body.extend(size(8 + n * self.row + strings.len())?);
                                    strings.extend(s);
                                    strings.push(0);
                                    strings.resize(strings.len() + m.spare.0.get(&id).unwrap_or(&0), 0);
                                }
                                Some(Setting::Raw(r)) if r.len() == len => body.extend(r),
                                _ => return Err("its settings don't fit this version of the file".into()),
                            }
                        }
                    }
                    body.extend(strings);
                }
                b"TSY1" => {
                    for m in &self.messages {
                        body.extend(m.style.ok_or("a text has no style")?.to_le_bytes());
                    }
                }
                b"TXT2" => {
                    body.extend(size(n)?);
                    let mut at = 4 + 4 * n;
                    for m in &self.messages {
                        body.extend(size(at)?);
                        at += m.text.len() + m.spare.0.get(&TEXT).unwrap_or(&0);
                    }
                    for m in &self.messages {
                        body.extend(&m.text);
                        body.resize(body.len() + m.spare.0.get(&TEXT).unwrap_or(&0), 0);
                    }
                }
                _ => {
                    body.extend((n as u16).to_le_bytes());
                    for m in &self.messages {
                        body.push(m.mark.ok_or("a text has no mark")?);
                    }
                }
            }
            out.extend(tag);
            out.extend(size(body.len())?);
            out.extend([0; 8]);
            out.extend(body);
            out.resize(out.len().next_multiple_of(16), 0xab);
        }
        let len = size(out.len())?;
        out[18..22].copy_from_slice(&len);
        Ok(out)
    }

    pub fn labels(&self) -> HashMap<&[u8], &Message> {
        self.messages.iter().map(|m| (&m.label[..], m)).collect()
    }

    /// As it reads back: the label table lists its messages slot by slot.
    pub fn relisted(mut self) -> Msbt {
        let (m, slots) = (&self.messages, self.slots);
        self.listed.sort_by_key(|&i| slot(&m[i].label, slots));
        self
    }

    /// The same kind of file without a text, for texts only mods have.
    pub fn empty(&self) -> Msbt {
        Msbt { listed: Vec::new(), messages: Vec::new(), ..self.clone() }
    }

    /// Gives a text the places this file has. What its own file didn't say is left at zero. Refused when the text says something
    /// this file has no place for.
    pub fn fit(&self, m: &mut Message) -> Result<(), String> {
        let cols = if self.sections.contains(b"ATR1") { columns(&self.places, self.row)? } else { Vec::new() };
        let old = std::mem::take(&mut m.settings);
        for (id, _, len) in cols {
            let blank = || if len == 4 { Setting::Text(Vec::new()) } else { Setting::Raw(vec![0; len]) };
            m.settings.insert(id, old.get(&id).filter(|s| fits(s, len)).cloned().unwrap_or_else(blank));
        }
        let (style, mark) = (self.sections.contains(b"TSY1"), self.sections.contains(b"AOCM"));
        if old.iter().any(|(id, s)| !s.is_empty() && m.settings.get(id) != Some(s)) || !style && m.style.unwrap_or(-1) != -1 || !mark && m.mark.unwrap_or(NO_MARK) != NO_MARK {
            return Err("it uses a text setting the other files have no place for".into());
        }
        m.style = style.then(|| m.style.unwrap_or(-1));
        m.mark = mark.then(|| m.mark.unwrap_or(NO_MARK));
        Ok(())
    }

    /// A text the file doesn't have yet.
    pub fn add(&mut self, mut m: Message) -> Result<(), String> {
        self.fit(&mut m)?;
        self.listed.push(self.messages.len());
        self.messages.push(m);
        Ok(())
    }
}

fn fits(s: &Setting, len: usize) -> bool {
    match s {
        Setting::Text(_) => len == 4,
        Setting::Raw(r) => len != 4 && r.len() == len,
    }
}

/// The names and numbers of the styles in `Msg/<language>/Msg.msbp` (section SLB1, laid out like a text file's labels).
pub fn styles(b: &[u8]) -> Result<Vec<(Vec<u8>, i32)>, String> {
    if b.get(..10) != Some(b"MsgPrjBn\xff\xfe") || u32_at(b, 18)? != b.len() {
        return Err("it is not a list of text styles".into());
    }
    let mut at = 32;
    while b.get(at..at + 4) != Some(b"SLB1") {
        at = (at + 16 + u32_at(b, at + 4)?).next_multiple_of(16);
    }
    let size = u32_at(b, at + 4)?;
    let list = (at + 16).checked_add(size).and_then(|end| b.get(at + 16..end)).ok_or("it is cut short")?;
    let slots = u32_at(list, 0)?;
    let mut out = Vec::new();
    for s in 0..slots.min(list.len() / 8) {
        let (n, mut at) = (u32_at(list, 4 + 8 * s)?, u32_at(list, 8 + 8 * s)?);
        for _ in 0..n {
            let len = *list.get(at).ok_or("it is cut short")? as usize;
            let name = list.get(at + 1..at + 1 + len).ok_or("it is cut short")?;
            out.push((name.to_vec(), i32::try_from(u32_at(list, at + 1 + len)?).map_err(|_| "it can't be read")?));
            at += 5 + len;
        }
        if out.len() > list.len() {
            return Err("it can't be read".into());
        }
    }
    Ok(out)
}

/// A text as a player reads it: without control codes, on one line.
pub fn plain(text: &[u8]) -> String {
    let (mut out, mut i) = (Vec::new(), 0);
    while i < text.len() {
        if !matches!(text[i], 0 | 0x0e | 0x0f) {
            out.push(if text[i] < 0x20 { 0x20 } else { text[i] });
        }
        i += step(&text[i..]);
    }
    String::from_utf8_lossy(&out).split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn words(s: &str) -> Vec<u8> {
        s.bytes().chain([0]).collect()
    }

    /// A small file with one string setting, one byte setting, styles and marks.
    pub fn file(texts: &[(&str, &str)]) -> Msbt {
        let mut f = Msbt {
            version: 3,
            sections: [b"LBL1", b"ATO1", b"ATR1", b"TSY1", b"TXT2", b"AOCM"].map(|t| *t).to_vec(),
            slots: 3, listed: vec![], places: vec![0, -1, 4], row: 5, messages: vec![],
        };
        for (l, t) in texts {
            let settings = BTreeMap::from([(0, Setting::Text(l.to_lowercase().into_bytes())), (2, Setting::Raw(vec![7]))]);
            f.add(Message { settings, style: Some(1), mark: Some(0xff), ..Message::new(l.as_bytes().to_vec(), words(t)) }).unwrap();
        }
        f
    }

    #[test]
    fn a_file_reads_back_the_same_and_damage_is_refused() {
        let b = file(&[("A", "one"), ("B", ""), ("LONG_LABEL", "three\nlines"), ("D", "語")]).write().unwrap();
        let f = Msbt::read(&b).unwrap();
        assert_eq!(f.write().unwrap(), b);
        assert_eq!(f.messages[2].settings[&0], Setting::Text(b"long_label".to_vec()));
        for cut in 0..b.len() {
            assert!(Msbt::read(&b[..cut]).is_err());
        }
        // no damage may panic, and what still reads must still write
        for at in 0..b.len() {
            for v in [0, 1, 0x7f, 0xff] {
                let mut bad = b.clone();
                bad[at] = v;
                if let Ok(f) = Msbt::read(&bad) {
                    f.write().unwrap();
                }
            }
        }
    }

    #[test]
    fn styles_are_read_by_name() {
        let mut list = vec![];
        for n in [2u32, 1, 20, 2, 27] { list.extend(n.to_le_bytes()); }
        for (name, n) in [("Ab", 1u32), ("C", 0), ("Def", 2)] {
            list.push(name.len() as u8);
            list.extend(name.bytes());
            list.extend(n.to_le_bytes());
        }
        let mut b = b"MsgPrjBn\xff\xfe\0\0\0\x04\x02\0\0\0".to_vec();
        b.resize(32, 0);
        for (tag, body) in [(b"CLR1", &[1u8, 2, 3][..]), (b"SLB1", &list)] {
            b.extend(tag);
            b.extend((body.len() as u32).to_le_bytes());
            b.extend([0; 8]);
            b.extend(body);
            b.resize(b.len().next_multiple_of(16), 0xab);
        }
        let len = (b.len() as u32).to_le_bytes();
        b[18..22].copy_from_slice(&len);
        assert_eq!(styles(&b).unwrap(), [(b"Ab".to_vec(), 1), (b"C".to_vec(), 0), (b"Def".to_vec(), 2)]);
        for cut in 0..b.len() { assert!(styles(&b[..cut]).is_err()); }
        for at in 22..b.len() {
            for v in [0, 1, 0x7f, 0xff] {
                let mut bad = b.clone();
                bad[at] = v;
                let _ = styles(&bad);
            }
        }
    }

    #[test]
    fn blanks_keep_their_zeros_but_are_no_difference() {
        let mut f = file(&[("A", ""), ("B", "b")]);
        let plain = f.write().unwrap();
        f.messages[0].spare.0 = BTreeMap::from([(TEXT, 5), (0, 3)]);
        f.messages[1].spare.0 = BTreeMap::from([(0, 2)]);
        let b = f.write().unwrap();
        assert_ne!(b, plain);
        let back = Msbt::read(&b).unwrap();
        assert_eq!(back.write().unwrap(), b);
        assert_eq!(back, Msbt::read(&plain).unwrap());
    }

    #[test]
    fn control_codes_are_left_out_of_the_words() {
        let t = b"Deal\x0e\x02\0\x01\0\x04\0\x09\0\x09\0 5\x0f\x02\0\x01\0\n!\0";
        assert_eq!(plain(t), "Deal 5 !");
        assert_eq!(plain(&[0x0e, 0]), "");
    }
}
