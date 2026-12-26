//! Bounded, read-only scheduling over a caller-owned snapshot. Times are Unix seconds.
use serde::Serialize;

#[derive(Clone)]
pub struct Entry {
    pub id: String,
    pub seconds: Option<u64>,
    pub material: Option<String>,
    pub fits: Vec<String>,
    pub reason: Option<String>,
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
    if entries.len().saturating_mul(printers.len()) > 10_000
        || entries
            .iter()
            .map(|entry| entry.fits.len())
            .try_fold(0usize, |sum, n| sum.checked_add(n))
            .is_none_or(|n| n > 10_000)
    {
        return Err("Plan capacity exceeded. Use at most 10,000 entry-printer combinations.");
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
                reason: Some(entry.reason.clone().unwrap_or_else(|| {
                    if entry.seconds.is_none() {
                        "No estimate.".into()
                    } else {
                        "No printer fits.".into()
                    }
                })),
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
        let reason = if entry.seconds.is_none() {
            Some("No estimate.".into())
        } else if start.is_none() {
            Some(
                printer
                    .reason
                    .clone()
                    .unwrap_or_else(|| "Time unknown.".into()),
            )
        } else if end.is_none() {
            Some("Time unknown.".into())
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
        printer.free_from = end.and_then(|t| cleared_at(t, clear, away));
    }
    Ok(Plan {
        entries: rows,
        printers,
        done: complete.then_some(lower),
        at_least_until: lower,
        changes,
    })
}

/// Clearing needs an attended, uninterrupted interval before the next Start.
pub(super) fn cleared_at(mut end: i64, clear: u32, away: &[(i64, i64)]) -> Option<i64> {
    let seconds = i64::from(clear) * 60;
    for &(begin, until) in away {
        let ready = end.checked_add(seconds)?;
        if end < until && (ready > begin || end >= begin) {
            if until == i64::MAX {
                return None;
            }
            end = until;
        }
    }
    end.checked_add(seconds)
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
            reason: None,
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
        assert_eq!(result.entries[1].start, Some(1600));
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
            reason: None,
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

#[cfg(test)]
mod rounding_tests {
    use super::*;
    #[test]
    fn plan_ties_keep_fifo_and_calls_are_identical() {
        let printers: Vec<_> = ["alpha", "beta", "workbench"]
            .into_iter()
            .map(|id| Printer {
                id: id.into(),
                free_from: Some(0),
                reason: None,
            })
            .collect();
        let entries: Vec<_> = (0..9)
            .map(|n| Entry {
                id: n.to_string(),
                seconds: Some(60),
                material: None,
                fits: printers.iter().map(|p| p.id.clone()).collect(),
                reason: None,
            })
            .collect();
        let first = calculate(&entries, &printers, 0, 1, &[]).unwrap();
        let second = calculate(&entries, &printers, 0, 1, &[]).unwrap();
        assert_eq!(
            serde_json::to_value(&first).unwrap(),
            serde_json::to_value(second).unwrap()
        );
        for (n, row) in first.entries.iter().enumerate() {
            assert_eq!(row.id, n.to_string());
            assert_eq!(row.printer, Some(printers[n % 3].id.clone()));
            assert_eq!(row.start, Some((n / 3) as i64 * 120));
        }
    }
    #[test]
    fn plan_reuses_queue_refusal_and_explains_unknown_duration() {
        let entries = [
            Entry {
                id: "material".into(),
                seconds: Some(60),
                material: Some("PETG".into()),
                fits: vec![],
                reason: Some("Needs PETG on workbench.".into()),
            },
            Entry {
                id: "unknown".into(),
                seconds: None,
                material: None,
                fits: vec!["p".into()],
                reason: None,
            },
        ];
        let result = calculate(
            &entries,
            &[Printer {
                id: "p".into(),
                free_from: Some(0),
                reason: Some("Bed must be cleared.".into()),
            }],
            0,
            1,
            &[],
        )
        .unwrap();
        assert_eq!(result.entries[0].reason, entries[0].reason);
        assert_eq!(result.entries[1].reason.as_deref(), Some("No estimate."));
        assert!(result.entries[1].end.is_none());
    }
    #[test]
    fn plan_clearing_cannot_cross_away_hours_or_overflow() {
        let away = [(600, 1000)];
        assert_eq!(cleared_at(500, 1, &away), Some(560));
        assert_eq!(cleared_at(540, 1, &away), Some(600));
        assert_eq!(cleared_at(541, 1, &away), Some(1060));
        assert_eq!(cleared_at(600, 1, &away), Some(1060));
        assert_eq!(cleared_at(900, 1, &away), Some(1060));
        assert_eq!(cleared_at(i64::MAX, 1, &[]), None);
        assert_eq!(cleared_at(1, 0, &[(0, i64::MAX)]), None);
    }
}

#[cfg(test)]
mod capacity_tests {
    use super::*;
    #[test]
    fn plan_bounded_debug_work_and_pair_limit() {
        let printers: Vec<_> = (0..100)
            .map(|n| Printer {
                id: n.to_string(),
                free_from: Some(0),
                reason: None,
            })
            .collect();
        let fits: Vec<_> = printers.iter().take(10).map(|p| p.id.clone()).collect();
        let entries: Vec<_> = (0..1000)
            .map(|n| Entry {
                id: n.to_string(),
                seconds: Some(60),
                material: None,
                fits: fits.clone(),
                reason: None,
            })
            .collect();
        let began = std::time::Instant::now();
        let plan = calculate(&entries, &printers[..10], 0, 1, &[]).unwrap();
        assert_eq!(plan.entries.len(), 1000);
        assert_eq!(plan.done, Some(11_940));
        assert!(began.elapsed() < std::time::Duration::from_secs(30));
        assert_eq!(
            calculate(&entries, &printers, 0, 1, &[]).err(),
            Some("Plan capacity exceeded. Use at most 10,000 entry-printer combinations.")
        );
    }
}
