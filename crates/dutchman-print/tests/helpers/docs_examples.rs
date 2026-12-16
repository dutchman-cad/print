//! Parse documentation examples without executing commands, slicers, or network requests.
use super::Args;
use clap::Parser;

// Ordinals count TOML fences in print.md, and the signature guards against drift.
const FRAGMENTS: &[(usize, &str, &str)] = &[
    (
        3,
        "[slicer]",
        "Cura table replaces the slicer in a complete configuration",
    ),
    (
        4,
        "[[printers]]",
        "Simulation scenarios are appended to the simulated configuration",
    ),
    (
        6,
        "[[printers]]",
        "MK3S entry is appended to the PrusaLink configuration",
    ),
    (
        9,
        "# Map every project filament",
        "Start profile belongs inside a Bambu printer entry",
    ),
    (
        11,
        "[[printers]]",
        "U1 entry is appended to the Moonraker configuration",
    ),
];

// Minimal shell word reader for the examples: quoted names and line continuations,
// with output redirection excluded from argv. Unknown shell syntax fails visibly.
fn words(command: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if q == c => quote = None,
            (Some(_), c) => word.push(c),
            (None, '\'' | '"') => quote = Some(c),
            (None, '>') => break,
            (None, '\\') => {
                let next = chars.next().unwrap();
                if next != '\n' {
                    word.push(next);
                }
            }
            (None, c) if c.is_whitespace() => {
                if !word.is_empty() {
                    result.push(std::mem::take(&mut word));
                }
            }
            (None, c) => word.push(c),
        }
    }
    assert!(quote.is_none(), "Unclosed quote: {command}");
    if !word.is_empty() {
        result.push(word);
    }
    result
}

fn check_command(source: &str, command: &str) -> bool {
    let command = command.trim();
    if !command.starts_with("dutchman-print ") {
        return false; // Binary names, paths and commands belonging to other programs.
    }
    if matches!(
        command,
        "dutchman-print printers …" | "dutchman-print print …"
    ) {
        return false; // Explicit forwarding notation, not an invocation.
    }
    // Documentation metavariables are ordinary positional strings to clap. Exercise
    // optional JSON flags both present and absent rather than passing literal brackets.
    for expanded in [
        command.replace("[--json]", ""),
        command.replace("[--json]", "--json"),
    ] {
        let parsed = Args::try_parse_from(words(&expanded));
        assert!(
            parsed.is_ok()
                || parsed
                    .as_ref()
                    .is_err_and(|e| e.kind() == clap::error::ErrorKind::DisplayHelp),
            "{source}: {command}: {}",
            parsed.err().map(|e| e.to_string()).unwrap_or_default()
        );
    }
    true
}

#[test]
fn documentation_toml_and_command_examples_parse() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut fragments_seen = Vec::new();
    for source in [
        "README.md",
        "docs/print.md",
        "docs/farm.md",
        "docs/print-api.md",
    ] {
        let markdown = std::fs::read_to_string(root.join(source)).unwrap();
        let mut fence = None;
        let mut block = String::new();
        let mut prose = String::new();
        let mut toml_count = 0;
        let mut commands = 0;
        for line in markdown.lines() {
            let trimmed = line.trim();
            if let Some(language) = trimmed.strip_prefix("```") {
                if let Some(language) = fence.take() {
                    if language == "toml" {
                        toml_count += 1;
                        let _: toml::Value = toml::from_str(&block)
                            .unwrap_or_else(|e| panic!("{source} TOML {toml_count}: {e}"));
                        if let Some((ordinal, signature, reason)) = FRAGMENTS
                            .iter()
                            .find(|(n, _, _)| source == "docs/print.md" && *n == toml_count)
                        {
                            assert!(block.starts_with(signature), "Fragment moved: {reason}");
                            fragments_seen.push(*ordinal);
                        } else {
                            dutchman_print::config::Config::from_text(&block, None)
                                .unwrap_or_else(|e| panic!("{source} TOML {toml_count}: {e}"));
                        }
                    } else if language == "sh" {
                        let joined = block.replace("\\\n", " ");
                        for command in joined.lines() {
                            commands += usize::from(check_command(source, command));
                        }
                    }
                    block.clear();
                } else {
                    fence = Some(language);
                }
            } else if fence.is_some() {
                block.push_str(line);
                block.push('\n');
            } else {
                prose.push_str(line);
                prose.push('\n');
            }
        }
        assert!(fence.is_none(), "{source}: unclosed fence");
        // Inline spans can wrap over lines (notably farm cancel and Pi init).
        for (index, span) in prose.split('`').enumerate() {
            if index % 2 == 1 {
                commands += usize::from(check_command(
                    source,
                    &span.split_whitespace().collect::<Vec<_>>().join(" "),
                ));
            }
        }
        assert!(commands > 0, "{source}: no command examples found");
        if source != "docs/print-api.md" {
            assert!(toml_count > 0, "{source}: no TOML examples found");
        }
    }
    assert_eq!(
        fragments_seen,
        FRAGMENTS.iter().map(|(n, _, _)| *n).collect::<Vec<_>>()
    );
}
