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

fn inventory(root: &Path, dir: &Path, actual: &mut BTreeSet<String>, docs: &str) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            inventory(root, &path, actual, docs);
            continue;
        }
        if path.extension().and_then(|s| s.to_str()) != Some("rs")
            || path.file_stem().unwrap().to_string_lossy().contains("test")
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
                if literal.contains(' ') && (literal.contains('.') || literal.contains(';')) {
                    assert!(
                        docs.contains(literal),
                        "Document not-sent message in {relative}: {literal}"
                    );
                }
            }
            actual.insert(format!(
                "{relative} {}",
                hex(&Sha256::digest(expression.as_bytes()))
            ));
        }
        // Constants feed match arms and message() helpers, so guard them separately.
        for declaration in source.split("const ").skip(1) {
            let declaration = declaration.split(';').next().unwrap();
            if !declaration.split('=').next().unwrap().contains("str") {
                continue;
            }
            let Some(value) = declaration.split('"').nth(1) else {
                continue;
            };
            if value.contains(' ') && (value.contains('.') || value.contains(';')) {
                assert!(
                    docs.contains(value),
                    "Document shared message in {relative}: {value}"
                );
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
    inventory(&root, &root, &mut actual, table);
    assert_eq!(actual, expected, "Review every changed error boundary, list its messages in the not-sent table, then update its SHA-256 inventory entry. Include Refused preflight conversions.");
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
