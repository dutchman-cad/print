//! What the history summary and CSV derive from saved records: filament totals and safe cells.
use crate::history::{Record, Totals};

/// More than a tonne of filament for one job is a damaged value, not an estimate.
const MAX_GRAMS: f64 = 1_000_000.0;

/// The estimated grams of a job that finished as done. Other outcomes used an unknown
/// amount. Zero is what a slicer can write without a filament density, so it is unknown too.
fn grams(record: &Record) -> Option<f64> {
    if record.outcome != "done" {
        return None;
    }
    record
        .estimate
        .as_ref()?
        .filament_g
        .filter(|g| *g > 0.0 && *g <= MAX_GRAMS)
}

pub(crate) fn add_filament(totals: &mut Totals, record: &Record) {
    if let Some(grams) = grams(record) {
        totals.filament_jobs += 1;
        totals.estimated_filament_g = Some(totals.estimated_filament_g.unwrap_or(0.0) + grams);
    }
}

/// Drop the binary noise of adding decimals: milligrams are finer than any estimate.
pub(crate) fn round_filament(totals: &mut Totals) {
    totals.estimated_filament_g = totals
        .estimated_filament_g
        .map(|g| (g * 1000.0).round() / 1000.0);
}

/// Table cell such as `41.5 g from 12 of 15 jobs`; `-` when no job finished as done.
pub(crate) fn filament_text(totals: &Totals) -> String {
    if totals.done == 0 {
        return "-".into();
    }
    let amount = totals
        .estimated_filament_g
        .map_or("-".into(), |g| format!("{g:.1} g"));
    format!(
        "{amount} from {} of {} jobs",
        totals.filament_jobs, totals.done
    )
}

