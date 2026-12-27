//! Serialize complete fixtures so optional and flattened fields cannot escape the tables.
use crate::backend::{JobState, PrinterState};
use std::collections::BTreeSet;

pub(crate) fn assert_fields(value: &impl serde::Serialize, heading: &str) {
    let docs = include_str!("../../../docs/print-api.md");
    let section = docs.split_once(heading).unwrap().1;
    let section = section.split("\n#").next().unwrap();
    let documented: BTreeSet<_> = section
        .lines()
        .filter_map(|line| line.strip_prefix("| `"))
        .filter_map(|line| line.split('`').next())
        .map(str::to_owned)
        .collect();
    let value = serde_json::to_value(value).unwrap();
    let actual: BTreeSet<_> = value.as_object().unwrap().keys().cloned().collect();
    assert_eq!(actual, documented, "Update {heading} field table");
}

fn printer() -> crate::backend::Printer {
    crate::backend::Printer {
        camera: true,
        job_path: Some("synthetic".into()),
        id: "synthetic".into(),
        name: "synthetic".into(),
        model: "synthetic".into(),
        state: PrinterState::Idle,
        controls: vec!["start".into()],
        detail: Some("synthetic".into()),
        needs_clearing: Some(true),
        needs_clearing_reason: Some("synthetic".into()),
        job_id: Some("synthetic".into()),
        job_name: Some("synthetic".into()),
        progress: Some(0.5),
        seconds_left: Some(1),
        nozzle_temperature: Some(0.5),
        slots: Vec::new(),
        bed_temperature: Some(0.5),
    }
}

fn options() -> crate::backend::Options {
    crate::backend::Options {
        slot_map: Some("1=3".into()),
        plate: Some(1),
        printer_profile: Some("synthetic".into()),
        print_profile: Some("synthetic".into()),
        filament_profile: Some("synthetic".into()),
        name: Some("synthetic".into()),
    }
}

fn estimate() -> crate::backend::Estimate {
    crate::backend::Estimate {
        usually_seconds: Some(2),
        filaments: vec![crate::spools::Filament {
            slot: 0,
            filament_g: Some(0.5),
            material: Some("PLA".into()),
        }],
        spools: vec![crate::spools::Usage {
            spool: "synthetic".into(),
            slot: 0,
            required_tenths: Some(5),
            note: None,
        }],
        cost_filaments: vec![crate::cost::Measurement::default()],
        cost: Some(crate::cost::Cost::default()),
        seconds: Some(1),
        filament_mm: Some(0.5),
        filament_g: Some(0.5),
        layers: Some(1),
        note: Some("synthetic".into()),
        parts: Some(2),
        brim_width: Some(8.0),
        brim_width_source: Some(crate::plates::BrimSource::Preset),
        sliced: true,
        preview: Some("preview.png".into()),
    }
}

fn job() -> crate::backend::Job {
    crate::backend::Job {
        detail: Some("synthetic".into()),
        id: "synthetic".into(),
        printer: "synthetic".into(),
        name: "synthetic".into(),
        state: JobState::Ready,
        estimate: estimate(),
        progress: Some(0.5),
        seconds_left: Some(1),
    }
}

fn record() -> crate::history::Record {
    crate::history::Record {
        statistics: crate::statistics::Metadata {
            material: Some("synthetic".into()),
            slicer: Some("synthetic".into()),
            reason: Some("synthetic".into()),
        },
        progress: Some(0.5),
        cost: Some(crate::cost::Cost::default()),
        who: Some(vec![crate::access::audit::Actor {
            name: "synthetic".into(),
            action: "start".into(),
        }]),
        printer: "synthetic".into(),
        printer_kind: "synthetic".into(),
        job_id: Some("synthetic".into()),
        job_name: Some("synthetic".into()),
        file_name: Some("synthetic".into()),
        file_size: Some(1),
        source: Some("synthetic".into()),
        outcome: "synthetic".into(),
        started_at: Some("synthetic".into()),
        ended_at: "synthetic".into(),
        duration_seconds: Some(1),
        estimate: Some(estimate()),
    }
}

fn totals() -> crate::history::Totals {
    crate::history::Totals {
        jobs: 1,
        done: 1,
        failed: 1,
        cancelled: 1,
        stopped: 1,
        ended: 1,
        unresolved_after_restart: 1,
        ran: 1,
        success_rate: Some(0.5),
        timed_jobs: 1,
        total_seconds: 1,
        average_seconds: Some(0.5),
        last_finished_at: Some("synthetic".into()),
        bed_clears: 1,
        estimated_filament_g: Some(0.5),
        filament_jobs: 1,
    }
}

