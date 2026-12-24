//! Bounded STL checks. Files are streamed; nothing is kept beyond one triangle or one line.

use std::io::{BufRead, Read as _};

use super::{storage, CheckError};

/// 80 header bytes, then the triangle count.
const BINARY_START: usize = 84;
const TRIANGLE: u64 = 50;
/// Longest text line, including its line ending.
const MAX_LINE: usize = 1024;

/// Checks a whole STL of `len` bytes, binary or text.
pub(super) fn check(mut reader: impl BufRead, len: u64) -> Result<(), CheckError> {
    let mut start = Vec::with_capacity(BINARY_START);
    (&mut reader)
        .take(BINARY_START as u64)
        .read_to_end(&mut start)
        .map_err(|_| unreadable())?;
    let count = start
        .get(80..BINARY_START)
        .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
        .map(u32::from_le_bytes);
    // The length decides, not the first word: many binary files also start with "solid".
    // Text can't match by accident, because four text bytes count over 150 million triangles.
    if let Some(count) = count {
        if (BINARY_START as u64).checked_add(u64::from(count) * TRIANGLE) == Some(len) {
            return binary(reader, count);
        }
    }
    if start.starts_with(b"PK\x03\x04") {
        return Err(is_zip());
    }
    // A cut binary file can start with "solid" too, but its count has a zero byte.
    if first_word(&start).is_some_and(|word| word.eq_ignore_ascii_case(b"solid"))
        && !start.contains(&0)
    {
        return text(std::io::Cursor::new(start).chain(reader));
    }
    Err(wrong_length())
}

fn no_triangles() -> CheckError {
    "The STL has no triangles. Export a model with at least one solid body.".into()
}
fn not_finite() -> CheckError {
    "The STL has a coordinate that is not a finite number. Repair the model and export it again."
        .into()
}
fn wrong_length() -> CheckError {
    "The STL triangle count does not match the file length. The file is cut short, damaged, or not an STL; export it again.".into()
}
fn cut_short() -> CheckError {
    "The STL ends too early. The file is cut short; export it again.".into()
}
fn is_zip() -> CheckError {
    "This is a zip file, not an STL. If it is a 3MF, name it .3mf, or send it as model/3mf.".into()
}
fn unreadable() -> CheckError {
    storage("Cannot read the STL file.")
}

fn binary(mut reader: impl BufRead, count: u32) -> Result<(), CheckError> {
    if count == 0 {
        return Err(no_triangles());
    }
    let mut triangle = [0u8; TRIANGLE as usize];
    for _ in 0..count {
        reader
            .read_exact(&mut triangle)
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::UnexpectedEof => cut_short(),
                _ => unreadable(),
            })?;
        // The normal and three corners; the last two bytes are free for the exporter.
        for number in triangle.as_chunks::<4>().0.iter().take(12) {
            if !f32::from_le_bytes(*number).is_finite() {
                return Err(not_finite());
            }
        }
    }
    Ok(())
}

/// What the next text line must be.
#[derive(Clone, Copy)]
enum Next {
    Solid,
    FacetOrEnd,
    Loop,
    Vertex(u8),
    EndLoop,
    EndFacet,
}

