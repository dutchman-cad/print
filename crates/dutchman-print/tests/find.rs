//! `find` through the binary, only in ways that end before it asks the network. The search is
//! tested in `src/find_tests.rs` against loopback.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use std::process::Command;

fn find(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("find")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn help_says_what_is_sent() {
    let out = find(&["--help"]);
    assert!(out.status.success());
    let help = String::from_utf8(out.stdout).unwrap();
    let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
    for part in [
        "Sends the standard multicast DNS question (RFC 6762) for OctoPrint and Moonraker",
        "never connects to, signs in to, or commands a device",
        "from 1 to 30 seconds",
        "[default: 4]",
    ] {
        assert!(help.contains(part), "{part} not in {help}");
    }
}

#[test]
fn seconds_outside_the_range_are_refused_before_searching() {
    for seconds in ["0", "31", "-1", "x"] {
        let out = find(&["--json", &format!("--seconds={seconds}")]);
        assert_eq!(out.status.code(), Some(2), "{seconds}");
        let error: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(error["error"].is_string());
    }
}
