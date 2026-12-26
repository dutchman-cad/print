//! Picks the preview picture of a G-code file from its thumbnails and gives it as PNG, the one
//! kind the preview route serves. PNG is kept as it is and QOI is written again as PNG. JPG is left
//! out: Print would have to serve it under the route's fixed `preview.png` name and PNG type.
//!
//! A picture that cannot be used is passed over. It never fails a preparation.

mod qoi;

use std::io::Write as _;

pub(crate) const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
/// The most bytes a thumbnail may hold, and the most a preview may take.
pub(crate) const MAX_BYTES: usize = 4 << 20;
/// The widest and tallest picture whose size is believed.
const MAX_SIDE: u32 = 4096;
/// The most unpacked bytes of a QOI picture. PNG adds little to pictures that do not compress, so
/// what is written stays within `MAX_BYTES`.
const MAX_RAW: usize = MAX_BYTES - (64 << 10);

/// The largest usable picture so far. Only one is kept, however many a file holds.
#[derive(Default)]
pub(crate) struct Best {
    data: Vec<u8>,
    /// Pixels, then bytes. A PNG whose size cannot be trusted has 0 pixels, so that it is used
    /// only when there is nothing better.
    rank: (u64, usize),
}

impl Best {
    /// Considers a picture. What it is comes from its own bytes, not from its label.
    pub(crate) fn offer(&mut self, data: Vec<u8>) {
        if data.len() > MAX_BYTES {
            return;
        }
        let rank = if data.starts_with(PNG) {
            png_size(&data).map_or((0, data.len()), |size| (area(size), 0))
        } else if let Some(header) = qoi::check(&data) {
            (area((header.width, header.height)), 0)
        } else {
            return;
        };
        if rank > self.rank {
            *self = Self { data, rank };
        }
    }

    /// The picture as PNG.
    pub(crate) fn into_png(self) -> Option<Vec<u8>> {
        if self.data.is_empty() {
            None
        } else if self.data.starts_with(PNG) {
            Some(self.data)
        } else {
            qoi_to_png(&self.data)
        }
    }
}

fn area((width, height): (u32, u32)) -> u64 {
    u64::from(width).saturating_mul(u64::from(height))
}

fn believable(width: u32, height: u32) -> bool {
    (1..=MAX_SIDE).contains(&width) && (1..=MAX_SIDE).contains(&height)
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    let bytes = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

/// The width and height of a PNG that is all there: each chunk's checksum matches, up to the end
/// chunk. Its pixels are not unpacked.
fn png_size(data: &[u8]) -> Option<(u32, u32)> {
    let mut rest = data.strip_prefix(PNG)?;
    let mut size = None;
    let mut pixels = false;
    loop {
        let length = usize::try_from(number(rest, 0)?).ok()?;
        let end = length.checked_add(8)?;
        let covered = rest.get(4..end)?;
        if crc32fast::hash(covered) != number(rest, end)? {
            return None;
        }
        let (kind, body) = covered.split_at_checked(4)?;
        match (kind, size) {
            (b"IHDR", None) if length == 13 => {
                let (width, height) = (number(body, 0)?, number(body, 4)?);
                size = believable(width, height).then_some((width, height));
            }
            (b"IEND", Some(_)) => return size.filter(|_| pixels),
            (b"IHDR", _) | (_, None) => return None,
            _ => pixels |= kind == b"IDAT",
        }
        rest = rest.get(end.checked_add(4)?..)?;
    }
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) -> Option<()> {
    out.extend(u32::try_from(body.len()).ok()?.to_be_bytes());
    let mut sum = crc32fast::Hasher::new();
    for part in [kind.as_slice(), body] {
        sum.update(part);
        out.extend_from_slice(part);
    }
    out.extend(sum.finalize().to_be_bytes());
    Some(())
}

fn qoi_to_png(data: &[u8]) -> Option<Vec<u8>> {
    let header = qoi::check(data)?;
    let width = usize::try_from(header.width).ok()?;
    // PNG rows: a filter byte, 0 for none, then the pixels.
    let mut rows = Vec::new();
    let mut column = 0usize;
    qoi::read(data, |pixel, run| {
        for _ in 0..run {
            if column == 0 {
                rows.push(0);
            }
            rows.extend(pixel.iter().take(header.channels));
            column = column.saturating_add(1);
            if column >= width {
                column = 0;
            }
        }
    })?;
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    packed.write_all(&rows).ok()?;
    let packed = packed.finish().ok()?;

    let mut size = Vec::new();
    size.extend(header.width.to_be_bytes());
    size.extend(header.height.to_be_bytes());
    // 8 bits a channel, RGB or RGBA, then the only compression and filter kind, not interlaced.
    size.extend([8, if header.channels == 4 { 6 } else { 2 }, 0, 0, 0]);
    let mut out = PNG.to_vec();
    chunk(&mut out, b"IHDR", &size)?;
    chunk(&mut out, b"IDAT", &packed)?;
    chunk(&mut out, b"IEND", b"")?;
    (out.len() <= MAX_BYTES).then_some(out)
}

/// Exercise both picture readers and the PNG writer without files.
pub(crate) fn fuzz(data: &[u8]) {
    let mut best = Best::default();
    best.offer(data.to_vec());
    let _ = best.into_png();
}

#[cfg(test)]
mod tests;
