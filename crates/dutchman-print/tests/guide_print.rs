//! Documentation regressions for docs/print.md.

#[test]
fn guide_consistency_01() {
    // Stop guidance contradicted the not-sent exception.
    let doc = include_str!("../../../docs/print.md");
    assert!(doc.contains("After an uncertain Stop, inspect the bed and freshly acknowledge it before starting again."));
    assert!(!doc.contains("Afterwards, even if Stop failed, inspect the bed\nand freshly acknowledge it before starting again."));
}

#[test]
fn guide_consistency_03() {
    // Queue bed-check rule omitted the not-sent exception.
    let doc = include_str!("../../../docs/print.md");
    assert!(doc.contains("finishes, even if it failed, unless the action explicitly reports that nothing was sent.\nRestored prepared jobs also need a new bed check."));
    assert!(!doc.contains(
        "finishes, even if it failed. Restored prepared jobs also need a new bed check."
    ));
}

#[test]
fn guide_consistency_04() {
    // Moonraker clearance rule omitted the not-sent exception.
    let doc = include_str!("../../../docs/print.md");
    assert!(doc.contains("A start attempt consumes bed clearance unless the backend explicitly reports that\nnothing was sent and the acknowledgement is still fresh. Terminal reports require a new check."));
    assert!(!doc.contains(
        "Any start attempt consumes bed clearance, and\nterminal reports require a new check."
    ));
}

#[test]
fn guide_consistency_05() {
    // OctoPrint clearance rule omitted the not-sent exception.
    let doc = include_str!("../../../docs/print.md");
    assert!(doc.contains("After a start attempt, finish, cancellation, or failure, check and acknowledge the bed\nagain. An explicit not-sent refusal preserves an otherwise fresh acknowledgement."));
    assert!(!doc.contains("After every start attempt, finish, cancellation, or\nfailure, check and acknowledge the bed again."));
}

#[test]
fn guide_consistency_06() {
    // Duet terminal-status cleanup contradicted read-only status handling.
    let doc = include_str!("../../../docs/print.md");
    assert!(doc.contains("Status reads retain its staged file. Explicit Cancel, Stop, or forgetting the job may\nremove it once fresh status shows it is no longer live; external files are never removed."));
    assert!(!doc.contains("Its staged file is then deleted once the printer is idle; external files are\nnever removed."));
}

#[test]
fn guide_consistency_07() {
    // Repetier terminal-status cleanup contradicted read-only status handling.
    let doc = include_str!("../../../docs/print.md");
    assert!(doc.contains("Status reads retain its staged model and any queued copy. Explicit Cancel, Stop, or\nforgetting the job may remove them with `removeModel` and `removeJob` once fresh status\nshows they are no longer live. Removal is confirmed through the lists; external files\nare never removed."));
    assert!(!doc.contains("Its staged model, and any\nqueued copy, are then removed with `removeModel` and `removeJob` once the printer is idle and\nconfirmed gone through the lists; external files are never removed."));
}

#[test]
fn guide_consistency_09() {
    // Duet section incorrectly excluded the accepted PrusaLink nozzle fallback.
    let doc = include_str!("../../../docs/print.md");
    assert!(doc.contains("Duet, Repetier-Server, and PrusaLink printers accept it; PrusaLink uses it only when\nthe printer omits its nozzle diameter."));
    assert!(!doc.contains("Only Duet and\nRepetier-Server printers accept it."));
}

#[test]
fn guide_consistency_13() {
    // Stop timing used unexplained reconciliation/dispatch/budget jargon.
    let doc = include_str!("../../../docs/print.md");
    assert!(doc.contains("A send already underway and the status checks that establish its outcome are not cut off.\nDuet’s pause before Stop may finish, but Stop itself must begin within the original four seconds.\nAfter the backend action returns, saving and cleanup follow their own limits.\nThis includes deleting staged PrusaLink files after a refusal."));
    assert!(!doc.contains("A send already underway and its outcome reconciliation are not cut off. Duet’s pause\nbefore Stop may finish, but Stop itself must begin within the original budget.\nThe budget ends at dispatch completion; saving and cleanup afterwards, including\ndeleting staged PrusaLink files and after a refusal, always finish. Commands are never resent automatically."));
}

