//! Guard indirect error boundaries as well as literal NotSent messages.
#![allow(clippy::unwrap_used)]
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, path::Path};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn boundaries(source: &str) -> Vec<&str> {
    let mut result = Vec::new();
    for name in ["NotSent", "not_sent", "refuse", "refused"] {
        for (start, _) in source.match_indices(name) {
            if source[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
            {
                continue;
            }
            let rest = &source[start + name.len()..];
            let Some(rest) = rest.trim_start().strip_prefix('(') else {
                continue;
            };
            let offset = source.len() - rest.len();
            let (mut depth, mut quoted, mut escaped) = (1, false, false);
            for (i, c) in rest.char_indices() {
                if quoted {
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        quoted = false;
                    }
                } else {
                    match c {
                        '"' => quoted = true,
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                result.push(&source[start..offset + i + 1]);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    result
}

fn production(text: &str) -> String {
    let mut source = text.to_owned();
    while let Some(start) = source.find("#[cfg(test)]") {
        let tail = &source[start..];
        let brace = tail.find('{').unwrap_or(tail.len());
        let semi = tail.find(';').unwrap_or(tail.len());
        let mut end = source.len();
        if semi < brace {
            end = start + semi + 1;
        } else {
            let (mut depth, mut quoted, mut escaped) = (0, false, false);
            for (i, c) in source[start + brace..].char_indices() {
                if quoted {
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        quoted = false;
                    }
                } else {
                    match c {
                        '"' => quoted = true,
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                end = start + brace + i + 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        source.replace_range(start..end, "");
    }
    source
}

/// Source files loaded only by `#[cfg(test)]` module declarations, such as
/// `#[cfg(test)] #[path = "x.rs"] mod x;` or `#[cfg(test)] mod x;`.
fn test_only_files(dir: &Path, found: &mut BTreeSet<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            test_only_files(&path, found);
            continue;
        }
        if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        for after in text.split("#[cfg(test)]").skip(1) {
            let after = after.trim_start();
            if let Some(rest) = after.strip_prefix("#[path = \"") {
                found.insert(rest.split('"').next().unwrap().to_owned());
            } else if let Some(rest) = after.strip_prefix("mod ") {
                let name = rest
                    .split(|c: char| c == ';' || c.is_whitespace())
                    .next()
                    .unwrap();
                found.insert(format!("{name}.rs"));
            }
        }
    }
}

fn inventory(
    root: &Path,
    dir: &Path,
    actual: &mut BTreeSet<String>,
    docs: &str,
    missing: &mut Vec<String>,
    test_only: &BTreeSet<String>,
) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            inventory(root, &path, actual, docs, missing, test_only);
            continue;
        }
        if path.extension().and_then(|s| s.to_str()) != Some("rs")
            || path.file_stem().unwrap().to_string_lossy().contains("test")
            || test_only.contains(path.file_name().unwrap().to_string_lossy().as_ref())
        {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        let source = production(&text);
        let relative = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        for expression in boundaries(&source) {
            for literal in expression.split('"').skip(1).step_by(2) {
                if literal.contains(' ')
                    && (literal.contains('.') || literal.contains(';'))
                    && !docs.contains(literal)
                {
                    missing.push(format!("{relative}: {literal}"));
                }
            }
            actual.insert(format!(
                "{relative} {}",
                hex(&Sha256::digest(expression.as_bytes()))
            ));
        }
        // Constants feed match arms and message() helpers, so guard them separately.
        for declaration in source.split("const ").skip(1) {
            // The type is before `=`; the message may itself contain `;`, so read the
            // whole string literal rather than stopping at the first semicolon.
            let Some((name, rest)) = declaration.split_once('=') else {
                continue;
            };
            if name.contains(';') || !name.contains("str") {
                continue;
            }
            let rest = rest.trim_start();
            let Some(value) = rest.strip_prefix('"').and_then(|r| r.split('"').next()) else {
                continue;
            };
            if value.contains(' ')
                && (value.contains('.') || value.contains(';'))
                && !docs.contains(value)
            {
                missing.push(format!("{relative} (shared): {value}"));
            }
        }
    }
}

#[test]
fn not_sent_boundaries_require_inventory_review() {
    let docs = include_str!("../../../docs/print-api.md");
    let table = docs
        .split("### Not-sent message inventory")
        .nth(1)
        .unwrap()
        .split("<!-- not-sent-boundaries")
        .next()
        .unwrap();
    let expected: BTreeSet<String> = docs
        .split("<!-- not-sent-boundaries\n")
        .nth(1)
        .unwrap()
        .split("\nend-not-sent-boundaries -->")
        .next()
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut actual = BTreeSet::new();
    let mut missing = Vec::new();
    let mut test_only = BTreeSet::new();
    test_only_files(&root, &mut test_only);
    inventory(&root, &root, &mut actual, table, &mut missing, &test_only);
    assert!(
        missing.is_empty(),
        "List these not-sent messages in the table:\n{}",
        missing.join("\n")
    );
    assert_eq!(actual, expected, "Review every changed error boundary, list its messages in the not-sent table, then update its SHA-256 inventory entry. Include Refused preflight conversions.");
}

/// The rows of one inventory table: message and second column.
fn rows<'a>(docs: &'a str, heading: &str) -> Vec<(&'a str, &'a str)> {
    docs.split(heading)
        .nth(1)
        .unwrap()
        .split("\n#### ")
        .next()
        .unwrap()
        .split("<!-- not-sent-boundaries")
        .next()
        .unwrap()
        .lines()
        .filter_map(|line| {
            line.strip_prefix("| ")?
                .strip_suffix(" |")?
                .rsplit_once(" | ")
        })
        .skip(1)
        .collect()
}

fn sources(dir: &Path, test_only: &BTreeSet<String>, found: &mut String) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            sources(&path, test_only, found);
        } else if name.ends_with(".rs") && !name.contains("test") && !test_only.contains(&name) {
            found.push_str(&production(&fs::read_to_string(&path).unwrap()));
        }
    }
}

