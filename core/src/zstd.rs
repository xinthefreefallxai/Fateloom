//! The game's `.zst` files. Written the way the game's own are: one frame that says how long its content is, so a program that
//! asks for the size first (ZSTD_getFrameContentSize) gets it.

use std::io::Read;

const MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
/// The game's largest is a layout archive of 75 MB.
pub const LIMIT: u64 = 512 << 20;
/// The game's own small files are a single segment. Larger ones name a window of 8 MB.
const SINGLE: usize = 8 << 20;

pub fn unpack(data: &[u8]) -> Result<Vec<u8>, String> {
    const BAD: &str = "its compressed data can't be read";
    if !data.starts_with(&MAGIC) {
        return Err("it isn't compressed, although its name ends in .zst".into());
    }
    let mut out = Vec::new();
    let mut rest = data;
    // a file can hold several frames, one after the other
    while !rest.is_empty() {
        let mut frame = ruzstd::decoding::StreamingDecoder::new(&mut rest).map_err(|_| BAD)?;
        frame.by_ref().take(LIMIT + 1 - out.len() as u64).read_to_end(&mut out).map_err(|_| BAD)?;
        if out.len() as u64 > LIMIT {
            return Err("it unpacks to more than 512 MB".into());
        }
    }
    Ok(out)
}

pub fn pack(data: &[u8]) -> Result<Vec<u8>, String> {
    use ruzstd::encoding::{compress_to_vec, CompressionLevel};
    for level in [CompressionLevel::Fastest, CompressionLevel::Uncompressed] {
        if let Some(out) = sized(&compress_to_vec(data, level), data.len()) {
            if unpack(&out).is_ok_and(|b| b == data) {
                return Ok(out);
            }
        }
    }
    Err("it can't be compressed again".into())
}

/// The encoder leaves the content size out. The same blocks under a header that has it (RFC 8878, 3.1.1.1).
fn sized(frame: &[u8], len: usize) -> Option<Vec<u8>> {
    let (&flags, blocks) = frame.strip_prefix(&MAGIC)?.split_first()?;
    // only the encoder's own form: no size, no dictionary, a window byte
    if flags & 0b1110_0011 != 0 {
        return None;
    }
    let (&window, blocks) = blocks.split_first()?;
    let checksum = flags & 0b100;
    let size = u32::try_from(len).ok()?;
    let mut out = MAGIC.to_vec();
    if len <= SINGLE && (256..65536 + 256).contains(&len) {
        out.push(0x60 | checksum);
        out.extend(((len - 256) as u16).to_le_bytes());
    } else if len <= SINGLE {
        out.push(0xa0 | checksum);
        out.extend(size.to_le_bytes());
    } else {
        out.extend([0x80 | checksum, window]);
        out.extend(size.to_le_bytes());
    }
    out.extend(blocks);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_size_comes_back_and_says_its_length() {
        for len in [0usize, 1, 255, 256, 65791, 65792, 200_000, SINGLE + 5] {
            let data: Vec<u8> = (0..len).map(|i| ((i * i) >> 7) as u8 ^ (i % 13) as u8).collect();
            let z = pack(&data).unwrap();
            assert_eq!(unpack(&z).unwrap(), data, "{len}");
            let said = match z[4] >> 6 {
                1 => u16::from_le_bytes([z[5], z[6]]) as usize + 256,
                2 => {
                    let at = if z[4] & 0x20 != 0 { 5 } else { 6 };
                    u32::from_le_bytes(z[at..at + 4].try_into().unwrap()) as usize
                }
                _ => panic!("no content size"),
            };
            assert_eq!(said, len);
        }
        assert!(unpack(b"not compressed").is_err());
    }
}
