//! Keep deployment guidance alongside the shutdown contract.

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
