//! Binary G-code (`.bgcode`): the container that holds the text that is checked before the file is
//! sent. The printer gets the original bytes; what is decoded here is only read.
//!
//! Where the knowledge came from: all three parts started from general knowledge of the published
//! formats and were checked against files we made ourselves (an invented slab sliced twice, as
//! text and as binary G-code, then three more invented shapes with up to 35 G-code blocks, arcs
//! and comments). Container: the header, block layout, CRC32 coverage, zlib wrapping and several
//! G-code blocks were confirmed on those files; thumbnail blocks and their place are general
//! knowledge. Heatshrink: 12/4 was confirmed; 11/4 is general knowledge. MeatPack: the table,
//! signal bytes 247, 250 and 251 and the newline padding were confirmed or worked out on those
//! files; signal byte 246 and packing without comments are general knowledge. No source of
//! libbgcode, of a slicer, or of printer firmware was opened.
//!
//! Anything that is not understood makes the whole file unusable: a printer must not run commands
//! that were not checked.

mod heatshrink;
mod meatpack;

use flate2::{Decompress, FlushDecompress, Status};

/// How every binary G-code file starts.
const MAGIC: &[u8] = b"GCDE";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
/// The most one block may unpack to. Slicers write G-code in blocks of 64 KiB.
const MAX_BLOCK: usize = 16 << 20;
/// The most a whole file may unpack to, the same as the most text G-code that is sent.
const MAX_TEXT: usize = 200 << 20;
const MAX_BLOCKS: usize = 20_000;
const MAX_PNG: usize = 4 << 20;
/// The most printer settings. They are put last in the text, and written out as comments they
/// stay within the end of a file that the nozzle check reads.
const MAX_PRINTER: usize = 64 << 10;

const FILE_METADATA: u16 = 0;
const GCODE: u16 = 1;
const SLICER_METADATA: u16 = 2;
const PRINTER_METADATA: u16 = 3;
const PRINT_METADATA: u16 = 4;
const THUMBNAIL: u16 = 5;

type Result<T> = std::result::Result<T, &'static str>;

/// What a binary G-code file holds.
#[derive(Debug)]
pub(crate) struct Decoded {
    /// The commands and comments, then the metadata as `; name = value` comments, as a text
    /// G-code file carries its settings.
    pub(crate) text: Vec<u8>,
    /// The largest PNG thumbnail.
    pub(crate) preview: Option<Vec<u8>>,
}

fn cut_short() -> &'static str {
    "it ends in the middle of a block"
}

/// Reads a little-endian number and moves past it.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(count).ok_or_else(cut_short)?;
        let found = self.bytes.get(self.at..end).ok_or_else(cut_short)?;
        self.at = end;
        Ok(found)
    }
    fn u16(&mut self) -> Result<u16> {
        let bytes = self.take(2)?.try_into().map_err(|_| cut_short())?;
        Ok(u16::from_le_bytes(bytes))
    }
    fn u32(&mut self) -> Result<u32> {
        let bytes = self.take(4)?.try_into().map_err(|_| cut_short())?;
        Ok(u32::from_le_bytes(bytes))
    }
    fn size(&mut self) -> Result<usize> {
        usize::try_from(self.u32()?)
            .ok()
            .filter(|size| *size <= MAX_BLOCK)
            .ok_or("a block is larger than Print reads")
    }
}

/// Unzips a zlib stream that must give exactly `size` bytes and use all of `data`.
fn inflate(data: &[u8], size: usize) -> Result<Vec<u8>> {
    let failed = "a compressed block does not unpack to the size it names";
    // One spare byte shows a stream that holds more than it says.
    let mut out = Vec::with_capacity(size.saturating_add(1));
    let mut stream = Decompress::new(true);
    let status = stream
        .decompress_vec(data, &mut out, FlushDecompress::Finish)
        .map_err(|_| failed)?;
    let used = usize::try_from(stream.total_in()).map_err(|_| failed)?;
    if status != Status::StreamEnd || used != data.len() || out.len() != size {
        return Err(failed);
    }
    Ok(out)
}

struct Block<'a> {
    kind: u16,
    params: &'a [u8],
    data: Vec<u8>,
}

/// Reads one block and checks its checksum, which covers its header, parameters and data.
fn block<'a>(reader: &mut Reader<'a>) -> Result<Block<'a>> {
    let start = reader.at;
    let kind = reader.u16()?;
    let compression = reader.u16()?;
    let size = reader.size()?;
    let stored = if compression == 0 {
        size
    } else {
        reader.size()?
    };
    let params = reader.take(match kind {
        THUMBNAIL => 6,
        FILE_METADATA | GCODE | SLICER_METADATA | PRINTER_METADATA | PRINT_METADATA => 2,
        _ => return Err("it has a kind of block that is not supported yet"),
    })?;
    let data = reader.take(stored)?;
    let covered = reader.bytes.get(start..reader.at).ok_or_else(cut_short)?;
    if crc32fast::hash(covered) != reader.u32()? {
        return Err("a checksum does not match; export or copy the file again");
    }
    let data = match compression {
        0 => data.to_vec(),
        1 => inflate(data, size)?,
        2 => heatshrink::decode(data, 11, 4, size)?,
        3 => heatshrink::decode(data, 12, 4, size)?,
        _ => return Err("it uses a compression that is not supported yet"),
    };
    Ok(Block { kind, params, data })
}

fn parameter(params: &[u8], index: usize) -> Result<u16> {
    let mut reader = Reader {
        bytes: params,
        at: index.saturating_mul(2),
    };
    reader.u16()
}