#[test]
fn guide_consistency_14() {
    // Long Stop sentence incorrectly implied all refusals give the deadline message; retry rule repeated.
    let doc = include_str!("../../../docs/print.md");
    assert!(doc.contains("A Stop refused before sending is not recorded as stopped and adds no bed check.\nThis includes an expired deadline, changed live identity, or unsupported control.\nOn the command line it exits with status 1, like other refusals.\nFor a shell example distinguishing `sent: false` from an uncertain outcome, see\n[When nothing was sent in the farm guide](farm.md#when-nothing-was-sent).\nA deadline refusal gives the deadline message on standard error and in the JSON `error` field."));
    assert!(!doc.contains("A Stop that ran out of time, or was refused before dispatch because its live identity changed or the control is unsupported, is not recorded as stopped and does not add a bed check. On the command line it exits with status 1, like other refusals,\nand gives the deadline message below on standard error and in the JSON `error` field. Stop never automatically resends, including\nafter reconnect; after sending, Print waits up to 25 seconds for the printer to report that the job stopped."));
}

#[test]
fn guide_consistency_16() {
    // Checklist called its performance target a budget without explaining it.
    let doc = include_str!("../../../docs/print.md");
    assert!(doc.contains("elapsed milliseconds against a\n4,000 ms target,"));
    assert!(!doc.contains("elapsed milliseconds against a\n4,000 ms budget,"));
}

#[test]
fn guide_consistency_19() {
    // PrusaLink repeated the complete clearance policy already specified in API Controls.
    let doc = include_str!("../../../docs/print.md");
    assert!(doc.contains("See [Controls and bed clearance](print-api.md#controls) for polling, expiry,\nnot-sent refusals, and PrusaLink `READY` rules."));
    assert!(!doc.contains("A remote bed-clear acknowledgement exists only in the running process. While it is held,\nthe server polls that printer every 5 seconds (`--clearance-interval-seconds`, 2–30).\nIt is withdrawn on any non-idle or unknown state, failed read, observation gap longer than\ntwice that interval, reconnect following unavailable telemetry, job identity or finished-job\nsignal change, or expiry after 15 minutes (`--clearance-expiry-minutes`, 1–120). A Start\nattempt consumes it when sending is possible, including uncertain failures. An explicit\n`sent: false` refusal preserves an otherwise fresh acknowledgement. Bed-clear polling stops when no remote\nacknowledgement is held; separate history polling continues for tracked jobs. Activity entirely between polls with no identity or terminal signal\nchange cannot be detected; clearance is not proof that no physical activity occurred.\nPrusaLink `READY` normally substitutes for a remote bed-clear acknowledgement; `IDLE`\nstill requires one. After Stop, Cancel of a started job, or service restart, check and\nacknowledge the bed again even in `READY`. Restarting never restores remote clearance."));
}

#[test]
fn stop_overview_separates_outcomes_and_keeps_one_timing_rule() {
    let doc = include_str!("../../../docs/print.md");
    let section = doc
        .split("## Stop: read this first\n")
        .nth(1)
        .unwrap()
        .split("\n## Config")
        .next()
        .unwrap();
    assert!(
        section.find("| Printer kind").unwrap() < section.find("Requesting and using").unwrap()
    );
    assert_eq!(section.matches("allow four seconds").count(), 1);
    assert_eq!(section.matches("have four seconds").count(), 1);
    for fact in [
        "This attempt sent no command. It is not recorded as stopped and adds no bed check.",
        "Existing bed-check requirements still apply.",
        "The command may have reached the printer.",
        "A Duet preliminary pause also makes a later Stop failure uncertain.",
        "Never assume it stopped or repeat an uncertain command automatically.",
        "Commands are never resent automatically.",
        "After sending, Print waits up to 25 seconds",
        "An absent field leaves sending unknown.",
        "A concurrent Stop still requires a new bed check.",
    ] {
        assert!(doc.contains(fact), "Missing safety guidance: {fact}");
    }
}

