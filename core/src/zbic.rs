//! Unpacks ZBIC, which the console's own code files are packed with: Zstandard (RFC 8878) with another magic number and another way of
//! writing down its number tables. How those tables are written was learned from the BSD-licensed zstd.c in Atmosphere
//! (https://github.com/Atmosphere-NX/Atmosphere), as kept in https://github.com/kinnay/zbic; the code here is our own.

/// The input ended early or says something impossible.
type Get<T> = Option<T>;

const MAGIC: u32 = 0x4349_425a;
const LL_LOG: u32 = 9;
const OF_LOG: u32 = 8;
const ML_LOG: u32 = 9;

const LL_DEFAULT: [i16; 36] = [4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1, 1, 1, -1, -1, -1, -1];
const OF_DEFAULT: [i16; 29] = [1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1];
const ML_DEFAULT: [i16; 53] = [
    1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1, -1, -1,
];

/// What a code for a length stands for: a start, and how many more bits to add.
fn literal_length(c: u8) -> Get<(u32, u32)> {
    const MORE: [(u32, u32); 20] = [(16, 1), (18, 1), (20, 1), (22, 1), (24, 2), (28, 2), (32, 3), (40, 3), (48, 4), (64, 6), (128, 7), (256, 8), (512, 9), (1024, 10), (2048, 11), (4096, 12), (8192, 13), (16384, 14), (32768, 15), (65536, 16)];
    if c < 16 { Some((c as u32, 0)) } else { MORE.get(c as usize - 16).copied() }
}

fn match_length(c: u8) -> Get<(u32, u32)> {
    const MORE: [(u32, u32); 21] = [(35, 1), (37, 1), (39, 1), (41, 1), (43, 2), (47, 2), (51, 3), (59, 3), (67, 4), (83, 4), (99, 5), (131, 7), (259, 8), (515, 9), (1027, 10), (2051, 11), (4099, 12), (8195, 13), (16387, 14), (32771, 15), (65539, 16)];
    if c < 32 { Some((c as u32 + 3, 0)) } else { MORE.get(c as usize - 32).copied() }
}

/// Bits read from the end of the data to its start. `left` goes below zero when more were asked for than there are: those are zero.
struct Bits<'a> {
    b: &'a [u8],
    left: i64,
}

impl<'a> Bits<'a> {
    fn new(b: &'a [u8]) -> Get<Bits<'a>> {
        let last = *b.last()?;
        // the highest set bit marks the end
        (last != 0).then(|| Bits { b, left: 8 * b.len() as i64 - 1 - last.leading_zeros() as i64 })
    }

    /// The next `n` bits (32 at most) without taking them.
    fn peek(&self, n: u32) -> u64 {
        if n == 0 {
            return 0;
        }
        let from = self.left - n as i64;
        let (at, short) = if from < 0 { (0, -from) } else { (from, 0) };
        let i = (at / 8) as usize;
        let mut w = [0; 8];
        let end = self.b.len().min(i + 8);
        if i < end {
            w[..end - i].copy_from_slice(&self.b[i..end]);
        }
        if short >= n as i64 {
            return 0;
        }
        let have = n as i64 - short;
        (u64::from_le_bytes(w) >> (at % 8) & ((1 << have) - 1)) << short
    }

    fn take(&mut self, n: u32) -> u64 {
        let v = self.peek(n);
        self.left -= n as i64;
        v
    }
}

/// One cell of a decoding table: the symbol, how many bits lead to the next cell, and what to add to them.
type Cell = (u8, u8, u16);

#[derive(Clone)]
struct Fse {
    log: u32,
    cells: Vec<Cell>,
}

impl Fse {
    /// The table for symbols that come up this often (-1: less than once).
    fn new(counts: &[i16], log: u32) -> Get<Fse> {
        let size = 1usize << log;
        let mut syms = vec![0u8; size];
        let mut high = size;
        for (s, _) in counts.iter().enumerate().filter(|(_, c)| **c == -1) {
            high = high.checked_sub(1)?;
            syms[high] = s as u8;
        }
        let (step, mut at) = ((size >> 1) + (size >> 3) + 3, 0);
        for (s, c) in counts.iter().enumerate() {
            for _ in 0..(*c).max(0) {
                syms[at] = s as u8;
                loop {
                    at = (at + step) & (size - 1);
                    if at < high {
                        break;
                    }
                    // every cell below `high` is taken: only right when this was the last symbol
                    if high == 0 {
                        return None;
                    }
                }
            }
        }
        if at != 0 {
            return None;
        }
        let mut next: Vec<u32> = counts.iter().map(|c| c.unsigned_abs() as u32).collect();
        let cells = syms.iter().map(|s| {
            let n = next[*s as usize];
            next[*s as usize] += 1;
            let bits = log - n.checked_ilog2()?;
            Some((*s, bits as u8, ((n << bits) - size as u32) as u16))
        });
        Some(Fse { log, cells: cells.collect::<Get<_>>()? })
    }

