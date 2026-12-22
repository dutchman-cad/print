//! Keep deployment guidance alongside the shutdown contract.
#![allow(clippy::unwrap_used)]

const GUIDE: &str = include_str!("../../../docs/print.md");

fn shutdown_section() -> &'static str {
    // An empty section fails every assertion below that looks for guidance.
    GUIDE
        .split("## Service shutdown\n")
        .nth(1)
        .and_then(|rest| rest.split("\n## ").next())
        .unwrap_or_default()
}

#[test]
fn systemd_allows_graceful_shutdown() {
    let section = shutdown_section();
    assert!(section.contains("TimeoutStopSec=10s"));
    assert!(section.contains("KillSignal=SIGTERM"));
    assert!(section.contains("Remove any `ExecStop` command that forcibly kills"));
}

#[test]
fn launchd_allows_graceful_shutdown() {
    assert!(shutdown_section().contains("<key>ExitTimeOut</key><integer>10</integer>"));
}

#[test]
fn containers_allow_graceful_shutdown() {
    let section = shutdown_section();
    for setting in [
        "STOPSIGNAL SIGTERM",
        "docker stop --time 10",
        "stop_signal: SIGTERM",
        "stop_grace_period: 10s",
        "entrypoint that forwards SIGTERM",
    ] {
        assert!(
            section.contains(setting),
            "Missing deployment guidance: {setting}"
        );
    }
}

#[test]
fn windows_wrapper_allows_graceful_shutdown() {
    let section = shutdown_section();
    assert!(section.contains("deliver Ctrl-C to `serve`"));
    assert!(section.contains("wait at least ten seconds before terminating it"));
}

#[test]
fn serve_instructions_explain_shutdown_budget() {
    let section = GUIDE.split("## Plugin API\n").nth(1).unwrap();
    let section = section.split("\n## ").next().unwrap();
    assert!(section.contains("up to six seconds to exit"));
    assert!(section.contains("at least ten seconds"));
}

#[test]
fn api_shutdown_reference_includes_manager_budget() {
    let api = include_str!("../../../docs/print-api.md");
    let section = api.split("## Service shutdown\n").nth(1).unwrap();
    assert!(section.contains("print.md#service-shutdown"));
    assert!(section.contains("at least ten seconds before forced termination"));
}

/// The one fenced example in `language` from the background service section.
fn background_example(language: &str) -> &'static str {
    let section = GUIDE
        .split("## Run the service in the background\n")
        .nth(1)
        .and_then(|rest| rest.split("\n## ").next())
        .unwrap();
    let fence = format!("```{language}\n");
    let mut blocks = section.split(&fence).skip(1);
    let block = blocks.next().unwrap().split("```").next().unwrap();
    assert!(blocks.next().is_none(), "More than one {language} example");
    block
}

/// The service's arguments in each example, without the service manager's own options.
fn background_arguments() -> [(&'static str, String); 3] {
    let unit = background_example("ini")
        .lines()
        .find_map(|line| line.strip_prefix("ExecStart="))
        .unwrap();
    let agent = background_example("xml")
        .split("<array>")
        .nth(1)
        .unwrap()
        .split("</array>")
        .next()
        .unwrap()
        .replace("<string>", " ")
        .replace("</string>", " ");
    let task = background_example("powershell")
        .lines()
        .find_map(|line| line.strip_prefix("$arguments = "))
        .unwrap()
        .replace(['"', '`'], " ");
    [
        ("systemd", unit.to_owned()),
        ("launchd", agent),
        ("Task Scheduler", task),
    ]
}

#[test]
fn background_examples_use_flags_from_the_help() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .args(["serve", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    // Declarations only: a flag named in a description does not count.
    let known: Vec<&str> = help
        .lines()
        .map(str::trim_start)
        .filter(|line| line.starts_with('-'))
        .flat_map(str::split_whitespace)
        .filter(|word| word.starts_with("--"))
        .collect();
    for (example, arguments) in background_arguments() {
        let words: Vec<&str> = arguments.split_whitespace().collect();
        assert!(words.contains(&"serve"), "{example} does not run serve");
        let flags: Vec<&str> = words
            .into_iter()
            .filter(|word| word.starts_with('-'))
            .collect();
        for flag in &flags {
            assert!(known.contains(flag), "{example}: {flag} is not in the help");
        }
        // Also catches an example that a changed format stops this test from reading.
        assert_eq!(flags, ["--config", "--listen", "--data-dir"], "{example}");
    }
}

#[test]
fn background_examples_allow_graceful_shutdown() {
    let unit = background_example("ini");
    assert!(unit.contains("\nKillSignal=SIGTERM\n"));
    assert!(unit.contains("\nTimeoutStopSec=10s\n"));
    assert!(background_example("xml").contains("<key>ExitTimeOut</key><integer>10</integer>"));
}
