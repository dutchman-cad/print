//! Bounded, read-only scheduling over a caller-owned snapshot. Times are Unix seconds.
use serde::Serialize;

#[derive(Clone)]
pub struct Entry {
    pub id: String,
    pub seconds: Option<u64>,
    pub material: Option<String>,
    pub fits: Vec<String>,
}
#[derive(Clone, Serialize)]
pub struct Printer {
    pub id: String,
    pub free_from: Option<i64>,
    pub reason: Option<String>,
}
#[derive(Serialize)]
pub struct Row {
    pub id: String,
    pub printer: Option<String>,
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub reason: Option<String>,
}
#[derive(Serialize)]
pub struct Plan {
    pub entries: Vec<Row>,
    pub printers: Vec<Printer>,
    pub done: Option<i64>,
    pub at_least_until: i64,
    pub changes: usize,
}
/// Away intervals are UTC, sorted, non-overlapping, and supplied by the caller. This lets
/// calendars resolve missing and repeated local hours without a clock inside the planner.
pub fn calculate(
    entries: &[Entry],
    printers: &[Printer],
    now: i64,
    clear: u32,
    away: &[(i64, i64)],
) -> Result<Plan, &'static str> {
    if entries.len() > 1000 || printers.len() > 1000 || away.len() > 3000 || clear > 1440 {
        return Err("Plan capacity exceeded. Use at most 1,000 entries and printers and 1,440 clear minutes.");
    }
    let mut printers = printers.to_vec();
    let mut materials = vec![None; printers.len()];
    let mut rows = Vec::new();
    let mut lower = now;
    let mut complete = true;
    let mut changes = 0;
    for entry in entries {
        let fits: std::collections::HashSet<_> = entry.fits.iter().collect();
        let choice = printers
            .iter()
            .enumerate()
            .filter(|(_, p)| fits.contains(&p.id))
            .min_by_key(|(_, p)| p.free_from.unwrap_or(i64::MAX))
            .map(|(i, _)| i);
        let Some(index) = choice else {
            complete = false;
            rows.push(Row {
                id: entry.id.clone(),
                printer: None,
                start: None,
                end: None,
                reason: Some("No printer fits.".into()),
            });
            continue;
        };
        let Some(printer) = printers.get_mut(index) else {
            continue;
        };
        let mut start = printer.free_from.map(|t| t.max(now));
        for &(begin, end) in away {
            if start.is_some_and(|t| t >= begin && t < end) {
                start = (end != i64::MAX).then_some(end);
            }
        }
        let end = start
            .zip(entry.seconds)
            .and_then(|(t, seconds)| i64::try_from(seconds).ok().and_then(|s| t.checked_add(s)));
        if let Some(t) = end {
            lower = lower.max(t);
        } else {
            complete = false;
        }
        let reason = if start.is_none() || entry.seconds.is_none() {
            Some(
                printer
                    .reason
                    .clone()
                    .unwrap_or_else(|| "Time unknown.".into()),
            )
        } else if start.is_some_and(|t| t > now) {
            Some(
                printer
                    .reason
                    .clone()
                    .unwrap_or_else(|| "Printer busy; bed must be cleared.".into()),
            )
        } else {
            None
        };
        if let Some(previous) = materials.get_mut(index) {
            if previous.is_some() && entry.material.is_some() && *previous != entry.material {
                changes += 1;
            }
            *previous = entry.material.clone();
        }
        rows.push(Row {
            id: entry.id.clone(),
            printer: Some(printer.id.clone()),
            start,
            end,
            reason,
        });
        printer.free_from = end.and_then(|t| t.checked_add(i64::from(clear) * 60));
    }
    Ok(Plan {
        entries: rows,
        printers,
        done: complete.then_some(lower),
        at_least_until: lower,
        changes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn printer() -> Printer {
        Printer {
            id: "p".into(),
            free_from: Some(0),
            reason: None,
        }
    }
    fn entry(id: &str, seconds: Option<u64>) -> Entry {
        Entry {
            id: id.into(),
            seconds,
            material: None,
            fits: vec!["p".into()],
        }
    }
    #[test]
    fn plan_tables() {
        for (entries, done) in [
            (vec![], Some(0)),
            (vec![entry("a", Some(60))], Some(60)),
            (
                vec![entry("a", Some(60)), entry("b", None), entry("c", Some(60))],
                None,
            ),
        ] {
            let result = calculate(&entries, &[printer()], 0, 10, &[]).unwrap();
            assert_eq!(result.done, done);
        }
        let result = calculate(
            &[entry("a", Some(60)), entry("b", Some(60))],
            &[printer()],
            0,
            10,
            &[(600, 1000)],
        )
        .unwrap();
        assert_eq!(result.entries[1].start, Some(1000));
        let entries = vec![entry("a", Some(60)); 1000];
        assert_eq!(
            calculate(&entries, &[printer()], 0, 10, &[])
                .unwrap()
                .entries
                .len(),
            1000
        );
    }
}

#[cfg(test)]
mod scheduling_tests {
    use super::*;
    fn job(id: &str, seconds: Option<u64>, fits: &[&str]) -> Entry {
        Entry {
            id: id.into(),
            seconds,
            material: Some("PLA".into()),
            fits: fits.iter().map(|s| (*s).into()).collect(),
        }
    }
    fn printer(id: &str, free: Option<i64>) -> Printer {
        Printer {
            id: id.into(),
            free_from: free,
            reason: None,
        }
    }
    #[test]
    fn plan_parallel_unknown_and_no_fit() {
        let entries = [
            job("a", Some(100), &["p", "q"]),
            job("b", Some(50), &["p", "q"]),
            job("c", None, &["q"]),
            job("d", Some(10), &["q"]),
            job("e", Some(10), &[]),
        ];
        let result = calculate(
            &entries,
            &[printer("p", Some(0)), printer("q", Some(20))],
            0,
            0,
            &[],
        )
        .unwrap();
        assert_eq!(result.entries[0].printer.as_deref(), Some("p"));
        assert_eq!(result.entries[1].end, Some(70));
        assert!(result.entries[3].start.is_none());
        assert!(result.entries[4].printer.is_none());
        assert_eq!(result.at_least_until, 100);
        assert!(result.done.is_none());
    }
    #[test]
    fn plan_paused_and_offline_have_no_known_finish() {
        for reason in ["Paused", "Printer offline"] {
            let mut p = printer("p", None);
            p.reason = Some(reason.into());
            let result = calculate(&[job("a", Some(10), &["p"])], &[p], 0, 10, &[]).unwrap();
            assert!(result.done.is_none());
        }
    }
    #[test]
    fn plan_away_boundaries_and_clock_transitions() {
        // UTC intervals supplied by a calendar may span 7 or 9 real hours over DST.
        for end in [7 * 3600, 8 * 3600, 9 * 3600] {
            for (start, expected) in [(-60, -60), (0, end), (end - 1, end), (end, end)] {
                let result = calculate(
                    &[job("a", Some(120), &["p"])],
                    &[printer("p", Some(start))],
                    start,
                    0,
                    &[(0, end)],
                )
                .unwrap();
                assert_eq!(result.entries[0].start, Some(expected));
            }
        }
    }
    #[test]
    fn plan_longest_first_improves_three_printers_six_jobs() {
        let mut entries: Vec<_> = [3, 3, 3, 4, 4, 8]
            .iter()
            .enumerate()
            .map(|(i, s)| job(&i.to_string(), Some(*s * 60), &["a", "b", "c"]))
            .collect();
        let printers = [
            printer("a", Some(0)),
            printer("b", Some(0)),
            printer("c", Some(0)),
        ];
        let current = calculate(&entries, &printers, 0, 0, &[]).unwrap();
        entries.sort_by_key(|e| std::cmp::Reverse(e.seconds));
        let suggested = calculate(&entries, &printers, 0, 0, &[]).unwrap();
        assert!(suggested.done < current.done);
        let mut before: Vec<_> = current.entries.iter().map(|e| &e.id).collect();
        let mut after: Vec<_> = suggested.entries.iter().map(|e| &e.id).collect();
        before.sort();
        after.sort();
        assert_eq!(before, after);
        for row in suggested.entries {
            assert!(["a", "b", "c"].contains(&row.printer.as_deref().unwrap()));
        }
    }
}
