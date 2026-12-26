//! Heatshrink: a stream of bits, highest first. A 1 is followed by one byte. A 0 is followed by
//! how far back to copy from, less one, and how many bytes to copy, less one.

use super::Result;

fn damaged() -> &'static str {
    "a compressed block does not unpack to the size it names"
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}
impl Bits<'_> {
    fn left(&self) -> usize {
        self.data.len().saturating_mul(8).saturating_sub(self.at)
    }
    fn read(&mut self, count: u32) -> Result<usize> {
        let mut value = 0usize;
        for _ in 0..count {
            let byte = self.data.get(self.at / 8).ok_or_else(damaged)?;
            let bit = (byte >> (7 - self.at % 8)) & 1;
            value = (value << 1) | usize::from(bit);
            self.at = self.at.saturating_add(1);
        }
        Ok(value)
    }
}

/// Unpacks exactly `size` bytes, which the caller has capped. `window` and `lookahead` are the
/// bits of a distance and of a length.
pub(super) fn decode(data: &[u8], window: u32, lookahead: u32, size: usize) -> Result<Vec<u8>> {
    let mut bits = Bits { data, at: 0 };
    let mut out = Vec::with_capacity(size);
    while out.len() < size {
        if bits.read(1)? == 1 {
            out.push(u8::try_from(bits.read(8)?).map_err(|_| damaged())?);
            continue;
        }
        let back = bits.read(window)?.saturating_add(1);
        let count = bits.read(lookahead)?.saturating_add(1);
        if count > size.saturating_sub(out.len()) {
            return Err(damaged());
        }
        for _ in 0..count {
            // Nothing before the start of the block can be copied.
            let byte = out
                .len()
                .checked_sub(back)
                .and_then(|at| out.get(at))
                .copied()
                .ok_or_else(damaged)?;
            out.push(byte);
        }
    }
    // Only the zero bits that fill the last byte may follow.
    let left = bits.left();
    if left >= 8 || bits.read(u32::try_from(left).map_err(|_| damaged())?)? != 0 {
        return Err(damaged());
    }
    Ok(out)
}
