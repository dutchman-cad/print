//! Bounded checks of text G-code that was sliced elsewhere. Files are streamed.

use std::io::BufRead;

use super::comments::{Refusal, Scan};
use super::{storage, CheckError, BINARY_GCODE};

/// Checks that these bytes are text G-code that may be sent, never the binary kind. Freshly sliced
/// files pass the same check as uploads. The error has no message when they are not text at all.
pub(crate) fn text(bytes: &[u8]) -> Result<(), Option<String>> {
    if bytes.starts_with(b"GCDE") {
        return Err(None);
    }
    let mut scan = Scan::new();
    bytes
        .iter()
        .try_for_each(|byte| scan.push(*byte))
        .and_then(|()| scan.finish())
        .map_err(|refusal| match refusal {
            Refusal::Encoding(_) => None,
            refusal => refusal.message(),
        })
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
    let mut scan = Scan::new();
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
                return Err(super::BINARY_NAMED_TEXT.into());
            }
            first = false;
        }
        for byte in bytes {
            scan.push(*byte).map_err(refused_character)?;
        }
        if command != Command::Found {
            command = bytes.iter().fold(command, |state, byte| state.next(*byte));
        }
        let used = bytes.len();
        reader.consume(used);
    }
    scan.finish().map_err(refused_character)?;
    if command == Command::Found {
        Ok(())
    } else {
        Err(
            "The file has no G-code commands. Export G-code from your slicer and choose that file."
                .into(),
        )
    }
}

fn refused_character(refusal: Refusal) -> CheckError {
    refusal.message().map_or_else(binary, CheckError::from)
}

