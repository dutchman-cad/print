//! Keep the farm's troubleshooting quotes tied to production source literals.
#![allow(clippy::unwrap_used)]
use std::path::Path;

fn template(text: &str, open: char, close: char) -> String {
    let mut result = String::new();
    let mut placeholder = false;
    for c in text.chars() {
        if c == open {
            placeholder = true;
            result.push_str("{}");
        } else if placeholder && c == close {
            placeholder = false;
        } else if !placeholder {
            result.push(c);
        }
    }
    result
}

fn source_messages(path: &Path, messages: &mut Vec<String>) {
    for entry in std::fs::read_dir(path).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            source_messages(&path, messages);
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && !path.file_stem().unwrap().to_string_lossy().contains("test")
        {
            let source = std::fs::read_to_string(path).unwrap();
            let production = source.split("\nmod tests {").next().unwrap();
            // Messages are single-line Rust string literals. Decode escapes before matching.
            for line in production.lines() {
                let mut chars = line.chars();
                while let Some(c) = chars.next() {
                    if c != '"' {
                        continue;
                    }
                    let mut literal = String::from("\"");
                    let mut escaped = false;
                    for c in chars.by_ref() {
                        literal.push(c);
                        if c == '"' && !escaped {
                            break;
                        }
                        escaped = c == '\\' && !escaped;
                    }
                    if let Ok(value) = serde_json::from_str::<String>(&literal) {
                        messages.push(template(&value, '{', '}'));
                    }
                }
            }
        }
    }
}

#[test]
fn farm_troubleshooting_messages_exist_in_production_source() {
    let mut messages = Vec::new();
    source_messages(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut messages,
    );
    let guide = include_str!("../../../docs/farm.md");
    let mut count = 0;
    for line in guide
        .lines()
        .skip_while(|line| *line != "## Troubleshooting")
    {
        if let Some(row) = line.strip_prefix("| `") {
            let (message, advice) = row.split_once("` | ").unwrap();
            assert!(!advice.trim_end_matches('|').trim().is_empty());
            let normalized = template(message, '<', '>');
            assert!(
                messages.contains(&normalized),
                "Farm message has no production source literal: {message}"
            );
            count += 1;
        }
    }
    assert!(count >= 34, "Troubleshooting table is missing rows");
}

#[test]
fn message_templates_allow_values_but_preserve_words_and_punctuation() {
    assert_eq!(
        template("Check <name> on <id>.", '<', '>'),
        template("Check {name} on {}.", '{', '}')
    );
    assert_eq!(
        template("Wait <seconds> seconds.", '<', '>'),
        template("Wait {seconds:02} seconds.", '{', '}')
    );
    assert_ne!(
        template("Wait <seconds> seconds!", '<', '>'),
        template("Wait {} seconds.", '{', '}')
    );
}
