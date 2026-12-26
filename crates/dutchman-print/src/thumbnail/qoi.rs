//! Reads QOI pictures, written from the public format description (qoiformat.org): a 14-byte
//! header, chunks of six kinds, and an 8-byte end mark.

use super::{believable, MAX_RAW};

const MAGIC: &[u8] = b"qoif";
const HEADER: usize = 14;
const END: &[u8] = &[0, 0, 0, 0, 0, 0, 0, 1];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Header {
    pub(super) width: u32,
    pub(super) height: u32,
    /// 3 for RGB, 4 for RGBA.
    pub(super) channels: usize,
}

/// The header, when its picture is within the limits.
fn header(data: &[u8]) -> Option<Header> {
    let rest = data.get(..HEADER)?.strip_prefix(MAGIC)?;
    let (width, height) = (super::number(rest, 0)?, super::number(rest, 4)?);
    let channels = usize::from(*rest.get(8)?);
    // The last byte says how to understand the colors: sRGB or linear.
    if !believable(width, height) || !matches!(channels, 3 | 4) || *rest.get(9)? > 1 {
        return None;
    }
    let row = usize::try_from(width)
        .ok()?
        .checked_mul(channels)?
        .checked_add(1)?;
    let raw = row.checked_mul(usize::try_from(height).ok()?)?;
    (raw <= MAX_RAW).then_some(Header {
        width,
        height,
        channels,
    })
}

/// Reads the whole picture without keeping its pixels. The time it takes follows the bytes that
/// are there, not the size the header names.
pub(super) fn check(data: &[u8]) -> Option<Header> {
    read(data, |_, _| ())
}

fn slot([r, g, b, a]: [u8; 4]) -> usize {
    let sum = usize::from(r) * 3 + usize::from(g) * 5 + usize::from(b) * 7 + usize::from(a) * 11;
    sum % 64
}

/// Gives each pixel, as RGBA, with how many times it comes in a row. `None` unless the chunks make
/// exactly the pixels the header names and the end mark follows them.
pub(super) fn read(data: &[u8], mut give: impl FnMut([u8; 4], usize)) -> Option<Header> {
    let header = header(data)?;
    let mut left = usize::try_from(header.width)
        .ok()?
        .checked_mul(usize::try_from(header.height).ok()?)?;
    let mut bytes = data.get(HEADER..)?.strip_suffix(END)?.iter().copied();
    let mut seen = [[0u8; 4]; 64];
    let mut pixel = [0, 0, 0, 255];
    while left > 0 {
        let first = bytes.next()?;
        let low = first & 0x3f;
        let [r, g, b, a] = pixel;
        let mut run = 1;
        match first {
            0xfe => pixel = [bytes.next()?, bytes.next()?, bytes.next()?, a],
            0xff => {
                pixel = [bytes.next()?, bytes.next()?, bytes.next()?, bytes.next()?];
            }
            0x00..=0x3f => pixel = *seen.get(usize::from(low))?,
            // Small steps from the last pixel, each stored 2 higher than it is.
            0x40..=0x7f => {
                let step =
                    |old: u8, shift: u32| old.wrapping_add((low >> shift) & 3).wrapping_sub(2);
                pixel = [step(r, 4), step(g, 2), step(b, 0), a];
            }
            // A step in green, stored 32 higher, and how red and blue differ from it, 8 higher.
            0x80..=0xbf => {
                let second = bytes.next()?;
                let green = low.wrapping_sub(32);
                let step =
                    |old: u8, more: u8| old.wrapping_add(green).wrapping_add(more).wrapping_sub(8);
                pixel = [
                    step(r, second >> 4),
                    g.wrapping_add(green),
                    step(b, second & 15),
                    a,
                ];
            }
            0xc0..=0xfd => run = usize::from(low).checked_add(1)?,
        }
        *seen.get_mut(slot(pixel))? = pixel;
        left = left.checked_sub(run)?;
        give(pixel, run);
    }
    bytes.next().is_none().then_some(header)
}
