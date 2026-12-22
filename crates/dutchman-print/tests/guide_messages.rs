//! Every message the guides quote exists in the source, so the guides cannot drift from it.
#![allow(clippy::indexing_slicing, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn source() -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&dir, &mut files);
    assert!(!files.is_empty(), "no source files found");
    files
        .iter()
        .filter_map(|p| fs::read_to_string(p).ok())
        .collect::<Vec<_>>()
        .join("\n")
}

fn guide(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs")
        .join(name);
    let text = fs::read_to_string(&path).unwrap();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

// The SolidCraft Print panel adds this line itself, so the service never sends it.
const PANEL: &str = "Nothing happened at the printer.";

// Sentences the guides quote: inside curly quotes, or an inline code span that starts with a
// capital letter. A quote counts when it is a whole sentence of four or more words.
fn quoted(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (open, close) in [('“', '”'), ('`', '`')] {
        let mut rest = text;
        while let Some(start) = rest.find(open) {
            let after = &rest[start + open.len_utf8()..];
            let Some(end) = after.find(close) else {
                break;
            };
            let body = &after[..end];
            rest = &after[end + close.len_utf8()..];
            let capital = body.chars().next().is_some_and(char::is_uppercase);
            let sentence = body.ends_with('.') || body.ends_with('!');
            if capital && sentence && body.split(' ').count() >= 4 && !body.contains('[') {
                found.push(body.to_owned());
            }
        }
    }
    found
}

#[test]
fn quoted_messages_in_the_guides_exist_in_the_source() {
    let src = source();
    let src = src.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut missing = Vec::new();
    let mut total = 0;
    for name in ["print.md", "farm.md", "print-api.md"] {
        for message in quoted(&guide(name)) {
            total += 1;
            if message != PANEL && !src.contains(&message) {
                missing.push(format!("{name}: {message}"));
            }
        }
    }
    assert!(
        total > 0,
        "the guides quote no messages, so the check found nothing"
    );
    assert!(missing.is_empty(), "quoted but not in src/: {missing:#?}");
}

#[test]
fn guides_do_not_quote_the_reworded_refusals() {
    let old = [
        "Stopped. Nothing was sent to the printer.",
        "The live job differs from the reviewed job. No command was sent.",
        "Printer Stop is unavailable for this backend.",
        "Sliced nozzle setting is invalid. Prepare again.",
        "Sliced filament material is invalid. Prepare again.",
        "Live job identity is invalid. Read fresh status.",
        "Printer needs Digest authentication.",
        "Digest realm is missing.",
        "Digest nonce is missing.",
        "Printer Digest algorithm is not supported yet.",
        "Printer Digest protection is not supported yet.",
        "Only a ready job can be started.",
        "The printer has no active job.",
        "The job is already in that state.",
        "This job has already ended.",
    ];
    let src = source();
    let src = src.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut found = Vec::new();
    for name in ["print.md", "farm.md", "print-api.md"] {
        let text = guide(name);
        for message in old {
            for (at, _) in text.match_indices(message) {
                // Some current messages start with an old one and then say what to do next.
                let next = text[at + message.len()..]
                    .split_whitespace()
                    .take(3)
                    .collect::<Vec<_>>()
                    .join(" ");
                if !src.contains(&format!("{message} {next}")) {
                    found.push(format!("{name}: {message}"));
                }
            }
        }
    }
    assert!(found.is_empty(), "the guides quote old wording: {found:#?}");
}

#[test]
fn quoted_sentence_finder_reads_both_quote_styles() {
    let found = quoted("Print says “Nothing was sent to the printer.” and `Stop is not supported yet.` but not `stopJob` or “[not sent](x.md).”");
    assert_eq!(
        found,
        [
            "Nothing was sent to the printer.",
            "Stop is not supported yet."
        ]
    );
}
