use super::*;
use crate::backend::Estimate;
fn time(s: &str) -> OffsetDateTime {
    parse_time(s).unwrap()
}
pub(super) fn record(id: usize, printer: &str, outcome: &str, seconds: u64) -> Record {
    Record {
        printer: printer.into(),
        printer_kind: "simulated".into(),
        job_id: Some(format!("{id:032x}")),
        job_name: Some("Synthetic part".into()),
        file_name: Some("part.gcode".into()),
        file_size: Some(1),
        source: Some("part.3mf".into()),
        outcome: outcome.into(),
        started_at: Some("2026-12-21T00:00:00Z".into()),
        ended_at: "2026-12-21T01:00:00Z".into(),
        duration_seconds: Some(seconds),
        estimate: Some(Estimate {
            seconds: Some(1800),
            filament_g: Some(12.5),
            ..Estimate::default()
        }),
        statistics: Metadata {
            material: Some("PLA".into()),
            slicer: Some("prusaslicer".into()),
            reason: None,
        },
    }
}
fn report(records: &[Record], by: By) -> Report {
    summarize(
        records,
        &Filter {
            by,
            ..Filter::default()
        },
        time("2026-12-25T00:00:00Z"),
    )
    .unwrap()
}
#[test]
fn hand_computed_totals_and_all_dimensions() {
    let mut records = vec![
        record(1, "a", "done", 3600),
        record(2, "a", "failed", 1800),
        record(3, "b", "ended", 600),
        record(4, "b", "stopped", 1200),
        record(5, "a", "done", 0),
        record(6, "a", "bed_clear", 0),
    ];
    records[4].duration_seconds = None;
    records[4].statistics.material = Some("PETG".into());
    let r = report(&records, By::Printer);
    let t = &r.totals;
    assert_eq!(
        (t.count, t.done, t.failed, t.stopped, t.unknown),
        (5, 2, 1, 1, 1)
    );
    assert_eq!(t.success_rate, Some(0.4));
    assert_eq!(t.seconds, 7200);
    assert_eq!(t.hours, 2.0);
    assert_eq!(t.timed, 4);
    assert_eq!(t.average_seconds, Some(1800.0));
    assert_eq!(t.longest_seconds, Some(3600));
    assert_eq!(t.estimated_weight_g, Some(25.0));
    assert_eq!(t.weight_samples, 2);
    assert_eq!(t.time_comparisons, 1);
    assert_eq!(t.real_minus_estimated_seconds, 1800.0);
    assert_eq!(r.groups[0].totals.count, 3);
    assert_eq!(
        report(&records, By::Material)
            .groups
            .iter()
            .map(|g| g.key.as_str())
            .collect::<Vec<_>>(),
        vec!["PETG", "PLA"]
    );
    assert_eq!(report(&records, By::File).groups[0].key, "part.3mf");
    assert_eq!(report(&records, By::Weekday).groups[0].key, "1 Monday");
    assert_eq!(report(&records, By::Month).groups[0].key, "2026-12");
}
#[test]
fn empty_one_unknown_and_bad_values() {
    let empty = report(&[], By::Printer);
    assert_eq!(empty.totals.count, 0);
    assert_eq!(empty.totals.success_rate, None);
    let mut r = record(0, "a", "future_outcome", u64::MAX);
    r.estimate.as_mut().unwrap().filament_g = Some(f64::NAN);
    let s = report(&[r], By::Printer);
    assert_eq!(s.totals.unknown, 1);
    assert_eq!(s.totals.success_rate, Some(0.0));
    assert_eq!(s.totals.timed, 0);
    assert_eq!(s.totals.estimated_weight_g, None);
    assert!(summarize(
        &[],
        &Filter {
            since: Some("tomorrow".into()),
            ..Filter::default()
        },
        OffsetDateTime::now_utc()
    )
    .is_err());
    assert!(summarize(
        &[],
        &Filter {
            since: Some("2026-12-25T00:00:00Z".into()),
            until: Some("2026-12-24T00:00:00Z".into()),
            ..Filter::default()
        },
        OffsetDateTime::now_utc()
    )
    .is_err());
}
#[test]
fn busy_time_unions_overlaps_and_clips_week_and_filter_boundaries() {
    let mut a = record(1, "a", "done", 7200);
    a.started_at = Some("2026-12-20T23:00:00Z".into());
    a.ended_at = "2026-12-21T01:00:00Z".into();
    let mut b = a.clone();
    b.started_at = Some("2026-12-21T00:30:00Z".into());
    b.ended_at = "2026-12-21T02:00:00Z".into();
    let r = summarize(
        &[a, b],
        &Filter {
            since: Some("2026-12-21T00:00:00Z".into()),
            until: Some("2026-12-22T00:00:00Z".into()),
            ..Filter::default()
        },
        time("2026-12-25T00:00:00Z"),
    )
    .unwrap();
    assert_eq!(r.busy_weeks.len(), 1);
    assert_eq!(r.busy_weeks[0].busy_seconds, 7200);
    assert_eq!(r.busy_weeks[0].observed_seconds, 86400);
    assert_eq!(r.busy_weeks[0].share, 1.0 / 12.0);
}
#[test]
fn a_year_and_both_clock_changes_use_elapsed_time_and_utc_groups() {
    let mut records = Vec::new();
    let begin = time("2026-01-01T00:00:00Z");
    for day in 0..365 {
        let end = begin + Duration::days(day) + Duration::hours(1);
        let mut r = record(day as usize, "a", "done", 3600);
        r.started_at = Some(
            (end - Duration::hours(1))
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
        );
        r.ended_at = end
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();
        records.push(r);
    }
    for (start, end) in [
        ("2026-03-08T01:30:00-05:00", "2026-03-08T03:30:00-04:00"),
        ("2026-11-01T01:30:00-04:00", "2026-11-01T01:30:00-05:00"),
    ] {
        let mut r = record(records.len(), "clock", "done", 3600);
        r.started_at = Some(start.into());
        r.ended_at = end.into();
        records.push(r);
    }
    let s = summarize(
        &records,
        &Filter {
            by: By::Month,
            ..Filter::default()
        },
        time("2027-01-01T00:00:00Z"),
    )
    .unwrap();
    assert_eq!(s.groups.len(), 12);
    assert_eq!(s.totals.hours, 367.0);
    assert_eq!(
        s.busy_weeks
            .iter()
            .filter(|w| w.printer == "clock")
            .map(|w| w.busy_seconds)
            .sum::<u64>(),
        7200
    );
}
#[test]
fn findings_give_counts_and_median_factors_need_ten_known_successes() {
    let mut records = Vec::new();
    for i in 0..10 {
        let mut r = record(i, "a", "done", if i == 9 { 30000 } else { 3600 });
        r.ended_at = "2026-12-05T01:00:00Z".into();
        records.push(r);
    }
    let mut failed = record(11, "a", "failed", 1);
    failed.statistics.reason = Some("Synthetic reason".into());
    records.push(failed);
    records.push(record(12, "b", "done", 7200));
    records.push(record(13, "a", "stopped", 1));
    let s = report(&records, By::Printer);
    assert_eq!(s.findings.files.len(), 1);
    assert_eq!(s.findings.drops.len(), 1);
    assert_eq!(s.findings.drops[0].recent.count, 2);
    assert_eq!(s.findings.drops[0].previous.done, 10);
    assert_eq!(s.findings.reasons.iter().map(|r| r.count).sum::<u64>(), 2);
    assert_eq!(s.estimates.len(), 1);
    assert_eq!(s.estimates[0].samples, 10);
    assert_eq!(s.estimates[0].factor, 2.0);
    assert!(report(&records[..9], By::Printer).estimates.is_empty());
    let high: Vec<_> = (0..10).map(|i| record(i, "a", "done", 18000)).collect();
    assert_eq!(report(&high, By::Printer).estimates[0].factor, 4.0);
    let low: Vec<_> = (0..10).map(|i| record(i, "a", "done", 1)).collect();
    assert_eq!(report(&low, By::Printer).estimates[0].factor, 0.25);
}
#[test]
fn exports_reuse_formula_guards_quotes_and_crlf() {
    let records = vec![
        record(1, "  =SUM(1,2)", "done", 1),
        record(2, "@host", "done", 1),
        record(3, "quoted,\"name", "done", 1),
    ];
    let s = report(&records, By::Printer);
    let csv = s.csv();
    assert!(csv.contains("\"'  =SUM(1,2)\""));
    assert!(csv.contains("'@host"));
    assert!(csv.contains("\"quoted,\"\"name\""));
    assert!(csv.ends_with("\r\n"));
    assert!(serde_json::to_string(&s).unwrap().contains("unknown"));
    assert!(s.text(true).starts_with("Weekly print summary"));
}
#[test]
fn hundred_thousand_records_are_bounded_and_cardinality_is_capped() {
    let records: Vec<_> = (0..MAX_RECORDS)
        .map(|i| record(i, &format!("printer-{i}"), "done", 1))
        .collect();
    let start = std::time::Instant::now();
    let s = report(&records, By::Printer);
    assert_eq!(s.totals.count, 100000);
    assert_eq!(s.groups.len(), MAX_GROUPS + 1);
    assert_eq!(s.groups.iter().map(|g| g.totals.count).sum::<u64>(), 100000);
    assert!(start.elapsed() < std::time::Duration::from_secs(30));
    let mut too_many = records;
    too_many.push(record(100001, "a", "done", 1));
    assert!(summarize(&too_many, &Filter::default(), OffsetDateTime::now_utc()).is_err());
}
#[test]
fn week_is_the_last_complete_utc_week() {
    let f = Flags {
        since: None,
        until: None,
        by: By::Printer,
        json: false,
        csv: false,
        week: true,
    };
    let filter = f.filter(time("2026-12-25T23:30:00-05:00")).unwrap();
    assert_eq!(filter.since.as_deref(), Some("2026-12-14T00:00:00Z"));
    assert_eq!(filter.until.as_deref(), Some("2026-12-21T00:00:00Z"));
}

