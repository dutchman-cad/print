//! Parse documentation examples without executing commands, slicers, or network requests.
use super::Args;
use clap::Parser;

/// The partial TOML examples of print.md: how one starts, a line or table that only it has, and
/// why it is not a whole configuration. Every other TOML example must be a valid configuration.
const FRAGMENTS: &[(&str, &str, &str)] = &[
    (
        "[[messages]]",
        r#"kind = "ntfy""#,
        "Phone messages are added to a configuration that has the printers",
    ),
    (
        "[[messages]]",
        r#"kind = "discord""#,
        "Phone messages are added to a configuration that has the printers",
    ),
    (
        "[[messages]]",
        r#"kind = "slack""#,
        "Phone messages are added to a configuration that has the printers",
    ),
    (
        "[[messages]]",
        r#"kind = "telegram""#,
        "Phone messages are added to a configuration that has the printers",
    ),
    (
        "[[messages]]",
        r#"kind = "webhook""#,
        "Phone messages are added to a configuration that has the printers",
    ),
    (
        "[slicer]",
        r#"definition = "/path/to/printer.def.json""#,
        "Cura example names definition and settings files that must exist",
    ),
    (
        "build_volume = ",
        "build_volume = [250, 210, 220]",
        "A build volume belongs inside a printer entry",
    ),
    (
        "build_volume = ",
        "build_volume_origin = ",
        "A build volume with its origin belongs inside a printer entry",
    ),
    (
        r#"model = "Original Prusa MINI+""#,
        "sliced_for = ",
        "Names for already sliced files belong inside a printer entry",
    ),
    (
        "[slicer_upload]",
        "[slicer_upload.keys]",
        "Slicer upload is added to a configuration that has the printers",
    ),
    (
        "[[printers]]",
        r#"id = "sim-error""#,
        "Simulation scenarios are appended to the simulated configuration",
    ),
    (
        "[[printers]]",
        r#"id = "mk3s""#,
        "MK3S entry is appended to the PrusaLink configuration",
    ),
    (
        "# Map every project filament",
        "[printers.start_profile]",
        "Start profile belongs inside a Bambu printer entry",
    ),
    (
        "[[printers]]",
        r#"id = "u1""#,
        "U1 entry is appended to the Moonraker configuration",
    ),
    (
        "camera_url = ",
        "camera_rotate = ",
        "Camera settings belong inside a printer entry",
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

/// Checks every TOML example. Each fragment must be found exactly once, and every other example
/// must be a valid configuration. Returns how many examples there are.
fn check_toml(
    source: &str,
    markdown: &str,
    fragments: &[(&str, &str, &str)],
) -> Result<usize, String> {
    let mut found = vec![0_usize; fragments.len()];
    let mut fence = None;
    let mut block = String::new();
    let mut count = 0;
    for line in markdown.lines() {
        if let Some(language) = line.trim().strip_prefix("```") {
            if let Some(language) = fence.take() {
                if language == "toml" {
                    count += 1;
                    let _: toml::Value = toml::from_str(&block)
                        .map_err(|e| format!("{source} TOML {count}: {e}"))?;
                    let fragment = fragments.iter().position(|(start, only, _)| {
                        block.trim_start().starts_with(start)
                            && block.lines().any(|line| line.trim().starts_with(only))
                    });
                    match fragment.and_then(|at| found.get_mut(at)) {
                        Some(seen) => *seen += 1,
                        None => {
                            dutchman_print::config::Config::from_text(&block, None)
                                .map_err(|e| format!("{source} TOML {count}: {e}"))?;
                        }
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
    if fence.is_some() {
        return Err(format!("{source}: unclosed fence"));
    }
    for ((_, only, reason), seen) in fragments.iter().zip(found) {
        if seen != 1 {
            return Err(format!(
                "{source}: the fragment with {only} was found {seen} times, not once: {reason}"
            ));
        }
    }
    Ok(count)
}

#[test]
fn documentation_toml_and_command_examples_parse() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for source in [
        "README.md",
        "docs/print.md",
        "docs/farm.md",
        "docs/print-api.md",
    ] {
        let markdown = std::fs::read_to_string(root.join(source)).unwrap();
        let mut commands = 0;
        for (line, command) in command_examples(&markdown) {
            commands += usize::from(check_command(source, line, &command));
        }
        assert!(commands > 0, "{source}: no command examples found");
        let fragments = if source == "docs/print.md" {
            FRAGMENTS
        } else {
            &[]
        };
        let toml_count = check_toml(source, &markdown, fragments).unwrap_or_else(|e| panic!("{e}"));
        if source != "docs/print-api.md" {
            assert!(toml_count > 0, "{source}: no TOML examples found");
        }
    }
}

#[test]
fn the_toml_check_catches_a_missing_fragment_and_a_wrong_key() {
    let whole = "```toml\n[backend]\nkind = \"simulated\"\n\n[[printers]]\nid = \"a\"\nname = \"A\"\nmodel = \"Example\"\n```\n";
    let part = "```toml\n[[printers]]\nid = \"extra\"\n```\n";
    let fragments = [("[[printers]]", "id = \"extra\"", "It is added to another.")];
    // In either order, so that a new example before a fragment changes nothing.
    for markdown in [format!("{whole}{part}"), format!("{part}{whole}")] {
        assert_eq!(check_toml("x.md", &markdown, &fragments), Ok(2));
    }
    for (markdown, expected) in [
        (whole.to_owned(), "found 0 times"),
        (format!("{part}{part}"), "found 2 times"),
        (
            format!("{}{part}", whole.replace("model =", "modle =")),
            "x.md TOML 1:",
        ),
    ] {
        let error = check_toml("x.md", &markdown, &fragments).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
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
