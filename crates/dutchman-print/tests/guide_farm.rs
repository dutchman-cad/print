//! Documentation regressions for docs/farm.md.

#[test]
fn guide_consistency_08() {
    // Farm shutdown promised three seconds instead of the six-second request drain.
    let doc = include_str!("../../../docs/farm.md");
    assert!(doc.contains("On Ctrl-C or SIGTERM, `serve` allows pending requests to finish and closes\n  printer connections within six seconds. Shutdown itself sends no machine action.\n  See [Service shutdown](print.md#service-shutdown) for service-manager settings."));
    assert!(!doc.contains("On Ctrl-C or SIGTERM, `serve` closes printer connections within three\n  seconds. It sends no machine action, so running prints continue on the printers."));
}

#[test]
fn guide_consistency_11() {
    // Farm bed-clear introduction contradicted the READY exception below.
    let doc = include_str!("../../../docs/farm.md");
    assert!(doc.contains("Print requires a bed-clear signal before Start because it cannot see the bed.\nNormally a person checks and acknowledges it; PrusaLink `READY` can supply that signal\nunder the conditions below."));
    assert!(!doc.contains("Print will not start a job until a person has acknowledged that the printer's bed is checked\nand clear, because it cannot see the bed."));
}

#[test]
fn guide_consistency_12() {
    // Stopping repeated the same safety-reference link twice.
    let doc = include_str!("../../../docs/farm.md");
    assert!(doc.contains("\n## History"));
    assert!(!doc.contains("See [Stop: read this first](print.md#stop-read-this-first) for confirmation, timing and\nsafety checks.\n\n## History"));
}

#[test]
fn guide_consistency_15() {
    // Farm introduced reconciliation without explaining it.
    let doc = include_str!("../../../docs/farm.md");
    assert!(doc.contains("Bed acknowledgements do not. Before control, Print compares tracked jobs with live\n  printer status to establish what happened (reconciliation)."));
    assert!(!doc.contains("Bed acknowledgements do not. Tracked jobs are reconciled with live printer status\n  before control."));
}

#[test]
fn farm_refusal_guidance_checks_the_outcome_before_retrying() {
    let doc = include_str!("../../../docs/farm.md");
    assert!(doc.contains("Follow [Dispatch outcomes](#dispatch-outcomes) before deciding whether another dispatch is safe."));
    assert!(!doc.contains("Fix the cause and try again."));
    assert!(doc.contains("#### Dispatch outcomes"));
    assert!(doc.contains("An attempt mark records that Start may have been sent."));
    assert!(doc.contains(
        "A printer reservation prevents other entries from being proposed to that printer."
    ));
}

#[test]
fn farm_distinguishes_service_jobs_from_cli_state() {
    let doc = include_str!("../../../docs/farm.md");
    assert!(doc.contains("They act on jobs started by the CLI, which keeps its\nown state separate from the service."));
    assert!(doc.contains(
        "SolidCraft's print plugin uses the service's job API, as do the queue commands above."
    ));
    assert!(doc.contains("[Monitor](#4-monitor)"));
}

#[test]
fn farm_config_permissions_include_write_and_execute() {
    let doc = include_str!("../../../docs/farm.md");
    assert!(doc.contains(
        "Print refuses group and other permissions on Unix, including write or execute permission."
    ));
}

#[test]
fn farm_links_repeated_safety_rules_to_their_full_sections() {
    let doc = include_str!("../../../docs/farm.md");
    for reference in [
        "After Stop finishes, follow [Stopping](#stopping).",
        "For Cancel and other bed checks, follow [Bed clearance](#bed-clearance).",
        "[Controls and bed clearance](print-api.md#controls)",
        "[Damaged private state](print.md#damaged-private-state)",
    ] {
        assert!(doc.contains(reference), "Missing reference: {reference}");
    }
    assert!(!doc.contains("--clearance-interval-seconds"));
    assert!(doc.contains("An explicit not-sent refusal preserves an otherwise fresh acknowledgement; a concurrent Stop still requires a new bed check."));
}

#[test]
fn farm_shutdown_allows_service_manager_grace_period() {
    let doc = include_str!("../../../docs/farm.md");
    assert!(doc.contains("Give your service manager at least ten seconds before a forced kill; keep any longer existing timeout."));
}

#[test]
fn farm_explains_queue_and_history_in_short_steps() {
    let doc = include_str!("../../../docs/farm.md");
    for fact in [
        "It holds prepared jobs in arrival order",
        "Proposals check the entries in queue order",
        "It then appends the prepared job to the queue:",
        "This also applies to printers with a bed sensor.",
        "- `--since` is an inclusive RFC 3339 time.",
        "- `--limit` is 1 to 10,000 (default 100).",
        "`ended` means the printer could not establish how the job ended.",
        "it does not say whether it succeeded.",
        "\n\n| Message | What to do |",
    ] {
        assert!(doc.contains(fact), "Missing explanation: {fact}");
    }
}

#[test]
fn farm_walk_matches_what_the_commands_print() {
    // Following the guide as written gave different text, or a folder a user cannot create.
    let doc = include_str!("../../../docs/farm.md");
    for fact in [
        "\nShelf MINI: idle, Bed check needed: Check the bed, then confirm it is clear.\n",
        "--data-dir \"$HOME/print-data\"",
        "history --csv",
        "`queue proposals` does not name the printer (`printer` is `null`)",
        "`Start printing 'bracket.3mf' on Shelf MINI (idle, bed clear)?`",
        "| `This action is not possible now. Read fresh status and check bed clearance.` |",
    ] {
        assert!(doc.contains(fact), "Missing fact: {fact}");
    }
    assert!(!doc.contains("/srv/print-data"));
}
