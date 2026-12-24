//! Which characters text G-code may hold. Commands and their parameters are plain ASCII. A
//! comment, from a ';' to the end of its line, may also hold other UTF-8 text, such as a preset
//! name. So may the object name that a slicer takes from the model's file name (see `Label`).
//! Where a printer might not read a ';' as the start of a comment, Print does not either.

/// Why the bytes cannot be sent to a printer, with the line where that shows.
#[derive(Debug, PartialEq)]
pub(super) enum Refusal {
    /// A NUL byte: this is binary.
    Binary,
    Encoding(u64),
    Command(u64),
    Control(u64),
}

impl Refusal {
    /// What to tell the sender, unless the file is not text at all.
    pub(super) fn message(&self) -> Option<String> {
        match self {
            Self::Binary => None,
            Self::Encoding(line) => Some(format!(
                "The G-code is not UTF-8 text on line {line}, which is not supported yet. Save it as UTF-8, or remove the special characters from the slicer's notes and preset names, then export the file again."
            )),
            Self::Command(line) => Some(format!(
                "The G-code has a character that is not plain ASCII text on line {line}, outside a comment, which is not supported yet. Only comments after a ';' and the object names that slicers write can have such characters, not other commands or printer messages such as M117. Remove it from the slicer's custom G-code or preset names, then slice or export the file again."
            )),
            Self::Control(line) => Some(format!(
                "The G-code has a control or line break character on line {line} that is not supported yet. Remove it from the slicer's custom G-code, notes, or preset names, then slice or export the file again."
            )),
        }
    }
}

/// The object name in a command that only labels what is printed. PrusaSlicer 2.9.8 writes the
/// model's file name there, accents included:
///
/// - `M486 AWürfel.stl` for Prusa printers, without the space in binary G-code;
/// - `M486 S0 A"Würfel.stl"` for RepRapFirmware;
/// - `EXCLUDE_OBJECT_START NAME='Würfel_stl'` for Klipper.
enum Label {
    /// The start of the line so far, without spaces, and its length.
    Head([u8; 28], usize),
    /// The name comes next, in quotes or not.
    Before,
    /// Inside the name, up to the end of the line or to this quote.
    Name(Option<u8>),
    /// This line has no name, or it is over.
    Over,
}

impl Label {
    const START: Self = Self::Head([0; 28], 0);

    /// Takes the next ASCII byte that is not in a comment.
    fn push(&mut self, byte: u8) {
        match self {
            Self::Head(..) if byte == b' ' => {}
            Self::Head(head, length) => {
                let Some(slot) = head.get_mut(*length) else {
                    *self = Self::Over;
                    return;
                };
                *slot = byte;
                *length = length.saturating_add(1);
                if let Some(end) = Self::name(head.get(..*length).unwrap_or_default()) {
                    *self = end.map_or(Self::Before, |end| Self::Name(Some(end)));
                }
            }
            Self::Before if matches!(byte, b' ' | b'\t') => {}
            Self::Before => *self = Self::Name((byte == b'"').then_some(byte)),
            Self::Name(Some(end)) if *end == byte => *self = Self::Over,
            Self::Name(_) | Self::Over => {}
        }
    }

    /// Whether the name starts after this, and the quote that ends it if one has begun.
    fn name(head: &[u8]) -> Option<Option<u8>> {
        if let Some(rest) = head.strip_prefix(b"M486") {
            let after = match rest.strip_prefix(b"S") {
                Some(number) => {
                    let digits = number.iter().take_while(|b| b.is_ascii_digit()).count();
                    number.get(digits..).filter(|_| digits > 0)?
                }
                None => rest,
            };
            return (after == b"A").then_some(None);
        }
        let quoted = matches!(
            head,
            b"EXCLUDE_OBJECT_DEFINENAME='"
                | b"EXCLUDE_OBJECT_STARTNAME='"
                | b"EXCLUDE_OBJECT_ENDNAME='"
        );
        quoted.then_some(Some(b'\''))
    }
}

/// Reads a file one byte at a time, so that it can be streamed.
pub(super) struct Scan {
    line: u64,
    comment: bool,
    quoted: bool,
    parentheses: u64,
    escaped: bool,
    after_cr: bool,
    label: Label,
    /// The bytes of a character that is not ASCII, until it is whole.
    pending: [u8; 4],
    have: usize,
    need: usize,
}

impl Scan {
    pub(super) fn new() -> Self {
        Self {
            line: 1,
            comment: false,
            quoted: false,
            parentheses: 0,
            escaped: false,
            after_cr: false,
            label: Label::START,
            pending: [0; 4],
            have: 0,
            need: 0,
        }
    }

    pub(super) fn push(&mut self, byte: u8) -> Result<(), Refusal> {
        if byte == 0 {
            return Err(Refusal::Binary);
        }
        let after_cr = std::mem::replace(&mut self.after_cr, byte == b'\r');
        if self.need != 0 || !byte.is_ascii() {
            return self.other(byte);
        }
        if !self.comment {
            self.label.push(byte);
        }
        match byte {
            b'\n' => {
                self.label = Label::START;
                if !after_cr {
                    self.line = self.line.saturating_add(1);
                }
                self.comment = false;
                self.quoted = false;
                self.parentheses = 0;
                self.escaped = false;
            }
            // Not every printer ends a line at a lone CR. So it ends a comment, but it does not
            // close an open quote or parenthesis.
            b'\r' => {
                self.line = self.line.saturating_add(1);
                self.comment = false;
                self.escaped = false;
                self.label = Label::Over;
            }
            // Some software also breaks lines at these.
            0x0b | 0x0c | 0x1c..=0x1e => {
                self.comment = false;
                self.label = Label::Over;
            }
            _ if self.comment => {}
            _ if self.escaped => self.escaped = false,
            b'\\' => self.escaped = true,
            b'"' => self.quoted = !self.quoted,
            b'(' if !self.quoted => self.parentheses = self.parentheses.saturating_add(1),
            b')' if !self.quoted => self.parentheses = self.parentheses.saturating_sub(1),
            b';' if !self.quoted && self.parentheses == 0 => self.comment = true,
            _ => {}
        }
        Ok(())
    }

    fn other(&mut self, byte: u8) -> Result<(), Refusal> {
        let encoding = Refusal::Encoding(self.line);
        if self.need == 0 {
            self.need = match byte {
                0xc2..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf4 => 4,
                _ => return Err(encoding),
            };
        } else if !(0x80..=0xbf).contains(&byte) {
            return Err(encoding);
        }
        let Some(slot) = self.pending.get_mut(self.have) else {
            return Err(encoding);
        };
        *slot = byte;
        self.have = self.have.saturating_add(1);
        if self.have < self.need {
            return Ok(());
        }
        let found = self
            .pending
            .get(..self.have)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .and_then(|text| text.chars().next());
        self.have = 0;
        self.need = 0;
        match found {
            None => Err(encoding),
            Some(_) if !self.comment && !matches!(self.label, Label::Before | Label::Name(_)) => {
                Err(Refusal::Command(self.line))
            }
            // NEL and the Unicode separators break lines for some software.
            Some(c) if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => {
                Err(Refusal::Control(self.line))
            }
            Some(_) => {
                if !self.comment && matches!(self.label, Label::Before) {
                    self.label = Label::Name(None);
                }
                Ok(())
            }
        }
    }

    /// The end of the file, which must not cut a character in two.
    pub(super) fn finish(&self) -> Result<(), Refusal> {
        if self.need == 0 {
            Ok(())
        } else {
            Err(Refusal::Encoding(self.line))
        }
    }
}