// Keep the complete row text beside its synthetic-printer regression tests.
// A changed, added or removed row requires reviewing this coverage map.
#[test]
fn every_stop_table_row_maps_to_synthetic_printer_tests() {
    let coverage: &[(&str, &[(&str, &str)])] = &[
        (
            r#"| [PrusaLink](#prusalink) | Cancels the live job ID. |"#,
            &[(
                include_str!("prusalink.rs"),
                "printer_stop_confirms_external_execution_and_rejects_replacement",
            )],
        ),
        (
            r#"| [OctoPrint](#octoprint) | Cancels the matching origin/file path; another execution of the same file cannot be distinguished. |"#,
            &[(
                include_str!("octoprint.rs"),
                "printer_stop_external_file_and_cleanup_terminal_outcomes",
            )],
        ),
        (
            r#"| [Moonraker](#moonraker-klipper), [Snapmaker U1](#snapmaker-u1) | Cancels the matching history execution and filename. |"#,
            &[
                (
                    include_str!("moonraker.rs"),
                    "printer_stop_external_history_execution_leaves_its_file",
                ),
                (
                    include_str!("snapmaker_u1.rs"),
                    "printer_stop_matches_history_execution_and_filename",
                ),
            ],
        ),
        (
            r#"| [Bambu](#bambu-lab-lan-control-experimental) | With `lan_control = true`, stops the matching subtask and start time over MQTT; reconnect never replays a sent command. |"#,
            &[
                (
                    include_str!("bambu.rs"),
                    "printer_stop_external_attention_job_does_not_delete_external_file",
                ),
                (
                    include_str!("bambu.rs"),
                    "mqtt_unacknowledged_controls_are_uncertain_and_never_republished",
                ),
            ],
        ),
        (
            r#"| [Bambu](#bambu-lab-lan-control-experimental), control disabled | Refuses printer Stop while `lan_control = false`, the default. Use the printer's own controls. |"#,
            &[(
                include_str!("bambu.rs"),
                "disabled_controls_refuse_challenges_without_connecting",
            )],
        ),
        (
            r#"| [Duet](#duet-reprapfirmware-standalone), including DSF | Pauses a running job first and confirms the pause, then sends `M0` for the matching file. An already paused job gets only `M0`. |"#,
            &[
                (
                    include_str!("duet.rs"),
                    "printer_stop_external_job_pauses_then_stops_and_leaves_its_file",
                ),
                (
                    include_str!("duet_sbc.rs"),
                    "external_stop_and_changed_identity_leave_external_files",
                ),
                (
                    include_str!("duet.rs"),
                    "stop_refuses_changed_jobs_and_unconfirmed_pause_without_sending_stop",
                ),
                (
                    include_str!("duet_sbc.rs"),
                    "unconfirmed_pause_never_sends_m0_for_cancel_or_external_stop",
                ),
            ],
        ),
        (
            r#"| [Elegoo resin](#elegoo-sdcp) | Sends command 130 for the matching task and filename; requires STOPPED for that task. See the linked section for reconnect checks. |"#,
            &[
                (
                    include_str!("elegoo_sdcp.rs"),
                    "resin_stop_through_the_challenge_is_sent_once",
                ),
                (
                    include_str!("elegoo_sdcp.rs"),
                    "resin_stop_never_takes_another_task_as_its_outcome",
                ),
                (
                    include_str!("elegoo_sdcp.rs"),
                    "stop_accepts_filename_fallback_but_times_out_without_stopped_status",
                ),
            ],
        ),
        (
            r#"| [Repetier-Server](#repetier-server), [Elegoo Centauri](#elegoo-sdcp), [Snapmaker 2.0, J1 and Artisan](#snapmaker-20-and-j1artisan) | Refuses printer Stop. Use Cancel for tracked Repetier work; stop external work or monitoring-only printers through their own controls. |"#,
            &[
                (
                    include_str!("repetier.rs"),
                    "api_reports_controls_and_refuses_unsupported_actions_without_reads",
                ),
                (
                    include_str!("elegoo_sdcp.rs"),
                    "api_reports_controls_and_refuses_unsupported_actions_without_reads",
                ),
                (
                    include_str!("snapmaker.rs"),
                    "api_reports_controls_and_refuses_unsupported_actions_without_reads",
                ),
            ],
        ),
        (
            r#"| PrusaLink, reconnect | A replacement connection uses the original four-second send budget; expiry sends nothing, and a reconnect in time sends Stop once. |"#,
            &[(
                include_str!("../src/prusalink.rs"),
                "stop_waiting_for_replacement_connection_obeys_original_budget",
            )],
        ),
        (
            r#"| Bambu and Elegoo resin, connection failure | A connection refusal, DNS failure or TLS failure before sending reports not sent; status remains offline. |"#,
            &[
                (
                    include_str!("../src/bambu_tests.rs"),
                    "control_connection_failures_are_not_sent_and_status_is_offline",
                ),
                (
                    include_str!("../src/bambu_tests.rs"),
                    "reserved_dns_failure_leaves_controls_not_sent_and_status_offline",
                ),
                (
                    include_str!("../src/elegoo_sdcp.rs"),
                    "stop_connection_failures_are_not_sent_and_status_stays_offline",
                ),
                (
                    include_str!("../src/elegoo_sdcp.rs"),
                    "reserved_dns_failure_leaves_controls_not_sent_and_status_offline",
                ),
            ],
        ),
        (
            r#"| Bambu and Elegoo resin, send budget expires first | Reports not sent and sends nothing later, including after reconnect, even while the reply receiver remains alive. |"#,
            &[
                (
                    include_str!("../src/bambu_tests.rs"),
                    "all_controls_expired_before_reconnect_publish_nothing",
                ),
                (
                    include_str!("../src/bambu_tests.rs"),
                    "timeout_claim_with_live_receipt_prevents_all_control_publishes",
                ),
                (
                    include_str!("../src/elegoo_sdcp.rs"),
                    "timeout_claim_before_reconnect_sends_nothing_with_live_receipt",
                ),
            ],
        ),
        (
            r#"| Bambu and Elegoo resin, sender wins before expiry | If sending begins before the deadline but no reply establishes delivery, reports uncertain and sends the command only once. |"#,
            &[
                (
                    include_str!("../src/bambu_tests.rs"),
                    "stop_sender_claim_before_deadline_has_uncertain_outcome",
                ),
                (
                    include_str!("../src/elegoo_sdcp.rs"),
                    "stop_sender_claim_before_deadline_is_uncertain",
                ),
            ],
        ),
        (
            r#"| [Simulated](#simulated-scenarios) | Ends the simulated live job without contacting a printer. |"#,
            &[(
                include_str!("print.rs"),
                "simulated_stop_matches_its_advertised_support",
            )],
        ),
    ];
    let doc = include_str!("../../../docs/print.md");
    let table = doc
        .split("| Printer kind | What Stop does; detailed checks |\n|---|---|\n")
        .nth(1)
        .unwrap()
        .split("\n\n")
        .next()
        .unwrap();
    let rows: Vec<_> = table.lines().collect();
    assert_eq!(
        rows,
        coverage.iter().map(|(row, _)| *row).collect::<Vec<_>>(),
        "Review synthetic Stop coverage when changing the table"
    );
    for (row, tests) in coverage {
        assert!(!tests.is_empty(), "Missing coverage: {row}");
        for (source, name) in *tests {
            assert!(
                source
                    .lines()
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .windows(2)
                    .any(|lines| {
                        matches!(lines, [attribute, function]
                            if (*attribute == "#[tokio::test]"
                                || (attribute.starts_with("#[tokio::test(")
                                    && attribute.ends_with(")]")))
                                && *function == format!("async fn {name}() {{"))
                    }),
                "Missing synthetic test {name} for {row}"
            );
        }
    }
}

#[test]
fn first_check_authentication_detail_matches_source() {
    let checklist = include_str!("../../../docs/hardware-checklist.md");
    let source = include_str!("../src/prusalink.rs");
    let detail = "Authentication failed. Check printer credentials.";
    let quoted = format!("\"{detail}\"");
    assert!(checklist.contains(&quoted));
    assert!(source.contains(&quoted));
    let guide = include_str!("../../../docs/print.md");
    assert!(guide.contains("hardware-checklist.md#first-check-read-only-about-five-minutes"));
}
