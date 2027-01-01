//! Clues only. Never load a DLL, follow a path in a message, or use
//! anything in a previous run's log to order the current mods.
use super::{plain, shorten, Original, MAIN_BASE};
use crate::{arm, code};
use object::{read::pe::PeFile64, Object, ObjectSection};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::Path,
};

pub(super) fn read(file: &Path, limit: u64) -> Option<Vec<u8>> {
    let meta = crate::record::plain(file).ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut buf = Vec::new();
    std::fs::File::open(file)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut buf)
        .ok()?;
    (buf.len() <= limit as usize).then_some(buf)
}

pub(super) fn description(dir: &Path, about: &str) -> Option<String> {
    if !about.trim().is_empty() {
        return Some(plain(about));
    }
    for name in [
        "mod.json",
        "mod.ini",
        "README.md",
        "README.txt",
        "readme.md",
        "readme.txt",
    ] {
        let Some(bytes) = read(&dir.join(name), 256 * 1024) else {
            continue;
        };
        let s = String::from_utf8_lossy(&bytes);
        let s = s.trim_start_matches('\u{feff}');
        let t = match name {
            "mod.json" => serde_json::from_str::<serde_json::Value>(s)
                .ok()
                .and_then(|v| {
                    ["description", "name"]
                        .iter()
                        .find_map(|&key| v.get(key)?.as_str().map(plain))
                }),
            "mod.ini" => ["description", "name"].iter().find_map(|key| {
                s.lines().find_map(|l| {
                    let (k, v) = l.split_once('=')?;
                    k.trim().eq_ignore_ascii_case(key).then(|| plain(v))
                })
            }),
            _ => Some(plain(s)),
        };
        if t.as_ref().is_some_and(|t| !t.is_empty()) {
            return t;
        }
    }
    None
}

/// Titles are about an entire file. They must never fill a missing local note.
#[derive(Debug, Default)]
pub struct Words {
    pub titles: BTreeSet<String>,
    pub compatibility: BTreeSet<String>,
}