#[test]
fn three_successes_and_a_failure_give_seventy_five_percent() {
    let mut failed = record(4, "a", "failed", 0);
    failed.duration_seconds = None;
    failed.statistics.reason = Some("Print failed.".into());
    let records = [
        record(1, "a", "done", 3600),
        record(2, "a", "done", 3600),
        record(3, "a", "done", 3600),
        failed,
    ];
    let s = report(&records, By::Printer);
    assert_eq!(s.totals.count, 4);
    assert_eq!(s.totals.success_rate, Some(0.75));
    assert_eq!(s.totals.hours, 3.0);
    assert_eq!(s.findings.reasons[0].reason, "Print failed.");
    assert_eq!(s.findings.reasons[0].count, 1);
}

#[test]
fn retained_boundary_is_disclosed_in_every_export_before_filtering() {
    let first = record(1, "a", "done", 3600);
    let mut later = record(2, "a", "failed", 1);
    later.ended_at = "2026-12-23T01:00:00Z".into();
    let s = summarize(
        &[later, first],
        &Filter {
            since: Some("2026-12-22T00:00:00Z".into()),
            ..Filter::default()
        },
        time("2026-12-25T00:00:00Z"),
    )
    .unwrap();
    assert_eq!(s.totals.count, 1);
    assert_eq!(s.retained_since.as_deref(), Some("2026-12-21T01:00:00Z"));
    assert!(s
        .text(false)
        .contains("Retained history counts from 2026-12-21T01:00:00Z"));
    assert!(s.csv().contains(",retained_since\r\n"));
    assert!(s.csv().contains(",2026-12-21T01:00:00Z\r\n"));
    let json = serde_json::to_string(&s).unwrap();
    assert!(json.contains("Retained history counts from 2026-12-21T01:00:00Z"));
    let empty = report(&[], By::Printer);
    assert!(!serde_json::to_value(&empty)
        .unwrap()
        .as_object()
        .unwrap()
        .contains_key("retained_since"));
    assert!(empty.csv().ends_with(",\r\n"));
}

