//! Builds invented binary G-code files for tests, from the same description of the format as
//! the decoder.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, dead_code)]
use std::io::Write as _;

pub const NONE: u16 = 0;
pub const DEFLATE: u16 = 1;
pub const HEATSHRINK_11: u16 = 2;
pub const HEATSHRINK_12: u16 = 3;

pub const FILE_METADATA: u16 = 0;
pub const GCODE: u16 = 1;
pub const SLICER_METADATA: u16 = 2;
pub const PRINTER_METADATA: u16 = 3;
pub const PRINT_METADATA: u16 = 4;
pub const THUMBNAIL: u16 = 5;

pub const PRINTER: &str = "printer_model=Example MK9\nnozzle_diameter=0.4\n";
pub const PRINT: &str = "estimated printing time (normal mode)=2m 3s\nfilament used [mm]=450\n";
pub const SLICER: &str = "layer_height=0.2\n";
/// Invented commands: a comment, commands with spaces that stay around two moves, and the heat
/// turned off at the end.
pub const COMMANDS: &str = "; invented part\nM104 S200\nG1 X10 Y2.5 E0.4\nG1 X11\nM104 S0\n";

/// A bit stream, highest bit first.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    used: usize,
}
impl Bits {
    fn push(&mut self, value: usize, count: u32) {
        for bit in (0..count).rev() {
            if self.used & 7 == 0 {
                self.bytes.push(0);
            }
            if (value >> bit) & 1 == 1 {
                *self.bytes.last_mut().unwrap() |= 0x80 >> (self.used % 8);
            }
            self.used += 1;
        }
    }
}

pub fn heatshrink(data: &[u8], window: u32, lookahead: u32) -> Vec<u8> {
    let mut bits = Bits::default();
    let mut at = 0;
    while at < data.len() {
        let (mut best, mut back) = (0, 0);
        for distance in 1..=at.min(1 << window) {
            let length = (0..(1usize << lookahead).min(data.len() - at))
                .take_while(|i| data[at + i] == data[at - distance + i])
                .count();
            if length > best {
                (best, back) = (length, distance);
            }
        }
        if best > 2 {
            bits.push(0, 1);
            bits.push(back - 1, window);
            bits.push(best - 1, lookahead);
            at += best;
        } else {
            bits.push(1, 1);
            bits.push(data[at].into(), 8);
            at += 1;
        }
    }
    bits.bytes
}

pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut out = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    out.write_all(data).unwrap();
    out.finish().unwrap()
}

pub fn compress(data: &[u8], compression: u16) -> Vec<u8> {
    match compression {
        DEFLATE => deflate(data),
        HEATSHRINK_11 => heatshrink(data, 11, 4),
        HEATSHRINK_12 => heatshrink(data, 12, 4),
        _ => data.to_vec(),
    }
}

/// Comments as they are, command lines packed, and spaces left out of `G` lines.
pub fn meatpack(text: &str) -> Vec<u8> {
    let half = |c: u8| match c {
        b'0'..=b'9' => c - b'0',
        b'.' => 10,
        b'E' => 11,
        b'\n' => 12,
        b'G' => 13,
        b'X' => 14,
        _ => 15,
    };
    let mut out = vec![0xff, 0xff, 251, 0xff, 0xff, 247];
    let mut packing = true;
    for line in text.split_inclusive('\n') {
        let comment = line.starts_with(';');
        if comment == packing {
            packing = !comment;
            out.extend([0xff, 0xff, if packing { 251 } else { 250 }]);
        }
        if comment {
            out.extend(line.bytes());
            continue;
        }
        let mut bytes: Vec<u8> = line.bytes().collect();
        if line.starts_with('G') {
            bytes.retain(|c| *c != b' ');
        }
        if bytes.len() % 2 == 1 {
            bytes.push(b'\n');
        }
        for pair in bytes.chunks(2) {
            let (first, second) = (half(pair[0]), half(pair[1]));
            out.push(first | (second << 4));
            out.extend(pair.iter().filter(|c| half(**c) == 15));
        }
    }
    out
}

/// A block whose header may name another size than its data unpacks to.
pub fn block_of(kind: u16, compression: u16, size: u32, params: &[u8], stored: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(kind.to_le_bytes());
    out.extend(compression.to_le_bytes());
    out.extend(size.to_le_bytes());
    if compression != NONE {
        out.extend(u32::try_from(stored.len()).unwrap().to_le_bytes());
    }
    out.extend(params);
    out.extend(stored);
    out.extend(crc32fast::hash(&out).to_le_bytes());
    out
}

pub fn block(kind: u16, compression: u16, params: &[u8], data: &[u8]) -> Vec<u8> {
    let size = u32::try_from(data.len()).unwrap();
    block_of(
        kind,
        compression,
        size,
        params,
        &compress(data, compression),
    )
}

pub fn metadata(kind: u16, text: &str) -> Vec<u8> {
    block(kind, NONE, &[0, 0], text.as_bytes())
}

pub fn thumbnail(format: u16, data: &[u8]) -> Vec<u8> {
    let params: Vec<u8> = [format, 16, 16]
        .iter()
        .flat_map(|n| n.to_le_bytes())
        .collect();
    block(THUMBNAIL, NONE, &params, data)
}

/// A G-code block: encoding 0 is plain, 1 is packed without comments and 2 with them.
pub fn gcode(text: &str, compression: u16, encoding: u16) -> Vec<u8> {
    let data = match encoding {
        0 => text.as_bytes().to_vec(),
        1 => {
            let commands: String = text
                .split_inclusive('\n')
                .filter(|line| !line.starts_with(';'))
                .collect();
            meatpack(&commands)
        }
        _ => meatpack(text),
    };
    block(GCODE, compression, &encoding.to_le_bytes(), &data)
}

pub fn container(blocks: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"GCDE\x01\0\0\0\x01\0".to_vec();
    out.extend(blocks.concat());
    out
}

/// A whole file with these printer settings around one G-code block.
pub fn file_with(printer: &str, gcode: Vec<u8>) -> Vec<u8> {
    container(&[
        metadata(FILE_METADATA, "Producer=Invented\n"),
        metadata(PRINTER_METADATA, printer),
        metadata(PRINT_METADATA, PRINT),
        metadata(SLICER_METADATA, SLICER),
        gcode,
    ])
}

/// A sound file for a 0.4 mm nozzle, packed as a current slicer packs it.
pub fn file(commands: &str) -> Vec<u8> {
    file_with(PRINTER, gcode(commands, HEATSHRINK_12, 2))
}
