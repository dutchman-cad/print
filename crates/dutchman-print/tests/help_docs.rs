//! Keep the user guide in step with clap's visible command tree.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
use std::collections::BTreeSet;
use std::process::Command;

#[test]
fn guide_covers_visible_commands_and_long_flags() {
    let guide = include_str!("../../../docs/print.md");
    let mut pending = vec![Vec::<String>::new()];
    let mut missing = BTreeSet::new();
    let mut visited = BTreeSet::new();

    while let Some(path) = pending.pop() {
        assert!(
            visited.len() < 256,
            "Help command tree is unexpectedly large"
        );
        assert!(visited.insert(path.clone()), "Repeated help path: {path:?}");
        let output = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .args(&path)
            .arg("--help")
            .env("NO_COLOR", "1")
            .env("COLUMNS", "120")
            .output()
            .expect("Run the binary's help");
        assert!(
            output.status.success(),
            "Help failed for {path:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let help = String::from_utf8(output.stdout).expect("Help is UTF-8");
        let mut section = "";
        for line in help.lines() {
            if !line.starts_with(char::is_whitespace) && line.ends_with(':') {
                section = line;
                continue;
            }
            if section == "Commands:" {
                if let Some(name) = line.split_whitespace().next() {
                    if !guide.contains(&format!("`{name}`")) {
                        missing.insert(format!("command `{name}` (under {path:?})"));
                    }
                    // clap's generated `help` command takes no `--help`; it shows the same tree.
                    if name != "help" {
                        let mut child = path.clone();
                        child.push(name.to_owned());
                        pending.push(child);
                    }
                }
            } else if section == "Options:" {
                // Only option declarations, not descriptions or wrapped help prose.
                let declaration = line.trim_start();
                if !declaration.starts_with('-') {
                    continue;
                }
                let declaration = declaration.split("  ").next().unwrap_or("");
                for token in declaration.split_whitespace() {
                    if let Some(flag) = token.strip_prefix("--") {
                        let flag = flag.trim_end_matches(',').split('=').next().unwrap_or("");
                        let flag = format!("--{flag}");
                        let documented = guide.match_indices(&flag).any(|(offset, _)| {
                            guide[offset + flag.len()..]
                                .chars()
                                .next()
                                .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '-')
                        });
                        if !documented {
                            missing.insert(format!("flag {flag} (under {path:?})"));
                        }
                    }
                }
            }
        }
        assert!(help.contains("Options:"), "No options parsed for {path:?}");
    }
    assert!(
        missing.is_empty(),
        "docs/print.md is missing visible help entries:\n{}",
        missing.into_iter().collect::<Vec<_>>().join("\n")
    );
}