/// Writes a metadata block as comments, one line for each name.
fn settings(block: &Block) -> Result<Vec<u8>> {
    if parameter(block.params, 0)? != 0 {
        return Err("it stores its settings in a way that is not supported yet");
    }
    let text = std::str::from_utf8(&block.data).map_err(|_| "its settings are not UTF-8 text")?;
    let mut out = Vec::new();
    for line in text.split('\n').filter(|line| !line.is_empty()) {
        // These would end the comment, or look like the end of a line to some software.
        if line
            .chars()
            .any(|c| (c.is_control() && c != '\t') || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            return Err("its settings hold a control or line break character");
        }
        let (name, value) = line
            .split_once('=')
            .ok_or("its settings have a line without a value")?;
        for part in ["; ", name, " = ", value, "\n"] {
            out.extend_from_slice(part.as_bytes());
        }
    }
    Ok(out)
}

fn thumbnail(block: Block, preview: &mut Option<Vec<u8>>) -> Result<()> {
    let format = parameter(block.params, 0)?;
    // PNG, JPEG or QOI, then a width and a height.
    if format > 2 || parameter(block.params, 1)? == 0 || parameter(block.params, 2)? == 0 {
        return Err("it has a thumbnail of a kind that is not supported yet");
    }
    if format == 0
        && block.data.len() <= MAX_PNG
        && block.data.starts_with(PNG)
        && preview
            .as_ref()
            .is_none_or(|old| old.len() < block.data.len())
    {
        *preview = Some(block.data);
    }
    Ok(())
}

/// The order of the blocks in a file.
fn place(kind: u16) -> u8 {
    match kind {
        FILE_METADATA => 1,
        PRINTER_METADATA => 2,
        THUMBNAIL => 3,
        PRINT_METADATA => 4,
        SLICER_METADATA => 5,
        _ => 6,
    }
}

/// Unpacks a whole file. The error is why it cannot be read.
pub(crate) fn decode(bytes: &[u8]) -> Result<Decoded> {
    let mut reader = Reader { bytes, at: 0 };
    if reader.take(4).ok() != Some(MAGIC) {
        return Err("it does not start as binary G-code does; if it is text, name it .gcode");
    }
    if reader.u32()? != 1 {
        return Err("it is a version of the format that is not supported yet");
    }
    if reader.u16()? != 1 {
        return Err("it has no CRC32 checksums, which is not supported yet");
    }
    let mut text = Vec::new();
    let mut preview = None;
    let [mut printer, mut print, mut slicer] = [None, None, None];
    let mut packing = meatpack::Carried::default();
    let mut commands = false;
    let mut last = 0;
    let mut count = 0usize;
    let mut unpacked = 0usize;
    while reader.at < bytes.len() {
        count = count.saturating_add(1);
        if count > MAX_BLOCKS {
            return Err("it has more blocks than Print reads");
        }
        let block = block(&mut reader)?;
        // A small file must not keep Print unpacking, block after block.
        unpacked = unpacked.saturating_add(block.data.len());
        if unpacked > MAX_TEXT {
            return Err("it unpacks to more than 200 MiB");
        }
        let order = place(block.kind);
        // Only thumbnails and G-code come more than once.
        if order < last || (order == last && !matches!(block.kind, THUMBNAIL | GCODE)) {
            return Err("its blocks are not in the expected order");
        }
        last = order;
        match block.kind {
            FILE_METADATA => {
                settings(&block)?;
            }
            PRINTER_METADATA => {
                if block.data.len() > MAX_PRINTER {
                    return Err("its printer settings are larger than 64 KiB");
                }
                printer = Some(settings(&block)?);
            }
            PRINT_METADATA => print = Some(settings(&block)?),
            SLICER_METADATA => slicer = Some(settings(&block)?),
            THUMBNAIL => thumbnail(block, &mut preview)?,
            _ => {
                let start = text.len();
                match parameter(block.params, 0)? {
                    0 => text.extend_from_slice(&block.data),
                    // With and without comments, the packing is the same.
                    1 | 2 => packing.decode(&block.data, &mut text)?,
                    _ => return Err("it packs its G-code in a way that is not supported yet"),
                }
                // A command cut between two blocks might not be read as one by a printer.
                if text.len() > start && !text.ends_with(b"\n") {
                    return Err("a G-code block ends in the middle of a line");
                }
                if text.len() > MAX_TEXT {
                    return Err("it unpacks to more than 200 MiB");
                }
                commands = true;
            }
        }
    }
    let (Some(printer), Some(print), Some(slicer), true) = (printer, print, slicer, commands)
    else {
        return Err("a block it must have is missing; it may be cut short");
    };
    // The printer's own settings last, so that they are within the end of the file that is read.
    for part in [slicer, print, printer] {
        if text.len().saturating_add(part.len()) > MAX_TEXT {
            return Err("it unpacks to more than 200 MiB");
        }
        text.extend_from_slice(&part);
    }
    Ok(Decoded { text, preview })
}

/// Exercise the whole decoder without files.
#[doc(hidden)]
pub fn fuzz_bgcode(data: &[u8]) {
    if data.len() > 65_536 {
        return;
    }
    let _ = decode(data);
    // Changed bytes fail a block's checksum, so the unpackers are also fed the input itself.
    let size = data
        .first_chunk::<2>()
        .map_or(0, |bytes| usize::from(u16::from_le_bytes(*bytes)));
    let packed = data.get(2..).unwrap_or_default();
    for window in [11, 12] {
        let _ = heatshrink::decode(packed, window, 4, size);
    }
    let mut carried = meatpack::Carried::default();
    let mut out = Vec::new();
    // Twice, for what one block leaves on for the next.
    for block in [packed, data] {
        let _ = carried.decode(block, &mut out);
    }
}

#[cfg(test)]
#[path = "bgcode_tests.rs"]
mod tests;
