//! A shared hook does not need a code copy. Two patches may agree at the
//! first overlap and differ at another, so check all the actual writes.
use crate::code::{self, ByteClash, PatchFile, Scan, MAIN_BASE};
use crate::codefix::Original;
use crate::host::Kind;
use std::fs;

// Use the scan's validated offsets and lengths. Refuse to infer equality
// if the patch changed, or its text uses an unsupported encoding.
fn records(p: &PatchFile) -> Option<Vec<(u64, Vec<u8>)>> {
    let bytes = fs::read(&p.path).ok()?;
    if p.file.to_ascii_lowercase().ends_with(".pchtxt") {
        let depth = p.file[p.mod_name.len()..].matches('/').count();
        let emulator = !code::mod_rules_recomp(p.path.ancestors().nth(depth)?);
        let text = std::str::from_utf8(&bytes)
            .ok()?
            .trim_start_matches('\u{feff}');
        let lines: Vec<_> = text.lines().collect();
        if lines.iter().any(|s| {
            s.trim_start()
                .to_ascii_lowercase()
                .starts_with("@little-endian")
        }) {
            return None;
        }
        let writes = code::pchtxt_lines(text, emulator).1;
        if writes
            .iter()
            .map(|&(_, o, n)| (o, n))
            .ne(p.ranges.iter().copied())
        {
            return None;
        }
        return writes
            .into_iter()
            .map(|(i, off, n)| {
                let words = code::strip_comment(lines[i], emulator)
                    .split_whitespace()
                    .skip(1);
                let hex: String = if emulator {
                    words.last()?.into()
                } else {
                    words.collect()
                };
                if hex.len() as u64 != 2 * n || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
                    return None;
                }
                Some((
                    off,
                    (0..hex.len())
                        .step_by(2)
                        .map(|j| u8::from_str_radix(&hex[j..j + 2], 16).ok())
                        .collect::<Option<_>>()?,
                ))
            })
            .collect();
    }
    if code::parse_ips(&bytes).ok()? != p.ranges {
        return None;
    }
    let width = if bytes.starts_with(b"IPS32") { 4 } else { 3 };
    let mut i = 5;
    Some(
        p.ranges
            .iter()
            .map(|&(off, len)| {
                i += width + 2;
                if bytes[i - 2..i] == [0, 0] {
                    i += 3;
                    (off, vec![bytes[i - 1]; len as usize])
                } else {
                    i += len as usize;
                    (off, bytes[i - len as usize..i].to_vec())
                }
            })
            .collect(),
    )
}

pub(super) fn harmless<'a>(
    scan: &Scan,
    x: &ByteClash,
    kind: Kind,
    game: impl Fn() -> Option<&'a Original>,
) -> bool {
    let read = |id: &(String, String)| {
        records(
            scan.patches
                .iter()
                .find(|p| p.mod_name == id.0 && p.file == id.1)?,
        )
    };
    let (Some(a), Some(b)) = (read(&x.first), read(&x.later)) else {
        return false;
    };
    // ObeliskChamber fefw_build.py:1652-1658 and fefw-recomp
    // fefw_build.py:654-661 reserve segment padding even on equal writes.
    // Also leave any interior additions to the same test as the mover.
    let layout = if matches!(kind, Kind::ObeliskChamber | Kind::FefwRecomp) {
        let Some(g) = game() else { return false };
        Some((g, g.data()))
    } else {
        None
    };
    for (i, first) in a {
        for (j, later) in &b {
            let from = i.max(*j);
            let to = (i + first.len() as u64).min(*j + later.len() as u64);
            if from >= to {
                continue;
            }
            if first[(from - i) as usize..(to - i) as usize]
                != later[(from - j) as usize..(to - j) as usize]
            {
                return false;
            }
            if let Some((g, data)) = &layout {
                if from < 0x100 {
                    return false;
                }
                let (start, end) = (MAIN_BASE + from - 0x100, MAIN_BASE + to - 0x100);
                if !data.iter().any(|&(a, b)| a <= start && end <= b)
                    && (end > g.text_end() || ((start & !3)..end).step_by(4).any(|a| g.addition(a)))
                {
                    return false;
                }
            }
        }
    }
    true
}