    fn one(s: u8) -> Fse {
        Fse { log: 0, cells: vec![(s, 0, 0)] }
    }

    /// Reads a table, and how many bytes it took. This is where ZBIC differs: running totals of the counts, halved into the middle one
    /// over and over, each written as one digit of a long number whose base is the room left for it.
    fn read(b: &[u8], most: usize, max_log: u32) -> Get<(Fse, usize)> {
        let head = *b.first()?;
        let (size, rare) = ((head & 0x7f) as usize, (head >> 7) as u64);
        if size + 1 >= b.len() {
            return None;
        }
        let mut left = size;
        // the number is stored lowest part first, and as much of it kept at hand as fits
        let mut fill = |mut v: u64| {
            while left > 0 && v < 1 << 40 {
                v = v << 8 | b[left] as u64;
                left -= 1;
            }
            (v, left)
        };
        let v = fill(0).0;
        let count = (v % 0x34) as usize + 1;
        let v = fill(v / 0x34).0;
        let log = (v & 7) as u32 + 5;
        if count > most || log > max_log {
            return None;
        }
        let v = fill(v >> 3).0;
        let total = v % (1 << log) + 1 + rare * (count as u64 + 1);
        let (mut v, mut rest) = fill(v >> log);
        let n = (count + 1).next_power_of_two();
        let mut sums = vec![0u64; n + 1];
        sums[n] = total;
        let mut open = vec![(0, n)];
        while let Some((from, to)) = open.pop() {
            if to - from < 2 {
                continue;
            }
            let (a, z, mid) = (sums[from], sums[to], (from + to) / 2);
            if a == z {
                sums[from..to].fill(a);
                continue;
            }
            let room = z.checked_sub(a)? + 1;
            sums[mid] = a + v % room;
            (v, rest) = fill(v / room);
            open.push((from, mid));
            open.push((mid, to));
        }
        let counts: Vec<i16> = (0..=count).map(|i| (sums[i + 1] as i64 - sums[i] as i64 - rare as i64) as i16).collect();
        let used: i64 = counts.iter().map(|c| c.unsigned_abs() as i64).sum();
        if rest != 0 || used != 1 << log || counts.iter().any(|c| *c < -1) {
            return None;
        }
        Some((Fse::new(&counts, log)?, size + 1))
    }
}

/// Literals' codes: for the next `log` bits, the byte they start with and how many of them it takes.
struct Huffman {
    log: u32,
    cells: Vec<(u8, u8)>,
}

impl Huffman {
    fn read(b: &[u8]) -> Get<(Huffman, usize)> {
        let head = *b.first()? as usize;
        let mut weights: Vec<u8> = Vec::new();
        let used;
        if head >= 128 {
            let n = head - 127;
            used = 1 + n.div_ceil(2);
            let d = b.get(1..used)?;
            weights.extend((0..n).map(|i| if i % 2 == 0 { d[i / 2] >> 4 } else { d[i / 2] & 15 }));
        } else {
            used = 1 + head;
            let d = b.get(1..used)?;
            let (t, n) = Fse::read(d, 255, 6)?;
            let mut bits = Bits::new(d.get(n..)?)?;
            let mut at = [bits.take(t.log) as usize, bits.take(t.log) as usize];
            // two chains take turns; when one can't go on, the other's last symbol ends the row
            'all: loop {
                for k in 0..2 {
                    let (s, n, base) = t.cells[at[k]];
                    weights.push(s);
                    if weights.len() > 255 {
                        return None;
                    }
                    at[k] = base as usize + bits.take(n as u32) as usize;
                    if bits.left < 0 {
                        weights.push(t.cells[at[1 - k]].0);
                        break 'all;
                    }
                }
            }
        }
        if weights.len() > 255 || weights.iter().any(|w| *w > 12) {
            return None;
        }
        // the last symbol's weight is what is missing to a power of two
        let sum: u32 = weights.iter().filter(|w| **w > 0).map(|w| 1 << (w - 1)).sum();
        let log = sum.checked_ilog2()? + 1;
        let miss = (1u32 << log) - sum;
        if log > 12 || !miss.is_power_of_two() {
            return None;
        }
        weights.push(miss.ilog2() as u8 + 1);
        let mut cells = Vec::with_capacity(1 << log);
        for w in 1..=log as u8 {
            for (s, _) in weights.iter().enumerate().filter(|(_, x)| **x == w) {
                cells.extend(std::iter::repeat_n((s as u8, log as u8 + 1 - w), 1 << (w - 1)));
            }
        }
        (cells.len() == 1 << log).then_some((Huffman { log, cells }, used))
    }

