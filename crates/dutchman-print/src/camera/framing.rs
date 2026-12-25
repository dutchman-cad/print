//! Incremental framing, not image decoding. Each byte/chunk is examined a bounded number of times.
use std::ops::Range;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
pub(super) struct Parser {
    start: Option<usize>,
    cursor: usize,
    kind: Option<&'static str>,
    scan: bool,
    header_cursor: usize,
    chunks: usize,
    pixels: bool,
    frame: bool,
    scanned: bool,
}
impl Parser {
    pub(super) fn new() -> Self {
        Self {
            start: None,
            cursor: 0,
            kind: None,
            scan: false,
            header_cursor: 0,
            chunks: 0,
            pixels: false,
            frame: false,
            scanned: false,
        }
    }
    pub(super) fn picture(
        &mut self,
        data: &[u8],
    ) -> Result<Option<(Range<usize>, &'static str)>, ()> {
        if self.start.is_none() {
            if data.len() < 2 {
                return Ok(None);
            }
            let start = if data.starts_with(b"--") {
                let headers = data.get(self.header_cursor..).ok_or(())?;
                let Some(end) = headers.windows(4).position(|p| p == b"\r\n\r\n") else {
                    if data.len() > 16384 {
                        return Err(());
                    }
                    self.header_cursor = data.len().saturating_sub(3);
                    return Ok(None);
                };
                let start = self.header_cursor + end + 4;
                if start > 16384 {
                    return Err(());
                }
                start
            } else {
                0
            };
            self.start = Some(start);
            self.cursor = start;
        }
        let start = self.start.ok_or(())?;
        let bytes = data.get(start..).ok_or(())?;
        if self.kind.is_none() {
            if bytes.len() < 8 {
                return Ok(None);
            }
            if bytes.starts_with(PNG) {
                self.kind = Some("image/png");
                self.cursor += 8;
            } else if bytes.starts_with(b"\xff\xd8\xff") {
                self.kind = Some("image/jpeg");
                self.cursor += 2;
            } else {
                return Err(());
            }
        }
        if self.kind == Some("image/png") {
            loop {
                let Some(header) = data.get(self.cursor..self.cursor + 8) else {
                    return Ok(None);
                };
                let length =
                    u32::from_be_bytes(header.get(..4).ok_or(())?.try_into().map_err(|_| ())?)
                        as usize;
                if length > super::LIMIT {
                    return Err(());
                }
                let end = self
                    .cursor
                    .checked_add(length)
                    .and_then(|p| p.checked_add(12))
                    .ok_or(())?;
                if end.saturating_sub(start) > super::LIMIT {
                    return Err(());
                }
                if data.len() < end {
                    return Ok(None);
                }
                let kind = header.get(4..8).ok_or(())?;
                if self.cursor == start + 8 && (kind != b"IHDR" || length != 13) {
                    return Err(());
                }
                if kind == b"IHDR" && self.chunks != 0 {
                    return Err(());
                }
                self.chunks += 1;
                if self.chunks > 4096 {
                    return Err(());
                }
                self.pixels |= kind == b"IDAT" && length != 0;
                let expected = u32::from_be_bytes(
                    data.get(end - 4..end)
                        .ok_or(())?
                        .try_into()
                        .map_err(|_| ())?,
                );
                if crc32fast::hash(data.get(self.cursor + 4..end - 4).ok_or(())?) != expected {
                    return Err(());
                }
                self.cursor = end;
                if kind == b"IEND" {
                    if length != 0 || !self.pixels {
                        return Err(());
                    }
                    return Ok(Some((start..end, "image/png")));
                }
            }
        }
        loop {
            let Some(&byte) = data.get(self.cursor) else {
                return Ok(None);
            };
            if self.scan && byte != 0xff {
                self.cursor += 1;
                continue;
            }
            if byte != 0xff {
                return Err(());
            }
            let Some(&marker) = data.get(self.cursor + 1) else {
                return Ok(None);
            };
            match marker {
                0xff => {
                    self.cursor += 1;
                }
                0x00 | 0xd0..=0xd7 if self.scan => {
                    self.cursor += 2;
                }
                0xd9 => {
                    if !self.frame || !self.scanned {
                        return Err(());
                    }
                    return Ok(Some((start..self.cursor + 2, "image/jpeg")));
                }
                0x00 | 0xd8 => return Err(()),
                0x01 => {
                    self.cursor += 2;
                }
                _ => {
                    let Some(length) = data.get(self.cursor + 2..self.cursor + 4) else {
                        return Ok(None);
                    };
                    let length = u16::from_be_bytes(length.try_into().map_err(|_| ())?) as usize;
                    if length < 2 {
                        return Err(());
                    }
                    let end = self.cursor.checked_add(2 + length).ok_or(())?;
                    if end > data.len() {
                        return Ok(None);
                    }
                    self.cursor = end;
                    self.scan = marker == 0xda;
                    self.scanned |= self.scan;
                    self.frame |=
                        matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf);
                }
            }
        }
    }
}