/// Names come from uploaded files, and spreadsheets run some cells as formulas. A leading
/// single quote keeps such a cell text. Spaces before the character count too, because an
/// import can trim them. Numbers and RFC 3339 timestamps start with a digit, so they pass
/// through unchanged.
pub(crate) fn safe_cell(value: &str) -> std::borrow::Cow<'_, str> {
    let start = value.trim_start_matches(|c: char| c.is_whitespace() && !matches!(c, '\t' | '\r'));
    if start.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{value}").into()
    } else {
        value.into()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::backend::Estimate;
    use crate::history::{csv, summarize, Summary};

    const HEADER: &str = "printer,printer_kind,job_id,job_name,file_name,file_size,source,outcome,started_at,ended_at,duration_seconds,estimate\r\n";

    fn record(printer: &str, outcome: &str, filament_g: Option<f64>) -> Record {
        Record {
            statistics: Default::default(),
            progress: None,
            cost: None,
            who: None,
            printer: printer.into(),
            printer_kind: "simulated".into(),
            job_id: Some("job-1".into()),
            job_name: Some("Part".into()),
            file_name: Some("part.3mf".into()),
            file_size: Some(42),
            source: Some("part.stl".into()),
            outcome: outcome.into(),
            started_at: Some("2026-10-01T00:00:00Z".into()),
            ended_at: "2026-10-01T00:01:00Z".into(),
            duration_seconds: Some(60),
            estimate: Some(Estimate {
                filament_g,
                ..Estimate::default()
            }),
        }
    }

    #[test]
    fn only_done_jobs_with_an_estimate_count_as_filament() {
        let mut no_estimate = record("a", "done", None);
        no_estimate.estimate = None;
        let mut records = vec![
            record("a", "done", Some(0.1)),
            record("a", "done", Some(0.2)),
            record("a", "done", None),
            no_estimate,
            record("b", "done", Some(10.0)),
        ];
        for outcome in [
            "failed",
            "stopped",
            "cancelled",
            "ended",
            "unresolved_after_restart",
            "bed_clear",
            "future_outcome",
        ] {
            records.push(record("b", outcome, Some(500.0)));
            records.push(record("c", outcome, Some(500.0)));
        }
        let s = summarize(&records);
        assert_eq!(s.printers.len(), 3);
        let (a, b, c) = (&s.printers[0], &s.printers[1], &s.printers[2]);
        assert_eq!(a.totals.estimated_filament_g, Some(0.3));
        assert_eq!((a.totals.filament_jobs, a.totals.done), (2, 4));
        assert_eq!(b.totals.estimated_filament_g, Some(10.0));
        assert_eq!((b.totals.filament_jobs, b.totals.done), (1, 1));
        assert_eq!(c.totals.estimated_filament_g, None);
        assert_eq!(c.totals.filament_jobs, 0);
        assert_eq!(s.total.estimated_filament_g, Some(10.3));
        assert_eq!((s.total.filament_jobs, s.total.done), (3, 5));

        let table = s.table();
        let ends: Vec<_> = table.lines().collect();
        assert!(ends[0].ends_with("  BED CLEARS  ESTIMATED FILAMENT (DONE JOBS)"));
        assert!(ends[1].ends_with("  0.3 g from 2 of 4 jobs"));
        assert!(ends[2].ends_with("  10.0 g from 1 of 1 jobs"));
        assert!(ends[3].ends_with("  -"));
        assert!(ends[4].ends_with("  10.3 g from 3 of 5 jobs"));
    }

    #[test]
    fn unusable_estimates_are_missing_values() {
        let bad = [
            0.0,
            -1.0,
            f64::NAN,
            f64::INFINITY,
            f64::MAX,
            MAX_GRAMS + 1.0,
        ];
        let records: Vec<_> = bad.map(|g| record("a", "done", Some(g))).into();
        let s = summarize(&records);
        assert_eq!(s.total.estimated_filament_g, None);
        assert_eq!(s.total.filament_jobs, 0);
        assert!(s.table().ends_with("  - from 0 of 6 jobs"));
    }

    #[test]
    fn the_table_keeps_its_columns_and_adds_filament_last() {
        // This is the table as it was before the filament column, apart from padding.
        let before = "\
PRINTER  JOBS  DONE  FAILED  CANCELLED  STOPPED  UNRESOLVED  UNRESOLVED AFTER RESTART  SUCCESS  TOTAL TIME  AVG TIME  LAST FINISHED         BED CLEARS
a        1     1     0       0          0        0           0                         100.0%   0h01m00s    0h01m00s  2026-10-01T00:01:00Z  0
TOTAL    1     1     0       0          0        0           0                         100.0%   0h01m00s    0h01m00s  2026-10-01T00:01:00Z  0";
        let table = summarize(&[record("a", "done", None)]).table();
        assert_eq!(table.lines().count(), before.lines().count());
        for (now, old) in table.lines().zip(before.lines()) {
            assert!(now.starts_with(old), "{now}\n{old}");
        }
    }

    #[test]
    fn summary_json_only_gains_fields() {
        let s = summarize(&[record("a", "done", Some(4.5))]);
        let mut json = serde_json::to_value(&s).unwrap();
        for totals in ["/total", "/printers/0"] {
            let totals = json.pointer_mut(totals).unwrap().as_object_mut().unwrap();
            assert_eq!(totals.remove("estimated_filament_g").unwrap(), 4.5);
            assert_eq!(totals.remove("filament_jobs").unwrap(), 1);
        }
        // A client on this crate still reads the summary of an older service.
        let old: Summary = serde_json::from_value(json).unwrap();
        assert_eq!(old.total.jobs, 1);
        assert_eq!(old.printers[0].totals.estimated_filament_g, None);
        let none = serde_json::to_value(summarize(&[])).unwrap();
        assert!(none["total"]["estimated_filament_g"].is_null());
        assert_eq!(none["total"]["filament_jobs"], 0);
    }

    #[test]
    fn cells_a_spreadsheet_would_run_get_a_single_quote() {
        for (name, cell) in [
            ("=1+1", "'=1+1"),
            ("+1", "'+1"),
            ("-1", "'-1"),
            ("@SUM(A1)", "'@SUM(A1)"),
            ("\tx", "'\tx"),
            ("\rx", "\"'\rx\""),
            ("  =1+1", "'  =1+1"),
            ("\u{a0}=1+1", "'\u{a0}=1+1"),
            (" \t=1", "' \t=1"),
            ("\n=1", "\"'\n=1\""),
            ("=A1,\"b\"", "\"'=A1,\"\"b\"\"\""),
        ] {
            let mut r = record("a", "done", None);
            r.printer = name.into();
            r.job_name = Some(name.into());
            r.file_name = Some(name.into());
            r.source = Some(name.into());
            r.estimate = None;
            assert_eq!(
                csv(&[r]),
                format!("{HEADER}{cell},simulated,job-1,{cell},{cell},42,{cell},done,2026-10-01T00:00:00Z,2026-10-01T00:01:00Z,60,\r\n"),
                "{name:?}"
            );
        }
    }

    #[test]
    fn ordinary_csv_is_unchanged() {
        let mut names = record("a-1", "done", None);
        names.job_name = Some(" 2-part = a+b @ 'x' ".into());
        names.file_name = Some("'quoted'.3mf".into());
        names.source = Some(String::new());
        let mut empty = record("b", "bed_clear", None);
        empty.job_id = None;
        empty.job_name = None;
        empty.file_name = None;
        empty.file_size = None;
        empty.source = None;
        empty.started_at = None;
        empty.duration_seconds = None;
        empty.estimate = None;
        assert_eq!(
            csv(&[record("a", "done", Some(4.5)), names, empty]),
            format!(
                "{HEADER}\
                 a,simulated,job-1,Part,part.3mf,42,part.stl,done,2026-10-01T00:00:00Z,2026-10-01T00:01:00Z,60,\"{{\"\"filament_g\"\":4.5}}\"\r\n\
                 a-1,simulated,job-1, 2-part = a+b @ 'x' ,'quoted'.3mf,42,,done,2026-10-01T00:00:00Z,2026-10-01T00:01:00Z,60,{{}}\r\n\
                 b,simulated,,,,,,bed_clear,,2026-10-01T00:01:00Z,,\r\n"
            )
        );
    }
}