    fn stream(&self, b: &[u8], n: usize, out: &mut Vec<u8>) -> Get<()> {
        let mut bits = Bits::new(b)?;
        for _ in 0..n {
            let (s, k) = self.cells[bits.peek(self.log) as usize];
            bits.left -= k as i64;
            out.push(s);
        }
        (bits.left == 0).then_some(())
    }
}

/// What one block leaves for the next.
struct Carry {
    huffman: Option<Huffman>,
    tables: [Option<Fse>; 3],
    offsets: [usize; 3],
}

fn number(b: &[u8], n: usize) -> Get<u64> {
    Some(b.get(..n)?.iter().rev().fold(0, |v, x| v << 8 | *x as u64))
}

/// The block's literals, and how many bytes they took.
fn literals(b: &[u8], carry: &mut Carry) -> Get<(Vec<u8>, usize)> {
    let head = *b.first()?;
    let (kind, form) = (head & 3, head >> 2 & 3);
    if kind < 2 {
        let (n, shift) = [(1, 3), (2, 4), (1, 3), (3, 4)][form as usize];
        let size = (number(b, n)? >> shift) as usize;
        return if kind == 0 { Some((b.get(n..n + size)?.to_vec(), n + size)) } else { Some((vec![*b.get(n)?; (size <= 1 << 17).then_some(size)?], n + 1)) };
    }
    let (n, width) = [(3, 10), (3, 10), (4, 14), (5, 18)][form as usize];
    let v = number(b, n)? >> 4;
    let (size, packed) = ((v & ((1 << width) - 1)) as usize, (v >> width) as usize);
    if size > 1 << 17 {
        return None;
    }
    let mut d = b.get(n..n + packed)?;
    if kind == 2 {
        let (h, used) = Huffman::read(d)?;
        carry.huffman = Some(h);
        d = &d[used..];
    }
    let h = carry.huffman.as_ref()?;
    let mut out = Vec::with_capacity(size);
    if form == 0 {
        h.stream(d, size, &mut out)?;
    } else {
        let each = size.div_ceil(4);
        let mut at = 6;
        for k in 0..3 {
            let len = number(d.get(2 * k..)?, 2)? as usize;
            h.stream(d.get(at..at + len)?, each, &mut out)?;
            at += len;
        }
        h.stream(d.get(at..)?, size.checked_sub(3 * each)?, &mut out)?;
    }
    Some((out, n + packed))
}

