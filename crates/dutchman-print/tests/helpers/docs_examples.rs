//! Parse documentation examples without executing commands, slicers, or network requests.
use super::Args;
use clap::Parser;

// Ordinals count TOML fences in print.md, and the signature guards against drift.
const FRAGMENTS: &[(usize, &str, &str)] = &[
    (
        3,
        "[slicer]",
        "Cura example names definition and settings files that must exist",
    ),
    (
        4,
        "build_volume = ",
        "A build volume belongs inside a printer entry",
    ),
    (
        5,
        "build_volume = ",
        "A build volume with its origin belongs inside a printer entry",
    ),
    (
        6,
        "model = ",
        "Names for already sliced files belong inside a printer entry",
    ),
    (
        7,
        "[[printers]]",
        "Simulation scenarios are appended to the simulated configuration",
    ),
    (
        9,
        "[[printers]]",
        "MK3S entry is appended to the PrusaLink configuration",
    ),
    (
        12,
        "# Map every project filament",
        "Start profile belongs inside a Bambu printer entry",
    ),
    (
        14,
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

// Keep source lines while joining shell continuations and wrapped inline spans.
fn command_examples(markdown: &str) -> Vec<(usize, String)> {
    let mut examples = Vec::new();
    let mut fence = None;
    let mut pending = String::new();
    let mut start = 0;
    let mut inline = false;
    for (index, line) in markdown.lines().enumerate() {
        let number = index + 1;
        let trimmed = line.trim();
        if let Some(language) = trimmed.strip_prefix("```") {
            assert!(pending.is_empty(), "Unfinished command at line {start}");
            fence = if fence.is_some() {
                None
            } else {
                Some(language)
            };
            continue;
        }
        if fence == Some("sh") {
            if pending.is_empty() {
                start = number;
            }
            if let Some(prefix) = trimmed.strip_suffix('\\') {
                pending.push_str(prefix);
                pending.push(' ');
            } else {
                pending.push_str(trimmed);
                examples.push((start, std::mem::take(&mut pending)));
            }
        } else if fence.is_none() {
            for (part, text) in line.split('`').enumerate() {
                if part > 0 {
                    if inline {
                        examples.push((start, std::mem::take(&mut pending)));
                    } else {
                        start = number;
                    }
                    inline = !inline;
                }
                if inline {
                    pending.push_str(text);
                }
            }
            if inline {
                pending.push(' ');
            }
        }
    }
    assert!(fence.is_none(), "Unclosed code fence");
    assert!(
        !inline && pending.is_empty(),
        "Unfinished command at line {start}"
    );
    examples
}

fn check_command(source: &str, line: usize, command: &str) -> bool {
    // The shell takes `< file` away before the program sees its arguments.
    let command = match command.trim().rsplit_once(" < ") {
        Some((command, file)) if !file.contains([' ', '"', '\'']) => command,
        _ => command.trim(),
    };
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
            "{source}:{line}: {command}: {}",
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
        let mut toml_count = 0;
        let mut commands = 0;
        for (line, command) in command_examples(&markdown) {
            commands += usize::from(check_command(source, line, &command));
        }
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
                    }
                    block.clear();
                } else {
                    fence = Some(language);
                }
            } else if fence.is_some() {
                block.push_str(line);
                block.push('\n');
            }
        }
        assert!(fence.is_none(), "{source}: unclosed fence");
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

#[test]
fn command_extraction_preserves_wrapping_and_source_lines() {
    let markdown = concat!(
        "A wrapped `dutchman-print cancel\n",
        "JOB_ID` example.\n",
        "\n",
        "  ```sh\n",
        "  dutchman-print print 'part name.3mf' \\\n",
        "    --printer mini --bed-clear --yes\n",
        "  ```\n",
        "`dutchman-print --config config.toml fingerprint bambu [--json]`\n",
    );
    let examples = command_examples(markdown);
    assert_eq!(
        examples,
        vec![
            (1, "dutchman-print cancel JOB_ID".into()),
            (
                5,
                "dutchman-print print 'part name.3mf'  --printer mini --bed-clear --yes".into()
            ),
            (
                8,
                "dutchman-print --config config.toml fingerprint bambu [--json]".into()
            ),
        ]
    );
    for (line, command) in examples {
        assert!(check_command("synthetic.md", line, &command));
    }
}

#[test]
#[should_panic(expected = "synthetic.md:42:")]
fn invalid_documented_flag_reports_file_and_line() {
    check_command(
        "synthetic.md",
        42,
        "dutchman-print status --server http://127.0.0.1:8730 --invalid-doc-flag",
    );
}
