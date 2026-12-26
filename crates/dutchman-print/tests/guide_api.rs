//! Documentation regressions for docs/print-api.md.

#[test]
fn guide_consistency_02() {
    // API bed-check rule omitted the not-sent exception.
    let doc = include_str!("../../../docs/print-api.md");
    assert!(doc.contains("Pending operations block proposals, Start and Clear. After completion or failure,\nread fresh status and acknowledge the bed again, unless the action explicitly reports\nthat nothing was sent."));
    assert!(!doc.contains("Pending operations block proposals, Start and Clear; after completion or failure,\nread fresh status and acknowledge the bed again."));
}

#[test]
fn guide_consistency_10() {
    // Checklist note denied the existing HTTP route.
    let doc = include_str!("../../../docs/print-api.md");
    assert!(doc.contains("The [HTTP checklist route](#read-only-checklist) returns the same status report,\nwithout local preparation."));
    assert!(!doc.contains("It adds no HTTP route\nor v1 fields."));
}

#[test]
fn guide_consistency_17() {
    // Checklist table confused the performance target with its timeout.
    let doc = include_str!("../../../docs/print-api.md");
    assert!(doc.contains("Performance target for each read, 4000 ms; the timeout is 15 seconds"));
    assert!(!doc.contains("Time budget for each read, 4000"));
}

#[test]
fn guide_consistency_18() {
    // API diagnostics contradicted redacted Orca lookup errors in the guide.
    let doc = include_str!("../../../docs/print-api.md");
    assert!(doc.contains("Orca\nlookup errors ask you to check profile names, inheritance and `slicer.datadir` without\nprinting configured profile values or searched local folders."));
    assert!(!doc.contains("Orca\nlookup errors name the profile, category and searched folders."));
}