fn block(b: &[u8], start: usize, out: &mut Vec<u8>, carry: &mut Carry) -> Get<()> {
    let (lits, used) = literals(b, carry)?;
    let b = &b[used..];
    let first = *b.first()? as usize;
    let (count, mut at) = match first {
        0..=127 => (first, 1),
        128..=254 => ((first - 128) << 8 | *b.get(1)? as usize, 2),
        _ => (number(b.get(1..)?, 2)? as usize + 0x7f00, 3),
    };
    if count == 0 {
        out.extend(lits);
        return (b.len() == 1).then_some(());
    }
    let modes = *b.get(at)?;
    at += 1;
    let kinds: [(&[i16], u32, usize, u32); 3] = [(&LL_DEFAULT, 6, 35, LL_LOG), (&OF_DEFAULT, 5, 31, OF_LOG), (&ML_DEFAULT, 6, 52, ML_LOG)];
    for (k, (usual, log, most, max_log)) in kinds.into_iter().enumerate() {
        match modes >> (6 - 2 * k) & 3 {
            0 => carry.tables[k] = Some(Fse::new(usual, log)?),
            1 => {
                carry.tables[k] = Some(Fse::one(*b.get(at)?));
                at += 1;
            }
            2 => {
                let (t, used) = Fse::read(b.get(at..)?, most, max_log)?;
                carry.tables[k] = Some(t);
                at += used;
            }
            _ => {}
        }
    }
    let [Some(ll), Some(of), Some(ml)] = &carry.tables else { return None };
    let mut bits = Bits::new(b.get(at..)?)?;
    let mut s = [ll, of, ml].map(|t| bits.take(t.log) as usize);
    let (mut lits, whole) = (&lits[..], out.len());
    for i in 0..count {
        let (l, o, m) = (ll.cells[s[0]], of.cells[s[1]], ml.cells[s[2]]);
        if o.0 > 31 {
            return None;
        }
        let value = (1usize << o.0) + bits.take(o.0 as u32) as usize;
        let (base, more) = match_length(m.0)?;
        let long = base as usize + bits.take(more) as usize;
        let (base, more) = literal_length(l.0)?;
        let plain = base as usize + bits.take(more) as usize;
        let last = &mut carry.offsets;
        let back = if value > 3 {
            *last = [value - 3, last[0], last[1]];
            last[0]
        } else {
            // one of the last three again; after no literals the first of them makes no sense, so each means the next
            match value - 1 + usize::from(plain == 0) {
                0 => last[0],
                1 => {
                    *last = [last[1], last[0], last[2]];
                    last[0]
                }
                n => {
                    let o = if n == 2 { last[2] } else { last[0].checked_sub(1)? };
                    *last = [o, last[0], last[1]];
                    o
                }
            }
        };
        if i + 1 < count {
            for (k, c) in [(0, l), (2, m), (1, o)] {
                s[k] = c.2 as usize + bits.take(c.1 as u32) as usize;
            }
        }
        // no block holds more than 128 KiB
        if bits.left < 0 || out.len() - whole + plain + long > 1 << 17 {
            return None;
        }
        out.extend(lits.get(..plain)?);
        lits = &lits[plain..];
        let from = out.len().checked_sub(back).filter(|f| back > 0 && *f >= start)?;
        if back >= long {
            out.extend_from_within(from..from + long);
        } else {
            for k in from..from + long {
                out.push(out[k]);
            }
        }
    }
    out.extend(lits);
    (bits.left == 0).then_some(())
}

/// The unpacked data, `size` bytes. None when the input is damaged.
pub fn unpack(mut b: &[u8], size: usize) -> Get<Vec<u8>> {
    let mut out = Vec::new();
    while !b.is_empty() {
        if number(b, 4)? != MAGIC as u64 {
            return None;
        }
        let head = *b.get(4)?;
        let single = head >> 5 & 1;
        let long = [single as usize, 2, 4, 8][(head >> 6) as usize];
        let at = 5 + usize::from(single == 0) + [0, 1, 2, 4][(head & 3) as usize] + long;
        b = b.get(at..)?;
        let start = out.len();
        let mut carry = Carry { huffman: None, tables: [None, None, None], offsets: [1, 4, 8] };
        loop {
            let h = number(b, 3)? as usize;
            let (n, kind) = (h >> 3, h >> 1 & 3);
            b = &b[3..];
            let used = if kind == 1 { 1 } else { n };
            let d = b.get(..used)?;
            if kind < 2 && n > size - out.len() {
                return None;
            }
            match kind {
                0 => out.extend(d),
                1 => out.resize(out.len() + n, d[0]),
                2 => block(d, start, &mut out, &mut carry)?,
                _ => return None,
            }
            if out.len() > size {
                return None;
            }
            b = &b[used..];
            if h & 1 == 1 {
                break;
            }
        }
        if head & 4 != 0 {
            b = b.get(4..)?;
        }
    }
    (out.len() == size).then_some(out)
}