fn text(mut reader: impl BufRead) -> Result<(), CheckError> {
    let mut next = Next::Solid;
    let mut triangles = false;
    let mut line = Vec::new();
    let mut number = 0u64;
    loop {
        line.clear();
        (&mut reader)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut line)
            .map_err(|_| unreadable())?;
        if line.is_empty() {
            break;
        }
        number = number.saturating_add(1);
        if line.len() > MAX_LINE {
            return Err(format!(
                "Line {number} of the STL is longer than {MAX_LINE} bytes. Export the model again as binary STL."
            )
            .into());
        }
        let mut words = words(&line);
        let Some(first) = words.next() else {
            continue;
        };
        let mut is = |expected: &str, second: Option<&str>| {
            first.eq_ignore_ascii_case(expected.as_bytes())
                && second.is_none_or(|second| {
                    words
                        .next()
                        .is_some_and(|word| word.eq_ignore_ascii_case(second.as_bytes()))
                })
        };
        // Names after solid and endsolid are free text.
        let (matched, numbers, after) = match next {
            Next::Solid => (is("solid", None), false, Next::FacetOrEnd),
            Next::FacetOrEnd if is("endsolid", None) => (true, false, Next::Solid),
            Next::FacetOrEnd => (is("facet", Some("normal")), true, Next::Loop),
            Next::Loop => (is("outer", Some("loop")), false, Next::Vertex(0)),
            Next::Vertex(2) => (is("vertex", None), true, Next::EndLoop),
            Next::Vertex(done) => (
                is("vertex", None),
                true,
                Next::Vertex(done.saturating_add(1)),
            ),
            Next::EndLoop => (is("endloop", None), false, Next::EndFacet),
            Next::EndFacet => (is("endfacet", None), false, Next::FacetOrEnd),
        };
        let bad = || {
            CheckError::from(format!(
                "Cannot read line {number} of the STL. Export the model again, as binary STL if possible."
            ))
        };
        if !matched {
            return Err(bad());
        }
        if numbers {
            for _ in 0..3 {
                let value = words
                    .next()
                    .and_then(|word| std::str::from_utf8(word).ok())
                    .and_then(|word| word.parse::<f32>().ok())
                    .ok_or_else(bad)?;
                if !value.is_finite() {
                    return Err(not_finite());
                }
            }
        }
        if !matches!(next, Next::Solid) && !matches!(after, Next::Solid) && words.next().is_some() {
            return Err(bad());
        }
        triangles |= matches!(next, Next::EndFacet);
        next = after;
    }
    if !matches!(next, Next::Solid) {
        return Err(cut_short());
    }
    if !triangles {
        return Err(no_triangles());
    }
    Ok(())
}

fn words(line: &[u8]) -> impl Iterator<Item = &[u8]> {
    line.split(u8::is_ascii_whitespace)
        .filter(|word| !word.is_empty())
}
fn first_word(line: &[u8]) -> Option<&[u8]> {
    words(line).next()
}