#[tokio::test]
async fn query_reads_saved_labels_and_leaves_history_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let mut value = serde_json::to_value(record(1, "a", "failed", 60)).unwrap();
    value["statistics"] =
        serde_json::json!({"material": "PLA", "reason": "Print failed.", "extra": true});
    let line = format!("{value}\n");
    std::fs::write(dir.path().join("history.jsonl"), &line).unwrap();
    let s = query(
        dir.path(),
        &Filter {
            by: By::Material,
            ..Filter::default()
        },
        time("2026-12-25T00:00:00Z"),
    )
    .await
    .unwrap();
    assert_eq!(s.totals.count, 1);
    assert_eq!(s.groups[0].key, "PLA");
    assert_eq!(s.findings.reasons[0].reason, "Print failed.");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("history.jsonl")).unwrap(),
        line
    );
    let rows = crate::history::query(dir.path(), &crate::history::Filter::default())
        .await
        .unwrap();
    let row = serde_json::to_value(&rows[0]).unwrap();
    assert_eq!(row["statistics"]["material"], "PLA");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2); // History and its existing lock.
}

#[test]
fn only_known_reasons_are_saved_and_private_detail_is_not() {
    assert_eq!(
        Metadata::reason(Some("Print failed.")).as_deref(),
        Some("Print failed.")
    );
    for detail in [None, Some("Cannot reach http://192.0.2.7/?key=synthetic")] {
        assert_eq!(Metadata::reason(detail), None);
    }
    let empty = Record {
        statistics: Metadata::default(),
        ..record(1, "a", "done", 60)
    };
    let value = serde_json::to_value(&empty).unwrap();
    assert!(value.get("statistics").is_none());
}