/// SHA-256 (FIPS 180-4): a code file names that of its unpacked parts.
pub fn sha256(b: &[u8]) -> [u8; 32] {
    // the fractional parts of the cube roots (k) and square roots (h) of the first primes
    let primes = (2u64..).filter(|n| (2..*n).take_while(|d| d * d <= *n).all(|d| n % d != 0));
    let frac = |p: u64, root: u32| {
        // the largest x with x^root <= p * 2^(32 * root), its low 32 bits
        let (mut lo, mut hi) = (0u128, 1u128 << 36);
        while hi - lo > 1 {
            let x = (lo + hi) / 2;
            // p * 2^96 and x^3 (108 bits) fit in 128
            if x.pow(root) <= (p as u128) << (32 * root) { lo = x } else { hi = x }
        }
        lo as u32
    };
    let primes: Vec<u64> = primes.take(64).collect();
    let k: Vec<u32> = primes.iter().map(|p| frac(*p, 3)).collect();
    let mut h: Vec<u32> = primes[..8].iter().map(|p| frac(*p, 2)).collect();
    let whole = b.len() / 64 * 64;
    let mut end = b[whole..].to_vec();
    end.push(0x80);
    end.resize(if end.len() > 56 { 120 } else { 56 }, 0);
    end.extend((8 * b.len() as u64).to_be_bytes());
    let mut w = [0u32; 64];
    for c in b[..whole].chunks_exact(64).chain(end.chunks_exact(64)) {
        for i in 0..64 {
            w[i] = if i < 16 {
                u32::from_be_bytes([c[4 * i], c[4 * i + 1], c[4 * i + 2], c[4 * i + 3]])
            } else {
                let (x, y) = (w[i - 15], w[i - 2]);
                let s0 = x.rotate_right(7) ^ x.rotate_right(18) ^ x >> 3;
                let s1 = y.rotate_right(17) ^ y.rotate_right(19) ^ y >> 10;
                w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1)
            };
        }
        let mut v: [u32; 8] = h[..].try_into().unwrap();
        for i in 0..64 {
            let [a, bb, c, d, e, f, g, hh] = v;
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let t1 = hh.wrapping_add(s1).wrapping_add(e & f ^ !e & g).wrapping_add(k[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let t2 = s0.wrapping_add(a & bb ^ a & c ^ bb & c);
            v = [t1.wrapping_add(t2), a, bb, c, d.wrapping_add(t1), e, f, g];
        }
        h.iter_mut().zip(v).for_each(|(h, v)| *h = h.wrapping_add(v));
    }
    let mut out = [0; 32];
    out.chunks_exact_mut(4).zip(h).for_each(|(o, h)| o.copy_from_slice(&h.to_be_bytes()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Our own made-up text, packed with the `zbic` package's code: literals with a code table, sequences with tables of their own.
    const PACKED: &str = "5a424943606b03750900b2c81a1b056412dad5052dbaff6cc346e0138ad2f0959b48caf45237a2720188039ac82855e6fd25368385ace1\
         6e901298183e638b26aab4693f8642e17bbaa3d3db660991e933648f3f4d73a11d6a7b5f90ad4ec44be8547e503b9dbd4563a8b5437600\
         8c4049ced92128e7ab0869a807bfa3be847c295107f82065f8effd020aa1df3f11abe4a26d9501210a3159fd263abb91af60a06925b8ab\
         3626099475aae66acc03640a109264921e3ac7699b47a9171b30ca79d3280001f203a504c6f3bcf247b8fc38cd344ae6a825f5461152b1\
         bcc420079acf25bff4243193fc9ff9d0f3e610ca4243d444ab21a35b8477e301fa0f40ce878730fb156ad6c1d3a1a84c54be358018a2ed\
         33eae07a1e54fc46c6d6ed0c722f02d558eb3cf11e00c0a7a8094515b108a38acb0c6b5501";

    fn text() -> Vec<u8> {
        let (mut r, mut out) = (7u32, Vec::new());
        let mut n = || {
            r = r.wrapping_mul(1664525).wrapping_add(1013904223);
            r >> 16
        };
        for i in 0..120 {
            if n() % 3 > 0 {
                out.extend(format!("{} of {} mods; ", i % 13, n() % 50).bytes());
            } else {
                out.push(97 + (n() % 20) as u8);
            }
        }
        out
    }

    #[test]
    fn unpacks() {
        let p: Vec<u8> = (0..PACKED.len()).step_by(2).map(|i| u8::from_str_radix(&PACKED[i..i + 2], 16).unwrap()).collect();
        let t = text();
        assert!(unpack(&p, t.len()) == Some(t.clone()));
        assert_eq!(unpack(&p, t.len() + 1), None);
        // one byte over and over, far more than the file says it holds
        let bomb = [&MAGIC.to_le_bytes()[..], &[0x20, 0], &[0xfb, 0xff, 0xff, 7]].concat();
        assert_eq!(unpack(&bomb, 100), None);
        // damaged input is refused or gives something else, and never panics
        for i in 0..p.len() {
            for x in [1, 0x10, 0x80, 0xff] {
                let mut q = p.clone();
                q[i] ^= x;
                let _ = unpack(&q, t.len());
            }
            assert_eq!(unpack(&p[..i], t.len()), None);
        }
    }

    #[test]
    fn hashes() {
        let hex = |b: &[u8]| sha256(b).iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(hex(&[b'a'; 119]), "31eba51c313a5c08226adf18d4a359cfdfd8d2e816b13f4af952f7ea6584dcfb");
    }
}
