//! Regression checks for the control refusal copy, independent of printer transport.

#[test]
fn refusal_copy_1() {
    let source = include_str!("../src/backend.rs");
    let message = "Stop is not supported yet for this printer. Use the printer controls.";
    assert!(source.contains(message));
    assert!(message.split_whitespace().count() < 25);
    assert!(!source.contains("\"Printer Stop is unavailable for this backend.\""));
}

#[test]
fn refusal_copy_2() {
    let source = include_str!("../src/bambu_control.rs");
    let message = "The sliced nozzle setting could not be read. Prepare again.";
    assert!(source.contains(message));
    assert!(message.split_whitespace().count() < 25);
    assert!(!source.contains("\"Sliced nozzle setting is invalid. Prepare again.\""));
}

#[test]
fn refusal_copy_3() {
    let source = include_str!("../src/bambu_control.rs");
    let message = "The sliced filament material could not be read. Prepare again.";
    assert!(source.contains(message));
    assert!(message.split_whitespace().count() < 25);
    assert!(!source.contains("\"Sliced filament material is invalid. Prepare again.\""));
}

#[test]
fn refusal_copy_4() {
    let source = include_str!("../src/main.rs");
    let message = "Preparation stopped. Prepare and review a new job.";
    assert!(source.contains(message));
    assert!(message.split_whitespace().count() < 25);
    assert!(!source.contains("\"Stopped. Nothing was sent to the printer.\""));
}

#[test]
fn refusal_copy_5() {
    let source = include_str!("../src/printers_stop.rs");
    let message = "The running job could not be identified. Read fresh status before Stop.";
    assert!(source.contains(message));
    assert!(message.split_whitespace().count() < 25);
    assert!(!source.contains("\"Live job identity is invalid. Read fresh status.\""));
}

#[test]
fn refusal_copy_6() {
    let source = include_str!("../src/prusalink.rs");
    let message = "Printer requires authentication. Check printer credentials.";
    assert!(source.contains(message));
    assert!(message.split_whitespace().count() < 25);
    assert!(!source.contains("\"Printer needs Digest authentication.\""));
}

#[test]
fn refusal_copy_7() {
    let source = include_str!("../src/prusalink.rs");
    let message = "Printer authentication details are missing. Check printer compatibility and read status again.";
    assert!(source.contains(message));
    assert!(message.split_whitespace().count() < 25);
    assert!(!source.contains("\"Digest realm is missing.\""));
}

#[test]
fn refusal_copy_8() {
    let source = include_str!("../src/prusalink.rs");
    let message = "Printer authentication challenge is missing. Read status again.";
    assert!(source.contains(message));
    assert!(message.split_whitespace().count() < 25);
    assert!(!source.contains("\"Digest nonce is missing.\""));
}

#[test]
fn refusal_copy_9() {
    let source = include_str!("../src/prusalink.rs");
    let message = "Printer authentication algorithm is not supported yet. Choose a supported printer authentication method.";
    assert!(source.contains(message));
    assert!(message.split_whitespace().count() < 25);
    assert!(!source.contains("\"Printer Digest algorithm is not supported yet.\""));
}

#[test]
fn refusal_copy_10() {
    let source = include_str!("../src/prusalink.rs");
    let message = "Printer authentication protection is not supported yet. Choose a supported printer authentication method.";
    assert!(source.contains(message));
    assert!(message.split_whitespace().count() < 25);
    assert!(!source.contains("\"Printer Digest protection is not supported yet.\""));
}

#[test]
fn refusal_copy_11() {
    let source = include_str!("../src/repetier.rs");
    let message = "Print can Stop only jobs it started on Repetier-Server. Stop other jobs in Repetier-Server.";
    assert!(source.contains(message));
    assert!(message.split_whitespace().count() < 25);
    assert!(!source.contains("\"Repetier-Server's stopJob cannot name the job it stops, so Stop is available only for a job this companion started. Stop other jobs in Repetier-Server.\""));
}

#[test]
fn refusal_copy_12() {
    let source = include_str!("../src/snapmaker.rs");
    let message =
        "Snapmaker 2.0 control is not supported yet. Use the touchscreen or Snapmaker Luban.";
    assert!(source.contains(message));
    assert!(message.split_whitespace().count() < 25);
    assert!(!source.contains("\"Snapmaker 2.0 printers are monitoring only. Snapmaker has not published an HTTP contract for uploading, starting, pausing, resuming, or stopping a job on them, only connect, status, and disconnect, so Print never sends one. Use the touchscreen or Snapmaker Luban.\""));
}

#[test]
fn refusal_copy_13() {
    let source = include_str!("../src/snapmaker.rs");
    let message = "Snapmaker J1 and Artisan control is not supported yet. Use the touchscreen or Snapmaker Luban.";
    assert!(source.contains(message));
    assert!(message.split_whitespace().count() < 25);
    assert!(!source.contains("\"Snapmaker J1 and Artisan printers are monitoring only. Snapmaker has not published the SACP commands for 3D printing, so Print never uploads, starts, pauses, resumes, or stops a job on them. Use the touchscreen or Snapmaker Luban.\""));
}

#[test]
fn refusal_copy_14() {
    let source = include_str!("../src/elegoo_sdcp.rs");
    let message = "Elegoo Centauri control is not supported yet. Use the printer's screen or Elegoo's software.";
    assert!(source.contains(message));
    assert!(message.split_whitespace().count() < 25);
    assert!(!source.contains("\"Elegoo Centauri printers are monitoring only. There is no published control contract for them, so Print never uploads, starts, pauses, resumes, or stops a job on them. Use the printer's screen or Elegoo's software.\""));
}

#[test]
fn refusal_copy_15() {
    let source = include_str!("../src/elegoo_sdcp.rs");
    let message = "Resin job preparation and Start are not supported yet. Send jobs from a resin slicer or the printer; monitor or Stop them here.";
    assert!(source.contains(message));
    assert!(message.split_whitespace().count() < 25);
    assert!(!source.contains("\"Print slices FDM G-code only, and resin printers need CTB or GOO files from a resin slicer. Send resin jobs from that slicer or the printer, then monitor or Stop them here.\""));
}