fn printer_totals() -> crate::history::PrinterTotals {
    crate::history::PrinterTotals {
        printer: "synthetic".into(),
        totals: totals(),
    }
}

fn summary() -> crate::history::Summary {
    crate::history::Summary {
        total: totals(),
        printers: vec![printer_totals()],
    }
}

fn intent() -> crate::confirmation::Intent {
    crate::confirmation::Intent {
        action: "synthetic".into(),
        printer: "synthetic".into(),
        job: Some("synthetic".into()),
    }
}

fn observation() -> crate::confirmation::Observation {
    crate::confirmation::Observation {
        slots: Vec::new(),
        job_path: Some("synthetic".into()),
        state: PrinterState::Idle,
        detail: Some("synthetic".into()),
        job_id: Some("synthetic".into()),
        job_name: Some("synthetic".into()),
        progress: Some(0.5),
        needs_clearing: Some(true),
    }
}

fn challenge() -> crate::confirmation::Challenge {
    crate::confirmation::Challenge {
        id: "synthetic".into(),
        intent: intent(),
        summary: "synthetic".into(),
        observed: observation(),
        expires_at: 1,
    }
}

fn read() -> crate::check::Read {
    crate::check::Read {
        step: 1,
        elapsed_ms: 1,
        within_budget: true,
        status: printer(),
    }
}

fn report() -> crate::check::Report {
    crate::check::Report {
        cost: Some(crate::cost::Cost::default()),
        printer: "synthetic".into(),
        budget_ms: 1,
        reads: vec![read()],
        stable_state: true,
        estimate_present: Some(true),
        estimate: Some(estimate()),
    }
}

#[test]
fn printer_fields_are_documented() {
    // The server adds last_save_failed_at to printer reports after a failed state save.
    let mut value = serde_json::to_value(printer()).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .insert("last_save_failed_at".into(), 1_700_000_000_u64.into());
    // It also adds the id of its own running job.
    value
        .as_object_mut()
        .unwrap()
        .insert("tracked_job_id".into(), "synthetic".into());
    assert_fields(&value, "## Printer JSON");
}

#[test]
fn preparation_fields_are_documented() {
    let mut value = serde_json::to_value(options()).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .insert("printer".into(), "synthetic".into());
    assert_fields(&value, "## Prepare a job");
}

#[test]
fn estimate_fields_are_documented() {
    assert_fields(&estimate(), "### Estimate fields");
}

#[test]
fn job_fields_are_documented() {
    assert_fields(&job(), "## Job JSON and states");
}

#[test]
fn record_fields_are_documented() {
    assert_fields(
        &crate::kept_files::History {
            result: None,
            record: record(),
            can_repeat: Some(false),
            repeat_reason: Some("File not kept.".into()),
        },
        "### History record fields",
    );
}

#[test]
fn totals_fields_are_documented() {
    assert_fields(&totals(), "### History totals fields");
}

#[test]
fn printer_totals_fields_are_documented() {
    assert_fields(&printer_totals(), "### Per-printer history totals fields");
}

#[test]
fn summary_fields_are_documented() {
    assert_fields(&summary(), "### History summary fields");
}

#[test]
fn observation_fields_are_documented() {
    assert_fields(&observation(), "### Confirmation observation fields");
}

#[test]
fn challenge_fields_are_documented() {
    assert_fields(&challenge(), "### Confirmation challenge fields");
}

#[test]
fn checklist_fields_are_documented() {
    let report = serde_json::to_value(report()).unwrap();
    let mut fields = report.as_object().unwrap().clone();
    let read = serde_json::to_value(read()).unwrap();
    for key in read.as_object().unwrap().keys() {
        fields.insert(format!("reads[].{key}"), serde_json::Value::Null);
    }
    assert_fields(&fields, "## Read-only checklist");
}

#[test]
fn estimate_never_serializes_preview_path() {
    let value = serde_json::to_value(estimate()).unwrap();
    assert!(value.get("preview").is_none());
}

#[test]
#[should_panic(expected = "Update")]
fn table_check_rejects_undocumented_fields() {
    assert_fields(
        &serde_json::json!({"undocumented": true}),
        "### Estimate fields",
    );
}

#[test]
fn json_reference_links_to_each_report_table() {
    let index = include_str!("../../../docs/json.md");
    for anchor in [
        "printer-json",
        "job-json-and-states",
        "print-history",
        "confirmation-for-machine-actions",
        "print-farm-queue",
        "read-only-checklist",
    ] {
        assert!(
            index.contains(&format!("(print-api.md#{anchor})")),
            "Add the {anchor} reference to docs/json.md"
        );
    }
}