fn binary() -> CheckError {
    BINARY_GCODE.into()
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
            let reader = std::io::BufReader::with_capacity(
                size,
                "G1 X0\nG1 X1\nM117 20 \u{b0}C\n".as_bytes(),
            );
            let error = check(reader).err().map(|e| e.message).unwrap_or_default();
            assert!(error.contains("on line 3,"), "{size}: {error}");
        }
    }

    #[test]
    fn comments_may_hold_utf8_text_in_any_chunks() {
        for text in [
            "; filament = PLA Wei\u{df} \u{1f600} 210 \u{b0}C\nG1 X0\n",
            "G1 X0 ; caf\u{e9}\r\n; \u{202e}\r\nG28\r\n",
            "G1 X0\r; \u{e9}\rG28\r",
            "(part) ; \u{e9}\nM117 \"a;b\" ; \u{e9}\nG1 X0 ; \u{e9}",
        ] {
            for size in [1, 2, 3, 5, 4096] {
                let reader = std::io::BufReader::with_capacity(size, text.as_bytes());
                let error = check(reader).err().map(|e| e.message);
                assert_eq!(error, None, "{text:?} in chunks of {size}");
            }
            assert_eq!(super::text(text.as_bytes()), Ok(()));
        }
    }

    #[test]
    fn other_characters_outside_a_comment_name_their_line() {
        for (bytes, line) in [
            ("M117 Wei\u{df}\n", 1),
            ("G1 X0\n\u{feff}; a\n", 2),
            ("G1 X0\r\n; \u{e9}\r\nM117 \u{e9}\r\n", 3),
            // A lone CR ends a comment.
            ("G1 X0\r; a\rM117 \u{e9}\r", 3),
            ("G1 X0 ; a\rM117 \u{e9}\n", 2),
            // Other line breaks that some software reads end it too.
            ("G1 X0 ; a\u{c}M117 \u{e9}\n", 1),
            // Here a ';' may not start a comment.
            ("M98 P\"a;\u{e9}\"\n", 1),
            ("(a;) M117 \u{e9}\n", 1),
            ("(\u{e9})\n", 1),
            ("M117 a\\;\u{e9}\n", 1),
            ("M98 P\"a\r;\u{e9}\"\n", 2),
        ] {
            let error = message(bytes.as_bytes());
            assert!(
                error.contains(&format!("on line {line}, outside a comment")),
                "{bytes:?}: {error}"
            );
        }
    }

    #[test]
    fn object_names_from_the_slicer_may_hold_utf8_text() {
        for text in [
            "M486 AW\u{fc}rfel (1); neu.stl\nG1 X0\n",
            "M486AW\u{fc}rfel.stl\r\nG1 X0\r\n",
            "M486 S12 A\"W\u{fc}rfel\"\nG1 X0\n",
            "M486 S0 A \"\u{fc}\" M117 ok\nG1 X0\n",
            "M486 A\u{fc}ber \"\u{fc}\".stl\nG1 X0\n",
            "EXCLUDE_OBJECT_DEFINE NAME='W\u{fc}rfel_stl' CENTER=1,2\nG1 X0\n",
            "EXCLUDE_OBJECT_START NAME='\u{84dd}'\nG1 X0\nEXCLUDE_OBJECT_END NAME='\u{84dd}'\n",
        ] {
            for size in [1, 3, 4096] {
                let reader = std::io::BufReader::with_capacity(size, text.as_bytes());
                assert_eq!(check(reader).err().map(|e| e.message), None, "{text:?}");
            }
        }
    }

    #[test]
    fn only_the_object_name_itself_may_hold_other_text() {
        for text in [
            "M486 \u{fc}\n",
            "M486 S A\u{fc}\n",
            "M486 12A\u{fc}\n",
            "M4860 A\u{fc}\n",
            "M117 M486 A\u{fc}\n",
            "M486 Aa\rM117 \u{fc}\n",
            "M486 Aa\u{c}M117 \u{fc}\n",
            "M486 Aa\nM117 \u{fc}\n",
            // A quoted name ends at its quote, and another command can follow on the line.
            "M486 S0 A\"W\" M117 \u{fc}\n",
            "M486 S0 A\t\"W\" M117 \u{fc}\n",
            "M486 S0 A\"\u{fc}\" M117 \u{fc}\n",
            "EXCLUDE_OBJECT NAME='\u{fc}'\n",
            "EXCLUDE_OBJECT_START NAME='a' \u{fc}\n",
            "EXCLUDE_OBJECT_START NAME=\u{fc}\n",
        ] {
            let error = message(text.as_bytes());
            assert!(error.contains(", outside a comment"), "{text:?}: {error}");
        }
        for character in ['\u{85}', '\u{2028}'] {
            let error = message(&format!("G1 X0\nM486 Aa{character}\n").into_bytes());
            assert!(error.contains("line break character on line 2"), "{error}");
        }
    }

    #[test]
    fn comments_still_refuse_what_is_not_text() {
        for character in ['\u{85}', '\u{9b}', '\u{2028}', '\u{2029}'] {
            let bytes = format!("G1 X0\n; a{character}M112\n");
            let error = message(bytes.as_bytes());
            assert!(error.contains("line break character on line 2"), "{error}");
        }
        for bytes in [
            &b"G1 X0\n; \xff\n"[..],
            b"G1 X0\n; \xc3\n",
            b"G1 X0\n; \xc3",
            b"G1 X0\n; \xc0\xaf\n",
            b"G1 X0\n; \xed\xa0\x80\n",
            b"G1 X0\n; \x80\n",
        ] {
            let error = message(bytes);
            assert!(
                error.starts_with("The G-code is not UTF-8 text on line 2,"),
                "{bytes:?}: {error}"
            );
            assert_eq!(text(bytes), Err(None));
        }
        assert!(message(b"G1 X0\n; \xc3\0").starts_with("This is not text G-code."));
    }

    #[test]
    fn fresh_output_and_uploads_share_the_text_rule() {
        assert_eq!(text(b"G1 X0\n"), Ok(()));
        for bytes in [&b"GCDE"[..], b"G1\0", b"G1 ;\xff"] {
            assert_eq!(text(bytes), Err(None));
        }
        let command = "G1 X0\nM117 \u{e9}\n".as_bytes();
        let fresh = text(command).err().flatten().unwrap_or_default();
        assert_eq!(fresh, message(command));
    }
}