/// Nobody may read a message that can follow a sent command as "nothing was sent".
#[test]
fn messages_that_can_follow_a_send_are_listed_apart() {
    let docs = include_str!("../../../docs/print-api.md");
    let maybe = rows(
        docs,
        "\n#### Something may have been sent: check the printer\n",
    );
    let refused = rows(docs, "\n#### Refused, usually before sending\n");
    assert!(maybe.len() > 40 && refused.len() > 150);
    for (message, sent) in &maybe {
        assert!(
            ["The command", "A file"].contains(sent),
            "{message}: {sent}"
        );
    }
    for (message, sent) in &refused {
        assert!(
            ["Nothing was sent", "Check `sent`"].contains(sent),
            "{message}: {sent}"
        );
        for phrase in [
            "not confirmed after waiting",
            "reply was lost",
            "was pending",
            "already attempted",
            "may have reached the printer",
            "cleanup is not confirmed",
        ] {
            assert!(!message.contains(phrase), "List apart: {message}");
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let (mut test_only, mut source) = (BTreeSet::new(), String::new());
    test_only_files(&root, &mut test_only);
    sources(&root, &test_only, &mut source);
    for expression in boundaries(&source) {
        let unsent = expression.starts_with("NotSent") || expression.starts_with("not_sent");
        for literal in expression.split('"').skip(1).step_by(2) {
            if unsent {
                assert!(
                    !maybe.iter().any(|(message, _)| *message == literal),
                    "Print sends this only when nothing was sent: {literal}"
                );
            } else {
                assert!(
                    !refused.iter().any(|(message, sent)| *message == literal
                        && *sent == "Nothing was sent"
                        && !message.to_lowercase().contains("nothing was sent")
                        && !message.contains("not sent")),
                    "Nothing in the code says this was not sent: {literal}"
                );
            }
        }
    }
}

#[test]
fn scanner_detects_new_literal_and_indirect_messages() {
    let original = boundaries("Error::NotSent(message.into())");
    let added = boundaries("Error::NotSent(message.into()); not_sent(\"New refusal.\")");
    assert_eq!(original.len(), 1);
    assert_eq!(added.len(), 2);
    assert_eq!(boundaries("refuse(format!(\"Check {value}.\"))").len(), 1);
    assert!(boundaries("fn not_sent_other() {}").is_empty());
}

#[test]
fn inline_test_items_do_not_hide_later_production_messages() {
    let source = production(
        r#"#[cfg(test)] fn example() { let text = "}"; }
fn live() { not_sent("Later production refusal."); }"#,
    );
    assert_eq!(
        boundaries(&source),
        vec![r#"not_sent("Later production refusal.")"#]
    );
}

#[test]
fn shared_messages_keep_text_after_a_semicolon() {
    let source = "pub const NOTE: &str = \"First part; second part.\";";
    let declaration = source.split("const ").nth(1).unwrap();
    let (_, rest) = declaration.split_once('=').unwrap();
    let value = rest
        .trim_start()
        .strip_prefix('"')
        .and_then(|r| r.split('"').next());
    assert_eq!(value, Some("First part; second part."));
}
