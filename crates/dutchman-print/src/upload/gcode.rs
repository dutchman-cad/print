//! Bounded checks of text G-code that was sliced elsewhere. Files are streamed.

use std::io::BufRead;

use super::{storage, CheckError};

/// Whether these bytes hold only the plain text that printers are sent.
fn plain(bytes: &[u8]) -> bool {
    bytes.is_ascii() && !bytes.contains(&0)
}

/// Whether this is text G-code, never the binary kind. Freshly sliced files pass the same check.
pub(crate) fn text(bytes: &[u8]) -> bool {
    !bytes.starts_with(b"GCDE") && plain(bytes)
}

/// Finds the first line that starts with a G-code command, such as `G1` or `M104`.
#[derive(Clone, Copy, PartialEq)]
enum Command {
    LineStart,
    Letter,
    Found,
    Rest,
}
impl Command {
    fn next(self, byte: u8) -> Self {
        match (self, byte) {
            (Self::Found, _) => Self::Found,
            (_, b'\n') => Self::LineStart,
            (Self::LineStart, b' ' | b'\t' | b'\r') => Self::LineStart,
            (Self::LineStart, b'G' | b'g' | b'M' | b'm') => Self::Letter,
            (Self::Letter, b'0'..=b'9') => Self::Found,
            _ => Self::Rest,
        }
    }
}

/// Checks a whole file. Its settings are checked when the job is prepared.
pub(super) fn check(mut reader: impl BufRead) -> Result<(), CheckError> {
    let mut command = Command::LineStart;
    let mut line = 1u64;
    let mut first = true;
    loop {
        let bytes = reader
            .fill_buf()
            .map_err(|_| storage("Cannot read the G-code file."))?;
        if bytes.is_empty() {
            break;
        }
        if first {
            if bytes.starts_with(b"PK\x03\x04") {
                return Err("This is a zip file, not text G-code. If it is a 3MF, name it .3mf, or send it as model/3mf.".into());
            }
            if bytes.starts_with(b"GCDE") {
                return Err(binary());
            }
            first = false;
        }
        if !plain(bytes) {
            if bytes.contains(&0) {
                return Err(binary());
            }
            let before = bytes
                .iter()
                .take_while(|byte| byte.is_ascii())
                .filter(|byte| **byte == b'\n')
                .count();
            return Err(format!(
                "The G-code has a character that is not plain ASCII text on line {}, which is not supported yet. Remove it from the slicer's custom G-code, notes, or preset names, then export the file again.",
                line.saturating_add(before as u64)
            )
            .into());
        }
        if command != Command::Found {
            command = bytes.iter().fold(command, |state, byte| state.next(*byte));
        }
        line = line.saturating_add(bytes.iter().filter(|byte| **byte == b'\n').count() as u64);
        let used = bytes.len();
        reader.consume(used);
    }
    if command == Command::Found {
        Ok(())
    } else {
        Err(
            "The file has no G-code commands. Export G-code from your slicer and choose that file."
                .into(),
        )
    }
}

fn binary() -> CheckError {
    "This is not text G-code. Binary G-code is not supported yet: turn it off in the slicer's printer settings and export the file again.".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(bytes: &[u8]) -> String {
        check(bytes).err().map_or(String::new(), |e| e.message)
    }

    #[test]
    fn commands_are_needed_and_found_across_chunks() {
        for text in ["G1 X0", "; note\r\n  m104 S200\n", "\nG28\n"] {
            assert_eq!(message(text.as_bytes()), "");
            for size in 1..4 {
                let reader = std::io::BufReader::with_capacity(size, text.as_bytes());
                assert!(check(reader).is_ok(), "{text:?} in chunks of {size}");
            }
        }
        for text in ["", "; G1 X0\n", "Go home\n", "solid part\n", "G\n1\n"] {
            assert!(message(text.as_bytes()).starts_with("The file has no G-code commands."));
        }
    }

    #[test]
    fn other_contents_are_named() {
        assert!(message(b"GCDE\x01").starts_with("This is not text G-code."));
        assert!(message(b"G1 X0\n\0").starts_with("This is not text G-code."));
        assert!(message(b"PK\x03\x04rest").starts_with("This is a zip file"));
        for size in [1, 3, 64] {
            let reader =
                std::io::BufReader::with_capacity(size, "G1 X0\nG1 X1\n; 20 \u{b0}C\n".as_bytes());
            let error = check(reader).err().map(|e| e.message).unwrap_or_default();
            assert!(error.contains("on line 3,"), "{size}: {error}");
        }
    }

    #[test]
    fn fresh_output_and_uploads_share_the_text_rule() {
        assert!(text(b"G1 X0\n"));
        for bytes in [&b"GCDE"[..], b"G1\0", b"G1 ;\xff"] {
            assert!(!text(bytes));
        }
    }
}