pub(super) fn note(text: &str) -> Option<String> {
    let raw = plain(text);
    let mut fields = raw.split_whitespace();
    let first = fields.next()?;
    let rest = fields.collect::<Vec<_>>().join("");
    if !raw.chars().any(char::is_alphabetic)
        || first.len() == 8
            && first.bytes().all(|b| b.is_ascii_hexdigit())
            && (rest.starts_with(['"', '\'']) || rest.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    let cleaned = raw
        .split_whitespace()
        .filter(|s| {
            let low = s.to_ascii_lowercase();
            !low.contains("://")
                && !low.contains("www.")
                && !low.contains("mailto:")
                && !low.contains("0x")
                && !low.contains("(partial)")
                && !s.eq_ignore_ascii_case("none")
        })
        .collect::<Vec<_>>()
        .join(" ");
    cleaned.chars().any(char::is_alphabetic).then_some(cleaned)
}

fn advice(text: &str) -> bool {
    let low = text.to_lowercase();
    [
        "works alone",
        "work with ",
        "works with ",
        "works together",
        "not together",
        "do not install",
        "don't install",
        "incompatible",
        "not compatible",
        "compatible with",
    ]
    .iter()
    .any(|s| low.contains(s))
}

impl Words {
    fn heading(&mut self, head: &str) {
        for sentence in head.split(". ").map(str::trim).filter(|s| advice(s)) {
            if let Some(n) = note(sentence) {
                if self.compatibility.len() < 3 {
                    self.compatibility.insert(n);
                }
            }
        }
    }
    fn title(&mut self, text: &str) {
        if self.titles.len() < 3 && !advice(text) {
            if let Some(n) = note(text) {
                self.titles.insert(n);
            }
        }
    }
    pub(super) fn hook_file(&mut self, path: &Path) {
        let Some(bytes) = read(path, 2 << 20) else {
            return;
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut head = String::new();
        for s in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
            if s.to_ascii_lowercase().starts_with("@nsobid") {
                self.title(&head);
                self.heading(&head);
                break;
            }
            if let Some(c) = s.strip_prefix('#') {
                head.push_str(c);
                head.push(' ')
            } else if !s.is_empty() {
                break;
            }
        }
    }
}

pub(super) fn comments(
    p: &code::PatchFile,
    out: &mut BTreeMap<(String, u64), String>,
    words: &mut Words,
) {
    let Some(bytes) = read(&p.path, 2 << 20) else {
        return;
    };
    let text = String::from_utf8_lossy(&bytes);
    let emulator = !code::mod_rules_recomp(&super::super::mod_dir(p));
    sections(
        text.trim_start_matches('\u{feff}'),
        emulator,
        &p.mod_name,
        out,
        words,
    )
}

fn sections(
    text: &str,
    emulator: bool,
    m: &str,
    out: &mut BTreeMap<(String, u64), String>,
    words: &mut Words,
) {
    let active = code::pchtxt_lines(text, emulator)
        .1
        .into_iter()
        .map(|(i, a, n)| (i, (a, n)))
        .collect::<BTreeMap<_, _>>();
    let (mut head, mut above) = (String::new(), String::new());
    let (mut started, mut fresh) = (false, true);
    for (i, s) in text.lines().map(str::trim).enumerate() {
        started |= s.eq_ignore_ascii_case("@enabled") || active.contains_key(&i);
        if let Some(&(offset, size)) = active.get(&i) {
            let tail = s
                .strip_prefix(code::strip_comment(s, emulator))
                .unwrap_or("")
                .trim_start_matches(['#', '/', ' ']);
            let local = if tail.is_empty() { &above } else { tail };
            if offset >= 0x100 {
                if let Some(a) = MAIN_BASE.checked_add(offset - 0x100) {
                    for pc in (a & !3..a.saturating_add(size)).step_by(4).take(256) {
                        let key = (m.to_string(), pc);
                        if let Some(n) = note(local) {
                            out.insert(key, n);
                        } else {
                            out.remove(&key);
                        }
                    }
                }
            }
            fresh = false;
        } else if let Some(c) = s.strip_prefix("//").or_else(|| s.strip_prefix('#')) {
            let c = c.trim_start_matches(['#', '/', ' ']);
            if !started {
                if head.is_empty() {
                    words.title(c)
                }
                head.push_str(c);
                head.push(' ');
            } else {
                if !fresh || note(c).is_none() {
                    above.clear()
                }
                if advice(c) {
                    words.heading(c);
                    above.clear()
                } else if note(c).is_some() {
                    above.push_str(c);
                    above.push(' ')
                }
                fresh = true;
            }
        } else {
            above.clear();
            fresh = true
        }
    }
    words.heading(&head)
}
/// An address formed by ADR or adjacent ADRP + ADD can point at text.
/// Don't call this the function's name, or display arbitrary binary data.
pub(super) fn game_text(g: &Original, (start, end): (u64, u64)) -> Option<String> {
    let data = g.code.data_parts.first()?;
    let base = MAIN_BASE + g.code.parts.get(1)?.0;
    for at in (start..end).step_by(4).take(128) {
        let Some(w) = g.word(at) else { continue };
        if w & 31 == 31 {
            continue;
        }
        let target = if w & 0x9f000000 == 0x10000000 {
            arm::reach(w, at)
        } else {
            arm::page(w, at).and_then(|page| {
                let next = g.word(at + 4)?;
                (at + 4 < end
                    && next & 0xffc00000 == 0x91000000
                    && (next >> 5) & 31 == w & 31
                    && next & 31 != 31)
                    .then(|| page + u64::from((next >> 10) & 4095))
            })
        };
        let Some(t) = target
            .and_then(|x| x.checked_sub(base))
            .and_then(|o| data.get(o as usize..))
        else {
            continue;
        };
        let Some(n) = t.iter().take(97).position(|&x| x == 0) else {
            continue;
        };
        if let Ok(s) = std::str::from_utf8(&t[..n]) {
            if s.chars().filter(|c| c.is_alphabetic()).count() >= 4
                && !s.chars().any(char::is_control)
            {
                return Some(format!("Text referenced here — “{}”", plain(s)));
            }
        }
    }
    None
}

#[derive(Debug, Default)]
pub struct Dll {
    pub file: String,
    /// Embedded strings, never proof of a read, write or key press.
    pub mentions: BTreeSet<String>,
    pub keys: BTreeSet<String>,
    returns: BTreeMap<(String, u64), BTreeSet<u32>>,
}

impl Dll {
    pub fn read(path: &Path) -> Option<Self> {
        let b = read(path, 64 << 20)?;
        let pe = PeFile64::parse(b.as_slice()).ok()?;
        if pe.architecture() != object::Architecture::X86_64 {
            return None;
        }
        let mut dll = Self {
            file: plain(path.file_name()?.to_str()?),
            ..Self::default()
        };
        let keys = key_imports(&pe).unwrap_or_default();
        for sec in pe.sections() {
            let Ok(data) = sec.data() else { continue };
            if sec.kind() == object::SectionKind::Text {
                dll.code(data, sec.address(), &keys);
            } else if matches!(
                sec.kind(),
                object::SectionKind::ReadOnlyData | object::SectionKind::Data
            ) {
                for s in data
                    .split(|b| *b == 0)
                    .filter(|s| (4..=140).contains(&s.len()))
                {
                    let Ok(s) = std::str::from_utf8(s) else {
                        continue;
                    };
                    if s.contains(['%', '\n', '\r']) || s.chars().any(char::is_control) {
                        continue;
                    }
                    let ext = s.rsplit('.').next().unwrap().to_ascii_lowercase();
                    if matches!(
                        ext.as_str(),
                        "bin" | "json" | "ini" | "msbt" | "zst" | "toml" | "cfg" | "txt"
                    ) && s.contains('.')
                        || s.split_once('_').is_some_and(|(k, v)| {
                            k.ends_with("ID")
                                && k.len() <= 6
                                && !v.is_empty()
                                && k.chars().all(|c| c.is_ascii_uppercase())
                        })
                    {
                        dll.mentions.insert(plain(s));
                        if dll.mentions.len() >= 128 {
                            break;
                        }
                    }
                }
            }
        }
        Some(dll)
    }

    // Windows x64. Only a contiguous literal site in RCX, address of
    // callback in RDX and indirect call with the expected table offset.
    // ObeliskChamber runtime/include/nxrt/mod_api.h:110–111,181–194,
    // fefw-recomp:76,132–145, EmblemWeave:89,142–155. This pattern
    // cannot prove the table identity, reachability or registration.
    fn code(&mut self, data: &[u8], base: u64, keys: &BTreeSet<u64>) {
        for (i, b) in data.windows(11).enumerate() {
            if b[0] == 0xb9 && b[2..7] == [0, 0, 0, 0xff, 0x15] {
                let delta = i32::from_le_bytes(b[7..11].try_into().unwrap());
                if keys.contains(
                    &base
                        .wrapping_add((i + 11) as u64)
                        .wrapping_add_signed(delta as i64),
                ) {
                    self.keys.insert(match b[1] {
                        x @ 0x70..=0x87 => format!("F{}", x - 0x6f),
                        x => format!("key 0x{x:02x}"),
                    });
                }
            }
            if b[..2] != [0x48, 0xb9] {
                continue;
            }
            let Some(s) = data.get(i..i + 23) else {
                continue;
            };
            if s[10..13] != [0x48, 0x8d, 0x15]
                || s[17..21] != [0x45, 0x33, 0xc0, 0xff]
                || s[21] & 0xf8 != 0x50
                || s[21] & 7 == 4
            {
                continue;
            }
            let kind = match s[22] {
                40 => "midhook",
                48 => "entryhook",
                _ => continue,
            };
            let addr = u64::from_le_bytes(s[2..10].try_into().unwrap());
            let delta = i32::from_le_bytes(s[13..17].try_into().unwrap());
            let Some(body) = (i + 17)
                .checked_add_signed(delta as isize)
                .and_then(|j| data.get(j..))
            else {
                continue;
            };
            let n = match body {
                [0x31 | 0x33, 0xc0, 0xc3, ..] => 0,
                [0xb8, a, b, c, d, 0xc3, ..] => u32::from_le_bytes([*a, *b, *c, *d]),
                _ => continue,
            };
            self.returns
                .entry((kind.into(), addr))
                .or_default()
                .insert(n);
        }
    }

    pub fn answer(&self, kind: &str, addr: u64) -> Option<&'static str> {
        let values = self.returns.get(&(kind.into(), addr))?;
        if values.len() != 1 {
            return None;
        }
        Some(if values.contains(&0) {
            "A possible callback only returns zero, letting play continue."
        } else {
            "A possible callback immediately reports the call handled, skipping the rest."
        })
    }
}

