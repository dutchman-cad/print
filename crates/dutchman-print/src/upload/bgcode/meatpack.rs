//! MeatPack: two common characters in one byte, the first in the low half. A half of 15 means the
//! character follows as a whole byte. Two bytes of 255 and a command byte turn packing on or off,
//! and turn on a variant that leaves out spaces and packs `E` in their place.

use super::{Result, MAX_TEXT};

const ENABLE: u8 = 251;
const DISABLE: u8 = 250;
const NO_SPACES: u8 = 247;
const SPACES: u8 = 246;
const SIGNAL: u8 = 0xff;
const WHOLE: u8 = 15;

fn unclear() -> &'static str {
    "its packed G-code does not say clearly how to unpack it"
}

/// What the blocks before this one left on. A slicer sets both again in every block. A block that
/// does not is read only if it makes no difference whether a printer carries them over.
#[derive(Default)]
pub(super) struct Carried {
    packing: bool,
    no_spaces: bool,
}

/// The setting of this block, or off when neither it nor an earlier block says otherwise.
fn setting(here: Option<bool>, carried: bool) -> Result<bool> {
    match here {
        Some(on) => Ok(on),
        None if !carried => Ok(false),
        None => Err(unclear()),
    }
}

fn packed(half: u8, no_spaces: Option<bool>, carried: bool) -> Result<u8> {
    Ok(match half {
        0..=9 => b'0'.saturating_add(half),
        10 => b'.',
        11 => {
            if setting(no_spaces, carried)? {
                b'E'
            } else {
                b' '
            }
        }
        12 => b'\n',
        13 => b'G',
        _ => b'X',
    })
}

impl Carried {
    /// Appends what one block holds to `out`.
    pub(super) fn decode(&mut self, data: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let mut packing = None;
        let mut no_spaces = None;
        let mut bytes = data.iter().copied().peekable();
        while let Some(byte) = bytes.next() {
            if out.len() > MAX_TEXT {
                return Err("it unpacks to more than 200 MiB");
            }
            if byte == SIGNAL && bytes.next_if_eq(&SIGNAL).is_some() {
                match bytes.next() {
                    Some(ENABLE) => packing = Some(true),
                    Some(DISABLE) => packing = Some(false),
                    Some(NO_SPACES) => no_spaces = Some(true),
                    Some(SPACES) => no_spaces = Some(false),
                    _ => return Err(unclear()),
                }
                continue;
            }
            if !setting(packing, self.packing)? {
                out.push(byte);
                continue;
            }
            let (low, high) = (byte & 0x0f, byte >> 4);
            let mut whole = || bytes.next().filter(|b| *b != SIGNAL).ok_or_else(unclear);
            let first = if low == WHOLE {
                whole()?
            } else {
                packed(low, no_spaces, self.no_spaces)?
            };
            // A line of odd length is padded with a second newline, which is not part of it.
            // Anything else there might be dropped by a printer, so it is not read.
            if first == b'\n' {
                if packed(high, no_spaces, self.no_spaces).ok() != Some(b'\n') {
                    return Err(unclear());
                }
                out.push(first);
                continue;
            }
            let second = if high == WHOLE {
                whole()?
            } else {
                packed(high, no_spaces, self.no_spaces)?
            };
            out.push(first);
            out.push(second);
        }
        self.packing = packing.unwrap_or(self.packing);
        self.no_spaces = no_spaces.unwrap_or(self.no_spaces);
        Ok(())
    }
}
