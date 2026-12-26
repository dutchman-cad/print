//! One way to read the lines and tool commands of G-code, for every check that is made before a
//! file is sent. A check that reads a line differently from the printer could miss a command.

use crate::backend::Error;

/// Bytes that some software takes for the end of a line, besides the newline.
const BREAKS: [u8; 6] = [b'\r', 0x0b, 0x0c, 0x1c, 0x1d, 0x1e];
const LINE_BREAK: &str = "The G-code has a lone carriage return or another unusual line break inside a line, so its tool and nozzle settings cannot be checked for certain. Slice or export the file again with normal line endings.";
pub(crate) const TOOL: &str = "The G-code has a tool command that cannot be read, such as a T with no number or with extra characters. Slice the file again with plain T tool commands.";

/// Whether something follows a line break inside this line.
fn split_inside(line: &[u8]) -> bool {
    line.iter()
        .skip_while(|byte| !BREAKS.contains(byte))
        .any(|byte| !BREAKS.contains(byte) && !matches!(byte, b' ' | b'\t'))
}

/// The lines of a file, each ending at a newline. A file that could be split into other lines is
/// refused, so that every check sees what the printer may see.
pub(crate) fn lines(bytes: &[u8]) -> Result<impl Iterator<Item = &[u8]>, Error> {
    if bytes.split(|byte| *byte == b'\n').any(split_inside) {
        return Err(Error::Refused(LINE_BREAK.into()));
    }
    Ok(bytes.split(|byte| *byte == b'\n'))
}

/// A line without what may stand before its command: a comment in parentheses or a line number
/// such as `N12`.
pub(crate) fn content(line: &[u8]) -> &[u8] {
    let mut rest = line.trim_ascii_start();
    loop {
        if let Some(inside) = rest.strip_prefix(b"(") {
            let mut parts = inside.splitn(2, |byte| *byte == b')');
            if let (Some(_), Some(after)) = (parts.next(), parts.next()) {
                rest = after.trim_ascii_start();
                continue;
            }
        }
        if let Some(number) = rest.strip_prefix(b"N").or_else(|| rest.strip_prefix(b"n")) {
            let number = number.trim_ascii_start();
            let digits = number.iter().take_while(|b| b.is_ascii_digit()).count();
            if let Some(after) = number.get(digits..).filter(|_| digits > 0) {
                rest = after.trim_ascii_start();
                continue;
            }
        }
        break;
    }
    rest
}

/// The first command word of a line.
pub(crate) fn command(line: &[u8]) -> &[u8] {
    content(line)
        .split(|byte| *byte == b';' || byte.is_ascii_whitespace())
        .next()
        .unwrap_or_default()
}

/// What a command word does to the tool.
#[derive(Debug, PartialEq)]
pub(crate) enum Tool<'a> {
    /// Another command, or a macro whose name starts with T.
    Other,
    /// `T` with this number.
    Select(&'a [u8]),
    /// It could change the tool, and which one cannot be told.
    Unreadable,
}

pub(crate) fn tool(word: &[u8]) -> Tool<'_> {
    // A line number that was not followed by a number hides what follows it.
    if word.eq_ignore_ascii_case(b"N") {
        return Tool::Unreadable;
    }
    let Some(rest) = word.strip_prefix(b"T").or_else(|| word.strip_prefix(b"t")) else {
        return Tool::Other;
    };
    if rest.len() > 1
        && rest
            .first()
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
    {
        return Tool::Other;
    }
    // A checksum may follow the number.
    let mut parts = rest.splitn(2, |byte| *byte == b'*');
    let number = parts.next().unwrap_or_default();
    let checksum = parts.next();
    let digits = |text: &[u8]| !text.is_empty() && text.iter().all(u8::is_ascii_digit);
    if digits(number) && checksum.is_none_or(digits) {
        Tool::Select(number)
    } else {
        Tool::Unreadable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_commands_are_found_behind_line_numbers_and_comments() {
        for line in [
            "T1",
            "  t1 ; change",
            "N1 T1",
            "n12T1",
            "N 1 T1",
            "N1 N2 T1",
            "(a;b) T1",
            "T1*45",
            "T1;x",
            "T1 X0\r",
        ] {
            assert_eq!(tool(command(line.as_bytes())), Tool::Select(b"1"), "{line}");
        }
        for line in [
            "T", "T 1", "N1 T", "Tx", "Tc", "T?", "T-1", "T1X0", "T1.5", "T1*", "T=1", "N T1",
        ] {
            assert_eq!(tool(command(line.as_bytes())), Tool::Unreadable, "{line}");
        }
        for line in [
            "",
            "; T1",
            "G1 X0 T1",
            "M104 T1",
            "TIMELAPSE_TAKE_FRAME",
            "NOZZLE_WIPE",
            "(T1)",
        ] {
            assert_eq!(tool(command(line.as_bytes())), Tool::Other, "{line}");
        }
    }

    #[test]
    fn a_line_that_could_be_split_is_refused() {
        for text in ["", "G1\nT0\n", "G1\r\nT0\r\n", "G1\r\r\nT0\r", "G1 \x0c\n"] {
            assert!(lines(text.as_bytes()).is_ok(), "{text:?}");
        }
        for text in [
            "; a\rT1\n",
            "G1\rT1",
            "; a\x0bT1\n",
            "; a\x0c; nozzle_diameter = 0.8\n",
            "T0\n; a\x1dT1",
        ] {
            assert!(lines(text.as_bytes()).is_err(), "{text:?}");
        }
    }
}