fn key_imports(pe: &PeFile64<'_>) -> Option<BTreeSet<u64>> {
    use object::{pe::ImageNtHeaders64, read::pe::ImageThunkData, LittleEndian as LE};
    let imports = pe.import_table().ok()??;
    let mut ds = imports.descriptors().ok()?;
    let mut slots = BTreeSet::new();
    while let Some(d) = ds.next().ok()? {
        if !imports
            .name(d.name.get(LE))
            .ok()?
            .eq_ignore_ascii_case(b"user32.dll")
        {
            continue;
        }
        let first = d.first_thunk.get(LE);
        let mut thunks = imports.thunks(d.original_first_thunk.get(LE)).ok()?;
        let mut slot = pe.relative_address_base().wrapping_add(first as u64);
        while let Some(t) = thunks.next::<ImageNtHeaders64>().ok()? {
            if !t.is_ordinal()
                && matches!(
                    imports.hint_name(t.address()).ok()?.1,
                    b"GetAsyncKeyState" | b"GetKeyState"
                )
            {
                slots.insert(slot);
            }
            slot = slot.wrapping_add(8);
        }
    }
    Some(slots)
}

/// Explicitly selected dllhost run-*.log. The prototype does not bind
/// a report to a build. Keep it separate from this installation's claims.
#[derive(Debug, Default)]
pub struct Observations {
    pub orders: Vec<(String, u64, String)>,
    pub tables: Vec<String>,
}
impl Observations {
    pub fn read(path: &Path) -> Result<Self, String> {
        let b = read(path, 16 << 20).ok_or("Can't read the DLL run report (up to 16 MB).")?;
        Ok(Self::parse(&String::from_utf8_lossy(&b)))
    }
    pub fn parse(text: &str) -> Self {
        let mut seen = Self::default();
        // dllhost/src/chain.rs:116–126, tables.rs:218,233. Orders are
        // snapshots. A later removal can change which callbacks run.
        for line in text.lines() {
            if line.starts_with("Conflict in ") {
                seen.tables.push(shorten(line, 700));
            } else if let Some((key, order)) = line.split_once(" order: ") {
                let Some((kind, a)) = key.split_once(' ') else {
                    continue;
                };
                if !matches!(kind, "inline" | "entryhook" | "midhook") {
                    continue;
                }
                if let Ok(addr) = u64::from_str_radix(a, 16) {
                    seen.orders.push((kind.into(), addr, shorten(order, 480)));
                }
            }
        }
        seen
    }
    pub fn print(&self, details: bool) {
        println!("Seen while playing in the selected DLL report. Mods or versions may have changed since then.");
        for (kind, at, order) in &self.orders {
            let place = if details {
                format!(" at 0x{at:x}")
            } else {
                String::new()
            };
            println!("  {kind} registration order{place} — {order}");
        }
        for line in &self.tables {
            println!(
                "  {}",
                if details {
                    line
                } else {
                    line.split(" choice ").next().unwrap_or(line)
                }
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sections_are_local_and_disabled_lines_are_not_notes() {
        let mut words = Words::default();
        let mut out = BTreeMap::new();
        let text="// Toy\n// Works alone or with its companion.\n@nsobid-11111111111111111111111111111111\n@enabled\n// Speed\n00000100 AABBCCDD\n00000104 AABBCCDD\n// 00000108 DEADBEEF\n0000010C AABBCCDD\n// ---------\n00000110 AABBCCDD";
        sections(text, false, "Toy", &mut out, &mut words);
        assert_eq!(words.titles.len(), 1);
        assert_eq!(words.compatibility.len(), 1);
        assert_eq!(out.len(), 2);
        assert!(out.values().all(|s| s == "Speed"));
        assert_eq!(note("00000200 \"Hi\""), None);
        assert_eq!(note("------"), None);
        assert_eq!(
            note("60 FPS \u{202e}https://example.com 0x71000000"),
            Some("60 FPS".into())
        );
    }
    #[test]
    fn run_log_is_history_only() {
        let o=Observations::parse("entryhook 123 order: A -> B\ninline xyz order: bad\nConflict in toy. A set 3, B set 4. Selected B. choice abc\n");
        assert_eq!(o.orders, vec![("entryhook".into(), 0x123, "A -> B".into())]);
        assert_eq!(o.tables.len(), 1);
        assert_eq!(plain("a\u{202e}\nb\u{1b}"), "a b");
        assert!(plain(&"t".repeat(900)).ends_with('…'));
    }
    #[test]
    fn literal_callback_must_match_kind_and_site() {
        let mut code = vec![
            0x48, 0xb9, 9, 0, 0, 0, 0, 0, 0, 0, 0x48, 0x8d, 0x15, 6, 0, 0, 0, 0x45, 0x33, 0xc0,
            0xff, 0x50, 48, 0x31, 0xc0, 0xc3,
        ];
        let mut dll = Dll::default();
        dll.code(&code, 0, &BTreeSet::new());
        assert!(dll.answer("entryhook", 9).unwrap().contains("zero"));
        assert_eq!(dll.answer("midhook", 9), None);
        code[23] = 0x90;
        let mut dll = Dll::default();
        dll.code(&code, 0, &BTreeSet::new());
        assert_eq!(dll.answer("entryhook", 9), None);
    }
}