/// Exercise both STL forms without files.
#[doc(hidden)]
pub fn fuzz_stl(data: &[u8]) {
    if data.len() > 65_536 {
        return;
    }
    let _ = check(std::io::Cursor::new(data), data.len() as u64);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn message(bytes: &[u8]) -> Option<String> {
        check(std::io::Cursor::new(bytes), bytes.len() as u64)
            .err()
            .map(|error| {
                assert!(!error.storage);
                error.message
            })
    }
    fn binary(header: &[u8], triangles: &[[f32; 12]]) -> Vec<u8> {
        let mut bytes = header.to_vec();
        bytes.resize(80, b' ');
        bytes.extend((triangles.len() as u32).to_le_bytes());
        for triangle in triangles {
            bytes.extend(triangle.iter().flat_map(|number| number.to_le_bytes()));
            bytes.extend([0, 0]);
        }
        bytes
    }
    const CORNER: [f32; 12] = [0., 0., 1., 0., 0., 0., 10., 0., 0., 0., 10., 0.];
    const FACET: &str = "facet normal 0 0 1\n outer loop\n  vertex 0 0 0\n  vertex 1e1 0 0\n  vertex 0 +10.0 -0\n endloop\nendfacet\n";

    #[test]
    fn binary_files_are_recognized_by_length_even_when_they_start_with_solid() {
        for header in [
            b"exported".as_slice(),
            b"solid part",
            b"solid",
            b"PK\x03\x04",
        ] {
            assert_eq!(message(&binary(header, &[CORNER, CORNER])), None);
        }
    }

    #[test]
    fn damaged_binary_files_are_refused() {
        let whole = binary(b"solid part", &[CORNER, CORNER]);
        for len in [84, 100, 134, whole.len() - 1] {
            assert_eq!(
                message(&whole[..len]).as_deref(),
                Some(wrong_length().message.as_str()),
                "{len}"
            );
        }
        let mut longer = whole.clone();
        longer.push(0);
        assert_eq!(
            message(&longer).as_deref(),
            Some(wrong_length().message.as_str())
        );
        for bytes in [b"".as_slice(), b"not an stl", &[0; 83]] {
            assert_eq!(
                message(bytes).as_deref(),
                Some(wrong_length().message.as_str())
            );
        }
        assert_eq!(
            message(b"PK\x03\x04rest").as_deref(),
            Some(is_zip().message.as_str())
        );
        assert_eq!(
            message(&binary(b"empty", &[])).as_deref(),
            Some(no_triangles().message.as_str())
        );
        let mut most = binary(b"most", &[]);
        most[80..84].fill(255);
        assert_eq!(
            message(&most).as_deref(),
            Some(wrong_length().message.as_str())
        );
        // A file that shrinks after its length was read.
        let error = check(std::io::Cursor::new(&whole[..150]), whole.len() as u64);
        assert_eq!(error.err().unwrap().message, cut_short().message);
    }

    #[test]
    fn numbers_must_be_finite_in_every_position() {
        for index in 0..12 {
            for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                let mut triangle = CORNER;
                triangle[index] = value;
                assert_eq!(
                    message(&binary(b"", &[CORNER, triangle])).as_deref(),
                    Some(not_finite().message.as_str())
                );
            }
        }
        for value in ["nan", "NaN", "-inf", "infinity", "1e39"] {
            let text = format!(
                "solid\n{}endsolid\n",
                FACET.replace("vertex 1e1", &format!("vertex {value}"))
            );
            assert_eq!(
                message(text.as_bytes()).as_deref(),
                Some(not_finite().message.as_str()),
                "{value}"
            );
        }
    }

    #[test]
    fn text_files_allow_names_blank_lines_case_and_several_solids() {
        for text in [
            format!("solid\n{FACET}endsolid"),
            format!("\n  solid a name\r\n\r\n{FACET}{FACET}endsolid a name\r\n\n"),
            format!("SOLID x\n{}ENDSOLID x\n", FACET.to_uppercase()),
            format!("solid a\n{FACET}endsolid a\nsolid b\nendsolid b\n"),
        ] {
            assert_eq!(message(text.as_bytes()), None, "{text}");
        }
        let mut name = b"solid \xff\xfe\n".to_vec();
        name.extend(format!("{FACET}endsolid\n").bytes());
        assert_eq!(message(&name), None);
    }

    #[test]
    fn damaged_text_files_name_the_problem() {
        let whole = format!("solid\n{FACET}endsolid\n");
        assert_eq!(
            message(b"solid\nendsolid\n").as_deref(),
            Some(no_triangles().message.as_str())
        );
        for keep in 1..8 {
            let cut: String = whole.split_inclusive('\n').take(keep).collect();
            assert_eq!(
                message(cut.as_bytes()).as_deref(),
                Some(cut_short().message.as_str())
            );
        }
        for (from, to, line) in [
            ("outer loop", "outer", 3),
            ("vertex 0 0 0", "vertex 0 0", 4),
            ("vertex 0 0 0", "vertex 0 0 0 0", 4),
            ("vertex 0 0 0", "vertex 0 0 zero", 4),
            ("endloop", "vertex 0 0 0", 7),
            ("endsolid", "solid", 9),
        ] {
            let error = message(whole.replacen(from, to, 1).as_bytes()).unwrap();
            assert!(
                error.starts_with(&format!("Cannot read line {line} of the STL.")),
                "{from}: {error}"
            );
        }
    }

    #[test]
    fn text_line_limit_and_one_past() {
        let file = |length: usize| {
            // The line has "solid ", the name and a line ending.
            format!("solid {}\n{FACET}endsolid\n", "n".repeat(length - 7))
        };
        assert_eq!(message(file(MAX_LINE).as_bytes()), None);
        let error = message(file(MAX_LINE + 1).as_bytes()).unwrap();
        assert!(
            error.starts_with("Line 1 of the STL is longer than 1024 bytes."),
            "{error}"
        );
    }
}
